import './collage.css';

import { getCurrentWindow } from '@tauri-apps/api/window';
import { ArrowLeft, Check, Columns2, Pencil, Pin, RotateCcw, Rows2, Save, Undo2, type LucideIcon } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { useElementSize } from '@/lib/hooks';
import { editor } from '@/lib/ipc';
import { keyLabel, shotUrl } from '@/lib/platform';
import type { EditorCollage } from '@/lib/types';
import { Button, IconButton } from '@/ui/controls';
import { notify, Tooltip } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

import { fitLayout, initialTiles, layoutBounds, moveTile, pack, previewRect, sameLayout, type Tile } from './collageLayout';
import { historyKey, isHeld, tooLongToPaste } from './keys';
import { redo, startSteps, step, undo } from './steps';

interface Drag {
  id: number;
  index: number;
  x: number;
  y: number;
  view: ReturnType<typeof fitLayout>;
  preview: Tile[];
}

type Output = 'copy' | 'pin' | 'save' | 'annotate' | 'cancelCollage';

const placementsOf = (tiles: Tile[]) => tiles.map(({ index, x, y }) => ({ index, x, y }));

/** `canReturn`：从标注选图过来的，按 Esc 回去接着画。截图多选来的没有原图可回 */
export function CollageEditor({ docId, collage, canReturn }: { docId: string; collage: EditorCollage; canReturn: boolean }) {
  const { t, i18n } = useTranslation();
  const board = useRef<HTMLDivElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const controls = useRef<HTMLElement>(null);
  const room = useElementSize(board, { width: 640, height: 320 });
  const [steps, setSteps] = useState(() => startSteps(initialTiles(collage)));
  const [drag, setDrag] = useState<Drag | null>(null);
  const [busy, setBusy] = useState<Output | null>(null);
  const [loaded, setLoaded] = useState(() => new Set<number>());
  const [failed, setFailed] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);

  const tiles = steps.now;
  const shown = drag?.preview ?? tiles;
  const active = shown.at(-1)!.index;
  const bounds = layoutBounds(shown, collage.padding);
  const view = drag?.view ?? fitLayout(bounds, room, window.devicePixelRatio);
  const position = (rect: typeof bounds) => previewRect(rect, view, window.devicePixelRatio);
  const [r, g, b, a] = collage.fill;
  const fill = a ? 'rgb(' + [r, g, b].join(',') + ')' : undefined;
  const locked = !!busy || !!drag;
  const ready = !locked && loaded.size === collage.pieces.length && !failed;

  function commit(next: Tile[], nudge?: { index: number; at: number }) {
    if (!sameLayout(tiles, next)) setSteps((s) => step(s, next, nudge));
  }

  // 没输出就关窗、退出时，后端按现在的摆法替用户存一份。没报上去的话它照截图时的位置存，不用提示
  useEffect(() => {
    editor.arranged(docId, placementsOf(tiles)).catch(() => undefined);
  }, [docId, tiles]);

  // 块多的时候缩略图条要横着滚：选中的那块在外面就滚出来
  useEffect(() => {
    strip.current?.children[active]?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
  }, [active]);

  // 窗口窄、文字又长（英文）时按钮条放不下：几个带字的只留图标。先照写着字的排，量出要多宽，画出来之前就定好
  const [full, setFull] = useState<{ width: number; language: string } | null>(null);
  const tight = full?.language === i18n.language && room.width - 24 < full.width;
  useLayoutEffect(() => {
    if (!tight && controls.current) setFull({ width: controls.current.scrollWidth, language: i18n.language });
  }, [tight, i18n.language]);

  function start(e: PointerEvent, index: number) {
    if (e.button !== 0 || !e.isPrimary || locked) return;
    e.preventDefault();
    // 把指针交给固定的父元素，拖动导致图层顺序变化时也不会丢掉捕获。
    board.current?.setPointerCapture(e.pointerId);
    setDrag({ id: e.pointerId, index, x: e.clientX, y: e.clientY, view, preview: moveTile(tiles, index, 0, 0) });
  }

  function move(e: PointerEvent, end: boolean) {
    if (!drag || drag.id !== e.pointerId) return;
    const dx = e.clientX - drag.x;
    const dy = e.clientY - drag.y;
    const click = Math.hypot(dx, dy) < 2;
    const threshold = e.altKey || click ? 0 : 6 / drag.view.scale;
    const preview = moveTile(tiles, drag.index, click ? 0 : dx / drag.view.scale, click ? 0 : dy / drag.view.scale, threshold);
    if (end) {
      commit(preview);
      setDrag(null);
    } else setDrag({ ...drag, preview });
  }

  async function finish(action: Output, close = false) {
    if (action === 'cancelCollage' ? locked || !canReturn : !ready) return;
    setBusy(action);
    try {
      const placements = action === 'cancelCollage' ? undefined : placementsOf(tiles);
      await editor.finish({ docId, action, annotationAt: null, placements }, new Uint8Array());
      if (close && alive.current) await editor.done(docId);
    } catch (err) {
      notify.error(err);
    } finally {
      setBusy(null);
    }
  }

  /** 「完成」/ 回车：复制后关窗。太长的很多程序粘贴不了，改为保存，和图片编辑窗口一样 */
  function done() {
    if (!ready) return;
    if (tooLongToPaste(bounds.height)) {
      notify.info(t('editor.tooLongSave'));
      void finish('save');
    } else void finish('copy', true);
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isHeld(e)) return void e.preventDefault();
      const history = historyKey(e);
      const ctrl = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();
      if (key === 'escape' && drag) {
        setDrag(null);
        if (board.current?.hasPointerCapture(drag.id)) board.current.releasePointerCapture(drag.id);
        return;
      }
      if (locked) return;
      // 按住不放的 Esc 不算：刚取消了拖动，接着就把整个排版丢了
      if (key === 'escape' && canReturn && !e.repeat) void finish('cancelCollage');
      else if (history) setSteps(history === 'undo' ? undo : redo);
      else if (ctrl && key === 's') void finish('save');
      else if (ctrl && key === 'p') void finish('pin');
      else if (ctrl && key === 'c') void finish('copy');
      else if (ctrl && key === 'w') void getCurrentWindow().close();
      else if (key === 'enter' && !(e.target instanceof HTMLButtonElement)) done();
      else if (key.startsWith('arrow')) {
        const by = e.shiftKey ? 10 : 1;
        const dx = key === 'arrowright' ? by : key === 'arrowleft' ? -by : 0;
        const dy = key === 'arrowdown' ? by : key === 'arrowup' ? -by : 0;
        commit(moveTile(tiles, active, dx, dy), { index: active, at: e.timeStamp });
      } else return;
      e.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  /** 带字的按钮；放不下时只留图标，字挪到提示里 */
  const textButton = (icon: LucideIcon, label: string, disabled: boolean, onClick: () => void, loading = false) =>
    tight ? (
      <Tooltip side="top" content={label}>
        <IconButton label={label} icon={icon} disabled={disabled} onClick={onClick} />
      </Tooltip>
    ) : (
      <Button icon={icon} variant="ghost" disabled={disabled} loading={loading} onClick={onClick}>{label}</Button>
    );

  return (
    <div className="ed-root">
      <TitleBar
        title={t('editor.layout')}
        detail={`${bounds.width} × ${bounds.height}`}
        leading={canReturn && (
          <Tooltip content={t('editor.backToImage')} shortcut="Esc">
            <IconButton icon={ArrowLeft} label={t('editor.backToImage')} disabled={locked} onClick={() => void finish('cancelCollage')} />
          </Tooltip>
        )}
      />
      <div
        ref={board}
        className="ed-layout"
        data-dragging={!!drag || undefined}
        onPointerMove={(e) => move(e, false)}
        onPointerUp={(e) => move(e, true)}
        onLostPointerCapture={(e) => { if (drag?.id === e.pointerId) setDrag(null); }}
      >
        <div className="ed-layout__paper" style={{ ...position(bounds), background: fill }} />
        {shown.map((tile) => (
          <img
            className="ed-layout__tile"
            key={tile.index}
            data-moving={drag?.index === tile.index || undefined}
            alt={t('editor.piece', { n: tile.index + 1 })}
            draggable={false}
            src={shotUrl(collage.pieces[tile.index]!.imageId)}
            style={position(tile)}
            onLoad={() => setLoaded((previous) => new Set(previous).add(tile.index))}
            onError={() => setFailed(true)}
            onPointerDown={(e) => start(e, tile.index)}
          />
        ))}
      </div>
      <div className="ed-layout__hint">{failed ? t('editor.pieceFailed') : t('editor.moveHint', { key: keyLabel('Alt') })}</div>
      <div ref={strip} className="ed-layout__strip" onMouseDown={(e) => e.preventDefault()}>
        {/* 一块完全被压住时仍能选中它，选中时同时移到最上层。 */}
        {collage.pieces.map((piece, index) => (
          <button
            key={piece.imageId}
            type="button"
            aria-pressed={active === index}
            disabled={locked}
            onClick={() => commit(moveTile(tiles, index, 0, 0))}
          >
            <img src={shotUrl(piece.imageId)} alt={t('editor.piece', { n: index + 1 })} draggable={false} />
          </button>
        ))}
      </div>
      <footer ref={controls} className="ed-layout__controls" onMouseDown={(e) => e.preventDefault()}>
        <Tooltip side="top" content={t('tools.undo')} shortcut="Ctrl+Z">
          <IconButton label={t('tools.undo')} icon={Undo2} disabled={locked || !steps.past.length} onClick={() => setSteps(undo)} />
        </Tooltip>
        <Tooltip side="top" content={t('editor.restoreLayout')}>
          <IconButton label={t('editor.restoreLayout')} icon={RotateCcw} disabled={locked} onClick={() => commit(initialTiles(collage))} />
        </Tooltip>
        {textButton(Columns2, t('editor.row'), locked, () => commit(pack(tiles, 'x')))}
        {textButton(Rows2, t('editor.column'), locked, () => commit(pack(tiles, 'y')))}
        <span className="ed-layout__separator" />
        {textButton(Pencil, t('editor.mergeAndAnnotate'), !ready, () => void finish('annotate'), busy === 'annotate')}
        <Tooltip side="top" content={t('actions.pin')} shortcut="Ctrl+P">
          <IconButton label={t('actions.pin')} icon={Pin} disabled={!ready} onClick={() => void finish('pin')} />
        </Tooltip>
        <Tooltip side="top" content={t('actions.save')} shortcut="Ctrl+S">
          <IconButton label={t('actions.save')} icon={Save} disabled={!ready} onClick={() => void finish('save')} />
        </Tooltip>
        <Tooltip side="top" content={t('common.copy')} shortcut="Enter">
          <Button icon={Check} variant="primary" loading={busy === 'copy'} disabled={!ready} onClick={done}>{t('actions.done')}</Button>
        </Tooltip>
      </footer>
    </div>
  );
}
