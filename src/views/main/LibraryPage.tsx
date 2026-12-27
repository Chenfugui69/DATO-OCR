// 截图库：每次截图都会存一份，按天分组浏览；双击用编辑器打开。
// 顶栏可以切到多选，按日期和当前筛选结果批量处理已加载的截图。

import './librarySelection.css';
import { CloudUpload, Copy, Crop, Download, FolderOpen, Images, ListChecks, PenLine, Pin, ScanText, Star, Trash2 } from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import { dayLabel, formatBytes, formatDateTime } from '@/lib/format';
import { capture, editor, library, upload } from '@/lib/ipc';
import { accelLabel, assetUrl, isMac, modKey } from '@/lib/platform';
import { useShots } from '@/lib/queries';
import { useSettings } from '@/lib/settings';
import type { Shot } from '@/lib/types';
import { Button, EmptyState, Spinner } from '@/ui/controls';
import { ContextMenu, confirmDialog, notify, Tooltip } from '@/ui/overlays';
import { pickOrder } from '@/views/clipboard-panel/pickOrder';
import { useCardDrag, useKeyHeld, useMultiPick } from '@/views/clipboard-panel/cardGestures';
import { ghostItem, PickCheck } from '@/views/clipboard-panel/PickBar';

import { PageSearch } from './PageSearch';
import { BarTitle } from './PageTitle';
import { extendSelection, shotShortcut } from './librarySelection';
import { useHeadEdge, useTopOnChange } from './useHeadEdge';

type Filter = 'all' | 'favorite' | 'longshot' | 'gif';

export function LibraryPage() {
  const { t } = useTranslation();
  /** 现在的截图快捷键：空状态里告诉人按哪个键，清空了就换一种说法 */
  const captureKey = useSettings()?.hotkeys.capture;
  const [keyword, setKeyword] = useState('');
  const [debounced, setDebounced] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [selected, setSelected] = useState<number | null>(null);
  /** 鼠标停在上面、正在播放的那张 GIF */
  const [playing, setPlaying] = useState<number | null>(null);
  const sentinel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(keyword.trim()), 250);
    return () => window.clearTimeout(id);
  }, [keyword]);

  const query = useShots({
    keyword: debounced || undefined,
    favoriteOnly: filter === 'favorite',
    kind: filter === 'longshot' || filter === 'gif' ? filter : null,
  });
  const shots = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);

  const groups = useMemo(() => {
    const out: { title: string; items: Shot[] }[] = [];
    for (const s of shots) {
      const title = dayLabel(s.createdAt);
      const last = out[out.length - 1];
      if (last?.title === title) last.items.push(s);
      else out.push({ title, items: [s] });
    }
    return out;
  }, [shots]);

  // 每天几张。最后一天的可能还没全拉出来，数不准就先不写
  const counts = useMemo(
    () => new Map((query.hasNextPage ? groups.slice(0, -1) : groups).map((g) => [g.title, t('library.dayCount', { count: g.items.length })])),
    [groups, query.hasNextPage, t],
  );

  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting) && query.hasNextPage && !query.isFetchingNextPage) void query.fetchNextPage();
    });
    io.observe(el);
    return () => io.disconnect();
  }, [query]);

  const run = (p: Promise<unknown>) => void p.catch(notify.error);

  // 顶栏盖在列表上面，滚起来之后底下垫一条玻璃（见 useHeadEdge）
  const pageRef = useRef<HTMLElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  useHeadEdge(pageRef, barRef, bodyRef);
  useTopOnChange(bodyRef, `${filter} ${debounced}`, query.isPlaceholderData);

  // 第一屏的图错开着浮上来；放完（最晚一张 240ms 开始、放 240ms）就摘掉，之后滚出来的、换筛选换出来的直接显示
  const [intro, setIntro] = useState(true);
  const hasShots = shots.length > 0;
  useEffect(() => {
    if (!intro || !hasShots) return;
    const id = window.setTimeout(() => setIntro(false), 600);
    return () => window.clearTimeout(id);
  }, [intro, hasShots]);

  // 多选：点「多选」，或者按住 Ctrl（macOS 上 ⌘）点选、框选；复制、拖出窗口粘贴和剪贴板一样（见 cardGestures）。
  // 切换筛选时，旧结果会暂时留在屏幕上。不能把它们当作新筛选下的截图来删。
  const [manualPick, setManualPick] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const deleteLock = useRef(false);
  const ready = !deleting && !query.isPlaceholderData && keyword.trim() === debounced;
  const { picked, setPicked, toggle, clear: clearPicks } = useMultiPick(bodyRef, ready);
  const pickHeld = useKeyHeld('Pick');
  const pickRanks = useMemo(() => pickOrder(picked, shots), [picked, shots]);
  /** 勾上的，按勾选的先后。复制、拖出去都按这个顺序，和圈里的数字对得上 */
  const ids = useMemo(() => [...pickRanks.keys()], [pickRanks]);
  const picking = manualPick || ids.length > 0;
  const allLoaded = hasShots && ids.length === shots.length;
  const exitPick = useCallback(() => {
    clearPicks();
    setSelected(null);
    setManualPick(false);
  }, [clearPicks]);
  useEffect(() => exitPick(), [filter, keyword, exitPick]);
  const selectAll = () => {
    setManualPick(true);
    setPicked(extendSelection(shots, ids));
  };
  const togglePick = (id: number, shift: boolean) => {
    if (!ready) return;
    setManualPick(true);
    if (shift) setPicked(extendSelection(shots, ids, { from: picking ? ids.at(-1) ?? null : selected, to: id }));
    else toggle(id);
  };
  const copyPicked = () => {
    if (ids.length) run(library.copyMany(ids).then(() => notify.success(t('clip.copiedMany', { count: ids.length }))));
  };
  const { dragging, onPointerDown } = useCardDrag({
    idsFor: (id) => (picked.has(id) ? ids : [id]),
    itemsFor: (ids) =>
      ids
        .map((id) => shots.find((s) => s.id === id))
        .filter((s): s is Shot => !!s)
        .map((s) =>
          ghostItem({ id: s.id, type: 'image', filePath: s.filePath, thumbPath: s.thumbPath ?? s.filePath, width: s.width, height: s.height, sourceApp: s.sourceApp, lastUsedAt: s.createdAt }),
        ),
    onDropOutside: (ids) => run(library.dropPaste(ids)),
  });
  const draggingIds = new Set(dragging ?? []);

  // 对话框、操作和反馈都用同一批 ID。确认中途即使新截图入库，也不会扩大删除范围。
  const remove = async (single?: number) => {
    const targets = single === undefined ? ids : [single];
    if (deleteLock.current || !ready || !targets.length) return;
    deleteLock.current = true;
    try {
      const count = targets.length;
      const chosen = new Set(targets);
      const favorites = shots.filter((s) => s.favorite && chosen.has(s.id)).length;
      const confirmed = await confirmDialog({
        title: count === 1 ? t('library.deleteTitle') : t('library.deleteManyTitle', { count }),
        body: (favorites ? t('library.includingFavorites', { count: favorites }) + ' ' : '') + t('library.deleteBody'),
        confirmLabel: t('common.delete'),
        danger: true,
      });
      if (!confirmed) return;
      setDeleting(true);
      await library.remove(targets);
      if (single === undefined) exitPick();
      else setSelected((id) => (id !== null && chosen.has(id) ? null : id));
      if (count > 1) notify.success(t('library.deletedMany'));
    } catch (error) {
      notify.error(error);
    } finally {
      deleteLock.current = false;
      setDeleting(false);
    }
  };

  // 监听只挂一次，按键来了再转给最新的这份。跟着渲染重挂会丢键：⌘ 按着切回窗口再按 C，这一下先让勾选圈冒出来，
  // 重新渲染时旧监听已经摘掉，新监听又赶不上
  const onKey = useRef<(e: KeyboardEvent) => void>(() => undefined);
  onKey.current = (e) => {
    if (!ready || dragging || e.defaultPrevented || deleteLock.current) return;
    if (document.activeElement?.closest('input, textarea, select, [contenteditable]')) return;
    const action = shotShortcut(e, isMac, picking, ids.length);
    if (!action || document.querySelector('[role="dialog"], [role="menu"], [role="alertdialog"]')) return;
    if (action === 'selectAll' && !hasShots) return;
    if (action === 'copy' && window.getSelection()?.toString()) return;
    e.preventDefault();
    if (action === 'selectAll') selectAll();
    if (action === 'copy') copyPicked();
    if (action === 'cancel') exitPick();
    if (action === 'delete') void remove();
  };
  useEffect(() => {
    const listen = (e: KeyboardEvent) => onKey.current(e);
    window.addEventListener('keydown', listen);
    return () => window.removeEventListener('keydown', listen);
  }, []);

  // 卡片的回调都走这个不变的对象（里面转给每次渲染的最新版本），卡片才能 memo：
  // 鼠标移到一张 GIF 上、选中一张、按住 Ctrl 时，只有变了的那几张重新渲染，不是整页
  const latest = useRef({ run, remove, setSelected, setPlaying, togglePick, onPointerDown, copyPicked });
  latest.current = { run, remove, setSelected, setPlaying, togglePick, onPointerDown, copyPicked };
  const actions = useMemo<ShotActions>(
    () => ({
      run: (p) => latest.current.run(p),
      remove: (id) => void latest.current.remove(id),
      copyPicked: () => latest.current.copyPicked(),
      select: (id) => latest.current.setSelected(id),
      hover: (id, inside) => latest.current.setPlaying((p) => (inside ? id : p === id ? null : p)),
      togglePick: (id, shift) => latest.current.togglePick(id, shift),
      pointerDown: (e, id) => latest.current.onPointerDown(e, id),
    }),
    [],
  );

  return (
    <section ref={pageRef} className="page page--under" aria-label={t('nav.library')}>
      <div ref={barRef} className="lib-bar lib-bar--below edge-glass library-tools" data-picking={picking} data-tauri-drag-region>
        {picking ? (
          <>
            <span className="library-tools__count cn-numeric" role="status">{t('clip.pickedCount', { count: ids.length })}</span>
            <Button
              variant="ghost"
              disabled={!ready || !hasShots}
              onClick={() => {
                if (!allLoaded) selectAll();
                else {
                  setManualPick(true);
                  clearPicks();
                }
              }}
            >
              {allLoaded ? t('library.deselect') : query.hasNextPage ? t('library.selectLoaded') : t('library.selectAll')}
            </Button>
            <span className="page__spacer" data-tauri-drag-region />
            <Button variant="ghost" icon={Copy} disabled={!ready || !ids.length} onClick={copyPicked}>
              {t('library.copy')}
            </Button>
            <Button variant="danger" icon={Trash2} loading={deleting} disabled={!ready || !ids.length} onClick={() => void remove()}>
              {t('common.delete')}
            </Button>
            <Button variant="ghost" disabled={deleting} onClick={exitPick}>{t('common.cancel')}</Button>
          </>
        ) : (
          <>
            <div className="chips">
              {(['all', 'favorite', 'longshot', 'gif'] as Filter[]).map((f) => (
                <button key={f} type="button" className="chip" data-active={filter === f} aria-pressed={filter === f} onClick={() => setFilter(f)}>
                  {t(`library.filter.${f}`)}
                </button>
              ))}
            </div>
            <span className="page__spacer" data-tauri-drag-region />
            <PageSearch value={keyword} onChange={setKeyword} placeholder={t('library.search')} />
            <Button variant="ghost" icon={ListChecks} disabled={!hasShots || !ready} onClick={() => setManualPick(true)}>
              {t('library.multiSelect')}
            </Button>
            <Button variant="primary" icon={Crop} onClick={() => run(capture.start('normal'))}>
              {t('library.new')}
            </Button>
          </>
        )}
        <CurrentDay scroller={bodyRef} head={barRef} groups={groups} counts={counts} />
      </div>
      <div ref={bodyRef} className="page__body page__body--pickable" data-intro={intro} aria-busy={deleting} onClick={() => setSelected(null)}>
        {query.isLoading ? (
          <div className="load-more">
            <Spinner size={20} />
          </div>
        ) : shots.length === 0 ? (
          <>
            {/* 没有日期可写，标题就是页面的名字：和另外三个记录页一样高，切过来空状态不会上下跳 */}
            <header className="lib-group__head">
              <h1 className="page__title">{t('nav.library')}</h1>
            </header>
            <EmptyState
              icon={Images}
              // 只是这个筛选下没有（比如还没收藏过）：不说「还没有截图」
              title={debounced || filter !== 'all' ? t('library.noMatch') : t('library.empty')}
              description={debounced ? t('library.noMatchDesc') : filter !== 'all' ? undefined : captureKey ? t('library.emptyDesc', { key: accelLabel(captureKey) }) : t('library.emptyDescNoKey')}
            />
          </>
        ) : (
          groups.map((g) => (
            <div key={g.title} className="lib-group">
              <header className="lib-group__head">
                <h2 className="page__title">{g.title}</h2>
                {counts.has(g.title) && <span className="cn-numeric">{counts.get(g.title)}</span>}
              </header>
              <div className="lib-grid" data-day={g.title}>
                {g.items.map((s, i) => (
                  <ShotCard
                    key={s.id}
                    shot={s}
                    index={i}
                    selected={!picking && selected === s.id}
                    picked={picked.has(s.id)}
                    pickIndex={pickRanks.get(s.id)}
                    dragging={draggingIds.has(s.id)}
                    picking={picking}
                    showCheck={picking || (pickHeld && ready)}
                    playing={playing === s.id}
                    actions={actions}
                  />
                ))}
              </div>
            </div>
          ))
        )}
        <div ref={sentinel} className="load-more">
          {query.isFetchingNextPage && <Spinner size={16} />}
          {!query.hasNextPage && shots.length > 30 && <Button variant="ghost" size="sm" disabled>{t('library.end')}</Button>}
        </div>
      </div>
    </section>
  );
}

/** 小日期那一行伸到顶栏下面多少（main.css 的 .bar-title[data-below]） */
const DAY_BELOW = 20;

/**
 * 大标题滚走之后，顶栏底下写着现在看的是哪天。大标题正从那里经过时没有，免得两个日期叠在一起。
 * 单独一个组件：换天时只有这一行重新渲染，不带上整页的卡片
 */
function CurrentDay({
  scroller,
  head,
  groups,
  counts,
}: {
  scroller: RefObject<HTMLDivElement | null>;
  head: RefObject<HTMLDivElement | null>;
  groups: { title: string }[];
  counts: ReadonlyMap<string, string>;
}) {
  const [day, setDay] = useState('');
  useEffect(() => {
    const body = scroller.current;
    const bar = head.current;
    if (!body || !bar) return;
    let io: IntersectionObserver | undefined;
    const watch = () => {
      io?.disconnect();
      // 只盯小日期下沿那一条线：哪天的图压着它，看的就是哪天
      const line = bar.offsetHeight + DAY_BELOW;
      const hit = new Set<Element>();
      io = new IntersectionObserver(
        (entries) => {
          for (const e of entries) {
            if (e.isIntersecting) hit.add(e.target);
            else hit.delete(e.target);
          }
          const [grid] = hit;
          setDay((grid instanceof HTMLElement && grid.dataset.day) || '');
        },
        { root: body, rootMargin: `${-line}px 0px ${Math.min(0, line + 1 - body.clientHeight)}px 0px` },
      );
      for (const grid of body.querySelectorAll('.lib-grid')) io.observe(grid);
    };
    // 窗口变大变小、筛选折成两行，那条线就挪了地方。挂上时也会先来一次，不用另外调
    const resized = new ResizeObserver(watch);
    resized.observe(body);
    resized.observe(bar);
    // 筛得一张都不剩：没有东西可盯，不会再有回调
    if (groups.length === 0) setDay('');
    return () => {
      resized.disconnect();
      io?.disconnect();
    };
  }, [scroller, head, groups]);

  // 淡出的时候字还留着上一个，不是先没了再淡
  const shown = useRef('');
  if (day) shown.current = day;
  return <BarTitle title={shown.current} count={counts.get(shown.current)} below on={!!day} />;
}

/** 卡片回调（不变的一个对象，见 LibraryPage 里的 actions） */
type ShotActions = {
  run: (p: Promise<unknown>) => void;
  remove: (single?: number) => void;
  copyPicked: () => void;
  select: (id: number) => void;
  /** 鼠标进 / 出一张 GIF：进来就播它，出去时还是它就停 */
  hover: (id: number, inside: boolean) => void;
  togglePick: (id: number, shift: boolean) => void;
  pointerDown: (e: React.PointerEvent<HTMLElement>, id: number) => void;
};

const ShotCard = memo(function ShotCard({
  shot: s,
  index,
  selected,
  picked,
  pickIndex,
  dragging,
  picking,
  showCheck,
  playing,
  actions,
}: {
  shot: Shot;
  index: number;
  selected: boolean;
  picked: boolean;
  /** 第几个勾的，没勾是 undefined */
  pickIndex?: number;
  dragging: boolean;
  /** 在多选：点一下是勾，不是选中，双击也不打开 */
  picking: boolean;
  /** 画不画勾选圈：在多选，或者正按着能点选的键 */
  showCheck: boolean;
  /** 鼠标停在上面、正在播放的 GIF */
  playing: boolean;
  actions: ShotActions;
}) {
  const { t } = useTranslation();
  // GIF 是动图：不能进编辑器、不能另存成图片；复制是按文件复制，贴图、识字用第一帧
  const menu = [
    ...(s.kind === 'gif' ? [] : [{ label: t('library.edit'), icon: PenLine, onSelect: () => actions.run(editor.openShot(s.id)) }]),
    picked
      ? { label: t('library.copySelected'), icon: Copy, onSelect: actions.copyPicked }
      : { label: t('library.copy'), icon: Copy, onSelect: () => actions.run(library.copy(s.id)) },
    { label: t('library.pin'), icon: Pin, onSelect: () => actions.run(library.pin(s.id)) },
    { label: t('library.ocr'), icon: ScanText, onSelect: () => actions.run(library.ocr(s.id)) },
    { separator: true },
    ...(s.kind === 'gif' ? [] : [{ label: t('library.saveAs'), icon: Download, onSelect: () => actions.run(library.saveAs(s.id)) }]),
    // 只在点了才传（设置 → 截图 → 上传 里配的图床），成功后链接在剪贴板里
    {
      label: t('upload.copyLink'),
      icon: CloudUpload,
      onSelect: () => {
        notify.info(t('upload.uploading'));
        actions.run(upload.shot(s.id));
      },
    },
    { label: t('library.reveal'), icon: FolderOpen, onSelect: () => actions.run(library.reveal(s.id)) },
    { label: s.favorite ? t('library.unfavorite') : t('library.favorite'), icon: Star, onSelect: () => actions.run(library.setFavorite(s.id, !s.favorite)) },
    { separator: true },
    { label: picked ? t('library.deleteSelected') : t('common.delete'), icon: Trash2, danger: true, onSelect: () => actions.remove(picked ? undefined : s.id) },
  ];

  return (
    <ContextMenu items={menu}>
      <div
        className="shot"
        data-clip-id={s.id}
        data-selected={selected}
        data-picked={picked}
        data-dragging={dragging}
        style={{ animationDelay: `${Math.min(index, 8) * 30}ms` }}
        onClick={(e) => {
          e.stopPropagation();
          if (modKey(e)) return;
          if (picking || e.shiftKey) {
            if (e.detail < 2) actions.togglePick(s.id, e.shiftKey);
          } else actions.select(s.id);
        }}
        onDoubleClick={(e) => !picking && !modKey(e) && !e.shiftKey && actions.run(s.kind === 'gif' ? library.reveal(s.id) : editor.openShot(s.id))}
        onPointerDown={(e) => actions.pointerDown(e, s.id)}
        onMouseEnter={s.kind === 'gif' ? () => actions.hover(s.id, true) : undefined}
        onMouseLeave={s.kind === 'gif' ? () => actions.hover(s.id, false) : undefined}
        title={`${formatDateTime(s.createdAt)} · ${s.width}×${s.height} · ${formatBytes(s.sizeBytes)}`}
      >
        {showCheck && <PickCheck checked={picked} index={pickIndex} onToggle={() => actions.togglePick(s.id, false)} />}
        <div className="shot__thumb">
          {/* GIF 平时是第一帧的缩略图，鼠标移上去才播（一页动图一起播太吵，也费电） */}
          <img src={assetUrl(playing ? s.filePath : (s.thumbPath ?? s.filePath))} alt="" loading="lazy" decoding="async" draggable={false} />
          <div className="shot__badge">
            {s.kind === 'longshot' && <span>{t('library.longshot')}</span>}
            {s.kind === 'gif' && <span>GIF</span>}
            {s.favorite && (
              <span>
                <Star size={12} fill="currentColor" strokeWidth={0} />
              </span>
            )}
          </div>
          {/* 空的 title：停在按钮上时只出按钮自己的提示，不再叠一个整张图的 */}
          <div className="shot__hover" title="" onClick={(e) => e.stopPropagation()}>
            <Tooltip content={t('library.copy')}>
              <button type="button" aria-label={t('library.copy')} onClick={() => actions.run(library.copy(s.id))}>
                <Copy size={14} strokeWidth={2} />
              </button>
            </Tooltip>
            <Tooltip content={t('library.pin')}>
              <button type="button" aria-label={t('library.pin')} onClick={() => actions.run(library.pin(s.id))}>
                <Pin size={14} strokeWidth={2} />
              </button>
            </Tooltip>
            <Tooltip content={t('library.ocr')}>
              <button type="button" aria-label={t('library.ocr')} onClick={() => actions.run(library.ocr(s.id))}>
                <ScanText size={14} strokeWidth={2} />
              </button>
            </Tooltip>
          </div>
        </div>
        {/* 存下来的文件名是一串随机字符，写出来没用：写是从哪个应用截的，不知道来源的写它是什么 */}
        <div className="shot__meta">
          <span className="cn-truncate">{s.sourceApp ?? (s.kind === 'gif' ? 'GIF' : t(s.kind === 'longshot' ? 'library.longshot' : 'nav.capture'))}</span>
          <span className="cn-numeric">{formatDateTime(s.createdAt).slice(11)}</span>
        </div>
      </div>
    </ContextMenu>
  );
});
