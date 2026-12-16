// 截图库：每次截图都会存一份，按日期分组浏览；双击用编辑器打开。

import { CloudUpload, Copy, Download, FolderOpen, Images, PenLine, Pin, ScanText, Star, Trash2 } from 'lucide-react';
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { dayGroup, formatBytes, formatDateTime } from '@/lib/format';
import { editor, library, upload } from '@/lib/ipc';
import { assetUrl, modKey } from '@/lib/platform';
import { useShots } from '@/lib/queries';
import type { Shot } from '@/lib/types';
import { Button, EmptyState, SearchField, Spinner } from '@/ui/controls';
import { ContextMenu, confirmDialog, notify, Tooltip } from '@/ui/overlays';
import { useCardDrag, useKeyHeld, useMultiPick } from '@/views/clipboard-panel/cardGestures';
import { ghostItem, PickBar, PickCheck, usePickKeys } from '@/views/clipboard-panel/PickBar';

type Filter = 'all' | 'favorite' | 'longshot' | 'gif';

export function LibraryPage() {
  const { t } = useTranslation();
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
  const total = query.data?.pages[0]?.total ?? 0;

  const groups = useMemo(() => {
    const out: { title: string; items: Shot[] }[] = [];
    for (const s of shots) {
      const title = dayGroup(s.createdAt);
      const last = out[out.length - 1];
      if (last?.title === title) last.items.push(s);
      else out.push({ title, items: [s] });
    }
    return out;
  }, [shots]);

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

  // 多选（按住 Ctrl 点选 / 框选）、复制、拖出窗口粘贴，和剪贴板一样（见 cardGestures）
  const bodyRef = useRef<HTMLDivElement>(null);
  const { picked, toggle: togglePick, clear: clearPicks } = useMultiPick(bodyRef, true);
  const ctrlHeld = useKeyHeld('Control');
  const pickMode = ctrlHeld || picked.size > 0;
  useEffect(() => clearPicks(), [filter, debounced, clearPicks]);
  const pickedInOrder = () => shots.filter((s) => picked.has(s.id)).map((s) => s.id);
  const copyPicked = () => {
    const ids = pickedInOrder();
    if (ids.length) run(library.copyMany(ids).then(() => notify.success(t('clip.copiedMany', { count: ids.length }))));
  };
  usePickKeys(picked.size, copyPicked, clearPicks);
  const { dragging, onPointerDown } = useCardDrag({
    idsFor: (id) => (picked.has(id) ? pickedInOrder() : [id]),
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

  const remove = async (shot: Shot) => {
    if (await confirmDialog({ title: t('library.deleteTitle'), body: t('library.deleteBody'), confirmLabel: t('common.delete'), danger: true })) {
      run(library.remove([shot.id]));
    }
  };

  // 卡片的回调都走这个不变的对象（里面转给每次渲染的最新版本），卡片才能 memo：
  // 鼠标移到一张 GIF 上、选中一张、按住 Ctrl 时，只有变了的那几张重新渲染，不是整页
  const latest = useRef({ run, remove, setSelected, setPlaying, togglePick, onPointerDown });
  latest.current = { run, remove, setSelected, setPlaying, togglePick, onPointerDown };
  const actions = useMemo<ShotActions>(
    () => ({
      run: (p) => latest.current.run(p),
      remove: (shot) => void latest.current.remove(shot),
      select: (id) => latest.current.setSelected(id),
      hover: (id, inside) => latest.current.setPlaying((p) => (inside ? id : p === id ? null : p)),
      togglePick: (id) => latest.current.togglePick(id),
      pointerDown: (e, id) => latest.current.onPointerDown(e, id),
    }),
    [],
  );

  return (
    <section className="page">
      <div className="page__head">
        <div>
          <h1 className="page__title">{t('nav.library')}</h1>
          <div className="page__sub">{t('library.count', { count: total })}</div>
        </div>
        <PickBar count={picked.size} onCopy={copyPicked} onClear={clearPicks} />
        <span className="page__spacer" />
        <div className="chips">
          {(['all', 'favorite', 'longshot', 'gif'] as Filter[]).map((f) => (
            <button key={f} type="button" className="chip" data-active={filter === f} onClick={() => setFilter(f)}>
              {t(`library.filter.${f}`)}
            </button>
          ))}
        </div>
        <SearchField value={keyword} onChange={setKeyword} placeholder={t('library.search')} style={{ width: 220 }} />
      </div>
      <div ref={bodyRef} className="page__body page__body--pickable" onClick={() => setSelected(null)}>
        {query.isLoading ? (
          <div className="load-more">
            <Spinner size={20} />
          </div>
        ) : shots.length === 0 ? (
          <EmptyState
            icon={Images}
            title={debounced ? t('library.noMatch') : t('library.empty')}
            description={debounced ? t('library.noMatchDesc') : t('library.emptyDesc')}
          />
        ) : (
          groups.map((g) => (
            <div key={g.title} className="lib-group">
              <div className="lib-group__title">{g.title}</div>
              <div className="lib-grid">
                {g.items.map((s, i) => (
                  <ShotCard
                    key={s.id}
                    shot={s}
                    index={i}
                    selected={selected === s.id}
                    picked={picked.has(s.id)}
                    dragging={draggingIds.has(s.id)}
                    pickMode={pickMode}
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

/** 卡片回调（不变的一个对象，见 LibraryPage 里的 actions） */
type ShotActions = {
  run: (p: Promise<unknown>) => void;
  remove: (shot: Shot) => void;
  select: (id: number) => void;
  /** 鼠标进 / 出一张 GIF：进来就播它，出去时还是它就停 */
  hover: (id: number, inside: boolean) => void;
  togglePick: (id: number) => void;
  pointerDown: (e: React.PointerEvent<HTMLElement>, id: number) => void;
};

const ShotCard = memo(function ShotCard({
  shot: s,
  index,
  selected,
  picked,
  dragging,
  pickMode,
  playing,
  actions,
}: {
  shot: Shot;
  index: number;
  selected: boolean;
  picked: boolean;
  dragging: boolean;
  pickMode: boolean;
  /** 鼠标停在上面、正在播放的 GIF */
  playing: boolean;
  actions: ShotActions;
}) {
  const { t } = useTranslation();
  // GIF 是动图：不能进编辑器、不能另存成图片；复制是按文件复制，贴图、识字用第一帧
  const menu = [
    ...(s.kind === 'gif' ? [] : [{ label: t('library.edit'), icon: PenLine, onSelect: () => actions.run(editor.openShot(s.id)) }]),
    { label: t('library.copy'), icon: Copy, onSelect: () => actions.run(library.copy(s.id)) },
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
    { label: t('common.delete'), icon: Trash2, danger: true, onSelect: () => actions.remove(s) },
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
          if (!modKey(e)) actions.select(s.id);
        }}
        onDoubleClick={(e) => !modKey(e) && actions.run(s.kind === 'gif' ? library.reveal(s.id) : editor.openShot(s.id))}
        onPointerDown={(e) => actions.pointerDown(e, s.id)}
        onMouseEnter={s.kind === 'gif' ? () => actions.hover(s.id, true) : undefined}
        onMouseLeave={s.kind === 'gif' ? () => actions.hover(s.id, false) : undefined}
        title={formatDateTime(s.createdAt)}
      >
        {pickMode && <PickCheck checked={picked} onToggle={() => actions.togglePick(s.id)} />}
        <div className="shot__thumb">
          {/* GIF 平时是第一帧的缩略图，鼠标移上去才播（一页动图一起播太吵，也费电） */}
          <img src={assetUrl(playing ? s.filePath : (s.thumbPath ?? s.filePath))} alt="" loading="lazy" decoding="async" draggable={false} />
        </div>
        <div className="shot__meta">
          <span>{s.sourceApp ?? formatDateTime(s.createdAt).slice(11)}</span>
          <span className="cn-numeric">
            {s.width}×{s.height}
          </span>
          <span>{formatBytes(s.sizeBytes)}</span>
        </div>
        <div className="shot__badge">
          {s.kind === 'longshot' && <span>{t('library.longshot')}</span>}
          {s.kind === 'gif' && <span>GIF</span>}
          {s.favorite && (
            <span>
              <Star size={10} fill="currentColor" strokeWidth={0} />
            </span>
          )}
        </div>
        <div className="shot__hover" onClick={(e) => e.stopPropagation()}>
          <Tooltip content={t('library.copy')}>
            <button type="button" onClick={() => actions.run(library.copy(s.id))}>
              <Copy size={13} strokeWidth={1.75} />
            </button>
          </Tooltip>
          <Tooltip content={t('library.pin')}>
            <button type="button" onClick={() => actions.run(library.pin(s.id))}>
              <Pin size={13} strokeWidth={1.75} />
            </button>
          </Tooltip>
          <Tooltip content={t('library.ocr')}>
            <button type="button" onClick={() => actions.run(library.ocr(s.id))}>
              <ScanText size={13} strokeWidth={1.75} />
            </button>
          </Tooltip>
        </div>
      </div>
    </ContextMenu>
  );
});
