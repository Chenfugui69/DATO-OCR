// 打码的颜色和图案：纯函数，不碰画布（画到画布上在 render.ts）。
//
// 只看打码块**外面**一圈、图上本来就露着的像素。底下写的是什么，这里从头到尾没有用过，所以把底下换成任何
// 别的东西，画出来一个字节都不差 —— 拿字体一个个字去试、反推、超分，都没有东西可用。
//
// 改这个文件时守住这一条：盖在打码块下面的像素一个都不许用（见 `coveredBy`）。"只取一个颜色、取整过"也不行：
// 试过从里面取几个中位数，小字号的姓名能分出十几种结果，候选本来就少，再猜一轮就中了。
// 以前的马赛克每格是这一格的平均色，模糊是固定半径的低通，拿 200 个号码去试，次次都能对出来。
//
// 「模糊」（frost.ts）是另一条规矩：它要看里面，但只许拿很粗的版面，能拿什么写在那个文件开头。别照着它来改这里。

import type { Point, Rect } from '@/views/capture/geometry';

export type Rgb = [number, number, number];
/** 一块打码的形状：框（整数像素），或者涂抹的一笔 */
export type MaskShape = { rect: Rect } | { points: readonly Point[]; width: number };
/**
 * 最后会留下来的一块。`shape`：自由画的轮廓（`rect` 是它的外接矩形），圈外面的不会留在图里。
 * 拼图时有好几块，中间空着的地方也不会留下
 */
export interface FramePart {
  rect: Rect;
  shape?: readonly Point[] | null;
}

const clamp = (v: number, lo: number, hi: number) => (v < lo ? lo : v > hi ? hi : v);
const smooth = (t: number) => t * t * (3 - 2 * t);
const apart = (a: Rgb, b: Rgb) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

// ───────────────────────── 外面一圈 ─────────────────────────

/** 外圈上的一处：在 `rect` 里均匀取 PATCH×PATCH 个点，得到的颜色算在打码块边上的 (x, y) */
export interface Patch {
  x: number;
  y: number;
  /** 管多长的一段边 */
  weight: number;
  rect: Rect;
}

export const PATCH = 5;
/** 离打码块的边多远开始看、看多宽（逻辑像素）。不贴着边：字和框线的边上有半透明的过渡色 */
const GAP = 1.5;
const BAND = 6;
/** 隔多远看一处（逻辑像素），一条边最多看几处 */
const STEP = 10;
const MAX_STOPS = 24;

export function rimPatches(shape: MaskShape, scale: number): Patch[] {
  const out: Patch[] = [];
  const gap = GAP * scale;
  const band = BAND * scale;
  if ('rect' in shape) {
    const { x, y, width, height } = shape.rect;
    const side = (len: number, at: (from: number, size: number) => Omit<Patch, 'weight'>) => {
      const n = clamp(Math.round(len / (STEP * scale)), 1, MAX_STOPS);
      for (let i = 0; i < n; i += 1) out.push({ ...at((i * len) / n, len / n), weight: len / n });
    };
    side(width, (t, w) => ({ x: x + t + w / 2, y, rect: { x: x + t, y: y - gap - band, width: w, height: band } }));
    side(width, (t, w) => ({ x: x + t + w / 2, y: y + height, rect: { x: x + t, y: y + height + gap, width: w, height: band } }));
    side(height, (t, h) => ({ x, y: y + t + h / 2, rect: { x: x - gap - band, y: y + t, width: band, height: h } }));
    side(height, (t, h) => ({ x: x + width, y: y + t + h / 2, rect: { x: x + width + gap, y: y + t, width: band, height: h } }));
    return out;
  }
  // 涂抹：顺着笔画走，两侧各看一处，两头再各看一处
  const { points, width } = shape;
  const first = points[0];
  if (!first) return out;
  const r = width / 2;
  let total = 0;
  for (let i = 1; i < points.length; i += 1) total += Math.hypot(points[i]!.x - points[i - 1]!.x, points[i]!.y - points[i - 1]!.y);
  const step = Math.max(STEP * scale, total / (MAX_STOPS * 2));
  const off = r + gap + band / 2;
  const look = (p: Point, nx: number, ny: number) =>
    out.push({ x: p.x + nx * r, y: p.y + ny * r, weight: step, rect: { x: p.x + nx * off - band / 2, y: p.y + ny * off - band / 2, width: band, height: band } });
  if (total < 1) {
    for (let k = 0; k < 8; k += 1) look(first, Math.cos((k * Math.PI) / 4), Math.sin((k * Math.PI) / 4));
    return out;
  }
  let next = 0;
  let gone = 0;
  let ux = 1;
  let uy = 0;
  for (let i = 1; i < points.length; i += 1) {
    const a = points[i - 1]!;
    const b = points[i]!;
    const len = Math.hypot(b.x - a.x, b.y - a.y);
    if (!len) continue;
    ux = (b.x - a.x) / len;
    uy = (b.y - a.y) / len;
    if (!gone) look(first, -ux, -uy);
    for (; next <= gone + len; next += step) {
      const p = { x: a.x + ux * (next - gone), y: a.y + uy * (next - gone) };
      look(p, -uy, ux);
      look(p, uy, -ux);
    }
    gone += len;
  }
  look(points[points.length - 1]!, ux, uy);
  return out;
}

export function shapeBounds(s: MaskShape): Rect {
  if ('rect' in s) return s.rect;
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const p of s.points) {
    x0 = Math.min(x0, p.x);
    y0 = Math.min(y0, p.y);
    x1 = Math.max(x1, p.x);
    y1 = Math.max(y1, p.y);
  }
  const r = s.width / 2;
  return { x: x0 - r, y: y0 - r, width: x1 - x0 + s.width, height: y1 - y0 + s.width };
}

/** 点到线段多远；给了 `mx`、`my` 就是以它为中心那一小格的最近处到线段多远 */
function toSegment(x: number, y: number, a: Point, b: Point, mx = 0, my = 0): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len = dx * dx + dy * dy;
  const k = len ? clamp(((x - a.x) * dx + (y - a.y) * dy) / len, 0, 1) : 0;
  const ox = Math.abs(x - a.x - k * dx);
  const oy = Math.abs(y - a.y - k * dy);
  const d = Math.hypot(ox, oy);
  return d ? d - (ox * mx + oy * my) / d : 0;
}

export const meets = (a: Rect, b: Rect, m: number) => a.x < b.x + b.width + m && b.x < a.x + a.width + m && a.y < b.y + b.height + m && b.y < a.y + a.height + m;

/**
 * 返回"以这个点为中心的一小格（宽 2·mx、高 2·my）有没有碰到哪块打码"。看整格，不只看中心那个点：从位图上取点时，
 * 落在格子里哪儿各家浏览器不一样，还可能偏到隔壁那个像素。所以格子外面还要再留一个像素（涂抹的边是斜的，留一条对角线）。
 * 先按 `patch` 挑出碰得到的几段：涂抹的一笔能有几千段，25 个点各比一遍太慢
 */
function coveredBy(patch: Rect, shapes: readonly MaskShape[], bounds: readonly Rect[], mx: number, my: number): (x: number, y: number) => boolean {
  const rects: Rect[] = [];
  const lines: { a: Point; b: Point; r: number }[] = [];
  shapes.forEach((s, i) => {
    if (!meets(patch, bounds[i]!, 2)) return;
    if ('rect' in s) {
      rects.push(s.rect);
      return;
    }
    const r = s.width / 2 + 1.45;
    s.points.forEach((b, k) => {
      const a = s.points[k - 1] ?? b;
      if (meets(patch, { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) }, r)) lines.push({ a, b, r });
    });
  });
  return (x, y) =>
    rects.some((r) => x + mx > r.x - 1 && x - mx < r.x + r.width + 1 && y + my > r.y - 1 && y - my < r.y + r.height + 1) ||
    lines.some(({ a, b, r }) => toSegment(x, y, a, b, mx, my) <= r);
}

/** 离自由画的轮廓这么近（像素）的不看：拼图的轮廓交给后端之前会去掉多余的点（`thinOutline`），线会偏将近一像素 */
const OUTLINE_SLACK = 2;

type Edge = { a: Point; b: Point };

/** 轮廓上从 `box` 附近经过的几段；`inside`：`box` 的中心在不在圈里 */
function outlineNear(shape: readonly Point[], box: Rect): { edges: Edge[]; inside: boolean } {
  const edges: Edge[] = [];
  shape.forEach((b, i) => {
    const a = shape[i - 1] ?? shape[shape.length - 1]!;
    if (meets(box, { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) }, 1)) edges.push({ a, b });
  });
  return { edges, inside: enclosed(shape, box.x + box.width / 2, box.y + box.height / 2) };
}

/** 点在不在圈里。和后端 `mask_polygon` 一样按奇偶算 */
function enclosed(shape: readonly Point[], x: number, y: number): boolean {
  let inside = false;
  shape.forEach((b, i) => {
    const a = shape[i - 1] ?? shape[shape.length - 1]!;
    if (a.y > y !== b.y > y && x < a.x + ((y - a.y) / (b.y - a.y)) * (b.x - a.x)) inside = !inside;
  });
  return inside;
}

/** 三个点以下圈不出东西，后端也当成整个矩形 */
const outlineOf = (p: FramePart) => (p.shape && p.shape.length >= 3 ? p.shape : null);

/**
 * 返回"以这个点为中心的一小格（宽 2·mx、高 2·my）是不是整个都会留下来"。每个点代表一小格，整格都得在范围里：
 * 从位图上取点时，图边上那一格会掺进一点白
 */
function keptBy(patch: Rect, frame: readonly FramePart[], mx: number, my: number): (x: number, y: number) => boolean {
  const reach = Math.hypot(mx, my) + OUTLINE_SLACK;
  const near = { x: patch.x - reach, y: patch.y - reach, width: patch.width + reach * 2, height: patch.height + reach * 2 };
  const parts = frame
    .filter((p) => meets(patch, p.rect, 0))
    .map(({ rect: r, shape }) => {
      const outline = outlineOf({ rect: r, shape });
      const at = outline && outlineNear(outline, near);
      return (x: number, y: number) => {
        if (x - mx < r.x || y - my < r.y || x + mx > r.x + r.width || y + my > r.y + r.height) return false;
        if (!at) return true;
        // 附近没有线经过：整块要么都在圈里，要么都在圈外
        if (!at.edges.length) return at.inside;
        return enclosed(outline, x, y) && at.edges.every(({ a, b }) => toSegment(x, y, a, b) > reach);
      };
    });
  return (x, y) => parts.some((kept) => kept(x, y));
}

/**
 * 一片小格（一格 `cell` 像素，从第 `left` 列、第 `top` 行开始）里，哪些整格都会留下来。「模糊」用：它看里面的颜色，
 * 选区外面、拼图的空处、自由画的圈外面一样不许看，化开的颜色会把外面有什么带进来
 */
export function wholeIn(frame: readonly FramePart[], g: { cell: number; left: number; top: number; cols: number; rows: number }): Uint8Array {
  const out = new Uint8Array(g.cols * g.rows);
  const { cell } = g;
  for (const part of frame) {
    const r = part.rect;
    const c0 = Math.max(0, Math.ceil(r.x / cell) - g.left);
    const c1 = Math.min(g.cols, Math.floor((r.x + r.width) / cell) - g.left);
    const r0 = Math.max(0, Math.ceil(r.y / cell) - g.top);
    const r1 = Math.min(g.rows, Math.floor((r.y + r.height) / cell) - g.top);
    if (c1 <= c0) continue;
    if (!outlineOf(part)) {
      for (let y = r0; y < r1; y += 1) out.fill(1, y * g.cols + c0, y * g.cols + c1);
      continue;
    }
    // 轮廓有上千段：十六格见方一片一片地挑出附近的几段再比
    for (let y = r0; y < r1; y += 16) {
      for (let x = c0; x < c1; x += 16) {
        const w = Math.min(16, c1 - x);
        const h = Math.min(16, r1 - y);
        const kept = keptBy({ x: (g.left + x) * cell, y: (g.top + y) * cell, width: w * cell, height: h * cell }, [part], cell / 2, cell / 2);
        for (let v = y; v < y + h; v += 1) for (let u = x; u < x + w; u += 1) if (kept((g.left + u + 0.5) * cell, (g.top + v + 0.5) * cell)) out[v * g.cols + u] = 1;
      }
    }
  }
  return out;
}

/** 别的样式的打码块。`key`：挪了、改了大小就变 */
export interface Cover {
  key: string;
  shape: MaskShape;
  bounds: Rect;
}

/**
 * 一片小格里，哪些碰到了 `covers`（碰到一点也算）。一个都没碰到返回 null。「模糊」不看这些格：别的样式从来不看底下是什么，
 * 上面再叠一块模糊，不能把已经藏住的又画出来
 */
export function coveredIn(covers: readonly Cover[], g: { cell: number; left: number; top: number; cols: number; rows: number }): Uint8Array | null {
  const { cell, left, top, cols, rows } = g;
  const area = { x: left * cell, y: top * cell, width: cols * cell, height: rows * cell };
  let out: Uint8Array | null = null;
  for (const { shape, bounds } of covers) {
    if (!meets(area, bounds, 2)) continue;
    const marks = (out ??= new Uint8Array(cols * rows));
    const each = (r: Rect, hit: (x: number, y: number) => boolean) => {
      const c0 = Math.max(0, Math.floor(r.x / cell) - left);
      const c1 = Math.min(cols, Math.ceil((r.x + r.width) / cell) - left);
      const r0 = Math.max(0, Math.floor(r.y / cell) - top);
      const r1 = Math.min(rows, Math.ceil((r.y + r.height) / cell) - top);
      for (let y = r0; y < r1; y += 1) for (let x = c0; x < c1; x += 1) if (hit((left + x + 0.5) * cell, (top + y + 0.5) * cell)) marks[y * cols + x] = 1;
    };
    if ('rect' in shape) {
      each(shape.rect, () => true);
      continue;
    }
    // 边上有半透明的一圈，多算一个像素
    const reach = shape.width / 2 + 1.45;
    shape.points.forEach((b, k) => {
      const a = shape.points[k - 1] ?? b;
      const box = { x: Math.min(a.x, b.x) - reach, y: Math.min(a.y, b.y) - reach, width: Math.abs(a.x - b.x) + reach * 2, height: Math.abs(a.y - b.y) + reach * 2 };
      if (meets(area, box, 0)) each(box, (x, y) => toSegment(x, y, a, b, cell / 2, cell / 2) <= reach);
    });
  }
  return out;
}

/** `around` 这一带哪些会留下来，写成一小串：选区、轮廓在这一带没变，这串就不变（认算好的颜色还能不能接着用） */
export function frameKey(frame: readonly FramePart[], around: Rect): string {
  const out: string[] = [];
  for (const p of frame) {
    const x = Math.max(p.rect.x, around.x);
    const y = Math.max(p.rect.y, around.y);
    const w = Math.min(p.rect.x + p.rect.width, around.x + around.width) - x;
    const h = Math.min(p.rect.y + p.rect.height, around.y + around.height) - y;
    if (w <= 0 || h <= 0) continue;
    const shape = outlineOf(p);
    const near = shape && outlineNear(shape, around);
    out.push([x, y, w, h, near ? `${near.inside} ${near.edges.map(({ a, b }) => `${a.x},${a.y},${b.x},${b.y}`).join(' ')}` : ''].join());
  }
  return out.join('|');
}

// ───────────────────────── 定颜色 ─────────────────────────

/** 一片打码怎么上色 */
export interface Tone {
  /** 四周是同一种底色（网页、聊天、表格）：整片就用它。照片、花的背景：外圈一处一个颜色，里面按远近调和 */
  flat: boolean;
  base: Rgb;
  /** 外圈各处看到的颜色。平底上只用来看角外面还是不是底色（见 `plainAt`） */
  rim: readonly { x: number; y: number; weight: number; c: Rgb }[];
  /** 往亮里挪还是往暗里挪：深底变浅，浅底变深。整片只定一次，不然渐变中间会断开 */
  up: boolean;
  /** 外圈上两处隔多远：调和时至少抹这么匀 */
  gap: number;
}

/** 四周一处都看不到（整张图都盖住了）：中性灰 */
export const NEUTRAL: Tone = { flat: true, base: [206, 208, 213], rim: [], up: false, gap: 1 };

/** 这么暗以下的底色往亮里挪 */
const DARK = 0.62;

/**
 * `samples`：每处 PATCH×PATCH 个点，RGBA，一处接一处。`shapes`：图上全部的打码块（纯色的也算，底下一样不许看）。
 * `frame`：最后会留下来的范围，外面的（拼图的空处、自由画的圈外面）别人看不到，用了就等于把那里的颜色告诉别人
 */
export function toneOf(patches: readonly Patch[], samples: Uint8ClampedArray, shapes: readonly MaskShape[], frame: readonly FramePart[], scale: number): Tone {
  const bounds = shapes.map(shapeBounds);
  const seen: { x: number; y: number; weight: number; c: Rgb; mean: Rgb }[] = [];
  patches.forEach((p, i) => {
    const mx = p.rect.width / PATCH / 2;
    const my = p.rect.height / PATCH / 2;
    const covered = coveredBy(p.rect, shapes, bounds, mx, my);
    const kept = keptBy(p.rect, frame, mx, my);
    const pts: Rgb[] = [];
    for (let v = 0; v < PATCH; v += 1) {
      const y = p.rect.y + ((v + 0.5) * p.rect.height) / PATCH;
      for (let u = 0; u < PATCH; u += 1) {
        const x = p.rect.x + ((u + 0.5) * p.rect.width) / PATCH;
        if (!kept(x, y) || covered(x, y)) continue;
        const o = ((i * PATCH + v) * PATCH + u) * 4;
        pts.push([samples[o]!, samples[o + 1]!, samples[o + 2]!]);
      }
    }
    if (pts.length < 6) return;
    // 认底色：挑离别的点都近的那一个。挨着字、表格线的时候它还是纸的颜色，平均的话就灰了
    let c = pts[0]!;
    let least = Infinity;
    const mean: Rgb = [0, 0, 0];
    for (const a of pts) {
      let d = 0;
      for (const b of pts) d += apart(a, b);
      if (d < least) {
        least = d;
        c = a;
      }
      for (let k = 0; k < 3; k += 1) mean[k as 0]! += a[k as 0]! / pts.length;
    }
    seen.push({ x: p.x, y: p.y, weight: (p.weight * pts.length) / (PATCH * PATCH), c, mean });
  });
  if (!seen.length) return NEUTRAL;

  const share = (c: Rgb, d: number) => seen.reduce((s, b) => s + (apart(c, b.c) <= d ? b.weight : 0), 0);
  let total = 0;
  let most = -1;
  let base = seen[0]!.c;
  for (const a of seen) {
    total += a.weight;
    const n = share(a.c, 3);
    if (n > most) {
      most = n;
      base = a.c;
    }
  }
  const gap = patches.reduce((m, p) => Math.max(m, p.weight), 0);
  // 界面上的底色是整片一模一样的，照片里的不是。差得不多的（白底和浅灰气泡、表格的斑马纹）当成同一种；
  // 旁边的头像、图标占不到一半，不管它
  if (most >= total * 0.25 && share(base, 28) >= total * 0.5) return { flat: true, base, rim: seen, up: lightness(base) < DARK, gap };

  // 照片：用平均的（挑一个点的话，拖着变大时一会儿挑中亮的一会儿挑中暗的，颜色会跳），再顺着外圈抹匀
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const p of seen) {
    x0 = Math.min(x0, p.x);
    y0 = Math.min(y0, p.y);
    x1 = Math.max(x1, p.x);
    y1 = Math.max(y1, p.y);
  }
  const reach = Math.max(12 * scale, gap * 1.2, Math.min(x1 - x0, y1 - y0) * 0.18) ** 2;
  const rim = seen.map((a) => {
    let w = 0;
    const c: Rgb = [0, 0, 0];
    for (const o of seen) {
      const n = o.weight * Math.exp(-((a.x - o.x) ** 2 + (a.y - o.y) ** 2) / reach);
      w += n;
      for (let k = 0; k < 3; k += 1) c[k as 0]! += n * o.mean[k as 0]!;
    }
    return { x: a.x, y: a.y, weight: a.weight, c: [c[0] / w, c[1] / w, c[2] / w] as Rgb };
  });
  return { flat: false, base, rim, up: rim.reduce((s, a) => s + a.weight * lightness(a.c), 0) / total < DARK, gap };
}

/**
 * 平底上，(x, y) 这个角外面是不是就是底色。打码框跨着两种底色时（半截伸到气泡外面、压着一张图的边），另一种底色上的角
 * 补成底色是个扎眼的小三角
 */
export const plainAt = (t: Tone, x: number, y: number) => t.rim.every((p) => Math.hypot(p.x - x, p.y - y) > t.gap / 2 + 1 || apart(p.c, t.base) <= 16);

/** (x, y) 处的底色，还没挪过明暗：外圈各处按距离的三次方反比调和 */
export function colorAt(t: Tone, x: number, y: number, scale: number): Rgb {
  if (t.flat) return t.base;
  const soft = Math.max(10 * scale, t.gap * 0.7) ** 2;
  let w = 0;
  let r = 0;
  let g = 0;
  let b = 0;
  for (const p of t.rim) {
    const d = (p.x - x) ** 2 + (p.y - y) ** 2 + soft;
    const n = p.weight / (d * Math.sqrt(d));
    w += n;
    r += n * p.c[0];
    g += n * p.c[1];
    b += n * p.c[2];
  }
  return [r / w, g / w, b / w];
}

// ───────────────────────── 明暗 ─────────────────────────
// 在 OKLab 里只动亮度：蓝底还是蓝，不会发灰；深底浅底挪同样多，看着也一样多。

const toLinear = (v: number) => {
  const c = v / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const fromLinear = (v: number) => clamp(Math.round((v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055) * 255), 0, 255);

function toLab(c: Rgb): Rgb {
  const r = toLinear(c[0]);
  const g = toLinear(c[1]);
  const b = toLinear(c[2]);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

/** 看着有多亮，0–1 */
export const lightness = (c: Rgb) => toLab(c)[0];

/** 挪 `k`（0–1）是亮度加减多少。深底往亮里挪，要多挪一点，看着才一样多 */
export const liftOf = (k: number, up: boolean) => (up ? k * 1.25 : -k);
export const shade = (c: Rgb, k: number, up: boolean) => lighten(c, liftOf(k, up));

/** 亮度加 `lift`（负的变暗） */
export function lighten(c: Rgb, lift: number): Rgb {
  const [L0, a, b] = toLab(c);
  const L = clamp(L0 + lift, 0, 1);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    fromLinear(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    fromLinear(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    fromLinear(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  ];
}

/**
 * 「柔和」挪多少。`v`：从上到下走到哪了（0–1）；`height`：整片多高（逻辑像素）。
 * 盖着一行字的小条要挪得够才看得出盖过；大块的本来就显眼，少挪一点，再上面亮一点、下面暗一点，像一片玻璃。
 * 一行字高的不做这个渐变，做了像个凸起来的按钮
 */
export function softShade(t: Tone, v: number, height: number): number {
  const big = clamp((height - 24) / 96, 0, 1);
  return (t.flat ? 0.054 - 0.01 * big : 0.022) + (t.up ? -1 : 1) * 0.012 * big * (v * 2 - 1);
}

/** 「方格」的三档深浅 */
export const cellShades = (t: Tone): [number, number, number] => (t.flat ? [0.034, 0.054, 0.076] : [0.02, 0.038, 0.058]);

/** 方格一格多大（逻辑像素） */
const CELL = 10;
/**
 * 方格一格多大（图上的像素）。固定的，从图的左上角排起，像一张铺在图上的网：框只是露出网的一块。按框的大小来定的话，
 * 拖着画时框每变一个像素，每一格的大小、位置都变，整片跟着跳。代价是框边上会剩半格，马赛克本来就是这样
 */
export const cellSize = (scale: number) => Math.max(2, Math.round(CELL * scale));
/** 每隔这么多格重复一遍（一千多点，看不出来）：只用算一次，画的时候整张贴。得是 3 和 2 的倍数，起伏才接得上 */
export const CELL_PERIOD = 120;

/** 整数混合 → [0, 1)。只用 32 位整数运算，两个平台、预览和导出算出来都一样 */
function hash(seed: number, x: number, y: number): number {
  let h = (seed ^ Math.imul(x | 0, 0x27d4eb2d) ^ Math.imul(y | 0, 0x165667b1)) | 0;
  h = Math.imul(h ^ (h >>> 15), 0x85ebca6b);
  h = Math.imul(h ^ (h >>> 13), 0xc2b2ae35);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

/** 图上第 (i, j) 格是三档里的哪一档：一小半是连成片的起伏，剩下是每格自己的随机数。和底下写了什么、框在哪都没有关系 */
export function cellLevel(seed: number, column: number, row: number): 0 | 1 | 2 {
  const wrap = (v: number, n: number) => ((v % n) + n) % n;
  const i = wrap(column, CELL_PERIOD);
  const j = wrap(row, CELL_PERIOD);
  const x = Math.floor(i / 3);
  const y = Math.floor(j / 2);
  const right = wrap(x + 1, CELL_PERIOD / 3);
  const below = wrap(y + 1, CELL_PERIOD / 2);
  const a = smooth(i / 3 - x);
  const b = smooth(j / 2 - y);
  const drift = (hash(seed, x, y) * (1 - a) + hash(seed, right, y) * a) * (1 - b) + (hash(seed, x, below) * (1 - a) + hash(seed, right, below) * a) * b;
  const n = clamp((0.35 * drift + 0.65 * hash(seed + 9, i, j) - 0.12) / 0.76, 0, 1);
  return Math.round(n * 2) as 0 | 1 | 2;
}

// ───────────────────────── 形状 ─────────────────────────

/**
 * 挨在一起（隔不到 `gap`）的打码块当成一片取色：返回每块所在那一片的外框（下标和输入对应）。
 * 颜色一起取，叠着涂几笔、一行行盖过去才看不出接缝。
 */
export function clusterBoxes(boxes: readonly Rect[], gap: number): Rect[] {
  let groups = boxes.map((box, i) => ({ box, ids: [i] }));
  for (let changed = true; changed; ) {
    changed = false;
    const next: typeof groups = [];
    for (const g of groups) {
      // 合大之后可能又碰到前面已经分好的，所以外面再转一圈，直到不再变大
      const hit = next.find(
        (o) =>
          g.box.x < o.box.x + o.box.width + gap &&
          o.box.x < g.box.x + g.box.width + gap &&
          g.box.y < o.box.y + o.box.height + gap &&
          o.box.y < g.box.y + g.box.height + gap,
      );
      if (!hit) {
        next.push(g);
        continue;
      }
      const x = Math.min(hit.box.x, g.box.x);
      const y = Math.min(hit.box.y, g.box.y);
      hit.box = {
        x,
        y,
        width: Math.max(hit.box.x + hit.box.width, g.box.x + g.box.width) - x,
        height: Math.max(hit.box.y + hit.box.height, g.box.y + g.box.height) - y,
      };
      hit.ids.push(...g.ids);
      changed = true;
    }
    groups = next;
  }
  const out = new Array<Rect>(boxes.length);
  for (const g of groups) for (const i of g.ids) out[i] = g.box;
  return out;
}

/**
 * 涂抹的一笔 → 几个把它盖全的矩形（交给后端：原位翻译识字之前把打码的地方先抹掉）。
 * 顺着一行字横着涂的，通常就一个；斜着、拐弯的拆成几段，免得一个大框把旁边没涂的字也抹掉。
 */
export function strokeRects(points: readonly { x: number; y: number }[], width: number): Rect[] {
  const r = width / 2;
  const out: Rect[] = [];
  let x0 = 0;
  let y0 = 0;
  let x1 = 0;
  let y1 = 0;
  const open = (x: number, y: number) => {
    x0 = x1 = x;
    y0 = y1 = y;
  };
  const close = () => out.push({ x: Math.floor(x0 - r), y: Math.floor(y0 - r), width: Math.ceil(x1 + r) - Math.floor(x0 - r), height: Math.ceil(y1 + r) - Math.floor(y0 - r) });
  points.forEach((p, i) => {
    const prev = points[i - 1];
    if (!prev) return open(p.x, p.y);
    // 鼠标甩得快时两个点隔得远，中间补上
    const steps = Math.max(1, Math.ceil(Math.hypot(p.x - prev.x, p.y - prev.y) / Math.max(1, r)));
    for (let s = 1; s <= steps; s += 1) {
      const from = { x: prev.x + ((p.x - prev.x) * (s - 1)) / steps, y: prev.y + ((p.y - prev.y) * (s - 1)) / steps };
      const x = prev.x + ((p.x - prev.x) * s) / steps;
      const y = prev.y + ((p.y - prev.y) * s) / steps;
      const w = Math.max(x1, x) - Math.min(x0, x);
      const h = Math.max(y1, y) - Math.min(y0, y);
      // 两个方向都拉开了 = 拐弯了、斜着走的：到这儿收成一个，从上一个点接着另起一个
      if (w > r && h > r) {
        close();
        open(from.x, from.y);
      }
      x0 = Math.min(x0, x);
      y0 = Math.min(y0, y);
      x1 = Math.max(x1, x);
      y1 = Math.max(y1, y);
    }
  });
  if (points.length) close();
  return out;
}
