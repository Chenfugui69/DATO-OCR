// 拼图排版只记原图索引和物理像素坐标。数组从底到顶，最后移动的在最上层。
import type { EditorCollage } from '@/lib/types';
import { bottom, right, union, type Rect } from '@/views/capture/geometry';

export interface Tile extends Rect {
  index: number;
}

export const initialTiles = (collage: EditorCollage): Tile[] =>
  collage.pieces.map(({ rect }, index) => ({ ...rect, index }));

export function layoutBounds(tiles: Tile[], pad: number): Rect {
  const { x, y, width, height } = tiles.reduce<Rect>(union, tiles[0]!);
  return { x: x - pad, y: y - pad, width: width + 2 * pad, height: height + 2 * pad };
}

/** 横排按从左到右，竖排按从上到下。拖到另一块前面后再点一下即可重新排紧。 */
export function pack(tiles: Tile[], axis: 'x' | 'y'): Tile[] {
  const other = axis === 'x' ? 'y' : 'x';
  let at = 0;
  return [...tiles]
    .sort((a, b) => a[axis] - b[axis] || a[other] - b[other] || a.index - b.index)
    .map((tile) => {
      const placed = { ...tile, x: 0, y: 0, [axis]: at };
      at += axis === 'x' ? tile.width : tile.height;
      return placed;
    });
}

function nearest(value: number, size: number, edges: number[], tolerance: number) {
  let best = tolerance + 1;
  let to = value;
  for (const edge of edges) {
    for (const target of [edge, edge - size]) {
      const distance = Math.abs(target - value);
      if (distance <= tolerance && distance < best) {
        best = distance;
        to = target;
      }
    }
  }
  return to;
}

/** 移动不裁到原先的外接框。边缘在屏幕上靠近时对齐，按 Alt 或用方向键时精确移动。 */
export function moveTile(tiles: Tile[], index: number, dx: number, dy: number, snap = 0): Tile[] {
  const tile = tiles.find((p) => p.index === index)!;
  const other = tiles.filter((p) => p !== tile);
  const x = nearest(tile.x + Math.round(dx), tile.width, other.flatMap((p) => [p.x, right(p)]), snap);
  const y = nearest(tile.y + Math.round(dy), tile.height, other.flatMap((p) => [p.y, bottom(p)]), snap);
  return [...other, { ...tile, x, y }];
}

export function sameLayout(a: Tile[], b: Tile[]) {
  return a.length === b.length && a.every((p, i) => p.index === b[i]!.index && p.x === b[i]!.x && p.y === b[i]!.y);
}

/**
 * 只缩放预览。拖动时锁住这三个数，松手后再把新的外接框挪回中央。
 * 最大放到一个像素对屏幕一个像素（和图片编辑打开时一样）：再放大字就糊了。四周各留 32，editor.rs 按它定窗口多高
 */
export function fitLayout(bounds: Rect, room: { width: number; height: number }, dpr: number) {
  const scale = Math.max(0.001, Math.min(1 / dpr, (room.width - 64) / bounds.width, (room.height - 64) / bounds.height));
  return {
    scale,
    left: (room.width - bounds.width * scale) / 2 - bounds.x * scale,
    top: (room.height - bounds.height * scale) / 2 - bounds.y * scale,
  };
}

/** 同一个物理坐标共用同一条显示边，两个紧挨的块在非整数缩放时也不会露出底色。 */
export function previewRect(rect: Rect, fit: ReturnType<typeof fitLayout>, dpr: number) {
  const px = (x: number) => Math.round(x * dpr) / dpr;
  const left = px(fit.left + rect.x * fit.scale);
  const top = px(fit.top + rect.y * fit.scale);
  return {
    left, top,
    width: px(fit.left + right(rect) * fit.scale) - left,
    height: px(fit.top + bottom(rect) * fit.scale) - top,
  };
}
