// 可缩放、可拖动的图片查看器（滚轮、触控板双指、捏合缩放，拖动平移，双击复原），上面叠一层文字区域框。
// 右下角一组缩放按钮：缩小、当前比例（点一下回到 100%）、放大、复原到适合窗口。

import { Maximize2, Minus, Plus } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { attachZoom } from '@/lib/wheel';
import { Tooltip } from '@/ui/overlays';

const MIN_SCALE = 0.02;
const MAX_SCALE = 8;

export interface ViewerBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export function ImageViewer({
  src,
  width,
  height,
  boxes,
  highlight,
  onHover,
  children,
}: {
  src: string | undefined;
  /** 图片物理像素尺寸 */
  width: number;
  height: number;
  boxes: ViewerBox[];
  highlight: number | null;
  onHover: (index: number | null) => void;
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  const wrap = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ scale: 1, x: 0, y: 0 });
  const fitted = useRef(false);
  const dragging = useRef<{ x: number; y: number; vx: number; vy: number } | null>(null);
  /** 停掉滚轮没走完的那点缩放（别的操作要接管位置时） */
  const stopZoom = useRef<() => void>(() => undefined);

  const fit = useCallback(() => {
    const el = wrap.current;
    if (!el || !width || !height) return;
    stopZoom.current();
    const pad = 24;
    const s = Math.min((el.clientWidth - pad * 2) / width, (el.clientHeight - pad * 2) / height, 1 / window.devicePixelRatio);
    const scale = Math.max(s, MIN_SCALE);
    setView({ scale, x: (el.clientWidth - width * scale) / 2, y: (el.clientHeight - height * scale) / 2 });
  }, [width, height]);

  useLayoutEffect(() => {
    fitted.current = false;
    fit();
    fitted.current = true;
  }, [fit, src]);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => fit());
    ro.observe(el);
    return () => ro.disconnect();
  }, [fit]);

  /** 以查看区里的点 (mx, my) 为不动点缩放到 `next`（CSS 像素 / 图片像素） */
  const zoomAt = useCallback((next: (scale: number) => number, mx: number, my: number) => {
    setView((v) => {
      const s = Math.min(MAX_SCALE, Math.max(MIN_SCALE, next(v.scale)));
      return { scale: s, x: mx - ((mx - v.x) * s) / v.scale, y: my - ((my - v.y) * s) / v.scale };
    });
  }, []);
  /** 按钮：以查看区中心为不动点 */
  const zoomTo = (next: (scale: number) => number) => {
    const el = wrap.current;
    if (!el) return;
    stopZoom.current();
    zoomAt(next, el.clientWidth / 2, el.clientHeight / 2);
  };
  // 比例按图片实际像素算：100% = 一个图片像素对一个屏幕像素
  const dpr = window.devicePixelRatio;
  const percent = Math.round(view.scale * dpr * 100);

  // 滚轮、双指、捏合：以鼠标位置为不动点，按滚了多少算（见 lib/wheel.ts）
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const zoom = attachZoom(el, (factor, clientX, clientY) => {
      const rect = el.getBoundingClientRect();
      zoomAt((scale) => scale * factor, clientX - rect.left, clientY - rect.top);
    });
    stopZoom.current = zoom.stop;
    return zoom.detach;
  }, [zoomAt]);

  return (
    <div
      ref={wrap}
      className="viewer"
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        stopZoom.current();
        (e.target as Element).setPointerCapture(e.pointerId);
        dragging.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y };
      }}
      onPointerMove={(e) => {
        const d = dragging.current;
        if (d) setView((v) => ({ ...v, x: d.vx + e.clientX - d.x, y: d.vy + e.clientY - d.y }));
      }}
      onPointerUp={() => (dragging.current = null)}
      onDoubleClick={fit}
      onPointerLeave={() => onHover(null)}
    >
      <div
        className="viewer__stage"
        style={{ width, height, transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})`, transformOrigin: '0 0' }}
      >
        {src && <img src={src} width={width} height={height} alt="" draggable={false} style={{ imageRendering: view.scale * window.devicePixelRatio > 2 ? 'pixelated' : 'auto' }} />}
        <svg className="viewer__boxes" viewBox={`0 0 ${width} ${height}`} width={width} height={height}>
          {boxes.map((b, i) => (
            <rect
              key={i}
              x={b.x - 2}
              y={b.y - 2}
              width={b.w + 4}
              height={b.h + 4}
              rx={3}
              className={i === highlight ? 'viewer__box viewer__box--active' : 'viewer__box'}
              style={{ strokeWidth: 1 / view.scale }}
              onPointerEnter={() => onHover(i)}
            />
          ))}
        </svg>
        {children}
      </div>
      <div className="viewer__zoom" onPointerDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
        <Tooltip content={t('ocr.zoom.out')} side="top">
          <button type="button" aria-label={t('ocr.zoom.out')} onClick={() => zoomTo((s) => s / 1.25)}>
            <Minus size={14} strokeWidth={2} />
          </button>
        </Tooltip>
        <Tooltip content={t('ocr.zoom.actual')} side="top">
          <button type="button" className="viewer__percent cn-numeric" aria-label={t('ocr.zoom.actual')} onClick={() => zoomTo(() => 1 / dpr)}>
            {percent}%
          </button>
        </Tooltip>
        <Tooltip content={t('ocr.zoom.in')} side="top">
          <button type="button" aria-label={t('ocr.zoom.in')} onClick={() => zoomTo((s) => s * 1.25)}>
            <Plus size={14} strokeWidth={2} />
          </button>
        </Tooltip>
        <Tooltip content={t('ocr.zoom.fit')} side="top">
          <button type="button" aria-label={t('ocr.zoom.fit')} onClick={fit}>
            <Maximize2 size={13} strokeWidth={2} />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
