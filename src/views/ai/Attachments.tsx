// 对话里带的东西：图片画成小方块，上文文字是一个和字一样高的小标签。输入框里（还没发出去）和发出去之后用同一套。
//
// 都是按钮，点开看大图 / 全文（Lightbox）；还没发出去的能去掉（图右上角的叉、标签左边的图标），键盘上按退格也行。

import clsx from 'clsx';
import { ImageOff, TextQuote, X } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import i18n from '@/i18n';
import type { ChatImage, ChatQuote } from '@/lib/types';
import { Icon, Spinner } from '@/ui/controls';
import { Tooltip } from '@/ui/overlays';

import { imageUrl, isLong, previewUrl } from './images';
import type { LightItem } from './Lightbox';
import { still } from './motion';

/** 输入框里的一张图。读图、入库要一会儿，先占着位置 */
export interface DraftImage {
  key: string;
  state: 'loading' | 'ready' | 'gone';
  image?: ChatImage;
  /** 同一批进来的第几张：一张比一张晚一点弹进来 */
  order: number;
}

export type OpenLight = (items: LightItem[], index: number, from: HTMLElement) => void;

/** 小块取多大的预览（像素）：小块最大 56，三倍屏也够清楚 */
const TILE_PX = 168;

/** 图自己没带宽高的（旧历史、剪贴板里的），等加载出来再量 */
function useSize(image?: ChatImage) {
  const [seen, setSeen] = useState<{ w: number; h: number } | null>(null);
  // 内存图库的预览是截过的，量出来的不是原图的比例，不能用
  const measure = (img: HTMLImageElement) => {
    if (image?.kind === 'file' && !image.w) setSeen({ w: img.naturalWidth, h: img.naturalHeight });
  };
  return { w: image?.w ?? seen?.w, h: image?.h ?? seen?.h, measure };
}

function LongTag() {
  const { t } = useTranslation();
  return <span className="ai-tile__tag">{t('ai.longImage')}</span>;
}

function RemoveButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    // 键盘上走小块自己的退格键，叉不占 Tab 的位置
    <button type="button" className="ai-tile__x" aria-label={label} tabIndex={-1} onClick={onClick}>
      <X size={10} strokeWidth={3} aria-hidden />
    </button>
  );
}

/** 输入框里、多张图一起发的时候用的方块 */
export function ImageTile({
  image,
  state = 'ready',
  label,
  armed,
  onOpen,
  onRemove,
  removeLabel = '',
  onGone,
}: {
  image?: ChatImage;
  state?: DraftImage['state'];
  label: string;
  /** 输入框是空的时候按了一下退格：圈出来，再按一下才去掉 */
  armed?: boolean;
  onOpen: (from: HTMLElement) => void;
  onRemove?: () => void;
  removeLabel?: string;
  onGone?: () => void;
}) {
  const { t } = useTranslation();
  const [broken, setBroken] = useState(false);
  const { w, h, measure } = useSize(image);
  const gone = state === 'gone' || broken;
  const url = image && previewUrl(image, TILE_PX);
  return (
    <span className={clsx('ai-tile', armed && 'is-armed', gone && 'is-gone')}>
      <button
        type="button"
        className="ai-tile__body"
        aria-label={gone ? t('ai.imageGone') : label}
        title={gone ? t('ai.imageGone') : undefined}
        aria-busy={state === 'loading' || undefined}
        onClick={(e) => !gone && state === 'ready' && onOpen(e.currentTarget)}
      >
        {state === 'loading' ? (
          <Spinner size={16} />
        ) : gone || !url ? (
          <Icon icon={ImageOff} size={18} />
        ) : (
          <img
            src={url}
            alt=""
            draggable={false}
            onLoad={(e) => measure(e.currentTarget)}
            onError={() => {
              setBroken(true);
              onGone?.();
            }}
          />
        )}
        {!gone && isLong(w, h) && <LongTag />}
      </button>
      {onRemove && <RemoveButton label={removeLabel} onClick={onRemove} />}
    </span>
  );
}

/** 单独发的一张图：按原来的比例显示，不裁；长图从顶上截一块 */
export function SentImage({ image, label, max, onOpen }: { image: ChatImage; label: string; max: [number, number]; onOpen: (from: HTMLElement) => void }) {
  const [broken, setBroken] = useState(false);
  const { w, h, measure } = useSize(image);
  if (broken) return <ImageTile image={image} state="gone" label={label} onOpen={onOpen} />;
  const long = isLong(w, h);
  // 先按宽高占好位置，图加载出来时下面的字不跳。不知道多大的先占个常见比例
  const [mw, mh] = max;
  let box: { width: number; height: number };
  if (long) box = h! > w! ? { width: Math.round(mh * 0.6), height: Math.round(mh * 0.9) } : { width: mw, height: Math.round(mh * 0.5) };
  else {
    const [iw, ih] = w && h ? [w, h] : [mw, mh];
    const s = Math.min(mw / iw, mh / ih, 1);
    box = { width: Math.max(44, Math.round(iw * s)), height: Math.max(44, Math.round(ih * s)) };
  }
  // 预览是截到 1:1.6 以内的，比这更扁的图要用原图才不缺两边
  const ratio = w && h ? Math.max(w, h) / Math.min(w, h) : 9;
  const url = long || ratio <= 1.6 ? previewUrl(image, 480) : imageUrl(image);
  return (
    <span className="ai-tile ai-tile--sent" style={box}>
      <button type="button" className="ai-tile__body" aria-label={label} onClick={(e) => onOpen(e.currentTarget)}>
        <img
          src={url}
          alt=""
          draggable={false}
          onLoad={(e) => measure(e.currentTarget)}
          onError={() => setBroken(true)}
        />
        {long && <LongTag />}
      </button>
    </span>
  );
}

/** 标签上只要开头几个字，太长的文字别整段放进页面 */
const HEAD_CHARS = 60;

/** 「选中的文字 · 4 字」 */
function quoteLabel(quote: ChatQuote): string {
  const key = quote.source === 'ocr' ? 'ai.contextOcr' : quote.source === 'free' || quote.source === 'capture' ? 'ai.contextFree' : 'ai.contextText';
  return i18n.t(key, { count: [...quote.text.trim()].length });
}

/** 点开看全文 */
export const quoteItem = (quote: ChatQuote): LightItem => ({ kind: 'text', text: quote.text, title: quoteLabel(quote) });

/**
 * 带进来的那段文字：一个小标签，写着开头几个字。是什么、有多少字放在悬停提示里，常亮着只会添乱（用户说的）。
 * 能去掉的，左边的图标移上去变成叉，标签的宽度不变
 */
export function QuoteTile({
  quote,
  armed,
  onOpen,
  onRemove,
}: {
  quote: ChatQuote;
  armed?: boolean;
  onOpen: (from: HTMLElement) => void;
  onRemove?: () => void;
}) {
  const { t } = useTranslation();
  const head = quote.text.trim().slice(0, HEAD_CHARS * 4).replace(/\s+/g, ' ').slice(0, HEAD_CHARS);
  return (
    <span className={clsx('ai-quote', armed && 'is-armed')}>
      {onRemove && (
        // 键盘上走标签自己的退格键，叉不占 Tab 的位置
        <button type="button" className="ai-quote__x" aria-label={t('ai.removeText')} title={t('ai.removeText')} tabIndex={-1} onClick={onRemove}>
          <TextQuote size={12} strokeWidth={2.25} aria-hidden />
          <X size={12} strokeWidth={2.5} aria-hidden />
        </button>
      )}
      <Tooltip content={quoteLabel(quote)} side="top">
        <button type="button" className="ai-quote__text" aria-label={`${t('ai.viewText')} · ${head}`} onClick={(e) => onOpen(e.currentTarget)}>
          {!onRemove && <TextQuote size={12} strokeWidth={2.25} aria-hidden />}
          <span>{head}</span>
        </button>
      </Tooltip>
    </span>
  );
}

/** 输入框顶上那一排图 */
export function DraftTiles({
  images,
  armed,
  onOpen,
  onRemove,
  onGone,
  onLeave,
}: {
  images: DraftImage[];
  /** 圈出来的是哪一张 */
  armed: string | null;
  onOpen: OpenLight;
  onRemove: (key: string) => void;
  onGone: (key: string) => void;
  /** 用键盘去掉最后一块之后，焦点还给输入框 */
  onLeave: () => void;
}) {
  const { t } = useTranslation();
  const box = useRef<HTMLDivElement>(null);
  const spots = useRef(new Map<string, [number, number]>());

  // 去掉一块之后，后面的滑过来补位，不是一下子跳过去。只挪 transform
  useLayoutEffect(() => {
    const next = new Map<string, [number, number]>();
    for (const el of box.current?.children ?? []) {
      if (!(el instanceof HTMLElement)) continue;
      const key = el.dataset.key ?? '';
      const at: [number, number] = [el.offsetLeft, el.offsetTop];
      const was = spots.current.get(key);
      if (was && (was[0] !== at[0] || was[1] !== at[1]) && !still()) {
        el.animate([{ transform: `translate(${was[0] - at[0]}px, ${was[1] - at[1]}px)` }, { transform: 'none' }], { duration: 160, easing: 'ease-out' });
      }
      next.set(key, at);
    }
    spots.current = next;
  }, [images]);

  const spot = (key: string) => [...(box.current?.children ?? [])].find((el) => (el as HTMLElement).dataset.key === key) as HTMLElement | undefined;

  const leave = (key: string, byKey = false) => {
    const el = spot(key);
    if (byKey) {
      const near = (el?.previousElementSibling ?? el?.nextElementSibling)?.querySelector<HTMLElement>('.ai-tile__body');
      if (near) near.focus();
      else onLeave();
    }
    if (!el || still()) return onRemove(key);
    el.style.pointerEvents = 'none';
    const anim = el.animate([{ opacity: 1, transform: 'none' }, { opacity: 0, transform: 'scale(0.85)' }], { duration: 120, easing: 'ease-in', fill: 'forwards' });
    anim.onfinish = () => onRemove(key);
  };

  const ready = images.filter((i) => i.state === 'ready' && i.image);
  const items: LightItem[] = ready.map((i) => ({ kind: 'image', image: i.image! }));
  const onKey = (key: string) => (e: React.KeyboardEvent) => {
    if (e.key !== 'Backspace' && e.key !== 'Delete') return;
    e.preventDefault();
    leave(key, true);
  };

  return (
    <div ref={box} className="ai-box__tiles">
      {images.map((img, i) => (
        <span key={img.key} data-key={img.key} className="ai-box__tile" style={{ '--order': img.order } as React.CSSProperties} onKeyDown={onKey(img.key)}>
          <ImageTile
            image={img.image}
            state={img.state}
            armed={armed === img.key}
            label={t('ai.viewImage', { index: i + 1, total: images.length })}
            removeLabel={t('ai.removeImage', { index: i + 1 })}
            onOpen={(from) => onOpen(items, Math.max(0, ready.indexOf(img)), from)}
            onRemove={() => leave(img.key)}
            onGone={() => onGone(img.key)}
          />
        </span>
      ))}
    </div>
  );
}
