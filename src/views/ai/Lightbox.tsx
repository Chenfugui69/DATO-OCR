// 点开看大图 / 全文。独立窗口、划词面板、识字窗口共用。
//
// - 图从小方块的位置放大到居中；普通图点一下在「适合窗口」和「实际大小」之间切，长图按宽度铺开、上下滚；
// - 多张时左右切换，← → 也行；Esc、点空白处关，关掉后焦点回到那个小块。
//
// 划词面板的窗口四周是透明的，压暗的一层只能盖在面板里面：挂到面板的外框上，由它的圆角裁好。

import clsx from 'clsx';
import { ChevronLeft, ChevronRight, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';

import type { ChatImage } from '@/lib/types';
import { Icon } from '@/ui/controls';

import { imageUrl, isLong, segmentCount } from './images';
import { EASE_SHEET, still } from './motion';

export type LightItem = { kind: 'image'; image: ChatImage } | { kind: 'text'; text: string; title: string };

export interface LightState {
  items: LightItem[];
  index: number;
  /** 从哪个小块点开的：从它那里放大，关掉后焦点还给它 */
  from: HTMLElement;
}

/** 图离边上留多少 */
const MARGIN = 24;
/** 有左右切换的按钮时，宽窗口里两边多让一点，按钮不压在图上 */
const SIDE = 60;
const WIDE = 560;
/** 滚动条占的宽 */
const BAR = 10;
/** 长图铺开的最大宽度 */
const LONG_WIDTH = 720;
const OUT_MS = 120;

/** 图在屏幕上摆多大（逻辑像素）。长图按短边，普通图整张放进来 */
function place(w: number, h: number, room: { w: number; h: number }): { width: number; height: number; long: boolean; zoomable: boolean } {
  if (isLong(w, h)) {
    const s = h >= w ? Math.min(1, LONG_WIDTH / w, (room.w - BAR) / w) : Math.min(1, (room.h - BAR) / h);
    return { width: Math.round(w * s), height: Math.round(h * s), long: true, zoomable: false };
  }
  const s = Math.min(1, room.w / w, room.h / h);
  return { width: Math.round(w * s), height: Math.round(h * s), long: false, zoomable: s < 0.98 };
}

export function Lightbox({ state, onClose }: { state: LightState; onClose: () => void }) {
  const { t } = useTranslation();
  const { items, from } = state;
  const [index, setIndex] = useState(state.index);
  const [zoomed, setZoomed] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [gone, setGone] = useState(false);
  /** 图自己没带宽高的，加载出来再量 */
  const [seen, setSeen] = useState<{ index: number; w: number; h: number } | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const picture = useRef<HTMLImageElement>(null);
  const [room, setRoom] = useState({ w: 0, h: 0 });

  // 划词面板：盖在面板里面；别处盖满窗口
  const host = useMemo(() => from.closest<HTMLElement>('.pop-shell') ?? document.body, [from]);
  const inside = host !== document.body;

  const item = items[index]!;
  const many = items.length > 1;
  const w = item.kind === 'image' ? (item.image.w ?? (seen?.index === index ? seen.w : undefined)) : undefined;
  const h = item.kind === 'image' ? (item.image.h ?? (seen?.index === index ? seen.h : undefined)) : undefined;
  const spot = w && h && room.w ? place(w, h, room) : null;
  const parts = segmentCount(w, h);

  useLayoutEffect(() => {
    const el = root.current!;
    const side = many && el.clientWidth >= WIDE ? SIDE : MARGIN;
    const measure = () => setRoom({ w: Math.max(80, el.clientWidth - side * 2), h: Math.max(80, el.clientHeight - MARGIN * 2) });
    measure();
    const seenSize = new ResizeObserver(measure);
    seenSize.observe(el);
    el.focus({ preventScroll: true });
    return () => seenSize.disconnect();
  }, [many]);

  const go = (step: number) => {
    if (!many) return;
    setIndex((i) => (i + step + items.length) % items.length);
    setZoomed(false);
    setGone(false);
  };

  const close = () => {
    if (leaving) return;
    setLeaving(true);
    window.setTimeout(
      () => {
        onClose();
        // 小块可能已经不在了（正开着看，对话被换掉）
        if (from.isConnected) from.focus({ preventScroll: true });
      },
      still() ? 0 : OUT_MS,
    );
  };

  // Esc 要赶在最前面拦下：划词面板自己也听 Esc，放过去的话整个面板就关了
  const act = useRef({ close, go });
  act.current = { close, go };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') act.current.close();
      else if (e.key === 'ArrowLeft') act.current.go(-1);
      else if (e.key === 'ArrowRight') act.current.go(1);
      else if (e.key === 'Tab') {
        // 焦点只在这一层里转
        const stops = [...(root.current?.querySelectorAll<HTMLElement>('button') ?? [])];
        const at = stops.indexOf(document.activeElement as HTMLElement);
        stops[(at + (e.shiftKey ? -1 : 1) + stops.length) % stops.length]?.focus();
      } else return;
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, []);

  // 从小块的位置放大出来。只在刚打开那一下放，切到下一张不放
  const grown = useRef(false);
  useLayoutEffect(() => {
    const el = picture.current ?? (item.kind === 'text' ? stage.current?.firstElementChild : null);
    if (grown.current || !el || (item.kind === 'image' && !spot)) return;
    grown.current = true;
    if (still()) return;
    const a = from.getBoundingClientRect();
    const b = el.getBoundingClientRect();
    if (!a.width || !b.width) return;
    // 只按宽度算比例：长图比窗口高得多，按高度算会缩成一条线
    const s = a.width / b.width;
    el.animate(
      [
        { transformOrigin: '0 0', transform: `translate(${a.left - b.left}px, ${a.top - b.top}px) scale(${s})`, opacity: 0.4 },
        { transformOrigin: '0 0', transform: 'none', opacity: 1 },
      ],
      { duration: 220, easing: EASE_SHEET },
    );
  }, [spot, from, item.kind]);

  // 切到实际大小：点的那个地方留在鼠标底下
  const toggle = (e: React.MouseEvent<HTMLImageElement>) => {
    if (!spot?.zoomable || !w || !h) return;
    const r = e.currentTarget.getBoundingClientRect();
    const [fx, fy] = [(e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height];
    const next = !zoomed;
    setZoomed(next);
    if (!next) return;
    requestAnimationFrame(() => {
      const el = stage.current;
      if (!el) return;
      el.scrollLeft = fx * (w + MARGIN * 2) - el.clientWidth / 2;
      el.scrollTop = fy * (h + MARGIN * 2) - el.clientHeight / 2;
    });
  };

  const size = spot ? (zoomed ? { width: w, height: h } : { width: spot.width, height: spot.height }) : undefined;
  const caption = [many && `${index + 1} / ${items.length}`, parts > 1 && t('ai.longParts', { count: parts })].filter(Boolean).join(' · ');

  return createPortal(
    <div
      ref={root}
      className={clsx('ai-light', inside && 'is-inside', leaving && 'is-leaving')}
      role="dialog"
      aria-modal="true"
      aria-label={item.kind === 'text' ? item.title : t('ai.viewImage', { index: index + 1, total: items.length })}
      tabIndex={-1}
      onClick={(e) => {
        // 点空白处关。图、文字卡片、按钮上的点击不算
        if (!(e.target as Element).closest('.ai-light__keep')) close();
      }}
      // 对话那边也听拖放和粘贴，这一层开着时别漏过去
      onDragOver={(e) => e.stopPropagation()}
    >
      <div ref={stage} key={index} className="ai-light__stage" data-along={spot?.long ? (h! > w! ? 'y' : 'x') : undefined}>
        {item.kind === 'text' ? (
          <div className="ai-light__text ai-light__keep">
            <div className="ai-light__title">{item.title}</div>
            <div className="ai-light__words cn-selectable">{item.text.trim()}</div>
          </div>
        ) : gone ? (
          <div className="ai-light__gone">{t('ai.imageGone')}</div>
        ) : (
          <img
            ref={picture}
            className="ai-light__img ai-light__keep"
            data-zoom={spot?.zoomable ? (zoomed ? 'out' : 'in') : undefined}
            src={imageUrl(item.image)}
            // 还不知道多大：先藏着，免得按原尺寸闪一下
            style={size ?? { visibility: 'hidden' }}
            alt=""
            draggable={false}
            onLoad={(e) => {
              if (!item.image.w) setSeen({ index, w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight });
            }}
            onError={() => setGone(true)}
            onClick={toggle}
          />
        )}
      </div>
      {many && (
        <>
          <button type="button" className="ai-light__btn ai-light__btn--prev ai-light__keep" aria-label={t('ai.prevImage')} onClick={() => go(-1)}>
            <Icon icon={ChevronLeft} size={18} strokeWidth={2} />
          </button>
          <button type="button" className="ai-light__btn ai-light__btn--next ai-light__keep" aria-label={t('ai.nextImage')} onClick={() => go(1)}>
            <Icon icon={ChevronRight} size={18} strokeWidth={2} />
          </button>
        </>
      )}
      <button type="button" className="ai-light__btn ai-light__btn--close" aria-label={t('common.close')} onClick={close}>
        <Icon icon={X} size={18} strokeWidth={2} />
      </button>
      {caption && <div className="ai-light__caption">{caption}</div>}
    </div>,
    host,
  );
}
