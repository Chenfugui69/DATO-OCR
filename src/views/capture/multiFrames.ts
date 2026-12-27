// 多选框拼图：同一次截图里连着框几块，完成时按它们在屏幕上的相对位置拼成一张。
// 这里只有纯函数（单元测试见 multiFrames.test.ts），画出来的样子在 CollageUI.tsx。
//
// 做法：`selection` 照旧是"正在调的那个框"，另外记一份框的列表，改选区时顺手写回列表里那一个。
// 这样拖动、改大小、方向键、尺寸面板、放大镜都不用知道有几个框。

import type { CaptureIntent, FinishAction } from '@/lib/types';

import { bottom, contains, hitHandle, intersect, right, union, type Handle, type Point, type Rect } from './geometry';

export interface PickedFrame {
  id: number;
  /** 本屏局部物理坐标 */
  rect: Rect;
  /** 自由画的轮廓（`rect` 是它的外接矩形）；null = 矩形 */
  shape: Point[] | null;
}

export interface MultiFrames {
  /** 按加入的先后，含正在调的那个 */
  frames: PickedFrame[];
  /** 正在调的那个框的 id，它的范围就是 `selection` */
  active: number;
  nextId: number;
}

/** 撤销的一步：动手之前的样子，和当时标注改过多少步（`engine.depth`） */
export interface PickStep {
  multi: MultiFrames | null;
  selection: Rect | null;
  shape: Point[] | null;
  marks: number;
}

/** 最多这么多个框：每个框的边、压暗都是一块块单独的图层，再多低配机拖起来会掉帧 */
export const MAX_FRAMES = 20;
/** 新画的框任一边比这还小（逻辑像素）就当是手抖，不算 */
export const MIN_FRAME = 8;
const MAX_STEPS = 100;

/**
 * 「完成」/ 回车做什么。框了好几块就先去编辑窗口排版；按「截图识字」的快捷键进来的例外 ——
 * 屏幕上写着「按 Enter 识字」，要的是字，照拼好的图直接识
 */
export function doneAction(intent: CaptureIntent, frames: number): FinishAction {
  if (intent === 'ocr') return 'ocr';
  if (frames > 1) return 'arrange';
  return intent === 'longshot' ? 'longshot' : 'copy';
}

export function startMulti(rect: Rect, shape: Point[] | null): MultiFrames {
  return { frames: [{ id: 1, rect, shape }], active: 1, nextId: 2 };
}

export const activeFrame = (m: MultiFrames): PickedFrame => m.frames.find((f) => f.id === m.active) ?? m.frames[0]!;

/** 改正在调的那个框，别的框原样（连对象都不换，静止的框不用重画） */
export function withActive(m: MultiFrames, rect: Rect, shape: Point[] | null): MultiFrames {
  return { ...m, frames: m.frames.map((f) => (f.id === m.active ? { ...f, rect, shape } : f)) };
}

/** 加一个框，接着调的就是它 */
export function addFrame(m: MultiFrames, rect: Rect, shape: Point[] | null = null): MultiFrames {
  return { frames: [...m.frames, { id: m.nextId, rect, shape }], active: m.nextId, nextId: m.nextId + 1 };
}

/** 去掉一个框；去掉的是正在调的，就换成最后加的那个。一个都不剩返回 null */
export function removeFrame(m: MultiFrames, id: number): MultiFrames | null {
  const frames = m.frames.filter((f) => f.id !== id);
  if (!frames.length) return null;
  return { ...m, frames, active: frames.some((f) => f.id === m.active) ? m.active : frames[frames.length - 1]!.id };
}

export const activate = (m: MultiFrames, id: number): MultiFrames => (m.active === id ? m : { ...m, active: id });

/** 几个框的外接矩形：拼出来的图就是这么大（不算四周的留边） */
export const unionOf = (frames: PickedFrame[]): Rect => frames.map((f) => f.rect).reduce(union);

/** 空处的底色能直接点的几种（白、浅灰、黑），设置页和拼图条共用 */
export const COLLAGE_COLORS = ['#FFFFFF', '#F1F1F3', '#000000'];

/** 拼出来的图在屏幕上占的范围：外接矩形，四周加上留边（`padding` 是逻辑像素，和后端 capture::finish 一样取整） */
export const collageBox = (frames: PickedFrame[], padding: number, scale: number): Rect => grow(unionOf(frames), Math.round(padding * scale));

/** 四周各多出 `by` */
export const grow = (r: Rect, by: number): Rect => ({ x: r.x - by, y: r.y - by, width: r.width + by * 2, height: r.height + by * 2 });

/**
 * 鼠标在哪个框上，压着边 / 角的话是哪一个（`radius` 见 `hitHandle`）。叠在一起时正在调的优先，再从最后加的往前找。
 * 不是正在调的框也能直接拖边改大小；自由画的框只能整个挪，没有边可拖
 */
export function frameAt(m: MultiFrames, p: Point, radius: number): { frame: PickedFrame; handle: Handle | null } | null {
  const order = [activeFrame(m), ...[...m.frames].reverse().filter((f) => f.id !== m.active)];
  for (const frame of order) {
    const handle = frame.shape ? null : hitHandle(frame.rect, p, radius);
    if (handle || contains(frame.rect, p)) return { frame, handle };
  }
  return null;
}

/** 在任何一个框里面 */
export const inFrames = (m: MultiFrames, p: Point): boolean => m.frames.some((f) => contains(f.rect, p));

/**
 * `bounds` 里没被任何框盖住的地方，切成互不重叠的矩形（压暗、预览底色用）。
 * 按所有框的上下边切成横条，每一条里找没盖住的几段；上下挨着、左右又一样的并成一块。框重叠、一个包一个、贴边、伸出去都行
 */
export function maskPieces(frames: readonly Rect[], bounds: Rect): Rect[] {
  const inside = frames.map((r) => intersect(r, bounds)).filter((r): r is Rect => r !== null);
  const ys = [...new Set([bounds.y, bottom(bounds), ...inside.flatMap((r) => [r.y, bottom(r)])])].sort((a, b) => a - b);
  const out: Rect[] = [];
  let above: Rect[] = [];
  for (let i = 0; i + 1 < ys.length; i += 1) {
    const top = ys[i]!;
    const height = ys[i + 1]! - top;
    const row: Rect[] = [];
    const gap = (x1: number, x2: number) => {
      if (x2 <= x1) return;
      const same = above.find((r) => r.x === x1 && right(r) === x2);
      if (same) same.height += height;
      const piece = same ?? { x: x1, y: top, width: x2 - x1, height };
      if (!same) out.push(piece);
      row.push(piece);
    };
    let x = bounds.x;
    for (const r of inside.filter((f) => f.y <= top && bottom(f) >= top + height).sort((a, b) => a.x - b.x)) {
      gap(x, r.x);
      x = Math.max(x, right(r));
    }
    gap(x, right(bounds));
    above = row;
  }
  return out;
}

/**
 * 按撤销时该退框还是退标注：两本记录里谁更晚就退谁。`marks >= depth` = 动这一步框之后没再改过标注。
 * 标注那边已经没有可退的了，就只剩框（`depth` 会算上被丢掉的老步数，光比大小会卡住）
 */
export function undoesFrames(history: readonly PickStep[], depth: number, marksLeft: boolean): boolean {
  const top = history[history.length - 1];
  return !!top && (top.marks >= depth || !marksLeft);
}

export function pushStep(history: readonly PickStep[], step: PickStep): PickStep[] {
  return [...history, step].slice(-MAX_STEPS);
}

/**
 * 去掉轮廓上多余的点：拿掉之后线最多偏 `tolerance` 像素。交给后端的范围是放在请求头里的，好几个自由画的框
 * 一起传、每个上千个点，请求头会有几十万字；手画的线大半是接近直的，去掉多余的只剩几十上百个
 */
export function thinOutline(points: readonly Point[], tolerance = 0.8): Point[] {
  if (points.length <= 3) return [...points];
  const keep = new Uint8Array(points.length);
  keep[0] = 1;
  keep[points.length - 1] = 1;
  const todo: [number, number][] = [[0, points.length - 1]];
  while (todo.length) {
    const [from, to] = todo.pop()!;
    const a = points[from]!;
    const b = points[to]!;
    const len = Math.hypot(b.x - a.x, b.y - a.y);
    let far = -1;
    let most = tolerance;
    for (let i = from + 1; i < to; i += 1) {
      const p = points[i]!;
      // 首尾是同一个点（画回了起点）时没有方向，按到那个点的距离算
      const d = len ? Math.abs((b.x - a.x) * (a.y - p.y) - (a.x - p.x) * (b.y - a.y)) / len : Math.hypot(p.x - a.x, p.y - a.y);
      if (d > most) {
        most = d;
        far = i;
      }
    }
    if (far < 0) continue;
    keep[far] = 1;
    todo.push([from, far], [far, to]);
  }
  // 几乎是一条直线时只剩两头两个点，后端认不出这是轮廓，会当成整个矩形，把没圈的地方也留下来。
  // 补上中间一个点：还是那条线，圈住的地方是零
  if (points.filter((_, i) => keep[i]).length < 3) keep[points.length >> 1] = 1;
  return points.filter((_, i) => keep[i]);
}

/**
 * 要去识字的几块（自动打码用）：叠着的、挨着的（隔不到 `near` 像素）框并成一块一起识。
 * 分开识的话，一个手机号正好被两个框切成两半时哪边都认不出来，拼好的图上却是完整的一串
 */
export function readAreas(frames: PickedFrame[], near: number): Rect[] {
  let areas = frames.map((f) => f.rect);
  for (;;) {
    const i = areas.findIndex((r, n) => areas.some((o, m) => m > n && intersect(grow(r, near), o)));
    if (i < 0) return areas;
    const r = areas[i]!;
    const j = areas.findIndex((o, m) => m > i && intersect(grow(r, near), o));
    areas = [...areas.filter((_, k) => k !== i && k !== j), union(r, areas[j]!)];
  }
}
