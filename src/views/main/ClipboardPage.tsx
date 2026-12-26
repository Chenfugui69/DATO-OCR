// 剪贴板管理页（规格 05 §4）：面板是快速取用，这里是管理 —— 列表 + 详情、分组、备注、清理。
// 左边白底是列表，右边一块灰底是选中那条的详情，靠底色分区，中间不画线。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, ArrowUp, Clipboard, Copy, Eraser, File, FolderOpen, FolderPlus, Globe, Image as ImageIcon, KeyRound, Languages, ListOrdered, MoreHorizontal, Palette, Pause, Pencil, Pin, Play, Plus, ScanText, Star, TextQuote, Trash2, Type } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { formatBytes, formatDateTime, relativeTime } from '@/lib/format';
import { clipboard, ocr, system } from '@/lib/ipc';
import { accelLabel, assetUrl, modKey } from '@/lib/platform';
import { useSettings } from '@/lib/settings';
import { useClipItems } from '@/lib/queries';
import type { ClipItem, ClipType } from '@/lib/types';
import { Button, EmptyState, IconButton, Select, Spinner } from '@/ui/controls';
import { ContextMenu, DropdownMenu, confirmDialog, notify, promptDialog, type MenuItemSpec } from '@/ui/overlays';
import { clipMenu, moveSnippet, snippetMenu } from '@/views/clipboard-panel/actions';
import { pausedUntilLabel, useClipStatus } from '@/views/clipboard-panel/clipStatus';
import { MaybeConcealed } from '@/views/clipboard-panel/Concealed';
import { isFilePicture, needsFilePicture, pictureCaption } from '@/views/clipboard-panel/filePicture';
import { FileThumbnail } from '@/views/clipboard-panel/FileThumbnail';
import { type SnippetDraft, SnippetDialog } from '@/views/clipboard-panel/SnippetEditor';
import { pickOrder } from '@/views/clipboard-panel/pickOrder';
import { useCardDrag, useKeyHeld, useMultiPick } from '@/views/clipboard-panel/cardGestures';
import { PickBar, usePickKeys } from '@/views/clipboard-panel/PickBar';
import { DeviceIcon, isDeviceKind } from '@/views/clipboard-panel/DeviceIcon';
import { OtpBody } from '@/views/clipboard-panel/OtpBody';
import { TranslateBox } from '@/views/translate/TranslateBox';

import { PageSearch } from './PageSearch';
import { useHeadEdge, useTopOnChange } from './useHeadEdge';

type Filter = 'all' | ClipType | 'pinned' | 'favorite';
const FILTERS: Filter[] = ['all', 'text', 'image', 'link', 'files', 'pinned', 'favorite'];

const typeIcon: Record<ClipType, typeof Type> = { text: Type, link: Globe, color: Palette, image: ImageIcon, files: File, otp: KeyRound };

export function ClipboardPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [keyword, setKeyword] = useState('');
  const [debounced, setDebounced] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [group, setGroup] = useState<string>('all');
  /** 看常用片段（不是历史）：类型、分组筛选不管片段 */
  const [snippetView, setSnippetView] = useState(false);
  const [snippetDraft, setSnippetDraft] = useState<SnippetDraft | null>(null);
  const clipStatus = useClipStatus();
  const pasteNextKey = useSettings()?.hotkeys.pasteNext ?? '';
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  // 列表滚起来之后，顶上那条渐变才显示
  const mainRef = useRef<HTMLDivElement>(null);
  useHeadEdge(mainRef, null, listRef);

  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(keyword.trim()), 200);
    return () => window.clearTimeout(id);
  }, [keyword]);

  const stats = useQuery({ queryKey: ['clip-stats'], queryFn: clipboard.stats });
  const groups = useQuery({ queryKey: ['clip-groups'], queryFn: clipboard.groups });
  const query = useClipItems(
    useMemo(
      () =>
        snippetView
          ? { keyword: debounced || undefined, snippets: true }
          : {
              keyword: debounced || undefined,
              kinds: filter === 'text' ? (['text', 'color', 'otp'] as ClipType[]) : ['image', 'link', 'files'].includes(filter) ? [filter as ClipType] : [],
              pinnedOnly: filter === 'pinned',
              favoriteOnly: filter === 'favorite',
              groupId: group === 'all' ? null : Number(group),
            },
      [debounced, filter, group, snippetView],
    ),
    80,
  );
  useTopOnChange(listRef, `${snippetView || `${filter} ${group}`} ${debounced}`, query.isPlaceholderData);
  const items = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const selectedIndex = items.findIndex((i) => i.id === selectedId);
  const selected = selectedIndex >= 0 ? items[selectedIndex] : undefined;
  /** 真的一条都没有（不是筛选、搜索没有结果）：右边不摆一块空的详情，空状态放中间 */
  const blank = !query.isLoading && items.length === 0 && !debounced && (snippetView || (filter === 'all' && group === 'all'));

  // 多选（按住 Ctrl 点选 / 框选）和拖出去粘贴，和剪贴板面板一样（见 cardGestures）
  const { picked, toggle: togglePick, clear: clearPicks } = useMultiPick(listRef, true);
  const ctrlHeld = useKeyHeld('Control');
  const pickMode = ctrlHeld || picked.size > 0;
  useEffect(() => clearPicks(), [filter, group, debounced, snippetView, clearPicks]);
  const pickRanks = useMemo(() => pickOrder(picked, items), [picked, items]);
  const pickedInOrder = () => [...pickRanks.keys()];
  const copyPicked = () => {
    const ids = pickedInOrder();
    if (ids.length) run(clipboard.copyMany(ids).then(() => notify.success(t('clip.copiedMany', { count: ids.length }))));
  };
  /** 顺序粘贴：勾上的按顺序排进队列，之后在别的程序里每按一次"粘贴队列里的下一条"粘一条 */
  const queuePicked = () => {
    const ids = pickedInOrder();
    if (ids.length < 2) return;
    run(
      clipboard.queueSet(ids).then((n) => {
        if (pasteNextKey) notify.success(t('clip.queue.started', { count: n, key: accelLabel(pasteNextKey) }));
        else notify.info(t('clip.queue.noHotkey', { count: n }));
        clearPicks();
      }),
    );
  };
  const editSnippet = (it: ClipItem) =>
    void clipboard.get(it.id).then((d) => setSnippetDraft({ id: it.id, title: it.snippetTitle ?? '', text: d.contentText ?? '' }), notify.error);
  const moveOne = (it: ClipItem, dir: -1 | 1) => run(moveSnippet(items, it, dir));
  const { dragging, onPointerDown: onRowPointerDown } = useCardDrag({
    idsFor: (id) => (picked.has(id) ? pickedInOrder() : [id]),
    itemsFor: (ids) => ids.map((id) => items.find((i) => i.id === id)).filter((i): i is ClipItem => !!i),
    onDropOutside: (ids) => void clipboard.dropPaste(ids).catch(notify.error),
  });
  const draggingIds = new Set(dragging ?? []);
  // 勾了几张时：Ctrl+C 复制勾上的，Esc 取消
  usePickKeys(picked.size, copyPicked, clearPicks);

  const virt = useVirtualizer({
    count: items.length,
    getScrollElement: () => listRef.current,
    // 一行 60（main.css 的 .clip-row）加 2 的缝
    estimateSize: () => 62,
    overscan: 8,
  });
  const vItems = virt.getVirtualItems();
  const last = vItems[vItems.length - 1]?.index ?? 0;
  useEffect(() => {
    if (last >= items.length - 10 && query.hasNextPage && !query.isFetchingNextPage) void query.fetchNextPage();
  }, [last, items.length, query]);

  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ['clips'] });
    void qc.invalidateQueries({ queryKey: ['clip-stats'] });
    void qc.invalidateQueries({ queryKey: ['clip-groups'] });
  };
  const run = (p: Promise<unknown>) => void p.then(refresh).catch(notify.error);

  const createGroup = async () => {
    const name = await promptDialog({ title: t('clip.newGroup'), placeholder: t('clip.groupName') });
    if (name?.trim()) run(clipboard.createGroup(name.trim()));
  };

  const clear = async (scope: 'unpinned' | 'everything') => {
    const ok = await confirmDialog({
      title: scope === 'everything' ? t('clip.clearAllTitle') : t('clip.clearTitle'),
      body: scope === 'everything' ? t('clip.clearAllBody') : t('clip.clearBody'),
      confirmLabel: t('clip.clear'),
      danger: true,
    });
    if (ok) {
      clipboard
        .clear(scope)
        .then((n) => {
          notify.success(t('clip.cleared', { count: n }));
          refresh();
        })
        .catch(notify.error);
    }
  };

  /** 三项「暂停」是一组，图标只画在第一项前面，后两项留着同样宽的空，字才对得齐 */
  const sameIcon = <span aria-hidden style={{ width: 16, flex: 'none' }} />;
  const moreMenu: MenuItemSpec[] = [
    { label: t('clip.newGroup'), icon: FolderPlus, onSelect: () => void createGroup() },
    { label: t('clip.snippet.new'), icon: TextQuote, onSelect: () => setSnippetDraft({ title: '', text: '' }) },
    { separator: true },
    // 暂停记录（只在内存里，重启就恢复）
    ...(clipStatus?.paused
      ? [{ label: t('clip.pause.resume'), icon: Play, onSelect: () => run(clipboard.resume()) }]
      : [
          { label: t('clip.pause.for10m'), icon: Pause, onSelect: () => run(clipboard.pause(10)) },
          { label: t('clip.pause.for1h'), leading: sameIcon, onSelect: () => run(clipboard.pause(60)) },
          { label: t('clip.pause.untilResume'), leading: sameIcon, onSelect: () => run(clipboard.pause(null)) },
        ]),
    ...(group !== 'all'
      ? [
          {
            label: t('clip.renameGroup'),
            icon: Pencil,
            onSelect: () => {
              const g = groups.data?.find((x) => String(x.id) === group);
              if (!g) return;
              void promptDialog({ title: t('clip.renameGroup'), initial: g.name }).then((n) => n?.trim() && run(clipboard.renameGroup(g.id, n.trim())));
            },
          },
          {
            label: t('clip.deleteGroup'),
            icon: Trash2,
            danger: true,
            onSelect: () => {
              run(clipboard.deleteGroup(Number(group)));
              setGroup('all');
            },
          },
        ]
      : []),
    { separator: true },
    { label: t('clip.clearKeep'), icon: Eraser, onSelect: () => void clear('unpinned') },
    { label: t('clip.clearAll'), icon: Trash2, danger: true, onSelect: () => void clear('everything') },
    { separator: true },
    { label: t('settings.openData'), icon: FolderOpen, onSelect: () => void system.openFolder('data') },
  ];

  const toMenuSpec = (item: ClipItem, index: number): MenuItemSpec[] =>
    (item.snippet
      ? snippetMenu(item, t, { onEdit: editSnippet, onMove: moveOne, first: index === 0, last: index === items.length - 1, confirmDelete: true })
      : clipMenu(item, t, { groups: groups.data ?? [], inPanel: false })
    ).map(({ popIcon: _icon, ...m }) => ({
      ...m,
      submenu: m.submenu?.map(({ popIcon: _i, ...s }) => ({ ...s })),
    }));

  return (
    <section className="page">
      <div className="lib-bar clip-bar" data-tauri-drag-region>
        {/* 勾了几条时"已选 N 项"顶替筛选（和截图库一样，换筛选本来就会清掉勾选） */}
        {picked.size > 0 ? (
          <PickBar count={picked.size} onCopy={copyPicked} onClear={clearPicks} onQueue={queuePicked} />
        ) : (
          <div className="chips">
            {FILTERS.map((f) => (
              <button
                key={f}
                type="button"
                className="chip"
                data-active={!snippetView && filter === f}
                aria-pressed={!snippetView && filter === f}
                onClick={() => {
                  setSnippetView(false);
                  setFilter(f);
                }}
              >
                {t(`clip.filter.${f}`)}
              </button>
            ))}
            {/* 常用片段：不随历史滚动、长期保留的文字 */}
            <button type="button" className="chip" data-active={snippetView} aria-pressed={snippetView} title={t('clip.snippet.hint')} onClick={() => setSnippetView(true)}>
              {t('clip.snippet.tab')}
              {stats.data?.snippets ? ` ${stats.data.snippets}` : ''}
            </button>
          </div>
        )}
        <span className="page__spacer" data-tauri-drag-region />
        {!snippetView && (
          <span className="clip-bar__group" data-idle={group === 'all' || undefined}>
            <Select
              value={group}
              options={[{ value: 'all', label: t('clip.allGroups') }, ...(groups.data ?? []).map((g) => ({ value: String(g.id), label: `${g.name} (${g.count})` }))]}
              onChange={setGroup}
            />
          </span>
        )}
        <PageSearch value={keyword} onChange={setKeyword} placeholder={t('clip.search')} />
        {/* 一条片段都没有时，空状态里有一个更显眼的，这里不重复 */}
        {snippetView && !blank && (
          <Button className="clip-bar__new" icon={Plus} title={t('clip.snippet.new')} onClick={() => setSnippetDraft({ title: '', text: '' })}>
            {t('clip.snippet.new')}
          </Button>
        )}
        <DropdownMenu items={moreMenu}>
          <IconButton icon={MoreHorizontal} size="lg" label={t('common.more')} />
        </DropdownMenu>
      </div>
      <div className="clip-page" data-blank={blank || undefined}>
        <div ref={mainRef} className="clip-main">
          <header className="lib-group__head">
            <h1 className="page__title">{t('nav.clipboard')}</h1>
            {stats.isPending ? (
              // 条数还没查回来（窗口一打开就直接到这一页）：先按差不多的长度占着位置，折不折行一开始就定下来，列表不会往下跳
              <span className="cn-numeric" aria-hidden style={{ visibility: 'hidden' }}>
                {t('clip.stats', { total: '1,000', pinned: 10, favorite: 10 })}
              </span>
            ) : (
              !!stats.data?.total && (
                <span className="cn-numeric">{t('clip.stats', { total: stats.data.total.toLocaleString(), pinned: stats.data.pinned, favorite: stats.data.favorite })}</span>
              )
            )}
          </header>
          {/* 暂停记录中、顺序粘贴还有几条没粘：一条提示，右边恢复 / 清空 */}
          {clipStatus?.paused && (
            <div className="clip-banner clip-banner--paused">
              <Pause size={16} strokeWidth={1.75} />
              <span>{pausedUntilLabel(clipStatus) ? t('clip.pause.until', { time: pausedUntilLabel(clipStatus) }) : t('clip.pause.paused')}</span>
              <Button size="sm" onClick={() => run(clipboard.resume())}>
                {t('clip.pause.resume')}
              </Button>
            </div>
          )}
          {!!clipStatus?.queue && (
            <div className="clip-banner">
              <ListOrdered size={16} strokeWidth={1.75} />
              <span>
                {t('clip.queue.remaining', { count: clipStatus.queue })}
                {pasteNextKey ? ` · ${accelLabel(pasteNextKey)}` : ''}
              </span>
              <Button size="sm" onClick={() => run(clipboard.queueClear())}>
                {t('clip.queue.clear')}
              </Button>
            </div>
          )}
          <div className="clip-main__edge" aria-hidden />
          <div
            ref={listRef}
            className="clip-list"
            tabIndex={0}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                e.preventDefault();
                const next = Math.max(0, Math.min(items.length - 1, selectedIndex + (e.key === 'ArrowDown' ? 1 : -1)));
                const it = items[next];
                if (it) {
                  setSelectedId(it.id);
                  virt.scrollToIndex(next);
                }
              } else if (e.key === 'Delete' && selected) {
                run(clipboard.remove([selected.id]));
              } else if (e.key === 'Enter' && selected) {
                run(clipboard.copy(selected.id).then(() => notify.success(t('clip.copied'))));
              }
            }}
          >
            {query.isLoading ? (
              <div className="load-more">
                <Spinner size={18} />
              </div>
            ) : items.length === 0 && snippetView ? (
              <EmptyState
                icon={TextQuote}
                title={debounced ? t('clip.noMatch') : t('clip.snippet.empty')}
                description={debounced ? undefined : t('clip.snippet.emptyDesc')}
                action={
                  debounced ? undefined : (
                    <Button size="sm" variant="primary" icon={Plus} onClick={() => setSnippetDraft({ title: '', text: '' })}>
                      {t('clip.snippet.new')}
                    </Button>
                  )
                }
              />
            ) : items.length === 0 ? (
              // 只是筛选、分组里没有：不说「还没有剪贴记录」
              <EmptyState icon={Clipboard} title={blank ? t('clip.empty') : t('clip.noMatch')} description={blank ? t('clip.emptyDesc') : undefined} />
            ) : (
              <div data-marquee-origin style={{ height: virt.getTotalSize(), position: 'relative' }}>
                {vItems.map((v) => {
                  const it = items[v.index]!;
                  const Icon = typeIcon[it.type];
                  const caption = it.type === 'files' ? pictureCaption(it, t('clip.type.image')) : null;
                  return (
                    <ContextMenu key={it.id} items={toMenuSpec(it, v.index)}>
                      <div
                        className="clip-row"
                        data-clip-id={it.id}
                        data-selected={it.id === selectedId}
                        data-picked={picked.has(it.id)}
                        data-dragging={draggingIds.has(it.id)}
                        // 用 top 不用 transform：拖好几条时的收拢动画（cardGestures）会占用 transform，拖完清空，
                        // 位置要是也写在里面，松手后这几行就全叠到列表顶上
                        style={{ top: v.start }}
                        onMouseDown={(e) => e.button === 0 && !modKey(e) && setSelectedId(it.id)}
                        onDoubleClick={(e) => !modKey(e) && run(clipboard.copy(it.id).then(() => notify.success(t('clip.copied'))))}
                        onPointerDown={(e) => onRowPointerDown(e, it.id)}
                      >
                        {pickMode && (
                          <button
                            type="button"
                            className="clip-row__pick"
                            role="checkbox"
                            aria-checked={picked.has(it.id)}
                            aria-label={t('clip.pick')}
                            onMouseDown={(e) => e.stopPropagation()}
                            onClick={(e) => {
                              e.stopPropagation();
                              togglePick(it.id);
                            }}
                          >
                            <span className="clip-order-number">{pickRanks.get(it.id)}</span>
                          </button>
                        )}
                        <span className="clip-row__icon" style={it.type === 'color' ? { background: it.preview ?? undefined } : undefined}>
                          {it.type === 'image' ? (
                            <img src={assetUrl(it.thumbPath)} alt="" loading="lazy" decoding="async" />
                          ) : caption ? (
                            <FileThumbnail item={it} fallback={<Icon size={18} strokeWidth={1.75} />} />
                          ) : it.type !== 'color' && <Icon size={18} strokeWidth={1.75} />}
                        </span>
                        <div className="clip-row__main">
                          <div className="clip-row__text" title={caption?.name}>
                            {it.snippet && it.snippetTitle && <strong className="clip-row__title">{it.snippetTitle}</strong>}
                            {it.concealed ? (
                              <MaybeConcealed concealed variant="line">
                                {(it.preview ?? '').replace(/\s+/g, ' ')}
                              </MaybeConcealed>
                            ) : it.type === 'image' ? (
                              t('clip.imageLabel', { w: it.width ?? 0, h: it.height ?? 0 })
                            ) : it.type === 'files' ? (
                              caption?.label ?? (it.preview ?? '').split('\n').join('、')
                            ) : it.type === 'otp' ? (
                              <OtpBody item={it} variant="line" />
                            ) : (
                              (it.preview ?? '').replace(/\s+/g, ' ')
                            )}
                          </div>
                          <div className="clip-row__sub">
                            {it.sourceIcon && <img src={assetUrl(it.sourceIcon)} alt="" />}
                            {/* 自己写的片段没有来源，不写「未知来源」 */}
                            {(it.sourceApp || !it.snippet) && (
                              <>
                                <span className="cn-truncate">{it.sourceApp ?? t('clip.unknownApp')}</span>
                                <span>·</span>
                              </>
                            )}
                            <span>{relativeTime(it.lastUsedAt)}</span>
                            {isDeviceKind(it.deviceKind) && <DeviceIcon kind={it.deviceKind} size={13} />}
                            {it.note && (
                              <>
                                <span>·</span>
                                <span className="cn-truncate">{it.note}</span>
                              </>
                            )}
                          </div>
                        </div>
                        <span className="clip-row__flags">
                          {it.pinned && <Pin size={14} strokeWidth={2} />}
                          {it.favorite && <Star size={14} strokeWidth={2} fill="currentColor" />}
                        </span>
                        {/* 片段：往前 / 往后挪一格（搜索着的时候不挪，挪的是搜出来的那几条之间的顺序，容易乱） */}
                        {it.snippet && !debounced && (
                          <span className="snippet-row__order" onMouseDown={(e) => e.stopPropagation()} onPointerDown={(e) => e.stopPropagation()}>
                            <button type="button" aria-label={t('clip.snippet.moveUp')} title={t('clip.snippet.moveUp')} disabled={v.index === 0} onClick={() => moveOne(it, -1)}>
                              <ArrowUp size={12} strokeWidth={2.2} />
                            </button>
                            <button
                              type="button"
                              aria-label={t('clip.snippet.moveDown')}
                              title={t('clip.snippet.moveDown')}
                              disabled={v.index === items.length - 1}
                              onClick={() => moveOne(it, 1)}
                            >
                              <ArrowDown size={12} strokeWidth={2.2} />
                            </button>
                          </span>
                        )}
                      </div>
                    </ContextMenu>
                  );
                })}
              </div>
            )}
          </div>
        </div>
        {!blank &&
          (query.isLoading || items.length > 0 ? (
            <ClipDetailPane item={selected} onChanged={refresh} onEditSnippet={editSnippet} />
          ) : (
            // 筛选、搜索没有结果：没有东西可选，不再写"选择一条记录"；灰底留着，边打字边搜时版面不跳
            <aside className="clip-detail" />
          ))}
      </div>
      <SnippetDialog draft={snippetDraft} onDone={() => setSnippetDraft(null)} />
    </section>
  );
}

function ClipDetailPane({ item, onChanged, onEditSnippet }: { item: ClipItem | undefined; onChanged: () => void; onEditSnippet: (item: ClipItem) => void }) {
  const { t } = useTranslation();
  const [translating, setTranslating] = useState(false);
  const detail = useQuery({
    queryKey: ['clip-detail', item?.id, item?.lastUsedAt, item?.note],
    queryFn: () => clipboard.get(item!.id),
    enabled: !!item,
  });
  const [note, setNote] = useState('');
  useEffect(() => {
    setNote(item?.note ?? '');
    setTranslating(false);
  }, [item?.id, item?.note]);

  if (!item) {
    return (
      <aside className="clip-detail">
        <EmptyState icon={Clipboard} title={t('clip.selectHint')} />
      </aside>
    );
  }
  const d = detail.data;
  const run = (p: Promise<unknown>) => void p.then(onChanged).catch(notify.error);
  const showTranslate = translating && !!d?.contentText && !item.concealed;
  return (
    <aside className="clip-detail" data-translating={showTranslate || undefined}>
      <div className="clip-detail__content cn-selectable">
        {item.type === 'image' ? (
          <img src={assetUrl(item.filePath)} alt="" />
        ) : item.type === 'files' ? (
          <>
            {(isFilePicture(item) || needsFilePicture(item)) && <FileThumbnail item={item} />}
            {item.files.map((f) => (
              <div key={f} className="clip-detail__file">
                {f}
              </div>
            ))}
          </>
        ) : item.type === 'color' ? (
          <div className="clip-detail__color" style={{ background: item.preview ?? undefined }} />
        ) : item.type === 'otp' ? (
          <OtpBody item={item} variant="detail" />
        ) : (
          <MaybeConcealed concealed={item.concealed}>{d?.contentText ?? item.preview}</MaybeConcealed>
        )}
        {showTranslate && d?.contentText && (
          <div className="clip-detail__translate">
            <TranslateBox text={d.contentText} compact />
          </div>
        )}
      </div>
      <div className="clip-detail__meta">
        <dl>
          <dt>{t('clip.meta.type')}</dt>
          <dd>
            {item.snippet ? `${t('clip.snippet.tab')} · ` : ''}
            {isFilePicture(item) && `${t('clip.type.image')} · `}
            {t(`clip.type.${item.type}`)}
            {item.concealed ? ` · ${t('clip.concealed')}` : ''}
          </dd>
          {item.charCount != null && item.type !== 'files' && (
            <>
              <dt>{t('clip.meta.chars')}</dt>
              <dd className="cn-numeric">{item.charCount.toLocaleString()}</dd>
            </>
          )}
          {item.sizeBytes != null && (
            <>
              <dt>{t('clip.meta.size')}</dt>
              <dd>{formatBytes(item.sizeBytes)}</dd>
            </>
          )}
          {isDeviceKind(item.deviceKind) && (
            <>
              <dt>{t('clip.meta.device')}</dt>
              <dd className="clip-detail__device">
                <DeviceIcon kind={item.deviceKind} size={14} />
                {t(`clip.device.${item.deviceKind}`)}
              </dd>
            </>
          )}
          {(item.sourceApp || !item.snippet) && (
            <>
              <dt>{t('clip.meta.source')}</dt>
              <dd title={d?.sourceAppPath ?? ''}>{item.sourceApp ?? t('clip.unknownApp')}</dd>
            </>
          )}
          <dt>{t('clip.meta.created')}</dt>
          <dd>{formatDateTime(item.createdAt)}</dd>
          <dt>{t('clip.meta.used')}</dt>
          <dd>{formatDateTime(item.lastUsedAt)}</dd>
        </dl>
        {item.truncated && <p className="set-note">{t('clip.truncated')}</p>}
        <textarea
          className="cn-textarea clip-detail__note"
          placeholder={t('clip.notePlaceholder')}
          value={note}
          onChange={(e) => setNote(e.target.value)}
          onBlur={() => note !== (item.note ?? '') && run(clipboard.setNote(item.id, note || null))}
        />
      </div>
      <div className="clip-detail__actions">
        <Button size="sm" variant="primary" icon={Copy} onClick={() => run(clipboard.copy(item.id).then(() => notify.success(t('clip.copied'))))}>
          {t('clip.copy')}
        </Button>
        {item.snippet ? (
          <Button size="sm" icon={Pencil} onClick={() => onEditSnippet(item)}>
            {t('clip.snippet.edit')}
          </Button>
        ) : (
          <>
            <Button size="sm" icon={Pin} onClick={() => run(clipboard.setPinned(item.id, !item.pinned))}>
              {item.pinned ? t('clip.unpin') : t('clip.pin')}
            </Button>
            <Button size="sm" icon={Star} onClick={() => run(clipboard.setFavorite(item.id, !item.favorite))}>
              {item.favorite ? t('clip.unfavorite') : t('clip.favorite')}
            </Button>
          </>
        )}
        {!item.snippet && !item.concealed && ['text', 'link', 'color'].includes(item.type) && (
          <Button size="sm" icon={TextQuote} onClick={() => run(clipboard.snippetSave(item.id).then(() => notify.success(t('clip.snippet.saved'))))}>
            {t('clip.snippet.saveAs')}
          </Button>
        )}
        {(item.type === 'text' || item.type === 'link') && !item.concealed && (
          <Button size="sm" icon={Languages} onClick={() => setTranslating((v) => !v)}>
            {t('clip.translate')}
          </Button>
        )}
        {item.type === 'image' && (
          <Button size="sm" icon={ScanText} onClick={() => run(ocr.fromClip(item.id))}>
            {t('clip.ocr')}
          </Button>
        )}
        <Button
          size="sm"
          icon={Trash2}
          onClick={() =>
            // 片段是长期保留的，和右键菜单里一样先确认（历史记录照旧直接删）
            run(
              (item.snippet
                ? confirmDialog({
                    title: t('clip.snippet.deleteAsk', { name: item.snippetTitle || (item.preview ?? '').slice(0, 20) }),
                    danger: true,
                    confirmLabel: t('common.delete'),
                  })
                : Promise.resolve(true)
              ).then((ok) => (ok ? clipboard.remove([item.id]) : undefined)),
            )
          }
        >
          {t('common.delete')}
        </Button>
      </div>
    </aside>
  );
}
