// 找聊天内容（chatRedact、chatList）共用的一小套：隔几个像素取一个点的网格、颜色比较、按原始像素量线和字。
import { area, bottom, intersect, right, type Rect } from '@/views/capture/geometry';

import type { PixelSource } from './pixels';

export type Source = Pick<PixelSource, 'pixels' | 'width' | 'height'>;

/** 一次扫描的取点结果。点的坐标从 `clip` 左上角起，每隔 `step` 个像素一个。`hidden`：这个点被别的窗口挡住了 */
export interface Grid { data: Uint32Array; w: number; h: number; clip: Rect; step: number; unit: number; hidden: (x: number, y: number) => boolean }

/** 主线程上一口气最多算这么多个点就停一下（见 `chatLayoutSoon`）。 */
export const SLICE = 60_000;

// 微信浅色 / 深色的发送气泡为绿色。白底窗口收到的气泡也可能是浅灰色。
export function tone(c: number): number {
  const r = c & 255, g = (c >>> 8) & 255, b = (c >>> 16) & 255;
  if (g >= 100 && g - r >= 36 && g - b >= 22 && r >= 32) return 1;
  const lo = Math.min(r, g, b), hi = Math.max(r, g, b);
  if (hi - lo > 9) return 0;
  return lo >= 222 ? 2 : lo >= 35 && hi <= 88 ? 3 : 0;
}

export const contrast = (a: number, b: number) =>
  Math.max(Math.abs((a & 255) - (b & 255)), Math.abs(((a >>> 8) & 255) - ((b >>> 8) & 255)), Math.abs(((a >>> 16) & 255) - ((b >>> 16) & 255)));

export const centerOf = (r: Rect) => ({ x: r.x + r.width / 2, y: r.y + r.height / 2 });

export const median = (list: number[]) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)]!;

/** 小的那块有多少在另一块里 */
export const overlap = (a: Rect, b: Rect) => {
  const part = intersect(a, b);
  return part ? area(part) / Math.max(1, Math.min(area(a), area(b))) : 0;
};

/** 这一横行里有几成的点不是底色 */
export function rowInk({ data, w, h }: Grid, row: number, x0: number, x1: number, background: number): number {
  const y = Math.min(h - 1, Math.max(0, row));
  let ink = 0;
  for (let x = x0 + 1; x < x1; x++) if (contrast(data[y * w + x]!, data[y * w + background]!) >= 22) ink++;
  return ink / Math.max(1, x1 - x0);
}

/**
 * 一块地方里从左往右连着的字，按原始分辨率量。`gap`：隔开这么宽就算完了；`lead`：第一个字最多离左边多远。
 * `bg`：每一行拿自己的第几列当底色，选中行、斑马纹都不影响；`least`：和底色差多少才算字
 */
export function inkSpan(data: Uint32Array, w: number, area: Rect, bg: number, gap: number, lead: number, least: number): Rect | null {
  let first = -1, last = -1, top = Infinity, end = -1;
  for (let x = area.x; x < right(area); x++) {
    if (last < 0 ? x - area.x > lead : x - last > gap) break;
    for (let y = area.y; y < bottom(area); y++) {
      if (contrast(data[y * w + x]!, data[y * w + bg]!) < least) continue;
      if (first < 0) first = x;
      last = x;
      top = Math.min(top, y);
      end = Math.max(end, y);
    }
  }
  return first < 0 ? null : { x: first, y: top, width: last - first + 1, height: end - top + 1 };
}

/**
 * 按原始分辨率抽几行，找一条从上到下贯穿的竖线，返回图片坐标。只读二十几行，不读整块。
 * 两栏底色只差两三个色阶、中间又没有画线时，也认：界面的底色是平的，每一行都在同一列变一下只能是分界
 */
export function seamAt(source: Source, x0: number, x1: number, y0: number, y1: number, share = 0.75): number | null {
  const x = Math.max(0, Math.floor(x0) - 2), width = Math.min(source.width, Math.ceil(x1)) - x;
  const from = Math.max(0, Math.round(y0)), to = Math.min(source.height, Math.round(y1));
  if (width < 6 || to - from < 24) return null;
  const data = source.pixels({ x, y: from, width, height: to - from }, 1, Math.floor((to - from) / 24));
  const count = Math.floor(data.length / width);
  for (let i = 2; i < width - 1; i++) {
    let strong = 0, weak = 0;
    for (let o = i; o < count * width; o += width) {
      const d = contrast(data[o]!, data[o - 1]!);
      if (d > 6) strong++;
      else if (d >= 2 && data[o - 1] === data[o - 2] && data[o] === data[o + 1]) weak++;
    }
    if (strong >= count * share || strong + weak >= count * Math.max(0.9, share)) return x + i;
  }
  return null;
}
