import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Rect } from '@/views/capture/geometry';

import { composite, SoftCanvas, SoftContext } from './canvas.testkit';
import { AnnotationEngine } from './engine';
import { frostBytes, frostLimit } from './frostLayer';
import { defaultToolOptions, type Annotation, type MaskMode } from './model';
import { bitmapSource, rgbaSource, type PixelSource } from './pixels';

// 「模糊」贴到屏幕上这一层：算好的东西存在哪、存多少、什么时候作废；换选区、挨上别的打码块时不许跳；出了错也盖得严。
// 认版面认得对不对、藏不藏得住在 frost.test.ts。

const platform = vi.hoisted(() => ({ isMac: true }));
vi.mock('@/lib/platform', async (load) => ({
  ...(await load<object>()),
  get isMac() {
    return platform.isMac;
  },
}));

type Rgb = [number, number, number];
type Data = Uint8ClampedArray;
interface Picture {
  w: number;
  h: number;
  data: Data;
}
const blank = (w: number, h: number, color: (x: number, y: number) => Rgb = () => [255, 255, 255]): Picture => {
  const data = new Uint8ClampedArray(w * h * 4).fill(255);
  for (let y = 0; y < h; y += 1) for (let x = 0; x < w; x += 1) data.set(color(x, y), (y * w + x) * 4);
  return { w, h, data };
};
const dice = (seed: number) => () => {
  seed = (Math.imul(seed, 1103515245) + 12345) | 0;
  return ((seed >>> 8) & 0xffff) / 65536;
};
/** 白底上一行行黑的，每行 14 高，隔 `gap` 一行：一竖一横凑的，当字用 */
const write = (p: Picture, gap = 26) => {
  const random = dice(4);
  for (let y = 20; y + 14 < p.h; y += gap)
    for (let x = 12; x + 14 < p.w - 8; x += 14)
      for (let v = 0; v < 12; v += 1) for (let u = 0; u < 11; u += 1) if (v === 0 || v === 11 || u === 5 || (v === 6 && random() < 0.7)) p.data.set([20, 20, 24], ((y + v) * p.w + x + u) * 4);
  return p;
};
const W = 360;
const H = 200;
const text = () => write(blank(W, H));
/** 每一片颜色都不一样，还带纹理：当照片用 */
const photo = (w = W, h = H) => blank(w, h, (x, y) => [120 + 90 * Math.sin(x / 9) + ((x * 7 + y * 13) % 9), 110 + 80 * Math.sin(y / 8) + ((x * 5 + y * 3) % 7), 100 + ((x + y) % 40)]);

const box = (id: string, x: number, y: number, width: number, height: number, mode: MaskMode = 'frost'): Annotation => ({ kind: 'mosaicRect', id, rect: { x, y, width, height }, mode });
const options = (mode: MaskMode, shape: 'rect' | 'brush' = 'rect') => {
  const o = defaultToolOptions();
  o.mosaic = { ...o.mosaic, mode, shape, brushSize: 24 };
  return o;
};

let now = 0;
/** 每问一次时间就过去这么久：大于 0 时一帧里算不完 */
let cost = 0;
let queue: (() => void)[] = [];
/** 建过几张画布 */
let canvases = 0;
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

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  now = 1000;
  cost = 0;
  queue = [];
  canvases = 0;
  platform.isMac = true;
  vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
    constructor(w: number, h: number) {
      super(w, h);
      canvases += 1;
    }
    convertToBlob = () => Promise.resolve(new Blob([this.px.buffer as ArrayBuffer]));
  });
  vi.stubGlobal('document', { documentElement: { dataset: {} } });
  vi.stubGlobal('window', { matchMedia: () => ({ matches: false }) });
  vi.stubGlobal('requestAnimationFrame', (f: () => void) => queue.push(f));
  vi.stubGlobal('cancelAnimationFrame', () => undefined);
  vi.spyOn(performance, 'now').mockImplementation(() => (now += cost));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/**
 * `zoom`：画布缩小多少来看。单测的软件画布一个点一个点地画，一帧帧比的测试时间几乎全花在这上面；缩到一半，算的、换的都不变，画的点
 * 少四分之三。小图本来就是两个像素一格，缩到一半也不会漏看
 */
const make = (p: Picture, { scale = 1, zoom = 1, view = [p.w * zoom, p.h * zoom], source = rgbaSource(p.w, p.h, p.data) }: { scale?: number; zoom?: number; view?: number[]; source?: PixelSource } = {}) => {
  const engine = new AnnotationEngine();
  engine.scale = scale;
  (engine as unknown as { veilSeed: number }).veilSeed = 7;
  engine.setClip({ x: 0, y: 0, width: p.w, height: p.h });
  engine.setBackdrop({ pixels: source, bitmap: null });
  const done = new SoftCanvas(view[0]!, view[1]!);
  const drafting = new SoftCanvas(view[0]!, view[1]!);
  engine.attach(done as unknown as HTMLCanvasElement, drafting as unknown as HTMLCanvasElement);
  if (zoom !== 1) engine.setView({ x: 0, y: 0 }, zoom);
  const under = zoom === 1 ? p.data : blank(p.w * zoom, p.h * zoom, (x, y) => [0, 1, 2].map((k) => p.data[((y / zoom) * p.w + x / zoom) * 4 + k]!) as Rgb).data;
  return { engine, source, done, drafting, shot: () => composite(composite(under, done), drafting) };
};
/** `r` 这一块里两张图最多差多少 */
const apart = (a: Data, b: Data, r: Rect, w = W) => {
  let max = 0;
  for (let y = r.y; y < r.y + r.height; y += 1) for (let x = r.x; x < r.x + r.width; x += 1) for (let k = 0; k < 3; k += 1) max = Math.max(max, Math.abs(a[(y * w + x) * 4 + k]! - b[(y * w + x) * 4 + k]!));
  return max;
};
const whole: Rect = { x: 0, y: 0, width: W, height: H };
/** 缩到一半看的时候，图上的 `r` 在画布的哪儿 */
const half = (r: Rect): Rect => ({ x: r.x / 2, y: r.y / 2, width: r.width / 2, height: r.height / 2 });
/** 一上来就摆成这样、算好了的样子 */
const fresh = (p: Picture, list: Annotation[], clip: Rect = { x: 0, y: 0, width: p.w, height: p.h }, zoom = 1) => {
  const m = make(p, { zoom });
  m.engine.setClip(clip);
  m.engine.addAll(structuredClone(list));
  now += 400;
  settle();
  return m.shot();
};
const exported = async (engine: AnnotationEngine) => new Float32Array((await engine.exportLayer())!.png.buffer);

describe('淡好的框边存着', { timeout: 30_000 }, () => {
  const list = () => [box('a', 30, 30, 90, 40), box('b', 150, 34, 120, 30), box('c', 40, 90, 200, 60)];

  it('没变就直接贴，不再建一张画布；滚动、缩放也不用重做', () => {
    const p = write(blank(W, 900));
    const { engine, done } = make(p, { view: [W, 300] });
    engine.addAll(list().concat(Array.from({ length: 6 }, (_, i) => box(`t${i}`, 60, 200 + i * 100, 220, 40))));
    settle();
    const px = done.px.slice();
    // 每一处先看过一遍
    for (let y = 0; y <= 600; y += 60) {
      engine.setView({ x: 0, y }, 1);
      settle();
    }
    for (const zoom of [0.9, 0.7, 0.5]) {
      engine.setView({ x: 0, y: 0 }, zoom);
      settle();
    }
    canvases = 0;
    for (let y = 0; y <= 600; y += 20) engine.setView({ x: 0, y }, 1);
    for (const zoom of [0.95, 0.83, 0.71, 0.6, 0.52]) engine.setView({ x: 0, y: 0 }, zoom);
    engine.setView({ x: 0, y: 0 }, 1);
    expect(canvases).toBe(0);
    expect(done.px).toEqual(px);
  });

  it('改大小、旁边来了一块又走、换选区、换图、换种子：都和一上来就这样的一样', () => {
    const p = text();
    const m = make(p);
    const same = (name: string, q = p, clip = whole) => {
      now += 400;
      settle();
      expect(apart(m.shot(), fresh(q, m.engine.annotations, clip), whole), name).toBeLessThan(2);
    };
    m.engine.addAll(list());
    same('一开始');
    m.engine.select('a');
    m.engine.beginTransform({ x: 120, y: 70 }, 'se');
    m.engine.updateTransform({ x: 134, y: 78 }, false);
    m.engine.endTransform();
    same('改大小');
    // 贴着 a 的右边
    m.engine.addAll([box('d', 134, 30, 14, 48, 'solid')]);
    same('旁边来了一块');
    m.engine.undo();
    same('又走了');
    m.engine.setClip({ x: 10, y: 5, width: 300, height: 130 });
    same('换选区', p, { x: 10, y: 5, width: 300, height: 130 });
    m.engine.setClip(whole);
    const other = write(blank(W, H), 31);
    m.engine.setBackdrop({ pixels: rgbaSource(W, H, other.data), bitmap: null });
    now += 400;
    settle();
    expect(apart(composite(other.data, m.done), fresh(other, m.engine.annotations), whole), '换图').toBeLessThan(2);
    m.engine.setBackdrop({ pixels: rgbaSource(W, H, p.data), bitmap: null });
    now += 400;
    settle();
    const seven = m.shot();
    (m.engine as unknown as { veilSeed: number }).veilSeed = 8;
    m.engine.renderCommitted();
    settle();
    const r = { x: 40, y: 90, width: 200, height: 60 };
    expect(apart(m.shot(), seven, r), '换种子').toBeGreaterThan(3);
    // 最边上一圈还是没有墨的底色：淡出用的也换成了新种子的
    for (let x = 60; x < 220; x += 1) expect(m.shot()[(90 * W + x) * 4]!, String(x)).toBeGreaterThan(245);
  });

  it('大的一条边一张，中间不占地方；画出来和小的一个样', async () => {
    const p = write(blank(600, 420));
    const m = make(p);
    m.engine.addAll([box('a', 20, 25, 560, 370)]);
    settle();
    const before = frostBytes(m.source);
    m.engine.undo();
    // 同一处涂抹的没有框边，差的就是框边占的
    m.engine.addAll([{ kind: 'mosaic', id: 'a', mode: 'frost', brushSize: 370, points: [{ x: 200, y: 210 }, { x: 400, y: 210 }] }]);
    const bare = make(p);
    bare.engine.addAll(structuredClone(m.engine.annotations));
    settle();
    const edges = before - frostBytes(bare.source);
    expect(edges).toBeGreaterThan(560 * 4 * 2 * 4);
    expect(edges).toBeLessThan(560 * 370 * 4 * 0.3);
  });

  it('删掉的打码块留下的不会越积越多', () => {
    const { engine, source } = make(text(), { zoom: 0.5 });
    const sizes: number[] = [];
    for (let i = 0; i < 100; i += 1) {
      engine.addAll([box(`m${i}`, 20 + (i % 40), 30 + (i % 30), 150, 60)]);
      settle();
      engine.undo();
      if (i === 69 || i === 99) sizes.push(frostBytes(source));
    }
    expect(sizes[1]).toBeLessThan(sizes[0]! * 1.1);
  });
});

describe('一共占多少', { timeout: 60_000 }, () => {
  const long = () => write(blank(120, 6000), 60);

  it('小图、框边、版面、小格、各种缩放的都算在一个上限里，关掉归零', () => {
    const was = frostLimit.bytes;
    // 小格一块 64×64 格、一格 14 字节，整条图 24 块。正用着的那种缩放的不扔
    const blocks = 24 * 64 * 64 * 14;
    try {
      const p = long();
      const list = Array.from({ length: 40 }, (_, i) => box(`m${i}`, 10, 60 + i * 148, 100, 50));
      const roam = () => {
        const m = make(p, { view: [120, 400] });
        m.engine.expectFrost(true);
        m.engine.addAll(structuredClone(list));
        // 最后停在占得少的那种上：别的缩放留下的也得扔
        for (const zoom of [0.06, 0.3, 1, 0.12]) {
          for (let y = 0; y < 6000 - 400 / zoom; y += 400 / zoom) {
            m.engine.setView({ x: 0, y }, zoom);
            settle();
            vi.runAllTimers();
            settle();
          }
        }
        // 最近几遍用过的不扔：停在这里多画几遍
        for (let i = 0; i < 10; i += 1) m.engine.renderCommitted();
        return m;
      };
      frostLimit.bytes = 1e9;
      const all = frostBytes(roam().source);
      expect(all).toBeGreaterThan(blocks + 1_500_000);
      frostLimit.bytes = blocks + 600_000;
      const m = roam();
      expect(frostBytes(m.source)).toBeLessThanOrEqual(frostLimit.bytes);
      // 屏幕上还是对的
      m.engine.setView({ x: 0, y: 1000 }, 1);
      settle();
      for (let y = 97; y < 145; y += 1) for (let x = 10; x < 110; x += 3) expect(m.done.px[(y * 120 + x) * 4 + 3]).toBeGreaterThan(0.999);
      m.engine.expectFrost(false);
      m.engine.reset();
      expect(frostBytes(m.source)).toBe(0);
    } finally {
      frostLimit.bytes = was;
    }
  });
});

describe('不跳', { timeout: 60_000 }, () => {
  /** 两张都是缩到一半看的，`r` 还是图上的 */
  const gap = (a: Data, b: Data, r: Rect, w = W) => apart(a, b, half(r), w / 2);
  /** 一帧一帧画到停，`r` 里相邻两帧最多差多少 */
  const steps = (m: ReturnType<typeof make>, r: Rect) => {
    let last = m.shot();
    let most = 0;
    settle(() => {
      const next = m.shot();
      most = Math.max(most, gap(last, next, r));
      last = next;
    });
    return most;
  };

  /** 照片，`r` 那一块暗得多：垫底的颜色是从四周取的，和这里差得远 */
  const patchy = (r: Rect) => {
    const p = photo();
    for (let y = r.y; y < r.y + r.height; y += 1) for (let x = r.x; x < r.x + r.width; x += 1) for (let k = 0; k < 3; k += 1) p.data[(y * W + x) * 4 + k]! *= 0.3;
    return p;
  };

  it('挨着已有的「模糊」再画一块（框选、涂抹，不管什么样式）：拖着时就缓着变过去，松手一点不变', () => {
    for (const [mode, shape] of [['frost', 'rect'], ['frost', 'brush'], ['solid', 'rect']] as const) {
      const m = make(text(), { zoom: 0.5 });
      m.engine.addAll([box('a', 30, 40, 120, 60)]);
      settle();
      const old = { x: 30, y: 40, width: 118, height: 60 };
      const alone = m.shot();
      // 涂抹的一笔离开半个笔宽，正好挨上
      m.engine.begin('mosaic', { x: shape === 'rect' ? 150 : 163, y: 50 }, options(mode, shape));
      let last = m.shot();
      let most = 0;
      for (let i = 1; i <= 15; i += 1) {
        m.engine.update({ x: 160 + i * 9, y: 55 + i * 3 }, false);
        tick();
        const next = m.shot();
        most = Math.max(most, gap(last, next, old));
        last = next;
      }
      most = Math.max(most, steps(m, old));
      const name = `${mode} ${shape}`;
      // 右边那一条原来淡没了，现在接着旁边，露出墨来
      expect(gap(alone, m.shot(), { x: 144, y: 44, width: 5, height: 52 }), name).toBeGreaterThan(10);
      expect(most, name).toBeLessThan(14);
      const before = m.shot();
      m.engine.end();
      // 涂抹的边是半透明的，两层叠起来和画在一层上差一点点
      expect(gap(before, m.shot(), whole), `${name} 松手`).toBeLessThanOrEqual(shape === 'rect' ? 0 : 2);
      expect(steps(m, whole), `${name} 松手以后`).toBeLessThanOrEqual(1);
      // 删掉：也是缓着淡回去。停着的那几秒不算时间，不然头一帧就走完了
      now += 5000;
      const both = m.shot();
      m.engine.undo();
      expect(gap(both, m.shot(), old), `${name} 撤销当下`).toBeLessThanOrEqual(1);
      expect(steps(m, old), `${name} 撤销`).toBeLessThan(14);
      expect(gap(alone, m.shot(), old), `${name} 撤销以后`).toBeLessThan(2);
    }
  });

  it('隔着一块连成一片：远的那块照片糊得多重也跟着变，松手不跳', () => {
    const p = photo();
    const m = make(p, { scale: 0.5, zoom: 0.5 });
    m.engine.addAll([box('a', 20, 40, 80, 120), box('b', 100, 40, 60, 120)]);
    settle();
    const alone = m.shot();
    const far = { x: 26, y: 46, width: 66, height: 108 };
    m.engine.begin('mosaic', { x: 160, y: 4 }, options('frost'));
    for (let i = 1; i <= 12; i += 1) {
      m.engine.update({ x: 160 + i * 16, y: 4 + i * 16 }, false);
      tick();
    }
    settle();
    expect(gap(alone, m.shot(), far)).toBeGreaterThan(4);
    const before = m.shot();
    m.engine.end();
    settle();
    expect(gap(before, m.shot(), whole)).toBeLessThanOrEqual(1);
  });

  it('隔着一点用纯色盖照片：旁边那块的颜色当时就跟着变，松手不跳', () => {
    const m = make(patchy({ x: 146, y: 20, width: 40, height: 160 }), { zoom: 0.5 });
    m.engine.addAll([box('a', 40, 40, 100, 100)]);
    settle();
    const alone = m.shot();
    const r = { x: 40, y: 40, width: 100, height: 100 };
    // 隔着 14 点，把右边暗的那一条盖住：原来那条暗色会带进旁边的大格里
    m.engine.begin('mosaic', { x: 154, y: 20 }, options('solid'));
    for (let i = 1; i <= 8; i += 1) {
      m.engine.update({ x: 154 + i * 10, y: 20 + i * 20 }, false);
      tick();
    }
    settle();
    expect(gap(alone, m.shot(), r)).toBeGreaterThan(4);
    const before = m.shot();
    m.engine.end();
    settle();
    expect(gap(before, m.shot(), whole)).toBeLessThanOrEqual(1);
  });

  it('离得远的、整个压在底下的：不为它重画已画好的那层', () => {
    const m = make(text());
    m.engine.addAll([box('a', 30, 40, 60, 30)]);
    settle();
    const draws = vi.spyOn(m.engine, 'renderCommitted');
    m.engine.begin('mosaic', { x: 200, y: 100 }, options('frost'));
    for (let i = 1; i <= 8; i += 1) {
      m.engine.update({ x: 210 + i * 8, y: 110 + i * 6 }, false);
      tick();
    }
    expect(draws).not.toHaveBeenCalled();
  });

  it('拖选区的边：按下去那一刻一点不变，之后每帧只变一点，照片也不会先变清楚再糊回去', () => {
    const [w, h] = [380, 300];
    for (const [name, p, scale] of [['字', write(blank(w, h)), 1], ['照片', photo(w, h), 0.5]] as const) {
      const m = make(p, { scale, zoom: 0.5 });
      m.engine.setClip({ x: 20, y: 10, width: 320, height: 280 });
      const r = { x: 40, y: 30, width: 240, height: 240 };
      m.engine.addAll([box('a', r.x, r.y, r.width, r.height)]);
      now += 400;
      settle();
      vi.runAllTimers();
      const start = m.shot();
      let last = start;
      let most = 0;
      cost = 0.4;
      const look = () => {
        const next = m.shot();
        most = Math.max(most, gap(last, next, r, w));
        last = next;
      };
      m.engine.setClip({ x: 20, y: 10, width: 321, height: 280 });
      expect(gap(start, m.shot(), r, w), `${name} 按下去`).toBeLessThanOrEqual(1);
      for (let i = 2; i <= 8; i += 1) {
        m.engine.setClip({ x: 20, y: 10, width: 320 + i, height: 280 });
        tick(8);
        look();
      }
      settle(look);
      cost = 0;
      vi.runAllTimers();
      settle(look);
      expect(most, name).toBeLessThan(6);
      expect(gap(start, last, r, w), `${name} 停下来`).toBeLessThan(6);
    }
  });

  it('换到一半又换：接着现在的样子变，不从头闪', () => {
    const m = make(text(), { zoom: 0.5 });
    m.engine.addAll([box('a', 30, 30, 200, 100)]);
    settle();
    const r = { x: 30, y: 30, width: 200, height: 100 };
    let last = m.shot();
    const start = last;
    let most = 0;
    // 纯色一会儿盖上一会儿拿走，每次都没等换完
    for (let i = 0; i < 12; i += 1) {
      if (i % 2) m.engine.undo();
      else m.engine.addAll([box('s', 60, 60, 40, 30, 'solid')]);
      for (let k = 0; k < 4; k += 1) {
        const next = m.shot();
        // 纯色自己那一片当然一下就变，它碰到的小格也是
        for (const q of [{ ...r, height: 25 }, { x: 110, y: 30, width: 120, height: 100 }]) most = Math.max(most, gap(last, next, q));
        last = next;
        tick();
      }
    }
    settle();
    expect(most).toBeLessThan(8);
    expect(gap(start, m.shot(), r)).toBeLessThan(2);
  });

  it('选区停下来，正好换到一半：接着现在的样子换回去', () => {
    // 右边选区外面是暗的：拖着时用的大一圈的范围看得到它，停下来又看不到了
    const p = patchy({ x: 200, y: 0, width: 160, height: H });
    const clip = { x: 0, y: 0, width: 200, height: H };
    const r = { x: 60, y: 30, width: 140, height: 130 };
    const seen: number[] = [];
    // 算得快慢不一样，停下来的时候换到了不同的地步
    for (const slow of [0.1, 0.15, 0.2, 0.25, 0.3]) {
      const m = make(p, { zoom: 0.5 });
      m.engine.setClip(clip);
      m.engine.addAll([box('a', r.x, r.y, r.width, r.height)]);
      now += 400;
      settle();
      const start = m.shot();
      let last = start;
      let most = 0;
      let far = 0;
      const look = () => {
        const next = m.shot();
        most = Math.max(most, gap(last, next, r));
        far = Math.max(far, gap(start, next, r));
        last = next;
      };
      // 按下去又松开，选区没变
      cost = slow;
      m.engine.setClip(clip);
      look();
      settle(look);
      cost = 0;
      seen.push(far);
      expect(most, String(slow)).toBeLessThan(16);
      expect(gap(start, last, r)).toBeLessThan(2);
    }
    expect(Math.max(...seen)).toBeGreaterThan(30);
  });

  it('放大镜画在前面、「模糊」跨着两带：改了别的打码以后也停得下来，和一上来就这样的一样', () => {
    const p = write(blank(W, 1100));
    const glass: Annotation = { kind: 'magnifier', id: 'g', source: { x: 60, y: 450, width: 80, height: 40 }, center: { x: 270, y: 250 }, radius: 50, color: '#e5484d' };
    const frost = box('a', 40, 440, 200, 160);
    const { engine, source, shot } = make(p, { zoom: 0.5 });
    // 有位图才画得出圆里那一遍
    const bitmap = new SoftCanvas(p.w, p.h).load(p.data);
    engine.setBackdrop({ pixels: source, bitmap: bitmap as unknown as HTMLCanvasElement });
    engine.addAll([glass, frost]);
    settle();
    const list = [glass, frost, box('b', 40, 700, 120, 60, 'solid')];
    engine.addAll([list[2]!]);
    for (let frames = 0; tick(); frames += 1) expect(frames).toBeLessThan(120);
    expect(gap(shot(), fresh(p, list, undefined, 0.5), { x: 0, y: 420, width: W, height: 400 })).toBeLessThanOrEqual(2);
  });

  it('照片上挪过来一块纯色：新的换上来之前，旁边不会整片闪成垫底的颜色', () => {
    const m = make(patchy({ x: 45, y: 45, width: 45, height: 110 }), { zoom: 0.5 });
    m.engine.addAll([box('a', 30, 30, 200, 140)]);
    settle();
    let last = m.shot();
    let most = 0;
    m.engine.addAll([box('s', 100, 80, 40, 30, 'solid')]);
    const look = () => {
      const next = m.shot();
      most = Math.max(most, gap(last, next, { x: 50, y: 50, width: 34, height: 100 }));
      last = next;
    };
    look();
    settle(look);
    expect(most).toBeLessThan(4);
  });
});

describe('导出', { timeout: 60_000 }, () => {
  it('大块照片带字：没在屏幕上看过就导出，和看过以后导出一样，框边上的墨也淡没了', async () => {
    // 上半截是照片，下半截是字；短边 400 点以上，导出要的是糊得更重的那两级
    const [w, h] = [450, 450];
    const p = write(blank(w, h));
    p.data.set(photo(w, 150).data);
    const r = { x: 20, y: 10, width: 415, height: 430 };
    const list = [box('a', r.x, r.y, r.width, r.height)];
    const cold = make(p);
    cold.engine.attach(null, null);
    cold.engine.addAll(structuredClone(list));
    const a = await exported(cold.engine);
    const warm = make(p);
    warm.engine.addAll(structuredClone(list));
    settle();
    expect(await exported(warm.engine)).toEqual(a);
    const wide = warm.engine.contentBounds()!.width;
    // 字从框外面穿进来：里面看得出有墨，最左边一列淡没了
    const darkest = (x: number) => Math.min(...Array.from({ length: 240 }, (_, i) => a[((180 + i) * wide + x) * 4]!));
    expect(darkest(20)).toBeLessThan(235);
    expect(darkest(0)).toBeGreaterThan(242);
    // 屏幕上也是这样
    let most = 0;
    for (let y = 0; y < r.height; y += 3) for (let x = 0; x < r.width; x += 3) most = Math.max(most, Math.abs(warm.done.px[((y + r.y) * w + x + r.x) * 4]! - a[(y * wide + x) * 4]!));
    expect(most).toBeLessThan(1);
  });
});

describe('出了错也盖得严', { timeout: 60_000 }, () => {
  const MODES: MaskMode[] = ['frost', 'blur', 'pixelate', 'solid'];
  const breakers: Record<string, (m: ReturnType<typeof make>) => void> = {
    建像素抛错: () => vi.spyOn(SoftContext.prototype, 'createImageData').mockImplementation(() => { throw new RangeError('Out of memory'); }),
    读一片像素抛错: (m) => void vi.spyOn(m.source, 'pixels').mockImplementation(() => { throw new RangeError('Out of memory'); }),
    看四周颜色抛错: (m) => void vi.spyOn(m.source, 'samplePatches').mockImplementation(() => { throw new RangeError('Out of memory'); }),
    全都抛错: (m) => {
      vi.spyOn(SoftContext.prototype, 'createImageData').mockImplementation(() => { throw new RangeError('Out of memory'); });
      vi.spyOn(m.source, 'pixels').mockImplementation(() => { throw new RangeError('Out of memory'); });
      vi.spyOn(m.source, 'samplePatches').mockImplementation(() => { throw new RangeError('Out of memory'); });
    },
  };
  for (const [name, spoil] of Object.entries(breakers)) {
    it(`${name}：屏幕上每一块、导出的都不露原图，后面几块照样画，也停得下来`, async () => {
      for (const p of [text(), photo()]) {
        const m = make(p);
        spoil(m);
        const list = MODES.flatMap((mode, i): Annotation[] => [box(`r${i}`, 10 + i * 86, 20, 70, 60, mode), { kind: 'mosaic', id: `b${i}`, mode, brushSize: 30, points: [{ x: 30 + i * 86, y: 120 }, { x: 60 + i * 86, y: 160 }] }]);
        const solid = (alpha: (x: number, y: number) => number, when: string) => {
          for (let i = 0; i < MODES.length; i += 1) {
            for (let y = 20; y < 80; y += 1) for (let x = 10 + i * 86; x < 80 + i * 86; x += 1) expect(alpha(x, y), `${when} ${MODES[i]} ${x},${y}`).toBeGreaterThan(0.995);
            for (let t = 0; t <= 1; t += 0.05) expect(alpha(Math.round(30 + i * 86 + 30 * t), Math.round(120 + 40 * t)), `${when} 涂抹 ${MODES[i]}`).toBeGreaterThan(0.995);
          }
        };
        const screen = (x: number, y: number) => m.done.px[(y * W + x) * 4 + 3]!;
        m.engine.addAll(list);
        solid(screen, '当场');
        settle();
        solid(screen, '停下来');
        const b = m.engine.contentBounds()!;
        const out = await exported(m.engine);
        solid((x, y) => out[((y - b.y) * b.width + x - b.x) * 4 + 3]!, '导出');
        vi.restoreAllMocks();
        vi.spyOn(performance, 'now').mockImplementation(() => (now += cost));
      }
    });
  }
});

describe('画到一半抛出去了', () => {
  it('这一块也已经盖严了', () => {
    for (const mode of ['frost', 'blur', 'pixelate', 'solid'] as const) {
      const m = make(photo());
      vi.spyOn(SoftContext.prototype, 'drawImage').mockImplementation(() => {
        throw new Error('贴不上去');
      });
      try {
        m.engine.addAll([box('a', 30, 30, 200, 100, mode)]);
      } catch {
        // 就是要看它抛出去以后
      }
      for (let y = 30; y < 130; y += 3) for (let x = 30; x < 230; x += 3) expect(m.done.px[(y * W + x) * 4 + 3], `${mode} ${x},${y}`).toBeGreaterThan(0.999);
      vi.mocked(SoftContext.prototype.drawImage).mockRestore();
    }
  });
});

describe('垫底的颜色', { timeout: 30_000 }, () => {
  it('一屏三百块也各取一次色，再画一遍不用重新取', () => {
    const m = make(blank(W, 600));
    const looks = vi.spyOn(m.source, 'samplePatches');
    // 隔开：挨着的算一片，一起取
    m.engine.addAll(Array.from({ length: 300 }, (_, i) => box(`m${i}`, 6 + (i % 15) * 23, 6 + Math.floor(i / 15) * 23, 6, 6, 'blur')));
    expect(looks).toHaveBeenCalledTimes(300);
    m.engine.renderCommitted();
    expect(looks).toHaveBeenCalledTimes(300);
  });
});

describe('从位图里取像素', () => {
  it('Mac 上只有显卡放不下的大图（一边超过 16384）才打"常要读回"的标记，Windows 上都打', () => {
    const flags: (boolean | undefined)[] = [];
    vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
      getContext(...a: unknown[]) {
        flags.push((a[1] as { willReadFrequently?: boolean } | undefined)?.willReadFrequently);
        const c = super.getContext() as SoftContext & { getImageData?: unknown };
        c.getImageData = (_x: number, _y: number, w: number, h: number) => ({ data: new Uint8ClampedArray(w * h * 4) });
        return c;
      }
    });
    vi.spyOn(SoftContext.prototype, 'drawImage').mockImplementation(() => undefined);
    const used = (width: number, height: number) => {
      const s = bitmapSource({ width, height } as ImageBitmap);
      flags.length = 0;
      s.samplePatches([{ x: 0, y: 0, width: 9, height: 9 }], 5);
      s.pixels({ x: 0, y: 0, width: 8, height: 8 });
      return flags.join();
    };
    expect(used(1080, 16384)).toBe('false,false');
    expect(used(1080, 16385)).toBe('true,true');
    expect(used(20000, 900)).toBe('true,true');
    platform.isMac = false;
    expect(used(1080, 900)).toBe('true,true');
  });
});
