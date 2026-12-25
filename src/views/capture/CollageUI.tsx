// 多选框拼图画在屏幕上的部分：压暗（空出来的地方按选的底色预览）、拼出来的图的边界，和工具条上面那条拼图条。
// 框的计算在 multiFrames.ts，鼠标键盘怎么用在 CaptureView。

import clsx from 'clsx';
import { forwardRef, useId } from 'react';
import { useTranslation } from 'react-i18next';

import type { CollageSettings } from '@/lib/types';
import { ColorPicker } from '@/ui/ColorPicker';
import { Tooltip } from '@/ui/overlays';
import { Choice, Sep } from '@/views/annotate/Toolbar';

import { intersect, stretch, type Point, type Rect } from './geometry';
import { COLLAGE_COLORS, collageBox, maskPieces, type PickedFrame } from './multiFrames';

/** 空处选了底色时的预览：盖得住底下的画面、看得出是什么颜色，又还认得出原来是什么（接着框下一块要看） */
const FILL_ALPHA = 'B8';

/**
 * 压暗：和单选区一样是一块块拉伸出来的纯色图层（见 CaptureView 的 Mask），只是洞不止一个，拖动时一个像素都不重画。
 * 拼出来的图里空着的地方，选了底色就直接盖上那个颜色：改一下马上看得到，不用先完成再看。
 * `look`：空处怎么填，只有一个框时传 null（那时就是普通截图）
 */
export function MultiMask({ frames, s, opacity, viewport, look }: { frames: PickedFrame[]; s: number; opacity: number; viewport: { width: number; height: number }; look: CollageSettings | null }) {
  const screen: Rect = { x: 0, y: 0, width: Math.round(viewport.width * s), height: Math.round(viewport.height * s) };
  const rects = frames.map((f) => f.rect);
  const dark = opacity > 0 ? `rgba(0,0,0,${opacity})` : null;
  const box = look && collageBox(frames, look.padding, s);
  const tint = look?.fill === 'color' ? `${look.color}${FILL_ALPHA}` : null;
  // 有底色：图的外面压暗、里面空着的地方上底色。没有：从头到尾一种暗
  const outside = tint && box ? maskPieces([box], screen) : maskPieces(rects, screen);
  const gaps = tint && box ? maskPieces(rects, intersect(box, screen) ?? screen) : [];
  const piece = (key: string, r: Rect, color: string) => (
    <div
      key={key}
      className="cap-mask"
      style={{ background: color, transform: `translate(${r.x / s}px, ${r.y / s}px) ${stretch(r.width / s, r.height / s)}` }}
    />
  );
  const gapColor = tint ?? dark;
  return (
    <>
      {dark && outside.map((r, i) => piece(`o${i}`, r, dark))}
      {tint && gaps.map((r, i) => piece(`g${i}`, r, tint))}
      {gapColor && frames.map((f, i) => f.shape && <LassoGap key={f.id} frames={frames} index={i} s={s} color={gapColor} />)}
      {box && <BoxEdge rect={box} s={s} />}
    </>
  );
}

/**
 * 自由画的框：外接矩形里、轮廓外面的那几块也不会留下，照空处画。别的框盖着的地方不算（那里是有画面的）；
 * 两个自由画的框叠在一起时，叠着的那块只由前一个画，不然暗两遍。
 * 直接在整块屏的坐标里画，不按范围摆位置：摆在半个像素上（1.5 倍屏几乎每次都是）的话浏览器会把它挪到整像素，
 * 和旁边的压暗块之间就露出一条线
 */
function LassoGap({ frames, index, s, color }: { frames: PickedFrame[]; index: number; s: number; color: string }) {
  const id = useId().replace(/:/g, '');
  const { rect } = frames[index]!;
  const at = (p: Point) => `${p.x / s},${p.y / s}`;
  const box = (r: Rect) => `M${at(r)} h${r.width / s} v${r.height / s} h${-r.width / s} Z`;
  const area = { x: rect.x / s, y: rect.y / s, width: rect.width / s, height: rect.height / s };
  const kept = frames
    .filter((f) => intersect(f.rect, rect))
    .map((f) => (f.shape ? `M${f.shape.map(at).join(' L')} Z` : box(f.rect)))
    .concat(frames.slice(0, index).flatMap((f) => (f.shape && intersect(f.rect, rect) ? [box(f.rect)] : [])));
  return (
    <svg className="cap-shape">
      <mask id={id} maskUnits="userSpaceOnUse" {...area}>
        <rect {...area} fill="#fff" />
        {kept.map((d, i) => (
          <path key={i} d={d} fill="#000" fillRule="evenodd" />
        ))}
      </mask>
      <rect {...area} fill={color} mask={`url(#${id})`} />
    </svg>
  );
}

/** 拼出来的图到哪里为止（外接矩形加留边）：四条细虚线，各是一小条，拖动时只重画这四条 */
function BoxEdge({ rect, s }: { rect: Rect; s: number }) {
  const x = rect.x / s;
  const y = rect.y / s;
  const w = rect.width / s;
  const h = rect.height / s;
  return (
    <div className="cap-box-edge">
      <span data-dir="h" style={{ width: w + 2, transform: `translate(${x - 1}px, ${y - 1}px)` }} />
      <span data-dir="h" style={{ width: w + 2, transform: `translate(${x - 1}px, ${y + h}px)` }} />
      <span data-dir="v" style={{ height: h + 2, transform: `translate(${x - 1}px, ${y - 1}px)` }} />
      <span data-dir="v" style={{ height: h + 2, transform: `translate(${x + w}px, ${y - 1}px)` }} />
    </div>
  );
}

const PADDINGS = [0, 8, 16, 32];

/** 工具条上面那一条：几个框、拼出来多大，空处填什么、四周留多少。改的就是设置里那几项，下次还记得 */
export const CollageBar = forwardRef<
  HTMLDivElement,
  {
    frames: PickedFrame[];
    s: number;
    look: CollageSettings;
    /** 单击一个窗口也能加进来（识字、翻译的截图不框窗口，设置里也能关掉） */
    clickable: boolean;
    onLook: (patch: Partial<CollageSettings>) => void;
    style?: React.CSSProperties;
  }
>(function CollageBar({ frames, s, look, clickable, onLook, style }, ref) {
  const { t } = useTranslation();
  const color = look.fill === 'color' ? look.color.toUpperCase() : null;
  const custom = color !== null && !COLLAGE_COLORS.includes(color);
  const size = collageBox(frames, look.padding, s);
  // 设置里能拖出别的数：选中的那个总得在这儿
  const paddings = PADDINGS.includes(look.padding) ? PADDINGS : [...PADDINGS, look.padding].sort((a, b) => a - b);
  return (
    // 颜色面板挂在 body 上，但它的鼠标事件照样从这里冒上去：都拦下，不能漏到底下变成画新框
    <div ref={ref} className="an-subtoolbar cn-glass cap-collage" style={style} onPointerDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
      {frames.length < 2 ? (
        <span className="an-hint">{t(clickable ? 'capture.multi.more' : 'capture.multi.moreDrag')}</span>
      ) : (
        <>
          <span className="cap-collage__info cn-numeric">
            <b>{t('capture.multi.count', { count: frames.length })}</b>
            {t('capture.multi.result', { width: size.width, height: size.height })}
          </span>
          <Sep />
          <span className="cap-collage__label">{t('capture.multi.blank')}</span>
          <div className="an-group" role="radiogroup" aria-label={t('capture.multi.blank')}>
            <Tooltip content={t('capture.multi.transparent')} side="top">
              <button
                type="button"
                role="radio"
                aria-checked={color === null}
                aria-label={t('capture.multi.transparent')}
                className={clsx('an-color an-color--clear', color === null && 'an-color--active')}
                onClick={() => onLook({ fill: 'transparent' })}
              />
            </Tooltip>
            {COLLAGE_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                role="radio"
                aria-checked={color === c}
                aria-label={c}
                className={clsx('an-color', color === c && 'an-color--active')}
                style={{ background: c }}
                onClick={() => onLook({ fill: 'color', color: c })}
              />
            ))}
            <ColorPicker value={look.color} onChange={(c) => onLook({ fill: 'color', color: c })} onCommit={(c) => onLook({ fill: 'color', color: c })}>
              <button
                type="button"
                className={clsx('an-color an-color--custom', custom && 'an-color--active')}
                title={t('tools.customColor')}
                aria-label={t('tools.customColor')}
                style={custom ? { background: color } : undefined}
              />
            </ColorPicker>
          </div>
          <Sep />
          <span className="cap-collage__label">{t('capture.multi.padding')}</span>
          <div className="an-group cn-numeric">
            {paddings.map((p) => (
              <Choice key={p} label={`${t('capture.multi.padding')} ${p}`} active={look.padding === p} onClick={() => onLook({ padding: p })}>
                <span className="an-choice__text">{p}</span>
              </Choice>
            ))}
          </div>
        </>
      )}
    </div>
  );
});
