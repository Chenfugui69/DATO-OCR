// 标注绘制（规格 02 §5.2）。

import { readableOn } from '@/lib/format';
import { context2d, createCanvas, type AnyCanvas, type AnyContext2D } from '@/lib/canvas';
import { intersect, type Point, type Rect } from '@/views/capture/geometry';

import {
  DEFAULT_FILL_OPACITY,
  formatCounter,
  HIGHLIGHT_ALPHA,
  MASK_COLOR,
  TEXT_FONT,
  TEXT_LINE_HEIGHT,
  type Annotation,
  type Dash,
  type Watermark,
} from './model';
import { drawFrost, releaseFrost, type FrostScreen } from './frostLayer';
import type { Field, MaskFades, Paint } from './maskFade';
import type { PixelSource } from './pixels';
import {
  CELL_PERIOD,
  cellLevel,
  cellShades,
  cellSize,
  clusterBoxes,
  colorAt,
  type Cover,
  frameKey,
  type FramePart,
  liftOf,
  lighten,
  type MaskShape,
  NEUTRAL,
  PATCH,
  plainAt,
  type Rgb,
  rimPatches,
  shapeBounds,
  softShade,
  type Tone,
  toneOf,
} from './veil';

type Ctx = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D;

/** 打码框的圆角（逻辑像素）。只有平底上、角上没挨着别的打码块时才做，切掉的小角用底色补上；别的都是直角，见 roundOf */
const MASK_RADIUS = 6;
/** 涂抹的一笔每边多盖这么多（像素）：笔画的边是半透明的过渡，不多盖的话，边上只涂到一点的那圈像素会淡淡地透出来 */
const SPILL = 2;

/**
 * 一串点的外接范围。不用 Math.min(...xs)：展开传参有上限，长笔画（几万个采样点）会抛 RangeError。
 * 空数组给 Infinity / -Infinity，和 Math.min() / Math.max() 无参时一样。
 */
export function pointExtent(points: readonly Point[]): { minX: number; minY: number; maxX: number; maxY: number } {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const p of points) {
    if (p.x < minX) minX = p.x;
    if (p.x > maxX) maxX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.y > maxY) maxY = p.y;
  }
  return { minX, minY, maxX, maxY };
}

/** 渲染时可用的原图：像素读取（取颜色）+ 可直接 drawImage 的位图（放大镜用）。 */
export interface Backdrop {
  pixels: PixelSource | null;
  bitmap: CanvasImageSource | null;
}

/** 打码的标注：涂抹的、框选的 */
export type Mask = Extract<Annotation, { kind: 'mosaic' | 'mosaicRect' }>;
export const isMask = (a: Annotation): a is Mask => a.kind === 'mosaic' || a.kind === 'mosaicRect';
/**
 * 颜色跟着四周走的样式：挨着的几块一起取色，四周变了就换颜色、缓着换。纯色不算：它不看四周，夹在中间也不该把两边
 * 连成一片
 */
export const followsRim = (m: Mask) => m.mode === 'blur' || m.mode === 'pixelate';

/** 画一遍标注要用到的东西 */
export interface PaintEnv {
  bg: Backdrop;
  /** 图上全部的打码块：放大镜放大的是原图，圆里也要照样盖上 */
  masks: readonly Mask[];
  /** 每块打码和谁挨在一起，按 id（见 `maskGroups`） */
  groups: ReadonlyMap<string, MaskGroup>;
  /** 最后会留下来的范围（选区、拼图的几块、整张图）：打码看四周颜色时不看外面的 */
  frame: readonly FramePart[];
  /** 这次只画得到这一块（画布的范围、选区），外面的不用算 */
  visible: Rect;
  /** 物理像素 / CSS 像素 */
  scale: number;
  /** 花纹的种子：同一张图里一直不变，换图才换 */
  seed: number;
  /** 正在拖着画、拖着改：形状每帧都在变，算出来的颜色只留最近几份 */
  live?: boolean;
  /** 画到屏幕上时给：换颜色缓着走（见 maskFade.ts）。导出不给，直接就是该有的颜色 */
  fades?: MaskFades;
  /** 画到屏幕上时给：「模糊」一帧算一点、算好了缓着换（见 frostLayer.ts）。导出不给，一口气算完 */
  frost?: FrostScreen;
  /** 「模糊」的每块和挨着的几块合起来的外框，按 id（见 `frostAreas`）。没有这个样式的是空的 */
  areas: ReadonlyMap<string, Rect>;
  /** 别的样式的打码块：「模糊」不看它们盖住的地方（见 `frostCovers`）。没有「模糊」的是空的 */
  covers: readonly Cover[];
  /** 正在画、还没落到这一层的那块。它也在 `masks` 里（别的打码取颜色、看角时要算上它），只是放大镜的圆里先不画 */
  drafting?: Mask | null;
  /** 打码块四周多盖几个像素。放大镜里用：放大时相邻像素之间要过渡，挨着边的那两排会淡淡地透出来 */
  bleed?: number;
}

/** 挨在一起的几块打码：颜色一起取，叠着涂几笔、一行行盖过去都看不出接缝 */
export interface MaskGroup {
  masks: readonly Mask[];
  /** 合起来的外框 */
  area: Rect;
}

export function maskGroups(masks: readonly Mask[], scale: number): Map<string, MaskGroup> {
  const list = masks.filter(followsRim);
  const boxes = clusterBoxes(list.map((m) => outset(annotationBounds(m))), 4 * scale);
  const groups = new Map<Rect, Mask[]>();
  // 同一片的拿到的是同一个外框对象
  list.forEach((m, i) => groups.set(boxes[i]!, [...(groups.get(boxes[i]!) ?? []), m]));
  return new Map(list.map((m, i) => [m.id, { masks: groups.get(boxes[i]!)!, area: boxes[i]! }]));
}

/** 挨在一起的「模糊」合起来多大：一张大脸分好几笔涂的，照整张脸的大小定糊得多重 */
export function frostAreas(masks: readonly Mask[], scale: number): Map<string, Rect> {
  const list = masks.filter((m) => m.mode === 'frost');
  const boxes = list.length ? clusterBoxes(list.map((m) => outset(annotationBounds(m))), 4 * scale) : [];
  return new Map(list.map((m, i) => [m.id, boxes[i]!]));
}

/**
 * 「模糊」不许看的地方：别的样式盖着的。不管谁叠在上面：把一块用纯色盖住了，再在上面（或者先在底下）放一块模糊，
 * 不能又看出底下哪里有字
 */
export const frostCovers = (masks: readonly Mask[]): Cover[] =>
  masks
    .filter((m) => m.mode !== 'frost')
    .map((m) => {
      const shape = m.kind === 'mosaicRect' ? shapeOf(m) : { points: m.points, width: m.brushSize + SPILL * 2 };
      return { key: shapeKey(m), shape, bounds: shapeBounds(shape) };
    });

// ───────────────────────── 打码 ─────────────────────────
//
// 颜色怎么来的、为什么推不回去，见 veil.ts（「模糊」见 frost.ts）。这里只管画：看一圈四周的颜色，定下底色，再铺一片（柔和）或者
// 一格格（方格）。画出来的每一步都是不透明的。

/** 往外凑到整数像素：半个像素的边盖不严，会淡淡地透出底下的一行 */
function outset(r: Rect): Rect {
  const x = Math.floor(r.x);
  const y = Math.floor(r.y);
  return { x, y, width: Math.ceil(r.x + r.width) - x, height: Math.ceil(r.y + r.height) - y };
}
const shapeOf = (m: Mask): MaskShape => (m.kind === 'mosaicRect' ? { rect: outset(m.rect) } : { points: m.points, width: m.brushSize });

/** 一片打码算好的东西。同一片里的几块、滚动时的每一帧都用同一份 */
interface Look {
  tone: Tone;
  /** 照片上那片底色，按算得多细存（柔和的细一点） */
  fields: Map<number, Field>;
  /** 柔和：照片上放大着画的那张小图 */
  soft?: AnyCanvas;
  /** 方格：一格一个像素，按哪几格存。几十块都重画时（滚动），一块块新建画布最慢 */
  tiles: Map<string, AnyCanvas>;
}
const newLook = (tone: Tone): Look => ({ tone, fields: new Map(), tiles: new Map() });

/** 按图存：换了图（像素源换了），以前的自然就不要了 */
let looks = new WeakMap<PixelSource, { kept: Map<string, Look>; live: Map<string, Look> }>();
/**
 * 最多存几份。一屏看得到的打码块要都放得下：满了就全扔掉，放不下的话每画一遍都从头取一轮色。长截图自动打码能有几百块，缩到整张看
 * 时全看得到。一份通常几 K，照片上很大的一块一百多 K，存满了多半也就十来兆
 */
const MAX_LOOKS = 2000;
/** 拖着画时留几份：停下来、缓着换颜色的那十来帧里形状没变，不用重新取色；挨着的那几块也要算一份 */
const MAX_LIVE = 8;
const MAX_TILES = 64;
/** 方格那张网上每一格是哪一档，算一次一直用 */
let levels: { seed: number; data: Uint8Array } | null = null;
/** 涂抹用的底板，反复用同一块 */
let strokeBoard: AnyCanvas | null = null;
/** 涂抹一次最多处理这么高的一条：几万行的长图导出时底板也只有这么大 */
const BAND = 2048;

/** 换图、截图结束、关编辑窗口时放掉（整屏涂抹过的话底板有几十兆） */
export function releaseVeils() {
  releaseFrost();
  looks = new WeakMap();
  if (strokeBoard) {
    strokeBoard.width = 0;
    strokeBoard.height = 0;
  }
  strokeBoard = null;
}

/** 认形状用的一小串：挪了、改了大小就变 */
const shapeKey = (m: Mask) => {
  const b = annotationBounds(m);
  return `${m.id},${b.x},${b.y},${b.width},${b.height}${m.kind === 'mosaic' ? `,${m.points.length}` : ''}`;
};

function lookOf(env: PaintEnv, group: MaskGroup): Look {
  const src = env.bg.pixels;
  if (!src) return newLook(NEUTRAL);
  const { area } = group;
  // 看得到的一圈只有几个点宽，离得远的打码块、选区的边碰不着，变了也不用重算
  const m = 10 * env.scale;
  const around = { x: area.x - m, y: area.y - m, width: area.width + m * 2, height: area.height + m * 2 };
  const near = env.masks.filter((o) => intersect(annotationBounds(o), around));
  const key = [...near.map(shapeKey), env.scale, frameKey(env.frame, around)].join('|');
  let known = looks.get(src);
  if (!known) looks.set(src, (known = { kept: new Map(), live: new Map() }));
  const { kept, live } = known;
  let look = kept.get(key) ?? live.get(key);
  if (!look) {
    const patches = group.masks.flatMap((o) => rimPatches(shapeOf(o), env.scale));
    let samples: Uint8ClampedArray;
    try {
      samples = src.samplePatches(patches.map((p) => p.rect), PATCH);
    } catch {
      // 读不到像素（内存不够）：不能抛出去，这一块和后面还没画的就全露着了。用灰的盖，下次再试
      return newLook(NEUTRAL);
    }
    look = newLook(toneOf(patches, samples, near.map(shapeOf), env.frame, env.scale));
    if (env.live) {
      if (live.size >= MAX_LIVE) live.delete(live.keys().next().value!);
      live.set(key, look);
    }
  }
  if (!env.live && !kept.has(key)) {
    if (kept.size >= MAX_LOOKS) kept.clear();
    kept.set(key, look);
  }
  return look;
}

const css = (c: Rgb, alpha = 1) => `rgba(${Math.round(c[0])},${Math.round(c[1])},${Math.round(c[2])},${alpha})`;

/** 照片上那片底色：最长边 `max` 格，四周多算一圈，放大时边上才有邻居可以过渡 */
function fieldOf(look: Look, area: Rect, scale: number, max: number): Field | null {
  if (look.tone.flat) return null;
  let field = look.fields.get(max);
  if (!field) {
    const cell = Math.max(6 * scale, Math.max(area.width, area.height) / max);
    const cols = Math.max(1, Math.round(area.width / cell));
    const rows = Math.max(1, Math.round(area.height / cell));
    const mx = area.width / cols;
    const my = area.height / rows;
    field = { x: area.x - mx / 2, y: area.y - my / 2, mx, my, w: cols + 2, h: rows + 2, data: new Float32Array((cols + 2) * (rows + 2) * 3) };
    for (let j = 0, o = 0; j < field.h; j += 1) for (let i = 0; i < field.w; i += 1, o += 3) field.data.set(colorAt(look.tone, field.x + i * mx, field.y + j * my, scale), o);
    look.fields.set(max, field);
  }
  return field;
}

/** 小图挪过明暗的样子，RGBA。`lift`：图上 y 这个高度挪多少 */
function litField(f: Field, lift: (y: number) => number): Uint8ClampedArray {
  const out = new Uint8ClampedArray(f.w * f.h * 4);
  for (let j = 0, p = 0, o = 0; j < f.h; j += 1) {
    const by = lift(f.y + j * f.my);
    for (let i = 0; i < f.w; i += 1, p += 3, o += 4) {
      out.set(lighten([f.data[p]!, f.data[p + 1]!, f.data[p + 2]!], by), o);
      out[o + 3] = 255;
    }
  }
  return out;
}

/** 像素 → 一张小画布。内存不够时建画布、建像素都可能抛错：没画成就是 null，底下先铺的那层实色还在 */
function bitmapOf(w: number, h: number, data: Uint8ClampedArray): AnyCanvas | null {
  try {
    const canvas = createCanvas(w, h);
    const ctx = context2d(canvas);
    if (!ctx) return null;
    const image = ctx.createImageData(w, h);
    image.data.set(data);
    ctx.putImageData(image, 0, 0);
    return canvas;
  } catch {
    return null;
  }
}

/** 正在画的一块打码：颜色从哪来、现在画成什么样 */
interface Job {
  env: PaintEnv;
  look: Look;
  /** 这一片（挨着的几块）、这一块的外框 */
  area: Rect;
  own: Rect;
  /** 现在该画的样子 */
  paint: Paint;
  /** 颜色已经到位：用得上存着的小图。换到一半的每帧都不一样，不存 */
  settled: boolean;
  /** 给「模糊」垫底：一直用快的放大。不然拖着和松手以后差那 1 级，会看出一跳 */
  under?: boolean;
}

/** 柔和：图上 y 这个高度挪多少明暗 */
const softLift = (tone: Tone, area: Rect, scale: number, y: number) =>
  liftOf(softShade(tone, Math.max(0, Math.min(1, (y - area.y) / area.height)), area.height / scale), tone.up);

/** 柔和：平底上就是一片（大块的上下有一点渐变），照片上是四周颜色调出来的一片 */
function paintSoft(ctx: Ctx, { env, look, area, own, paint, settled, under }: Job, vis: Rect) {
  const [top, low] = paint.lifts as [number, number];
  const { field } = paint;
  if (!field) {
    const g = ctx.createLinearGradient(0, own.y, 0, own.y + own.height);
    g.addColorStop(0, css(lighten(paint.base, top)));
    g.addColorStop(1, css(lighten(paint.base, low)));
    ctx.fillStyle = g;
    ctx.fillRect(vis.x, vis.y, vis.width, vis.height);
    return;
  }
  // 先铺一层实的：小图没建成也不会露出原图
  ctx.fillStyle = css(lighten(paint.base, (top + low) / 2));
  ctx.fillRect(vis.x, vis.y, vis.width, vis.height);
  let canvas = settled ? look.soft : undefined;
  if (!canvas) {
    const lift = settled ? (y: number) => softLift(look.tone, area, env.scale, y) : (y: number) => top + (low - top) * Math.max(0, Math.min(1, (y - own.y) / own.height));
    canvas = bitmapOf(field.w, field.h, litField(field, lift)) ?? undefined;
    if (!canvas) return;
    if (settled) look.soft = canvas;
  }
  ctx.imageSmoothingEnabled = true;
  // 拖着的时候用快的放大：5K 图上 Chromium 的 high 一帧要两百多毫秒。看着最多差 1 级
  ctx.imageSmoothingQuality = env.live || !settled || under ? 'low' : 'high';
  ctx.drawImage(canvas, field.x - field.mx / 2, field.y - field.my / 2, field.w * field.mx, field.h * field.my);
}

/** 网上每一格是哪一档，一格一个数 */
function levelsOf(seed: number): Uint8Array {
  if (levels?.seed !== seed) {
    const data = new Uint8Array(CELL_PERIOD * CELL_PERIOD);
    for (let j = 0, o = 0; j < CELL_PERIOD; j += 1) for (let i = 0; i < CELL_PERIOD; i += 1, o += 1) data[o] = cellLevel(seed, i, j);
    levels = { seed, data };
  }
  return levels.data;
}

/** 方格的小图，一格一个像素：第 (x0, y0) 格起 w×h 格。照片上每一格的颜色取自它正中间那一点 */
function cellBitmap({ base, field, lifts }: Paint, seed: number, m: number, x0: number, y0: number, w: number, h: number): AnyCanvas | null {
  const level = levelsOf(seed);
  const data = new Uint8ClampedArray(w * h * 4).fill(255);
  const wrap = (v: number) => ((v % CELL_PERIOD) + CELL_PERIOD) % CELL_PERIOD;
  const column = Int32Array.from({ length: w }, (_, i) => wrap(x0 + i));
  if (!field) {
    // 平底上就三种颜色，一格一次写四个字节
    const shades = new Uint32Array(new Uint8Array(lifts.flatMap((d) => [...lighten(base, d), 255])).buffer);
    const out = new Uint32Array(data.buffer);
    for (let j = 0, o = 0; j < h; j += 1) {
      const line = wrap(y0 + j) * CELL_PERIOD;
      for (let i = 0; i < w; i += 1, o += 1) out[o] = shades[level[line + column[i]!]!]!;
    }
    return bitmapOf(w, h, data);
  }
  const maps = lifts.map((d) => litField(field, () => d));
  // 每一列的中心落在小图的哪两格之间。先算好：5K 图全屏有三四万格，拖着时每帧都要算一遍
  const from = new Int32Array(w);
  const part = new Float32Array(w);
  for (let i = 0; i < w; i += 1) {
    const u = Math.max(0, Math.min(field.w - 1.001, ((x0 + i + 0.5) * m - field.x) / field.mx));
    from[i] = Math.floor(u) * 3;
    part[i] = u - Math.floor(u);
  }
  // 每一行先上下混好，三档各一行，一行里就只用左右混
  const size = field.w * 3;
  const rows = new Float32Array(size * maps.length);
  for (let j = 0, o = 0; j < h; j += 1) {
    const v = Math.max(0, Math.min(field.h - 1.001, ((y0 + j + 0.5) * m - field.y) / field.my));
    const b = v - Math.floor(v);
    maps.forEach((map, n) => {
      let p = Math.floor(v) * field.w * 4;
      const below = field.w * 4;
      for (let i = n * size; i < (n + 1) * size; i += 3, p += 4) for (let k = 0; k < 3; k += 1) rows[i + k] = map[p + k]! * (1 - b) + map[p + below + k]! * b;
    });
    const line = wrap(y0 + j) * CELL_PERIOD;
    for (let i = 0; i < w; i += 1, o += 4) {
      const p = level[line + column[i]!]! * size + from[i]!;
      const a = part[i]!;
      data[o] = rows[p]! + (rows[p + 3]! - rows[p]!) * a;
      data[o + 1] = rows[p + 1]! + (rows[p + 4]! - rows[p + 1]!) * a;
      data[o + 2] = rows[p + 2]! + (rows[p + 5]! - rows[p + 2]!) * a;
    }
  }
  return bitmapOf(w, h, data);
}

/** 方格：图上铺着一张固定的网（见 cellSize），这一块盖到哪就露出哪几格。一格一个像素，不平滑地放大 */
function paintCells(ctx: Ctx, { env, look, own, paint, settled }: Job, vis: Rect) {
  const m = cellSize(env.scale);
  // 先铺一层实的：小图没建成也不会露出原图
  ctx.fillStyle = css(lighten(paint.base, paint.lifts[1]!));
  ctx.fillRect(vis.x, vis.y, vis.width, vis.height);
  // 要存起来反复用的算一整块（滚动、放大镜都用它），每帧都变的只算看得到的。四周多一格：放大镜里每边要多盖几个像素
  const r = settled && !env.live ? own : vis;
  const x0 = Math.floor(r.x / m) - 1;
  const y0 = Math.floor(r.y / m) - 1;
  const w = Math.ceil((r.x + r.width) / m) + 1 - x0;
  const h = Math.ceil((r.y + r.height) / m) + 1 - y0;
  const key = [env.seed, x0, y0, w, h].join();
  let canvas = settled ? look.tiles.get(key) : undefined;
  if (!canvas) {
    canvas = cellBitmap(paint, env.seed, m, x0, y0, w, h) ?? undefined;
    if (!canvas) return;
    if (settled) {
      if (look.tiles.size >= MAX_TILES) look.tiles.clear();
      look.tiles.set(key, canvas);
    }
  }
  ctx.imageSmoothingEnabled = false;
  // 编辑窗口缩放时，格子的边会正好压在屏幕像素的正中间，算左边那格还是右边那格全看误差，拖着时那一条线就来回闪。
  // 挪开一丁点就不会正好压上；没缩放时边在像素之间，挪这点看不出来
  const nudge = 1 / 32;
  ctx.drawImage(canvas, x0 * m + nudge, y0 * m + nudge, w * m, h * m);
}

/**
 * 四个角哪几个是圆的（左上、右上、右下、左下）。圆角切掉的小角用底色补上，看着就是原来的底。照片上没有哪种颜色补上去
 * 看不出来，用直角。挨着、叠着别的打码块的那个角也用直角：补底色会在那块上留下一个小缺口，不补又会露。角外面是另一种
 * 底色的也用直角（见 plainAt）。拖着时会在圆和直之间换来换去，怎么不闪见 maskFade.ts 的 mixPaint
 */
function roundOf(a: Mask, own: Rect, tone: Tone, env: PaintEnv): number[] {
  if (a.kind !== 'mosaicRect') return [];
  if (!tone.flat) return [0, 0, 0, 0];
  const others = env.masks.filter((o) => o !== a).map((o) => outset(annotationBounds(o)));
  const q = Math.min(Math.ceil(cornerOf(own, env.scale)) + 1, own.width, own.height);
  const { x, y, width: w, height: h } = own;
  return ([[0, 0], [1, 0], [1, 1], [0, 1]] as const).map(([i, j]) => {
    const corner = { x: x + i * (w - q) - 1, y: y + j * (h - q) - 1, width: q + 2, height: q + 2 };
    return plainAt(tone, x + i * w, y + j * h) && !others.some((o) => intersect(o, corner)) ? 1 : 0;
  });
}
/** 圆角多大：小条不能圆成药丸 */
const cornerOf = (r: Rect, scale: number) => Math.min(MASK_RADIUS * scale, Math.min(r.width, r.height) * 0.3);

/** 颜色跟着四周走的一块，该画成什么样 */
function jobOf(a: Mask, env: PaintEnv): Omit<Job, 'settled'> {
  const own = outset(annotationBounds(a));
  const group = env.groups.get(a.id) ?? { masks: [a], area: own };
  const { area } = group;
  const look = lookOf(env, group);
  const { tone } = look;
  const soft = a.mode === 'blur';
  const lifts = soft ? [own.y, own.y + own.height].map((y) => softLift(tone, area, env.scale, y)) : cellShades(tone).map((k) => liftOf(k, tone.up));
  return { env, look, area, own, paint: { base: tone.base, field: fieldOf(look, area, env.scale, soft ? 96 : 32), lifts, round: roundOf(a, own, tone, env) } };
}
/** 画在屏幕上的这一块，是不是该换颜色、换角了 */
export const maskTurned = (a: Mask, env: PaintEnv) => followsRim(a) && !!env.fades?.differs(a.id, jobOf(a, env).paint);

/** 一块打码的里面怎么画。框、涂抹、四边盖严、放大镜都在 drawMask 里，加样式只用给出这几样 */
interface Skin {
  /** 底下先铺的一层实色，圆角切掉的小角也用它补 */
  under: Rgb;
  /** 四个角哪几个是圆的（1 圆，0 直，中间是换到一半）。涂抹的不看 */
  round: readonly number[];
  /** 把 `vis`（图上的坐标）画满，每个像素都要不透明 */
  fill: (ctx: Ctx, vis: Rect) => void;
}

/**
 * 模糊：露出那张固定在图上的假模糊图（见 frost.ts）。没算好的、图上没有的地方先铺「柔和」。直角：墨迹到边上就淡没了，
 * 平底上本来就看不出框
 */
function frostSkin(a: Mask, env: PaintEnv): Skin {
  const own = outset(annotationBounds(a));
  let soft: Omit<Job, 'settled'> | null = null;
  // 平时用不到：框选的、算好了的就不去看四周
  const softly = () => (soft ??= jobOf({ ...a, mode: 'blur' }, env));
  // 垫底的颜色也缓着换：拖过不同底色的地方，直接换会一跳一跳的
  const now = () => {
    const job = softly();
    const paint = env.fades?.step(a.id, job.paint, job.own) ?? job.paint;
    return { ...job, paint, settled: paint === job.paint, under: true };
  };
  const under = (ctx: Ctx, vis: Rect) => paintSoft(ctx, now(), vis);
  const base = a.kind === 'mosaicRect' ? NEUTRAL.base : softly().paint.base;
  const px = env.bg.pixels;
  if (!px) return { under: base, round: [], fill: under };
  const { width, height } = env.areas.get(a.id) ?? own;
  // 只有挨着的才用得着
  const near = { x: own.x - 2, y: own.y - 2, width: own.width + 4, height: own.height + 4 };
  const mask = {
    id: a.id,
    box: a.kind === 'mosaicRect' ? own : null,
    others: env.masks.filter((o) => o !== a && intersect(annotationBounds(o), near)).map((o) => outset(annotationBounds(o))),
    short: Math.min(width, height),
  };
  const job = { px, frame: env.frame, covers: env.covers, scale: env.scale, seed: env.seed };
  return { under: base, round: [], fill: (ctx, vis) => drawFrost(ctx, job, vis, mask, under, env.frost ?? null) };
}

/** 图案固定在图上、不看四周的样式，在最前面直接返回自己的那份就行：没有颜色要换，用不着 `fades` */
function skinOf(a: Mask, env: PaintEnv): Skin {
  if (a.mode === 'frost') return frostSkin(a, env);
  const job = jobOf(a, env);
  const paint = env.fades?.step(a.id, job.paint, job.own) ?? job.paint;
  const now: Job = { ...job, paint, settled: paint === job.paint };
  return { under: paint.base, round: paint.round, fill: (ctx, vis) => (a.mode === 'blur' ? paintSoft(ctx, now, vis) : paintCells(ctx, now, vis)) };
}

/**
 * 涂满一个框，边往外凑到画布上的整格。放大镜里是缩放着画的，框的边会落在半个像素上，这时 WebKit 会漏：两块纯色叠着，
 * 它觉得先画的那块有一截反正要被后一块盖住，省掉不画，可后一块的边上那一排只盖了一点，原图就整排露出来
 */
function fillPixels(ctx: Ctx, r: Rect) {
  const { a: k, e, f } = ctx.getTransform();
  const box = outset({ x: r.x * k + e, y: r.y * k + f, width: r.width * k, height: r.height * k });
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.fillRect(box.x, box.y, box.width, box.height);
}

/** 往外凑到画布上的整像素，返回的还是图上的坐标 */
function onPixels(ctx: Ctx, r: Rect): Rect {
  const { a: k, e, f } = ctx.getTransform();
  // 已经在整数上的，算出来会差一点点零头，不能又多凑一格
  const x = Math.floor(r.x * k + e + 1e-4);
  const y = Math.floor(r.y * k + f + 1e-4);
  const right = Math.ceil((r.x + r.width) * k + e - 1e-4);
  const low = Math.ceil((r.y + r.height) * k + f - 1e-4);
  return { x: (x - e) / k, y: (y - f) / k, width: (right - x) / k, height: (low - y) / k };
}

/**
 * 框选的一块。`box` 已经凑到画布的整像素（见 onPixels）：编辑窗口缩放时框的边会落在半个像素上，两块挨着的各盖一半，中间就
 * 淡淡地透出一条原图
 */
function drawBox(ctx: Ctx, box: Rect, env: PaintEnv, skin: Skin) {
  const k = ctx.getTransform().a;
  // 缩放时多画一个画布像素：看得到的范围的边也可能落在半个像素上
  const m = k === 1 ? 0 : 1 / k;
  const { visible: v } = env;
  const seen = intersect(box, { x: v.x - m, y: v.y - m, width: v.width + m * 2, height: v.height + m * 2 });
  if (!seen) return;
  const vis = outset(seen);
  // 先铺一层实的：后面哪一步没画成，留下的也是盖严的一块
  ctx.fillStyle = css(skin.under);
  ctx.fillRect(seen.x, seen.y, seen.width, seen.height);
  // 整个框都要盖严，圆角切掉的小角也不能露出底下的东西：先补上，再画圆角的一块（哪几个角圆见 roundOf）
  const r = cornerOf(box, env.scale);
  const q = Math.min(Math.ceil(r) + 1, box.width, box.height);
  const right = box.x + box.width - q;
  const low = box.y + box.height - q;
  // 圆角、直角换到一半：先整个铺满，角上再淡淡地盖一层底色
  if (skin.round.some((n) => n > 0 && n < 1)) {
    ctx.save();
    ctx.beginPath();
    ctx.rect(box.x, box.y, box.width, box.height);
    ctx.clip();
    skin.fill(ctx, vis);
    ctx.restore();
  }
  const radii = ([[box.x, box.y], [right, box.y], [right, low], [box.x, low]] as const).map(([x, y], i) => {
    const n = skin.round[i] ?? 0;
    if (!n) return 0;
    ctx.fillStyle = css(skin.under, n);
    ctx.fillRect(x, y, q, q);
    return r;
  });
  ctx.beginPath();
  ctx.roundRect(box.x, box.y, box.width, box.height, radii);
  ctx.clip();
  skin.fill(ctx, vis);
}

function drawMask(ctx: Ctx, a: Mask, env: PaintEnv) {
  const bleed = env.bleed ?? 0;
  const own = annotationBounds(a);
  const box = outset({ x: own.x - bleed, y: own.y - bleed, width: own.width + bleed * 2, height: own.height + bleed * 2 });
  const brush = a.kind === 'mosaic' ? a.brushSize + (bleed + SPILL) * 2 : 0;
  const seen = intersect(box, env.visible);
  if (!seen || (a.kind === 'mosaicRect' && (a.rect.width < 1 || a.rect.height < 1))) return;
  const vis = outset(seen);
  if (a.mode === 'solid') {
    ctx.fillStyle = ctx.strokeStyle = a.color ?? MASK_COLOR;
    if (a.kind === 'mosaic') {
      // 描两遍：WebKit 描粗线时，拐弯的地方偶尔有一个像素只有 254/255 那么实（别的样子本来就先铺了一层底）
      strokeBrush(ctx, a.points, brush);
      return strokeBrush(ctx, a.points, brush);
    }
    return fillPixels(ctx, box);
  }
  const skin = skinOf(a, env);
  if (a.kind === 'mosaicRect') {
    drawBox(ctx, onPixels(ctx, box), env, skin);
    return;
  }
  // 涂抹：先直接描一遍底色。底板要是没建成（太大、内存不够），留下的也是盖严实的一笔
  ctx.fillStyle = ctx.strokeStyle = css(skin.under);
  strokeBrush(ctx, a.points, brush);
  for (let top = vis.y; top < vis.y + vis.height; top += BAND) {
    const band = { ...vis, y: top, height: Math.min(BAND, vis.y + vis.height - top) };
    const board = (strokeBoard ??= createCanvas(band.width, band.height));
    if (board.width < band.width) board.width = band.width;
    if (board.height < band.height) board.height = band.height;
    const b = context2d(board);
    if (!b) return;
    // 在底板上描出这一笔，颜色只画在笔画上面，再整个贴回去：边是顺滑的圆头，不是一格格的锯齿
    b.setTransform(1, 0, 0, 1, 0, 0);
    b.globalCompositeOperation = 'source-over';
    // 底板是反复用的，比这一条大：多清几个像素。放大镜里贴回去要放大，会带上旁边上一笔剩下的颜色，边上多出一道淡线
    b.clearRect(0, 0, band.width + 4, band.height + 4);
    b.setTransform(1, 0, 0, 1, -band.x, -band.y);
    b.fillStyle = b.strokeStyle = css(skin.under);
    strokeBrush(b, a.points, brush);
    b.globalCompositeOperation = 'source-atop';
    skin.fill(b, band);
    ctx.drawImage(board, 0, 0, band.width, band.height, band.x, band.y, band.width, band.height);
  }
}

/** 涂抹的一笔：鼠标经过的地方，圆头粗线。直接连采样点，不抹成曲线（抹过的线会切掉拐角，漏出没盖住的） */
function strokeBrush(ctx: Ctx, points: readonly Point[], width: number) {
  const p0 = points[0];
  if (!p0) return;
  ctx.beginPath();
  // 几个点都在同一处也算点了一下：长度是零的线，浏览器什么都不画，那就一点也没盖住
  if (points.every((p) => p.x === p0.x && p.y === p0.y)) {
    ctx.arc(p0.x, p0.y, width / 2, 0, Math.PI * 2);
    ctx.fill();
    return;
  }
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.lineWidth = width;
  ctx.moveTo(p0.x, p0.y);
  for (let i = 1; i < points.length; i += 1) ctx.lineTo(points[i]!.x, points[i]!.y);
  ctx.stroke();
}

/** 文字块排版：按框宽自动换行。英文按词断，中日韩按字断。 */
export function wrapLabel(text: string, fontSize: number, maxWidth: number, bold = false): string[] {
  measureCtx ??= context2d(createCanvas(1, 1));
  const ctx = measureCtx;
  if (!ctx) return [text];
  ctx.font = textFont({ fontSize, bold });
  const out: string[] = [];
  for (const para of text.split('\n')) {
    // 词：连续的拉丁字母数字算一个，其他字符（汉字、标点、空格）各算一个
    const tokens = para.match(/[A-Za-z0-9\u00C0-\u024F'’-]+|\s+|./gu) ?? [''];
    let line = '';
    for (const tok of tokens) {
      const next = line + tok;
      // 句读、后括号不放在行首（"）和三种……" "，重启"）：挂在上一行末尾，宁可略超出一点
      if (line && ctx.measureText(next).width > maxWidth && !CLOSING.test(tok)) {
        out.push(line.trimEnd());
        line = tok.trimStart();
        // 单个词就比框宽：硬拆。按整字（码点）拆，每次至少拿走一个字：
        // 框比一个字还窄（窄格子译成中文、选区只框住半块）时，以前这里拆出空串、line 原样不变，
        // 死循环一直往 out 里塞空串 —— 网页卡死、内存涨到好几 GB。一个字都放不下就让它超出框
        while (line && ctx.measureText(line).width > maxWidth) {
          const chars = Array.from(line);
          if (chars.length <= 1) break;
          // 二分找放得下的最多字数（以前从 L-1 一个个往下减着量，超长的词是 O(L²) 次量字）。
          // 至少 1 个字，最多 L-1 个（整段已知放不下）
          let lo = 1;
          let hi = chars.length - 1;
          while (lo < hi) {
            const mid = (lo + hi + 1) >> 1;
            if (ctx.measureText(chars.slice(0, mid).join('')).width > maxWidth) hi = mid - 1;
            else lo = mid;
          }
          const n = lo;
          out.push(chars.slice(0, n).join(''));
          line = chars.slice(n).join('');
        }
      } else {
        line = next;
      }
    }
    out.push(line.trimEnd());
  }
  return out;
}

export const LABEL_LINE_HEIGHT = 1.28;

/** 不能出现在行首的标点 */
const CLOSING = /^[，。、；：！？）》」』】〉”’,.;:!?)\]}%]$/u;

/** 文字块每行的位置：字少就在框里竖直居中（top：原文是好几行的段落，从顶上排，和原文第一行对齐），
 *  多了从顶上排（超出的部分照画，不裁）；center：原文在按钮里居中，每行水平居中 */
export function labelLayout(a: Extract<Annotation, { kind: 'label' }>): { lines: { text: string; x: number; y: number; width: number }[]; lh: number; pad: number } {
  const r = a.rect;
  const pad = Math.max(1, a.fontSize * 0.08);
  const lines = wrapLabel(a.text, a.fontSize, r.width - pad * 2, a.bold);
  const lh = a.fontSize * LABEL_LINE_HEIGHT;
  const total = lines.length * lh;
  const top = total < r.height && !a.top ? r.y + (r.height - total) / 2 : r.y;
  measureCtx ??= context2d(createCanvas(1, 1));
  if (measureCtx) measureCtx.font = textFont({ fontSize: a.fontSize, bold: !!a.bold });
  return {
    lh,
    pad,
    lines: lines.map((text, i) => {
      const width = measureCtx?.measureText(text).width ?? 0;
      const x = a.center ? r.x + Math.max(pad, (r.width - width) / 2) : r.x + pad;
      return { text, x, y: top + i * lh, width };
    }),
  };
}

/** 译文显现动画一块的时长（毫秒），见 drawLabel 的 progress */
export const LABEL_REVEAL_MS = 640;

/** progress < 1：正在显现。底色一开始就铺满（盖住原文），字一行接一行由虚到实、从下面一点浮上来 */
function drawLabel(ctx: Ctx, a: Extract<Annotation, { kind: 'label' }>, progress = 1) {
  const r = a.rect;
  ctx.fillStyle = a.bg;
  ctx.fillRect(r.x, r.y, r.width, r.height);
  const { lines, lh } = labelLayout(a);
  ctx.font = textFont({ fontSize: a.fontSize, bold: !!a.bold });
  ctx.textBaseline = 'middle';
  ctx.fillStyle = a.color;
  if (progress >= 1) {
    lines.forEach((line) => ctx.fillText(line.text, line.x, line.y + lh / 2));
    return;
  }
  // 多行时后一行比前一行晚一点起步，总时长不变
  const n = lines.length;
  const lag = n > 1 ? Math.min(0.14, 0.42 / (n - 1)) : 0;
  lines.forEach((line, i) => {
    const q = Math.min(1, Math.max(0, (progress - i * lag) / (1 - (n - 1) * lag)));
    if (q <= 0) return;
    const e = 1 - (1 - q) ** 4;
    ctx.globalAlpha = e;
    ctx.filter = e < 0.995 ? `blur(${((1 - e) * a.fontSize * 0.28).toFixed(2)}px)` : 'none';
    ctx.fillText(line.text, line.x, line.y + lh / 2 + (1 - e) * a.fontSize * 0.24);
  });
  ctx.globalAlpha = 1;
  ctx.filter = 'none';
}

/** 虚线 / 点线。点线用圆头的零长线段画成一个个圆点 */
function applyDash(ctx: Ctx, dash: Dash | undefined, lineWidth: number) {
  if (dash === 'dashed') ctx.setLineDash([lineWidth * 3, lineWidth * 2]);
  else if (dash === 'dotted') {
    ctx.lineCap = 'round';
    ctx.setLineDash([0.01, lineWidth * 2]);
  } else ctx.setLineDash([]);
}

/** 实心三角箭头头，尖在 tip，沿 (ux, uy) 方向 */
function arrowHead(ctx: Ctx, tip: Point, ux: number, uy: number, len: number, half: number) {
  const bx = tip.x - ux * len;
  const by = tip.y - uy * len;
  ctx.beginPath();
  ctx.moveTo(tip.x, tip.y);
  ctx.lineTo(bx - uy * half, by + ux * half);
  ctx.lineTo(bx + uy * half, by - ux * half);
  ctx.closePath();
  ctx.fill();
}

/** 直线、双向箭头、虚线 / 点线的箭头：一根等宽的线，两头按需要加三角 */
function drawLineArrow(ctx: Ctx, a: Extract<Annotation, { kind: 'arrow' }>) {
  const dx = a.to.x - a.from.x;
  const dy = a.to.y - a.from.y;
  const len = Math.hypot(dx, dy);
  if (len < 1) return;
  const ux = dx / len;
  const uy = dy / len;
  const w = a.lineWidth;
  const headEnd = a.style !== 'line';
  const headStart = a.style === 'double';
  let headLen = Math.max(w * 3.6, 8);
  let headHalf = Math.max(w * 1.8, 4);
  const heads = (headEnd ? 1 : 0) + (headStart ? 1 : 0);
  if (heads && headLen * heads > len * 0.8) {
    const k = (len * 0.8) / (headLen * heads);
    headLen *= k;
    headHalf *= k;
  }
  // 线身让开箭头头，免得虚线的一截从三角尖上戳出来
  const from = headStart ? { x: a.from.x + ux * headLen * 0.8, y: a.from.y + uy * headLen * 0.8 } : a.from;
  const to = headEnd ? { x: a.to.x - ux * headLen * 0.8, y: a.to.y - uy * headLen * 0.8 } : a.to;
  ctx.strokeStyle = a.color;
  ctx.fillStyle = a.color;
  ctx.lineWidth = w;
  ctx.lineCap = 'round';
  applyDash(ctx, a.dash, w);
  ctx.beginPath();
  ctx.moveTo(from.x, from.y);
  ctx.lineTo(to.x, to.y);
  ctx.stroke();
  ctx.setLineDash([]);
  if (headEnd) arrowHead(ctx, a.to, ux, uy, headLen, headHalf);
  if (headStart) arrowHead(ctx, a.from, -ux, -uy, headLen, headHalf);
}

function drawArrow(ctx: Ctx, a: Extract<Annotation, { kind: 'arrow' }>) {
  if (a.style === 'line' || a.style === 'double' || (a.dash && a.dash !== 'solid')) {
    drawLineArrow(ctx, a);
    return;
  }
  const dx = a.to.x - a.from.x;
  const dy = a.to.y - a.from.y;
  const len = Math.hypot(dx, dy);
  if (len < 1) return;
  // 微信那种"实心三角 + 渐宽尾巴"，不是一根线加两条斜线
  const w = a.style === 'thick' ? a.lineWidth * 1.6 : a.lineWidth;
  const ux = dx / len;
  const uy = dy / len;
  const nx = -uy;
  const ny = ux;
  let headLen = w * 6;
  let headHalf = w * 2;
  if (headLen > len * 0.7) {
    const k = (len * 0.7) / headLen;
    headLen *= k;
    headHalf *= k;
  }
  const tail = Math.max(0.5, w * 0.12);
  const bx = a.to.x - ux * headLen;
  const by = a.to.y - uy * headLen;
  const half = w / 2;
  ctx.beginPath();
  ctx.moveTo(a.from.x + nx * tail, a.from.y + ny * tail);
  ctx.lineTo(bx + nx * half, by + ny * half);
  ctx.lineTo(bx + nx * headHalf, by + ny * headHalf);
  ctx.lineTo(a.to.x, a.to.y);
  ctx.lineTo(bx - nx * headHalf, by - ny * headHalf);
  ctx.lineTo(bx - nx * half, by - ny * half);
  ctx.lineTo(a.from.x - nx * tail, a.from.y - ny * tail);
  ctx.closePath();
  ctx.fillStyle = a.color;
  ctx.fill();
  ctx.lineJoin = 'round';
  ctx.lineWidth = Math.max(1, w * 0.15);
  ctx.strokeStyle = a.color;
  ctx.stroke();
}

/** 二次贝塞尔平滑：相邻采样点的中点作端点、采样点作控制点，线条才是曲线不是折线。 */
function drawPen(ctx: Ctx, a: Extract<Annotation, { kind: 'pen' }>) {
  const pts = a.points;
  if (pts.length === 0) return;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.lineWidth = a.lineWidth;
  ctx.strokeStyle = a.color;
  ctx.fillStyle = a.color;
  if (pts.length === 1) {
    ctx.beginPath();
    ctx.arc(pts[0]!.x, pts[0]!.y, a.lineWidth / 2, 0, Math.PI * 2);
    ctx.fill();
    return;
  }
  ctx.beginPath();
  ctx.moveTo(pts[0]!.x, pts[0]!.y);
  for (let i = 1; i < pts.length - 1; i += 1) {
    const p = pts[i]!;
    const n = pts[i + 1]!;
    ctx.quadraticCurveTo(p.x, p.y, (p.x + n.x) / 2, (p.y + n.y) / 2);
  }
  const last = pts[pts.length - 1]!;
  ctx.lineTo(last.x, last.y);
  ctx.stroke();
}

/** 荧光笔涂抹：整条路径一次描完再半透明，交叠的地方不会越叠越深 */
function drawHighlight(ctx: Ctx, a: Extract<Annotation, { kind: 'highlight' }>) {
  ctx.globalAlpha = HIGHLIGHT_ALPHA;
  drawPen(ctx, { kind: 'pen', id: a.id, points: a.points, color: a.color, lineWidth: a.lineWidth });
}

/** 画布现在放大了几倍。阴影的模糊、偏移不跟着画布的缩放走，要自己乘上去 */
const scaleOf = (ctx: Ctx) => ctx.getTransform().a;

/** 序号：实心圆 + 白描边，编号按圆的底色挑黑字或白字 */
function drawCounter(ctx: Ctx, a: Extract<Annotation, { kind: 'counter' }>) {
  const k = scaleOf(ctx);
  const r = a.size / 2;
  ctx.beginPath();
  ctx.arc(a.at.x, a.at.y, r, 0, Math.PI * 2);
  ctx.fillStyle = a.color;
  ctx.shadowColor = 'rgba(0,0,0,0.3)';
  ctx.shadowBlur = Math.max(1, a.size * 0.12) * k;
  ctx.shadowOffsetY = Math.max(0.5, a.size * 0.04) * k;
  ctx.fill();
  ctx.shadowColor = 'transparent';
  ctx.lineWidth = Math.max(1, a.size * 0.07);
  ctx.strokeStyle = '#fff';
  ctx.stroke();
  const label = formatCounter(a.n, a.numbering);
  // 字多了缩小字号，别撑出圆外
  const base = a.size * 0.56;
  ctx.font = `600 ${base}px ${TEXT_FONT}`;
  const w = ctx.measureText(label).width;
  const fit = Math.min(1, (a.size * 0.78) / Math.max(1, w));
  ctx.font = `600 ${base * fit}px ${TEXT_FONT}`;
  ctx.fillStyle = readableOn(a.color) === 'white' ? '#fff' : 'rgba(0,0,0,0.85)';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(label, a.at.x, a.at.y + a.size * 0.02);
}

/**
 * 聚光灯：在 `area`（选区 / 整张图）里铺一层压暗，再把每个聚光灯框擦掉。几个聚光灯一起画、只压暗一次
 * （各画各的话框和框之间会互相压暗）。必须在别的标注之前画：擦框用的是 destination-out，会把画布上
 * 已有的东西一起擦掉。
 */
export function drawSpotlights(ctx: Ctx, spots: Extract<Annotation, { kind: 'spotlight' }>[], area: Rect) {
  if (!spots.length) return;
  ctx.save();
  ctx.fillStyle = `rgba(0,0,0,${Math.max(...spots.map((s) => s.dim))})`;
  ctx.fillRect(area.x, area.y, area.width, area.height);
  ctx.globalCompositeOperation = 'destination-out';
  ctx.fillStyle = '#000';
  for (const s of spots) ctx.fillRect(s.rect.x, s.rect.y, s.rect.width, s.rect.height);
  ctx.restore();
}

/**
 * 放大镜标注：原处一个细框，旁边一个圆里画放大后的画面，中间连一根线。
 * 圆里显示的是以那块的中心为中心、边长等于那块长边的正方形（不是正方形的那块，短的方向多露一点）。
 */
function drawMagnifier(ctx: Ctx, a: Extract<Annotation, { kind: 'magnifier' }>, env: PaintEnv) {
  const { bg } = env;
  const s = a.source;
  const lw = Math.max(2, a.radius * 0.035);
  // 连线：从框的中心指向圆心，两头都截到边上
  const sx = s.x + s.width / 2;
  const sy = s.y + s.height / 2;
  const dx = a.center.x - sx;
  const dy = a.center.y - sy;
  const len = Math.hypot(dx, dy);
  if (len > a.radius + 2) {
    const ux = dx / len;
    const uy = dy / len;
    // 射线离开框的位置
    const tx = ux ? (s.width / 2) / Math.abs(ux) : Infinity;
    const ty = uy ? (s.height / 2) / Math.abs(uy) : Infinity;
    const t0 = Math.min(tx, ty);
    ctx.beginPath();
    ctx.moveTo(sx + ux * t0, sy + uy * t0);
    ctx.lineTo(a.center.x - ux * a.radius, a.center.y - uy * a.radius);
    ctx.strokeStyle = a.color;
    ctx.lineWidth = lw * 0.75;
    ctx.stroke();
  }
  ctx.strokeStyle = a.color;
  ctx.lineWidth = lw * 0.75;
  ctx.strokeRect(s.x, s.y, s.width, s.height);
  // 圆：先投影，再在圆里画放大的画面
  ctx.save();
  ctx.beginPath();
  ctx.arc(a.center.x, a.center.y, a.radius, 0, Math.PI * 2);
  ctx.shadowColor = 'rgba(0,0,0,0.35)';
  ctx.shadowBlur = a.radius * 0.12 * scaleOf(ctx);
  ctx.shadowOffsetY = a.radius * 0.03 * scaleOf(ctx);
  ctx.fillStyle = '#fff';
  ctx.fill();
  ctx.restore();
  if (bg.bitmap) {
    ctx.save();
    ctx.beginPath();
    ctx.arc(a.center.x, a.center.y, a.radius, 0, Math.PI * 2);
    ctx.clip();
    const side = Math.max(1, s.width, s.height);
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(bg.bitmap, sx - side / 2, sy - side / 2, side, side, a.center.x - a.radius, a.center.y - a.radius, a.radius * 2, a.radius * 2);
    // 放大的是原图：图上打过码的地方在圆里也要盖上（不管谁在上层），不然打了等于没打
    const shown = { x: sx - side / 2, y: sy - side / 2, width: side, height: side };
    const zoom = (a.radius * 2) / side;
    ctx.translate(a.center.x - a.radius, a.center.y - a.radius);
    ctx.scale(zoom, zoom);
    ctx.translate(-shown.x, -shown.y);
    // 圆比框还小时是缩着画的，一个像素里混了原图上好几个：按圆里的像素多盖 3 个
    const bleed = zoom < 1 ? Math.ceil(3 / zoom) : 2;
    for (const mask of env.masks) {
      if (mask === env.drafting) continue;
      ctx.save();
      drawMask(ctx, mask, { ...env, visible: shown, bleed });
      ctx.restore();
    }
    ctx.restore();
  }
  ctx.beginPath();
  ctx.arc(a.center.x, a.center.y, a.radius, 0, Math.PI * 2);
  ctx.lineWidth = lw * 1.6;
  ctx.strokeStyle = '#fff';
  ctx.stroke();
  ctx.lineWidth = lw;
  ctx.strokeStyle = a.color;
  ctx.stroke();
}

/** 放大镜标注的圆默认放在框的哪边、多大：放大两倍，摆在框的右边（右边放不下放左边） */
export function placeMagnifier(source: Rect, area: Rect | null): { center: Point; radius: number } {
  const radius = Math.max(24, Math.max(source.width, source.height));
  const gap = radius * 0.5;
  const cy = source.y + source.height / 2;
  let cx = source.x + source.width + gap + radius;
  if (area && cx + radius > area.x + area.width) cx = source.x - gap - radius;
  if (area) {
    cx = Math.min(Math.max(cx, area.x + radius), area.x + area.width - radius);
  }
  const y = area ? Math.min(Math.max(cy, area.y + radius), area.y + area.height - radius) : cy;
  return { center: { x: cx, y }, radius };
}

/** 测量标签：小圆角色块里写数值，色块用标注的颜色 */
function measureLabel(ctx: Ctx, text: string, at: Point, color: string, size: number) {
  ctx.font = `600 ${size}px ${TEXT_FONT}`;
  const w = ctx.measureText(text).width + size * 0.9;
  const h = size * 1.5;
  ctx.fillStyle = color;
  ctx.beginPath();
  ctx.roundRect(at.x - w / 2, at.y - h / 2, w, h, h / 2);
  ctx.fill();
  ctx.fillStyle = readableOn(color) === 'white' ? '#fff' : 'rgba(0,0,0,0.85)';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, at.x, at.y + size * 0.03);
}

/** 测距离标签上的数值：物理像素，或者按创建时的缩放换算成点 */
export function distanceText(a: Extract<Annotation, { kind: 'distance' }>): string {
  const px = Math.hypot(a.to.x - a.from.x, a.to.y - a.from.y);
  return a.unit === 'pt' ? `${Math.round(px / Math.max(0.1, a.scale))} pt` : `${Math.round(px)} px`;
}

function drawDistance(ctx: Ctx, a: Extract<Annotation, { kind: 'distance' }>) {
  const dx = a.to.x - a.from.x;
  const dy = a.to.y - a.from.y;
  const len = Math.hypot(dx, dy);
  if (len < 1) return;
  const nx = -dy / len;
  const ny = dx / len;
  const tick = Math.max(6, a.lineWidth * 4);
  ctx.strokeStyle = a.color;
  ctx.lineWidth = a.lineWidth;
  ctx.lineCap = 'round';
  ctx.beginPath();
  ctx.moveTo(a.from.x, a.from.y);
  ctx.lineTo(a.to.x, a.to.y);
  // 两头的短横：标出量的是哪一段
  for (const p of [a.from, a.to]) {
    ctx.moveTo(p.x - nx * tick, p.y - ny * tick);
    ctx.lineTo(p.x + nx * tick, p.y + ny * tick);
  }
  ctx.stroke();
  const size = Math.max(10, a.lineWidth * 6);
  measureLabel(ctx, distanceText(a), { x: (a.from.x + a.to.x) / 2 + nx * size * 1.3, y: (a.from.y + a.to.y) / 2 + ny * size * 1.3 }, a.color, size);
}

/** 两条边夹的角（0–180°） */
export function angleDegrees(a: Extract<Annotation, { kind: 'angle' }>): number {
  const a1 = Math.atan2(a.a.y - a.vertex.y, a.a.x - a.vertex.x);
  const a2 = Math.atan2(a.b.y - a.vertex.y, a.b.x - a.vertex.x);
  let d = Math.abs(a2 - a1);
  if (d > Math.PI) d = Math.PI * 2 - d;
  return (d * 180) / Math.PI;
}

function drawAngle(ctx: Ctx, a: Extract<Annotation, { kind: 'angle' }>) {
  ctx.strokeStyle = a.color;
  ctx.lineWidth = a.lineWidth;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.beginPath();
  ctx.moveTo(a.a.x, a.a.y);
  ctx.lineTo(a.vertex.x, a.vertex.y);
  ctx.lineTo(a.b.x, a.b.y);
  ctx.stroke();
  const la = Math.hypot(a.a.x - a.vertex.x, a.a.y - a.vertex.y);
  const lb = Math.hypot(a.b.x - a.vertex.x, a.b.y - a.vertex.y);
  if (la < 2 || lb < 2) return;
  // 圆弧画在小于 180° 的那一侧
  const a1 = Math.atan2(a.a.y - a.vertex.y, a.a.x - a.vertex.x);
  const a2 = Math.atan2(a.b.y - a.vertex.y, a.b.x - a.vertex.x);
  let delta = a2 - a1;
  while (delta > Math.PI) delta -= Math.PI * 2;
  while (delta < -Math.PI) delta += Math.PI * 2;
  const r = Math.min(Math.max(16, a.lineWidth * 12), la * 0.6, lb * 0.6);
  ctx.beginPath();
  ctx.arc(a.vertex.x, a.vertex.y, r, a1, a1 + delta, delta < 0);
  ctx.stroke();
  const mid = a1 + delta / 2;
  const size = Math.max(10, a.lineWidth * 6);
  const lr = r + size * 1.6;
  measureLabel(ctx, `${angleDegrees(a).toFixed(1)}°`, { x: a.vertex.x + Math.cos(mid) * lr, y: a.vertex.y + Math.sin(mid) * lr }, a.color, size);
}

/** 水印：文字转一个角度，在 `area` 里铺满（交错排开，像砖墙） */
export function drawWatermark(ctx: Ctx, w: Watermark, area: Rect) {
  const text = w.text.trim();
  if (!text) return;
  ctx.save();
  ctx.beginPath();
  ctx.rect(area.x, area.y, area.width, area.height);
  ctx.clip();
  ctx.globalAlpha = w.opacity;
  ctx.fillStyle = w.color;
  ctx.font = `500 ${w.fontSize}px ${TEXT_FONT}`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const stepX = ctx.measureText(text).width + w.fontSize * 4;
  const stepY = w.fontSize * 5;
  const cx = area.x + area.width / 2;
  const cy = area.y + area.height / 2;
  ctx.translate(cx, cy);
  ctx.rotate((w.angle * Math.PI) / 180);
  // 转过之后要盖住整块：按对角线的长度铺
  const half = Math.hypot(area.width, area.height) / 2 + stepX;
  for (let row = 0, y = -half; y <= half; row += 1, y += stepY) {
    const offset = row % 2 ? stepX / 2 : 0;
    for (let x = -half + offset; x <= half; x += stepX) ctx.fillText(text, x, y);
  }
  ctx.restore();
}

/** 文字底色块的留白（字号的比例） */
const TEXT_FILL_PAD_X = 0.32;
const TEXT_FILL_PAD_Y = 0.1;

export function textFont(a: { fontSize: number; bold: boolean }): string {
  return `${a.bold ? 600 : 400} ${a.fontSize}px ${TEXT_FONT}`;
}

function drawText(ctx: Ctx, a: Extract<Annotation, { kind: 'text' }>) {
  ctx.font = textFont(a);
  ctx.textBaseline = 'top';
  const lh = a.fontSize * TEXT_LINE_HEIGHT;
  const pad = (lh - a.fontSize) / 2;
  const lines = a.content.split('\n');
  ctx.lineJoin = 'round';
  if (a.style === 'fill') {
    // 底色块：选的颜色当底，字按底色深浅挑黑或白
    const m = measureText(a);
    const px = a.fontSize * TEXT_FILL_PAD_X;
    const py = a.fontSize * TEXT_FILL_PAD_Y;
    ctx.fillStyle = a.color;
    ctx.beginPath();
    ctx.roundRect(a.at.x - px, a.at.y - py, m.width + px * 2, m.height + py * 2, a.fontSize * 0.3);
    ctx.fill();
    ctx.fillStyle = readableOn(a.color) === 'white' ? '#fff' : 'rgba(0,0,0,0.88)';
    lines.forEach((line, i) => ctx.fillText(line, a.at.x, a.at.y + i * lh + pad));
    return;
  }
  if (a.style === 'outline') {
    // 白色粗描边：压在花哨背景上也看得清
    ctx.lineWidth = Math.max(2, a.fontSize / 5);
    ctx.strokeStyle = readableOn(a.color) === 'white' ? '#fff' : '#000';
    ctx.fillStyle = a.color;
    lines.forEach((line, i) => {
      const y = a.at.y + i * lh + pad;
      ctx.strokeText(line, a.at.x, y);
      ctx.fillText(line, a.at.x, y);
    });
    return;
  }
  // 1px 深色描边：浅色背景上也看得清
  ctx.lineWidth = Math.max(1, a.fontSize / 16);
  ctx.strokeStyle = 'rgba(0,0,0,0.3)';
  ctx.fillStyle = a.color;
  lines.forEach((line, i) => {
    const y = a.at.y + i * lh + pad;
    if (a.color.toUpperCase() !== '#000000') ctx.strokeText(line, a.at.x, y);
    ctx.fillText(line, a.at.x, y);
  });
}

export function drawAnnotation(ctx: Ctx, a: Annotation, env: PaintEnv, progress = 1): void {
  ctx.save();
  switch (a.kind) {
    case 'rect': {
      const r = a.rect;
      if (a.filled) {
        ctx.globalAlpha = a.fillOpacity ?? DEFAULT_FILL_OPACITY;
        ctx.fillStyle = a.color;
        ctx.fillRect(r.x, r.y, r.width, r.height);
      } else {
        ctx.lineWidth = a.lineWidth;
        ctx.strokeStyle = a.color;
        ctx.lineJoin = 'miter';
        applyDash(ctx, a.dash, a.lineWidth);
        const h = a.lineWidth / 2;
        ctx.strokeRect(r.x + h, r.y + h, Math.max(0, r.width - a.lineWidth), Math.max(0, r.height - a.lineWidth));
      }
      break;
    }
    case 'ellipse': {
      const r = a.rect;
      const inset = a.filled ? 0 : a.lineWidth / 2;
      ctx.beginPath();
      ctx.ellipse(
        r.x + r.width / 2,
        r.y + r.height / 2,
        Math.max(0.5, r.width / 2 - inset),
        Math.max(0.5, r.height / 2 - inset),
        0,
        0,
        Math.PI * 2,
      );
      if (a.filled) {
        ctx.globalAlpha = a.fillOpacity ?? DEFAULT_FILL_OPACITY;
        ctx.fillStyle = a.color;
        ctx.fill();
      } else {
        ctx.lineWidth = a.lineWidth;
        ctx.strokeStyle = a.color;
        applyDash(ctx, a.dash, a.lineWidth);
        ctx.stroke();
      }
      break;
    }
    case 'highlight':
      drawHighlight(ctx, a);
      break;
    case 'highlightRect': {
      const r = a.rect;
      ctx.globalAlpha = HIGHLIGHT_ALPHA;
      ctx.fillStyle = a.color;
      ctx.fillRect(r.x, r.y, r.width, r.height);
      break;
    }
    case 'spotlight':
      // 压暗由引擎统一画（见 drawSpotlights）
      break;
    case 'counter':
      drawCounter(ctx, a);
      break;
    case 'magnifier':
      drawMagnifier(ctx, a, env);
      break;
    case 'distance':
      drawDistance(ctx, a);
      break;
    case 'angle':
      drawAngle(ctx, a);
      break;
    case 'arrow':
      drawArrow(ctx, a);
      break;
    case 'pen':
      drawPen(ctx, a);
      break;
    case 'mosaic':
    case 'mosaicRect':
      drawMask(ctx, a, env);
      break;
    case 'text':
      drawText(ctx, a);
      break;
    case 'label':
      if (!a.hidden) drawLabel(ctx, a, progress);
      break;
  }
  ctx.restore();
}

let measureCtx: AnyContext2D | null = null;

export function measureText(a: { content: string; fontSize: number; bold: boolean }): { width: number; height: number } {
  measureCtx ??= context2d(createCanvas(1, 1));
  const lines = a.content.split('\n');
  let width = 0;
  if (measureCtx) {
    measureCtx.font = textFont(a);
    for (const l of lines) width = Math.max(width, measureCtx.measureText(l).width);
  }
  return { width: Math.ceil(width) + 2, height: Math.ceil(lines.length * a.fontSize * TEXT_LINE_HEIGHT) };
}

/** 标注的包围盒（含线宽），用来只导出有内容的那一块。 */
export function annotationBounds(a: Annotation): Rect {
  const pad = (n: number) => Math.ceil(n) + 2;
  switch (a.kind) {
    case 'rect':
    case 'ellipse':
    case 'mosaicRect':
    case 'label':
    case 'highlightRect':
    case 'spotlight':
      return a.rect;
    case 'counter': {
      const r = a.size / 2 + Math.max(2, a.size * 0.2);
      return { x: a.at.x - r, y: a.at.y - r, width: r * 2, height: r * 2 };
    }
    case 'distance':
    case 'angle': {
      const pts = a.kind === 'distance' ? [a.from, a.to] : [a.vertex, a.a, a.b];
      // 标签在线外面一点，留足余量
      const pad = Math.max(10, a.lineWidth * 6) * 4 + a.lineWidth * 4;
      const b = pointExtent(pts);
      const x = b.minX - pad;
      const y = b.minY - pad;
      return { x, y, width: b.maxX - x + pad, height: b.maxY - y + pad };
    }
    case 'magnifier': {
      const r = a.radius * 1.2 + 4;
      const x = Math.min(a.source.x, a.center.x - r);
      const y = Math.min(a.source.y, a.center.y - r);
      return {
        x,
        y,
        width: Math.max(a.source.x + a.source.width, a.center.x + r) - x,
        height: Math.max(a.source.y + a.source.height, a.center.y + r) - y,
      };
    }
    case 'arrow': {
      const w = (a.style === 'thick' ? a.lineWidth * 1.6 : Math.max(a.lineWidth * 1.8, 4)) * 2 + 2;
      const x = Math.min(a.from.x, a.to.x) - w;
      const y = Math.min(a.from.y, a.to.y) - w;
      return { x, y, width: Math.abs(a.to.x - a.from.x) + w * 2, height: Math.abs(a.to.y - a.from.y) + w * 2 };
    }
    case 'pen':
    case 'highlight':
    case 'mosaic': {
      const r = a.kind === 'mosaic' ? a.brushSize / 2 : a.lineWidth;
      const b = pointExtent(a.points);
      const x = b.minX - pad(r);
      const y = b.minY - pad(r);
      return { x, y, width: b.maxX - x + pad(r), height: b.maxY - y + pad(r) };
    }
    case 'text': {
      const m = measureText(a);
      const px = a.style === 'fill' ? a.fontSize * TEXT_FILL_PAD_X : a.style === 'outline' ? a.fontSize / 10 : 0;
      const py = a.style === 'fill' ? a.fontSize * TEXT_FILL_PAD_Y : a.style === 'outline' ? a.fontSize / 10 : 0;
      return { x: a.at.x - 2 - px, y: a.at.y - 2 - py, width: m.width + 4 + px * 2, height: m.height + 4 + py * 2 };
    }
  }
}
