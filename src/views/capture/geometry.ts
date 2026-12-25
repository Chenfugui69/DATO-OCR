// 截图选区几何（纯函数，单元测试见 geometry.test.ts）。
//
// 坐标约定：遮罩窗口只覆盖一块显示器。所有选区状态存**本屏局部物理像素**（整数），
// 只在渲染时除以缩放因子换成 CSS 像素。混合 DPI 下反过来存 CSS 像素会累积误差。

export interface Point {
  x: number;
  y: number;
}

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type Handle = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w';

export const HANDLES: Handle[] = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'];

export const HANDLE_CURSORS: Record<Handle, string> = {
  nw: 'nwse-resize',
  se: 'nwse-resize',
  ne: 'nesw-resize',
  sw: 'nesw-resize',
  n: 'ns-resize',
  s: 'ns-resize',
  e: 'ew-resize',
  w: 'ew-resize',
};

export const right = (r: Rect) => r.x + r.width;
export const bottom = (r: Rect) => r.y + r.height;

export function contains(r: Rect, p: Point): boolean {
  return p.x >= r.x && p.x < right(r) && p.y >= r.y && p.y < bottom(r);
}

/** 两点 → 正矩形（任意方向拖都行），包含两个端点所在像素，最小 1×1。 */
export function fromPoints(a: Point, b: Point): Rect {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, width: Math.abs(a.x - b.x) + 1, height: Math.abs(a.y - b.y) + 1 };
}

export function intersect(a: Rect, b: Rect): Rect | null {
  const x = Math.max(a.x, b.x);
  const y = Math.max(a.y, b.y);
  const r = Math.min(right(a), right(b));
  const btm = Math.min(bottom(a), bottom(b));
  return r > x && btm > y ? { x, y, width: r - x, height: btm - y } : null;
}

export function union(a: Rect, b: Rect): Rect {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, width: Math.max(right(a), right(b)) - x, height: Math.max(bottom(a), bottom(b)) - y };
}

export function area(r: Rect): number {
  return r.width * r.height;
}

/** 整体移动后夹回边界内（选区不能移出屏幕）。 */
export function clampMove(r: Rect, bounds: Rect): Rect {
  const width = Math.min(r.width, bounds.width);
  const height = Math.min(r.height, bounds.height);
  const x = Math.max(bounds.x, Math.min(r.x, right(bounds) - width));
  const y = Math.max(bounds.y, Math.min(r.y, bottom(bounds) - height));
  return { x, y, width, height };
}

/** 裁到边界内（框选、调整时用）。 */
export function clampRect(r: Rect, bounds: Rect): Rect {
  return intersect(r, bounds) ?? { x: bounds.x, y: bounds.y, width: 1, height: 1 };
}

/**
 * 拖动某个控制点调整选区。允许拖过对边（自动翻转）：始终以"固定的对角/对边"和
 * 当前鼠标位置重新求矩形。
 */
export function resizeByHandle(orig: Rect, handle: Handle, p: Point): Rect {
  let x1 = orig.x;
  let y1 = orig.y;
  let x2 = right(orig) - 1;
  let y2 = bottom(orig) - 1;
  if (handle.includes('w')) x1 = p.x;
  if (handle.includes('e')) x2 = p.x;
  if (handle.includes('n')) y1 = p.y;
  if (handle.includes('s')) y2 = p.y;
  return fromPoints({ x: x1, y: y1 }, { x: x2, y: y2 });
}

/**
 * 锁定宽高比（宽 / 高）时拖控制点：拖角按变化大的那一边定大小、对角不动；拖左右边按宽算高、
 * 拖上下边按高算宽，另一个方向以原来的中线为准对称伸缩。
 */
export function resizeWithRatio(orig: Rect, handle: Handle, p: Point, ratio: number): Rect {
  const raw = resizeByHandle(orig, handle, p);
  const corner = handle.length === 2;
  let { width, height } = raw;
  if (corner) {
    if (width / ratio >= height) height = Math.max(1, Math.round(width / ratio));
    else width = Math.max(1, Math.round(height * ratio));
    // 固定的是对角：往哪边拖，矩形就从对角往哪边长
    const ax = handle.includes('w') ? right(orig) : orig.x;
    const ay = handle.includes('n') ? bottom(orig) : orig.y;
    const x = p.x < ax ? ax - width : ax;
    const y = p.y < ay ? ay - height : ay;
    return { x, y, width, height };
  }
  if (handle === 'e' || handle === 'w') {
    height = Math.max(1, Math.round(width / ratio));
    return { x: raw.x, y: Math.round(orig.y + orig.height / 2 - height / 2), width, height };
  }
  width = Math.max(1, Math.round(height * ratio));
  return { x: Math.round(orig.x + orig.width / 2 - width / 2), y: raw.y, width, height };
}

/** 把选区改成某个宽高比：宽不变、按中心调高；调完超出边界再整体缩小 */
export function applyRatio(r: Rect, ratio: number, bounds: Rect): Rect {
  let width = r.width;
  let height = Math.max(1, Math.round(width / ratio));
  if (height > bounds.height) {
    height = bounds.height;
    width = Math.max(1, Math.round(height * ratio));
  }
  if (width > bounds.width) {
    width = bounds.width;
    height = Math.max(1, Math.round(width / ratio));
  }
  return clampMove({ x: Math.round(r.x + r.width / 2 - width / 2), y: Math.round(r.y + r.height / 2 - height / 2), width, height }, bounds);
}

export function handlePoint(r: Rect, h: Handle): Point {
  const cx = r.x + r.width / 2;
  const cy = r.y + r.height / 2;
  const x = h.includes('w') ? r.x : h.includes('e') ? right(r) : cx;
  const y = h.includes('n') ? r.y : h.includes('s') ? bottom(r) : cy;
  return { x, y };
}

/** 鼠标在哪个控制点上（`radius` 为命中半径，物理像素）。 */
export function hitHandle(r: Rect, p: Point, radius: number): Handle | null {
  for (const h of HANDLES) {
    const hp = handlePoint(r, h);
    if (Math.abs(hp.x - p.x) <= radius && Math.abs(hp.y - p.y) <= radius) return h;
  }
  // 边线本身也能拖（比控制点好点中）
  const nearX = (v: number) => Math.abs(p.x - v) <= radius / 2;
  const nearY = (v: number) => Math.abs(p.y - v) <= radius / 2;
  const inY = p.y > r.y && p.y < bottom(r);
  const inX = p.x > r.x && p.x < right(r);
  if (inY && nearX(r.x)) return 'w';
  if (inY && nearX(right(r))) return 'e';
  if (inX && nearY(r.y)) return 'n';
  if (inX && nearY(bottom(r))) return 's';
  return null;
}

/** 吸附：某个坐标距离任一候选线 ≤ threshold 时吸过去。 */
export function snapValue(v: number, lines: number[], threshold: number): number {
  let best = v;
  let bestDist = threshold + 1;
  for (const l of lines) {
    const d = Math.abs(l - v);
    if (d <= threshold && d < bestDist) {
      best = l;
      bestDist = d;
    }
  }
  return best;
}

export interface SnapLines {
  xs: number[];
  ys: number[];
}

/** 收集吸附线：各窗口的四条边 + 屏幕四条边（规格 02 §3.5.10）。 */
export function snapLines(rects: Rect[], screen: Rect): SnapLines {
  const xs = new Set<number>([screen.x, right(screen)]);
  const ys = new Set<number>([screen.y, bottom(screen)]);
  for (const r of rects) {
    xs.add(r.x);
    xs.add(right(r));
    ys.add(r.y);
    ys.add(bottom(r));
  }
  return { xs: [...xs], ys: [...ys] };
}

/** 给"正在拖的那几条边"做吸附。左/上边吸到线上；右/下边让 right/bottom 落到线上。 */
export function snapEdges(r: Rect, edges: { l?: boolean; t?: boolean; r?: boolean; b?: boolean }, lines: SnapLines, threshold: number): Rect {
  let x1 = r.x;
  let y1 = r.y;
  let x2 = right(r);
  let y2 = bottom(r);
  if (edges.l) x1 = snapValue(x1, lines.xs, threshold);
  if (edges.r) x2 = snapValue(x2, lines.xs, threshold);
  if (edges.t) y1 = snapValue(y1, lines.ys, threshold);
  if (edges.b) y2 = snapValue(y2, lines.ys, threshold);
  return { x: x1, y: y1, width: Math.max(1, x2 - x1), height: Math.max(1, y2 - y1) };
}

/** 整体移动时的吸附：四条边里离线最近的那条吸过去，尺寸不变。 */
export function snapMove(r: Rect, lines: SnapLines, threshold: number): Rect {
  const dx = bestShift([r.x, right(r)], lines.xs, threshold);
  const dy = bestShift([r.y, bottom(r)], lines.ys, threshold);
  return { ...r, x: r.x + dx, y: r.y + dy };
}

function bestShift(values: number[], lines: number[], threshold: number): number {
  let shift = 0;
  let best = threshold + 1;
  for (const v of values) {
    for (const l of lines) {
      const d = Math.abs(l - v);
      if (d <= threshold && d < best) {
        best = d;
        shift = l - v;
      }
    }
  }
  return shift;
}

// ───────────────────────── 浮层定位（CSS 像素） ─────────────────────────

export interface Size {
  width: number;
  height: number;
}

/**
 * 工具条位置（规格 02 §3.6.1–3.6.4）：
 * 选区正下方 8px、右对齐；下方放不下 → 上方 8px；上下都放不下 → 选区内部右下角；
 * 右对齐导致左边出屏 → 改为左对齐选区左边缘；最后整体夹回屏幕内。
 */
export function placeToolbar(sel: Rect, bar: Size, screen: Size, gap = 8): { x: number; y: number; inside: boolean } {
  let inside = false;
  let y: number;
  if (bottom(sel) + gap + bar.height <= screen.height) y = bottom(sel) + gap;
  else if (sel.y - gap - bar.height >= 0) y = sel.y - gap - bar.height;
  else {
    y = bottom(sel) - gap - bar.height;
    inside = true;
  }
  let x = right(sel) - bar.width;
  if (inside) x = right(sel) - gap - bar.width;
  if (x < 0) x = sel.x;
  // 离屏幕左右边留 4，和二级条一样：贴死在边上，圆角和外沿像被切掉一块。屏幕窄得放不下就居中
  const edge = Math.max(0, Math.min(4, (screen.width - bar.width) / 2));
  x = Math.max(edge, Math.min(x, screen.width - bar.width - edge));
  y = Math.max(0, Math.min(y, screen.height - bar.height));
  return { x, y, inside };
}

/** 提示条在屏幕右下角、离底 20、高 40：工具条连同它的二级条（隔 6、高 40）会不会伸到那一块，盖住「完成」 */
export const overToast = (barY: number, barHeight: number, screenHeight: number): boolean => barY + barHeight + 46 > screenHeight - 68;

/** 拼图时的工具条：固定在屏幕底部正中，不跟着哪个框跑（几个框轮着调，跟着跑的话一直跳来跳去） */
export function dockToolbar(bar: Size, screen: Size, margin = 24): { x: number; y: number } {
  return { x: Math.max(0, (screen.width - bar.width) / 2), y: Math.max(0, screen.height - margin - bar.height) };
}

/**
 * 拉伸用的底块边长（CSS 像素，和 capture.css 里 .cap-mask / .cap-edge--fill 的宽高一致）。
 * 不能是 1：150% 缩放下 1 个 CSS 像素是 1.5 个物理像素，底块被对齐成 2×2，拉伸之后整块大三分之一，
 * 遮罩和框线全部错位。100 在 125% / 150% / 175% 下都是整数个物理像素。
 */
const STRETCH_BASE = 100;
/** 把底块拉成 w×h（CSS 像素）的 scale 写法 */
export const stretch = (w: number, h: number) => `scale(${Math.max(0, w) / STRETCH_BASE}, ${Math.max(0, h) / STRETCH_BASE})`;

/** 弹层离录制栏 6，离屏幕边至少 8（capture.css 的 --room-below / --room-above 是同一个数） */
const POP_GAP = 6 + 8;

/**
 * 录制栏的弹层往上开还是往下开：先往远离工具条的那边（`preferUp`），那边放不下、另一边更宽敞才换过去。
 * 两边都放不下就用宽敞的那边，高度由 CSS 封顶、在里面滚
 */
export function popsUp(bar: { y: number; height: number }, popHeight: number, screenHeight: number, preferUp: boolean): boolean {
  const above = bar.y - POP_GAP;
  const below = screenHeight - bar.y - bar.height - POP_GAP;
  const [first, second] = preferUp ? [above, below] : [below, above];
  return popHeight <= first || first >= second ? preferUp : !preferUp;
}

/** 尺寸标签：选区上方外侧 6px、左对齐；上方不足 30px 时移到选区内部左上角。 */
export function placeSizeHint(sel: Rect, hint: Size, screen: Size): { x: number; y: number } {
  const y = sel.y >= 30 ? sel.y - 6 - hint.height : sel.y + 6;
  const x = Math.max(0, Math.min(sel.x + (sel.y >= 30 ? 0 : 6), screen.width - hint.width));
  return { x, y: Math.max(0, y) };
}

/** 选区左上角留给尺寸标签的宽度，够放下 "3840 × 2160" */
const SIZE_HINT_ROOM = 96;

/**
 * 选区上方靠右的那几条（译文条、表格 / 公式的操作条、「截图翻译」这类说明）的横坐标：和选区右边对齐；
 * 选区太窄就排在尺寸标签右边，不压住它；靠近屏幕右边再往里收，和工具条一样留 4
 */
export function besideSizeHint(sel: { x: number; width: number }, width: number, screenWidth: number): number {
  return Math.max(0, Math.min(Math.max(sel.x + SIZE_HINT_ROOM, sel.x + sel.width - width), screenWidth - width - 4));
}

/** 放大镜：默认在鼠标右下方 (16,16)；靠右翻到左侧，靠下翻到上方。 */
export function placeMagnifier(cursor: Point, box: Size, screen: Size, offset = 16): { x: number; y: number } {
  let x = cursor.x + offset;
  let y = cursor.y + offset;
  if (x + box.width > screen.width) x = cursor.x - offset - box.width;
  if (y + box.height > screen.height) y = cursor.y - offset - box.height;
  return { x: Math.max(0, x), y: Math.max(0, y) };
}

/** 箭头 / 直线按住 Shift 时约束到 15° 的整数倍。 */
export function constrainAngle(from: Point, to: Point, stepDeg = 15): Point {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const len = Math.hypot(dx, dy);
  const step = (stepDeg * Math.PI) / 180;
  const angle = Math.round(Math.atan2(dy, dx) / step) * step;
  return { x: from.x + Math.cos(angle) * len, y: from.y + Math.sin(angle) * len };
}

/** 矩形/椭圆按住 Shift 约束为正方形/正圆。 */
export function constrainSquare(from: Point, to: Point): Point {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const s = Math.max(Math.abs(dx), Math.abs(dy));
  return { x: from.x + Math.sign(dx || 1) * s, y: from.y + Math.sign(dy || 1) * s };
}
