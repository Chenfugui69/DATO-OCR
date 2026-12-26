// 「模糊」的画布这一层：把 frost.ts 认出来、frostPaint.ts 画出来的那份假模糊图按块算好、存着，打码块要露哪一片就画哪一片。
//
// 整张图只有一份，固定在图上，要用到才算：先是一块块小格（和选区没关系，算过一直留着），再是一带一带的小图（选区变了要
// 重算）。长图只算看得到的那几带，缩得很小看时算粗一点。
//
// 导出、复制、贴图、对照图：一带一带地算完、画上、放掉，直接就是该有的样子。画在屏幕上的另有 `FrostScreen` 管：每帧只算
// 几毫秒，没算好的先铺着柔和的颜色，算好了从淡到实换过去；换选区、挨上别的打码块时，从现在看着的样子缓着换，不闪。
//
// 出错也不许露原图：读不到像素、内存不够时不往外抛，这一片就垫着柔和的颜色。
//
// 被别的样式的打码盖住的地方（`covers`）和选区外面一样，一眼都不看，不管谁叠在上面。

import { context2d, createCanvas, type AnyCanvas, type AnyContext2D } from '@/lib/canvas';
import type { Rect } from '@/views/capture/geometry';

import { cellOf, emptyCells, layoutSteps, scanCells, type Cells, type Layout } from './frost';
import { FACE, paintSteps, PER, WIDE } from './frostPaint';
import type { PixelSource } from './pixels';
import { coveredIn, frameKey, meets, strokeRects, wholeIn, type Cover, type FramePart } from './veil';

/** 一块小格的边长（小格数）。一块 256 点见方 */
const BLOCK = 64;
/** 每种缩放最多存几块。一块不到 60 K，算一带最多用到一两百块 */
const MAX_BLOCKS = 400;
/**
 * 一带多高（小格数），要是 `WIDE` 的整数倍；认版面时上下各多看这么多，两带的接缝处认出来、画出来的才一样。颜色只要多看 `WIDE`，
 * 可是照片的外框、毛不毛边要看得到大半张才认得一样，再多一倍。照片糊得多重也看它多高（见 `FACE`）：多看的这一截本身就够算到最重
 * 那一级，两带才一样重
 */
export const BAND = 128;
export const AROUND = WIDE * 2;
/** 留下来的范围不高的话整个当一带 */
const SINGLE = 224;
/**
 * 一张图最多占多少字节：小图、淡好的框边、认出来的版面、一块块小格，各种缩放的都算在一起。长图来回滚、来回缩放才到得了。
 * 正用着的不受这个限制：扔掉了马上又要重算，永远算不完。最多的时候大约是这么多再加上一屏。单测里会调小
 */
export const frostLimit = { bytes: 96 * 1024 * 1024 };
/** 一小格在 `Cells` 里占几个字节；认版面时另外还要记底色、是底还是照片、有没有被盖着 */
const CELL_BYTES = 14;
const WORK_BYTES = CELL_BYTES + 10;
/** 照片糊得多重分几级（见 `FACE`）。两级之间按比例混，拖着变大时才不跳 */
const LEVELS = [0, 1, 2] as const;
/** 墨迹在框边上淡出：左右这么宽、上下这么高（点）。不淡的话，一行字的小条四周是一圈硬边的方框 */
const EDGE = [7, 4] as const;

/** 一带上最多存几块打码淡好的框边。正用着的不算 */
const MAX_EDGES = 64;
/** 框不大的四条边画在一张上（像素数），一块只贴一次；大的一条边一张，中间空着的不占地方 */
const WHOLE = 1 << 16;

/** 屏幕上：每帧最多算这么久（毫秒）、换过去要多久、选区停下多久才照新的选区重算 */
const BUDGET = 4;
const FADE_MS = 150;
const SETTLE_MS = 160;

interface Band {
  /** 整张图的哪几行小格、从第几列开始 */
  r0: number;
  r1: number;
  left: number;
  cols: number;
  cell: number;
  /** 认出来的版面，照片糊得更重的那几级还要用。都画好了就放掉 */
  work?: { cells: Cells; layout: Layout; covered: Uint8Array | null };
  /** 有没有照片。还没认就是 undefined */
  photo?: boolean;
  /** 画好的小图，按照片糊得多重存；没有照片的只有一张。上下各多一行小格，接缝处放大时才有邻居可以过渡 */
  pics: (AnyCanvas | null | undefined)[];
  /** 没有墨的样子（只有字那几处有，别处透明） */
  bare: AnyCanvas | null;
  /** 有别的打码盖着的地方：那里是透明的 */
  holed?: boolean;
  /** 用 `bare` 淡好的框边，按打码块的 id 存；一共占多少字节 */
  edges: Map<string, Edges>;
  edged: number;
  /** 正做到哪一步 */
  steps?: Generator<void, void>;
  /** 最近哪一遍用过它（见 `turn`） */
  used: number;
}
/** 一块打码在一带里淡好的框边，贴在 (x, y) 就行 */
interface Edges {
  key: string;
  /** 框外面多盖了几个像素 */
  pad: number;
  used: number;
  bytes: number;
  strips: { pic: AnyCanvas; x: number; y: number }[];
}
interface Store {
  px: Pixels;
  /** 整块都留下来的，按第几块存；跨在选区边上、碰到别的打码的还要看它们在哪（见 blockAt） */
  blocks: Map<string, Cells>;
  bands: Map<string, Band>;
}
/** 一张图的几份，按隔几个像素取一个存（见 `coarseBy`），最近用过的排最后 */
type Stores = Map<number, Store>;
/** 只用得着这几样 */
type Pixels = Pick<PixelSource, 'width' | 'height' | 'pixels'>;

let stores = new WeakMap<Pixels, Stores>();
/** 第几遍：屏幕上每画一遍、提前算每做一小片、导出每画一带，各算一遍 */
let turn = 0;
/**
 * 这么多遍以内用过的带不淘汰。只留"这一遍用到的"不行：画到第一块时，后面几块这一遍还没轮到，上一遍算了一半的就被扔了，
 * 下一遍从头来，永远算不完。两层画布、提前算是穿插着来的，多留几遍
 */
const RECENT = 8;

/** 换图、截图结束、关编辑窗口时放掉 */
export function releaseFrost() {
  stores = new WeakMap();
}

export interface FrostJob {
  px: Pixels;
  /** 最后会留下来的范围：外面的一样不许看 */
  frame: readonly FramePart[];
  /** 别的样式的打码：盖住的地方一样不许看 */
  covers: readonly Cover[];
  scale: number;
  seed: number;
}

// ───────────────────────── 屏幕上 ─────────────────────────

/** 一块打码现在在屏幕上是什么样 */
interface Mark {
  /** 照片糊得多重、四条边各淡几成（左右上下）。头一次画时直接到位 */
  level?: number;
  sides?: readonly number[];
  /** 边正变到一半 */
  turning: boolean;
  at: number;
  pass: number;
  /** 现在看着的是哪几带，先画的在前。选区、缩放变了，新的还没换上来时先拿它们顶着 */
  shown: Shown[];
}
interface Shown {
  band: Band;
  /** 算的时候隔几个像素取一个 */
  by: number;
  /** 画了几成实。换到一半又要换的话，得接着现在的样子换 */
  t: number;
  /** 正在变实。没有 = 头一次看，false = 等着算好 */
  rising?: boolean;
  /** 上回是什么时候、哪一遍画的 */
  at: number;
  used: number;
}

/** 画在屏幕上时用，一个引擎一份 */
export class FrostScreen {
  /** 还要再画一帧：没算完，或者正换到一半 */
  moving = false;
  /** 这一遍的时刻 */
  now = 0;
  private pass = 0;
  /** 这一遍算到什么时候为止。0 = 这一遍还没开始算 */
  private until = 0;
  private settled = 0;
  private marks = new Map<string, Mark>();
  /** 画布像素 / 图上的像素 */
  zoom = 1;
  /** 别的打码：最近一次是什么样、什么时候变的；正被拖着的话，停下多久才照新的算，在那之前照哪一份算 */
  private covers = { key: '', at: -Infinity, until: 0, held: [] as readonly Cover[] };

  /** `still`：不放动画，算好了直接换 */
  constructor(private still: () => boolean) {}

  /** 每画一遍之前调一次。同一遍里时间是定住的：放大镜的圆里会把同一块再画一次 */
  begin(now: number, zoom: number) {
    this.now = now;
    this.zoom = zoom;
    this.until = 0;
    this.moving = false;
    this.pass += 1;
    turn += 1;
  }

  /** 这一遍里没画到的（删了、滚出去了）不留。`except`：画在另一层上的那块 */
  sweep(except?: string) {
    for (const [id, m] of this.marks) if (m.pass !== this.pass && id !== except) this.marks.delete(id);
  }

  /** 选区动了：拖着的时候每帧都在变，跟着重算跟不上 */
  clipMoved(now: number) {
    this.settled = now + SETTLE_MS;
  }

  clear() {
    this.marks.clear();
    this.settled = 0;
    this.covers = { key: '', at: -Infinity, until: 0, held: [] };
  }

  mark(id: string): Mark {
    let m = this.marks.get(id);
    if (!m) this.marks.set(id, (m = { turning: false, at: this.now, pass: this.pass, shown: [] }));
    m.pass = this.pass;
    return m;
  }

  /**
   * 照哪些别的打码算。变了马上照新的来；一帧帧接着变，那是正拖着它：每帧都重算跟不上，停下来再照新的。
   * 只有自己看得到，导出的永远照真正的
   */
  private steady(covers: readonly Cover[]): readonly Cover[] {
    const c = this.covers;
    const key = covers.map((v) => v.key).join('|');
    if (key !== c.key) {
      if (this.now - c.at < SETTLE_MS) c.until = this.now + SETTLE_MS;
      c.key = key;
      c.at = this.now;
    }
    if (this.now < c.until) {
      this.moving = true;
      return c.held;
    }
    c.held = covers;
    return covers;
  }

  /** 选区停下来之前，用大一圈的范围算：每帧都一样，不用重算。只有自己看得到，导出的永远照真正的选区 */
  aim(real: FrostJob): FrostJob {
    const job = { ...real, covers: this.steady(real.covers) };
    if (this.now >= this.settled) return job;
    this.moving = true;
    const side = BLOCK * cellOf(job.scale);
    const { x, y, right, bottom } = boundsOf(job.frame);
    const x0 = Math.floor(x / side) * side;
    const y0 = Math.floor(y / side) * side;
    const rect = { x: x0, y: y0, width: Math.min(job.px.width, Math.ceil(right / side) * side) - x0, height: Math.min(job.px.height, Math.ceil(bottom / side) * side) - y0 };
    return { ...job, frame: [{ rect }] };
  }

  /** 这一帧还有时间就接着算 */
  work(job: FrostJob, store: Store, bands: readonly Band[], levels: readonly number[]) {
    // 从真正开始算的时候数起：前面别的标注画得慢的话，从这一遍的开头数就没剩多少，一帧只走得了一小步
    this.until ||= performance.now() + BUDGET;
    for (const some of [levels.slice(0, 1), levels]) {
      for (const band of bands) {
        while (step(job, store, band, some)) {
          if (performance.now() < this.until) continue;
          this.moving = true;
          return;
        }
      }
    }
  }

  /** 这一带现在画几成实。`ready`：要用的都算好了；`over`：底下有原来的顶着，要从它换过去 */
  rise(s: Shown, ready: boolean, over: boolean) {
    // 头一眼就是好的，底下又没有别的：直接画实
    if (s.rising === undefined && ready && !over) s.t = 1;
    else if (s.rising) s.t = Math.min(1, s.t + (this.now - s.at) / FADE_MS);
    s.rising ||= ready;
    if (s.rising && this.still()) s.t = 1;
    if (s.rising && s.t < 1) this.moving = true;
  }

  /** 照片糊得多重：一点点变的直接跟上，突然变很多的（几笔连成了一片）缓着变 */
  level(m: Mark, to: number): number {
    const was = m.level;
    let shown = to;
    if (was !== undefined && !this.still() && Math.abs(to - was) > 0.12) {
      shown = was + (to - was) * Math.min(1, Math.min(32, this.now - m.at) / 50);
      this.moving = true;
    }
    return (m.level = shown);
  }

  /** 四条边各淡几成：挨上、离开别的打码块时整条边都要变，缓着来 */
  sides(m: Mark, to: readonly number[]): readonly number[] {
    const { sides } = m;
    if (!sides || this.still() || sides.every((v, i) => v === to[i])) {
      m.turning = false;
      return (m.sides = to);
    }
    // 停着的时候不算时间，不然隔一会儿再动，头一帧就走完了
    const by = m.turning ? (this.now - m.at) / FADE_MS : 0;
    m.turning = true;
    this.moving = true;
    return (m.sides = sides.map((v, i) => (v < to[i]! ? Math.min(to[i]!, v + by) : Math.max(to[i]!, v - by))));
  }
}

const boundsOf = (frame: readonly FramePart[]) => {
  const out = { x: Infinity, y: Infinity, right: 0, bottom: 0 };
  for (const { rect: r } of frame) {
    out.x = Math.min(out.x, r.x);
    out.y = Math.min(out.y, r.y);
    out.right = Math.max(out.right, r.x + r.width);
    out.bottom = Math.max(out.bottom, r.y + r.height);
  }
  return out;
};

/** 留下来的范围占哪些小格 */
function spanOf({ px, frame }: FrostJob, cell: number) {
  const { x, y, right, bottom } = boundsOf(frame);
  return {
    c0: Math.max(0, Math.floor(x / cell)),
    r0: Math.max(0, Math.floor(y / cell)),
    c1: Math.min(Math.ceil(px.width / cell), Math.ceil(right / cell)),
    r1: Math.min(Math.ceil(px.height / cell), Math.ceil(bottom / cell)),
  };
}

// ───────────────────────── 算 ─────────────────────────

/** 图上 `top`–`low`（像素）这几行碰到的几带 */
function bandsIn(job: FrostJob, all: Stores, store: Store, top: number, low: number): Band[] {
  const cell = cellOf(job.scale);
  const { c0, r0, c1, r1 } = spanOf(job, cell);
  if (c1 <= c0 || r1 <= r0) return [];
  const out: Band[] = [];
  const single = r1 - r0 <= SINGLE;
  const first = single ? r0 : Math.max(r0, Math.floor(top / cell / BAND) * BAND);
  const last = single ? r1 : Math.min(r1, Math.ceil(low / cell));
  for (let r = first; r < last; ) {
    const end = single ? r1 : Math.min(r1, (Math.floor(r / BAND) + 1) * BAND);
    // 选区、轮廓在这一带附近没变，算好的就还能用
    const near = { x: c0 * cell, y: (r - AROUND) * cell, width: (c1 - c0) * cell, height: (end - r + AROUND * 2) * cell };
    const key = [cell, job.seed, r, end, c0, c1, frameKey(job.frame, near), coverKey(job, near)].join('|');
    const band = store.bands.get(key) ?? { r0: r, r1: end, left: c0, cols: c1 - c0, cell, pics: [], bare: null, edges: new Map(), edged: 0, used: turn };
    band.used = turn;
    // 最近用过的排最后
    store.bands.delete(key);
    store.bands.set(key, band);
    out.push(band);
    r = end;
  }
  trim(all);
  return out;
}

/** 一带占多少字节。算到一半的，手里拿着的差不多抵两张小图；还没动手的几乎不占，`plan`：也按算完了估 */
const bytesOf = (b: Band, plan = false) => {
  const pics = b.pics.filter(Boolean).length + (b.bare ? 1 : 0);
  return Math.max(plan || b.steps ? 2 : 0, pics) * b.cols * PER * (b.r1 - b.r0 + 2) * PER * 4 + (b.work ? b.work.cells.a.length * WORK_BYTES : 0) + b.edged;
};
const weigh = (bands: Iterable<Band>, plan = false) => {
  let sum = 0;
  for (const b of bands) sum += bytesOf(b, plan);
  return sum;
};
const BLOCK_BYTES = BLOCK * BLOCK * CELL_BYTES;

const totalOf = (all: Stores) => {
  let sum = 0;
  for (const s of all.values()) sum += weigh(s.bands.values()) + s.blocks.size * BLOCK_BYTES;
  return sum;
};
/** 这张图现在一共占多少字节。单测里看 */
export const frostBytes = (px: Pixels) => totalOf(stores.get(px) ?? new Map());

/** 占得太多就扔掉最久没用的，别的缩放的先扔。最近几遍用过的不扔 */
function trim(all: Stores) {
  let over = totalOf(all) - frostLimit.bytes;
  if (over <= 0) return;
  for (const { bands } of all.values()) {
    for (const [key, band] of bands) {
      if (over <= 0) return;
      if (band.used > turn - RECENT) continue;
      over -= bytesOf(band);
      bands.delete(key);
    }
  }
  // 小格：正用着的那种缩放（排在最后）留着，别的不留
  let left = all.size;
  for (const { blocks } of all.values()) {
    left -= 1;
    for (const key of blocks.keys()) {
      if (over <= 0 || !left) return;
      over -= BLOCK_BYTES;
      blocks.delete(key);
    }
  }
}

/** `near` 这一带碰到了哪些别的打码 */
const coverKey = ({ covers }: FrostJob, near: Rect) =>
  covers
    .filter((c) => meets(c.bounds, near, 2))
    .map((c) => c.key)
    .join('|');

/** 这一片小格里哪些看得到：整格都会留下来，也没被别的打码碰到 */
function seenIn({ frame, covers }: FrostJob, g: Cells): { seen: Uint8Array; covered: Uint8Array | null } {
  const seen = wholeIn(frame, g);
  const covered = coveredIn(covers, g);
  if (covered) for (let i = 0; i < seen.length; i += 1) if (covered[i]) seen[i] = 0;
  return { seen, covered };
}

/** 第 (c, r) 块在图上的范围、存在哪个名字下。跨在选区边上、碰到别的打码的（`edge`），它们变了就得重算 */
function blockAt(job: FrostJob, cell: number, c: number, r: number): { rect: Rect; key: string; edge: boolean } {
  const { px, frame } = job;
  const side = BLOCK * cell;
  const rect = { x: c * side, y: r * side, width: Math.min(px.width - c * side, side), height: Math.min(px.height - r * side, side) };
  const inside = frame.some(({ rect: f, shape }) => !shape && f.x <= rect.x && f.y <= rect.y && f.x + f.width >= rect.x + rect.width && f.y + f.height >= rect.y + rect.height);
  const over = coverKey(job, rect);
  const plain = inside && !over;
  return { rect, key: plain ? `${cell},${c},${r}` : `${cell},${c},${r}|${frameKey(frame, rect)}|${over}`, edge: !plain };
}

/** 这一带用得到的小格，从一块块里拼出来。没算过的先算，每读一块停一下 */
function* gather(job: FrostJob, store: Store, band: Band): Generator<void, Cells> {
  const { cell, left, cols } = band;
  const span = spanOf(job, cell);
  const top = Math.max(span.r0, band.r0 - AROUND);
  const low = Math.min(span.r1, band.r1 + AROUND);
  const right = left + cols;
  const out = emptyCells(cols, low - top, cell, left, top);
  for (let v = Math.floor(top / BLOCK); v * BLOCK < low; v += 1) {
    for (let u = Math.floor(left / BLOCK); u * BLOCK < right; u += 1) {
      const { rect, key, edge } = blockAt(job, cell, u, v);
      let from = store.blocks.get(key);
      if (!from) {
        yield;
        from = emptyCells(Math.ceil(rect.width / cell), Math.ceil(rect.height / cell), cell, u * BLOCK, v * BLOCK);
        scanCells(job.px.pixels(rect), rect.width, rect.height, from, edge ? seenIn(job, from).seen : null);
      }
      // 最近用过的排最后
      store.blocks.delete(key);
      store.blocks.set(key, from);
      const c = Math.max(left, from.left);
      const n = Math.min(right, from.left + from.cols) - c;
      for (let r = Math.max(top, from.top); r < Math.min(low, from.top + from.rows); r += 1) {
        const p = (r - from.top) * from.cols + c - from.left;
        const o = (r - top) * cols + c - left;
        out.a.set(from.a.subarray(p, p + n), o);
        out.e.set(from.e.subarray(p, p + n), o);
        out.m.set(from.m.subarray(p, p + n), o);
        out.n.set(from.n.subarray(p, p + n), o);
        out.bits.set(from.bits.subarray(p, p + n), o);
      }
    }
  }
  for (const k of store.blocks.keys()) {
    if (store.blocks.size <= MAX_BLOCKS) break;
    store.blocks.delete(k);
  }
  return out;
}

function picture(w: number, h: number, data: Uint8ClampedArray): AnyCanvas | null {
  const canvas = createCanvas(w, h);
  const ctx = context2d(canvas);
  if (!ctx) return null;
  const image = ctx.createImageData(w, h);
  image.data.set(data);
  ctx.putImageData(image, 0, 0);
  return canvas;
}

function* bandSteps(job: FrostJob, store: Store, band: Band, level: number): Generator<void, void> {
  if (!band.work) {
    const cells = yield* gather(job, store, band);
    yield;
    const { seen, covered } = seenIn(job, cells);
    const layout = yield* layoutSteps(cells, seen);
    band.work = { cells, layout, covered };
    band.photo = layout.photo;
    band.holed = !!covered;
    yield;
  }
  if (level && !band.photo) return;
  const { cells, layout, covered } = band.work;
  const { w, h, data, bare } = yield* paintSteps(cells, layout, job.seed, band.r0 - 1, band.r1 + 1, level, covered);
  yield;
  if (bare) band.bare = picture(w, h, bare);
  band.pics[level] = picture(w, h, data);
  // 没有照片的一张就够
  if (!band.photo || LEVELS.every((l) => band.pics[l] !== undefined)) band.work = undefined;
}

/** 往前做一小步。`levels` 要的都有了返回 false */
function step(job: FrostJob, store: Store, band: Band, levels: readonly number[]): boolean {
  if (!band.steps) {
    // 没有照片的，哪一级都是同一张
    const list = band.photo === false ? [0] : levels;
    const level = list.find((k) => band.pics[k] === undefined);
    if (level === undefined) return false;
    band.steps = bandSteps(job, store, band, level);
  }
  try {
    if (band.steps.next().done) band.steps = undefined;
  } catch {
    // 读不到像素、内存不够：不能抛出去，后面还没画的打码块就全露着了。这一带不要了，垫着「柔和」
    band.steps = undefined;
    band.photo ??= false;
    for (const l of LEVELS) if (band.pics[l] === undefined) band.pics[l] = null;
  }
  return true;
}

/**
 * 趁还没开始拖，把 `vis` 用得到的先算好：先算看得到的，再算照片糊得更重的那几级，最后是上下还没滚到的一屏。
 * 存不下的就不提前算，用到了再说。做到 `until`（performance.now 的时刻）为止，都好了返回 true
 */
export function warmFrost(job: FrostJob, vis: Rect, until: number, zoom: number): boolean {
  const by = coarseBy(job.scale, zoom);
  const { all, store } = storeOf(job.px, by);
  const real = thin(job, store.px, by);
  const top = vis.y / by;
  const low = (vis.y + vis.height) / by;
  const more = (low - top) / 2;
  turn += 1;
  const seen = bandsIn(real, all, store, top, low);
  const free = frostLimit.bytes - store.blocks.size * BLOCK_BYTES;
  if (weigh(seen, true) > free) return true;
  const next = bandsIn(real, all, store, Math.max(0, top - more), low + more);
  const room = weigh(new Set([...seen, ...next]), true) <= free;
  for (const [bands, levels] of [[seen, [0]], [seen, LEVELS], [room ? next : [], [0]]] as const) {
    for (const band of bands) while (step(real, store, band, levels)) if (performance.now() >= until) return false;
  }
  return true;
}

// ───────────────────────── 缩得很小 ─────────────────────────

/** 缩到一小格还不到半个画布像素：隔几个像素取一个来认，凑到一格一个像素上下。几万行的长图整张看时，照原样认要算好几秒 */
const coarseBy = (scale: number, zoom: number) => Math.min(16, 2 ** Math.max(0, Math.floor(Math.log2(1 / (cellOf(scale) * zoom)))));

const divide = (r: Rect, by: number): Rect => ({ x: r.x / by, y: r.y / by, width: r.width / by, height: r.height / by });

/** `px` 隔 `by` 个像素取一个的那一份 */
function storeOf(px: Pixels, by: number): { all: Stores; store: Store } {
  let all = stores.get(px);
  if (!all) stores.set(px, (all = new Map()));
  let store = all.get(by);
  if (!store) {
    const small: Pixels = {
      width: Math.ceil(px.width / by),
      height: Math.ceil(px.height / by),
      pixels: ({ x, y, width, height }) => px.pixels({ x: x * by, y: y * by, width: Math.min(px.width - x * by, width * by), height: Math.min(px.height - y * by, height * by) }, by),
    };
    store = { px: by === 1 ? px : small, blocks: new Map(), bands: new Map() };
  }
  // 最近用过的排最后
  all.delete(by);
  all.set(by, store);
  return { all, store };
}

/** 选区、别的打码也跟着图（`px`）一起缩小，后面照样算，画的时候再放大 */
function thin(job: FrostJob, px: Pixels, by: number): FrostJob {
  if (by === 1) return job;
  const points = (list: readonly { x: number; y: number }[]) => list.map((p) => ({ x: p.x / by, y: p.y / by }));
  return {
    ...job,
    px,
    frame: job.frame.map((p) => ({ rect: divide(p.rect, by), shape: p.shape && points(p.shape) })),
    covers: job.covers.map(({ key, shape, bounds }) => ({ key, bounds: divide(bounds, by), shape: 'rect' in shape ? { rect: divide(shape.rect, by) } : { points: points(shape.points), width: shape.width / by } })),
  };
}

// ───────────────────────── 画 ─────────────────────────

const levelOf = (short: number, scale: number) => Math.max(0, Math.min(LEVELS.length - 1, Math.log2(Math.max(1, short / scale) / FACE)));

/** 之后只画图上 `y0`–`y1` 这几行。边凑到画布的整像素上：两带的边对着边，编辑窗口缩放时也不会漏缝 */
function clipRows(ctx: AnyContext2D, y0: number, y1: number) {
  const { a: k, e, f } = ctx.getTransform();
  const top = Math.round(y0 * k + f);
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.beginPath();
  ctx.rect(0, top, ctx.canvas.width, Math.round(y1 * k + f) - top);
  ctx.clip();
  ctx.setTransform(k, 0, 0, k, e, f);
}

function put(ctx: AnyContext2D, band: Band, pic: AnyCanvas | null | undefined, alpha: number, cut: boolean) {
  if (!pic || alpha <= 0) return;
  ctx.save();
  if (cut) clipRows(ctx, band.r0 * band.cell, band.r1 * band.cell);
  ctx.globalAlpha = alpha;
  ctx.imageSmoothingEnabled = true;
  // 小图本来就很平滑，最普通的放大就够，'high' 看不出差别。屏幕上、导出的、两个平台都用这一种，画出来才一样
  ctx.imageSmoothingQuality = 'low';
  const k = band.cell / PER;
  ctx.drawImage(pic, band.left * band.cell, (band.r0 - 1) * band.cell, pic.width * k, pic.height * k);
  ctx.restore();
}

export interface FrostMask {
  id: string;
  /** 框选的：外框，墨迹在它的边上淡出。涂抹的没有 */
  box: Rect | null;
  /** 别的打码块。这一边挨着、叠着别的就不淡：淡的那一条会压在那块上，留下一道浅印 */
  others: readonly Rect[];
  /** 和挨着的几块合起来，短边多长（像素） */
  short: number;
}

type Under = (ctx: AnyContext2D, vis: Rect) => void;

/**
 * 把 `vis`（图上的坐标）画满，每个像素都不透明。`under`：没算好的、图上没有的地方先铺什么。
 * `screen`：画在屏幕上时给
 */
export function drawFrost(ctx: AnyContext2D, job: FrostJob, vis: Rect, mask: FrostMask, under: Under, screen: FrostScreen | null) {
  if (!screen) {
    // 一带一带来，画完一带就能放掉：几万行的长图导出时，全留着要一百多兆
    const side = BAND * cellOf(job.scale);
    for (let y = vis.y; y < vis.y + vis.height; ) {
      const end = Math.min(vis.y + vis.height, (Math.floor(y / side) + 1) * side);
      turn += 1;
      ctx.save();
      clipRows(ctx, y, end);
      paint(ctx, job, { ...vis, y, height: end - y }, mask, under, null, 1);
      ctx.restore();
      y = end;
    }
    return;
  }
  const by = coarseBy(job.scale, screen.zoom);
  const real = screen.aim(job);
  if (by === 1) return paint(ctx, real, vis, mask, under, screen, 1);
  ctx.save();
  ctx.scale(by, by);
  paint(
    ctx,
    real,
    divide(vis, by),
    mask,
    (c, r) => {
      c.save();
      c.scale(1 / by, 1 / by);
      under(c, divide(r, 1 / by));
      c.restore();
    },
    screen,
    by,
  );
  ctx.restore();
}

/**
 * 新旧几带叠着画，从下到上各画 `ts` 成实，每一带占多少就定了。照片糊得重的那一级、框边上"没有墨"的样子要在上面再盖 `amount` 成，
 * 也是新旧一起盖：每一带该画几成，合起来才正好是这么多、各占的又不变。新旧一样的地方（换选区时多半如此）于是一点都不动。
 * `usual`：上面几带通常已经盖了几成，每一点不一样的只能估
 */
function shares(ts: readonly number[], amount: number, usual = amount): number[] {
  const out = new Array<number>(ts.length);
  let above = 0;
  for (let i = ts.length - 1, left = 1; i >= 0; i -= 1) {
    const own = ts[i]! * left;
    out[i] = own ? (amount * own) / (1 - usual * above) : 0;
    above += own;
    left -= own;
  }
  return out;
}

/** 之后只画别的打码盖住的地方。碰到一点的小格整格都算；放大时旁边还要过渡半个小图像素 */
function clipHoles(ctx: AnyContext2D, holes: readonly Cover[], cell: number) {
  const blend = cell / PER / 2;
  ctx.beginPath();
  for (const { shape } of holes)
    for (const r of 'rect' in shape ? [shape.rect] : strokeRects(shape.points, shape.width)) {
      const x = Math.floor(r.x / cell) * cell - blend;
      const y = Math.floor(r.y / cell) * cell - blend;
      ctx.rect(x, y, Math.ceil((r.x + r.width) / cell) * cell + blend - x, Math.ceil((r.y + r.height) / cell) * cell + blend - y);
    }
  ctx.clip();
}

/** `by`：隔几个像素取一个来算、来画。`ctx`、`vis` 已经是缩小以后的坐标，`real`、`mask` 还是图上的 */
function paint(ctx: AnyContext2D, real: FrostJob, vis: Rect, mask: FrostMask, under: Under, screen: FrostScreen | null, by: number) {
  const { all, store } = storeOf(real.px, by);
  const job = thin(real, store.px, by);
  const bands = bandsIn(job, all, store, vis.y, vis.y + vis.height);
  const cell = cellOf(job.scale);
  const right = vis.x + vis.width;
  const low = vis.y + vis.height;
  let k = levelOf(mask.short, job.scale);
  // 最轻的那一级总要有："没有墨"的样子只有它出，框边上淡出要用
  const levels = LEVELS.filter((l) => !l || (l >= Math.floor(k) && l < k + 1));
  let sides = sidesOf(mask, job.scale);
  const mark = screen?.mark(mask.id);
  const shown = mark?.shown ?? [];
  /** 一带在现在的坐标里从哪一行到哪一行 */
  const top = (s: Shown) => (s.band.r0 * s.band.cell * s.by) / by;
  const end = (s: Shown) => (s.band.r1 * s.band.cell * s.by) / by;
  const now = bands.map((band): Shown => {
    const i = shown.map((s) => s.band).lastIndexOf(band);
    const was = shown[i];
    // 换到一半又要换回来：上面还盖着别的，得重新从现在的样子换起（这时它有两份，认后一份）
    const under = was && shown.slice(i + 1).some((s) => s.t && !bands.includes(s.band) && top(s) < end(was) && end(s) > top(was));
    return was && !under ? was : { band, by, t: 0, at: 0, used: 0 };
  });
  /** 选区、缩放变了，新的还没换上来：先拿原来的顶着，不然会先闪一下垫底的颜色 */
  const olds = shown.filter((s) => s.t && !now.includes(s) && top(s) < low && end(s) > vis.y);
  if (screen && mark) {
    screen.work(job, store, bands, levels);
    // 已经有东西看着了：新的等要的几级都好了再换上，不然照片先变清楚、再糊回去
    const wait = shown.some((s) => s.t);
    for (const s of now) screen.rise(s, s.band.pics[0] !== undefined && (!wait || !s.band.photo || levels.every((l) => s.band.pics[l] !== undefined)), olds.length > 0);
    // 要的那一级还没算好：先糊到有的那一级，好了再缓着加重
    let ready = LEVELS.length - 1;
    for (const { t, band: b } of now) if (t && b.photo) while (ready && !b.pics[ready]) ready -= 1;
    k = screen.level(mark, Math.min(k, ready));
    sides = screen.sides(mark, sides);
  } else {
    for (const s of now) {
      while (step(job, store, s.band, levels));
      s.t = 1;
    }
  }
  const done = now.every((s) => s.t === 1);
  const first = bands[0];
  const last = bands[bands.length - 1];
  // 选区外面的（录制时画出框的部分）、放大镜照到图外面的：小图没有那么大
  const enough = !!first && !!last && first.left * cell <= vis.x && (first.left + first.cols) * cell >= right && first.r0 * cell <= vis.y && last.r1 * cell >= low;
  // 被别的打码盖住的地方，小图是透明的
  const holes = job.covers.filter((c) => meets(c.bounds, vis, cell * 2));
  /** 没换好的地方，底下原来的那几带够不够盖严 */
  const backed = (s: Shown) => {
    let y = Math.max(vis.y, top(s));
    for (const o of olds) {
      const m = (o.band.cell * o.by) / by;
      if (o.t === 1 && o.band.pics[0] && !o.band.holed && top(o) <= y && o.band.left * m <= vis.x && (o.band.left + o.band.cols) * m >= right) y = Math.max(y, end(o));
    }
    return y >= Math.min(low, end(s));
  };
  // 垫底的要去看一圈四周的颜色，用不着就不铺：几百块一起缩小时，光这一下就要一两秒。没画成的（内存不够）是 null
  if (!enough || holes.length || now.some((s) => !s.band.pics[0] || (s.t < 1 && !backed(s)))) under(ctx, vis);
  const base = Math.min(Math.floor(k), LEVELS.length - 1);
  const more = k - base;
  const { box } = mask;
  const cut = bands.length > 1;
  // 照片在两级之间的，先画轻的那一级，再盖上几成重的
  const light = ({ band: b }: Shown, alpha: number, rows: boolean) => put(ctx, b, (b.photo && b.pics[base]) || b.pics[0], alpha, rows);
  const heavy = ({ band: b }: Shown, alpha: number, rows: boolean) => put(ctx, b, b.photo ? b.pics[base + 1] : null, alpha, rows);
  const edge = (s: Shown, alpha: number, rows: boolean) => fade(ctx, s.band, divide(vis, s.by / by), { id: mask.id, box: divide(box!, s.by), sides }, job.scale, alpha, rows);
  /** 原来的几带上下挨着的不是叠着的：按它们的边切成几段，一段一段换，各占多少才算得对 */
  const pieces = now.flatMap((s) => {
    const under = s.t < 1 ? olds.filter((o) => top(o) < end(s) && end(o) > top(s)) : [];
    const ys = [...new Set([top(s), end(s), ...under.flatMap((o) => [top(o), end(o)]).filter((y) => y > top(s) && y < end(s))])].sort((p, q) => p - q);
    return ys.slice(1).map((y1, i) => ({ s, y0: ys[i]!, y1, part: ys.length > 2, below: under.filter((o) => top(o) < y1 && end(o) > ys[i]!) }));
  });
  for (const { s, y0, y1, part, below } of pieces) {
    if (part && (y1 <= vis.y || y0 >= low)) continue;
    ctx.save();
    if (part) clipRows(ctx, y0, y1);
    const ts = [...below.map((o) => o.t), s.t];
    /** 原来的几带，只画这一带管的那几行 */
    const older = (parts: readonly number[], one: typeof light) =>
      below.forEach((o, i) => {
        // 一带就盖得住的不用再裁：几十块一起换的时候，光裁就占一大半时间
        const rows = top(o) > Math.max(vis.y, top(s)) || end(o) < Math.min(low, end(s));
        if (!cut && o.by === by) return one(o, parts[i]!, rows);
        ctx.save();
        if (cut) clipRows(ctx, top(s), end(s));
        ctx.scale(o.by / by, o.by / by);
        one(o, parts[i]!, rows);
        ctx.restore();
      });
    older(ts, light);
    if (below.length && holes.length) {
      // 新的在被别的打码盖住的地方是透明的，原来的还不知道那里盖着：一点点换成垫底的
      ctx.save();
      clipHoles(ctx, holes, cell);
      under(ctx, vis);
      older(ts.map((t) => t * (1 - s.t)), light);
      ctx.restore();
    }
    light(s, s.t, cut);
    for (const [one, parts] of [[heavy, more ? shares(ts, more) : null], [edge, box ? shares(ts, 1, 0.8) : null]] as const) {
      if (!parts) continue;
      older(parts, one);
      one(s, parts[below.length]!, cut);
    }
    ctx.restore();
  }
  if (!mark) return;
  mark.at = screen!.now;
  // 看着的都记下时刻：顶着用的停在那儿不走，又轮到它时接着走
  for (const s of [...olds, ...now]) {
    s.at = mark.at;
    s.used = turn;
  }
  // 全换好了，原来的就不用留；这一遍没碰到的（放大镜照着的另一片）再留几遍，还没露面的只留这一遍的
  mark.shown = [...shown.filter((o) => o.used > turn - (o.t || o.rising ? RECENT : 1) && !now.includes(o) && !(done && olds.includes(o))), ...now];
}

/** 框边上淡出的宽窄：左右、上下。小条只淡一小截，中间还得看得出有字 */
const edgeOf = (box: Rect, scale: number): readonly [number, number] => [Math.min(EDGE[0] * scale, box.width * 0.3), Math.min(EDGE[1] * scale, box.height * 0.22)];

/** 四条边（左右上下）哪几条要淡：挨着别的打码块的不淡 */
function sidesOf({ box, others }: FrostMask, scale: number): readonly number[] {
  if (!box) return [];
  const [w, h] = edgeOf(box, scale);
  const { x, y, width, height } = box;
  const sides: Rect[] = [
    { x: x - 1, y: y + h, width: w + 1, height: height - h * 2 },
    { x: x + width - w, y: y + h, width: w + 1, height: height - h * 2 },
    { x: x + w, y: y - 1, width: width - w * 2, height: h + 1 },
    { x: x + w, y: y + height - h, width: width - w * 2, height: h + 1 },
  ];
  return sides.map((s) => (others.some((o) => meets(o, s, 0)) ? 0 : 1));
}

interface Faded {
  id: string;
  box: Rect;
  sides: readonly number[];
}

/** 框边上盖一层"没有墨"的样子，越靠边越实：墨迹到边上就淡没了，看不出一个方框 */
function fade(ctx: AnyContext2D, band: Band, vis: Rect, mask: Faded, scale: number, alpha: number, cut: boolean) {
  if (!band.bare || alpha <= 0) return;
  const strips = edgesOf(band, vis, mask, scale);
  if (!strips.length) return;
  ctx.save();
  if (cut) clipRows(ctx, band.r0 * band.cell, band.r1 * band.cell);
  ctx.globalAlpha = alpha;
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = 'low';
  for (const { pic, x, y } of strips) ctx.drawImage(pic, x, y);
  ctx.restore();
}

/**
 * 淡好的框边。框、哪几条边要淡没变就一直用同一份，换图、换选区、换种子时整带都是新的，不用另外管。每帧重做的话，一块要写好几张小
 * 画布再贴，WebKit 上一两毫秒，一屏二十块滚动、缩放就只剩二十帧
 */
function edgesOf(band: Band, vis: Rect, { id, box, sides }: Faded, scale: number): Edges['strips'] {
  const right = box.x + box.width;
  const low = box.y + box.height;
  // 放大镜里、缩小看时框外面还要多盖几个像素（见 render.ts 的 onPixels）
  const over = Math.max(box.x - vis.x, box.y - vis.y, vis.x + vis.width - right, vis.y + vis.height - low);
  const key = [box.x, box.y, box.width, box.height, ...sides].join();
  const had = band.edges.get(id);
  if (had && had.key === key && had.pad >= over) {
    had.used = turn;
    return had.strips;
  }
  // 凑成 2 的整数次方：缩放时每帧要的都不一样，不用每帧都重做
  const pad = 2 ** Math.ceil(Math.log2(Math.max(8, over)));
  const [w, h] = edgeOf(box, scale);
  // 只管这一带的，上下各多一行小格：接缝那里由 clipRows 切齐
  const limit = { x: band.left * band.cell, y: (band.r0 - 1) * band.cell, right: (band.left + band.cols) * band.cell, low: (band.r1 + 1) * band.cell };
  const x0 = box.x - pad;
  const y0 = box.y - pad;
  const x1 = right + pad;
  const y1 = low + pad;
  // 每一条盖到哪、从哪到哪由实变淡
  const edges: { rect: [number, number, number, number]; line: [number, number, number, number]; amount: number }[] = [
    { rect: [x0, y0, box.x + w, y1], line: [box.x, 0, box.x + w, 0], amount: sides[0]! },
    { rect: [right - w, y0, x1, y1], line: [right, 0, right - w, 0], amount: sides[1]! },
    { rect: [x0, y0, x1, box.y + h], line: [0, box.y, 0, box.y + h], amount: sides[2]! },
    { rect: [x0, low - h, x1, y1], line: [0, low, 0, low - h], amount: sides[3]! },
  ];
  const open = edges.filter((e) => e.amount > 0);
  const strips: Edges['strips'] = [];
  const draw = (list: typeof edges, [a, b, c, d]: readonly [number, number, number, number]) => {
    const x = Math.max(limit.x, Math.floor(a));
    const y = Math.max(limit.y, Math.floor(b));
    const width = Math.min(limit.right, Math.ceil(c)) - x;
    const height = Math.min(limit.low, Math.ceil(d)) - y;
    if (width <= 0 || height <= 0) return;
    const pic = createCanvas(width, height);
    const g = context2d(pic);
    if (!g) return;
    g.setTransform(1, 0, 0, 1, -x, -y);
    // 先画好每一点盖几成，再把"没有墨"的样子照着填进去：只写一张画布，不用来回读
    for (const { rect, line, amount } of list) {
      const shade = g.createLinearGradient(...line);
      for (let t = 0; t <= 4; t += 1) shade.addColorStop(t / 4, `rgba(0,0,0,${amount * (1 - (t / 4) ** 2 * (3 - t / 2))})`);
      g.fillStyle = shade;
      g.fillRect(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]);
    }
    g.globalCompositeOperation = 'source-in';
    put(g, band, band.bare, 1, false);
    strips.push({ pic, x, y });
  };
  if (open.length) {
    if ((x1 - x0) * (Math.min(y1, limit.low) - Math.max(y0, limit.y)) <= WHOLE) draw(open, [x0, y0, x1, y1]);
    else for (const e of open) draw([e], e.rect);
  }
  const bytes = strips.reduce((sum, { pic }) => sum + pic.width * pic.height * 4, 0);
  band.edged += bytes - (had?.bytes ?? 0);
  band.edges.delete(id);
  band.edges.set(id, { key, pad, used: turn, bytes, strips });
  // 删掉的、挪走的打码块留下的
  for (const [other, e] of band.edges) {
    if (band.edges.size <= MAX_EDGES) break;
    if (e.used > turn - RECENT) continue;
    band.edged -= e.bytes;
    band.edges.delete(other);
  }
  return strips;
}
