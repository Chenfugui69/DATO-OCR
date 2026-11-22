// 剪贴板管理页（规格 05 §4）：面板是快速取用，这里是管理 —— 列表 + 详情、分组、备注、清理。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, ArrowUp, Check, Clipboard, Copy, File, FolderPlus, Globe, Image as ImageIcon, KeyRound, Languages, ListOrdered, MoreHorizontal, Palette, Pause, Pencil, Pin, Plus, ScanText, Star, TextQuote, Trash2, Type } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { formatBytes, formatDateTime, relativeTime } from '@/lib/format';
import { clipboard, ocr, system } from '@/lib/ipc';
import { accelLabel, assetUrl, modKey } from '@/lib/platform';
import { useSettings } from '@/lib/settings';
import { useClipItems } from '@/lib/queries';
import type { ClipItem, ClipType } from '@/lib/types';
import { Button, EmptyState, IconButton, SearchField, Select, Spinner } from '@/ui/controls';
import { ContextMenu, DropdownMenu, confirmDialog, notify, promptDialog, type MenuItemSpec } from '@/ui/overlays';
import { clipMenu, moveSnippet, snippetMenu } from '@/views/clipboard-panel/actions';
import { pausedUntilLabel, useClipStatus } from '@/views/clipboard-panel/clipStatus';
import { MaybeConcealed } from '@/views/clipboard-panel/Concealed';
import { type SnippetDraft, SnippetDialog } from '@/views/clipboard-panel/SnippetEditor';
import { useCardDrag, useKeyHeld, useMultiPick } from '@/views/clipboard-panel/cardGestures';
import { PickBar, usePickKeys } from '@/views/clipboard-panel/PickBar';
import { DeviceIcon, isDeviceKind } from '@/views/clipboard-panel/DeviceIcon';
import { OtpBody } from '@/views/clipboard-panel/OtpBody';
import { TranslateBox } from '@/views/translate/TranslateBox';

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
  const items = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const selectedIndex = items.findIndex((i) => i.id === selectedId);
  const selected = selectedIndex >= 0 ? items[selectedIndex] : undefined;

  // 多选（按住 Ctrl 点选 / 框选）和拖出去粘贴，和剪贴板面板一样（见 cardGestures）
  const { picked, toggle: togglePick, clear: clearPicks } = useMultiPick(listRef, true);
  const ctrlHeld = useKeyHeld('Control');
  const pickMode = ctrlHeld || picked.size > 0;
  useEffect(() => clearPicks(), [filter, group, debounced, snippetView, clearPicks]);
  const pickedInOrder = () => items.filter((i) => picked.has(i.id)).map((i) => i.id);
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
    estimateSize: () => 54,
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

  const moreMenu: MenuItemSpec[] = [
    { label: t('clip.newGroup'), icon: FolderPlus, onSelect: () => void createGroup() },
    { label: t('clip.snippet.new'), icon: TextQuote, onSelect: () => setSnippetDraft({ title: '', text: '' }) },
    { separator: true },
    // 暂停记录（只在内存里，重启就恢复）
    ...(clipStatus?.paused
      ? [{ label: t('clip.pause.resume'), onSelect: () => run(clipboard.resume()) }]
      : [
          { label: t('clip.pause.for10m'), icon: Pause, onSelect: () => run(clipboard.pause(10)) },
          { label: t('clip.pause.for1h'), onSelect: () => run(clipboard.pause(60)) },
          { label: t('clip.pause.untilResume'), onSelect: () => run(clipboard.pause(null)) },
        ]),
    ...(group !== 'all'
      ? [
          {
            label: t('clip.renameGroup'),
            onSelect: () => {
              const g = groups.data?.find((x) => String(x.id) === group);
              if (!g) return;
              void promptDialog({ title: t('clip.renameGroup'), initial: g.name }).then((n) => n?.trim() && run(clipboard.renameGroup(g.id, n.trim())));
            },
          },
          {
            label: t('clip.deleteGroup'),
            danger: true,
            onSelect: () => {
              run(clipboard.deleteGroup(Number(group)));
              setGroup('all');
            },
          },
        ]
      : []),
    { separator: true },
    { label: t('clip.clearKeep'), onSelect: () => void clear('unpinned') },
    { label: t('clip.clearAll'), danger: true, onSelect: () => void clear('everything') },
    { separator: true },
    { label: t('settings.openData'), onSelect: () => void system.openFolder('data') },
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
      <div className="page__head">
        <div>
          <h1 className="page__title">{t('nav.clipboard')}</h1>
          <div className="page__sub cn-numeric">
            {stats.data ? t('clip.stats', { total: stats.data.total.toLocaleString(), pinned: stats.data.pinned, favorite: stats.data.favorite }) : ' '}
          </div>
        </div>
        <PickBar count={picked.size} onCopy={copyPicked} onClear={clearPicks} onQueue={queuePicked} />
        <span className="page__spacer" />
        {snippetView && (
          <Button size="sm" icon={Plus} onClick={() => setSnippetDraft({ title: '', text: '' })}>
            {t('clip.snippet.new')}
          </Button>
        )}
        <SearchField value={keyword} onChange={setKeyword} placeholder={t('clip.search')} style={{ width: 240 }} />
        <DropdownMenu items={moreMenu}>
          <IconButton icon={MoreHorizontal} label={t('common.more')} />
        </DropdownMenu>
      </div>
      <div className="page__head" style={{ paddingBottom: 'var(--cn-space-3)' }}>
        <div className="chips">
          {FILTERS.map((f) => (
            <button
              key={f}
              type="button"
              className="chip"
              data-active={!snippetView && filter === f}
              onClick={() => {
                setSnippetView(false);
                setFilter(f);
              }}
            >
              {t(`clip.filter.${f}`)}
            </button>
          ))}
          {/* 常用片段：不随历史滚动、长期保留的文字 */}
          <button type="button" className="chip" data-active={snippetView} title={t('clip.snippet.hint')} onClick={() => setSnippetView(true)}>
            <TextQuote size={12} strokeWidth={2} style={{ marginRight: 4, verticalAlign: '-2px' }} />
            {t('clip.snippet.tab')}
            {stats.data?.snippets ? ` ${stats.data.snippets}` : ''}
          </button>
        </div>
        <span className="page__spacer" />
        {!snippetView && <Select
          value={group}
          width={140}
          options={[{ value: 'all', label: t('clip.allGroups') }, ...(groups.data ?? []).map((g) => ({ value: String(g.id), label: `${g.name} (${g.count})` }))]}
          onChange={setGroup}
        />}
      </div>
      {/* 暂停记录中、顺序粘贴还有几条没粘：一条提示，右边恢复 / 清空 */}
      {clipStatus?.paused && (
        <div className="clip-banner clip-banner--paused">
          <Pause size={14} strokeWidth={2.2} />
          <span>{pausedUntilLabel(clipStatus) ? t('clip.pause.until', { time: pausedUntilLabel(clipStatus) }) : t('clip.pause.paused')}</span>
          <Button size="sm" onClick={() => run(clipboard.resume())}>
            {t('clip.pause.resume')}
          </Button>
        </div>
      )}
      {!!clipStatus?.queue && (
        <div className="clip-banner">
          <ListOrdered size={14} strokeWidth={2.2} />
          <span>
            {t('clip.queue.remaining', { count: clipStatus.queue })}
            {pasteNextKey ? ` · ${accelLabel(pasteNextKey)}` : ''}
          </span>
          <Button size="sm" onClick={() => run(clipboard.queueClear())}>
            {t('clip.queue.clear')}
          </Button>
        </div>
      )}
      <div className="clip-page">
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
            <EmptyState icon={Clipboard} title={debounced ? t('clip.noMatch') : t('clip.empty')} description={debounced ? undefined : t('clip.emptyDesc')} />
          ) : (
            <div data-marquee-origin style={{ height: virt.getTotalSize(), position: 'relative' }}>
              {vItems.map((v) => {
                const it = items[v.index]!;
                const Icon = typeIcon[it.type];
                return (
                  <ContextMenu key={it.id} items={toMenuSpec(it, v.index)}>
                    <div
                      className="clip-row"
                      data-clip-id={it.id}
                      data-selected={it.id === selectedId}
                      data-picked={picked.has(it.id)}
                      data-dragging={draggingIds.has(it.id)}
                      style={{ transform: `translateY(${v.start}px)` }}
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
                          {picked.has(it.id) && <Check size={11} strokeWidth={3} />}
                        </button>
                      )}
                      <span className="clip-row__icon" style={it.type === 'color' ? { background: it.preview ?? undefined } : undefined}>
                        {it.type === 'image' ? <img src={assetUrl(it.thumbPath)} alt="" loading="lazy" decoding="async" /> : it.type !== 'color' && <Icon size={16} strokeWidth={1.5} />}
                      </span>
                      <div className="clip-row__main">
                        <div className="clip-row__text">
                          {it.snippet && it.snippetTitle && <strong style={{ marginRight: 6 }}>{it.snippetTitle}</strong>}
                          {it.concealed ? (
                            <MaybeConcealed concealed variant="line">
                              {(it.preview ?? '').replace(/\s+/g, ' ')}
                            </MaybeConcealed>
                          ) : it.type === 'image' ? (
                            t('clip.imageLabel', { w: it.width ?? 0, h: it.height ?? 0 })
                          ) : it.type === 'files' ? (
                            (it.preview ?? '').split('\n').join('、')
                          ) : it.type === 'otp' ? (
                            <OtpBody item={it} variant="line" />
                          ) : (
                            (it.preview ?? '').replace(/\s+/g, ' ')
                          )}
                        </div>
                        <div className="clip-row__sub">
                          {it.sourceIcon && <img src={assetUrl(it.sourceIcon)} alt="" />}
                          <span>{it.sourceApp ?? t('clip.unknownApp')}</span>
                          <span>·</span>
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
                        {it.pinned && <Pin size={12} strokeWidth={2} />}
                        {it.favorite && <Star size={12} strokeWidth={2} fill="currentColor" />}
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
        <ClipDetailPane item={selected} onChanged={refresh} onEditSnippet={editSnippet} />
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
  return (
    <aside className="clip-detail">
      <div className="clip-detail__content cn-selectable">
        {item.type === 'image' ? (
          <img src={assetUrl(item.filePath)} alt="" />
        ) : item.type === 'files' ? (
          item.files.map((f) => <div key={f}>{f}</div>)
        ) : item.type === 'color' ? (
          <div style={{ height: 120, borderRadius: 8, background: item.preview ?? undefined }} />
        ) : item.type === 'otp' ? (
          <OtpBody item={item} variant="detail" />
        ) : (
          <MaybeConcealed concealed={item.concealed}>{d?.contentText ?? item.preview}</MaybeConcealed>
        )}
        {translating && d?.contentText && !item.concealed && (
          <div style={{ marginTop: 12, borderTop: '0.5px solid var(--cn-separator)', minHeight: 180 }}>
            <TranslateBox text={d.contentText} compact />
          </div>
        )}
      </div>
      <div className="clip-detail__meta">
        <dl>
          <dt>{t('clip.meta.type')}</dt>
          <dd>
            {item.snippet ? `${t('clip.snippet.tab')} · ` : ''}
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
          <dt>{t('clip.meta.source')}</dt>
          <dd title={d?.sourceAppPath ?? ''}>{item.sourceApp ?? t('clip.unknownApp')}</dd>
          <dt>{t('clip.meta.created')}</dt>
          <dd>{formatDateTime(item.createdAt)}</dd>
          <dt>{t('clip.meta.used')}</dt>
          <dd>{formatDateTime(item.lastUsedAt)}</dd>
        </dl>
        {item.truncated && <p className="set-note">{t('clip.truncated')}</p>}
        <textarea
          className="cn-textarea"
          style={{ marginTop: 12, minHeight: 56 }}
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
