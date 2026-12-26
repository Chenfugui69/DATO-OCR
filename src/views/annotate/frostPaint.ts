// 「模糊」的第三步：照版面重画一张假的，再真的模糊（前两步、能从盖住的地方拿什么，见 frost.ts 开头）。
//
// 长条里的墨是随机数铺的，和真的字没有关系；照片每一大格只留一个取整过的颜色。

import { alike, chan, CHUNK, far, photosOf, UNIT, type Cells, type Layout, type Line } from './frost';

/** 小图上一小格占几个像素：一个像素 2 点，放大时不会有棱 */
export const PER = 2;
/** 字糊得多重：高斯的标准差（点） */
const SIGMA = 6;
/**
 * 底色、照片的边糊得轻：框常常画在气泡里面，离气泡的边只有几点，一样重的话会把外面的颜色带进来，框边上多出一圈淡淡的线。
 * 照片里面本来就是平滑的一片，不靠这个
 */
const SIGMA_BASE = 3;
/** 长条里墨的平均浓度 */
const INK = 0.27;
/** 照片一大格多大（小格数）；看色彩用的再大一点：格子越少，照片上的车牌越难推 */
const BIG = 8;
const BIG_HUE = 1.5;
/**
 * 打码块的短边超过这么多（点），照片就糊得更重，每翻一倍重一级（大格翻一倍）。脸占满一块时，块越大脸越大，糊不够就还
 * 认得出。近拍的车牌、海报上的号码占满一块时也一样：一个字占到五格以上，眯着眼就读得出来。照片本身没这么大的不用加重：里面的脸
 * 只会更小
 */
export const FACE = 120;
/** 每一大格的亮度取整到几级 */
const STEP = 18;
/**
 * 每一大格的色彩（两个色差离灰有多远）取整到这几档。淡的分得细，不然青灰、暖灰全成了死灰；浓的分得粗，越浓的地方压着的白字
 * 多一点少一点差得也越多。最大的那种大格（见 `FACE`）格子少，漏得也少，中间各加一档：选区挪一点，边上那几格就不会一下子换个颜色
 */
const TINTS = [0, 8, 20, 38, 60, 86, 115];
const TINTS_FINE = TINTS.flatMap((v, i) => (i ? [(TINTS[i - 1]! + v) / 2, v] : [v]));
/**
 * 可是一片平平的天正好落在两档中间的话，一格深一格浅，整片还偏一个颜色。这么大一片（`WIDE`）里反差大的小格不到 `CLEAR` 的，没有
 * 字好藏：改成从这一片的平均量起，平均的按 `HUE` 级一档取整
 */
const HUE = 4;
const CLEAR = 0.02;
/**
 * 暗的地方色彩再浓一点，全黑的多浓四成，亮度到 `BRIGHT` 就不加：一大格平均下来，一块块的红全摊淡了，暗处的颜色又不显，远看认不
 * 出是红的。肤色是亮的，不能跟着变红。只看画出来的亮度，不多带出什么
 */
const VIVID = 0.4;
const BRIGHT = 140;
/** 每一大格里最暗、最亮的各去掉多少再平均 */
const TRIM = 0.1;
/** 算亮度时，里面反差有这么大的小格只算一半：压在照片上的字、车牌都是这种，这样写了什么就不怎么看得出来 */
const FLAT = 36;
/**
 * 可是纹理密的照片（亮红色的战衣）也全是反差大的小格，这么一算整张都黑了。所以再按这么大一片（小格数，256 点）的真实平均
 * 亮度提回来：一大片的平均不怎么跟着压在上面的字变。每个小格最多比它那一大格亮、暗 `CAP`，提多少按 `LIFT` 倍一档取整。
 *
 * 先取整再提亮：反过来的话，字引起的一点点差别也跟着放大。一片的分界对着长图两带的接缝，两带各算各的时上下也都多看这么
 * 多（frostLayer.ts 的 `AROUND`），接缝两边提的才一样
 */
export const WIDE = 64;
const CAP = 60;
const LIFT = 1.2;
/** 每做这么多行、这么多格停一下 */
const REST = 16;
const REST_CELLS = 8192;

export interface Picture {
  w: number;
  h: number;
  data: Uint8ClampedArray;
  /** 没有墨的样子，只有和 `data` 不一样的地方才有，别处是透明的：打码块的边上用它把墨迹淡出去。没有字就是 null */
  bare: Uint8ClampedArray | null;
}
type Planes = readonly [Float32Array, Float32Array, Float32Array];
/** 放大一倍那一步也会糊一点，这里少糊一点。返回按小格算的标准差 */
const pre = (sigma: number) => Math.sqrt((sigma / UNIT) ** 2 - 0.1875);

/**
 * 只画 `from`–`to` 这几行小格（从整张图的顶上算，可以多出一两行），出来的小图宽 cols·PER、高 (to−from)·PER。
 * `level`：照片糊得重几级，见 `FACE`。`covered`：哪些小格被别的打码盖着（见 veil.ts 的 coveredIn），那里透明，由外面垫底
 */
export function* paintSteps(s: Cells, L: Layout, seed: number, from: number, to: number, level = 0, covered: Uint8Array | null = null): Generator<void, Picture> {
  const { cols } = L;
  const reach = Math.ceil(pre(SIGMA) * 3) + 1;
  const r0 = Math.max(0, from - s.top - reach);
  const r1 = Math.min(L.rows, to - s.top + reach);
  const rows = r1 - r0;
  const size = cols * rows;
  const buf: Planes = [new Float32Array(size), new Float32Array(size), new Float32Array(size)];
  let whole = true;
  for (let i = 0, o = r0 * cols; i < size; i += 1, o += 1) {
    if (L.kind[o] === 0) whole = false;
    if (L.kind[o] !== 1) continue;
    const p = L.paper[o]!;
    buf[0][i] = p & 255;
    buf[1][i] = (p >>> 8) & 255;
    buf[2][i] = (p >>> 16) & 255;
  }
  yield;
  if (L.photo) {
    const parts = yield* photosOf(L.kind, cols);
    const boxes = parts.map((p) => boxOf(p, cols));
    for (const [k, part] of parts.entries()) yield* paintPhoto(s, part, buf, r0, r1, level, shortOf(boxes, k), null);
    yield;
    trimPanels(s, L, buf, r0);
    for (const part of yield* photosOf(L.kind, cols, 3)) yield* paintPhoto(L.tint ? { ...s, a: L.tint, e: L.tint, m: L.tint } : s, part, buf, r0, r1, level, shortOf([boxOf(part, cols)], 0), L.paper[part[0]!]!);
    yield* meltEdges(L, buf, r0);
  }
  // 被盖住的格有多实：紧挨着看得到的那一两格是实的（颜色只从看得到的格化过来），再往里就透明了。别的打码的边常常落在一格
  // 中间，这里不够实的话，露出来的半格会透出垫底的颜色，深色照片上是一圈亮边
  let show: Float32Array | null = null;
  // 看不到的格不许带进来：只在看得到的格之间平均
  const soften = function* (planes: readonly Float32Array[], sigma: number, none: number): Generator<void, void> {
    let weight: Float32Array | null = null;
    if (!whole) {
      weight = new Float32Array(size);
      for (let i = 0, o = r0 * cols; i < size; i += 1, o += 1) if (L.kind[o]) weight[i] = 1;
      yield* blur(weight, cols, rows, sigma);
      if (covered && !show) {
        show = new Float32Array(size).fill(255);
        for (let i = 0, o = r0 * cols; i < size; i += 1, o += 1) if (covered[o]) show[i] = 255 * Math.min(1, weight[i]! * 40);
      }
    }
    for (const b of planes) {
      yield* blur(b, cols, rows, sigma);
      if (weight) for (let i = 0; i < size; i += 1) b[i] = weight[i]! > 1e-4 ? b[i]! / weight[i]! : none;
    }
  };
  yield* soften(buf, pre(SIGMA_BASE), 230);
  const enlarged = () => enlarge(buf, show, cols, rows, from - s.top - r0, to - from);
  if (!L.lines.length) return { ...(yield* enlarged()), bare: null };
  const bare = level ? null : (yield* enlarged()).data;
  const ink = yield* paintLines(s, L, seed, r0, rows);
  yield;
  yield* soften(ink, pre(SIGMA), 0);
  const [alpha] = ink;
  for (let k = 0; k < 3; k += 1) {
    const b = buf[k as 0]!;
    const c = ink[(k + 1) as 1]!;
    for (let i = 0; i < size; i += 1) b[i] = b[i]! * (1 - alpha[i]!) + c[i]!;
  }
  yield;
  const out = yield* enlarged();
  if (!bare) return { ...out, bare };
  yield;
  for (let o = 0; o < bare.length; o += 4) if (bare[o] === out.data[o] && bare[o + 1] === out.data[o + 1] && bare[o + 2] === out.data[o + 2]) bare[o + 3] = 0;
  return { ...out, bare };
}

const boxOf = (part: Int32Array, cols: number) => {
  let [r0, r1, c0, c1] = [Infinity, 0, Infinity, 0];
  for (const i of part) {
    const r = Math.floor(i / cols);
    const c = i - r * cols;
    if (r < r0) r0 = r;
    if (r >= r1) r1 = r + 1;
    if (c < c0) c0 = c;
    if (c >= c1) c1 = c + 1;
  }
  return { r0, r1, c0, c1 };
};
/** 左右挨着、差不多一样高的几块算一块（一个字一个字分开的大号码） */
function shortOf(boxes: readonly ReturnType<typeof boxOf>[], k: number): number {
  const b = { ...boxes[k]! };
  const tall = b.r1 - b.r0;
  for (let grown = true; grown; ) {
    grown = false;
    for (const o of boxes) {
      if (o.c0 >= b.c0 && o.c1 <= b.c1) continue;
      const over = Math.min(o.r1, b.r1) - Math.max(o.r0, b.r0);
      if (over < tall * 0.6 || o.r1 - o.r0 < tall * 0.6 || o.r1 - o.r0 > tall * 1.6 || Math.max(o.c0 - b.c1, b.c0 - o.c1) > tall) continue;
      b.c0 = Math.min(b.c0, o.c0);
      b.c1 = Math.max(b.c1, o.c1);
      grown = true;
    }
  }
  return Math.min(tall, b.c1 - b.c0);
}

/**
 * 照片的一块：每一大格取一个颜色再取整，大格之间平滑过渡。大格的分界固定在图上。亮度、两个色差（挪到 0–255 里，灰是 128）各算各的。
 * `base`：图表的底色，从它量起，化到边上正好是它
 */
function* paintPhoto(s: Cells, part: Int32Array, buf: Planes, r0: number, r1: number, level: number, side: number, base: number | null): Generator<void, void> {
  const { cols } = s;
  let low = Infinity;
  let high = 0;
  let near = Infinity;
  let end = 0;
  for (const i of part) {
    const r = Math.floor(i / cols);
    const c = i - r * cols;
    if (r < low) low = r;
    if (r > high) high = r;
    if (c < near) near = c;
    if (c > end) end = c;
  }
  // 这一段用不到的
  if (high < r0 || low >= r1) return;
  // 长图的一带只看得到照片的一截。看得到的那截也得够高，照样算到最重那一级，不然最后一带只剩窄窄一条时会比上面一带少糊一级，
  // 接缝处就是一道横线（见 frostLayer.ts 的 `AROUND`）
  const short = side * UNIT;
  const big = BIG << Math.min(level, Math.max(0, Math.ceil(Math.log2(short / FACE))));
  const wide = Math.round(big * BIG_HUE);
  const y = yield* coarse(s, part, r0, r1, big, true, base, (r, g, b) => 0.299 * r + 0.587 * g + 0.114 * b);
  yield;
  const u = yield* coarse(s, part, r0, r1, wide, false, base, (r, g, b) => (0.886 * b - 0.299 * r - 0.587 * g) / 1.772 + 128);
  yield;
  const v = yield* coarse(s, part, r0, r1, wide, false, base, (r, g, b) => (0.701 * r - 0.587 * g - 0.114 * b) / 1.402 + 128);
  yield;
  for (const i of part) {
    const o = i - r0 * cols;
    if (o < 0 || o >= y.length) continue;
    const vivid = base === null ? 1 + VIVID * Math.max(0, 1 - y[o]! / BRIGHT) : 1;
    const cb = (u[o]! - 128) * vivid;
    const cr = (v[o]! - 128) * vivid;
    buf[0][o] = y[o]! + 1.402 * cr;
    buf[1][o] = y[o]! - 0.344136 * cb - 0.714136 * cr;
    buf[2][o] = y[o]! + 1.772 * cb;
  }
}

/** 照片上的气泡、车牌：压在边上的那一排格一半是它、一半是照片，按各占多少掺，边才不会一格一格的 */
function trimPanels(s: Cells, { cols, rows, kind, paper, panels }: Layout, buf: Planes, from: number) {
  for (const { r0, r1, c0, c1 } of panels) {
    for (let r = Math.max(from, r0 - 1); r < Math.min(rows, r1 + 1); r += 1) {
      for (let c = Math.max(0, c0 - 1); c < Math.min(cols, c1 + 1); c += 1) {
        const i = r * cols + c;
        const o = i - from * cols;
        if (kind[i] !== 2 || o >= buf[0].length) continue;
        const j = [c > c0 ? i - 1 : i, c < c1 - 1 ? i + 1 : i, r > r0 ? i - cols : i, r < r1 - 1 ? i + cols : i].find((k) => kind[k] === 1);
        if (j === undefined) continue;
        const gap = [0, 1, 2].map((k) => chan(paper[j]!, k) - buf[k as 0][o]!);
        const part = gap.reduce((t, v, k) => t + v * (chan(s.m[i]!, k) - buf[k as 0][o]!), 0) / Math.max(1, gap.reduce((t, v) => t + v * v, 0));
        for (let k = 0; k < 3; k += 1) buf[k as 0][o] = buf[k as 0][o]! + gap[k]! * Math.max(0, Math.min(1, Math.round(part * 4) / 4));
      }
    }
  }
}

/** 图表的四边化进底色里，看不出一个方框。贴着选区边的不化 */
function* meltEdges(L: Layout, buf: Planes, r0: number): Generator<void, void> {
  const { cols, kind, paper } = L;
  const size = buf[0].length;
  for (const part of yield* photosOf(kind, cols, 3)) {
    yield;
    const { r0: top, r1: low, c0, c1 } = boxOf(part, cols);
    const wide = Math.min(BIG * 2, (c1 - c0) * 0.3);
    const tall = Math.min(BIG * 2, (low - top) * 0.3);
    const row = ((top + low) >> 1) * cols;
    const col = (c0 + c1) >> 1;
    const open = [c0 > 0 && kind[row + c0 - 1], c1 < cols && kind[row + c1], top > 0 && kind[(top - 1) * cols + col], low < L.rows && kind[low * cols + col]];
    for (const i of part) {
      const o = i - r0 * cols;
      if (o < 0 || o >= size) continue;
      const c = i % cols;
      const r = (i - c) / cols;
      const far = [c - c0, c1 - 1 - c, r - top, low - 1 - r].reduce((t, v, k) => (open[k] ? t * smooth(Math.min(1, (v + 0.5) / (k < 2 ? wide : tall))) : t), 1);
      if (far === 1) continue;
      for (let k = 0; k < 3; k += 1) buf[k as 0][o] = chan(paper[i]!, k) + (buf[k as 0][o]! - chan(paper[i]!, k)) * far;
    }
  }
}

type Value = (r: number, g: number, b: number) => number;
/** 照片的一块占哪些大格 */
interface Grid {
  big: number;
  /** 从第几列、第几行大格开始，多宽多高 */
  c0: number;
  g0: number;
  w: number;
  h: number;
  /** 第 `i` 个小格在第几个大格里 */
  of: (i: number) => number;
}

/** 照片一块的一样（`light` 亮度，不然是色差）：分大格、取整、再平滑地铺回小格 */
function* coarse(s: Cells, part: Int32Array, r0: number, r1: number, big: number, light: boolean, base: number | null, value: Value): Generator<void, Float32Array> {
  const { cols, left, top, a, e, m } = s;
  const grid = gridOf(s, part, big);
  const { c0, g0, w, h, of } = grid;
  // 每一大格里每一级有多少
  const tally = new Float32Array(w * h * 256);
  const count = new Int32Array(w * h);
  for (let q = 0; q < part.length; q += 1) {
    if (q % REST_CELLS === 0) yield;
    const i = part[q]!;
    const k = of(i);
    // 色彩不用这么防：压着的多半是白字、黑字，没有颜色
    const t = light ? far(a[i]!, e[i]!) / FLAT : 0;
    const p = m[i]!;
    count[k]! += 1;
    tally[k * 256 + Math.min(255, Math.round(value(p & 255, (p >>> 8) & 255, (p >>> 16) & 255)))]! += 1 / (1 + t * t);
  }
  yield;
  const at = new Float32Array(w * h).fill(NaN);
  // 只沾到几格的大格不算，从旁边补。一小块照片跨着好几个大格时每格都只有几个：至少留下最多的那格，不然没处补，画出来是纯黑
  const enough = Math.min(8, count.reduce((p, v) => Math.max(p, v), 0));
  for (let k = 0; k < w * h; k += 1) if (count[k]! >= enough) at[k] = middle(tally, k * 256);
  if (base !== null) {
    // 图表里的字在 frost.ts 里已经去掉了，分得细一点：很淡的填色也看得出是什么颜色
    const from = value(chan(base, 0), chan(base, 1), chan(base, 2));
    for (let k = 0; k < w * h; k += 1) at[k] = from + Math.round((at[k]! - from) / HUE) * HUE;
  } else if (light) {
    const lift = yield* liftOf(s, part, grid, at, value);
    for (let k = 0; k < w * h; k += 1) at[k] = Math.max(0, 128 + Math.round((at[k]! - 128) / STEP) * STEP) * lift[k]!;
  } else {
    const hue = yield* huesOf(s, part, grid, value);
    const tints = big > BIG * BIG_HUE * 2 ? TINTS_FINE : TINTS;
    // 灰（128）要正好落在取整的格子上：灰的才还是灰的
    for (let k = 0; k < w * h; k += 1) at[k] = 128 + hue[k]! + tint(at[k]! - 128 - hue[k]!, tints);
  }
  yield;
  return stretch(patched(at, w, h), w, h, big, c0, g0, left, cols, r0 + top, r1 - r0);
}

function gridOf({ cols, left, top }: Cells, part: Int32Array, big: number): Grid {
  let c0 = Infinity;
  let g0 = Infinity;
  let c1 = 0;
  let g1 = 0;
  for (const i of part) {
    const r = Math.floor(i / cols);
    const c = i - r * cols + left;
    if (c < c0) c0 = c;
    if (c > c1) c1 = c;
    if (r + top < g0) g0 = r + top;
    if (r + top > g1) g1 = r + top;
  }
  c0 = Math.floor(c0 / big);
  g0 = Math.floor(g0 / big);
  const w = Math.floor(c1 / big) - c0 + 1;
  const h = Math.floor(g1 / big) - g0 + 1;
  const of = (i: number) => {
    const r = Math.floor(i / cols);
    return (Math.floor((r + top) / big) - g0) * w + Math.floor((i - r * cols + left) / big) - c0;
  };
  return { big, c0, g0, w, h, of };
}

/** 每个大格在哪一片（`WIDE`）里 */
const areasOf = ({ big, c0, g0, w, h }: Grid) =>
  Array.from({ length: w * h }, (_, k) => {
    const c = k % w;
    return Math.floor(((c + c0) * big) / WIDE) + Math.floor((((k - c) / w + g0) * big) / WIDE) * 65536;
  });

/** 每个大格从哪个色差量起：平平的一片是它的平均，别的是灰（0）。见 `CLEAR` */
function* huesOf(s: Cells, part: Int32Array, grid: Grid, value: Value): Generator<void, Float32Array> {
  const { of } = grid;
  const areas = areasOf(grid);
  const sums = new Map<number, { sum: number; all: number; busy: number }>();
  for (const id of areas) sums.set(id, { sum: 0, all: 0, busy: 0 });
  for (let q = 0; q < part.length; q += 1) {
    if (q % REST_CELLS === 0) yield;
    const i = part[q]!;
    const p = s.m[i]!;
    const t = sums.get(areas[of(i)]!)!;
    t.sum += value(p & 255, (p >>> 8) & 255, (p >>> 16) & 255) - 128;
    t.all += 1;
    if (far(s.a[i]!, s.e[i]!) > FLAT) t.busy += 1;
  }
  return Float32Array.from(areas, (id) => {
    const { sum, all, busy } = sums.get(id)!;
    return all && busy <= all * CLEAR ? Math.round(sum / all / HUE) * HUE : 0;
  });
}

/** 离量起的地方多远，取整到最近的那一档。NaN 还是 NaN */
function tint(d: number, tints: readonly number[]): number {
  let best = Infinity;
  let at = d;
  for (const v of tints) {
    if (Math.abs(Math.abs(d) - v) >= best) break;
    best = Math.abs(Math.abs(d) - v);
    at = v * Math.sign(d);
  }
  return at;
}

/** 每个大格的亮度要乘几倍，见 `WIDE`。`at`：每个大格算出来的亮度（还没取整） */
function* liftOf(s: Cells, part: Int32Array, grid: Grid, at: Float32Array, value: Value): Generator<void, Float32Array> {
  const { of } = grid;
  const areas = areasOf(grid);
  // 这一片真实的亮度加起来、算出来的加起来
  const sums = new Map<number, [number, number]>();
  for (const id of areas) sums.set(id, [0, 0]);
  for (let q = 0; q < part.length; q += 1) {
    if (q % REST_CELLS === 0) yield;
    const i = part[q]!;
    const k = of(i);
    const mean = at[k]!;
    if (Number.isNaN(mean)) continue;
    const p = s.m[i]!;
    const t = sums.get(areas[k]!)!;
    t[0] += Math.max(mean - CAP, Math.min(mean + CAP, value(p & 255, (p >>> 8) & 255, (p >>> 16) & 255)));
    t[1] += mean;
  }
  return Float32Array.from(areas, (id) => {
    const [real, got] = sums.get(id)!;
    return LIFT ** Math.round(Math.log(Math.max(0.6, Math.min(4, (real + 1) / (got + 1)))) / Math.log(LIFT));
  });
}

/** 掐头去尾再平均。只取正中间那个的话，深色里的一片红、一片花会整个丢掉 */
function middle(bins: Float32Array, at: number): number {
  let all = 0;
  for (let k = 0; k < 256; k += 1) all += bins[at + k]!;
  const lo = all * TRIM;
  const hi = all - lo;
  let t = 0;
  let sum = 0;
  let used = 0;
  for (let k = 0; k < 256; k += 1) {
    const q = bins[at + k]!;
    if (!q) continue;
    const from = t < lo ? lo : t;
    t += q;
    const to = t > hi ? hi : t;
    if (to <= from) continue;
    sum += k * (to - from);
    used += to - from;
  }
  return sum / used;
}

/** 只沾到一点点照片的大格从旁边补 */
function patched(at: Float32Array, w: number, h: number): Float32Array {
  for (let again = true, pass = 0; again && pass < w + h; pass += 1) {
    again = false;
    const old = at.slice();
    for (let j = 0; j < h; j += 1) {
      for (let i = 0; i < w; i += 1) {
        if (!Number.isNaN(old[j * w + i]!)) continue;
        let t = 0;
        let sum = 0;
        for (let v = Math.max(0, j - 1); v <= Math.min(h - 1, j + 1); v += 1) {
          for (let u = Math.max(0, i - 1); u <= Math.min(w - 1, i + 1); u += 1) {
            const o = old[v * w + u]!;
            if (Number.isNaN(o)) continue;
            t += 1;
            sum += o;
          }
        }
        if (t) at[j * w + i] = sum / t;
        else again = true;
      }
    }
  }
  return at;
}

/** 大格子图放大到小格：三次 B 样条，过渡得没有棱。先横后竖 */
function stretch(at: Float32Array, w: number, h: number, big: number, c0: number, g0: number, left: number, cols: number, top: number, rows: number): Float32Array {
  const wide = new Float32Array(cols * h);
  const spot = (x: number, start: number, n: number) => {
    const g = (x + 0.5) / big - start - 0.5;
    const i = Math.floor(g);
    const t = g - i;
    const q = 1 - t;
    return {
      at: [i - 1, i, i + 1, i + 2].map((k) => Math.max(0, Math.min(n - 1, k))),
      by: [(q * q * q) / 6, (3 * t * t * t - 6 * t * t + 4) / 6, (3 * q * q * q - 6 * q * q + 4) / 6, (t * t * t) / 6],
    };
  };
  const x0 = Math.max(0, c0 * big - left);
  const x1 = Math.min(cols, (c0 + w) * big - left);
  for (let c = x0; c < x1; c += 1) {
    const { at: k, by } = spot(c + left, c0, w);
    for (let j = 0; j < h; j += 1) wide[j * cols + c] = at[j * w + k[0]!]! * by[0]! + at[j * w + k[1]!]! * by[1]! + at[j * w + k[2]!]! * by[2]! + at[j * w + k[3]!]! * by[3]!;
  }
  const out = new Float32Array(cols * rows);
  for (let r = 0; r < rows; r += 1) {
    const y = r + top;
    if (y < g0 * big || y >= (g0 + h) * big) continue;
    const { at: k, by } = spot(y, g0, h);
    const [p0, p1, p2, p3] = k.map((v) => v * cols) as [number, number, number, number];
    const [b0, b1, b2, b3] = by as [number, number, number, number];
    for (let c = x0, o = r * cols + x0; c < x1; c += 1, o += 1) out[o] = wide[p0 + c]! * b0 + wide[p1 + c]! * b1 + wide[p2 + c]! * b2 + wide[p3 + c]! * b3;
  }
  return out;
}

/** 整数混合 → [0, 1)。只用 32 位整数运算，两个平台、预览和导出算出来都一样 */
function hash(seed: number, x: number, y: number): number {
  let h = (seed ^ Math.imul(x | 0, 0x27d4eb2d) ^ Math.imul(y | 0, 0x165667b1)) | 0;
  h = Math.imul(h ^ (h >>> 15), 0x85ebca6b);
  h = Math.imul(h ^ (h >>> 13), 0xc2b2ae35);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}
const smooth = (t: number) => t * t * (3 - 2 * t);

/** 随机数连成的起伏：每隔 `step` 一个随机数，中间平滑过渡。0–1 */
function drift(seed: number, x: number, y: number, step: number): number {
  const i = Math.floor(x / step);
  const k = smooth(x / step - i);
  return hash(seed, i, y) * (1 - k) + hash(seed, i + 1, y) * k;
}

/** 假的墨有多浓：一个字一个样，几个字连成一个词，词和词之间空一点。只和位置、随机数有关 */
function inkAt(seed: number, x: number, y: number, h: number): number {
  const word = drift(seed + 1, x, y, h * 3.2);
  const char = drift(seed, x, y, h * 0.8);
  const gap = Math.max(0, 1 - Math.abs(drift(seed + 2, x, y, h * 2.4) - 0.5) * 9);
  return Math.min(0.9, INK * (0.74 + 0.34 * word + 0.4 * char) * (1 - 0.35 * gap));
}

/** 长条：里面是假的墨。返回墨有多浓、乘过浓度的三个颜色 */
function* paintLines(s: Cells, L: Layout, seed: number, r0: number, rows: number): Generator<void, readonly [Float32Array, Float32Array, Float32Array, Float32Array]> {
  const { cols } = L;
  const down = (r0 + s.top) * UNIT;
  const al = new Float32Array(cols * rows);
  const tint = new Uint32Array(cols * rows);
  // 骑在几种底上的一行断成好几条，位置一样，只有底和颜色不同：一起画，每格照它的底找是哪一条
  const same = new Map<string, Line[]>();
  for (const t of L.lines) {
    const key = [t.x0, t.x1, t.y, t.h].join();
    const list = same.get(key);
    if (list) list.push(t);
    else same.set(key, [t]);
  }
  let done = 0;
  for (const list of same.values()) {
    const t = list[0]!;
    const mine = new Map<number, Line | null>();
    const lineOn = (paper: number) => {
      let own = mine.get(paper);
      if (own === undefined) mine.set(paper, (own = list.find((o) => alike(paper, o.paper)) ?? null));
      return own;
    };
    const y0 = t.y - t.h / 2 - down;
    const y1 = t.y + t.h / 2 - down;
    // 大字糊得更重
    const soft = Math.max(0, t.h - 14) * 0.26;
    const a = Math.max(0, Math.floor((t.x0 - soft * 2) / UNIT) - s.left);
    const b = Math.min(cols, Math.ceil((t.x1 + soft * 2) / UNIT) - s.left);
    const across = new Float32Array(Math.max(0, b - a));
    for (let c = a; c < b; c += 1) {
      const x = (c + s.left) * UNIT + UNIT / 2;
      const end = soft ? ease((x - t.x0) / soft) * ease((t.x1 - x) / soft) : Math.max(0, Math.min(1, (Math.min(x + UNIT / 2, t.x1) - Math.max(x - UNIT / 2, t.x0)) / UNIT));
      across[c - a] = end * inkAt(seed, x, t.y, t.h);
    }
    const from = Math.floor(t.x0 / CHUNK);
    for (let r = Math.max(0, Math.floor((y0 - soft * 2) / UNIT)); r < Math.min(rows, Math.ceil((y1 + soft * 2) / UNIT)); r += 1) {
      const y = r * UNIT + UNIT / 2;
      const v = soft ? ease((y - y0) / soft) * ease((y1 - y) / soft) : Math.max(0, Math.min(1, (Math.min(y + UNIT / 2, y1) - Math.max(y - UNIT / 2, y0)) / UNIT));
      if (v < 0.004) continue;
      for (let c = a; c < b; c += 1) {
        const o = r * cols + c;
        const d = v * across[c - a]!;
        if (d <= al[o]! || L.kind[o + r0 * cols] !== 1) continue;
        const own = lineOn(L.paper[o + r0 * cols]!);
        if (!own) continue;
        al[o] = d;
        tint[o] = own.inks[Math.max(0, Math.min(own.inks.length - 1, Math.floor(((c + s.left) * UNIT) / CHUNK) - from))]!;
      }
      if ((done += b - a) < REST_CELLS) continue;
      done = 0;
      yield;
    }
  }
  yield;
  const [r, g, b] = [0, 1, 2].map((k) => al.map((d, o) => d && chan(tint[o]!, k) * d)) as [Float32Array, Float32Array, Float32Array];
  return [al, r, g, b];
}
const ease = (t: number) => smooth(Math.max(0, Math.min(1, t * 0.25 + 0.5)));

/** 高斯模糊，横竖各一遍，边上重复最外面那个。一片都一样的地方（界面上大多数）直接跳过 */
function* blur(src: Float32Array, w: number, h: number, sigma: number): Generator<void, void> {
  const n = Math.ceil(sigma * 3);
  const raw = Array.from({ length: n + 1 }, (_, i) => Math.exp((-i * i) / (2 * sigma * sigma)));
  const sum = raw.reduce((s, v, i) => s + (i ? 2 * v : v), 0);
  const ker = new Float32Array(raw.map((v) => v / sum));
  const pad = new Float32Array(w + n * 2);
  const mid = new Float32Array(src.length);
  for (let r = 0; r < h; r += 1) {
    if (r % (REST * 4) === 0) yield;
    const o = r * w;
    pad.set(src.subarray(o, o + w), n);
    pad.fill(src[o]!, 0, n);
    pad.fill(src[o + w - 1]!, n + w);
    // 从这里往左有多少个是一样的
    let same = 0;
    for (let k = 1; k < n * 2; k += 1) same = pad[k] === pad[k - 1] ? same + 1 : 0;
    for (let c = 0; c < w; c += 1) {
      const p = c + n;
      same = pad[p + n] === pad[p + n - 1] ? same + 1 : 0;
      if (same >= n * 2) {
        mid[o + c] = pad[p]!;
        continue;
      }
      let v = pad[p]! * ker[0]!;
      for (let k = 1; k <= n; k += 1) v += (pad[p - k]! + pad[p + k]!) * ker[k]!;
      mid[o + c] = v;
    }
  }
  // 竖着：一行一行地加，比一列一列地跳快得多
  const flat = new Uint8Array(h);
  for (let r = 1; r < h; r += 1) {
    let c = 0;
    while (c < w && mid[r * w + c] === mid[(r - 1) * w + c]) c += 1;
    flat[r] = c === w ? 1 : 0;
  }
  for (let r = 0; r < h; r += 1) {
    if (r % (REST * 4) === 0) yield;
    const o = r * w;
    let still = true;
    for (let k = Math.max(1, r - n + 1); k <= Math.min(h - 1, r + n) && still; k += 1) still = flat[k] === 1;
    if (still) {
      src.set(mid.subarray(o, o + w), o);
      continue;
    }
    const k0 = ker[0]!;
    for (let c = 0; c < w; c += 1) src[o + c] = mid[o + c]! * k0;
    for (let k = 1; k <= n; k += 1) {
      const p = Math.max(0, r - k) * w;
      const q = Math.min(h - 1, r + k) * w;
      const t = ker[k]!;
      for (let c = 0; c < w; c += 1) src[o + c]! += (mid[p + c]! + mid[q + c]!) * t;
    }
  }
}

/** 小格 → 小图，放大一倍（1 3 3 1），过渡还是顺的。`show`：有多实，null = 全是实的。只要从第 `from` 行起的 `count` 行 */
function* enlarge(buf: Planes, show: Float32Array | null, cols: number, rows: number, from: number, count: number): Generator<void, Omit<Picture, 'bare'>> {
  const w = cols * PER;
  const h = count * PER;
  const data = new Uint8ClampedArray(w * h * 4);
  const line = new Float32Array(cols);
  for (let y = 0; y < h; y += 1) {
    if (y % (REST * 2) === 0) yield;
    const r = from + (y >> 1);
    const near = Math.max(0, Math.min(rows - 1, r)) * cols;
    const next = Math.max(0, Math.min(rows - 1, y & 1 ? r + 1 : r - 1)) * cols;
    for (let k = 0; k < (show ? 4 : 3); k += 1) {
      const b = buf[k] ?? show!;
      for (let c = 0; c < cols; c += 1) line[c] = b[near + c]! * 0.75 + b[next + c]! * 0.25;
      let o = y * w * 4 + k;
      for (let c = 0; c < cols; c += 1, o += 8) {
        const v = line[c]! * 0.75;
        data[o] = v + line[c ? c - 1 : 0]! * 0.25;
        data[o + 4] = v + line[c < cols - 1 ? c + 1 : c]! * 0.25;
      }
    }
  }
  if (!show) for (let o = 3; o < data.length; o += 4) data[o] = 255;
  return { w, h, data };
}
