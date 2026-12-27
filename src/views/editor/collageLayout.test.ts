import { describe, expect, it } from 'vitest';
import { fitLayout, initialTiles, layoutBounds, moveTile, pack, previewRect, sameLayout, type Tile } from './collageLayout';

const initial: Tile[] = [
  { index: 0, x: 0, y: 20, width: 32, height: 40 },
  { index: 1, x: 88, y: 0, width: 80, height: 120 },
];

describe('可编辑拼图', () => {
  it('未拖动时保留屏幕上的相对位置，留边只算在最外圈', () => {
    const tiles = initialTiles({
      pieces: initial.map(({ index, ...rect }) => ({ imageId: String(index), rect })),
      fill: [255, 255, 255, 0], padding: 12,
    });
    expect(tiles).toEqual(initial);
    expect(layoutBounds(tiles, 12)).toEqual({ x: -12, y: -12, width: 192, height: 144 });
  });

  it('左边小图拖到上面，接近时吸到大图左上角，没有空行，原图和撤销记录不变', () => {
    const moved = moveTile(initial, 0, 85, -58, 4);
    expect(moved.map((p) => p.index)).toEqual([1, 0]);
    expect(moved[1]).toMatchObject({ x: 88, y: -40 });
    expect(layoutBounds(moved, 0)).toEqual({ x: 88, y: -40, width: 80, height: 160 });
    expect(initial[0]).toMatchObject({ x: 0, y: 20 });
  });

  it('精确微调不吸附，可向左移出原图', () => {
    expect(moveTile(initial, 0, 85.3, -58.3)[1]).toMatchObject({ x: 85, y: -38 });
    const moved = moveTile(initial, 1, -168, 20);
    expect(layoutBounds(moved, 0)).toEqual({ x: -80, y: 20, width: 112, height: 120 });
    expect(sameLayout(moved, [...moved])).toBe(true);
    expect(sameLayout(moved, [...moved].reverse())).toBe(false);
  });

  it('先调次序再一键横排或竖排，以当前的左右或上下为准', () => {
    const reversed = moveTile(initial, 0, 200, -90);
    expect(pack(reversed, 'x')).toEqual([{ ...initial[1], x: 0 }, { ...initial[0], x: 80, y: 0 }]);
    expect(pack(reversed, 'y')).toEqual([{ ...initial[0], y: 0 }, { ...initial[1], x: 0, y: 40 }]);
  });

  it('不同缩放的屏幕只改变预览，相邻的两块始终共用一条边', () => {
    const row = pack(initial, 'x');
    const bounds = layoutBounds(row, 2);
    for (const dpr of [1, 1.25, 1.5, 2]) {
      const fit = fitLayout(bounds, { width: 157, height: 156 }, dpr);
      const [a, b] = row.map((p) => previewRect(p, fit, dpr));
      expect(a!.left + a!.width).toBeCloseTo(b!.left);
      expect(a!.top).toEqual(b!.top);
    }
    expect(layoutBounds(row, 2)).toEqual(bounds);
  });

  it('预览最大是一个像素对屏幕一个像素：小图不放大，窗口按 editor.rs 的算法开时大图正好是原大小', () => {
    for (const dpr of [1, 1.5, 2]) {
      expect(fitLayout({ x: 0, y: 0, width: 310, height: 60 }, { width: 640, height: 300 }, dpr).scale).toBe(1 / dpr);
      const [w, h] = [2400, 1400];
      // 窗口：宽 = 图 + 64；高 = 图 + 标题栏 44 + 底下三行 134 + 64，中间留给图的就是去掉标题栏和三行
      const room = { width: w / dpr + 64, height: h / dpr + 64 };
      expect(fitLayout({ x: 0, y: 0, width: w, height: h }, room, dpr).scale).toBeCloseTo(1 / dpr, 6);
    }
    // 放不下的照旧缩小
    expect(fitLayout({ x: 0, y: 0, width: 2000, height: 100 }, { width: 564, height: 400 }, 2).scale).toBe(0.25);
  });
});
