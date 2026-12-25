// 放大镜（规格 02 §3.4）：174×120、6 倍（显示鼠标周围 29×20 物理像素），像素化显示，
// 中心十字线 + 中心像素描边；下方显示物理坐标、颜色值和取色快捷键。原始像素到位前不渲染。

import { useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { formatColor } from '@/lib/format';
import { CONTENT_INTERVAL, useThrottled } from '@/lib/hooks';
import type { PixelSource } from '@/views/annotate/pixels';

import { placeMagnifier, type Point } from './geometry';

/** 一个物理像素放大成多少 */
const CELL = 6;
/** 横竖各取多少个像素；中心那个的序号是一半（向下取整）。
 *  宽 29 × 6 = 174 是给下面的提示定的：12px 的字，中、英、韩文正好一行放得下 */
const COLS = 29;
const ROWS = 20;
const MID_X = Math.floor(COLS / 2);
const MID_Y = Math.floor(ROWS / 2);
const WIDTH = COLS * CELL;
const VIEW_H = ROWS * CELL;

/** 提示太长要折行时只在"·"那里折：一组里的空格换成不断行的，不然会从"P"和"贴图"中间断开 */
const keepGroups = (s: string) =>
  s
    .split(' · ')
    .map((x) => x.replaceAll(' ', '\u00a0'))
    .join(' · ');

export function Magnifier({
  pixels,
  cursor,
  origin,
  scale,
  viewport,
  format,
  levelHint,
}: {
  pixels: PixelSource;
  /** 本屏局部物理坐标 */
  cursor: Point;
  /** 本屏在虚拟桌面里的原点（显示全局坐标用） */
  origin: Point;
  scale: number;
  viewport: { width: number; height: number };
  format: 'hex' | 'rgb' | 'hsl';
  /** 鼠标下面有好几层界面元素可选：提示滚轮切换 */
  levelHint?: boolean;
}) {
  const { t } = useTranslation();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  // 提示折成几行看语言和字体（日文两条都要折），高度量出来才准，不然贴着屏幕底边会伸出去。
  // 只在行数可能变的时候量，不跟着鼠标每帧量
  const [height, setHeight] = useState(VIEW_H);
  useLayoutEffect(() => setHeight(boxRef.current?.offsetHeight ?? VIEW_H), [levelHint, t]);
  // 放大镜的位置每帧跟着鼠标走（只挪图层，不重画）；里面的画面、坐标、颜色隔一会儿才换
  const sample = useThrottled(cursor, CONTENT_INTERVAL);
  const cx = Math.floor(sample.x);
  const cy = Math.floor(sample.y);

  useLayoutEffect(() => {
    const ctx = canvasRef.current?.getContext('2d');
    if (!ctx) return;
    const img = ctx.createImageData(COLS, ROWS);
    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const p = pixels.get(cx - MID_X + x, cy - MID_Y + y);
        const o = (y * COLS + x) * 4;
        if (p) {
          img.data[o] = p[0];
          img.data[o + 1] = p[1];
          img.data[o + 2] = p[2];
          img.data[o + 3] = 255;
        } else {
          img.data[o + 3] = 0;
        }
      }
    }
    ctx.putImageData(img, 0, 0);
  }, [pixels, cx, cy]);

  const color = pixels.get(cx, cy) ?? [0, 0, 0];
  const pos = placeMagnifier({ x: cursor.x / scale, y: cursor.y / scale }, { width: WIDTH, height }, viewport);

  return (
    <div ref={boxRef} className="cap-magnifier" style={{ transform: `translate(${pos.x}px, ${pos.y}px)` }}>
      <div className="cap-magnifier__view">
        <canvas ref={canvasRef} width={COLS} height={ROWS} />
        <span className="cap-magnifier__h" style={{ top: MID_Y * CELL, height: CELL }} />
        <span className="cap-magnifier__v" style={{ left: MID_X * CELL, width: CELL }} />
        <span className="cap-magnifier__px" style={{ left: MID_X * CELL, top: MID_Y * CELL, width: CELL, height: CELL }} />
      </div>
      <div className="cap-magnifier__info cn-numeric">
        <div>
          ({origin.x + cx}, {origin.y + cy})
        </div>
        <div className="cap-magnifier__color">
          <span style={{ background: `rgb(${color[0]},${color[1]},${color[2]})` }} />
          {formatColor(color, format)}
        </div>
        <div className="cap-magnifier__keys">{keepGroups(t('capture.colorKeys'))}</div>
        {levelHint && <div className="cap-magnifier__keys">{t('capture.levelKeys')}</div>}
      </div>
    </div>
  );
}
