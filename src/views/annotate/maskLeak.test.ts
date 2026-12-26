import { beforeAll, describe, expect, it, vi } from 'vitest';

import type { Point, Rect } from '@/views/capture/geometry';

import { composite, SoftCanvas } from './canvas.testkit';
import { AnnotationEngine } from './engine';
import type { Annotation, MaskMode } from './model';
import { rgbaSource } from './pixels';
import type { FramePart } from './veil';

// 比的是最后的成图：标注层叠到原图上，底下写的是什么都不该有一个像素的差别。只看标注层自己的话，圆角切掉的小角、
// 笔画半透明的边都看不出来 —— 那些地方标注层是"对"的，可原图从那里露出来了。
//
// 「模糊」要看里面，底下换成乱码成图当然会变，这一条对它不成立：换成别的一样多的字不变由 frost.test.ts 守着，
// 这里守它的四边四角盖得严、留不下来的地方不带进来。

const W = 240;
const H = 120;

/** 排着下一帧要画的 */
let frames: (() => void)[] = [];
beforeAll(() => {
  (globalThis as { OffscreenCanvas?: unknown }).OffscreenCanvas = SoftCanvas;
  vi.stubGlobal('requestAnimationFrame', (f: () => void) => frames.push(f));
  vi.stubGlobal('cancelAnimationFrame', () => undefined);
});
/** 「模糊」一帧只算一点：一直画到不用再画 */
const settle = () => {
  while (frames.length) {
    const run = frames;
    frames = [];
    run.forEach((f) => f());
  }
};

type Rgb = [number, number, number];
const fill = (color: (x: number, y: number) => Rgb) => {
  const data = new Uint8ClampedArray(W * H * 4);
  data.fill(255);
  for (let y = 0; y < H; y += 1) for (let x = 0; x < W; x += 1) data.set(color(x, y), (y * W + x) * 4);
  return data;
};
/** 浅灰底的网页，每隔一段一条表格线 */
const page = () => fill((_x, y) => (y % 40 === 0 ? [220, 222, 226] : [245, 246, 248]));
/** 每个像素都不一样的图，当照片用 */
const photo = () => fill((x, y) => [(x * 200) / W + ((x * 7 + y * 13) % 40), (y * 180) / H + ((x * 5 + y * 3) % 50), 120 + ((x * y) % 60)]);

const box = (id: string, x: number, y: number, width: number, height: number, mode: MaskMode): Annotation => ({ kind: 'mosaicRect', id, rect: { x, y, width, height }, mode });
const line = (id: string, points: [number, number][], brushSize: number, mode: MaskMode): Annotation => ({ kind: 'mosaic', id, points: points.map(([x, y]) => ({ x, y })), brushSize, mode });

/** 哪些像素碰到了打码块：框凑成整数像素，涂抹的只要这一格有一点点在笔画里就算 */
function touchedBy(list: Annotation[]): (x: number, y: number) => boolean {
  const hit = new Uint8Array(W * H);
  const mark = (x0: number, y0: number, x1: number, y1: number, test: (x: number, y: number) => boolean) => {
    for (let y = Math.max(0, Math.floor(y0)); y < Math.min(H, Math.ceil(y1)); y += 1) for (let x = Math.max(0, Math.floor(x0)); x < Math.min(W, Math.ceil(x1)); x += 1) if (test(x, y)) hit[y * W + x] = 1;
  };
  for (const a of list) {
    if (a.kind === 'mosaicRect') mark(a.rect.x, a.rect.y, a.rect.x + a.rect.width, a.rect.y + a.rect.height, () => true);
    if (a.kind !== 'mosaic') continue;
    const r = a.brushSize / 2;
    a.points.forEach((b, i) => {
      const from = a.points[i - 1] ?? b;
      const steps = Math.ceil(Math.hypot(b.x - from.x, b.y - from.y) * 2) + 1;
      // 顺着笔画走，每半个像素看一次圆头碰到了哪几格（看格子里离圆心最近的那一点）
      for (let k = 0; k <= steps; k += 1) {
        const px = from.x + ((b.x - from.x) * k) / steps;
        const py = from.y + ((b.y - from.y) * k) / steps;
        mark(px - r, py - r, px + r, py + r, (x, y) => Math.hypot(Math.max(x - px, 0, px - x - 1), Math.max(y - py, 0, py - y - 1)) < r);
      }
    });
  }
  return (x, y) => hit[y * W + x] === 1;
}

const FILLS: ((n: number) => Rgb)[] = [() => [0, 0, 0], () => [255, 255, 255], (n) => [(n >>> 16) & 255, (n >>> 8) & 255, (n >>> 20) & 255]];
/** 同一张图，`where` 说的那些像素分别换成全黑、全白、乱码 */
function variants(image: Uint8ClampedArray, where: (x: number, y: number) => boolean): Uint8ClampedArray[] {
  return FILLS.map((paint) => {
    const data = image.slice();
    let n = 7;
    for (let y = 0; y < H; y += 1) {
      for (let x = 0; x < W; x += 1) {
        n = (Math.imul(n, 1103515245) + 12345) >>> 0;
        if (where(x, y)) data.set(paint(n), (y * W + x) * 4);
      }
    }
    return data;
  });
}

/** 真引擎画一遍，叠到原图上。`over`：改叠到别的图上；`bitmap`：放大镜放大的换成别的图 */
function shots(images: Uint8ClampedArray[], list: Annotation[], o: { clip?: Rect; parts?: FramePart[]; scale?: number; how?: 'layer' | 'compare'; over?: Uint8ClampedArray; bitmap?: Uint8ClampedArray } = {}): Uint8ClampedArray[] {
  const engine = new AnnotationEngine();
  engine.scale = o.scale ?? 1;
  const clip = o.clip ?? { x: 0, y: 0, width: W, height: H };
  engine.setClip(clip, o.parts ?? null);
  // 三张图用同一个引擎：花纹的种子不变，比出来的差别只可能来自底下
  return images.map((data) => {
    const layer = new SoftCanvas(W, H);
    const bitmap = new SoftCanvas(W, H).load(o.bitmap ?? data);
    engine.setBackdrop({ pixels: rgbaSource(W, H, data), bitmap: bitmap as unknown as CanvasImageSource });
    if (!engine.annotations.length) engine.addAll(list);
    if (o.how === 'compare') engine.drawMasks(layer.getContext() as unknown as CanvasRenderingContext2D, clip);
    else engine.attach(layer as unknown as HTMLCanvasElement, null);
    settle();
    return composite(o.over ?? data, layer);
  });
}

/** 有几个像素不一样（`where` 之外的不算） */
function differ(a: Uint8ClampedArray, b: Uint8ClampedArray, where: (x: number, y: number) => boolean = () => true): number {
  let n = 0;
  for (let y = 0; y < H; y += 1) {
    for (let x = 0; x < W; x += 1) {
      const o = (y * W + x) * 4;
      if ((a[o] !== b[o] || a[o + 1] !== b[o + 1] || a[o + 2] !== b[o + 2]) && where(x, y)) n += 1;
    }
  }
  return n;
}

const MODES: MaskMode[] = ['blur', 'pixelate', 'solid'];
/** 留不下来的地方，哪种样式都不许带进来 */
const ALL: MaskMode[] = ['frost', ...MODES];
const SCENES: Record<string, (m: MaskMode) => Annotation[]> = {
  一块: (m) => [box('a', 30, 30, 150, 24, m)],
  框是小数: (m) => [box('a', 30.4, 30.6, 150.3, 23.2, m)],
  两行挨着: (m) => [box('a', 30, 30, 150, 20, m), box('b', 30, 50, 120, 20, m)],
  叠着: (m) => [box('a', 30, 30, 110, 40, m), box('b', 100, 50, 100, 40, m), box('c', 120, 20, 30, 40, m)],
  和纯色叠着: (m) => [box('a', 30, 30, 110, 40, m), box('b', 100, 50, 100, 40, 'solid')],
  涂抹: (m) => [line('a', [[40, 40], [110, 52.5], [190, 34.3]], 23, m)],
  涂抹点一下: (m) => [line('a', [[80.5, 60.2]], 30, m)],
  涂抹几个点都在一处: (m) => [line('a', [[80.5, 60.2], [80.5, 60.2]], 30, m)],
  '涂抹、框叠着': (m) => [box('a', 30, 30, 90, 40, m), line('b', [[60, 90], [130, 40], [200, 80]], 24, m)],
  贴着图边: (m) => [box('a', 0, 0, 100, 30, m), box('b', 200, 90, 40, 30, m)],
};

// 一像素一像素地画，机器忙的时候慢
describe('成图里没有底下的内容', { timeout: 20_000 }, () => {
  for (const [name, image] of [['网页', page], ['照片', photo]] as const) {
    for (const [scene, make] of Object.entries(SCENES)) {
      it(`${name}，${scene}：底下全黑、全白、乱码，成图一样`, () => {
        const images = variants(image(), touchedBy(make('solid')));
        for (const mode of MODES) {
          for (const scale of mode === 'blur' ? [1, 2] : [1]) {
            const [black, white, noise] = shots(images, make(mode), { scale }) as [Uint8ClampedArray, Uint8ClampedArray, Uint8ClampedArray];
            expect(differ(black, white), `${mode} ${scale}x`).toBe(0);
            expect(differ(black, noise), `${mode} ${scale}x`).toBe(0);
          }
        }
      });
    }
  }

  it('模糊：四边四角盖得严，叠到黑图、白图上成图一样，放大镜的圆里也一样', () => {
    const black = fill(() => [0, 0, 0]);
    const white = fill(() => [255, 255, 255]);
    const magnifier: Annotation = { kind: 'magnifier', id: 'z', source: { x: 40, y: 20, width: 40, height: 40 }, center: { x: 180, y: 60 }, radius: 57, color: '#ff0000' };
    for (const image of [page(), photo()]) {
      for (const [scene, make] of Object.entries(SCENES)) {
        const list = make('frost');
        const covered = touchedBy(list);
        const [a, b] = [black, white].map((over) => shots([image], list, { over })[0]!) as [Uint8ClampedArray, Uint8ClampedArray];
        expect(differ(a, b, covered), scene).toBe(0);
      }
      const list = SCENES['涂抹、框叠着']!('frost');
      const hidden = touchedBy(SCENES['涂抹、框叠着']!('solid'));
      const [c, d] = variants(image, hidden).map((bitmap) => shots([image], [...list, magnifier], { bitmap })[0]!) as [Uint8ClampedArray, Uint8ClampedArray];
      expect(differ(c, d), '放大镜').toBe(0);
    }
  });

  it('平底上：单独一块的角是圆的，补的是底色；挨着的两块接得上，中间没有缺口', () => {
    const [out] = shots([page()], [box('a', 30, 42, 150, 18, 'blur'), box('b', 30, 60, 120, 18, 'blur')]) as [Uint8ClampedArray];
    const at = (x: number, y: number) => out[(y * W + x) * 4]!;
    const inside = at(90, 50);
    expect(inside).toBeLessThan(240);
    expect(at(30, 42)).toBe(245);
    for (const [x, y] of [[30, 59], [30, 60], [149, 59], [149, 60]] as const) expect(Math.abs(at(x, y) - inside), `${x},${y}`).toBeLessThan(3);
  });

  it('跨着两种底色：另一种底色上的角是直的，不留底色的小三角', () => {
    // 右边三分之一是深色，打码框从白底伸进去
    const [out] = shots([fill((x) => (x < 160 ? [255, 255, 255] : [27, 29, 34]))], [box('a', 40, 40, 160, 40, 'blur')]) as [Uint8ClampedArray];
    const at = (x: number, y: number) => out[(y * W + x) * 4]!;
    expect(at(40, 40)).toBe(255);
    for (const y of [40, 79]) expect(Math.abs(at(199, y) - at(190, y)), String(y)).toBeLessThan(3);
  });

  it('旁边的对照图、放大镜的圆里也一样', () => {
    const images = variants(photo(), touchedBy(SCENES['涂抹、框叠着']!('solid'))).slice(0, 2);
    for (const mode of MODES) {
      const list = SCENES['涂抹、框叠着']!(mode);
      const [a, b] = shots(images, list, { how: 'compare' }) as [Uint8ClampedArray, Uint8ClampedArray];
      expect(differ(a, b), mode).toBe(0);
      const magnifier: Annotation = { kind: 'magnifier', id: 'z', source: { x: 40, y: 20, width: 40, height: 40 }, center: { x: 180, y: 60 }, radius: 57, color: '#ff0000' };
      const [c, d] = shots(images, [...list, magnifier]) as [Uint8ClampedArray, Uint8ClampedArray];
      expect(differ(c, d), `放大镜 ${mode}`).toBe(0);
    }
  });
});

// 真浏览器里查出来的两处，这里的软件画布缩放得比浏览器简单，照不出来，只能看盖得够不够、齐不齐
describe('放大镜的圆里', () => {
  const inCircle = (list: Annotation[], source: Rect, radius: number) => {
    const [out] = shots([fill(() => [255, 255, 255])], [...list, { kind: 'magnifier', id: 'z', source, center: { x: 180, y: 60 }, radius, color: '#ff0000' }]) as [Uint8ClampedArray];
    // 圆心那一行
    return (x: number) => out[(60 * W + x) * 4 + 1]!;
  };

  it('圆拉得比框还小：缩着画，一个像素混了原图上好几个，边上按圆里的像素多盖几个', () => {
    // 四个像素缩成一个，打码块从正中间往右
    const at = inCircle([box('a', 80, 0, 60, H, 'solid')], { x: 0, y: 0, width: 160, height: 100 }, 20);
    for (const x of [177, 178, 179, 180, 190]) expect(at(x), String(x)).toBeLessThan(40);
    expect(at(174)).toBe(255);
  });

  it('纯色的边落在整格上：半格的边叠在一起时 WebKit 会漏出一排原图', () => {
    const at = inCircle([box('a', 50.4, 0, 60, H, 'solid')], { x: 0, y: 20, width: 90, height: 60 }, 47.3);
    for (let x = 136; x < 224; x += 1) expect([17, 255], String(x)).toContain(at(x));
  });
});

describe('留不下来的地方是什么颜色，成图里看不出来', { timeout: 20_000 }, () => {
  // 贴着空处打一块码：最容易把空处的颜色带进来
  const masks = (m: MaskMode) => [box('a', 70, 20, 30, 80, m), line('b', [[140, 30], [150, 90]], 20, m)];

  it('拼图：两个框中间空着的', () => {
    const parts: FramePart[] = [{ rect: { x: 0, y: 0, width: 100, height: H } }, { rect: { x: 140, y: 0, width: 100, height: H } }];
    const kept = (x: number) => x < 100 || x >= 140;
    for (const image of [page, photo]) {
      const images = variants(image(), (x) => !kept(x));
      for (const mode of ALL) {
        const [a, b, c] = shots(images, masks(mode), { parts }) as [Uint8ClampedArray, Uint8ClampedArray, Uint8ClampedArray];
        expect(differ(a, b, kept), mode).toBe(0);
        expect(differ(a, c, kept), mode).toBe(0);
      }
    }
  });

  it('自由画的：圈外面的', () => {
    // 缺了一大块的一圈，缺口正好贴着两块打码
    const shape: Point[] = [{ x: 4, y: 4 }, { x: 236, y: 10 }, { x: 230, y: 116 }, { x: 132, y: 100 }, { x: 118, y: 22 }, { x: 102, y: 112 }, { x: 8, y: 110 }];
    // 和后端 mask_polygon 一样：看像素中心，奇偶
    const kept = (x: number, y: number) => {
      let inside = false;
      shape.forEach((b, i) => {
        const a = shape[i - 1] ?? shape[shape.length - 1]!;
        if (a.y > y + 0.5 !== b.y > y + 0.5 && x + 0.5 < a.x + ((y + 0.5 - a.y) / (b.y - a.y)) * (b.x - a.x)) inside = !inside;
      });
      return inside;
    };
    const parts: FramePart[] = [{ rect: { x: 4, y: 4, width: 233, height: 113 }, shape }];
    for (const image of [page, photo]) {
      const images = variants(image(), (x, y) => !kept(x, y));
      for (const mode of ALL) {
        const [a, b, c] = shots(images, masks(mode), { clip: parts[0]!.rect, parts }) as [Uint8ClampedArray, Uint8ClampedArray, Uint8ClampedArray];
        expect(differ(a, b, kept), mode).toBe(0);
        expect(differ(a, c, kept), mode).toBe(0);
      }
    }
  });

  it('选区的边没对齐小格（宽窄不是 4 的倍数）：外面的一点都不带进来', () => {
    for (const [x, y, width, height] of [[33, 21, 150, 71], [30, 18, 155, 74], [35, 23, 149, 73]] as const) {
      const clip = { x, y, width, height };
      const inside = (u: number, v: number) => u >= x && u < x + width && v >= y && v < y + height;
      for (const image of [page(), photo()]) {
        const images = variants(image, (u, v) => !inside(u, v));
        for (const mode of ALL) {
          const [a, b, c] = shots(images, [box('a', 10, 5, 210, 105, mode)], { clip }) as [Uint8ClampedArray, Uint8ClampedArray, Uint8ClampedArray];
          expect(differ(a, b, inside), `${mode} ${x}`).toBe(0);
          expect(differ(a, c, inside), `${mode} ${x}`).toBe(0);
        }
      }
    }
  });

  it('改了选区、轮廓，颜色跟着重新算', () => {
    const list = [box('a', 60, 30, 40, 60, 'blur')];
    // 左边白、右边蓝：只留左边时打码块是浅的，只留右边时是蓝的
    const image = fill((x) => (x < 80 ? [255, 255, 255] : [20, 60, 200]));
    const engine = new AnnotationEngine();
    const layer = new SoftCanvas(W, H);
    engine.setBackdrop({ pixels: rgbaSource(W, H, image), bitmap: null });
    engine.attach(layer as unknown as HTMLCanvasElement, null);
    engine.addAll(list);
    const at = () => layer.px[(60 * W + 79) * 4]!;
    const whole = { x: 0, y: 0, width: W, height: H };
    const half = (x0: number, x1: number): FramePart[] => [{ rect: whole, shape: [{ x: x0, y: 0 }, { x: x1, y: 0 }, { x: x1, y: H }, { x: x0, y: H }] }];
    engine.setClip(whole, half(0, 80));
    expect(at()).toBeGreaterThan(220);
    engine.setClip(whole, half(80, W));
    expect(at()).toBeLessThan(80);
    engine.setClip(whole, [{ rect: { x: 0, y: 0, width: 80, height: H } }]);
    expect(at()).toBeGreaterThan(220);
  });
});

describe('以前存下来的打码', () => {
  it('旧字段不认得也照样盖严，按新样子画', () => {
    // 老版本存在模板里的：带格子大小、没有颜色
    const old = JSON.parse('[{"kind":"mosaicRect","id":"a","rect":{"x":30,"y":30,"width":90,"height":24},"mode":"pixelate","cell":12},{"kind":"mosaic","id":"b","points":[{"x":40,"y":80},{"x":150,"y":84}],"brushSize":20,"mode":"blur","cell":8}]') as Annotation[];
    const now: Annotation[] = [box('a', 30, 30, 90, 24, 'pixelate'), line('b', [[40, 80], [150, 84]], 20, 'blur')];
    const hidden = touchedBy(now);
    const images = variants(page(), hidden);
    const [a, b] = shots(images, old) as [Uint8ClampedArray, Uint8ClampedArray];
    expect(differ(a, b)).toBe(0);
    expect(differ(a, page(), hidden)).toBeGreaterThan(3000);
  });
});
