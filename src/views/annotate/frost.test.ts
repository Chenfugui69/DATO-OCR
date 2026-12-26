import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Rect } from '@/views/capture/geometry';

import { composite, SoftCanvas } from './canvas.testkit';
import { AnnotationEngine } from './engine';
import { AROUND, BAND, frostLimit } from './frostLayer';
import { cellOf, emptyCells, finish, layoutSteps, scanCells, type Cells, type Layout } from './frost';
import { FACE, paintSteps } from './frostPaint';
import { defaultToolOptions, type Annotation } from './model';
import { rgbaSource } from './pixels';

// 「模糊」要守的（见 frost.ts 开头）：底下换成别的一样多的字，画出来一样；拖着画时已经露出来的一点不变；没算好时也
// 盖得严。测试跑在 Node 里，没有字体，字用随机的横竖笔画凑：一个字一个方块，笔画多少、在哪、两边留多宽都不一样。

type Rgb = [number, number, number];
/** 每次都一样的随机数 */
const dice = (seed: number) => () => {
  seed = (Math.imul(seed, 1103515245) + 12345) | 0;
  return ((seed >>> 8) & 0xffff) / 65536;
};
interface Picture {
  w: number;
  h: number;
  data: Uint8ClampedArray;
}
const blank = (w: number, h: number, color: (x: number, y: number) => Rgb): Picture => {
  const data = new Uint8ClampedArray(w * h * 4).fill(255);
  for (let y = 0; y < h; y += 1) for (let x = 0; x < w; x += 1) data.set(color(x, y), (y * w + x) * 4);
  return { w, h, data };
};
const block = (p: Picture, x0: number, y0: number, w: number, h: number, color: Rgb) => {
  for (let y = Math.max(0, y0); y < Math.min(p.h, y0 + h); y += 1) for (let x = Math.max(0, x0); x < Math.min(p.w, x0 + w); x += 1) p.data.set(color, (y * p.w + x) * 4);
};
/** 一行 `n` 个字，字高 `size` 像素、笔画粗 `thick` */
function write(p: Picture, x: number, y: number, n: number, size: number, thick: number, ink: Rgb, random: () => number) {
  for (let i = 0; i < n; i += 1) {
    const left = x + i * size + Math.round(size * 0.12 * random());
    const wide = Math.round(size * (0.8 + 0.08 * random()));
    const top = y + Math.round(size * 0.05 * random());
    const tall = Math.round(size * 0.9) - Math.round(size * 0.05 * random());
    const rows = 2 + Math.floor(random() * 4);
    // 头一横、末一横撑满，中间的随便
    for (let k = 0; k < rows; k += 1) block(p, left + (k % (rows - 1) ? Math.floor(random() * wide * 0.3) : 0), top + Math.round((k * (tall - thick)) / (rows - 1)), Math.round(wide * (k % (rows - 1) ? 0.4 + random() * 0.6 : 1)), thick, ink);
    for (let k = 0; k < 1 + Math.floor(random() * 3); k += 1) block(p, left + Math.floor(random() * (wide - thick)), top, thick, tall, ink);
    // 字缝里有些地方和底色差几级：真的字，笔画边上都有很淡的过渡
    const faint = 0.2 + random() * 0.5;
    for (let v = top; v < top + tall; v += 1) {
      for (let u = left; u < left + wide; u += 1) {
        const o = (v * p.w + u) * 4;
        if ([0, 1, 2].every((k) => p.data[o + k] === ink[k as 0]) || random() > faint) continue;
        for (let k = 0; k < 3; k += 1) p.data[o + k]! += Math.sign(ink[k as 0]! - p.data[o + k]!) * 4;
      }
    }
  }
}

const cellsOf = (p: Picture, scale: number): Cells => {
  const cell = cellOf(scale);
  const out = emptyCells(Math.ceil(p.w / cell), Math.ceil(p.h / cell), cell);
  scanCells(new Uint32Array(p.data.buffer.slice(0)), p.w, p.h, out);
  return out;
};
const all = (c: Cells) => new Uint8Array(c.cols * c.rows).fill(1);
/** 整张图的假模糊图 */
const frosted = (p: Picture, scale = 1) => {
  const cells = cellsOf(p, scale);
  const layout = finish(layoutSteps(cells, all(cells)));
  return { layout, ...finish(paintSteps(cells, layout, 7, 0, cells.rows)) };
};
const digest = (d: Uint8ClampedArray) => {
  let h = 7;
  for (const v of d) h = (Math.imul(h, 31) + v) | 0;
  return h;
};
/** 照着 `draw` 换着字画 `count` 张，能分出几种 */
const kinds = (count: number, draw: (random: () => number) => Picture, scale = 1) => new Set(Array.from({ length: count }, (_, i) => digest(frosted(draw(dice(i * 977 + 5)), scale).data))).size;

const PAPERS: Record<string, [Rgb, Rgb]> = {
  白底黑字: [[255, 255, 255], [16, 17, 20]],
  灰底: [[245, 246, 248], [59, 62, 69]],
  深底: [[11, 11, 13], [241, 242, 243]],
  蓝底白字: [[11, 92, 255], [255, 255, 255]],
};

describe('底下换成别的一样多的字，画出来一样', { timeout: 30_000 }, () => {
  /** 八个位置：字落在小格的哪儿不一样。返回每个位置能分出几种 */
  const spread = (scale: number, count: number, draw: (random: () => number, x: number, y: number) => Picture) =>
    Array.from({ length: 8 }, (_, k) => kinds(count, (random) => draw(random, (40 + k * 7) * scale, (40 + ((k * 5) % 13)) * scale), scale));
  /** 大多数位置一点都分不出来；长条的两头正好落在取整的分界上时，最多分出两三种 */
  const same = (list: number[], most = 3) => {
    expect(Math.max(...list), list.join()).toBeLessThanOrEqual(most);
    expect(list.reduce((a, b) => a + b, 0) / list.length, list.join()).toBeLessThanOrEqual(2);
  };

  for (const [name, [paper, ink]] of Object.entries(PAPERS)) {
    it(`${name}，一行小字`, () => {
      for (const scale of [1, 2]) {
        same(
          spread(scale, 24, (random, x, y) => {
            const p = blank(200 * scale, 100 * scale, () => paper);
            write(p, x, y, 5, 14 * scale, scale, ink, random);
            return p;
          }),
        );
      }
    });
  }

  it('大字：笔画再粗也只当成一行字，不会把笔画当成底', () => {
    same(
      spread(1, 20, (random, x, y) => {
        const p = blank(420, 180, () => [255, 255, 255]);
        write(p, x, y, 4, 64, 7, [16, 17, 20], random);
        return p;
      }),
      4,
    );
  });

  it('JPEG 压过的：字的四周有噪点', () => {
    same(
      spread(2, 20, (random, x, y) => {
        const p = blank(400, 200, () => [255, 255, 255]);
        write(p, x, y, 5, 28, 2, [16, 17, 20], random);
        for (let v = y - 6; v < y + 34; v += 1) {
          for (let u = x - 6; u < x + 150; u += 1) {
            const o = (v * p.w + u) * 4;
            for (let k = 0; k < 3; k += 1) p.data[o + k]! += (random() - 0.5) * 14;
          }
        }
        for (let k = 0; k < 5; k += 1) block(p, x + Math.floor(random() * 140), random() < 0.5 ? y - 5 : y + 31, 3, 3, [210, 210, 210]);
        return p;
      }),
      4,
    );
  });

  it('压在照片上的字：分得出的远比候选少', () => {
    const photo = (x: number, y: number): Rgb => [60 + 50 * Math.sin(x / 40) + ((x * 7 + y * 13) % 17), 90 + 40 * Math.sin(y / 30) + ((x * 5 + y * 3) % 19), 120 + ((x * 3 + y * 11) % 23)];
    const list = spread(2, 24, (random, x, y) => {
      const p = blank(400, 260, photo);
      write(p, x, y, 5, 28, 2, [255, 255, 255], random);
      return p;
    });
    expect(list.reduce((a, b) => a + b, 0) / list.length, list.join()).toBeLessThan(8);
  });

  /** 照 ClearType 那样描边：墨的左边一个像素偏红、右边一个偏蓝；只有一个像素宽的竖笔画，正中间也带色（落在半个像素上） */
  const fringe = (p: Picture, paper: Rgb, ink: Rgb) => {
    const from = p.data.slice();
    const isInk = (x: number, y: number) => x >= 0 && x < p.w && [0, 1, 2].every((k) => from[(y * p.w + x) * 4 + k] === ink[k as 0]);
    for (let y = 0; y < p.h; y += 1) {
      for (let x = 0; x < p.w; x += 1) {
        const thin = isInk(x, y) && !isInk(x - 1, y) && !isInk(x + 1, y);
        if (isInk(x, y) && !thin) continue;
        // 三个通道各盖住多少：左边缘先盖到蓝的，右边缘先盖到红的
        const part = thin ? (x % 2 ? [0.5, 0.8, 0.95] : [0.95, 0.8, 0.5]) : isInk(x + 1, y) ? [0.1, 0.35, 0.7] : isInk(x - 1, y) ? [0.7, 0.35, 0.1] : null;
        if (part) p.data.set(part.map((v, k) => paper[k as 0]! + (ink[k as 0]! - paper[k as 0]!) * v), (y * p.w + x) * 4);
      }
    }
  };
  const inkOf = (c: number) => [c & 255, (c >>> 8) & 255, (c >>> 16) & 255] as Rgb;
  const spreadOf = (c: number) => Math.max(...inkOf(c)) - Math.min(...inkOf(c));

  it('Windows 的 ClearType：字的左右描着红边、蓝边，还是灰字，和普通的字一样看不出', () => {
    for (const [paper, ink] of [PAPERS['白底黑字']!, PAPERS['深底']!]) {
      const draw = (random: () => number, x: number, y: number) => {
        const p = blank(200, 100, () => paper);
        write(p, x, y, 6, 14, 1, ink, random);
        fringe(p, paper, ink);
        return p;
      };
      same(spread(1, 24, (random, x, y) => draw(random, x, y)));
      for (let k = 0; k < 24; k += 1) for (const l of frosted(draw(dice(k * 71 + 1), 40 + k, 40)).layout.lines) expect(Math.max(...l.inks.map(spreadOf))).toBeLessThan(12);
    }
  });

  it('红色的大数字：从哪一格起笔，画出来都一样', () => {
    // 头一笔落在一段的分界左边还是右边，不能让行首那一截一会儿红一会儿灰
    const seen = new Set<string>();
    for (const x of [92, 96]) {
      const p = blank(460, 200, () => [255, 255, 255]);
      write(p, x, 60, 4, 72, 8, [217, 54, 62], dice(6));
      for (const l of frosted(p).layout.lines) seen.add(l.inks.join());
    }
    expect([...seen].flatMap((v) => v.split(',')).every((c) => spreadOf(+c) > 80)).toBe(true);
  });

  it('真的红字、蓝链接留着颜色，描了边也一样；和灰字写在一行时各是各的', () => {
    const white: Rgb = [255, 255, 255];
    const grey: Rgb = [40, 41, 45];
    for (const [ink, top] of [[[217, 54, 62], 0], [[11, 92, 255], 2]] as const) {
      const p = blank(420, 100, () => white);
      write(p, 20, 40, 8, 14, 1, grey, dice(3));
      write(p, 136, 40, 10, 14, 1, ink as unknown as Rgb, dice(5));
      fringe(p, white, grey);
      fringe(p, white, ink as unknown as Rgb);
      const { lines } = frosted(p).layout;
      expect(lines).toHaveLength(1);
      const inks = lines[0]!.inks;
      expect(spreadOf(inks[0]!), '灰字').toBeLessThan(12);
      const mid = inks[Math.floor((210 - lines[0]!.x0) / 32)]!;
      expect(spreadOf(mid), '彩色字').toBeGreaterThan(80);
      expect(inkOf(mid).indexOf(Math.max(...inkOf(mid)))).toBe(top);
    }
  });

  it('一个表情、小图标：不留颜色，高矮、浓淡都一样，看不出是哪个', () => {
    const kindsAt = (x: number, y: number) => {
      const seen = new Set<number>();
      for (let k = 0; k < 24; k += 1) {
        const random = dice(k * 131 + 9);
        const p = blank(160, 100, () => [255, 255, 255]);
        const color = (): Rgb => [random() * 255, random() * 255, random() * 255];
        // 圆的底子，大小差一点，里面几块别的颜色
        const [w, h] = [18 + Math.floor(random() * 5), 18 + Math.floor(random() * 5)];
        const face = color();
        for (let v = 0; v < h; v += 1) for (let u = 0; u < w; u += 1) if (((u + 0.5) / w - 0.5) ** 2 + ((v + 0.5) / h - 0.5) ** 2 < 0.25) p.data.set(face, ((y + v) * p.w + x + u) * 4);
        for (let q = 0; q < 3; q += 1) block(p, x + 3 + Math.floor(random() * 10), y + 3 + Math.floor(random() * 10), 4, 3, color());
        const f = frosted(p);
        for (const l of f.layout.lines) for (const c of l.inks) expect(spreadOf(c)).toBeLessThan(12);
        seen.add(digest(f.data));
      }
      return seen.size;
    };
    const list = [[40, 40], [47, 43], [54, 46], [61, 41], [70, 44], [75, 47]].map(([x, y]) => kindsAt(x!, y!));
    expect(Math.max(...list), list.join()).toBeLessThanOrEqual(4);
    expect(list.reduce((a, b) => a + b, 0) / list.length, list.join()).toBeLessThan(2.5);
  });

  it('二维码：一大块里的花样看不出来', () => {
    expect(
      kinds(20, (random) => {
        const p = blank(240, 200, () => [255, 255, 255]);
        for (let v = 0; v < 25; v += 1) for (let u = 0; u < 25; u += 1) if (random() < 0.5 || (v % 24 === 0 && u % 3 === 0) || (u % 24 === 0 && v % 3 === 0)) block(p, 40 + u * 5, 32 + v * 5, 5, 5, [0, 0, 0]);
        return p;
      }),
    ).toBeLessThanOrEqual(4);
  });
});

describe('版面', () => {
  const page = () => {
    // 灰页面上一个绿气泡，里面两行字；右边一张照片
    const p = blank(480, 200, () => [237, 237, 237]);
    block(p, 30, 30, 220, 66, [149, 236, 105]);
    const random = dice(3);
    write(p, 44, 42, 13, 14, 1, [17, 17, 17], random);
    write(p, 44, 66, 6, 14, 1, [17, 17, 17], random);
    for (let y = 30; y < 150; y += 1) for (let x = 300; x < 440; x += 1) p.data.set([200 - y + ((x * 7) % 23), 90 + ((x * 5 + y * 3) % 31), 60 + ((x * y) % 40)], (y * p.w + x) * 4);
    return p;
  };

  it('一行字一个长条，底色、照片各归各', () => {
    const { layout } = frosted(page());
    expect(layout.lines.map((l) => [l.y, l.h])).toEqual([[48, 12], [72, 12]]);
    expect(layout.lines[0]!.x1).toBeGreaterThan(layout.lines[1]!.x1 + 60);
    const kindAt = (x: number, y: number) => layout.kind[(y >> 2) * layout.cols + (x >> 2)];
    expect([kindAt(10, 10), kindAt(100, 50), kindAt(370, 90)]).toEqual([1, 1, 2]);
    expect(layout.paper[(50 >> 2) * layout.cols + (100 >> 2)]! & 0xffffff).toBe(149 | (236 << 8) | (105 << 16));
  });

  it('孤零零的小点、短横线、边框不画成字；写满字的按钮是底，一个方方的大字不是', () => {
    const p = blank(400, 200, () => [255, 255, 255]);
    block(p, 30, 30, 3, 3, [40, 40, 40]);
    block(p, 240, 40, 36, 1, [40, 40, 40]);
    block(p, 60, 20, 120, 1, [60, 60, 60]);
    block(p, 60, 20, 1, 60, [60, 60, 60]);
    block(p, 60, 80, 120, 1, [60, 60, 60]);
    block(p, 180, 20, 1, 61, [60, 60, 60]);
    expect(frosted(p).layout.lines).toHaveLength(0);
    // 蓝按钮里两行白字，没有哪一块是整片干净的
    const button = blank(400, 200, () => [255, 255, 255]);
    block(button, 40, 40, 160, 48, [11, 92, 255]);
    const random = dice(12);
    write(button, 46, 48, 11, 13, 1, [255, 255, 255], random);
    write(button, 46, 66, 11, 13, 1, [255, 255, 255], random);
    // 右边一个「国」那样的大字：外面一圈粗框，里面挤满笔画
    for (const k of [0, 13, 26, 39, 52]) block(button, 260, 40 + k, 60, 8, [11, 92, 255]);
    for (const k of [0, 26, 52]) block(button, 260 + k, 40, 8, 60, [11, 92, 255]);
    const { layout } = frosted(button);
    const paperAt = (x: number, y: number) => layout.paper[(y >> 2) * layout.cols + (x >> 2)]! & 0xffffff;
    const blue = 11 | (92 << 8) | (255 << 16);
    expect(paperAt(100, 64)).toBe(blue);
    expect(paperAt(264, 70)).toBe(0xffffff);
    expect(layout.lines.map((l) => l.paper & 0xffffff).sort()).toEqual([blue, blue, 0xffffff]);
  });

  it('带框线的表格：线不算字，不会把字粘成一整块', () => {
    const p = blank(400, 160, () => [255, 255, 255]);
    for (const y of [20, 50, 80, 110]) block(p, 20, y, 361, 1, [200, 203, 210]);
    for (const x of [20, 140, 260, 380]) block(p, x, 20, 1, 91, [200, 203, 210]);
    const random = dice(9);
    for (let r = 0; r < 3; r += 1) for (let c = 0; c < 3; c += 1) write(p, 32 + c * 120, 28 + r * 30, 4, 14, 1, [28, 29, 33], random);
    expect(frosted(p).layout.lines.filter((l) => l.x1 - l.x0 > 40)).toHaveLength(9);
  });

  it('两个气泡中间带噪点的窄缝不算照片；照片里和页面差不多黑的一大片还是照片', () => {
    const random = dice(17);
    const shake = (c: Rgb, by: number): Rgb => c.map((v) => v + (random() - 0.5) * by) as Rgb;
    // 灰页面，上面一个白气泡，隔 12 点是一个满是噪点的绿气泡（JPEG 压过的样子），缝里也有噪点
    const chat = blank(400, 200, () => [237, 237, 237]);
    block(chat, 40, 20, 240, 60, [255, 255, 255]);
    for (let y = 80; y < 92; y += 1) for (let x = 120; x < 280; x += 1) chat.data.set(shake([237, 237, 237], 26), (y * chat.w + x) * 4);
    for (let y = 92; y < 132; y += 1) for (let x = 120; x < 360; x += 1) chat.data.set(shake([149, 236, 105], 60), (y * chat.w + x) * 4);
    const a = frosted(chat).layout;
    const kinds = (l: Layout, x0: number, x1: number, y0: number, y1: number) => {
      const seen = new Set<number>();
      for (let r = y0 >> 2; r < y1 >> 2; r += 1) for (let c = x0 >> 2; c < x1 >> 2; c += 1) seen.add(l.kind[r * l.cols + c]!);
      return [...seen];
    };
    expect(kinds(a, 140, 260, 80, 92)).toEqual([1]);
    expect(kinds(a, 140, 340, 96, 128)).toEqual([2]);
    // 黑页面上一张夜景：上半边亮，下半边和页面差不多黑、带一点噪点
    const night = blank(400, 240, () => [10, 10, 12]);
    for (let y = 40; y < 180; y += 1) for (let x = 60; x < 340; x += 1) night.data.set(y < 100 ? shake([120, 100, 90], 80) : shake([16, 16, 18], 24), (y * night.w + x) * 4);
    const b = frosted(night).layout;
    expect(kinds(b, 72, 328, 48, 168)).toEqual([2]);
  });

  it('照片糊得多重：脸有多大才糊多重，小照片不跟着加重', () => {
    const p = blank(1000, 900, (x, y) => [120 + 90 * Math.sin(x / 60) + ((x * 7 + y * 13) % 9), 110 + 80 * Math.sin(y / 50) + ((x * 5 + y * 3) % 7), 100]);
    const paint = (pic: Picture, level: number) => {
      const cells = cellsOf(pic, 1);
      return finish(paintSteps(cells, finish(layoutSteps(cells, all(cells))), 7, 0, cells.rows, level)).data;
    };
    const rough = (d: Uint8ClampedArray) => {
      const v = Array.from({ length: d.length >> 2 }, (_, i) => d[i * 4]!);
      const mean = v.reduce((a, b) => a + b, 0) / v.length;
      return Math.sqrt(v.reduce((a, b) => a + (b - mean) ** 2, 0) / v.length);
    };
    const levels = [0, 1, 2].map((l) => rough(paint(p, l)));
    expect(levels[1]).toBeLessThan(levels[0]!);
    expect(levels[2]).toBeLessThan(levels[1]! * 0.7);
    const small = blank(180, 120, (x, y) => [120 + 90 * Math.sin(x / 20) + ((x * 7 + y * 13) % 9), 90, 100]);
    expect(paint(small, 2)).toEqual(paint(small, 0));
  });

  it('长图一带一带算，和整张一起算的一样，接缝处不断', () => {
    const p = blank(240, 1600, () => [255, 255, 255]);
    const random = dice(21);
    for (let y = 20; y < 1560; y += 24) write(p, 20, y, 6 + Math.floor(random() * 8), 14, 1, [30, 30, 34], random);
    const cells = cellsOf(p, 1);
    const whole = frosted(p);
    const { cols } = cells;
    const cut = (r0: number, r1: number): Cells => {
      const part = (a: Uint32Array | Uint8Array) => a.slice(r0 * cols, r1 * cols);
      return { ...cells, top: r0, rows: r1 - r0, a: part(cells.a) as Uint32Array, e: part(cells.e) as Uint32Array, m: part(cells.m) as Uint32Array, n: part(cells.n) as Uint8Array, bits: part(cells.bits) as Uint8Array };
    };
    for (const from of [0, 128, 256]) {
      const s = cut(Math.max(0, from - 64), Math.min(cells.rows, from + 192));
      const layout: Layout = finish(layoutSteps(s, all(s)));
      const band = finish(paintSteps(s, layout, 7, from, from + 128));
      const row = band.w * 4;
      expect(digest(band.data)).toBe(digest(whole.data.slice(from * 2 * row, (from + 128) * 2 * row)));
    }
  });
});

describe('照片', { timeout: 30_000 }, () => {
  const NIGHT: Rgb = [11, 11, 13];
  /**
   * 一张 208×116 的照片：上面花，往下越来越暗，最下面和深色页面差不多黑、带一点噪点（JPEG 就是这样）。`shape`：哪些像素在照片里
   */
  const photo = (p: Picture, x0: number, y0: number, shape: (x: number, y: number) => boolean = () => true, w = 208, h = 116, end: Rgb = [9, 9, 10]) => {
    const random = dice(41);
    for (let y = 0; y < h; y += 1) {
      const dark = Math.min(1, Math.max(0, (y / h - 0.35) / 0.35));
      for (let x = 0; x < w; x += 1) {
        const top = [150 + 70 * Math.sin(x / 17) + 60 * (random() - 0.5), 90 + 50 * Math.sin((x + y) / 11), 60 + 50 * random()];
        const c = top.map((v, k) => v * (1 - dark) + (end[k as 0]! + 5 * (random() - 0.5)) * dark) as Rgb;
        if (shape(x, y)) p.data.set(c, ((y0 + y) * p.w + x0 + x) * 4);
      }
    }
  };
  /** 照片的格：每一列最上、最下一格在第几行，每一行最左、最右一格在第几列。都一样的才是平直的矩形 */
  const sides = (l: Layout) => {
    const top = new Set<number>();
    const low = new Set<number>();
    const left = new Set<number>();
    const right = new Set<number>();
    const at = (r: number, c: number) => l.kind[r * l.cols + c] === 2;
    for (let c = 0; c < l.cols; c += 1) {
      const rows = Array.from({ length: l.rows }, (_, r) => r).filter((r) => at(r, c));
      if (!rows.length) continue;
      top.add(rows[0]!);
      low.add(rows.at(-1)!);
    }
    for (let r = 0; r < l.rows; r += 1) {
      const cols = Array.from({ length: l.cols }, (_, c) => c).filter((c) => at(r, c));
      if (!cols.length) continue;
      left.add(cols[0]!);
      right.add(cols.at(-1)!);
    }
    return [top, low, left, right].map((s) => [...s]);
  };

  it('底部暗下去、压着时长的缩略图：轮廓是平直的矩形，压着的字不另外冒出影子；时长换了，画出来一样', () => {
    const seen = new Set<number>();
    for (let k = 0; k < 12; k += 1) {
      const random = dice(k * 31 + 7);
      const p = blank(320, 200, () => NIGHT);
      photo(p, 40, 32);
      write(p, 180, 126, 5, 12, 1, [255, 255, 255], random);
      // 播放数、时长占了大半行：认轮廓时要能跨过去
      write(p, 46, 126, 10, 12, 1, [255, 255, 255], random);
      const { layout, data } = frosted(p);
      expect(sides(layout)).toEqual([[8], [36], [10], [61]]);
      expect(layout.lines).toHaveLength(0);
      seen.add(digest(data));
    }
    expect(seen.size).toBeLessThanOrEqual(2);
  });

  it('白页面上顶边泛白的照片，轮廓也是平直的', () => {
    const p = blank(320, 200, () => [255, 255, 255]);
    const turned = blank(208, 116, () => NIGHT);
    photo(turned, 0, 0, () => true, 208, 116, [251, 251, 252]);
    for (let y = 0; y < 116; y += 1) for (let x = 0; x < 208; x += 1) p.data.set(turned.data.subarray((y * 208 + x) * 4, (y * 208 + x) * 4 + 4), ((32 + 115 - y) * p.w + 40 + x) * 4);
    expect(sides(frosted(p).layout)).toEqual([[8], [36], [10], [61]]);
  });

  it('压过的绿气泡：不往外撑，盖不到缝和下面的白气泡', () => {
    const random = dice(19);
    const shake = (c: Rgb, by: number): Rgb => c.map((v) => v + (random() - 0.5) * by) as Rgb;
    // 灰页面，绿气泡，隔十来点是白气泡；缝里带着噪点（只有这一边有）。绿气泡的下沿没对齐小格，那一格大半是灰的：
    // 一格比一格差得都不多，看着就像照片在慢慢变淡
    const p = blank(400, 220, () => [237, 237, 237]);
    for (let y = 40; y < 77; y += 1) for (let x = 120; x < 360; x += 1) p.data.set(shake([149, 236, 105], 60), (y * p.w + x) * 4);
    block(p, 40, 92, 260, 60, [255, 255, 255]);
    for (let y = 77; y < 92; y += 1) for (let x = 120; x < 360; x += 1) p.data.set(shake([237, 237, 237], 26), (y * p.w + x) * 4);
    expect(sides(frosted(p).layout)).toEqual([[10], [19], [30], [89]]);
  });

  it('圆头像还是圆的，不补成方的', () => {
    const p = blank(200, 160, () => NIGHT);
    photo(p, 60, 40, (x, y) => Math.hypot(x + 0.5 - 32, y + 0.5 - 32) < 32, 64, 64);
    const { kind, cols } = frosted(p).layout;
    const at = (x: number, y: number) => kind[(y >> 2) * cols + (x >> 2)];
    expect([at(62, 42), at(121, 42), at(62, 101), at(121, 101)]).toEqual([1, 1, 1, 1]);
    // 最外面一两格不算
    expect([at(92, 48), at(66, 72), at(117, 72), at(92, 93), at(92, 72)]).toEqual([2, 2, 2, 2, 2]);
  });

  it('照片里另有一块底（车牌）：整块留着，不露出字的样子', () => {
    const seen = new Set<string>();
    for (let k = 0; k < 8; k += 1) {
      const p = blank(320, 200, () => NIGHT);
      photo(p, 40, 32);
      block(p, 80, 40, 120, 36, [21, 87, 192]);
      write(p, 88, 47, 5, 22, 2, [255, 255, 255], dice(k * 13 + 3));
      const { layout } = frosted(p);
      const rows: string[] = [];
      for (let y = 40; y < 76; y += 4) rows.push(Array.from({ length: 30 }, (_, c) => layout.kind[(y >> 2) * layout.cols + 20 + c]).join(''));
      seen.add(rows.join('/'));
      expect(rows.join('')).toMatch(/^1+$/);
    }
    expect(seen.size).toBe(1);
  });

  it('大红、纹理很密的照片还是红的，明暗也差不多；灰的还是灰的', () => {
    const mean = (d: Uint8ClampedArray, w: number, k: number) => {
      const sum = [0, 0, 0];
      for (let y = 40; y < 140; y += k) for (let x = 48; x < 240; x += k) for (let q = 0; q < 3; q += 1) sum[q]! += d[((y / k) * w + x / k) * 4 + q]!;
      return sum.map((v) => (v * k * k) / (100 * 192)) as Rgb;
    };
    const paint = (bright: Rgb, dark: number) => {
      const random = dice(5);
      const p = blank(320, 200, () => [245, 246, 248]);
      // 亮的一条、黑的一条：每个小格里反差都很大。隔一段是整片的黑：只信平整的小格的话，整张都是黑的
      for (let y = 32; y < 148; y += 1) for (let x = 40; x < 248; x += 1) p.data.set(x % 20 < 11 && (x + Math.round(3 * Math.sin(y / 5))) % 7 < 4 ? (bright.map((v) => v * (0.8 + 0.4 * random())) as Rgb) : [dark + 10 * random(), dark + 10 * random(), dark + 10 * random()], (y * p.w + x) * 4);
      const f = frosted(p);
      return [mean(p.data, p.w, 1), mean(f.data, f.w, 2)] as const;
    };
    const [real, red] = paint([210, 30, 24], 0);
    expect(red[0]).toBeGreaterThan(real[0] * 0.6);
    expect(red[0]).toBeLessThan(real[0] * 1.4);
    expect(red[0] - red[1]).toBeGreaterThan((real[0] - real[1]) * 0.75);
    const [dim, grey] = paint([112, 112, 113], 16);
    expect(Math.max(...grey) - Math.min(...grey)).toBeLessThan(6);
    expect(grey[0], `明暗 ${dim[0]} → ${grey[0]}`).toBeGreaterThan(dim[0] * 0.7);
    expect(grey[0], `明暗 ${dim[0]} → ${grey[0]}`).toBeLessThan(dim[0] * 1.4);
  });

  it('长图里跨着两带的照片，接缝处不断', () => {
    const p = blank(320, 1600, () => NIGHT);
    // 接缝在 512、1024 点。第二张比一带上下多看的那截还高
    photo(p, 40, 440);
    photo(p, 40, 700, () => true, 240, 620);
    const cells = cellsOf(p, 1);
    const whole = frosted(p);
    const { cols } = cells;
    for (const from of [128, 256]) {
      const r0 = from - 64;
      const r1 = Math.min(cells.rows, from + 192);
      const part = (a: Uint32Array | Uint8Array) => a.slice(r0 * cols, r1 * cols);
      const s: Cells = { ...cells, top: r0, rows: r1 - r0, a: part(cells.a) as Uint32Array, e: part(cells.e) as Uint32Array, m: part(cells.m) as Uint32Array, n: part(cells.n) as Uint8Array, bits: part(cells.bits) as Uint8Array };
      const band = finish(paintSteps(s, finish(layoutSteps(s, all(s))), 7, from, from + 128));
      const row = band.w * 4;
      let most = 0;
      // 接缝下面四行
      for (let i = 0; i < row * 4; i += 1) most = Math.max(most, Math.abs(band.data[i]! - whole.data[from * 2 * row + i]!));
      expect(most, `接缝 ${from * 4}`).toBeLessThanOrEqual(1);
    }
  });

  it('长图里大大小小的照片，有的暗到和页面一样：一带一带认出来的和整张一起认的一样', () => {
    for (const seed of [68, 79, 107, 191, 199]) {
      const random = dice(seed * 977);
      const dark = seed % 3 > 0;
      const page: Rgb = dark ? [18, 19, 22] : [255, 255, 255];
      const p = blank(360, 1200, () => page);
      for (let y = 8 + Math.floor(random() * 60); y < 1150; ) {
        const h = Math.min(1190 - y, 80 + Math.floor(random() * 420));
        if (random() < 0.8) {
          const [wide, tall, a, b, end] = [20 + random() * 60, 20 + random() * 60, random() * 6, random() * 6, random()];
          const w = 200 + Math.floor(random() * 140);
          for (let v = 0; v < h; v += 1) {
            for (let u = 0; u < w; u += 1) {
              // 往上、往下暗到页面的颜色，中间也有几块和页面差不多的
              const fade = Math.max(0, Math.min(1, (end < 0.4 ? v / h : end < 0.7 ? 1 - v / h : 1) * 1.6));
              let g = page[0] + (110 + 90 * Math.sin(u / wide + a) * Math.sin(v / tall + b) + (random() - 0.5) * 12 - page[0]) * fade;
              if (Math.sin(u / 40 + a * 3) + Math.sin(v / 33 + b) > 1.2) g = page[0] + (random() - 0.5) * 4;
              p.data.set([g, g * 0.9, g * 0.8], ((y + v) * p.w + 12 + u) * 4);
            }
          }
        } else for (let k = 0; k < h - 20; k += 24) write(p, 20, y + k, 12, 14, 1, dark ? [230, 230, 232] : [16, 17, 20], random);
        y += h + 4 + Math.floor(random() * 20);
      }
      const cells = cellsOf(p, 1);
      const { cols, rows } = cells;
      const whole = finish(layoutSteps(cells, all(cells)));
      for (let from = 0; from < rows; from += BAND) {
        const r0 = Math.max(0, from - AROUND);
        const r1 = Math.min(rows, from + BAND + AROUND);
        const part = (a: Uint32Array | Uint8Array) => a.slice(r0 * cols, r1 * cols);
        const s: Cells = { ...cells, top: r0, rows: r1 - r0, a: part(cells.a) as Uint32Array, e: part(cells.e) as Uint32Array, m: part(cells.m) as Uint32Array, n: part(cells.n) as Uint8Array, bits: part(cells.bits) as Uint8Array };
        const { kind, paper } = finish(layoutSteps(s, all(s)));
        let off = 0;
        for (let i = from * cols; i < Math.min(rows, from + BAND) * cols; i += 1) if (kind[i - r0 * cols] !== whole.kind[i] || (whole.kind[i] === 1 && paper[i - r0 * cols] !== whole.paper[i])) off += 1;
        expect(off, `${seed} 第 ${from / BAND} 带`).toBeLessThan(20);
      }
    }
  });

  it('大照片的最后一带只剩窄窄一条：糊得和上面一样重，接缝处没有横线', () => {
    const p = blank(480, 1100, () => NIGHT);
    photo(p, 0, 0, () => true, 480, 1100);
    const cells = cellsOf(p, 1);
    const { cols, rows } = cells;
    const seen = all(cells);
    const whole = finish(paintSteps(cells, finish(layoutSteps(cells, seen)), 7, 0, rows, 2));
    const from = 256;
    const r0 = from - AROUND;
    const part = (a: Uint32Array | Uint8Array) => a.slice(r0 * cols);
    const s: Cells = { ...cells, top: r0, rows: rows - r0, a: part(cells.a) as Uint32Array, e: part(cells.e) as Uint32Array, m: part(cells.m) as Uint32Array, n: part(cells.n) as Uint8Array, bits: part(cells.bits) as Uint8Array };
    const band = finish(paintSteps(s, finish(layoutSteps(s, all(s))), 7, from, rows, 2));
    let most = 0;
    for (let i = 0; i < band.w * 16; i += 1) most = Math.max(most, Math.abs(band.data[i]! - whole.data[from * 2 * band.w * 4 + i]!));
    expect(most).toBeLessThanOrEqual(2);
    // 多看的这一截，已经够算到最重的那一级
    expect(AROUND * 4).toBeGreaterThan(FACE * 2);
  });

  it('平平的一片天：盖出来的颜色不偏，也不是一格深一格浅', () => {
    for (const sky of [[126, 160, 196], [228, 190, 160], [150, 120, 190], [96, 140, 170]] as Rgb[]) {
      const random = dice(sky[0]);
      const p = blank(320, 200, (x, y) => [0, 1, 2].map((k) => sky[k as 0]! + Math.round(4 * Math.sin(x / 60 + y / 40) + (random() - 0.5) * 5)) as Rgb);
      const f = frosted(p);
      expect(f.layout.photo).toBe(true);
      const sum = [0, 0, 0];
      const low = [255, 255, 255];
      const high = [0, 0, 0];
      for (let o = 0; o < f.data.length; o += 4) {
        for (let k = 0; k < 3; k += 1) {
          sum[k]! += f.data[o + k]!;
          low[k] = Math.min(low[k]!, f.data[o + k]!);
          high[k] = Math.max(high[k]!, f.data[o + k]!);
        }
      }
      for (let k = 0; k < 3; k += 1) {
        expect(Math.abs((sum[k]! * 4) / f.data.length - sky[k as 0]!), `${sky} 平均`).toBeLessThan(13);
        expect(high[k]! - low[k]!, `${sky} 深浅`).toBeLessThan(22);
      }
    }
  });

  it('平平的一片天上写着字：换个颜色的字，盖出来的颜色不跟着变', () => {
    for (const [rows, thick, size] of [[2, 2, 22], [3, 1, 20]] as const) {
      // 三种颜色一样亮，占不到一成的地方；底色不挨着哪两档的分界
      const [first, ...rest] = ([[220, 60, 60], [40, 110, 255], [20, 150, 100]] as Rgb[]).map((ink) => {
        const p = blank(320, 256, (x, y) => [96, 140, 170].map((v) => v + Math.round(4 * Math.sin(x / 60 + y / 40)) + ((x * 7 + y * 13) % 4)) as Rgb);
        for (let k = 0; k < rows; k += 1) write(p, 24, 30 + k * 64, 7, size, thick, ink, dice(k + 9));
        const f = frosted(p);
        expect(f.layout.photo).toBe(true);
        return f.data;
      });
      for (const other of rest) expect(Math.max(...other.map((v, o) => Math.abs(v - first![o]!))), `${rows} 行`).toBeLessThanOrEqual(1);
    }
  });

  it('字距宽的大号码，一个字自己是一小块照片：照整排的大小糊，不照单个字的', () => {
    /** 一个字里亮暗相间的几横，糊完正中间那横还比上下暗多少 */
    const dip = (count: number) => {
      const p = blank(60 + count * 140, 280, () => [250, 250, 250]);
      for (let k = 0; k < count; k += 1) for (let y = 0; y < 200; y += 1) for (let x = 0; x < 92; x += 1) p.data.set([0, 1, 2].map((h) => (Math.floor(y / 40) % 2 ? 150 : 60) + ((x * 7 + y * 13 + h * 5) % 23)), ((40 + y) * p.w + 30 + k * 140 + x) * 4);
      const cells = cellsOf(p, 1);
      const layout = finish(layoutSteps(cells, all(cells)));
      const { data, w } = finish(paintSteps(cells, layout, 7, 0, cells.rows, 2));
      const at = (y: number) => data[((y >> 1) * w + 38) * 4 + 1]!;
      return (at(100) + at(180)) / 2 - at(140);
    };
    expect(dip(1)).toBeGreaterThan(20);
    expect(Math.abs(dip(5))).toBeLessThan(12);
  });
});

describe('照真的样子画出来的，先得证明自己是底', { timeout: 30_000 }, () => {
  /** 只看得到 `see` 里的格 */
  const seen = (p: Picture, see: (x: number, y: number) => boolean, scale = 1) => {
    const cells = cellsOf(p, scale);
    const vis = new Uint8Array(cells.cols * cells.rows);
    for (let i = 0; i < vis.length; i += 1) if (see((i % cells.cols) * 4, Math.floor(i / cells.cols) * 4)) vis[i] = 1;
    const layout = finish(layoutSteps(cells, vis));
    return { cells, vis, layout, ...finish(paintSteps(cells, layout, 7, 0, cells.rows)) };
  };
  /** 画出来最深的有多深。真的笔画是黑的，假的墨最多到一半 */
  const darkest = (f: { data: Uint8ClampedArray; w: number; layout: Layout }, x0 = 0) => {
    let low = 255;
    for (let o = 0; o < f.data.length; o += 4) {
      const x = (o >> 2) % f.w;
      const y = Math.floor((o >> 2) / f.w);
      if (x >= x0 && f.layout.kind[(y >> 1) * f.layout.cols + (x >> 1)]) low = Math.min(low, f.data[o + 1]!);
    }
    return low;
  };
  const white = () => [255, 255, 255] as Rgb;
  const INK: Rgb = [16, 17, 20];
  const share = (l: Layout, kind: number) => l.kind.reduce((t, k) => t + (k === kind ? 1 : 0), 0) / l.kind.length;

  /**
   * 压过的风景照：上面是天空，每 8 个像素一个颜色，慢慢变；下面是山，山脊高高低低。`flat`：天空过曝了，整片一个颜色
   */
  const landscape = (p: Picture, x0: number, y0: number, w: number, h: number, flat = false, seed = 3, rough = 1) => {
    const random = dice(seed);
    const ridge = (x: number) => h * (0.5 + rough * (0.16 * Math.sin(x / 37 + seed) + 0.1 * Math.sin(x / 11)));
    for (let y = 0; y < h; y += 1) {
      for (let x = 0; x < w; x += 1) {
        const sky = 214 - Math.floor(y / 8) * 2 - (Math.floor(x / 8) % 3);
        const c: Rgb = y < ridge(x) ? (flat ? [226, 232, 240] : [sky - 20, sky - 4, sky + 14]) : [40 + 50 * random(), 50 + 44 * random(), 34 + 30 * random()];
        p.data.set(c, ((y0 + y) * p.w + x0 + x) * 4);
      }
    }
  };

  it('照片：天空再平滑、过曝成一片也不单独当底，山的轮廓不露；放在页面上，外框是平直的', () => {
    for (const flat of [false, true]) {
      for (const page of [[255, 255, 255], [21, 23, 26]] as Rgb[]) {
        const p = blank(480, 360, () => page);
        landscape(p, 40, 40, 400, 280, flat);
        const { layout } = frosted(p);
        for (let r = 0; r < layout.rows; r += 1) for (let c = 0; c < layout.cols; c += 1) expect(layout.kind[r * layout.cols + c], `${flat} ${c},${r}`).toBe(r >= 10 && r < 80 && c >= 10 && c < 110 ? 2 : 1);
      }
      // 选区里全是照片：还认作底的只能是平直的一条，山脊不许露出来
      for (let seed = 1; seed < 6; seed += 1) {
        const p = blank(440, 300, white);
        landscape(p, 0, 0, 440, 300, flat, seed);
        const { layout, data, w } = frosted(p);
        const edge = new Set<number>();
        for (let c = 0; c < layout.cols; c += 1) for (let r = 1; r < layout.rows; r += 1) if (layout.kind[r * layout.cols + c] !== layout.kind[(r - 1) * layout.cols + c]) edge.add(r);
        expect(edge.size, `${flat} ${seed}`).toBeLessThanOrEqual(1);
        // 隔 8 点差得多的是硬边
        let hard = 0;
        for (let y = 0; y < data.length / 4 / w - 4; y += 1) for (let x = 0; x < w; x += 1) if (Math.abs(data[(y * w + x) * 4 + 1]! - data[((y + 4) * w + x) * 4 + 1]!) > 40) hard += 1;
        expect(hard, `${flat} ${seed}`).toBe(0);
      }
    }
  });

  it('海天一线：天空的边再直，颜色是慢慢变的，也还是照片', () => {
    const p = blank(480, 360, white);
    landscape(p, 40, 40, 400, 280, false, 3, 0);
    const { layout } = frosted(p);
    for (let r = 10; r < 80; r += 1) for (let c = 10; c < 110; c += 1) expect(layout.kind[r * layout.cols + c], `${c},${r}`).toBe(2);
  });

  it('深色页面上的照片，暗的那边一点点暗到和页面一样：页面还是页面，下面的字还在', () => {
    const page: Rgb = [21, 23, 26];
    const p = blank(480, 400, () => page);
    // 每 8 个像素一个颜色，从亮慢慢暗到和页面只差一两级，整张都很平滑
    for (let y = 0; y < 240; y += 1) for (let x = 0; x < 400; x += 1) p.data.set([1, 1, 1].map((_, k) => page[k as 0]! + 1 + Math.max(0, Math.floor((200 - y) / 8) * 4) + (Math.floor(x / 8) % 2)), ((40 + y) * p.w + 40 + x) * 4);
    write(p, 40, 310, 12, 15, 1, [235, 236, 238], dice(5));
    write(p, 40, 340, 9, 15, 1, [235, 236, 238], dice(6));
    const { layout } = frosted(p);
    expect(layout.lines).toHaveLength(2);
    for (let r = 72; r < layout.rows; r += 1) for (let c = 0; c < layout.cols; c += 1) expect(layout.kind[r * layout.cols + c], `${c},${r}`).toBe(1);
    expect(share(layout, 2)).toBeGreaterThan(0.2);
  });

  it('照片碎成一小片、四周什么都看不到时，也有颜色，不会是纯黑', () => {
    // 十六格，正好跨在四个大格上，每格只沾到四个
    const cells = emptyCells(16, 16, 4);
    const kind = new Uint8Array(256);
    cells.m.fill(180 | (187 << 8) | (193 << 16) | (255 << 24));
    for (let r = 6; r < 10; r += 1) for (let c = 6; c < 10; c += 1) kind[r * 16 + c] = 2;
    const { data, w } = finish(paintSteps(cells, { cols: 16, rows: 16, paper: new Uint32Array(256), kind, lines: [], photo: true, panels: [], tint: null }, 7, 0, 16));
    for (let y = 12; y < 20; y += 1) for (let x = 12; x < 20; x += 1) expect(data[(y * w + x) * 4 + 1]).toBeGreaterThan(150);
  });

  it('照片随便框、随便被别的打码隔开：每一格都有颜色', () => {
    const p = blank(440, 300, white);
    landscape(p, 0, 0, 440, 300);
    const random = dice(77);
    for (let k = 0; k < 30; k += 1) {
      const [x0, y0, w, h] = [random() * 200, random() * 160, 60 + random() * 180, 40 + random() * 120];
      const [cx, cy, r] = [x0 + random() * w, y0 + random() * h, 12 + random() * 50];
      const f = seen(p, (x, y) => x >= x0 && x < x0 + w && y >= y0 && y < y0 + h && Math.hypot(x - cx, y - cy) > r);
      f.vis.forEach((v, i) => {
        if (!v) return;
        const o = (Math.floor(i / f.cells.cols) * 2 * f.w + (i % f.cells.cols) * 2) * 4;
        expect(f.data[o + 1], `${k} 第 ${i} 格`).toBeGreaterThan(20);
      });
    }
  });

  it('特别大的字：笔画有四五十点粗也不当成底，换了字画出来差不多一样', () => {
    for (const [size, thick] of [[160, 34], [240, 48]] as const) {
      const shots = Array.from({ length: 12 }, (_, k) => {
        const p = blank(size * 3 + 120, size + 120, white);
        write(p, 61, 60, 3, size, thick, INK, dice(k * 31 + 5));
        return frosted(p);
      });
      expect(new Set(shots.map((f) => digest(f.data))).size).toBeLessThanOrEqual(3);
      expect(Math.min(...shots.map((f) => darkest(f)))).toBeGreaterThan(110);
      for (const f of shots) expect(share(f.layout, 1)).toBe(1);
    }
  });

  it('粗体字里扁扁的「口」「日」（吴、量、曹）不当成按钮；真的按钮、标签是底', () => {
    for (let dx = 0; dx < 4; dx += 1) {
      for (let dy = 0; dy < 4; dy += 1) {
        const p = blank(260, 120, white);
        const [x, y] = [40 + dx, 24 + dy];
        // 上面一个扁的「口」，隔四点一横，底下一撇一捺
        block(p, x + 8, y, 44, 18, INK);
        block(p, x + 15, y + 7, 30, 4, white());
        block(p, x + 3, y + 23, 54, 7, INK);
        block(p, x, y + 34, 60, 7, INK);
        for (let k = 0; k < 20; k += 1) for (const s of [-1, 1]) block(p, x + 27 + s * k, y + 40 + k, 8, 3, INK);
        const f = frosted(p);
        expect(share(f.layout, 1), `${dx},${dy}`).toBe(1);
        expect(darkest(f), `${dx},${dy}`).toBeGreaterThan(110);
        const button = blank(260, 120, white);
        block(button, x, y, 72, 26, [10, 96, 255]);
        write(button, x + 15, y + 6, 3, 14, 1, [255, 255, 255], dice(dx * 4 + dy));
        block(button, x + 90, y, 60, 22, [230, 244, 255]);
        write(button, x + 100, y + 4, 3, 13, 1, [22, 119, 255], dice(dx + dy * 4));
        const { paper, cols } = frosted(button).layout;
        const at = (u: number, v: number) => paper[(v >> 2) * cols + (u >> 2)]! & 0xffffff;
        expect([at(x + 36, y + 13), at(x + 120, y + 11)], `${dx},${dy}`).toEqual([10 | (96 << 8) | (255 << 16), 230 | (244 << 8) | (255 << 16)]);
      }
    }
  });

  it('气泡挨着选区的边，字的范围一直到边上：气泡的白不会顺着上沿、下沿漫到外面', () => {
    for (const right of [false, true]) {
      for (const gap of [8, 12, 16, 20, 24]) {
        for (let dy = 0; dy < 4; dy += 1) {
          const p = blank(320, 110, () => [237, 237, 237]);
          const x = right ? 320 - gap - 200 : gap;
          block(p, x, 30 + dy, 200, 40, [255, 255, 255]);
          write(p, right ? x + 172 : x + 12, 42 + dy, 1, 15, 1, INK, dice(gap));
          const { paper, cols } = frosted(p).layout;
          const out = [...paper].filter((v, i) => ((i % cols) * 4 + 4 <= x || (i % cols) * 4 >= x + 200) && (v & 255) !== 237);
          expect(out, `${right} ${gap} ${dy}`).toHaveLength(0);
          expect(paper[12 * cols + 40]! & 255).toBe(255);
        }
      }
    }
  });

  it('放大的二维码：每格多大、四周有没有留白都一样，黑白格一个都不露', () => {
    for (const m of [8, 14, 28]) {
      for (const quiet of [40, 0]) {
        const shots = Array.from({ length: 10 }, (_, k) => {
          const random = dice(k * 97 + m);
          const p = blank(21 * m + quiet * 2, 21 * m + quiet * 2, white);
          const finder = (u: number, v: number) => {
            const d = Math.max(Math.abs(u - 3), Math.abs(v - 3));
            return d === 3 || d < 2;
          };
          for (let v = 0; v < 21; v += 1) {
            for (let u = 0; u < 21; u += 1) {
              const [a, b] = [u > 13 ? u - 14 : u, v > 13 ? v - 14 : v];
              const corner = a < 8 && b < 8 && (u < 8 || v < 8);
              if (corner ? a < 7 && b < 7 && finder(a, b) : random() < 0.5) block(p, quiet + u * m, quiet + v * m, m, m, [0, 0, 0]);
            }
          }
          return frosted(p);
        });
        expect(new Set(shots.map((f) => digest(f.data))).size, `${m} ${quiet}`).toBeLessThanOrEqual(quiet ? 3 : 6);
        expect(Math.min(...shots.map((f) => darkest(f))), `${m} ${quiet}`).toBeGreaterThan(110);
      }
    }
  });

  it('白卡片上的二维码，外面是绿的页面：黑白格底下都是白的，不会拿页面的颜色顶上', () => {
    const random = dice(6);
    const p = blank(520, 560, () => [26, 173, 25]);
    block(p, 80, 60, 360, 440, [255, 255, 255]);
    write(p, 120, 84, 8, 20, 2, [26, 173, 25], random);
    for (let v = 0; v < 29; v += 1) for (let u = 0; u < 29; u += 1) if (random() < 0.5) block(p, 116 + u * 10, 130 + v * 10, 10, 10, [0, 0, 0]);
    const { layout } = frosted(p);
    // 码占满了，卡片外面还是绿的，白的没有漫出去
    for (let r = 0; r < layout.rows; r += 1) for (const c of [2, 10, 118, 126]) expect(layout.paper[r * layout.cols + c]! & 0xffffff, `${c},${r}`).toBe(26 | (173 << 8) | (25 << 16));
    for (let r = 17; r < 123; r += 1) for (let c = 22; c < 108; c += 1) expect(layout.paper[r * layout.cols + c]! & 0xffffff, `${c},${r}`).toBe(0xffffff);
  });

  it('选区的边、别的打码的边切在粗笔画上：剩下的半截字不当成底', () => {
    const p = blank(420, 160, white);
    write(p, 41, 41, 4, 76, 13, INK, dice(8));
    for (let k = 4; k < 80; k += 4) {
      for (const [name, see] of [
        ['上边', (_: number, y: number) => y >= 40 + k],
        ['下边', (_: number, y: number) => y < 40 + k],
        ['左边', (x: number) => x >= 40 + k * 3],
        ['右边', (x: number) => x < 40 + k * 3],
        ['中间压一条', (x: number) => x < 40 + k * 3 || x >= 80 + k * 3],
      ] as const) {
        expect(darkest(seen(p, see)), `${name} ${k}`).toBeGreaterThan(110);
      }
    }
    // 切剩方方正正的一截：看着像个色块，可是切掉的那边有什么看不到
    const stem = blank(200, 160, white);
    block(stem, 40, 32, 60, 96, INK);
    expect(darkest(seen(stem, (x) => x >= 56))).toBeGreaterThan(110);
    // 整个都看得到、四周没有别的，才是色块
    expect(darkest(frosted(stem))).toBeLessThan(30);
  });

  it('字骑在两种底的交界上：换了字画出来一样，交界还是直的', () => {
    const two = (random: () => number, dark: Rgb, ink: Rgb, x: number, y: number, inside: (x: number, y: number) => boolean) => {
      const p = blank(320, 120, (u, v) => (inside(u, v) ? dark : [255, 255, 255]));
      write(p, x, y, 6, 18, 2, ink, random);
      return p;
    };
    for (const [dark, ink] of [[[43, 45, 51], [224, 32, 32]], [[11, 92, 255], [17, 17, 17]], [[236, 238, 241], [34, 34, 34]]] as [Rgb, Rgb][]) {
      for (const [name, inside] of [
        ['横', (_: number, y: number) => y >= 50],
        ['竖', (x: number) => x >= 101],
        ['卡片的角', (x: number, y: number) => x >= 81 && x < 290 && y >= 49 && y < 100],
      ] as const) {
        for (const [x, y] of [[41, 40], [46, 43]] as const) {
          expect(kinds(16, (random) => two(random, dark, ink, x, y, inside)), `${name} ${dark} ${x}`).toBeLessThanOrEqual(4);
        }
      }
      // 字挨着选区的左边：左边外面看不到了，照右边的接
      expect(kinds(16, (random) => two(random, dark, ink, 2, 40, (_, y) => y >= 50)), `挨着边 ${dark}`).toBeLessThanOrEqual(4);
      // 选区正好和字一样宽，两头都看不到
      const tight = (random: () => number) => {
        const p = blank(114, 100, (_, y) => (y >= 50 ? dark : [255, 255, 255]));
        write(p, 2, 40, 6, 18, 2, ink, random);
        return p;
      };
      expect(kinds(16, tight), `一样宽 ${dark}`).toBeLessThanOrEqual(3);
      // 横着的交界：每一排都是同一个颜色
      const { layout } = frosted(two(dice(4), dark, ink, 41, 40, (_, y) => y >= 50));
      for (let r = 0; r < layout.rows; r += 1) expect(new Set(layout.paper.subarray(r * layout.cols, (r + 1) * layout.cols)).size).toBe(1);
      // 两边都看得到墨
      expect(layout.lines.map((l) => l.paper & 0xffffff).sort()).toEqual([0xffffff, dark[0] | (dark[1] << 8) | (dark[2] << 16)].sort());
    }
  });

  it('隔行变色的矮行、选中行：不算照片，每行都有墨迹，底色各是各的', () => {
    for (const row of [18, 20, 22, 24, 26]) {
      for (const inset of [0, 24]) {
        const p = blank(480, 24 + row * 9, white);
        const random = dice(row);
        const colors: Rgb[] = [];
        for (let k = 0; k < 9; k += 1) {
          const c: Rgb = k === 5 ? [10, 96, 255] : k % 2 ? [241, 243, 245] : [255, 255, 255];
          colors.push(c);
          block(p, inset, 12 + k * row, 480 - inset * 2, row, c);
          write(p, 40, 12 + k * row + Math.round((row - 12) / 2), 9, 12, 1, k === 5 ? [255, 255, 255] : [28, 29, 33], random);
        }
        const { layout } = frosted(p);
        const what = `${row} ${inset}`;
        expect(share(layout, 2), what).toBe(0);
        for (let k = 0; k < 9; k += 1) {
          const mid = 12 + (k + 0.5) * row;
          expect(layout.lines.some((l) => Math.abs(l.y - mid) <= 6 && l.x0 < 60 && l.x1 > 120), `${what} 第 ${k} 行`).toBe(true);
          const c = layout.paper[Math.floor(mid / 4) * layout.cols + 80]!;
          expect([c & 255, (c >>> 8) & 255, (c >>> 16) & 255], `${what} 第 ${k} 行`).toEqual(colors[k]);
        }
      }
    }
  });

  /** 一条条的条码，粗细、间隔打乱，一共多长不变。每条 1–3 个 `m` 宽。`turn`：放倒 */
  const barcode = (random: () => number, m: number, tall: number, quiet: number, turn = false) => {
    const shuffled = (list: number[]) => list.map((v) => [random(), v] as const).sort((a, b) => a[0] - b[0]).map(([, v]) => v);
    const bars = [2, ...shuffled(Array.from({ length: 30 }, (_, k) => 1 + (k % 3))), 2];
    const gaps = [...shuffled(Array.from({ length: 31 }, (_, k) => 1 + (k % 2))), 0];
    const long = [...bars, ...gaps].reduce((a, b) => a + b, 0) * m;
    const p = turn ? blank(tall + quiet * 2, long + 40, white) : blank(long + 40, tall + quiet * 2, white);
    let at = 20;
    for (const [k, w] of bars.entries()) {
      if (turn) block(p, quiet, at, tall, w * m, [0, 0, 0]);
      else block(p, at, quiet, w * m, tall, [0, 0, 0]);
      at += (w + gaps[k]!) * m;
    }
    return p;
  };

  it('条码：选区上下都卡在条里、四周有留白、横过来放，哪种都不露出一条条来', () => {
    for (const m of [2, 5, 8]) {
      for (const [name, quiet, turn] of [['卡着', 0, false], ['留白', 24, false], ['放倒', 24, true]] as const) {
        const shots = Array.from({ length: 6 }, (_, k) => frosted(barcode(dice(k * 31 + m), m, 88, quiet, turn)));
        expect(Math.min(...shots.map((f) => darkest(f))), `${name} ${m}`).toBeGreaterThan(110);
        expect(new Set(shots.map((f) => digest(f.data))).size, `${name} ${m}`).toBeLessThanOrEqual(3);
      }
    }
    // 细条挨得太近，几条连成一块：中间一排排都是缝，不是写了字的按钮
    const close = blank(200, 120, white);
    for (const y of [40, 48, 56]) block(close, 41, y, 88, 6, [0, 0, 0]);
    expect(darkest(frosted(close))).toBeGreaterThan(110);
    // 很高的一张也一样
    expect(darkest(frosted(barcode(dice(4), 8, 200, 0)))).toBeGreaterThan(110);
  });

  it('选区上下都切在粗体字里：一竖一竖的不当成底', () => {
    for (const size of [40, 76, 120]) {
      const p = blank(size * 4 + 60, size + 60, white);
      write(p, 30, 30, 4, size, Math.round(size * 0.18), INK, dice(size));
      for (const cut of [0.15, 0.3]) {
        const f = seen(p, (_, y) => y >= 30 + size * cut && y < 30 + size * (0.9 - cut));
        expect(darkest(f), `${size} ${cut}`).toBeGreaterThan(110);
      }
    }
    // 笔画连成一片，占了两成多，从上边通到下边：也不是页面
    const joined = blank(400, 48, white);
    block(joined, 21, 10, 160, 24, INK);
    for (const x of [61, 141]) block(joined, x, 0, 24, 48, INK);
    expect(darkest(frosted(joined))).toBeGreaterThan(110);
  });

  it('一头被选区的边切断的行（左边空着、右边切在表格里），还是各有各的底色；里面空着的也是', () => {
    for (const row of [20, 24, 28]) {
      for (const [tint, ruled] of [[[255, 242, 204], true], [[240, 240, 240], true], [[240, 240, 240], false], [[10, 96, 255], false]] as [Rgb, boolean][]) {
        const p = blank(480, 24 + row * 8, white);
        const random = dice(row);
        const dark = tint[0] < 100;
        for (let k = 0; k < 8; k += 1) {
          const on = k % 2 === 1 && (!dark || k === 3);
          if (on) block(p, 40, 12 + k * row, 440, row, tint);
          if (ruled) {
            block(p, 40, 12 + k * row, 440, 1, [217, 217, 217]);
            for (const x of [40, 180, 330]) block(p, x, 12 + k * row, 1, row, [217, 217, 217]);
          }
          if (k === 5) continue;
          for (const x of [52, 192, 342]) write(p, x, 13 + k * row + Math.round((row - 12) / 2), 6, 12, 1, on && dark ? [255, 255, 255] : [28, 29, 33], random);
        }
        const { layout } = frosted(p);
        const what = `${row} ${tint} ${ruled}`;
        expect(share(layout, 2), what).toBe(0);
        for (let k = 0; k < 8; k += 1) {
          const mid = 12 + (k + 0.5) * row;
          const c = layout.paper[Math.floor(mid / 4) * layout.cols + 74]!;
          expect([c & 255, (c >>> 8) & 255, (c >>> 16) & 255], `${what} 第 ${k} 行`).toEqual(k % 2 === 1 && (!dark || k === 3) ? tint : [255, 255, 255]);
          if (k !== 5) expect(layout.lines.some((l) => Math.abs(l.y - mid) <= 6 && l.x0 < 80 && l.x1 > 80), `${what} 第 ${k} 行`).toBe(true);
        }
      }
    }
  });

  it('外框不规整的浅色边栏也是底：行号和列头拐了个弯；文件列表里选中一行，旁边当前行淡淡的边连着它', () => {
    const at = (l: Layout, x: number, y: number) => l.paper[(y >> 2) * l.cols + (x >> 2)]! & 255;
    const sheet = blank(560, 360, white);
    block(sheet, 0, 0, 560, 36, [33, 115, 70]);
    block(sheet, 0, 36, 560, 20, [230, 230, 230]);
    block(sheet, 0, 36, 34, 324, [230, 230, 230]);
    const random = dice(3);
    for (let y = 56; y < 360; y += 24) {
      block(sheet, 0, y, 560, 1, [208, 208, 208]);
      if (y === 128) block(sheet, 34, y, 526, 24, [255, 242, 204]);
      for (const x of [8, 48, 170, 330]) write(sheet, x, y + 7, x < 40 ? 1 : 6, 12, 1, INK, random);
    }
    const a = frosted(sheet).layout;
    expect([[12, 44], [300, 48], [28, 80], [28, 300]].map(([x, y]) => at(a, x!, y!))).toEqual([230, 230, 230, 230]);
    expect((a.paper[(140 >> 2) * a.cols + 128]! >>> 16) & 255).toBe(204);

    const files = blank(560, 400, white);
    block(files, 0, 0, 200, 400, [246, 248, 250]);
    block(files, 0, 60, 200, 24, [182, 215, 255]);
    // 编辑区里当前行，上沿正好压在格子中间，和边栏只差几级
    block(files, 200, 162, 360, 20, [238, 244, 255]);
    for (let y = 16; y < 380; y += 24) {
      write(files, 16, y - 4 + 2, 7, 12, 1, INK, random);
      write(files, 216, y - 4 + 2, 14, 12, 1, INK, random);
    }
    const b = frosted(files).layout;
    expect([[180, 40], [180, 72], [180, 120], [180, 300], [180, 392], [540, 120]].map(([x, y]) => at(b, x!, y!))).toEqual([246, 182, 246, 246, 246, 255]);
  });

  it('白卡片上的二维码离选区边多远都一样：卡片的白不会沿着上下沿、左右沿拖出去', () => {
    for (const page of [[22, 119, 255], [237, 237, 237]] as Rgb[]) {
      for (const [x0, y0, m] of [[48, 45, 3], [48, 46, 4], [49, 47, 5], [102, 107, 5]] as const) {
        const random = dice(x0 + y0);
        const side = m * 37;
        // 宽高都不是整数格：最边上那一格看不全
        const p = blank(x0 + side + 38, y0 + side + 41, () => page);
        block(p, x0, y0, side, side, [255, 255, 255]);
        for (let v = 0; v < 29; v += 1) for (let u = 0; u < 29; u += 1) if (random() < 0.5) block(p, x0 + (u + 4) * m, y0 + (v + 4) * m, m, m, INK);
        const { layout } = seen(p, (x, y) => x + 4 <= p.w && y + 4 <= p.h);
        for (let i = 0; i < layout.paper.length; i += 1) {
          const [x, y] = [(i % layout.cols) * 4, Math.floor(i / layout.cols) * 4];
          if (!layout.kind[i] || (x + 4 > x0 && x < x0 + side && y + 4 > y0 && y < y0 + side)) continue;
          expect(layout.paper[i]! & 0xffffff, `${page} ${x0} ${x},${y}`).toBe(page[0] | (page[1] << 8) | (page[2] << 16));
        }
      }
    }
  });

  it('带投影的卡片，上面照片、下面字：影子不算照片，字的几行都在，照片的颜色不渗下来；几张挨着的也是', () => {
    for (const page of [[242, 243, 245], [255, 255, 255]] as Rgb[]) {
      for (const count of [1, 2]) {
        const p = blank(60 + count * 236, 340, () => page);
        const boxes = Array.from({ length: count }, (_, k) => 38 + k * 236);
        // 影子：离卡片越远越淡，慢慢变成页面；两张中间的叠在一起
        for (let y = 0; y < p.h; y += 1) {
          for (let x = 0; x < p.w; x += 1) {
            let dark = 0;
            for (const x0 of boxes) dark += 0.14 * Math.max(0, 1 - Math.hypot(Math.max(x0 - x, 0, x - x0 - 219), Math.max(26 - y, 0, y - 305)) / 22) ** 1.5;
            for (let k = 0; k < 3; k += 1) p.data[(y * p.w + x) * 4 + k] = Math.round(page[k as 0]! * (1 - Math.min(0.2, dark)));
          }
        }
        for (const x of boxes) {
          block(p, x, 20, 220, 280, [255, 255, 255]);
          landscape(p, x, 20, 220, 170);
          for (let k = 0; k < 4; k += 1) write(p, x + 14, 202 + k * 24, 9, 13, 1, INK, dice(k + x));
        }
        const { layout } = frosted(p);
        for (const x of boxes) {
          for (let k = 0; k < 4; k += 1) expect(layout.lines.filter((l) => Math.abs(l.y - (208 + k * 24)) <= 6 && l.x0 < x + 60 && l.x1 > x + 60), `${page} ${count} 第 ${k} 行`).toHaveLength(1);
          for (let r = 49; r < 74; r += 1) expect(layout.kind[r * layout.cols + Math.floor((x + 180) / 4)], `${page} ${count} ${r}`).toBe(1);
        }
      }
    }
  });

  it('照片上面泛白，化进白页面：不当成影子，照片从头到尾都是照片', () => {
    for (const slope of [0, 0.2]) {
      const p = blank(300, 200, white);
      for (let y = 0; y < 130; y += 1) {
        for (let x = 0; x < 208; x += 1) {
          const k = Math.max(0, Math.min(1, (y - 20 - x * slope * 0.3) / 58)) ** 1.3;
          p.data.set([90 + x * 0.1, 96 + y * 0.12, 104 + x * 0.06].map((v) => Math.round(255 + (v - 255) * k)), ((32 + y) * p.w + 40 + x) * 4);
        }
      }
      const { layout } = frosted(p);
      for (const x of [60, 144, 230]) for (const y of [84, 100, 140]) expect(layout.kind[(y >> 2) * layout.cols + (x >> 2)], `${slope} ${x},${y}`).toBe(2);
      // 只比白的暗一点的那几排：没有哪一格留着卡片外面的白、旁边又是照片
      const row = (y: number) => [...layout.kind.subarray((y >> 2) * layout.cols + 12, (y >> 2) * layout.cols + 60)];
      expect(new Set(row(68)).size, `${slope}`).toBe(1);
      expect(row(68)[0], `${slope}`).toBe(2);
    }
  });

  it('圆角的气泡从中间切断：剩下的一截底色还在，不管几行字、切的是哪一边', () => {
    for (const tall of [40, 64]) {
      for (const [paper, ink] of [[[149, 236, 105], INK], [[31, 140, 255], [255, 255, 255]]] as [Rgb, Rgb][]) {
        const p = blank(360, 120, () => [237, 237, 237]);
        const round = tall > 50 ? 24 : 20;
        for (let y = 0; y < tall; y += 1) {
          for (let x = 0; x < 300; x += 1) {
            const [u, v] = [Math.max(round - x - 0.5, x + 0.5 - 300 + round, 0), Math.max(round - y - 0.5, y + 0.5 - tall + round, 0)];
            if (u * u + v * v <= round * round) block(p, 30 + x, 26 + y, 1, 1, paper);
          }
        }
        for (let k = 0; k < (tall > 50 ? 2 : 1); k += 1) write(p, 50, 26 + (tall > 50 ? 9 : 11) + k * 26, 16, 18, 2, ink, dice(tall + k));
        for (const [name, x0, x1] of [['右', 0, 210], ['左', 132, 360], ...[196, 201, 206, 216, 221].flatMap((v) => [['右', 0, v], ['左', v - 70, 360]] as const)] as const) {
          const cut = blank(x1 - x0, 120, (x, y) => [0, 1, 2].map((k) => p.data[(y * p.w + x0 + x) * 4 + k]!) as Rgb);
          const { layout } = frosted(cut);
          const at = 8 * layout.cols + Math.floor((176 - x0) / 4);
          expect([layout.kind[at], layout.paper[at]! & 0xffffff], `${tall} ${paper} ${name} ${x0} ${x1}`).toEqual([1, paper[0] | (paper[1] << 8) | (paper[2] << 16)]);
        }
      }
    }
  });

  it('渐变色的大字当成墨，不一笔一块地照着颜色画；渐变的图标、头像还是一块颜色', () => {
    const fade = (x: number, y: number): Rgb => [230 - x * 0.28, 60 + y * 0.35, 70 + x * 0.3].map(Math.round) as Rgb;
    for (const size of [96, 150]) {
      const p = blank(size * 4 + 60, size + 60, white);
      write(p, 30, 30, 3, size, Math.round(size * 0.18), INK, dice(size));
      // 「1」：直直的一条，单看是规整的
      block(p, 44 + size * 3, 30, Math.round(size * 0.3), Math.round(size * 0.9), INK);
      // 笔画边上很淡的过渡留着，黑的换成渐变
      for (let y = 0; y < p.h; y += 1) for (let x = 0; x < p.w; x += 1) if (p.data[(y * p.w + x) * 4 + 1] === INK[1]) p.data.set(fade(x, y), (y * p.w + x) * 4);
      expect(share(frosted(p).layout, 2), `${size}`).toBeLessThan(0.01);
    }
    // 压暗的照片：平平的，下面一点点暗到和页面一样，看着也不规整，可是边不清楚
    const dim = blank(280, 200, () => [15, 15, 15]);
    for (let y = 0; y < 130; y += 1) for (let x = 0; x < 208; x += 1) dim.data.set(fade(x, y).map((v) => 15 + (v - 15) * Math.max(0, Math.min(1, (100 - y - 14 * Math.sin(x / 30)) / 60))), ((30 + y) * dim.w + 36 + x) * 4);
    expect(share(frosted(dim).layout, 2), '压暗的照片').toBeGreaterThan(0.1);
    const icons = blank(460, 140, white);
    for (let k = 0; k < 3; k += 1) for (let y = 0; y < 90; y += 1) for (let x = 0; x < 90; x += 1) if (k < 2 || Math.hypot(x - 44.5, y - 44.5) < 45) block(icons, 30 + k * 130 + x, 24 + y, 1, 1, fade(x * 3, y * 3));
    const { layout } = frosted(icons);
    for (let k = 0; k < 3; k += 1) expect(layout.kind[Math.floor(69 / 4) * layout.cols + Math.floor((75 + k * 130) / 4)], `第 ${k} 个`).toBe(2);
  });

  it('柱状图：一根根柱子还在，不会糊成一整块；高矮一样的一排（条码、二维码的格子）不算', () => {
    const chart = (tall: (k: number) => number) => {
      const p = blank(620, 300, white);
      for (let k = 0; k < 6; k += 1) block(p, 30 + k * 96, 280 - tall(k), 60, tall(k), [59, 130, 246]);
      return p;
    };
    const { layout } = frosted(chart((k) => 90 + ((k * 53) % 160)));
    for (let k = 0; k < 6; k += 1) expect(layout.paper[60 * layout.cols + Math.floor((60 + k * 96) / 4)]! & 0xffffff, `第 ${k} 根`).toBe(59 | (130 << 8) | (246 << 16));
    expect(layout.paper[60 * layout.cols + 27]! & 0xffffff).toBe(0xffffff);
    expect(darkest(frosted(chart(() => 200)))).toBeGreaterThan(110);
    // 放得很大的二维码，黑格凑巧也有三块一样粗、底下对齐、高矮不一的
    for (const seed of [1, 2, 7, 15, 16]) {
      const random = dice(seed * 41);
      const code = blank(21 * 34 + 80, 21 * 34 + 80, white);
      for (let v = 0; v < 21; v += 1) for (let u = 0; u < 21; u += 1) if (random() < 0.5) block(code, 40 + u * 34, 40 + v * 34, 34, 34, [0, 0, 0]);
      expect(darkest(frosted(code)), `二维码 ${seed}`).toBeGreaterThan(110);
    }
  });

  it('满屏带底色的数字格子：格子多四倍，要做的也就多四倍上下，不会两两都比', () => {
    const work = (cols: number, rows: number) => {
      const p = blank(cols * 40, rows * 20, (x, y) => {
        const [i, j] = [Math.floor(x / 40), Math.floor(y / 20)];
        return [255 - ((i * 7 + j * 13) % 90), 200 + ((i * 3 + j * 5) % 50), 170 + ((i * 11 + j * 7) % 80)];
      });
      const random = dice(5);
      for (let j = 0; j < rows; j += 1) for (let i = 0; i < cols; i += 1) write(p, i * 40 + 4, j * 20 + 4, 3, 10, 1, INK, random);
      const cells = cellsOf(p, 1);
      const spies = [vi.spyOn(Math, 'min'), vi.spyOn(Math, 'max')];
      const layout = finish(layoutSteps(cells, all(cells)));
      finish(paintSteps(cells, layout, 7, 0, cells.rows));
      const calls = spies.reduce((t, s) => t + s.mock.calls.length, 0);
      for (const s of spies) s.mockRestore();
      expect(layout.lines.length).toBeGreaterThan(cols * rows * 0.9);
      return calls;
    };
    expect(work(24, 24) / work(12, 12)).toBeLessThan(6);
  });

  it('和底色只差几级的水印：盖完没有了', () => {
    for (const by of [2, 4, 6]) {
      for (const paper of [[255, 255, 255], [32, 34, 38]] as Rgb[]) {
        const ink = paper.map((v) => v + (v > 100 ? -by : by)) as Rgb;
        const f = frosted((() => {
          const p = blank(360, 140, () => paper);
          write(p, 41, 40, 4, 56, 9, ink, dice(by));
          return p;
        })());
        for (let o = 0; o < f.data.length; o += 4) for (let k = 0; k < 3; k += 1) expect(f.data[o + k]).toBe(paper[k as 0]);
      }
    }
  });

  it('很平的渐变：画出来还是平的，不是一档一档的', () => {
    for (const across of [true, false]) {
      const p = blank(600, 400, (x, y) => {
        const t = across ? x / 600 : y / 400;
        // 每个像素抖一点，浏览器画渐变就是这样
        const jitter = (((x * 7 + y * 13) % 16) + 0.5) / 16;
        return [Math.floor(240 - 35 * t + jitter), Math.floor(246 - 24 * t + jitter), Math.floor(255 - 5 * t + jitter)];
      });
      const { data, w } = frosted(p);
      for (let y = 0; y < data.length / 4 / w - 1; y += 1) {
        for (let x = 0; x < w - 1; x += 1) {
          const o = (y * w + x) * 4;
          for (let k = 0; k < 3; k += 1) expect(Math.max(Math.abs(data[o + k]! - data[o + 4 + k]!), Math.abs(data[o + k]! - data[o + w * 4 + k]!))).toBeLessThanOrEqual(3);
        }
      }
    }
  });

  it('渐变上只差几级的水印也看不出：渐变一档一档的，每一档都像一条底，不能一档一档地照着画', () => {
    for (const across of [true, false]) {
      const shots = Array.from({ length: 8 }, (_, k) => {
        const at = (x: number, y: number, by: number): Rgb => {
          const t = across ? x / 400 : y / 160;
          const jitter = (((x * 7 + y * 13) % 16) + 0.5) / 16;
          return [Math.floor(240 - 35 * t + jitter) - by, Math.floor(246 - 24 * t + jitter) - by, Math.floor(255 - 5 * t + jitter) - by];
        };
        const mark = blank(400, 160, white);
        write(mark, 41, 40, 8, 34, 5, [0, 0, 0], dice(k * 41 + 3));
        return frosted(blank(400, 160, (x, y) => at(x, y, mark.data[(y * 400 + x) * 4]! < 100 ? 5 : 0)));
      });
      expect(new Set(shots.map((f) => digest(f.data))).size, String(across)).toBeLessThanOrEqual(3);
    }
  });

  it('标题栏、工具栏、列表叠着好几层浅灰：不当成渐变，每一层都还是底', () => {
    const greys = [255, 248, 241, 234, 227, 220, 213];
    const p = blank(480, greys.length * 52, (_, y) => [greys[Math.floor(y / 52)]!, greys[Math.floor(y / 52)]!, greys[Math.floor(y / 52)]!]);
    greys.forEach((_, k) => write(p, 40, k * 52 + 18, 10, 14, 1, INK, dice(k)));
    const { layout } = frosted(p);
    expect(share(layout, 1)).toBe(1);
    expect(layout.lines).toHaveLength(greys.length);
    greys.forEach((v, k) => expect(layout.paper[(k * 13 + 6) * layout.cols + 100]! & 255).toBe(v));
  });

  const gray = (v: number) => [v, v, v] as Rgb;
  /** 第 (x, y) 点画出来的绿色通道 */
  const greenAt = (f: { data: Uint8ClampedArray; w: number }, x: number, y: number) => f.data[((y >> 1) * f.w + (x >> 1)) * 4 + 1]!;
  const linesAt = (l: Layout, x: number, y: number) => l.lines.filter((t) => Math.abs(t.y - y) <= 6 && t.x0 < x && t.x1 > x).length;

  /** 后台的客户表：浅灰页面、白卡片，表头和隔行再差几级。每行四列字 */
  const table = (page: number, tint: number, rowH: number) => {
    const p = blank(720, 60 + rowH * 9, () => gray(page));
    for (let k = 0; k < 9; k += 1) {
      block(p, 32, 30 + k * rowH, 656, rowH, gray(k % 2 ? 255 : tint));
      block(p, 32, 30 + (k + 1) * rowH - 1, 656, 1, gray(240));
      for (let c = 0; c < 4; c += 1) write(p, 60 + c * 160, 30 + k * rowH + (rowH >> 1) - 7, 6, 13, 1, INK, dice(k * 7 + c));
    }
    return p;
  };

  it('页面、表头、白行各差五级：各是各的颜色，每行字都有墨迹', () => {
    for (const [page, tint] of [[245, 250], [249, 243], [240, 250]] as const) {
      const f = frosted(table(page, tint, 48));
      expect(greenAt(f, 12, 200)).toBe(page);
      for (let k = 0; k < 9; k += 1) {
        const y = 30 + k * 48;
        expect(greenAt(f, 100, y + 24), `${page} ${tint} 第 ${k} 行`).toBeLessThan(230);
        for (const x of [44, 180, 670]) expect(greenAt(f, x, y + 24), `${page} ${tint} 第 ${k} 行 ${x}`).toBe(k % 2 ? 255 : tint);
      }
    }
  });

  /** 照 JPEG 那样压一遍（亮度、色差各 8×8 一块） */
  const squeeze = (p: Picture, quality: number) => {
    const LUMA = [16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99];
    const by = quality < 50 ? 5000 / quality : 200 - quality * 2;
    const wave = Array.from({ length: 64 }, (_, i) => Math.cos((((i >> 3) * 2 + 1) * (i & 7) * Math.PI) / 16) * (i & 7 ? 0.5 : Math.SQRT1_2 / 2));
    for (let y0 = 0; y0 + 8 <= p.h; y0 += 8) {
      for (let x0 = 0; x0 + 8 <= p.w; x0 += 8) {
        const at = (i: number) => ((y0 + (i >> 3)) * p.w + x0 + (i & 7)) * 4;
        const planes = [[0.299, 0.587, 0.114, -128], [-0.169, -0.331, 0.5, 0], [0.5, -0.419, -0.081, 0]].map(([r, g, b, off], plane) => {
          const v = Array.from({ length: 64 }, (_, i) => p.data[at(i)]! * r! + p.data[at(i) + 1]! * g! + p.data[at(i) + 2]! * b! + off!);
          const f = v.map((_, i) => {
            let sum = 0;
            for (let k = 0; k < 64; k += 1) sum += v[k]! * wave[(k >> 3) * 8 + (i >> 3)]! * wave[(k & 7) * 8 + (i & 7)]!;
            const q = Math.max(1, Math.floor(((plane ? Math.min(99, LUMA[i]! * 1.6) : LUMA[i]!) * by + 50) / 100));
            return Math.round(sum / q) * q;
          });
          return v.map((_, i) => {
            let sum = 0;
            for (let k = 0; k < 64; k += 1) if (f[k]) sum += f[k]! * wave[(i >> 3) * 8 + (k >> 3)]! * wave[(i & 7) * 8 + (k & 7)]!;
            return sum;
          });
        });
        for (let i = 0; i < 64; i += 1) {
          const [l, b, r] = planes.map((v) => v[i]!) as Rgb;
          p.data.set([l + 128 + 1.402 * r, l + 128 - 0.344 * b - 0.714 * r, l + 128 + 1.772 * b], at(i));
        }
      }
    }
    return p;
  };

  it('压过的客户表：隔行只差几级，边是毛的，每行字也都有墨迹', () => {
    for (const quality of [85, 60]) {
      const p = table(246, 250, 47);
      // 每行开头一个彩色的头像：旁边认不准是底的话，会当成照片的边，一行行全糊掉
      for (let k = 1; k < 9; k += 1) for (let v = 0; v < 24; v += 1) for (let u = 0; u < 24; u += 1) if ((u - 11.5) ** 2 + (v - 11.5) ** 2 < 144) p.data.set([90 + ((u * 7 + k * 31) % 90), 120 + ((v * 5) % 60), 200 - k * 9], ((41 + k * 47 + v) * p.w + 34 + u) * 4);
      const { layout } = frosted(squeeze(p, quality));
      for (let k = 0; k < 9; k += 1) for (let c = 0; c < 4; c += 1) expect(linesAt(layout, 100 + c * 160, 30 + k * 47 + 23), `质量 ${quality} 第 ${k} 行第 ${c} 列`).toBeGreaterThan(0);
    }
  });

  it('渐变、照片背景上挨着的几个气泡：底色都在，字都有墨迹', () => {
    const slope = (x: number, y: number): Rgb => [150 + x / 6 + y / 9, 190 - y / 5 + x / 20, 150 + y / 6].map(Math.round) as Rgb;
    const pale = (x: number, y: number): Rgb => [248 - y / 9, 246 - y / 24, 246 - x / 50].map(Math.round) as Rgb;
    const mild = (x: number, y: number): Rgb => [253 - y / 10, 251 - y / 20, 251 - x / 30].map(Math.round) as Rgb;
    const photo = (x: number, y: number): Rgb => [90 + 50 * Math.sin(x / 40) + ((x * 7 + y * 13) % 17), 100 + 40 * Math.sin(y / 30) + ((x * 5 + y * 3) % 19), 120 + ((x * 3 + y * 11) % 23)];
    for (const [back, y0, gap] of [[slope, 40, 50], [pale, 40, 46], [mild, 42, 48], [photo, 40, 50]] as const) {
      const p = blank(440, 260, back);
      for (let k = 0; k < 4; k += 1) {
        block(p, 24, y0 + k * gap, 220 + k * 24, 36, [255, 255, 255]);
        write(p, 40, y0 + 11 + k * gap, 12, 14, 1, INK, dice(k + 3));
      }
      const f = frosted(p);
      for (let k = 0; k < 4; k += 1) {
        expect(greenAt(f, 226 + k * 22, y0 + 18 + k * gap), `${back.name} ${k}`).toBeGreaterThan(245);
        expect(linesAt(f.layout, 100, y0 + 18 + k * gap), `${back.name} ${k}`).toBe(1);
      }
    }
  });

  it('浅灰页面上两排三列的商品卡片：每张的白底都在，不会连着照片糊成一片', () => {
    for (const page of [243, 236]) {
      const [W, H, gap] = [198, 238, 16];
      const p = blank(3 * (W + gap) + 60, 2 * (H + gap) + 60, () => gray(page));
      const at = (k: number) => [30 + (k % 3) * (W + gap), 30 + (k > 2 ? H + gap : 0)] as const;
      const six = [0, 1, 2, 3, 4, 5];
      // 影子连成一片，把卡片都圈在里面
      for (let y = 0; y < p.h; y += 1) {
        for (let x = 0; x < p.w; x += 1) {
          const dark = six.reduce((t, k) => t + Math.max(0, 1 - Math.hypot(Math.max(at(k)[0] - x, 0, x - at(k)[0] - W + 1), Math.max(at(k)[1] + 4 - y, 0, y - at(k)[1] - H - 3)) / 24) ** 2, 0);
          p.data.set(gray(page - Math.round(30 * Math.min(1, dark))), (y * p.w + x) * 4);
        }
      }
      for (const k of six) {
        const [x, y] = at(k);
        block(p, x, y, W, H, [255, 255, 255]);
        landscape(p, x, y, W, 140, false, k + 2);
        // 中间那两张的照片有一片白，和下面的白底连着：看不出是方的
        if (k % 3 === 1) for (let v = 100; v < 140; v += 1) block(p, x + 30 + Math.round(20 * Math.sin(v / 9)), y + v, 110, 1, [255, 255, 255]);
        for (let j = 0; j < 3; j += 1) write(p, x + 12, y + 152 + j * 24, 8, 13, 1, INK, dice(k * 5 + j));
      }
      const { layout } = frosted(p);
      // 中间那两张认不准，左右四张不能跟着没了
      for (const k of [0, 2, 3, 5]) {
        const [x, y] = at(k);
        expect(layout.kind[((y + 190) >> 2) * layout.cols + ((x + 180) >> 2)], `${page} 第 ${k} 张`).toBe(1);
        for (let j = 0; j < 3; j += 1) expect(linesAt(layout, x + 60, y + 158 + j * 24), `${page} 第 ${k} 张第 ${j} 行`).toBe(1);
      }
    }
  });

  it('描了边、带影子的方块字（口、国、8、0）：里面露出来的是影子的颜色，也不当成卡片', () => {
    for (const size of [64, 96]) {
      const p = blank(size * 5 + 80, size + 80, () => [229, 56, 59]);
      const thick = Math.round(size / 6);
      const ring = (x: number, w: number, bar: boolean) => {
        block(p, x, 40, w, size, [255, 255, 255]);
        block(p, x + thick, 40 + thick, w - thick * 2, size - thick * 2, [120, 26, 28]);
        if (bar) block(p, x, 40 + ((size - thick) >> 1), w, thick, [255, 255, 255]);
      };
      // 7、口、8、1、0
      block(p, 36, 40, size * 0.7, thick, [255, 255, 255]);
      block(p, 36 + Math.round(size * 0.7) - thick, 40, thick, size, [255, 255, 255]);
      ring(36 + size, Math.round(size * 0.9), false);
      ring(36 + size * 2, Math.round(size * 0.7), true);
      block(p, 40 + size * 3, 40, thick, size, [255, 255, 255]);
      ring(36 + Math.round(size * 3.6), Math.round(size * 0.7), false);
      const f = frosted(p);
      expect(f.layout.paper.filter((c, i) => f.layout.kind[i] === 1 && (c & 0xffffff) === 0xffffff), `${size}`).toHaveLength(0);
    }
  });

  it('页面上另有一张同色的柱状图：一根根柱子也还在', () => {
    // 上面一张六根，隔得远远的下面一张九根
    const bars = [...Array.from({ length: 6 }, (_, k) => [30 + k * 96, 280, 60, 90 + ((k * 53) % 160)]), ...Array.from({ length: 9 }, (_, k) => [30 + k * 64, 960, 40, 90 + ((k * 47) % 150)])] as [number, number, number, number][];
    const p = blank(640, 1000, white);
    for (const [x, low, w, h] of bars) block(p, x, low - h, w, h, [59, 130, 246]);
    const { layout } = frosted(p);
    for (const [x, low, w] of bars) expect(layout.paper[((low - 40) >> 2) * layout.cols + ((x + w / 2) >> 2)]! & 0xffffff, `${x},${low}`).toBe(59 | (130 << 8) | (246 << 16));
  });

  it('圆环图、面积图：用它自己的颜色糊开，中间、四周还是卡片的底色；一种颜色的「0」「O」不这样画', () => {
    const DONUT: Rgb[] = [[247, 104, 8], [62, 99, 221], [18, 165, 148]];
    const ring = (colors: readonly Rgb[]) =>
      blank(420, 320, (x, y) => {
        const r = Math.hypot(x - 210, y - 160);
        return r > 55 && r < 100 ? colors[Math.floor(((Math.atan2(y - 160, x - 210) / Math.PI + 1) / 2) * colors.length * 0.999)]! : [255, 255, 255];
      });
    const f = frosted(ring(DONUT));
    const colorful = (g: typeof f) => {
      let most = 0;
      for (let o = 0; o < g.data.length; o += 4) most = Math.max(most, Math.max(g.data[o]!, g.data[o + 1]!, g.data[o + 2]!) - Math.min(g.data[o]!, g.data[o + 1]!, g.data[o + 2]!));
      return most;
    };
    expect(colorful(f)).toBeGreaterThan(50);
    expect(share(f.layout, 3)).toBeGreaterThan(0.2);
    for (const [x, y] of [[20, 20], [400, 20], [20, 300], [400, 300]] as const) expect(greenAt(f, x, y)).toBe(255);
    // 同样的一圈只有一种颜色：那是字
    expect(share(frosted(ring([[16, 17, 20]])).layout, 3)).toBe(0);
    const area = (x: number, y: number): Rgb => (x > 30 && x < 590 && y < 250 && y > 130 + 60 * Math.sin(x / 60) ? [212, 238, 234] : [255, 255, 255]);
    const g = frosted(blank(620, 280, area));
    expect(share(g.layout, 3)).toBeGreaterThan(0.4);
    // 淡青色，不是一条深色的带子
    let low = 255;
    for (let o = 1; o < g.data.length; o += 4) low = Math.min(low, g.data[o]!);
    expect(low).toBeGreaterThan(228);
    expect(colorful(g)).toBeGreaterThan(8);
  });

  it('只写在圆环图中间的数字：换成别的一样多的字，画出来一样', () => {
    const COLORS: Rgb[] = [[84, 112, 198], [145, 204, 117], [250, 200, 88], [238, 102, 102]];
    for (const size of [40, 64]) {
      const outer = Math.round(size * 2.6 + 14);
      const mid = outer + 30;
      const ring = blank(mid * 2, mid * 2, (x, y) => {
        const r = Math.hypot(x - mid, y - mid);
        return r > outer * 0.76 && r < outer ? COLORS[Math.min(3, Math.floor((Math.atan2(y - mid, x - mid) / Math.PI + 1) * 2))]! : [255, 255, 255];
      });
      const draw = (random: () => number) => {
        const p = { ...ring, data: ring.data.slice() };
        write(p, Math.round(mid - size * 1.5), Math.round(mid - size * 0.45), 3, size, Math.round(size / 9), [31, 35, 41], random);
        return p;
      };
      // 真的当成了图表，不然下面那句什么也没查到
      expect(share(frosted(draw(dice(1))).layout, 3), `${size}`).toBeGreaterThan(0.2);
      expect(kinds(8, draw), `${size}`).toBe(1);
    }
  });

  /** 圆环图（`hole` 是 0 就是饼图）。`parts`：从正上方转过 `turn` 圈起，顺时针每截占多少、第几种颜色；`gap`：两截之间一条直缝有多宽 */
  const wheel = (outer: number, hole: number, parts: readonly (readonly [number, number])[], gap = 0, turn = 0) => {
    const COLORS: Rgb[] = [[84, 112, 198], [145, 204, 117], [250, 200, 88], [238, 102, 102], [154, 96, 180], [59, 162, 114]];
    const mid = outer + 30;
    const total = parts.reduce((t, [n]) => t + n, 0);
    let sum = 0;
    const slices = parts.map(([n, color]) => ({ from: sum / total, to: (sum += n) / total, color }));
    const picture = blank(mid * 2, mid * 2, (x, y) => {
      const [u, v] = [x - mid, y - mid];
      const r = Math.hypot(u, v);
      if (r < hole || r >= outer) return [255, 255, 255];
      for (const { to } of slices) {
        const [sin, cos] = [Math.sin((to + turn) * Math.PI * 2), Math.cos((to + turn) * Math.PI * 2)];
        if (Math.abs(u * cos + v * sin) < gap / 2 && u * sin > v * cos) return [255, 255, 255];
      }
      const at = (Math.atan2(u, -v) / Math.PI / 2 + 2 - turn) % 1;
      return COLORS[(slices.find(({ to }) => at < to) ?? slices[0]!).color]!;
    });
    /** 一截的正中间，离圆心 `r` */
    const heart = ({ from, to }: { from: number; to: number }, r: number) => {
      const angle = (from + to + turn * 2) * Math.PI;
      return [Math.round(mid + Math.sin(angle) * r), Math.round(mid - Math.cos(angle) * r)] as const;
    };
    return { picture, slices, heart, COLORS };
  };

  it('圆环图中间只写一个大字：换成别的字，画出来一样', () => {
    const COLORS: Rgb[] = [[84, 112, 198], [145, 204, 117], [250, 200, 88], [238, 102, 102]];
    // 一笔连着的几个字：横、竖各在哪（宽 0.6、高 1）
    const T = 0.22;
    const [top, mid, foot] = [[0, 0, 0.6, T], [0, 0.43, 0.6, T], [0, 1 - T, 0.6, T]];
    const [lu, ru, ld, rd] = [[0, 0, T, 0.5], [0.6 - T, 0, T, 0.5], [0, 0.5, T, 0.5], [0.6 - T, 0.5, T, 0.5]];
    const GLYPHS = [[top, ru, rd], [top, mid, foot, ru, rd], [top, mid, foot, lu, ru, ld, rd], [lu, ld, foot], [top, mid, foot, lu, rd], [top, mid, foot, ru, ld], [lu, mid, ru, rd]];
    for (const size of [56, 72]) {
      const outer = Math.round(size * 1.3 + 16);
      const center = outer + 30;
      const ring = blank(center * 2, center * 2, (x, y) => {
        const r = Math.hypot(x - center, y - center);
        return r > outer * 0.7 && r < outer ? COLORS[Math.min(3, Math.floor((Math.atan2(y - center, x - center) / Math.PI + 1) * 2))]! : [255, 255, 255];
      });
      const seen = new Set(
        GLYPHS.map((g) => {
          const p = { ...ring, data: ring.data.slice() };
          for (const [x, y, w, h] of g) block(p, Math.round(center + (x! - 0.3) * size), Math.round(center + (y! - 0.5) * size), Math.round(w! * size), Math.round(h! * size), [31, 35, 41]);
          const { layout } = frosted(p);
          expect(share(layout, 3), `${size}`).toBeGreaterThan(0.2);
          return layout.tint!.join();
        }),
      );
      expect(seen.size, `${size}`).toBe(1);
    }
  });

  it('各截之间有缝的圆环图，和有几截很薄的：盖完每截的地方都还是自己的颜色，不会变成白的', () => {
    for (const [name, outer, hole, parts, gap, turn] of [
      // 隔着缝，有一截和谁都不挨着
      ['缝', 100, 60, [[25, 0], [25, 1], [25, 2], [25, 3]], 2, 0],
      // 薄片不算一截，圆环从那里断开：一种剩下单独一截；一种断成两组，绿的那截在前一组的外框外面
      ['两截薄的', 100, 60, [[40, 0], [3, 1], [30, 2], [3, 3], [25, 4]], 0, 0],
      ['两截薄的，转一点', 88, 61, [[38, 0], [23, 1], [1.8, 2], [38, 3], [31, 4], [3.1, 5]], 0, 0.21],
      // 黄的两截都短，大半圈挨着别的块；颜色又一样，不能靠「这种颜色只有它一片」认出来
      ['一截薄的', 125, 63, [[20, 0], [28, 1], [24, 2], [32, 0], [4.3, 1], [19, 2], [23, 3]], 0, 0],
    ] as [string, number, number, [number, number][], number, number][]) {
      const { picture, slices, heart, COLORS } = wheel(outer, hole, parts, gap, turn);
      const f = frosted(picture);
      expect(share(f.layout, 3), name).toBeGreaterThan(0.2);
      /** 一截的正中间最像第几种颜色：只看往哪个颜色偏，不看浓淡。和白的差不多就是 -1 */
      const like = (slice: (typeof slices)[number]) => {
        const [x, y] = heart(slice, (outer + hole) / 2);
        const off = [0, 1, 2].map((k) => 255 - f.data[((y >> 1) * f.w + (x >> 1)) * 4 + k]!);
        if (Math.hypot(...off) < 25) return -1;
        const near = COLORS.map((c) => off.reduce((t, v, k) => t + v * (255 - c[k as 0]!), 0) / Math.hypot(...c.map((v) => 255 - v)));
        return near.indexOf(Math.max(...near));
      };
      // 薄片只有两三格宽，本来就和旁边的混在一起，不看它
      const wide = slices.filter(({ from, to }) => to - from > 0.1);
      expect(wide.map(like), name).toEqual(wide.map(({ color }) => color));
    }
  });

  it('饼图块上写着和页面底色一样的白色大数字：换成别的一样多的字，画出来一样', () => {
    // 七段拼的数字：上、左上、右上、中、左下、右下、下
    const DIGITS = ['1110111', '0010010', '1011101', '1011011', '0111010', '1101011', '1101111', '1010010', '1111111', '1111011'];
    const parts = [[34, 0], [27, 1], [22, 2], [17, 3]] as const;
    // 中间有洞的；没有洞、各块之间有白缝的
    for (const [outer, hole, gap] of [[140, 50, 0], [130, 0, 2]] as const) {
      const { picture, slices, heart } = wheel(outer, hole, parts, gap);
      const [x, y] = heart(slices[0]!, hole ? (outer + hole) / 2 : outer * 0.6);
      for (const size of [26, 34]) {
        const [w, h, thick] = [Math.round(size * 0.52), Math.round(size * 0.72), Math.round(size / 6.5)];
        const half = (h - thick) >> 1;
        const bars = [[0, 0, w, thick], [0, 0, thick, half], [w - thick, 0, thick, half], [0, half, w, thick], [0, half, thick, h - half], [w - thick, half, thick, h - half], [0, h - thick, w, thick]] as const;
        // 两个字隔开一点。34 点的贴着写会连成一大片，44 点的一个字就够大，都还会被当成底，换了字画出来不一样（没修）
        const draw = (random: () => number) => {
          const p = { ...picture, data: picture.data.slice() };
          for (let i = 0; i < 2; i += 1) {
            const lit = DIGITS[Math.floor(random() * 10)]!;
            for (const [k, [u, v, long, tall]] of bars.entries()) if (lit[k] === '1') block(p, x + Math.round((i * 0.8 - 0.66) * size) + u, y - (h >> 1) + v, long, tall, [255, 255, 255]);
          }
          return p;
        };
        const name = `${outer} ${hole} ${size}`;
        // 真的当成了图表，不然下面那句什么也没查到
        expect(share(frosted(draw(dice(1))).layout, 3), name).toBeGreaterThan(0.2);
        expect(kinds(8, draw), name).toBe(1);
      }
    }
  });

  it('看板：选区的边切在灰底的列中间，列的灰底、里面的白卡片都还在', () => {
    // 三列：左右两列各被切掉一截，中间一列切掉上头。`few`：中间一列的卡片只排到这么高
    for (const [w, h, x0, few] of [[668, 538, 190, 380], [520, 420, 55, 420]] as const) {
      const p = blank(w, h, () => [244, 245, 247]);
      const cards: [number, number][] = [];
      for (const c of [0, 1, 2]) {
        const left = x0 + (c - 1) * 314;
        block(p, left, 0, 300, h - 20, [235, 236, 240]);
        for (let k = 0; k * 84 + 62 < (c === 1 ? few : h); k += 1) {
          const top = k * 84 - 36;
          block(p, left + 10, top, 280, 74, [255, 255, 255]);
          write(p, left + 22, top + 12, [9, 7, 8, 10][(k + c) % 4]!, 14, 1, INK, dice(c * 9 + k + 2));
          write(p, left + 22, top + 44, 2, 13, 1, [207, 19, 34], dice(c * 5 + k));
          if (c) cards.push([left + 10, top]);
        }
      }
      const { layout } = frosted(p);
      /** 这一块里整格都在里面的，不是底、或者底色的绿色通道不是 `want` 的有几格 */
      const wrong = (x: number, y: number, wide: number, tall: number, want: number) => {
        let n = 0;
        for (let r = Math.max(0, Math.ceil(y / 4)); r < Math.floor(Math.min(h, y + tall) / 4); r += 1)
          for (let q = Math.max(0, Math.ceil(x / 4)); q < Math.floor(Math.min(w, x + wide) / 4); q += 1) {
            const i = r * layout.cols + q;
            if (layout.kind[i] !== 1 || ((layout.paper[i]! >>> 8) & 255) !== want) n += 1;
          }
        return n;
      };
      // 两张卡片中间的灰缝、最底下空着的灰
      for (const [x, y] of cards) expect(wrong(x, y + 74, 280, 10, 236), `${w}×${h} 列 ${x},${y + 74}`).toBe(0);
      for (const [x, y] of cards) expect(wrong(x, y, 280, 74, 255), `${w}×${h} 卡片 ${x},${y}`).toBeLessThan(26);
    }
  });

  it('满屏一样颜色的方块，里面没有字：方块多四倍，要做的也就多四倍上下', () => {
    const work = (cols: number, rows: number) => {
      const p = blank(cols * 48, rows * 48, white);
      for (let j = 0; j < rows; j += 1) for (let i = 0; i < cols; i += 1) block(p, i * 48 + 6, j * 48 + 6, 36, 36, [120, 190, 140]);
      const cells = cellsOf(p, 1);
      const spy = vi.spyOn(Math, 'abs');
      finish(layoutSteps(cells, all(cells)));
      const calls = spy.mock.calls.length;
      spy.mockRestore();
      return calls;
    };
    expect(work(24, 24) / work(12, 12)).toBeLessThan(6);
  });

  it('一千多个挨在一起、没有字的彩色格子，和大片空白的页面：认版面每一步做的事都有限，不会一步卡很久', () => {
    /** 走完认版面，一步里最多比了几次大小、看了几个小格的颜色，都按这张图有多少小格折算 */
    const heaviest = (p: Picture) => {
      const cells = cellsOf(p, 1);
      const [min, max] = [Math.min, Math.max];
      let compared = 0;
      let looked = 0;
      // 每一步有几十万次，用 spyOn 会把每次的参数都存下来
      const a = new Proxy(cells.a, {
        get: (list, k) => {
          const v: unknown = Reflect.get(list, k, list);
          if (typeof v === 'number' && k !== 'length') looked += 1;
          return typeof v === 'function' ? (v.bind(list) as unknown) : v;
        },
      });
      const most = [0, 0];
      try {
        Math.min = (...v) => ((compared += 1), min(...v));
        Math.max = (...v) => ((compared += 1), max(...v));
        const steps = layoutSteps({ ...cells, a }, all(cells));
        for (let done = false; !done; ) {
          compared = looked = 0;
          done = !!steps.next().done;
          most[0] = max(most[0]!, compared);
          most[1] = max(most[1]!, looked);
        }
      } finally {
        [Math.min, Math.max] = [min, max];
      }
      return most.map((v) => v / cells.a.length);
    };
    const COLORS: Rgb[] = [[255, 214, 102], [255, 156, 110], [149, 222, 100], [105, 192, 255]];
    const random = dice(21);
    const grid = blank(38 * 44 + 24, 34 * 32 + 24, white);
    let blocks = 0;
    for (let k = 0; k < 38 * 34; k += 1) {
      if (random() < 0.2) continue;
      block(grid, 12 + (k % 38) * 44, 12 + Math.floor(k / 38) * 32, 44, 32, COLORS[Math.floor(random() * 4)]!);
      blocks += 1;
    }
    expect(blocks).toBeGreaterThan(1000);
    expect(heaviest(grid)[0]).toBeLessThan(10);
    const page = blank(900, 700, white);
    for (let k = 0; k < 6; k += 1) write(page, 40, 40 + k * 60, 12, 14, 1, INK, dice(k + 1));
    expect(heaviest(page)[1]).toBeLessThan(3);
  });

  it('中间放着彩色头像的二维码不是图表：黑格挨着头像，也还是一大块墨', () => {
    for (let k = 0; k < 8; k += 1) {
      const random = dice(k * 97 + 20);
      const p = blank(580, 580, white);
      for (let v = 0; v < 25; v += 1) for (let u = 0; u < 25; u += 1) if (random() < 0.5) block(p, 40 + u * 20, 40 + v * 20, 20, 20, [0, 0, 0]);
      for (let y = -62; y < 62; y += 1) for (let x = -62; x < 62; x += 1) if (Math.hypot(x, y) < 62) block(p, 290 + x, 290 + y, 1, 1, Math.hypot(x, y) < 60 ? [247, 104, 8] : [255, 255, 255]);
      expect(share(frosted(p).layout, 3), `${k}`).toBe(0);
    }
  });

  it('和底色只差几级的一长横（很大的水印字的一笔）：盖完看不见，不当成一条底', () => {
    for (const level of [3, 6]) {
      const p = blank(420, 200, white);
      block(p, 60, 80, 240, 28, gray(255 - level));
      const f = frosted(p);
      let low = 255;
      for (let o = 1; o < f.data.length; o += 4) low = Math.min(low, f.data[o]!);
      expect(low, `差 ${level} 级`).toBe(255);
    }
  });

  it('贴着别的打码的那一格是画实的，不透出垫底的颜色；再往里才透明', () => {
    const p = blank(320, 200, white);
    landscape(p, 0, 0, 320, 200);
    const cells = cellsOf(p, 1);
    const vis = all(cells);
    const covered = new Uint8Array(vis.length);
    for (let r = 20; r < 30; r += 1) for (let c = 20; c < 60; c += 1) covered[r * cells.cols + c] = 1;
    for (let i = 0; i < vis.length; i += 1) if (covered[i]) vis[i] = 0;
    const { data, w } = finish(paintSteps(cells, finish(layoutSteps(cells, vis)), 7, 0, cells.rows, 0, covered));
    const alpha = (c: number, r: number) => data[(r * 2 * w + c * 2) * 4 + 3];
    for (let c = 22; c < 58; c += 1) {
      expect([alpha(c, 19), alpha(c, 20)]).toEqual([255, 255]);
      expect(alpha(c, 25)).toBeLessThan(20);
    }
  });
});

describe('真引擎', { timeout: 30_000 }, () => {
  const W = 360;
  const H = 200;
  let now = 0;
  /** 每问一次时间就过去这么久：大于 0 时一帧里算不完 */
  let cost = 0;
  let queue: (() => void)[] = [];
  let calm = false;
  const tick = (ms = 16) => {
    now += ms;
    const run = queue;
    queue = [];
    run.forEach((f) => f());
    return run.length > 0;
  };
  /** 画到不用再画。`each`：每画完一帧做什么 */
  const settle = (each?: () => void) => {
    for (let i = 0; tick(); i += 1) {
      if (i > 1500) throw new Error('一直在重画，停不下来');
      each?.();
    }
  };
  const text = () => {
    const p = blank(W, H, () => [255, 255, 255]);
    const random = dice(4);
    for (let y = 20; y < 180; y += 26) write(p, 24, y, 20, 14, 1, [20, 20, 24], random);
    return p;
  };

  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    now = 1000;
    cost = 0;
    calm = false;
    queue = [];
    vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
      convertToBlob = () => Promise.resolve(new Blob([this.px.buffer as ArrayBuffer]));
    });
    vi.stubGlobal('document', { documentElement: { dataset: {} } });
    vi.stubGlobal('window', { matchMedia: () => ({ matches: calm }) });
    vi.stubGlobal('requestAnimationFrame', (f: () => void) => queue.push(f));
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    vi.spyOn(performance, 'now').mockImplementation(() => (now += cost));
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const make = (p: Picture) => {
    const engine = new AnnotationEngine();
    const source = rgbaSource(p.w, p.h, p.data);
    const reads = vi.spyOn(source, 'pixels');
    engine.setClip({ x: 0, y: 0, width: p.w, height: p.h });
    engine.setBackdrop({ pixels: source, bitmap: null });
    const done = new SoftCanvas(p.w, p.h);
    const drafting = new SoftCanvas(p.w, p.h);
    engine.attach(done as unknown as HTMLCanvasElement, drafting as unknown as HTMLCanvasElement);
    const layers = () => composite(composite(p.data, done), drafting);
    return { engine, reads, done, drafting, shot: layers };
  };
  const options = (mode: 'frost' | 'blur', shape: 'rect' | 'brush' = 'rect') => {
    const o = defaultToolOptions();
    o.mosaic = { ...o.mosaic, mode, shape, brushSize: 24 };
    return o;
  };
  const box = (id: string, x: number, y: number, width: number, height: number): Annotation => ({ kind: 'mosaicRect', id, rect: { x, y, width, height }, mode: 'frost' });
  const apart = (a: Uint8ClampedArray, b: Uint8ClampedArray, r: Rect) => {
    let max = 0;
    for (let y = r.y; y < r.y + r.height; y += 1) for (let x = r.x; x < r.x + r.width; x += 1) for (let k = 0; k < 3; k += 1) max = Math.max(max, Math.abs(a[(y * W + x) * 4 + k]! - b[(y * W + x) * 4 + k]!));
    return max;
  };
  const exported = async (engine: AnnotationEngine) => {
    const out = (await engine.exportLayer())!;
    const b = engine.contentBounds()!;
    const px = new Float32Array(out.png.buffer);
    return (x: number, y: number) => [0, 1, 2, 3].map((k) => px[((y - b.y) * b.width + x - b.x) * 4 + k]!);
  };

  it('提前算好了，一开始拖就是模糊的；拖着变大、松手、挪位置，已经露出来的一点不变', () => {
    const { engine, shot } = make(text());
    engine.expectFrost(true);
    vi.runAllTimers();
    engine.begin('mosaic', { x: 20, y: 15 }, options('frost'));
    let last: Uint8ClampedArray | null = null;
    let was = { width: 0, height: 0 };
    for (let i = 0; i < 30; i += 1) {
      engine.update({ x: 80 + i * 8, y: 60 + i * 4 }, false);
      tick();
      // 一帧就到位，不用接着画
      expect(queue, `第 ${i} 帧`).toHaveLength(0);
      const next = shot();
      // 墨迹在正拖着的右边、下边淡出，那几点不算
      if (last) expect(apart(last, next, { x: 30, y: 22, width: was.width - 22, height: was.height - 14 }), `第 ${i} 帧`).toBe(0);
      last = next;
      was = { width: 60 + i * 8, height: 45 + i * 4 };
    }
    engine.end();
    expect(apart(last!, shot(), { x: 0, y: 0, width: W, height: H })).toBe(0);
    engine.select(engine.annotations[0]!.id);
    engine.beginTransform({ x: 60, y: 60 }, 'move');
    engine.updateTransform({ x: 69, y: 67 }, false);
    tick();
    expect(apart(last!, shot(), { x: 45, y: 35, width: 200, height: 90 })).toBe(0);
  });

  it('没算好就拖：先铺着柔和的颜色，算好了一点点换过去；每一帧都盖得严；最后和导出的一样', async () => {
    const { engine, done, shot } = make(text());
    cost = 0.5;
    const soft = make(text());
    soft.engine.addAll([{ ...box('a', 20, 40, 300, 100), mode: 'blur' } as Annotation]);
    const inner = { x: 40, y: 50, width: 260, height: 80 };
    engine.addAll([box('a', 20, 40, 300, 100)]);
    let last = shot();
    expect(apart(last, soft.shot(), inner)).toBeLessThan(3);
    let waited = 0;
    let turning = 0;
    let most = 0;
    while (tick(0)) {
      now += 10;
      for (let y = 40; y < 140; y += 7) for (let x = 20; x < 320; x += 3) expect(done.px[(y * W + x) * 4 + 3]).toBeGreaterThan(0.999);
      const next = shot();
      const step = apart(last, next, inner);
      if (!turning && !step) waited += 1;
      else turning += 1;
      most = Math.max(most, step);
      last = next;
      expect(waited + turning).toBeLessThan(3000);
    }
    expect(waited).toBeGreaterThan(2);
    expect(turning).toBeGreaterThan(6);
    expect(most).toBeLessThan(16);
    const at = await exported(engine);
    for (let y = 41; y < 139; y += 9) for (let x = 21; x < 319; x += 5) at(x, y).forEach((v, k) => expect(done.px[(y * W + x) * 4 + k]).toBeCloseTo(v, 3));
  });

  it('系统要求减少动画：算好了直接换，中间没有半路上的', () => {
    const { engine, shot } = make(text());
    calm = true;
    cost = 0.5;
    engine.addAll([box('a', 20, 40, 300, 100)]);
    const seen = new Set([digest(shot())]);
    settle(() => seen.add(digest(shot())));
    expect(seen.size).toBe(2);
  });

  it('拖选区：每一帧都盖得严、不等着重算；停下来以后就是照新选区画的，和导出的一样', async () => {
    const { engine, done, reads } = make(text());
    engine.setClip({ x: 0, y: 0, width: 240, height: 160 });
    engine.addAll([box('a', 20, 40, 300, 100)]);
    settle();
    const before = reads.mock.calls.length;
    cost = 0.5;
    for (let i = 1; i <= 20; i += 1) {
      engine.setClip({ x: 0, y: 0, width: 240 + i * 3, height: 160 + i });
      tick(8);
      for (let x = 20; x < 240 + i * 3; x += 3) expect(done.px[(80 * W + x) * 4 + 3], `第 ${i} 帧`).toBeGreaterThan(0.999);
    }
    // 拖着的时候用的是大一圈的范围，不会每一帧都重新读一遍像素
    expect(reads.mock.calls.length - before).toBeLessThan(8);
    cost = 0;
    now += 400;
    vi.runAllTimers();
    settle();
    const at = await exported(engine);
    for (let y = 41; y < 139; y += 9) for (let x = 21; x < 299; x += 5) at(x, y).forEach((v, k) => expect(done.px[(y * W + x) * 4 + k]).toBeCloseTo(v, 3));
  });

  it('选区高过一带，里面是照片，拖它的边：停手以后每帧只变一点，中间不会冒出一条横缝', () => {
    // 半倍：选区高 768 点、图高 900 点。拖着时照大一圈的范围算，那时是上下两带，停下来只有一带
    const [w, h] = [116, 450];
    const p = blank(w, h, (x, y) => [128 + 100 * Math.sin(x / 23) * Math.cos(y / 31), 120 + 90 * Math.sin((x + y) / 37), 110 + 80 * Math.cos(x / 41 - y / 19)]);
    const { engine, done } = make(p);
    engine.scale = 0.5;
    engine.setClip({ x: 8, y: 30, width: 104, height: 384 });
    engine.addAll([box('a', 20, 36, 84, 360)]);
    now += 400;
    settle();
    vi.runAllTimers();
    settle();
    let last = done.px.slice();
    let frames = 0;
    /** 这一帧和上一帧比，最多变了几级、在第几行 */
    const look = () => {
      let most = 0;
      let at = 0;
      for (let y = 40; y < 392; y += 2) {
        for (let x = 24; x < 100; x += 3) {
          for (let k = 0; k < 4; k += 1) {
            const o = (y * w + x) * 4 + k;
            const d = Math.abs(done.px[o]! - last[o]!) * (k < 3 ? 1 : 255);
            if (d > most) [most, at] = [d, y];
          }
        }
      }
      last = done.px.slice();
      frames += 1;
      expect(most, `第 ${frames} 帧，第 ${at} 行`).toBeLessThan(5);
    };
    for (let i = 1; i <= 6; i += 1) {
      engine.setClip({ x: 8 + i * 2, y: 30, width: 104 - i * 2, height: 384 });
      tick();
      look();
    }
    const dragged = frames;
    settle(look);
    vi.runAllTimers();
    settle(look);
    // 停手以后真的换过一遍
    expect(frames - dragged).toBeGreaterThan(9);
  });

  it('长图：一带一带画出来的，和整张一起算的一样', () => {
    const p = blank(200, 1500, () => [255, 255, 255]);
    const random = dice(33);
    for (let y = 14; y < 1480; y += 24) write(p, 20, y, 5 + Math.floor(random() * 7), 14, 1, [30, 30, 34], random);
    const { engine } = make(p);
    (engine as unknown as { veilSeed: number }).veilSeed = 7;
    engine.addAll([box('a', 0, 0, 200, 1500)]);
    const out = new SoftCanvas(200, 1500);
    engine.drawMasks(out.getContext() as unknown as CanvasRenderingContext2D, { x: 0, y: 0, width: 200, height: 1500 });
    const whole = frosted(p);
    const small = new SoftCanvas(whole.w, whole.h).load(whole.data);
    const wanted = new SoftCanvas(200, 1500);
    wanted.getContext().drawImage(small, 0, 0, whole.w * 2, whole.h * 2);
    let most = 0;
    // 框的边上墨迹淡出，不比；整张图最上面、最下面那一点，小图多没多一行不一样，也不比
    for (let y = 10; y < 1490; y += 1) for (let x = 10; x < 190; x += 7) most = Math.max(most, Math.abs(out.px[(y * 200 + x) * 4]! - wanted.px[(y * 200 + x) * 4]!));
    expect(most).toBeLessThan(0.01);
  });

  it('墨迹在框边上淡没了；挨着别的打码块的那一边不淡', () => {
    const { engine, shot } = make(text());
    engine.addAll([box('a', 60, 44, 120, 20)]);
    settle();
    const alone = shot();
    const at = (d: Uint8ClampedArray, x: number, y: number) => d[(y * W + x) * 4]!;
    // 字从框里穿过去：正中间有墨，左边上没有
    expect(at(alone, 120, 54)).toBeLessThan(235);
    for (let y = 44; y < 64; y += 1) expect(at(alone, 60, y), String(y)).toBeGreaterThan(250);
    engine.addAll([box('b', 20, 44, 40, 20)]);
    settle();
    const both = shot();
    expect(at(both, 60, 54)).toBeLessThan(235);
    expect(Math.abs(at(both, 59, 54) - at(both, 60, 54))).toBeLessThan(4);
  });

  it('一张大脸分好几笔涂：照整张脸的大小定糊得多重', () => {
    const face = blank(W, H, (x, y) => [120 + 90 * Math.sin(x / 9) + ((x * 7 + y * 13) % 9), 110 + 80 * Math.sin(y / 8) + ((x * 5 + y * 3) % 7), 100]);
    const lines = Array.from({ length: 5 }, (_, i): Annotation => ({ kind: 'mosaic', id: `s${i}`, mode: 'frost', brushSize: 60, points: [{ x: 50, y: 34 + i * 32 }, { x: 310, y: 34 + i * 32 }] }));
    const spread = (list: Annotation[]) => {
      const { engine, shot } = make(face);
      engine.scale = 0.5;
      engine.addAll(list);
      settle();
      const d = shot();
      const v = Array.from({ length: 200 }, (_, i) => d[(98 * W + 80 + i) * 4]!);
      return Math.max(...v) - Math.min(...v);
    };
    expect(spread(lines)).toBeLessThan(spread([lines[2]!]) * 0.9);
  });

  it('照片里占满一块的大字（近拍的车牌、海报上的号码）：糊得够重，一竖一横在哪看不出来', () => {
    const big: Picture = blank(420, 200, (x, y) => [40 + y * 0.15 + ((x * 7 + y * 13) % 5), 96 + y * 0.1 + ((x * 5 + y * 3) % 5), 190 - y * 0.2]);
    const plate = { ...big, data: big.data.slice() };
    // 四个字，每个 7 段里亮几段，字高 160
    const on = [0b1011011, 0b0110011, 0b1111110, 0b1101101];
    for (const [k, bits] of on.entries()) {
      const x = 24 + k * 98;
      const bars = [[0, 0, 74, 22], [52, 0, 22, 80], [52, 80, 22, 80], [0, 138, 74, 22], [0, 80, 22, 80], [0, 0, 22, 80], [0, 69, 74, 22]] as const;
      for (const [b, [u, v, w, h]] of bars.entries()) if ((bits >> (6 - b)) & 1) block(plate, x + u, 20 + v, w, h, [240, 244, 250]);
    }
    const out = (p: Picture) => {
      const engine = new AnnotationEngine();
      engine.setClip({ x: 0, y: 0, width: p.w, height: p.h });
      engine.setBackdrop({ pixels: rgbaSource(p.w, p.h, p.data), bitmap: null });
      const layer = new SoftCanvas(p.w, p.h);
      engine.attach(layer as unknown as HTMLCanvasElement, new SoftCanvas(p.w, p.h) as unknown as HTMLCanvasElement);
      engine.addAll([box('a', 10, 6, 400, 188)]);
      settle();
      return composite(p.data, layer);
    };
    const shown = out(plate);
    // 一个字分成 3×5 块，每块平均多亮：亮的地方还剩原来的几成
    const blocks = (d: Uint8ClampedArray) => {
      const list: number[] = [];
      for (let k = 0; k < 4; k += 1) {
        for (let v = 0; v < 5; v += 1) {
          for (let u = 0; u < 3; u += 1) {
            let sum = 0;
            for (let y = 0; y < 32; y += 2) for (let x = 0; x < 24; x += 2) sum += d[((20 + v * 32 + y) * plate.w + 24 + k * 98 + u * 25 + x) * 4 + 1]!;
            list.push(sum / 192);
          }
        }
      }
      const mean = list.reduce((a, b) => a + b, 0) / list.length;
      return list.map((v) => v - mean);
    };
    const [real, seen] = [blocks(plate.data), blocks(shown)];
    const dot = (a: number[], b: number[]) => a.reduce((sum, v, k) => sum + v * b[k]!, 0);
    expect(dot(real, seen) / dot(real, real)).toBeLessThan(0.03);
  });

  /** 别的样式的打码 */
  const over = (id: string, mode: 'solid' | 'blur' | 'pixelate', r: Rect): Annotation => ({ kind: 'mosaicRect', id, rect: r, mode });

  it('别的样式盖住的地方，模糊一样不看：底下换成什么都一样，不管谁在上面；挪开、撤销以后又看得见', async () => {
    const hidden = { x: 60, y: 60, width: 200, height: 70 };
    const junk = text();
    const random = dice(77);
    block(junk, hidden.x, hidden.y, hidden.width, hidden.height, [30, 160, 60]);
    write(junk, 70, 70, 9, 18, 3, [255, 255, 0], random);
    for (const mode of ['solid', 'blur', 'pixelate'] as const) {
      for (const first of [true, false]) {
        const pair = [box('a', 30, 40, 300, 120), over('b', mode, hidden)];
        const list = first ? pair : [pair[1]!, pair[0]!];
        const [a, b] = await Promise.all(
          [text(), junk].map(async (p) => {
            const m = make(p);
            (m.engine as unknown as { veilSeed: number }).veilSeed = 7;
            m.engine.addAll(structuredClone(list));
            settle();
            return { screen: m.done.px.slice(), at: await exported(m.engine), m };
          }),
        );
        let most = 0;
        for (let i = 0; i < a!.screen.length; i += 1) most = Math.max(most, Math.abs(a!.screen[i]! - b!.screen[i]!));
        for (let y = 41; y < 159; y += 3) for (let x = 31; x < 329; x += 3) most = Math.max(most, ...a!.at(x, y).map((v, k) => Math.abs(v - b!.at(x, y)[k]!)));
        expect(most, `${mode} ${first ? '盖在模糊上' : '在模糊底下'}`).toBeLessThan(0.01);
        // 撤销：又照底下的来
        b!.m.engine.undo();
        b!.m.engine.addAll([box('c', 30, 40, 300, 120)]);
        settle();
        const back = b!.m.shot();
        let ink = 0;
        for (let x = 70; x < 230; x += 1) ink = Math.max(ink, 255 - back[(100 * W + x) * 4]!);
        if (first) expect(ink, '撤销以后').toBeGreaterThan(60);
      }
    }
  });

  it('叠在纯色上的那一片，颜色跟着四周走：深色页面上不会冒出一块浅灰', () => {
    const p = blank(W, H, () => [18, 19, 22]);
    write(p, 24, 60, 18, 14, 1, [230, 230, 232], dice(4));
    const { engine, shot } = make(p);
    engine.addAll([over('b', 'solid', { x: 60, y: 50, width: 240, height: 100 }), box('a', 30, 30, 300, 140)]);
    settle();
    const d = shot();
    for (let y = 54; y < 146; y += 3) for (let x = 64; x < 296; x += 3) expect(d[(y * W + x) * 4]!, `${x},${y}`).toBeLessThan(110);
  });

  it('画到选区外面的那一截也盖得严（录制时画出框的、放大镜照到外面的）', () => {
    const { engine } = make(text());
    engine.setClip({ x: 0, y: 0, width: 150, height: H });
    engine.addAll([box('a', 40, 40, 260, 100)]);
    const out = new SoftCanvas(W, H);
    engine.drawMasks(out.getContext() as unknown as CanvasRenderingContext2D, { x: 0, y: 0, width: W, height: H });
    for (let y = 40; y < 140; y += 3) for (let x = 40; x < 300; x += 3) expect(out.px[(y * W + x) * 4 + 3], `${x},${y}`).toBeGreaterThan(0.999);
  });

  it('两块模糊叠着，互相不当成别的样式', () => {
    const one = make(text());
    const two = make(text());
    for (const m of [one, two]) (m.engine as unknown as { veilSeed: number }).veilSeed = 7;
    one.engine.addAll([box('a', 40, 40, 280, 100)]);
    two.engine.addAll([box('a', 40, 40, 280, 100), box('b', 100, 60, 100, 50)]);
    settle();
    expect(apart(one.shot(), two.shot(), { x: 60, y: 50, width: 240, height: 80 })).toBe(0);
  });

  it('拖着一块纯色从模糊旁边经过：不会每帧都重算；停下来以后和导出的一样', async () => {
    const { engine, reads, done } = make(text());
    engine.addAll([box('a', 20, 40, 320, 60), over('b', 'solid', { x: 40, y: 120, width: 60, height: 30 })]);
    settle();
    const before = reads.mock.calls.length;
    engine.select('b');
    engine.beginTransform({ x: 60, y: 130 }, 'move');
    for (let i = 1; i <= 30; i += 1) {
      engine.updateTransform({ x: 60 + i * 4, y: 130 - i * 2 }, false);
      tick();
    }
    expect(reads.mock.calls.length - before).toBeLessThan(12);
    engine.endTransform();
    settle();
    // 和一上来就摆成这样的比：不能还照着挪之前的算
    const fresh = make(text());
    const seed = (e: AnnotationEngine) => e as unknown as { veilSeed: number };
    seed(fresh.engine).veilSeed = seed(engine).veilSeed;
    fresh.engine.addAll(structuredClone(engine.annotations));
    settle();
    let off = 0;
    for (let i = 0; i < done.px.length; i += 1) off = Math.max(off, Math.abs(done.px[i]! - fresh.done.px[i]!));
    expect(off).toBeLessThan(0.002);
    const at = await exported(engine);
    for (let y = 41; y < 99; y += 5) for (let x = 21; x < 339; x += 5) at(x, y).forEach((v, k) => expect(done.px[(y * W + x) * 4 + k]).toBeCloseTo(v, 3));
  });

  it('还没算好就导出：导出的也是算好了的样子', async () => {
    const ready = make(text());
    const early = make(text());
    for (const m of [ready, early]) (m.engine as unknown as { veilSeed: number }).veilSeed = 7;
    ready.engine.addAll([box('a', 20, 40, 300, 100)]);
    settle();
    cost = 0.5;
    early.engine.addAll([box('a', 20, 40, 300, 100)]);
    expect(apart(ready.shot(), early.shot(), { x: 40, y: 50, width: 260, height: 80 })).toBeGreaterThan(20);
    const [a, b] = [await exported(ready.engine), await exported(early.engine)];
    for (let y = 41; y < 139; y += 3) for (let x = 21; x < 319; x += 3) expect(b(x, y)).toEqual(a(x, y));
  });

  it('存不下的时候也算得完、停得住，只是选着样式也一样', () => {
    const was = frostLimit.bytes;
    frostLimit.bytes = 10_000;
    try {
      const p = blank(40, 2100, () => [255, 255, 255]);
      const random = dice(8);
      for (let y = 20; y < 2060; y += 60) write(p, 5, y, 2, 14, 1, [20, 20, 24], random);
      const { engine } = make(p);
      // 一帧只走得了几小步：一带要好几帧才算完，中途扔掉的话永远算不完
      cost = 1.2;
      engine.expectFrost(true);
      // 停不下来的话这里会报错：定时器一直有
      vi.runAllTimers();
      engine.addAll(Array.from({ length: 4 }, (_, i) => box(`m${i}`, 3, 100 + i * 520, 34, 40)));
      settle();
      cost = 0;
      vi.runAllTimers();
      expect(tick()).toBe(false);
    } finally {
      frostLimit.bytes = was;
    }
  });

  it('长图缩得很小看：隔几个像素取一个来认，读的像素少得多，也停得住', () => {
    const p = blank(400, 4000, () => [255, 255, 255]);
    const random = dice(8);
    for (let y = 20; y < 3960; y += 40) write(p, 20, y, 12, 14, 1, [20, 20, 24], random);
    const { engine, reads, done } = make(p);
    engine.setView({ x: 0, y: 0 }, 0.05);
    engine.addAll([box('a', 0, 0, 400, 4000)]);
    settle();
    expect(reads.mock.calls.length).toBeGreaterThan(0);
    for (const [r, step] of reads.mock.calls) expect(step, JSON.stringify(r)).toBeGreaterThanOrEqual(4);
    for (let y = 1; y < 199; y += 7) for (let x = 1; x < 19; x += 3) expect(done.px[(y * 400 + x) * 4 + 3]).toBeGreaterThan(0.999);
  });

  it('没算好时垫底的颜色也是缓着换的：从白底拖进深底不会一下子跳；系统要求减少动画就直接换', () => {
    const jumps = () => {
      const m = make(blank(W, H, (x) => (x < 150 ? [255, 255, 255] : [20, 22, 28])));
      cost = 5;
      m.engine.begin('mosaic', { x: 10, y: 20 }, options('frost'));
      // 一直没算好
      vi.spyOn(m.engine['frost'] as unknown as { work: () => void }, 'work').mockImplementation(() => undefined);
      let last: Uint8ClampedArray | null = null;
      let most = 0;
      for (let i = 0; i < 40; i += 1) {
        m.engine.update({ x: 60 + i * 7, y: 120 }, false);
        cost = 0;
        tick();
        const next = m.shot();
        if (last) most = Math.max(most, apart(last, next, { x: 20, y: 30, width: 30, height: 80 }));
        last = next;
      }
      return most;
    };
    expect(jumps()).toBeLessThan(45);
    calm = true;
    expect(jumps()).toBeGreaterThan(60);
  });

  it('编辑窗口缩放时，挨着的两块中间不透出原图', () => {
    for (const mode of ['frost', 'blur', 'pixelate', 'solid'] as const) {
      for (const zoom of [0.73, 1.25, 1.5]) {
        const { engine, done } = make(text());
        engine.setView({ x: 0, y: 0 }, zoom);
        engine.addAll([
          { ...box('a', 21, 21, 101, 41), mode } as Annotation,
          { ...box('b', 21, 62, 101, 33), mode } as Annotation,
          { ...box('c', 122, 21, 60, 74), mode } as Annotation,
        ]);
        settle();
        for (let y = Math.ceil(21 * zoom); y < Math.floor(95 * zoom); y += 1) for (let x = Math.ceil(21 * zoom); x < Math.floor(182 * zoom); x += 1) expect(done.px[(y * W + x) * 4 + 3], `${mode} ${zoom} ${x},${y}`).toBeGreaterThan(0.998);
      }
    }
  });

  it('框的边是小数时，和凑成整数的框画出来一样', () => {
    const [a, b] = [make(text()), make(text())];
    for (const m of [a, b]) (m.engine as unknown as { veilSeed: number }).veilSeed = 7;
    a.engine.addAll([box('a', 40.6, 43.7, 180.2, 60.4)]);
    b.engine.addAll([box('a', 40, 43, 181, 62)]);
    settle();
    expect(apart(a.shot(), b.shot(), { x: 0, y: 0, width: W, height: H })).toBe(0);
  });

  it('换了图，以前那张的样子不再拿来顶着', () => {
    const { engine, done } = make(text());
    engine.addAll([box('a', 20, 40, 300, 100)]);
    settle();
    const plain = blank(W, H, () => [255, 255, 255]);
    cost = 5;
    engine.setBackdrop({ pixels: rgbaSource(W, H, plain.data), bitmap: null });
    // 新图是一片白：框里也该是匀匀的一片，不能还有字的墨
    const seen: number[] = [];
    for (let y = 50; y < 130; y += 1) for (let x = 40; x < 300; x += 1) seen.push(done.px[(y * W + x) * 4]!);
    expect(seen.reduce((a, b) => Math.max(a, b)) - seen.reduce((a, b) => Math.min(a, b))).toBeLessThan(8);
  });

  it('截图结束就把算好的放掉；花纹每次都不一样', () => {
    const p = text();
    const { engine, reads, shot } = make(p);
    engine.addAll([box('a', 20, 40, 300, 100)]);
    settle();
    const first = shot();
    const before = reads.mock.calls.length;
    engine.addAll([box('b', 30, 60, 200, 60)]);
    settle();
    expect(reads.mock.calls.length, '算过的不用再读').toBe(before);
    engine.reset();
    engine.setClip({ x: 0, y: 0, width: W, height: H });
    engine.addAll([box('a', 20, 40, 300, 100)]);
    settle();
    expect(reads.mock.calls.length).toBeGreaterThan(before);
    expect(apart(first, shot(), { x: 30, y: 46, width: 280, height: 88 })).toBeGreaterThan(3);
  });

  it('不用这个样式的，一个像素都不多读', () => {
    const { engine, reads } = make(text());
    engine.expectFrost(false);
    engine.addAll([{ ...box('a', 20, 40, 300, 100), mode: 'blur' } as Annotation, { ...box('b', 20, 150, 100, 30), mode: 'pixelate' } as Annotation]);
    engine.setClip({ x: 0, y: 0, width: 300, height: 190 });
    vi.runAllTimers();
    settle();
    expect(reads).not.toHaveBeenCalled();
  });
});
