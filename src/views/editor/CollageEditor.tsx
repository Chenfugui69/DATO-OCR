import './collage.css';

import { getCurrentWindow } from '@tauri-apps/api/window';
import { ArrowLeft, Check, Columns2, Pencil, Pin, RotateCcw, Rows2, Save, Undo2 } from 'lucide-react';
import { useEffect, useRef, useState, type PointerEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { useElementSize } from '@/lib/hooks';
import { editor } from '@/lib/ipc';
import { keyLabel, shotUrl } from '@/lib/platform';
import type { EditorCollage } from '@/lib/types';
import { Button, IconButton } from '@/ui/controls';
import { notify, Tooltip } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

import { fitLayout, initialTiles, layoutBounds, moveTile, pack, previewRect, sameLayout, type Tile } from './collageLayout';

interface Drag {
  id: number;
  index: number;
  x: number;
  y: number;
  view: ReturnType<typeof fitLayout>;
  preview: Tile[];
}

type Output = 'copy' | 'pin' | 'save' | 'annotate' | 'cancelCollage';

export function CollageEditor({ docId, collage, canReturn }: { docId: string; collage: EditorCollage; canReturn: boolean }) {
  const { t } = useTranslation();
  const board = useRef<HTMLDivElement>(null);
  const room = useElementSize(board, { width: 640, height: 320 });
  const [steps, setSteps] = useState(() => [initialTiles(collage)]);
  const [drag, setDrag] = useState<Drag | null>(null);
  const [busy, setBusy] = useState<Output | null>(null);
  const [loaded, setLoaded] = useState(() => new Set<number>());
  const [failed, setFailed] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);

  const tiles = steps.at(-1)!;
  const shown = drag?.preview ?? tiles;
  const active = shown.at(-1)!.index;
  const bounds = layoutBounds(shown, collage.padding);
  const view = drag?.view ?? fitLayout(bounds, room);
  const position = (rect: typeof bounds) => previewRect(rect, view, window.devicePixelRatio);
  const [r, g, b, a] = collage.fill;
  const fill = a ? 'rgb(' + [r, g, b].join(',') + ')' : undefined;
  const locked = !!busy || !!drag;
  const ready = !locked && loaded.size === collage.pieces.length && !failed;

  function commit(next: Tile[]) {
    if (!sameLayout(tiles, next)) setSteps((stack) => [...stack.slice(-99), next]);
  }
  const undo = () => setSteps((stack) => stack.length > 1 ? stack.slice(0, -1) : stack);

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
      const placements = action === 'cancelCollage' ? undefined : tiles.map(({ index, x, y }) => ({ index, x, y }));
      await editor.finish({ docId, action, annotationAt: null, placements }, new Uint8Array());
      if (close && alive.current) await getCurrentWindow().close();
    } catch (err) {
      notify.error(err);
    } finally {
      setBusy(null);
    }
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();
      if (key === 'escape' && drag) {
        setDrag(null);
        if (board.current?.hasPointerCapture(drag.id)) board.current.releasePointerCapture(drag.id);
        return;
      }
      if (locked) return;
      if (key === 'escape' && canReturn) void finish('cancelCollage');
      else if (ctrl && key === 'z') undo();
      else if (ctrl && key === 's') void finish('save');
      else if (ctrl && key === 'p') void finish('pin');
      else if (ctrl && key === 'c') void finish('copy');
      else if (ctrl && key === 'w') void getCurrentWindow().close();
      else if (key === 'enter' && !(e.target instanceof HTMLButtonElement)) void finish('copy', true);
      else if (key.startsWith('arrow')) {
        const step = e.shiftKey ? 10 : 1;
        const dx = key === 'arrowright' ? step : key === 'arrowleft' ? -step : 0;
        const dy = key === 'arrowdown' ? step : key === 'arrowup' ? -step : 0;
        commit(moveTile(tiles, active, dx, dy));
      } else return;
      e.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  return (
    <div className="ed-root">
      <TitleBar
        title={t('editor.layout')}
        leading={canReturn && (
          <Tooltip content={t('editor.backToImage')} shortcut="Esc">
            <IconButton icon={ArrowLeft} label={t('editor.backToImage')} disabled={locked} onClick={() => void finish('cancelCollage')} />
          </Tooltip>
        )}
        extra={<span className="ed-layout__size cn-numeric">{bounds.width} × {bounds.height}</span>}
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
      <div className="ed-layout__strip" onMouseDown={(e) => e.preventDefault()}>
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
      <footer className="ed-layout__controls" onMouseDown={(e) => e.preventDefault()}>
        <Tooltip side="top" content={t('tools.undo')} shortcut="Ctrl+Z">
          <IconButton label={t('tools.undo')} icon={Undo2} disabled={locked || steps.length < 2} onClick={undo} />
        </Tooltip>
        <Tooltip side="top" content={t('editor.restoreLayout')}>
          <IconButton label={t('editor.restoreLayout')} icon={RotateCcw} disabled={locked} onClick={() => commit(initialTiles(collage))} />
        </Tooltip>
        <Button icon={Columns2} variant="ghost" disabled={locked} onClick={() => commit(pack(tiles, 'x'))}>{t('editor.row')}</Button>
        <Button icon={Rows2} variant="ghost" disabled={locked} onClick={() => commit(pack(tiles, 'y'))}>{t('editor.column')}</Button>
        <span className="ed-layout__separator" />
        <Button icon={Pencil} variant="ghost" disabled={!ready} loading={busy === 'annotate'} onClick={() => void finish('annotate')}>{t('editor.mergeAndAnnotate')}</Button>
        <Tooltip side="top" content={t('actions.pin')} shortcut="Ctrl+P">
          <IconButton label={t('actions.pin')} icon={Pin} disabled={!ready} onClick={() => void finish('pin')} />
        </Tooltip>
        <Tooltip side="top" content={t('actions.save')} shortcut="Ctrl+S">
          <IconButton label={t('actions.save')} icon={Save} disabled={!ready} onClick={() => void finish('save')} />
        </Tooltip>
        <Tooltip side="top" content={t('common.copy')} shortcut="Enter">
          <Button icon={Check} variant="primary" loading={busy === 'copy'} disabled={!ready} onClick={() => void finish('copy', true)}>{t('actions.done')}</Button>
        </Tooltip>
      </footer>
    </div>
  );
}
