import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Rect } from '@/views/capture/geometry';

import { composite, SoftCanvas } from './canvas.testkit';
import { AnnotationEngine } from './engine';
import { FADE_MS, MaskFades, mixPaint, sampleField, type Field, type Paint } from './maskFade';
import { defaultToolOptions, type Annotation, type MaskMode } from './model';
import { rgbaSource } from './pixels';

// 拖着画、拖大小、挪位置时打码不许跳：花纹固定在图上，换颜色缓着走，导出的永远是终点的颜色。

const W = 240;
const H = 120;
type Rgb = [number, number, number];
type Data = Uint8ClampedArray;
const fill = (color: (x: number, y: number) => Rgb) => {
  const data = new Uint8ClampedArray(W * H * 4).fill(255);
  for (let y = 0; y < H; y += 1) for (let x = 0; x < W; x += 1) data.set(color(x, y), (y * W + x) * 4);
  return data;
};
const white = () => fill(() => [255, 255, 255]);
/** 左边白、右边深 */
const halves = () => fill((x) => (x < 120 ? [255, 255, 255] : [27, 29, 34]));
const photo = () => fill((x, y) => [(x * 200) / W + ((x * 7 + y * 13) % 40), (y * 180) / H + ((x * 5 + y * 3) % 50), 120 + ((x * y) % 60)]);

const box = (id: string, x: number, y: number, width: number, height: number, mode: MaskMode): Annotation => ({ kind: 'mosaicRect', id, rect: { x, y, width, height }, mode });
/** 会跟着四周换颜色的样式。「模糊」不看四周、没有颜色要换，走的也不是这一套（见 frostLayer.ts），单测在 frost.test.ts */
const MODES: MaskMode[] = ['pixelate', 'blur'];

describe('缓着走', () => {
  const own: Rect = { x: 0, y: 0, width: 40, height: 20 };
  const flat = (v: number): Paint => ({ base: [v, v, v], field: null, lifts: [0, 0], round: [1, 1, 1, 1] });
  /** 从白走到黑：每隔 `gap` 毫秒画一帧，返回每一帧的颜色 */
  const walk = (gap: number) => {
    const fades = new MaskFades(() => false);
    fades.begin(0);
    fades.step('a', flat(255), own);
    const out: { at: number; v: number }[] = [];
    // 停了很久才换：等的那段时间不算
    for (let now = 5000; ; now += gap) {
      fades.begin(now);
      out.push({ at: now - 5000, v: fades.step('a', flat(0), own).base[0] });
      if (!fades.moving) return out;
    }
  };

  it('按真实时间走，60Hz 和 165Hz 一样快，走完就停', () => {
    for (const hz of [30, 60, 120, 165]) {
      const frames = walk(1000 / hz);
      expect(frames[0]!.v).toBe(255);
      for (const f of frames) expect(f.v).toBeCloseTo(255 * Math.max(0, 1 - f.at / FADE_MS), 3);
      expect(frames[frames.length - 1]!.v).toBe(0);
      // 最后一帧正好是头一个到点的
      expect(frames[frames.length - 1]!.at - 1000 / hz).toBeLessThan(FADE_MS);
    }
  });

  it('目标每帧都在换：每帧只挪一小步，停下以后照样按时走到', () => {
    const fades = new MaskFades(() => false);
    fades.begin(0);
    let last = fades.step('a', flat(200), own).base[0];
    let now = 0;
    for (let i = 0; i < 60; i += 1) {
      fades.begin((now += 16));
      const v = fades.step('a', flat(i % 2 ? 200 : 20), own).base[0];
      expect(Math.abs(v - last)).toBeLessThan(18);
      last = v;
    }
    const stopped = now;
    do {
      fades.begin((now += 16));
      last = fades.step('a', flat(200), own).base[0];
    } while (fades.moving);
    expect(last).toBe(200);
    expect(now - stopped).toBeLessThanOrEqual(FADE_MS + 16);
  });

  it('系统要求减少动画、头一次画、看不出来的小变化：直接到位', () => {
    const calm = new MaskFades(() => true);
    calm.begin(0);
    calm.step('a', flat(255), own);
    calm.begin(16);
    expect(calm.step('a', flat(0), own).base[0]).toBe(0);
    expect(calm.moving).toBe(false);
    const fades = new MaskFades(() => false);
    fades.begin(0);
    expect(fades.step('a', flat(9), own).base[0]).toBe(9);
    fades.begin(16);
    const near: Paint = { ...flat(9), lifts: [0.0005, 0] };
    expect(fades.step('a', near, own)).toBe(near);
    expect(fades.moving).toBe(false);
  });

  it('平底和照片之间也是一点点过渡，半路上的颜色都在两头之间', () => {
    const field: Field = { x: -5, y: -5, mx: 10, my: 10, w: 6, h: 4, data: new Float32Array(6 * 4 * 3).map((_, i) => 40 + i) };
    const image: Paint = { base: [60, 60, 60], field, lifts: [0, 0], round: [0, 0, 0, 0] };
    const out = new Float32Array(3);
    const end = new Float32Array(3);
    for (const t of [0, 0.25, 0.9]) {
      for (const [a, b, w] of [[flat(255), image, t], [image, flat(255), 1 - t]] as const) {
        const half = mixPaint(a, b, t, own);
        for (const [x, y] of [[0, 0], [20, 10], [39, 19]] as const) {
          sampleField(half.field!, x, y, out, 0);
          sampleField(field, x, y, end, 0);
          expect(out[0]).toBeCloseTo(255 + (end[0]! - 255) * w, 1);
        }
      }
    }
  });

  it('角：变直当场变，变圆慢慢变', () => {
    const square: Paint = { ...flat(9), round: [0, 1, 1, 1] };
    expect(mixPaint(flat(9), square, 0, own).round).toEqual([0, 1, 1, 1]);
    expect(mixPaint(square, flat(9), 0.25, own).round).toEqual([0.25, 1, 1, 1]);
  });
});

describe('真引擎拖着画', { timeout: 20_000 }, () => {
  let now = 0;
  let queue: (() => void)[] = [];
  /** 过一帧。返回有没有东西要画 */
  const tick = (ms = 16) => {
    now += ms;
    const run = queue;
    queue = [];
    run.forEach((f) => f());
    return run.length > 0;
  };

  beforeEach(() => {
    now = 1000;
    queue = [];
    // 导出要的那一下：把像素原样交出来，好和别的比
    vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
      convertToBlob = () => Promise.resolve(new Blob([this.px.buffer as ArrayBuffer]));
    });
    vi.stubGlobal('document', { documentElement: { dataset: {} } });
    vi.stubGlobal('window', { matchMedia: () => ({ matches: false }) });
    vi.stubGlobal('requestAnimationFrame', (f: () => void) => queue.push(f));
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    vi.spyOn(performance, 'now').mockImplementation(() => now);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const make = (image: Data, scale = 1) => {
    const engine = new AnnotationEngine();
    engine.scale = scale;
    engine.setClip({ x: 0, y: 0, width: W, height: H });
    engine.setBackdrop({ pixels: rgbaSource(W, H, image), bitmap: null });
    const done = new SoftCanvas(W, H);
    const drafting = new SoftCanvas(W, H);
    engine.attach(done as unknown as HTMLCanvasElement, drafting as unknown as HTMLCanvasElement);
    return { engine, done, drafting, shot: () => composite(composite(image, done), drafting) };
  };
  const options = (mode: MaskMode, shape: 'rect' | 'brush' = 'rect') => {
    const o = defaultToolOptions();
    o.mosaic = { ...o.mosaic, mode, shape, brushSize: 24 };
    return o;
  };
  /** 这一块里两张图最多差多少 */
  const apart = (a: Data, b: Data, r: Rect) => {
    let max = 0;
    for (let y = r.y; y < r.y + r.height; y += 1) for (let x = r.x; x < r.x + r.width; x += 1) for (let k = 0; k < 3; k += 1) max = Math.max(max, Math.abs(a[(y * W + x) * 4 + k]! - b[(y * W + x) * 4 + k]!));
    return max;
  };

  it('同一种底色上，已经露出来的格子一格都不变：画新的、改大小、挪位置，松手也不变', () => {
    for (const scale of [1, 1.5]) {
      const { engine, shot } = make(white(), scale);
      engine.begin('mosaic', { x: 20, y: 15 }, options('pixelate'));
      let last: Data | null = null;
      let was: Rect = { x: 0, y: 0, width: 0, height: 0 };
      for (let i = 0; i < 40; i += 1) {
        engine.update({ x: 60 + i * 3, y: 45 + i }, false);
        tick();
        const next = shot();
        // 去掉圆角那一圈
        if (last) expect(apart(last, next, { x: 30, y: 25, width: was.width - 20, height: was.height - 20 }), `第 ${i} 帧`).toBe(0);
        last = next;
        was = { x: 20, y: 15, width: 40 + i * 3, height: 30 + i };
      }
      engine.end();
      expect(apart(last!, shot(), { x: 0, y: 0, width: W, height: H })).toBe(0);
      expect(tick()).toBe(false);

      // 挪一下、拖大一点：还盖着的地方一样
      engine.select(engine.annotations[0]!.id);
      engine.beginTransform({ x: 40, y: 40 }, 'move');
      engine.updateTransform({ x: 47, y: 45 }, false);
      tick();
      expect(apart(last!, shot(), { x: 40, y: 35, width: 100, height: 30 })).toBe(0);
      engine.endTransform();
      engine.beginTransform({ x: 184, y: 89 }, 'se');
      engine.updateTransform({ x: 201, y: 101 }, false);
      tick();
      expect(apart(last!, shot(), { x: 40, y: 35, width: 100, height: 30 })).toBe(0);
    }
  });

  it('框选的、涂抹的，不管先画后画，用的是同一张网', () => {
    const { engine, shot } = make(white());
    engine.addAll([box('a', 20, 40, 180, 40, 'pixelate')]);
    const boxed = shot();
    engine.undo();
    engine.addAll([{ kind: 'mosaic', id: 'other', mode: 'pixelate', brushSize: 40, points: [{ x: 20, y: 60 }, { x: 200, y: 60 }] }]);
    expect(apart(boxed, shot(), { x: 30, y: 46, width: 160, height: 28 })).toBe(0);
    const levels = new Set(Array.from({ length: 160 }, (_, i) => boxed[(60 * W + 30 + i) * 4]));
    expect(levels.size).toBeGreaterThan(1);
  });

  it('扫过另一种底色：每帧只变一点；半路上导出就是终点的颜色；走完就不再画', async () => {
    for (const mode of MODES) {
      const { engine, done, shot } = make(halves());
      engine.addAll([box('a', 10, 40, 80, 40, mode)]);
      engine.select('a');
      engine.beginTransform({ x: 20, y: 50 }, 'move');
      const start = shot();
      engine.updateTransform({ x: 150, y: 50 }, false);
      tick();
      // 换到深色底上了，头一帧还是原来的颜色
      const inner = { x: 150, y: 50, width: 60, height: 20 };
      expect(shot()[(60 * W + 170) * 4]).toBeGreaterThan(220);
      const layer = async () => {
        const out = await engine.exportLayer();
        return new Float32Array(out!.png.buffer);
      };
      const half = await layer();
      let last = shot();
      let frames = 0;
      let most = 0;
      while (tick()) {
        const next = shot();
        most = Math.max(most, apart(last, next, inner));
        last = next;
        frames += 1;
      }
      expect(most).toBeLessThan((230 * 16) / FADE_MS + 4);
      expect(frames).toBe(Math.ceil(FADE_MS / 16));
      expect(last[(60 * W + 170) * 4]).toBeLessThan(80);
      expect(await layer()).toEqual(half);
      // 屏幕走完的样子就是导出的样子
      const x0 = engine.contentBounds()!;
      for (const [x, y] of [[170, 60], [200, 45]] as const) expect(done.px[(y * W + x) * 4]).toBeCloseTo(half[((y - x0.y) * x0.width + x - x0.x) * 4]!, 3);
      expect(start).not.toEqual(last);
    }
  });

  it('旧的一块挨上正在画的，当时就缓着跟过去；松手、丢掉草稿都不跳', () => {
    for (const mode of MODES) for (const drop of [false, true]) {
      const { engine, shot } = make(photo());
      engine.addAll([box('old', 20, 30, 70, 50, mode)]);
      const old = { x: 22, y: 32, width: 64, height: 46 };
      const alone = shot();
      engine.begin('mosaic', { x: 220, y: 110 }, options(mode));
      let last = shot();
      const step = () => {
        const next = shot();
        expect(apart(last, next, old)).toBeLessThan(16);
        last = next;
      };
      for (let i = 0; i <= 26; i += 1) {
        engine.update({ x: 220 - i * 5, y: 110 - i * 3 }, false);
        tick();
        step();
      }
      while (tick()) step();
      // 没松手，旧的那块已经换好了
      expect(apart(alone, last, old)).toBeGreaterThan(5);
      if (drop) engine.cancelDraft();
      else engine.end();
      step();
      while (tick()) step();
      if (drop) expect(apart(alone, last, old)).toBe(0);
    }
  });

  it('半路上的每一帧也都盖严：底下全换掉，画出来一样', () => {
    const frames = (image: Data, mode: MaskMode) => {
      const { engine, shot } = make(image);
      (engine as unknown as { veilSeed: number }).veilSeed = 7;
      engine.addAll([box('a', 20, 30, 80, 40, mode)]);
      engine.addAll([box('b', 102, 40, 90, 50, mode)]);
      const out = [shot()];
      for (let i = 0; i < 6; i += 1) {
        tick();
        out.push(shot());
      }
      engine.undo();
      return out;
    };
    const hidden = (x: number, y: number) => (x >= 20 && x < 100 && y >= 30 && y < 70) || (x >= 102 && x < 192 && y >= 40 && y < 90);
    // 头一帧之前只有 a 的时候，b 底下的还露着，不该换；所以只换 a 底下、b 里离 a 远的那截
    const where = (x: number, y: number) => hidden(x, y) && (x < 100 || x > 120);
    for (const mode of MODES) for (const image of [halves(), photo()]) {
      const swapped = image.slice();
      for (let y = 0; y < H; y += 1) for (let x = 0; x < W; x += 1) if (where(x, y)) swapped.set([(x * 31) % 256, (y * 57) % 256, (x * y) % 256], (y * W + x) * 4);
      const a = frames(image, mode);
      const b = frames(swapped, mode);
      a.forEach((shot, i) => expect(apart(shot, b[i]!, { x: 0, y: 0, width: W, height: H }), `${mode} 第 ${i} 帧`).toBe(0));
    }
  });

  it('颜色还没走完就误触了一下别的工具：照样走完，不停在半路', () => {
    for (const cancel of [false, true]) {
      const { engine, shot } = make(halves());
      engine.addAll([box('a', 10, 40, 80, 40, 'blur')]);
      engine.select('a');
      engine.beginTransform({ x: 20, y: 50 }, 'move');
      engine.updateTransform({ x: 150, y: 50 }, false);
      tick();
      tick();
      engine.endTransform();
      engine.begin('arrow', { x: 5, y: 5 }, options('blur'));
      engine.update({ x: 6, y: 5 }, false);
      if (cancel) engine.cancelDraft();
      else engine.end();
      while (tick());
      const last = shot();
      engine.renderCommitted();
      expect(last[(60 * W + 170) * 4]).toBeLessThan(80);
      expect(shot()).toEqual(last);
    }
  });

  it('撤销：退回去的那块直接是该有的颜色，不带着原来的颜色闪一下', () => {
    const { engine, shot } = make(halves());
    engine.addAll([box('a', 10, 40, 80, 40, 'blur')]);
    const before = shot();
    engine.select('a');
    engine.beginTransform({ x: 20, y: 50 }, 'move');
    engine.updateTransform({ x: 150, y: 50 }, false);
    while (tick());
    engine.endTransform();
    engine.undo();
    expect(shot()).toEqual(before);
    expect(tick()).toBe(false);
  });
});
