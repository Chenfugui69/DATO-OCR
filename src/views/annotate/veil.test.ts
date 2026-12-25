import { describe, expect, it } from 'vitest';

import type { Rect } from '@/views/capture/geometry';

import { rgbaSource } from './pixels';
import { CELL_PERIOD, cellLevel, cellShades, cellSize, clusterBoxes, colorAt, lightness, NEUTRAL, PATCH, rimPatches, shade, softShade, strokeRects, toneOf, type MaskShape, type Tone } from './veil';

type Rgb = [number, number, number];
const WHITE: Rgb = [255, 255, 255];
const INK: Rgb = [20, 20, 24];

/** 3×5 点阵数字，画成大小随意的字 */
const GLYPHS = ['111101101101111', '010110010010111', '111001111100111', '111001111001111', '101101111001001', '111100111001111', '111100111101111', '111001010010010', '111101111101111', '111101111001111'];

/** 造一张图：底色上从 (x, y) 起写一串数字，每个点阵格 px 像素 */
function image(w: number, h: number, text: string, o: { x: number; y: number; px: number; bg?: Rgb; ink?: Rgb }) {
  const bg = o.bg ?? WHITE;
  const ink = o.ink ?? INK;
  const data = new Uint8ClampedArray(w * h * 4);
  for (let i = 0; i < w * h; i += 1) data.set([...bg, 255], i * 4);
  [...text].forEach((ch, n) => {
    const g = GLYPHS[Number(ch)]!;
    for (let k = 0; k < 15; k += 1) {
      if (g[k] !== '1') continue;
      const gx = o.x + (n * 4 + (k % 3)) * o.px;
      const gy = o.y + Math.floor(k / 3) * o.px;
      for (let y = gy; y < Math.min(h, gy + o.px); y += 1) for (let x = gx; x < Math.min(w, gx + o.px); x += 1) data.set([...ink, 255], (y * w + x) * 4);
    }
  });
  return rgbaSource(w, h, data);
}

/** 每个像素和周围一圈平均：小号字的边都是这样的过渡色，干净的纸和墨反而不多 */
function soften(src: ReturnType<typeof image>) {
  const { width: w, height: h } = src;
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y += 1) {
    for (let x = 0; x < w; x += 1) {
      const sum = [0, 0, 0];
      for (let j = -1; j <= 1; j += 1) for (let i = -1; i <= 1; i += 1) (src.get(x + i, y + j) ?? src.get(x, y)!).forEach((v, k) => (sum[k]! += v));
      data.set([...sum.map((v) => Math.round(v / 9)), 255], (y * w + x) * 4);
    }
  }
  return rgbaSource(w, h, data);
}


const FULL = (src: { width: number; height: number }): Rect => ({ x: 0, y: 0, width: src.width, height: src.height });
/** 和 render.ts 走同样的步骤：看外面一圈 → 定颜色 */
function tone(src: ReturnType<typeof image>, shape: MaskShape, o: { shapes?: MaskShape[]; frame?: Rect; scale?: number } = {}): Tone {
  const scale = o.scale ?? 1;
  const patches = rimPatches(shape, scale);
  return toneOf(patches, src.samplePatches(patches.map((p) => p.rect), PATCH), o.shapes ?? [shape], [{ rect: o.frame ?? FULL(src) }], scale);
}
/** 把盖住的地方全换成乱码（`hidden` 说哪些像素盖住了） */
function scramble(src: ReturnType<typeof image>, hidden: (x: number, y: number) => boolean) {
  const data = new Uint8ClampedArray(src.width * src.height * 4).fill(255);
  let n = 7;
  for (let y = 0; y < src.height; y += 1) {
    for (let x = 0; x < src.width; x += 1) {
      n = (Math.imul(n, 1103515245) + 12345) >>> 0;
      data.set(hidden(x, y) ? [(n >>> 16) & 255, (n >>> 8) & 255, (n >>> 20) & 255] : src.get(x, y)!, (y * src.width + x) * 4);
    }
  }
  return rgbaSource(src.width, src.height, data);
}
/** 每个像素都不一样的图：颜色渐变加细碎的起伏，当照片用 */
function photo(w: number, h: number) {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y += 1) for (let x = 0; x < w; x += 1) data.set([(x * 200) / w + ((x * 7 + y * 13) % 40), (y * 180) / h + ((x * 5 + y * 3) % 50), 120 + ((x * y) % 60), 255], (y * w + x) * 4);
  return rgbaSource(w, h, data);
}

const BOX = { rect: { x: 20, y: 18, width: 190, height: 24 } };
const LINE = { points: [{ x: 40, y: 60 }, { x: 120, y: 66 }, { x: 200, y: 58 }], width: 22 };

describe('打码推不回去', () => {
  it('底下换成乱码，颜色一点不变：框、涂抹、叠着的、照片上、贴着图边', () => {
    const page = image(240, 100, '13800138000', { x: 24, y: 22, px: 4 });
    const cases: [ReturnType<typeof image>, MaskShape, MaskShape[]][] = [
      [page, BOX, [BOX]],
      [page, LINE, [LINE]],
      [page, BOX, [BOX, { rect: { x: 100, y: 38, width: 90, height: 30 } }]],
      [photo(240, 100), BOX, [BOX, LINE]],
      [photo(240, 100), LINE, [BOX, LINE]],
      [photo(240, 100), { rect: { x: 0, y: 0, width: 120, height: 100 } }, [{ rect: { x: 0, y: 0, width: 120, height: 100 } }]],
    ];
    for (const [src, shape, shapes] of cases) {
      const under = (x: number, y: number) =>
        shapes.some((s) =>
          'rect' in s
            ? x >= s.rect.x && x < s.rect.x + s.rect.width && y >= s.rect.y && y < s.rect.y + s.rect.height
            : s.points.some((b, i) => {
                const a = s.points[i - 1] ?? b;
                const len = (b.x - a.x) ** 2 + (b.y - a.y) ** 2 || 1;
                const k = Math.max(0, Math.min(1, ((x + 0.5 - a.x) * (b.x - a.x) + (y + 0.5 - a.y) * (b.y - a.y)) / len));
                return Math.hypot(x + 0.5 - a.x - k * (b.x - a.x), y + 0.5 - a.y - k * (b.y - a.y)) <= s.width / 2 + 0.5;
              }),
        );
      expect(tone(scramble(src, under), shape, { shapes })).toEqual(tone(src, shape, { shapes }));
    }
  });

  it('选区外面的像素也不看', () => {
    const src = photo(240, 100);
    const frame = { x: 10, y: 10, width: 205, height: 60 };
    const outside = (x: number, y: number) => x < frame.x || y < frame.y || x >= frame.x + frame.width || y >= frame.y + frame.height;
    expect(tone(scramble(src, outside), BOX, { frame })).toEqual(tone(src, BOX, { frame }));
  });

  it('框紧贴着字、字边上全是过渡色，底色还是纸的颜色', () => {
    const tight = { rect: { x: 24, y: 20, width: 43 * 4, height: 20 } };
    for (const colors of [{}, { bg: INK, ink: WHITE }, { bg: [11, 92, 255] as Rgb, ink: WHITE }]) {
      const t = tone(soften(image(230, 60, '13800138000', { x: 24, y: 20, px: 4, ...colors })), tight);
      expect(t.flat).toBe(true);
      expect(t.base).toEqual(colors.bg ?? WHITE);
    }
  });

  it('整张图都盖住：没有颜色可看，用中性灰', () => {
    const src = photo(80, 60);
    expect(tone(src, { rect: { x: 0, y: 0, width: 80, height: 60 } })).toEqual(NEUTRAL);
  });
});

describe('底色', () => {
  it('旁边挨着头像、下面挨着浅灰气泡，还是认得出白底', () => {
    const data = new Uint8ClampedArray(200 * 80 * 4).fill(255);
    for (let y = 0; y < 80; y += 1) {
      for (let x = 0; x < 200; x += 1) {
        if (x < 40) data.set([(x * 9) % 200, (y * 7) % 120, 60, 255], (y * 200 + x) * 4);
        else if (y >= 46) data.set([242, 243, 245, 255], (y * 200 + x) * 4);
      }
    }
    const t = tone(rgbaSource(200, 80, data), { rect: { x: 42, y: 24, width: 60, height: 20 } });
    expect(t.flat).toBe(true);
    expect(t.base).toEqual(WHITE);
  });

  it('照片上不当成一种颜色，边上的颜色和旁边接得上', () => {
    const src = photo(240, 160);
    const t = tone(src, { rect: { x: 60, y: 40, width: 120, height: 80 } });
    expect(t.flat).toBe(false);
    const left = colorAt(t, 60, 80, 1);
    const right = colorAt(t, 180, 80, 1);
    expect(right[0] - left[0]).toBeGreaterThan(40);
  });
});

describe('明暗', () => {
  const flat = (base: Rgb): Tone => ({ flat: true, base, rim: [], up: lightness(base) < 0.62, gap: 1 });

  it('柔和：看得出盖过，又不扎眼（和底色差 2.5%–8% 的亮度），不改色相', () => {
    for (const base of [WHITE, [245, 246, 248], [11, 11, 13], [11, 92, 255], [128, 128, 128]] as Rgb[]) {
      const t = flat(base);
      for (const height of [16, 24, 60, 400]) {
        for (const v of [0, 0.5, 1]) {
          const d = Math.abs(lightness(shade(base, softShade(t, v, height), t.up)) - lightness(base));
          expect(d).toBeGreaterThan(0.025);
          expect(d).toBeLessThan(0.08);
        }
      }
    }
    const blue = shade([11, 92, 255], 0.054, true);
    expect(blue[2]).toBeGreaterThan(blue[1] + 100);
  });

  it('一行字高的条上下一个颜色，大块的才有渐变', () => {
    const t = flat(WHITE);
    expect(softShade(t, 0, 22)).toBe(softShade(t, 1, 22));
    expect(softShade(t, 1, 200)).toBeGreaterThan(softShade(t, 0, 200));
  });

  it('方格：三档都比底色深一点，换了种子就不一样，同一格每次都一样', () => {
    const t = flat(WHITE);
    const [a, b, c] = cellShades(t).map((k) => shade(t.base, k, t.up)[0]) as [number, number, number];
    expect(255 > a && a > b && b > c && c > 215).toBe(true);
    const grid = (seed: number) => Array.from({ length: 400 }, (_, i) => cellLevel(seed, (i % 20) - 5, Math.floor(i / 20) - 5));
    expect(grid(7)).toEqual(grid(7));
    expect(grid(7)).not.toEqual(grid(8));
    for (const level of [0, 1, 2]) expect(grid(7).filter((l) => l === level).length).toBeGreaterThan(40);
  });

  it('格子大小是固定的，各种缩放下都是整数个像素；整张网可以一张接一张地铺', () => {
    for (const scale of [1, 1.25, 1.5, 2]) {
      expect(Number.isInteger(cellSize(scale))).toBe(true);
      expect(Math.abs(cellSize(scale) / scale - cellSize(1))).toBeLessThan(0.5);
    }
    for (const [i, j] of [[0, 0], [7, 119], [119, 40], [-1, -5]] as const) expect(cellLevel(7, i + CELL_PERIOD, j - CELL_PERIOD)).toBe(cellLevel(7, i, j));
  });
});

describe('挨在一起的算一片', () => {
  it('挨着的算一片，离得远的各算各的', () => {
    const a = { x: 0, y: 0, width: 50, height: 20 };
    const b = { x: 52, y: 4, width: 40, height: 20 };
    const c = { x: 0, y: 200, width: 50, height: 20 };
    const [ra, rb, rc] = clusterBoxes([a, b, c], 4);
    expect(ra).toEqual({ x: 0, y: 0, width: 92, height: 24 });
    expect(rb).toEqual(ra);
    expect(rc).toEqual(c);
  });

  it('合起来之后又碰到别的，接着合', () => {
    // a、b 合起来的外框碰到了 c，单独看 c 谁也不挨着
    const a = { x: 0, y: 0, width: 100, height: 10 };
    const b = { x: 90, y: 8, width: 10, height: 100 };
    const c = { x: 20, y: 60, width: 10, height: 10 };
    const boxes = clusterBoxes([c, a, b], 0);
    expect(new Set(boxes.map((r) => JSON.stringify(r))).size).toBe(1);
  });

});

describe('涂抹的一笔拆成矩形', () => {
  const covers = (rects: Rect[], x: number, y: number) => rects.some((r) => x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height);

  it('横着涂一行就是一个矩形', () => {
    const points = Array.from({ length: 40 }, (_, i) => ({ x: 20 + i * 5, y: 50 + (i % 3) }));
    expect(strokeRects(points, 24)).toHaveLength(1);
    expect(strokeRects([{ x: 10, y: 10 }], 20)).toEqual([{ x: 0, y: 0, width: 20, height: 20 }]);
    expect(strokeRects([], 20)).toEqual([]);
  });

  it('斜着涂的拆开：笔画都盖得到，离得远的地方不盖', () => {
    // 只有两个采样点，中间也要补上
    const rects = strokeRects([{ x: 0, y: 0 }, { x: 400, y: 400 }], 20);
    expect(rects.length).toBeGreaterThan(10);
    for (let i = 0; i <= 400; i += 1) {
      expect(covers(rects, i, i)).toBe(true);
      expect(covers(rects, i + 7, i - 7)).toBe(true);
    }
    expect(covers(rects, 300, 100)).toBe(false);
  });
});
