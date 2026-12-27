// 标注引擎：截图遮罩和图片编辑器共用。
//
// 刻意写成命令式类而不是 React state：拖拽绘制时每个 pointermove 都要重画，走 React
// 重渲染达不到 60fps（规格 02 §4 最后一条）。React 只订阅"版本号"来刷新撤销按钮之类。
//
// 两块画布都是**图像物理像素分辨率**：已完成的标注一块、正在画的那一笔一块（画完合并）。
//
// 画完的标注可以再选中：拖动挪位置，拖控制点改大小（矩形、椭圆、框选的打码、文字块是八个点，
// 箭头是两头，文字是四个角、按比例缩放字号），Delete 删掉，选中时改颜色 / 粗细直接作用在它身上。
// 撤销按"操作"回退（加、挪、改、删都算一步），每步前存一份快照。

import { canvasToBlob, context2d, createCanvas } from '@/lib/canvas';
import {
  constrainAngle,
  constrainSquare,
  fromPoints,
  handlePoint,
  HANDLES,
  intersect,
  resizeByHandle,
  union,
  type Handle,
  type Point,
  type Rect,
} from '@/views/capture/geometry';

import { FrostScreen, warmFrost } from './frostLayer';
import { MaskFades } from './maskFade';
import { DEFAULT_FILL_OPACITY, newId, type Annotation, type TextStyle, type Tool, type ToolOptions, type Watermark } from './model';
import {
  annotationBounds,
  drawAnnotation,
  drawSpotlights,
  drawWatermark,
  frostAreas,
  frostCovers,
  isMask,
  LABEL_REVEAL_MS,
  maskGroups,
  maskTurned,
  measureText,
  placeMagnifier,
  releaseVeils,
  type Backdrop,
  type Mask,
  type PaintEnv,
} from './render';
import { instantiate, listTemplates } from './templates';
import { strokeRects, type FramePart } from './veil';

type Spotlight = Extract<Annotation, { kind: 'spotlight' }>;
const isSpotlight = (a: Annotation): a is Spotlight => a.kind === 'spotlight';
const isFrost = (a: Annotation) => isMask(a) && a.mode === 'frost';
/** 有矩形范围、能拖八个控制点改大小的标注 */
const isBoxed = (a: Annotation): a is Extract<Annotation, { rect: Rect }> =>
  a.kind === 'rect' || a.kind === 'ellipse' || a.kind === 'mosaicRect' || a.kind === 'label' || a.kind === 'highlightRect' || a.kind === 'spotlight';

export interface TextDraft {
  at: Point;
  content: string;
  color: string;
  fontSize: number;
  bold: boolean;
  style?: TextStyle;
  /** 重新编辑已有文字时，原来那条的 id */
  editing?: string;
}

/** 选中标注上的控制点：矩形类八个方向，箭头两头，角度标注还有顶点 */
export type AnnotationHandle = Handle | 'from' | 'to' | 'vertex';

export interface SelectionInfo {
  id: string;
  kind: Annotation['kind'];
  /** 虚线框（箭头没有） */
  outline: Rect | null;
  handles: { id: AnnotationHandle; at: Point }[];
}

const MAX_HISTORY = 100;
/** 多久之内对同一个标注的连续改样式算一步撤销 */
const RESTYLE_MERGE_MS = 800;
/** 文字只有四个角能拖：字是按比例缩放的，拉单边没有意义 */
const TEXT_HANDLES: Handle[] = ['nw', 'ne', 'se', 'sw'];

/** 拖文字的某个角：按拖出来的框和原框的比例缩放字号，对角保持不动。 */
function scaledText(o: Extract<Annotation, { kind: 'text' }>, handle: Handle, p: Point): Annotation {
  const b = annotationBounds(o);
  const r = resizeByHandle(b, handle, p);
  const ratio = Math.max(0.2, Math.min(10, (r.width / b.width + r.height / b.height) / 2));
  const fontSize = Math.max(6, o.fontSize * ratio);
  const m = measureText({ content: o.content, fontSize, bold: o.bold });
  // annotationBounds 比文字本身四周各宽 2 像素
  const w = m.width + 4;
  const h = m.height + 4;
  const left = handle.includes('w') ? b.x + b.width - w : b.x;
  const top = handle.includes('n') ? b.y + b.height - h : b.y;
  return { ...o, fontSize, at: { x: left + 2, y: top + 2 } };
}

function distToSegment(p: Point, a: Point, b: Point): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len2 = dx * dx + dy * dy;
  const t = len2 ? Math.max(0, Math.min(1, ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2)) : 0;
  return Math.hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy));
}

/** 离一串点连成的线不超过 `dist` */
function nearPath(points: readonly Point[], p: Point, dist: number): boolean {
  if (points.length === 1) return Math.hypot(p.x - points[0]!.x, p.y - points[0]!.y) <= dist;
  for (let i = 1; i < points.length; i += 1) if (distToSegment(p, points[i - 1]!, points[i]!) <= dist) return true;
  return false;
}

/** 系统开着"减少动画"（见 lib/theme.ts、base.css）：打码换颜色直接到位。单测里没有网页，也直接到位 */
const still = () =>
  typeof document === 'undefined' || document.documentElement.dataset.reducedMotion === 'true' || window.matchMedia('(prefers-reduced-motion: reduce)').matches;

const newSeed = () => crypto.getRandomValues(new Int32Array(1))[0]!;

const inRect = (r: Rect, p: Point, pad = 0) => p.x >= r.x - pad && p.x <= r.x + r.width + pad && p.y >= r.y - pad && p.y <= r.y + r.height + pad;

const inside = (r: Rect, o: Rect) => r.x >= o.x && r.y >= o.y && r.x + r.width <= o.x + o.width && r.y + r.height <= o.y + o.height;

/** 平移一个标注（返回新对象，不改原来的）。 */
function translated(a: Annotation, dx: number, dy: number): Annotation {
  const mv = (p: Point) => ({ x: p.x + dx, y: p.y + dy });
  const mr = (r: Rect) => ({ ...r, x: r.x + dx, y: r.y + dy });
  switch (a.kind) {
    case 'rect':
    case 'ellipse':
    case 'mosaicRect':
    case 'label':
    case 'highlightRect':
    case 'spotlight':
      return { ...a, rect: mr(a.rect) };
    case 'arrow':
      return { ...a, from: mv(a.from), to: mv(a.to) };
    case 'pen':
    case 'highlight':
    case 'mosaic':
      return { ...a, points: a.points.map(mv) };
    case 'text':
    case 'counter':
      return { ...a, at: mv(a.at) };
    case 'magnifier':
      return { ...a, source: mr(a.source), center: mv(a.center) };
    case 'distance':
      return { ...a, from: mv(a.from), to: mv(a.to) };
    case 'angle':
      return { ...a, vertex: mv(a.vertex), a: mv(a.a), b: mv(a.b) };
  }
}

/** 哪个工具的选项对应这个标注（选中时二级工具条显示它的选项） */
export function toolOf(a: Annotation): Tool | null {
  switch (a.kind) {
    case 'rect':
    case 'ellipse':
    case 'arrow':
    case 'pen':
    case 'text':
    case 'counter':
      return a.kind;
    case 'highlight':
    case 'highlightRect':
    case 'spotlight':
    case 'magnifier':
      return 'highlight';
    case 'mosaicRect':
      return 'mosaic';
    case 'distance':
    case 'angle':
      return 'measure';
    default:
      return null;
  }
}

export class AnnotationEngine {
  annotations: Annotation[] = [];
  draft: Annotation | null = null;
  text: TextDraft | null = null;
  clip: Rect | null = null;
  /** 真正留下来的几块（`clip` 是它们的外接矩形）：多选框拼图的每一块、自由画的那一圈。null = 就是 `clip` 这一整块 */
  private clipParts: readonly FramePart[] | null = null;
  /** 选区外面的那截也画出来、但淡一些（录制框外面不压暗，要看得出画出框的部分不会录进去）；false = 裁掉 */
  ghostOutside = false;
  backdrop: Backdrop = { pixels: null, bitmap: null };
  /** 物理像素 / CSS 像素，用来把工具选项换成物理尺寸 */
  scale = 1;
  /**
   * 画布左上角对应的图像坐标。截图遮罩的画布覆盖整块屏，原点恒为 (0,0)；
   * 编辑器里超长图片只给可见区域建画布，滚动时移动原点。
   */
  origin: Point = { x: 0, y: 0 };
  /**
   * 编辑器里图放大了多少：设备像素 / 图像像素。标注的坐标、粗细都按图像像素记，不跟着它变；它只管两件事：
   * 画布按屏幕的像素画（放大看线条照样锐利，缩小看长图也不用开一张几千万像素的画布），手感上的距离（误触、
   * 抖动、橡皮擦）在屏幕上一样大。截图遮罩里恒为 1，导出时不用它
   */
  zoom = 1;
  version = 0;
  /** 选中的标注 id */
  selected: string | null = null;
  /** 上一次改选中标注样式的时间（合并撤销用，见 `applyOptions`） */
  private lastRestyle: { id: string; at: number } | null = null;

  private committed: HTMLCanvasElement | null = null;
  private drafting: HTMLCanvasElement | null = null;
  private listeners = new Set<() => void>();
  private start: Point | null = null;
  private lastDraftBounds: Rect | null = null;
  /** 已提交的那层画布上现在有没有东西（没有就不用清） */
  private committedDirty = false;
  private history: Annotation[][] = [];
  /** 撤销掉、还能重做回来的，下一步要重做的在最后 */
  private undone: Annotation[][] = [];
  /** 撤销记录满了以后从最早那头丢掉的步数（见 `depth`） */
  private dropped = 0;
  private transform: { handle: AnnotationHandle | 'move'; at: Point; orig: Annotation; moved: boolean } | null = null;
  /** 水印（整张图平铺），null = 不画。不进撤销历史：改设置一样随时开关 */
  watermark: Watermark | null = null;
  /** 角度标注画完第一条边、松开了鼠标：在等第二条边（移鼠标定方向，再点一下完成） */
  private anglePending = false;
  /** 打码花纹的种子：同一张图里不变（撤销、滚动、拖动都不闪），换图才换 */
  private veilSeed = newSeed();
  /** 打码换颜色时缓着走，走到哪了 */
  private fades = new MaskFades(still);
  /** 打码的「模糊」画在屏幕上：没算好的先铺别的，算好了缓着换 */
  private frost = new FrostScreen(still);
  /** 选着「模糊」：趁还没开始拖先算好（见 `expectFrost`） */
  private frostWanted = false;
  private warming: ReturnType<typeof setTimeout> | undefined;
  /** 和正在画的那块挨着、靠它取过颜色的打码（id）：那块挪开以后还得再看它们一次 */
  private stirred = new Set<string>();
  /** 排在下一帧的重画：'draft' 正在画的那一笔，'committed' 已画好的那一层 */
  private pending: { raf: number; draft: boolean; committed: boolean } = { raf: 0, draft: false, committed: false };
  /** 橡皮擦正按着：拖过的标注都擦掉，整次拖动算一步撤销 */
  private erasing: { checkpointed: boolean; tolerance: number } | null = null;

  attach(committed: HTMLCanvasElement | null, drafting: HTMLCanvasElement | null) {
    this.committed = committed;
    this.drafting = drafting;
    this.renderCommitted();
  }

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private changed() {
    this.version += 1;
    for (const fn of this.listeners) fn();
  }

  reset() {
    this.stopReveal();
    this.cancelPending();
    releaseVeils();
    this.fades.clear();
    this.frost.clear();
    clearTimeout(this.warming);
    this.stirred.clear();
    this.veilSeed = newSeed();
    this.lockedGroups.clear();
    this.annotations = [];
    this.draft = null;
    this.text = null;
    this.start = null;
    this.selected = null;
    this.transform = null;
    this.erasing = null;
    this.anglePending = false;
    this.watermark = null;
    this.history = [];
    this.undone = [];
    this.dropped = 0;
    this.clearCanvas(this.committed);
    this.committedEmpty = true;
    this.clearCanvas(this.drafting);
    this.committedDirty = false;
    this.changed();
  }

  /**
   * `parts`：真正留下来的是哪几块（拼图的每一块、自由画的轮廓），不传就是 `clip` 这一整块。画到几块之间空处的标注
   * 裁掉，聚光灯、水印照外接矩形铺；打码不看留不下来的地方是什么颜色
   */
  setClip(clip: Rect | null, parts: readonly FramePart[] | null = null) {
    const frosted = this.annotations.some(isFrost);
    if (frosted) this.frost.clipMoved(performance.now());
    this.clip = clip;
    this.clipParts = clip ? parts : null;
    if (frosted || this.frostWanted) this.warm(200);
    // 拖选区时每帧都会走到这里。没有标注时画布本来就是空的，不用再整块清一遍
    // （4K 画布清一次就要几毫秒，还得把整张画布重新上传给合成器）
    if (this.annotations.length === 0 && !this.watermark && this.committedEmpty) return;
    this.renderCommitted();
  }

  setGhostOutside(on: boolean) {
    if (this.ghostOutside === on) return;
    this.ghostOutside = on;
    this.renderCommitted();
    this.renderDraft();
  }

  setBackdrop(b: Backdrop) {
    if (b.pixels !== this.backdrop.pixels) {
      this.fades.clear();
      this.frost.clear();
    }
    this.backdrop = b;
    this.renderCommitted();
    this.renderDraft();
    if (this.frostWanted) this.warm();
  }

  /** 选没选着打码的「模糊」。选着的时候，看得到的那一片趁还没开始拖先算好，换图、滚动、改选区以后接着算 */
  expectFrost(on: boolean) {
    this.frostWanted = on;
    if (on) this.warm();
    else clearTimeout(this.warming);
  }

  /** 每次只算几毫秒，不挡着界面。`wait`：过多久开始（选区还在拖着变，等停下来） */
  private warm(wait = 0) {
    clearTimeout(this.warming);
    const run = () => {
      const c = this.committed;
      const px = this.backdrop.pixels;
      if (!c || !px || !this.clip) return;
      // 正在拖着画：画的那边自己会算
      if (this.maskDraft) return void (this.warming = setTimeout(run, 100));
      const visible = this.onCanvas(c);
      const { frame, scale, seed, masks } = this.paintEnv(this.annotations, visible);
      if (!warmFrost({ px, frame, covers: frostCovers(masks), scale, seed }, visible, performance.now() + 4, this.zoom)) this.warming = setTimeout(run, 0);
    };
    this.warming = setTimeout(run, wait);
  }

  // ───────────────────────── 历史 ─────────────────────────

  /** 改动之前调一次：存一份快照，撤销时回到这里。 */
  private checkpoint() {
    this.history.push(structuredClone(this.annotations));
    // 退回去之后又改了新的：原来往前的那些对不上了
    this.undone = [];
    if (this.history.length > MAX_HISTORY) {
      this.history.shift();
      this.dropped += 1;
    }
  }

  /**
   * 标注一共改过多少步（撤销会往回减）。拼图时加框、挪框另有一本撤销记录，靠它比谁更晚：
   * 所以丢掉的老步数也要算上，不然满 100 步以后它就不涨了，分不出先后
   */
  get depth(): number {
    return this.dropped + this.history.length;
  }

  get canUndo(): boolean {
    return this.history.length > 0;
  }

  get canRedo(): boolean {
    return this.undone.length > 0;
  }

  undo() {
    const prev = this.history.pop();
    if (!prev) return;
    this.undone.push(this.annotations);
    this.travel(prev);
  }

  /** 把刚撤销的一步再做回来 */
  redo() {
    const next = this.undone.pop();
    if (!next) return;
    this.history.push(this.annotations);
    this.travel(next);
  }

  /** 换成撤销记录里的另一版 */
  private travel(to: Annotation[]) {
    // 接着改同一个标注的样式要另记一步：并进撤销之前那一步的话，这次改动就撤销不掉了
    this.lastRestyle = null;
    // 退回去的打码一下子就换了地方，颜色也直接到位；旁边跟着换色的照旧缓着走
    for (const a of to) {
      const now = isMask(a) && this.find(a.id);
      if (now && JSON.stringify(annotationBounds(a)) !== JSON.stringify(annotationBounds(now))) this.fades.forget(a.id);
    }
    this.annotations = to;
    if (this.selected && !this.find(this.selected)) this.selected = null;
    this.renderCommitted();
    this.changed();
  }

  // ───────────────────────── 绘制 ─────────────────────────

  begin(tool: Exclude<Tool, 'text'>, p: Point, opts: ToolOptions) {
    // 角度标注的第二次点击：定下第二条边，完成
    if (this.anglePending && this.draft?.kind === 'angle') {
      this.anglePending = false;
      this.draft.b = p;
      this.end();
      return;
    }
    const s = this.scale;
    this.start = p;
    this.selected = null;
    if (tool === 'template') {
      // 模板：整组插进来，左上角放在点的位置
      const t = listTemplates().find((x) => x.id === opts.template.selected);
      this.start = null;
      if (t) this.addAll(instantiate(t, p, s));
      return;
    }
    if (tool === 'watermark') {
      this.start = null;
      return;
    }
    if (tool === 'eraser') {
      this.erasing = { checkpointed: false, tolerance: (6 * s) / this.zoom };
      this.eraseAt(p);
      this.changed();
      return;
    }
    switch (tool) {
      case 'rect':
      case 'ellipse': {
        const o = opts[tool];
        this.draft = { kind: tool, id: newId(), rect: fromPoints(p, p), color: o.color, lineWidth: o.lineWidth * s, filled: o.filled, fillOpacity: o.fillOpacity, dash: o.dash };
        break;
      }
      case 'arrow': {
        const o = opts.arrow;
        this.draft = { kind: 'arrow', id: newId(), from: p, to: p, color: o.color, lineWidth: o.lineWidth * s, style: o.style, dash: o.dash };
        break;
      }
      case 'pen':
        this.draft = { kind: 'pen', id: newId(), points: [p], color: opts.pen.color, lineWidth: opts.pen.lineWidth * s };
        break;
      case 'highlight': {
        const o = opts.highlight;
        this.draft =
          o.shape === 'brush'
            ? { kind: 'highlight', id: newId(), points: [p], color: o.color, lineWidth: o.lineWidth * s }
            : o.shape === 'rect'
              ? { kind: 'highlightRect', id: newId(), rect: fromPoints(p, p), color: o.color }
              : o.shape === 'magnifier'
                ? { kind: 'magnifier', id: newId(), source: fromPoints(p, p), ...placeMagnifier(fromPoints(p, p), this.roomAt(p)), color: o.color }
                : { kind: 'spotlight', id: newId(), rect: fromPoints(p, p), dim: o.dim };
        break;
      }
      case 'measure': {
        const o = opts.measure;
        this.draft =
          o.shape === 'distance'
            ? { kind: 'distance', id: newId(), from: p, to: p, color: o.color, lineWidth: o.lineWidth * s, unit: o.unit, scale: s }
            : { kind: 'angle', id: newId(), vertex: p, a: p, b: p, color: o.color, lineWidth: o.lineWidth * s };
        break;
      }
      case 'counter': {
        const o = opts.counter;
        // 接着现有最大的编号往下数：删掉中间某个不影响后面新加的
        const n = this.annotations.reduce((m, a) => (a.kind === 'counter' ? Math.max(m, a.n) : m), 0) + 1;
        this.draft = { kind: 'counter', id: newId(), at: p, n, numbering: o.numbering, color: o.color, size: o.size * s };
        break;
      }
      case 'mosaic': {
        const o = opts.mosaic;
        this.draft =
          o.shape === 'rect'
            ? { kind: 'mosaicRect', id: newId(), rect: fromPoints(p, p), mode: o.mode, color: o.color }
            : { kind: 'mosaic', id: newId(), points: [p], brushSize: o.brushSize * s, mode: o.mode, color: o.color };
        break;
      }
    }
    this.renderDraft();
    this.changed();
  }

  update(p: Point, shift: boolean) {
    if (this.erasing) {
      this.eraseAt(p);
      return;
    }
    const d = this.draft;
    const start = this.start;
    if (!d || !start) return;
    switch (d.kind) {
      case 'rect':
      case 'ellipse':
      case 'mosaicRect':
      case 'highlightRect':
      case 'spotlight':
        d.rect = fromPoints(start, shift ? constrainSquare(start, p) : p);
        break;
      case 'counter':
        // 按下之后拖一拖再松手：编号跟着挪，方便摆准
        d.at = p;
        break;
      case 'distance':
        d.to = shift ? constrainAngle(start, p) : p;
        break;
      case 'angle':
        // 先拖第一条边；松手后移鼠标定第二条边
        if (this.anglePending) d.b = shift ? constrainAngle(d.vertex, p) : p;
        else {
          d.a = shift ? constrainAngle(start, p) : p;
          d.b = d.a;
        }
        break;
      case 'magnifier': {
        // 框要放大的那块；圆跟着摆在旁边
        d.source = fromPoints(start, shift ? constrainSquare(start, p) : p);
        const placed = placeMagnifier(d.source, this.roomAt(start));
        d.center = placed.center;
        d.radius = placed.radius;
        break;
      }
      case 'arrow':
        d.to = shift ? constrainAngle(start, p) : p;
        break;
      case 'pen':
      case 'highlight':
      case 'mosaic': {
        const last = d.points[d.points.length - 1];
        // 太密的采样点没有意义，还会让贝塞尔平滑变抖
        if (!last || Math.hypot(p.x - last.x, p.y - last.y) >= (1.5 * this.scale) / this.zoom) d.points.push(p);
        break;
      }
      default:
        break;
    }
    this.schedule('draft');
  }

  /**
   * 排到下一帧再画。高回报率的鼠标一帧里能来七八次移动，每次都重画的话，前面几次画了也没人看得到，
   * 白白把这一帧的时间用光
   */
  private schedule(what: 'draft' | 'committed') {
    const p = this.pending;
    p[what] = true;
    if (p.raf) return;
    p.raf = requestAnimationFrame(() => {
      const { draft, committed } = p;
      this.cancelPending();
      if (committed || (draft && this.stirs())) this.renderCommitted();
      if (draft) this.renderDraft();
    });
  }

  /** 排着的那次不用了（马上要当场画，或者东西已经没了） */
  private cancelPending() {
    const p = this.pending;
    if (p.raf) cancelAnimationFrame(p.raf);
    p.raf = 0;
    p.draft = false;
    p.committed = false;
  }

  /** 草稿没有了，不用再画它。已画好的那层排着的照旧：可能正有打码在换颜色，取消了就停在半路 */
  private dropDraftFrame() {
    this.pending.draft = false;
    if (!this.pending.committed) this.cancelPending();
  }

  /** 画完一笔。太小的（误触）丢掉。 */
  end() {
    if (this.erasing) {
      this.erasing = null;
      this.start = null;
      this.changed();
      return;
    }
    const d = this.draft;
    // 角度的第一条边拖完了：留着草稿，接着等第二条边
    if (d?.kind === 'angle' && !this.anglePending && d.b === d.a) {
      if (Math.hypot(d.a.x - d.vertex.x, d.a.y - d.vertex.y) < (4 * this.scale) / this.zoom) {
        this.cancelDraft();
        return;
      }
      this.anglePending = true;
      this.changed();
      return;
    }
    this.dropDraftFrame();
    this.anglePending = false;
    this.draft = null;
    this.start = null;
    this.clearCanvas(this.drafting);
    this.lastDraftBounds = null;
    if (!d) return;
    const min = Math.max(1, 3 / this.zoom);
    const tiny =
      ((d.kind === 'rect' || d.kind === 'ellipse' || d.kind === 'mosaicRect' || d.kind === 'highlightRect' || d.kind === 'spotlight') &&
        (d.rect.width < min || d.rect.height < min)) ||
      (d.kind === 'magnifier' && (d.source.width < min || d.source.height < min)) ||
      ((d.kind === 'arrow' || d.kind === 'distance') && Math.hypot(d.to.x - d.from.x, d.to.y - d.from.y) < min + 1);
    if (tiny) {
      // 拖聚光灯时草稿是画在已提交那层上的，丢掉的话要把那层重画回去；挨着打码的也可能让旁边的换过颜色
      if (d.kind === 'spotlight' || isMask(d)) this.renderCommitted();
      this.changed();
      return;
    }
    this.checkpoint();
    this.annotations.push(d);
    this.renderCommitted();
    this.changed();
  }

  get drawing(): boolean {
    return this.draft !== null || this.erasing !== null;
  }

  /** 正在等角度标注的第二条边（松着鼠标也要跟着动） */
  get waitingSecondClick(): boolean {
    return this.anglePending;
  }

  /** 扔掉正在画的那一笔（Esc） */
  cancelDraft() {
    // 聚光灯的草稿是画在已提交那层上的，丢掉的话要把那层重画回去；打码的可能让旁边的换过颜色
    const spot = !!this.draft && (this.draft.kind === 'spotlight' || isMask(this.draft));
    this.dropDraftFrame();
    this.draft = null;
    this.start = null;
    this.anglePending = false;
    this.clearCanvas(this.drafting);
    this.lastDraftBounds = null;
    if (spot) this.renderCommitted();
    this.changed();
  }

  /** 开关 / 修改水印 */
  setWatermark(w: Watermark | null) {
    if (JSON.stringify(w) === JSON.stringify(this.watermark)) return;
    this.watermark = w;
    this.committedDirty = true;
    this.renderCommitted();
    this.changed();
  }

  /** 橡皮擦：擦掉这一点碰到的标注（锁住的译文块除外） */
  private eraseAt(p: Point) {
    const er = this.erasing;
    if (!er) return;
    const doomed = this.annotations.filter((a) => this.erasable(a, p, er.tolerance));
    if (!doomed.length) return;
    if (!er.checkpointed) {
      this.checkpoint();
      er.checkpointed = true;
    }
    const ids = new Set(doomed.map((a) => a.id));
    this.annotations = this.annotations.filter((a) => !ids.has(a.id));
    if (this.selected && ids.has(this.selected)) this.selected = null;
    this.renderCommitted();
    this.changed();
  }

  private erasable(a: Annotation, p: Point, tol: number): boolean {
    // 涂抹的打码平时点不中（是一片涂抹），橡皮擦要能擦：碰到笔画经过的地方就算
    if (a.kind === 'mosaic') return nearPath(a.points, p, a.brushSize / 2 + tol);
    // 空心框只认边，擦的时候框里面也算
    if (a.kind === 'rect' || a.kind === 'ellipse' || a.kind === 'spotlight') return inRect(a.rect, p, tol);
    return this.hits(a, p, tol);
  }

  // ───────────────────────── 图层顺序 ─────────────────────────

  /** 选中的标注往上 / 往下挪一层，或者直接到最上 / 最下。返回是否真的动了。 */
  reorderSelected(where: 'up' | 'down' | 'top' | 'bottom'): boolean {
    const id = this.selected;
    const i = this.annotations.findIndex((a) => a.id === id);
    if (i < 0) return false;
    const last = this.annotations.length - 1;
    const j = where === 'up' ? Math.min(last, i + 1) : where === 'down' ? Math.max(0, i - 1) : where === 'top' ? last : 0;
    if (j === i) return false;
    this.checkpoint();
    const [a] = this.annotations.splice(i, 1);
    this.annotations.splice(j, 0, a!);
    this.renderCommitted();
    this.changed();
    return true;
  }

  /** 一次加一批（截图原位翻译的译文块），算一步撤销。 */
  addAll(list: Annotation[]) {
    if (!list.length) return;
    this.checkpoint();
    this.annotations.push(...list);
    this.renderCommitted();
    this.changed();
  }

  /** 去掉某一组（比如全部译文块），算一步撤销。 */
  removeGroup(group: string) {
    if (!this.annotations.some((a) => a.kind === 'label' && a.group === group)) return;
    this.checkpoint();
    this.annotations = this.annotations.filter((a) => !(a.kind === 'label' && a.group === group));
    if (this.selected && !this.find(this.selected)) this.selected = null;
    this.renderCommitted();
    this.changed();
  }

  /** `within` 里打过码的地方（整数矩形，图像坐标）。照原图识字的功能要先把这些地方抹掉 */
  maskedAreas(within: Rect): Rect[] {
    return this.annotations.filter(isMask).flatMap((m) =>
      (m.kind === 'mosaicRect' ? [m.rect] : strokeRects(m.points, m.brushSize)).flatMap((r) => {
        const x = Math.floor(r.x);
        const y = Math.floor(r.y);
        const hit = intersect({ x, y, width: Math.ceil(r.x + r.width) - x, height: Math.ceil(r.y + r.height) - y }, within);
        return hit ? [hit] : [];
      }),
    );
  }

  /** 把打码块照原样画到另一张画布上（`ctx` 已经挪好，坐标就是图像坐标）。原图要在别处露面时用：截图翻译旁边的对照图 */
  drawMasks(ctx: CanvasRenderingContext2D, area: Rect) {
    const env = this.paintEnv(this.annotations, area);
    for (const m of env.masks) {
      ctx.save();
      drawAnnotation(ctx, m, env);
      ctx.restore();
    }
  }

  /** 某一组整体显示 / 隐藏（看原文），不算撤销步骤。 */
  setGroupHidden(group: string, hidden: boolean) {
    for (const a of this.annotations) if (a.kind === 'label' && a.group === group) a.hidden = hidden;
    if (hidden) this.selected = null;
    this.renderCommitted();
    this.changed();
  }

  hasGroup(group: string): boolean {
    return this.annotations.some((a) => a.kind === 'label' && a.group === group);
  }

  /** 锁住的组点不中、拖不动（译文默认锁着，鼠标在上面是选字；打开"移动"才解开） */
  private lockedGroups = new Set<string>();

  setGroupLocked(group: string, locked: boolean) {
    if (locked) this.lockedGroups.add(group);
    else this.lockedGroups.delete(group);
    const sel = this.selectedAnnotation;
    if (locked && sel?.kind === 'label' && sel.group === group) {
      this.selected = null;
      this.transform = null;
      this.changed();
    }
  }

  /** 译文显现：组里每块按 delayOf 给的毫秒数错开，底色先铺满，字再由虚到实浮上来（见 render.ts drawLabel） */
  private reveal: { start: number; delays: Map<string, number>; raf: number } | null = null;

  revealGroup(group: string, delayOf: (r: Rect) => number) {
    this.stopReveal();
    const delays = new Map<string, number>();
    for (const a of this.annotations) if (a.kind === 'label' && a.group === group) delays.set(a.id, delayOf(a.rect));
    if (delays.size === 0) return;
    const end = Math.max(...delays.values()) + LABEL_REVEAL_MS;
    const reveal = { start: performance.now(), delays, raf: 0 };
    const tick = () => {
      this.renderCommitted();
      if (performance.now() - reveal.start < end) reveal.raf = requestAnimationFrame(tick);
      else {
        this.reveal = null;
        this.renderCommitted();
      }
    };
    this.reveal = reveal;
    tick();
  }

  private stopReveal() {
    if (this.reveal) cancelAnimationFrame(this.reveal.raf);
    this.reveal = null;
  }

  private revealProgress(a: Annotation): number {
    const delay = this.reveal?.delays.get(a.id);
    if (delay === undefined || !this.reveal) return 1;
    return Math.min(1, Math.max(0, (performance.now() - this.reveal.start - delay) / LABEL_REVEAL_MS));
  }

  // ───────────────────────── 选中 / 挪动 / 改大小 ─────────────────────────

  find(id: string): Annotation | undefined {
    return this.annotations.find((a) => a.id === id);
  }

  get selectedAnnotation(): Annotation | null {
    return this.selected ? (this.find(this.selected) ?? null) : null;
  }

  /** 点中了哪个标注（从上往下找，译文总在最下面，见 `drawAll`）。涂抹的打码不参与。 */
  hit(p: Point, tolerance: number): Annotation | null {
    for (const labels of [false, true]) {
      for (let i = this.annotations.length - 1; i >= 0; i -= 1) {
        const a = this.annotations[i]!;
        if ((a.kind === 'label') === labels && this.hits(a, p, tolerance)) return a;
      }
    }
    return null;
  }

  private hits(a: Annotation, p: Point, tol: number): boolean {
    switch (a.kind) {
      case 'rect': {
        const r = a.rect;
        if (!inRect(r, p, tol)) return false;
        if (a.filled) return true;
        // 空心框只认边：框里面还能接着画别的
        const inset = a.lineWidth + tol;
        return !(p.x > r.x + inset && p.x < r.x + r.width - inset && p.y > r.y + inset && p.y < r.y + r.height - inset);
      }
      case 'ellipse': {
        const r = a.rect;
        const rx = r.width / 2;
        const ry = r.height / 2;
        if (rx < 1 || ry < 1) return false;
        const d = Math.hypot((p.x - r.x - rx) / rx, (p.y - r.y - ry) / ry);
        if (a.filled) return d <= 1 + tol / Math.min(rx, ry);
        return Math.abs(d - 1) * Math.min(rx, ry) <= a.lineWidth / 2 + tol;
      }
      case 'arrow':
        return distToSegment(p, a.from, a.to) <= (a.style === 'thick' ? a.lineWidth * 1.6 : a.lineWidth) + tol;
      case 'highlightRect':
        return inRect(a.rect, p, tol);
      case 'spotlight': {
        // 聚光灯只认边：框里正是要标注的地方，点进去要能接着画
        const r = a.rect;
        const t = tol + (2 * this.scale) / this.zoom;
        return inRect(r, p, t) && !(p.x > r.x + t && p.x < r.x + r.width - t && p.y > r.y + t && p.y < r.y + r.height - t);
      }
      case 'counter':
        return Math.hypot(p.x - a.at.x, p.y - a.at.y) <= a.size / 2 + tol;
      case 'magnifier':
        return Math.hypot(p.x - a.center.x, p.y - a.center.y) <= a.radius + tol || inRect(a.source, p, tol);
      case 'distance':
        return distToSegment(p, a.from, a.to) <= a.lineWidth * 2 + tol;
      case 'angle':
        return distToSegment(p, a.vertex, a.a) <= a.lineWidth * 2 + tol || distToSegment(p, a.vertex, a.b) <= a.lineWidth * 2 + tol;
      case 'highlight':
      case 'pen': {
        return nearPath(a.points, p, a.lineWidth / 2 + tol);
      }
      case 'text':
        return inRect(annotationBounds(a), p, tol);
      case 'mosaicRect':
        return inRect(a.rect, p, tol);
      case 'label':
        return !a.hidden && !(a.group && this.lockedGroups.has(a.group)) && inRect(a.rect, p, tol);
      case 'mosaic':
        return false;
    }
  }

  select(id: string | null) {
    if (this.selected === id) return;
    this.selected = id;
    this.changed();
  }

  /** 选中标注的虚线框和控制点（图像物理像素）。 */
  selectionInfo(): SelectionInfo | null {
    const a = this.selectedAnnotation;
    if (!a) return null;
    switch (a.kind) {
      case 'rect':
      case 'ellipse':
      case 'mosaicRect':
      case 'label':
      case 'highlightRect':
      case 'spotlight':
        return { id: a.id, kind: a.kind, outline: a.rect, handles: HANDLES.map((h) => ({ id: h, at: handlePoint(a.rect, h) })) };
      case 'arrow':
        return {
          id: a.id,
          kind: a.kind,
          outline: null,
          handles: [
            { id: 'from', at: a.from },
            { id: 'to', at: a.to },
          ],
        };
      case 'text': {
        const b = annotationBounds(a);
        return { id: a.id, kind: a.kind, outline: b, handles: TEXT_HANDLES.map((h) => ({ id: h, at: handlePoint(b, h) })) };
      }
      case 'distance':
        return {
          id: a.id,
          kind: a.kind,
          outline: null,
          handles: [
            { id: 'from', at: a.from },
            { id: 'to', at: a.to },
          ],
        };
      case 'angle':
        return {
          id: a.id,
          kind: a.kind,
          outline: null,
          handles: [
            { id: 'vertex', at: a.vertex },
            { id: 'from', at: a.a },
            { id: 'to', at: a.b },
          ],
        };
      case 'magnifier':
        // 拖圆心单独挪圆，拖圆边改大小（也就是改放大倍数）；拖别处整体挪
        return {
          id: a.id,
          kind: a.kind,
          outline: a.source,
          handles: [
            { id: 'from', at: a.center },
            { id: 'to', at: { x: a.center.x + a.radius, y: a.center.y } },
          ],
        };
      default:
        return { id: a.id, kind: a.kind, outline: annotationBounds(a), handles: [] };
    }
  }

  /** 点中了选中标注的哪个控制点。 */
  hitHandle(p: Point, radius: number): AnnotationHandle | null {
    const info = this.selectionInfo();
    if (!info) return null;
    for (const h of info.handles) if (Math.hypot(p.x - h.at.x, p.y - h.at.y) <= radius) return h.id;
    return null;
  }

  /** 按下：开始挪（'move'）或拖某个控制点。 */
  beginTransform(p: Point, handle: AnnotationHandle | 'move') {
    const a = this.selectedAnnotation;
    if (!a) return;
    this.transform = { handle, at: p, orig: structuredClone(a), moved: false };
  }

  get transforming(): boolean {
    return this.transform !== null;
  }

  updateTransform(p: Point, shift: boolean) {
    const tf = this.transform;
    if (!tf) return;
    const dx = p.x - tf.at.x;
    const dy = p.y - tf.at.y;
    // 抖一两个像素不算挪（单击文字要进编辑，不能因为手抖变成拖动）
    if (!tf.moved && Math.hypot(dx, dy) < (3 * this.scale) / this.zoom) return;
    if (!tf.moved) {
      tf.moved = true;
      this.checkpoint();
    }
    const o = tf.orig;
    let next: Annotation = o;
    if (tf.handle === 'move') {
      next = translated(o, dx, dy);
    } else if (o.kind === 'distance' && (tf.handle === 'from' || tf.handle === 'to')) {
      next = tf.handle === 'from' ? { ...o, from: shift ? constrainAngle(o.to, p) : p } : { ...o, to: shift ? constrainAngle(o.from, p) : p };
    } else if (o.kind === 'angle' && (tf.handle === 'from' || tf.handle === 'to' || tf.handle === 'vertex')) {
      next = tf.handle === 'vertex' ? { ...o, vertex: p } : tf.handle === 'from' ? { ...o, a: p } : { ...o, b: p };
    } else if (o.kind === 'magnifier' && (tf.handle === 'from' || tf.handle === 'to')) {
      next = tf.handle === 'from' ? { ...o, center: p } : { ...o, radius: Math.max(12 * this.scale, Math.hypot(p.x - o.center.x, p.y - o.center.y)) };
    } else if (o.kind === 'arrow' && (tf.handle === 'from' || tf.handle === 'to')) {
      next = tf.handle === 'from' ? { ...o, from: shift ? constrainAngle(o.to, p) : p } : { ...o, to: shift ? constrainAngle(o.from, p) : p };
    } else if (isBoxed(o) && tf.handle !== 'from' && tf.handle !== 'to' && tf.handle !== 'vertex') {
      next = { ...o, rect: resizeByHandle(o.rect, tf.handle, p) };
    } else if (o.kind === 'text' && tf.handle !== 'from' && tf.handle !== 'to' && tf.handle !== 'vertex') {
      next = scaledText(o, tf.handle, p);
    }
    this.replace(next, true);
  }

  /** 松手。返回是否真的挪 / 改了（没动 = 单击）。 */
  endTransform(): boolean {
    const moved = this.transform?.moved ?? false;
    this.transform = null;
    if (this.pending.committed) {
      this.cancelPending();
      this.renderCommitted();
    }
    this.changed();
    return moved;
  }

  /** `later`：拖着改的时候一帧只画一次（虚线框是界面画的，也在这一帧里更新，两边不会错开） */
  private replace(next: Annotation, later = false) {
    const i = this.annotations.findIndex((a) => a.id === next.id);
    if (i < 0) return;
    this.annotations[i] = next;
    if (later) this.schedule('committed');
    else this.renderCommitted();
    this.changed();
  }

  deleteSelected(): boolean {
    const id = this.selected;
    if (!id || !this.find(id)) return false;
    this.checkpoint();
    this.annotations = this.annotations.filter((a) => a.id !== id);
    this.selected = null;
    this.renderCommitted();
    this.changed();
    return true;
  }

  /** 选中时改了二级工具条上的选项：作用到它身上（CSS 像素 → 物理像素）。 */
  applyOptions(opts: ToolOptions) {
    const a = this.selectedAnnotation;
    if (!a) return;
    const s = this.scale;
    let next: Annotation = a;
    switch (a.kind) {
      case 'rect':
      case 'ellipse': {
        const o = opts[a.kind];
        next = { ...a, color: o.color, lineWidth: o.lineWidth * s, filled: o.filled, fillOpacity: o.fillOpacity, dash: o.dash };
        break;
      }
      case 'arrow':
        next = { ...a, color: opts.arrow.color, lineWidth: opts.arrow.lineWidth * s, style: opts.arrow.style, dash: opts.arrow.dash };
        break;
      case 'pen':
        next = { ...a, color: opts.pen.color, lineWidth: opts.pen.lineWidth * s };
        break;
      case 'highlight':
        next = { ...a, color: opts.highlight.color, lineWidth: opts.highlight.lineWidth * s };
        break;
      case 'highlightRect':
        next = { ...a, color: opts.highlight.color };
        break;
      case 'spotlight':
        next = { ...a, dim: opts.highlight.dim };
        break;
      case 'magnifier':
        next = { ...a, color: opts.highlight.color };
        break;
      case 'distance':
        next = { ...a, color: opts.measure.color, lineWidth: opts.measure.lineWidth * s, unit: opts.measure.unit };
        break;
      case 'angle':
        next = { ...a, color: opts.measure.color, lineWidth: opts.measure.lineWidth * s };
        break;
      case 'counter':
        next = { ...a, color: opts.counter.color, size: opts.counter.size * s, numbering: opts.counter.numbering };
        break;
      case 'text':
        next = { ...a, color: opts.text.color, fontSize: opts.text.fontSize * s, bold: opts.text.bold, style: opts.text.style };
        break;
      case 'mosaicRect':
        next = { ...a, mode: opts.mosaic.mode, color: opts.mosaic.color };
        break;
      default:
        return;
    }
    if (JSON.stringify(next) === JSON.stringify(a)) return;
    // 拖透明度滑块会连着改很多次：同一个标注一小会儿之内的连续修改只记一步撤销
    const now = performance.now();
    if (this.lastRestyle?.id !== a.id || now - this.lastRestyle.at > RESTYLE_MERGE_MS) this.checkpoint();
    this.lastRestyle = { id: a.id, at: now };
    this.replace(next);
  }

  /** 选中标注的选项（物理像素 → CSS 像素），用来让二级工具条显示它当前的样子。 */
  optionsOf(a: Annotation, base: ToolOptions): ToolOptions {
    const s = this.scale;
    const near = (v: number) => Math.round((v / s) * 2) / 2;
    switch (a.kind) {
      case 'rect':
      case 'ellipse':
        return {
          ...base,
          [a.kind]: { color: a.color, lineWidth: near(a.lineWidth), filled: a.filled, fillOpacity: a.fillOpacity ?? DEFAULT_FILL_OPACITY, dash: a.dash ?? 'solid' },
        };
      case 'arrow':
        return { ...base, arrow: { color: a.color, lineWidth: near(a.lineWidth), style: a.style, dash: a.dash ?? 'solid' } };
      case 'pen':
        return { ...base, pen: { color: a.color, lineWidth: near(a.lineWidth) } };
      case 'highlight':
        return { ...base, highlight: { ...base.highlight, shape: 'brush', color: a.color, lineWidth: near(a.lineWidth) } };
      case 'highlightRect':
        return { ...base, highlight: { ...base.highlight, shape: 'rect', color: a.color } };
      case 'spotlight':
        return { ...base, highlight: { ...base.highlight, shape: 'spotlight', dim: a.dim } };
      case 'magnifier':
        return { ...base, highlight: { ...base.highlight, shape: 'magnifier', color: a.color } };
      case 'distance':
        return { ...base, measure: { shape: 'distance', color: a.color, lineWidth: near(a.lineWidth), unit: a.unit } };
      case 'angle':
        return { ...base, measure: { ...base.measure, shape: 'angle', color: a.color, lineWidth: near(a.lineWidth) } };
      case 'counter':
        return { ...base, counter: { color: a.color, size: near(a.size), numbering: a.numbering } };
      case 'text':
        return { ...base, text: { color: a.color, fontSize: near(a.fontSize), bold: a.bold, style: a.style ?? 'plain' } };
      case 'mosaicRect':
        return { ...base, mosaic: { ...base.mosaic, mode: a.mode, shape: 'rect', color: a.color ?? base.mosaic.color } };
      default:
        return base;
    }
  }

  // ───────────────────────── 文字 ─────────────────────────

  /** 点中已有文字 → 返回它（用于重新编辑） */
  hitText(p: Point): Extract<Annotation, { kind: 'text' }> | null {
    for (let i = this.annotations.length - 1; i >= 0; i -= 1) {
      const a = this.annotations[i]!;
      if (a.kind !== 'text') continue;
      if (inRect(annotationBounds(a), p)) return a;
    }
    return null;
  }

  /** 重新编辑某条文字：先从画布上拿掉，输入框盖在原位。 */
  editText(id: string) {
    const a = this.find(id);
    if (!a || a.kind !== 'text') return;
    this.checkpoint();
    this.annotations = this.annotations.filter((x) => x.id !== id);
    this.selected = null;
    this.text = { at: a.at, content: a.content, color: a.color, fontSize: a.fontSize, bold: a.bold, style: a.style, editing: a.id };
    this.renderCommitted();
    this.changed();
  }

  startText(p: Point, opts: ToolOptions) {
    const existing = this.hitText(p);
    if (existing) {
      this.editText(existing.id);
      return;
    }
    const o = opts.text;
    // 点击位置作为第一行文字的垂直中心，体验上更像"在这里打字"
    const size = o.fontSize * this.scale;
    this.selected = null;
    this.text = { at: { x: p.x, y: p.y - (size * 1.4) / 2 }, content: '', color: o.color, fontSize: size, bold: o.bold, style: o.style };
    this.changed();
  }

  updateText(content: string) {
    if (this.text) {
      this.text.content = content;
      this.changed();
    }
  }

  /** 提交文字。返回是否真的加了内容。 */
  commitText(): boolean {
    const t = this.text;
    this.text = null;
    if (t && t.content.trim()) {
      // 重新编辑的那次在 editText 时已经存过快照
      if (!t.editing) this.checkpoint();
      this.annotations.push({ kind: 'text', id: t.editing ?? newId(), at: t.at, content: t.content.replace(/\s+$/, ''), color: t.color, fontSize: t.fontSize, bold: t.bold, style: t.style });
      this.renderCommitted();
      this.changed();
      return true;
    }
    this.changed();
    return false;
  }

  textSize(t: TextDraft) {
    return measureText({ content: t.content || ' ', fontSize: t.fontSize, bold: t.bold });
  }

  // ───────────────────────── 渲染 ─────────────────────────

  /** 放大镜的圆能摆的范围：拼图时是从哪个框里拉出来的就摆在哪个框里，摆进框之间的空处会被裁掉、看不见 */
  private roomAt(p: Point): Rect | null {
    return this.clipParts?.find((c) => inRect(c.rect, p))?.rect ?? this.clip;
  }

  /** 裁到选区里（拼图时是那几块）。自由画的轮廓外面不在这里裁：后端出图时整个切掉 */
  private clipTo(ctx: CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D) {
    if (!this.clip) return;
    ctx.beginPath();
    for (const { rect: r } of this.clipParts ?? [{ rect: this.clip }]) ctx.rect(r.x, r.y, r.width, r.height);
    ctx.clip();
  }

  private clearCanvas(c: HTMLCanvasElement | null) {
    const ctx = c?.getContext('2d');
    if (!c || !ctx) return;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, c.width, c.height);
  }

  /** `area`：这次画到的范围（图像坐标），选区外变淡只处理这一块 */
  private withClip(ctx: CanvasRenderingContext2D, fn: () => void, area?: Rect) {
    const c = this.clip;
    if (c && this.ghostOutside) {
      // 整个画上，再把选区外面的不透明度减掉一半（destination-out 按比例擦）
      ctx.save();
      fn();
      ctx.restore();
      const a = area ?? { x: this.origin.x, y: this.origin.y, width: ctx.canvas.width, height: ctx.canvas.height };
      ctx.save();
      ctx.globalCompositeOperation = 'destination-out';
      ctx.fillStyle = 'rgba(0,0,0,0.55)';
      ctx.beginPath();
      ctx.rect(a.x, a.y, a.width, a.height);
      ctx.rect(c.x, c.y, c.width, c.height);
      ctx.fill('evenodd');
      ctx.restore();
      return;
    }
    ctx.save();
    this.clipTo(ctx);
    fn();
    ctx.restore();
  }

  /** 编辑器滚动、缩放了：画布换到图上的 `origin` 那里，按 `zoom` 画。正在画的那一笔也要跟过去 */
  setView(origin: Point, zoom: number) {
    this.origin = origin;
    this.zoom = zoom;
    if (this.frostWanted || this.annotations.some(isFrost)) this.warm(60);
    this.renderCommitted();
    if (!this.draft) return;
    this.clearCanvas(this.drafting);
    this.lastDraftBounds = null;
    this.renderDraft();
  }

  /** 之后按图像坐标画 */
  private useImageSpace(ctx: CanvasRenderingContext2D) {
    const k = this.zoom;
    ctx.setTransform(k, 0, 0, k, -this.origin.x * k, -this.origin.y * k);
  }

  /** 已提交画布上现在什么都没画（setClip 据此跳过重画） */
  private committedEmpty = true;

  /** `extra`：正在拖的聚光灯草稿（它要和已有的聚光灯一起挖洞，只能画在这一层） */
  renderCommitted(extra?: Annotation) {
    const c = this.committed;
    const ctx = c?.getContext('2d');
    if (!c || !ctx) return;
    // 现在就画，排在下一帧的那次不用了
    this.pending.committed = false;
    const list = extra ? [...this.annotations, extra] : this.annotations;
    // 拖选区时每动一下都会走到这里（裁剪区变了）。画布和屏幕一样大，哪怕只是清空一遍，
    // 浏览器也得把整块画布重新提交给合成器；上面本来就是空的、也没有要画的，就什么都别做
    const empty = list.length === 0 && !this.watermark;
    if (empty && !this.committedDirty) return;
    this.committedDirty = !empty;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, c.width, c.height);
    this.committedEmpty = empty;
    this.useImageSpace(ctx);
    this.fades.begin(performance.now());
    this.frost.begin(performance.now(), this.zoom);
    this.withClip(ctx, () => this.drawAll(ctx, list, true, this.onCanvas(c)));
    this.fades.sweep(this.draft?.id);
    this.frost.sweep(this.draft?.id);
    // 有打码在换颜色、「模糊」还没算完：接着画下一帧，走完就停
    if (this.fades.moving || this.frost.moving) this.schedule('committed');
  }

  /** 正在画的那块打码 */
  private get maskDraft(): Mask | null {
    return this.draft && isMask(this.draft) ? this.draft : null;
  }

  /**
   * 正在画的那块打码挨近、离开了已画好的：挨着的几块一起取色，那几块的颜色、角也要跟着变。等到松手才变的话，松手那一下
   * 会跳。返回已画好的那层要不要重画
   */
  private stirs(): boolean {
    const d = this.maskDraft;
    const c = this.committed;
    if (!d || !c || !this.annotations.some(isMask)) return false;
    const env = this.screenEnv(this.annotations, this.onCanvas(c));
    // 看得到的一圈有多宽，见 render.ts 的 lookOf
    const m = 10 * this.scale;
    const b = annotationBounds(d);
    const around = { x: b.x - m, y: b.y - m, width: b.width + m * 2, height: b.height + m * 2 };
    // 「模糊」不看四周的颜色，可是哪几条边淡出、照片糊得多重要看挨着的（隔着别的几块连成一片的，那几块里总有一块挨着，重画
    // 是整层一起）；别的样式盖住的地方它不能看，照片上旁边一大格的颜色也跟着变
    const n = isFrost(d) ? m : 40 * this.scale;
    const reach = { x: b.x - n, y: b.y - n, width: b.width + n * 2, height: b.height + n * 2 };
    const near = new Set<string>();
    let turned = false;
    for (const a of env.masks) {
      const group = env.groups.get(a.id);
      const frost = isFrost(a);
      if (a === d || !(group || frost)) continue;
      const touch = group ? group.masks.includes(d) || intersect(group.area, around) : intersect(annotationBounds(a), reach);
      if (touch) near.add(a.id);
      else if (!this.stirred.has(a.id)) continue;
      // 整个压在正在画的框底下的看不到，不用为它重画那一层
      if (d.kind === 'mosaicRect' && inside(annotationBounds(a), d.rect)) continue;
      turned ||= frost || maskTurned(a, env);
    }
    this.stirred = near;
    return turned;
  }

  /** 这块画布上看得到的范围（图像坐标） */
  private onCanvas(c: HTMLCanvasElement): Rect {
    const all = { x: this.origin.x, y: this.origin.y, width: c.width / this.zoom, height: c.height / this.zoom };
    // 选区外面变淡的那种还要画出来，不能按选区裁
    return (this.clip && !this.ghostOutside && intersect(all, this.clip)) || all;
  }

  /** 画到屏幕上用的：正在画的那块打码也算上（已画好的要照着它换颜色），换颜色缓着走 */
  private screenEnv(list: readonly Annotation[], visible: Rect): PaintEnv {
    const d = this.maskDraft;
    const env = this.paintEnv(d ? [...list, d] : list, visible);
    return { ...env, live: !!d || !!this.transform?.moved, fades: this.fades, frost: this.frost, drafting: d };
  }

  /** 直接就是该有的颜色。导出、对照图用 */
  private paintEnv(list: readonly Annotation[], visible: Rect): PaintEnv {
    const masks = list.filter(isMask);
    const px = this.backdrop.pixels;
    const whole = px ? { x: 0, y: 0, width: px.width, height: px.height } : visible;
    const parts = this.clipParts ?? [{ rect: this.clip ?? whole }];
    const kept = parts.flatMap((c): FramePart[] => {
      const rect = intersect(whole, c.rect);
      return rect ? [{ ...c, rect }] : [];
    });
    const frame = kept.length ? kept : [{ rect: whole }];
    const areas = frostAreas(masks, this.scale);
    return { bg: this.backdrop, masks, groups: maskGroups(masks, this.scale), areas, covers: areas.size ? frostCovers(masks) : [], frame, visible, scale: this.scale, seed: this.veilSeed };
  }

  /**
   * 先统一画聚光灯的压暗（见 drawSpotlights），再画译文，最后按顺序画其余标注。
   * 译文总在最下面：它是照着没打码的原图翻的，盖在打码块上面的话，刚遮住的号码又写出来了
   */
  private drawAll(ctx: CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D, list: Annotation[], animate: boolean, visible: Rect) {
    const spots = list.filter(isSpotlight);
    if (spots.length && this.clip) drawSpotlights(ctx, spots, this.clip);
    const env = animate ? this.screenEnv(list, visible) : this.paintEnv(list, visible);
    for (const a of list) if (a.kind === 'label') drawAnnotation(ctx, a, env, animate && this.reveal ? this.revealProgress(a) : 1);
    for (const a of list) if (a.kind !== 'label') drawAnnotation(ctx, a, env);
    // 水印压在所有标注上面
    if (this.watermark && this.clip) drawWatermark(ctx, this.watermark, this.clip);
  }

  private renderDraft() {
    const c = this.drafting;
    const ctx = c?.getContext('2d');
    const d = this.draft;
    if (!c || !ctx || !d) return;
    if (d.kind === 'spotlight') {
      this.renderCommitted(d);
      return;
    }
    // 只清上一帧画过的那块，4K 画布整块清每帧也要好几毫秒
    const b = annotationBounds(d);
    const dirty = this.lastDraftBounds ? union(this.lastDraftBounds, b) : b;
    // 凑成画布上的整数像素再清：半个像素的边清不干净，拖过的地方会留一道淡印子
    const k = this.zoom;
    const x = Math.floor((dirty.x - this.origin.x) * k) - 2;
    const y = Math.floor((dirty.y - this.origin.y) * k) - 2;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(x, y, Math.ceil(dirty.width * k) + 5, Math.ceil(dirty.height * k) + 5);
    this.useImageSpace(ctx);
    this.lastDraftBounds = b;
    const env = this.screenEnv(this.annotations, this.onCanvas(c));
    this.fades.begin(performance.now());
    this.frost.begin(performance.now(), this.zoom);
    this.withClip(ctx, () => drawAnnotation(ctx, d, env), { x: b.x - 2, y: b.y - 2, width: b.width + 4, height: b.height + 4 });
    if (this.fades.moving || this.frost.moving) this.schedule('draft');
  }

  private get visible(): Annotation[] {
    return this.annotations.filter((a) => !(a.kind === 'label' && a.hidden));
  }

  /** 所有标注（∩ 裁剪区）的包围盒；没有标注返回 null。 */
  contentBounds(): Rect | null {
    let acc: Rect | null = null;
    for (const a of this.visible) {
      // 聚光灯压暗的是整个选区
      const b = a.kind === 'spotlight' && this.clip ? this.clip : annotationBounds(a);
      acc = acc ? union(acc, b) : b;
    }
    if (this.watermark && this.clip) acc = acc ? union(acc, this.clip) : this.clip;
    if (!acc) return null;
    const rounded = { x: Math.floor(acc.x), y: Math.floor(acc.y), width: Math.ceil(acc.width) + 1, height: Math.ceil(acc.height) + 1 };
    return this.clip ? intersect(rounded, this.clip) : rounded;
  }

  /** 导出标注层（透明背景 PNG），只导出有内容的那一块。 */
  async exportLayer(): Promise<{ png: Uint8Array; at: [number, number] } | null> {
    const b = this.contentBounds();
    if (!b) return null;
    const canvas = createCanvas(b.width, b.height);
    const ctx = context2d(canvas);
    // 不能当成"没有标注"返回空：那样会把没打码的原图复制、存出去
    if (!ctx) throw new Error('canvas 2d context failed');
    ctx.translate(-b.x, -b.y);
    this.clipTo(ctx);
    this.drawAll(ctx, this.visible, false, b);
    const blob = await canvasToBlob(canvas, 'image/png');
    return { png: new Uint8Array(await blob.arrayBuffer()), at: [b.x, b.y] };
  }
}
