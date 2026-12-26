// 单测用的软件画布：测试跑在 Node 里，没有真的画布。只做打码用得到的那几样（矩形、圆角、粗线、贴图、裁剪、渐变），
// 边上照样算半透明的过渡 —— 要查的就是"边和角有没有露出底下的东西"，不能只认整格。
// 这里查的是画法对不对；两种浏览器自己的抗锯齿、缩放算法有没有漏，要在真浏览器里另外比。

type Rgba = [number, number, number, number];
interface Gradient {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  stops: [number, Rgba][];
  addColorStop(at: number, color: string): void;
}
/** 一段路径：画布坐标的范围，和"这个点在里面多深"（离边多远，外面是负的） */
interface Shape {
  box: [number, number, number, number];
  depth: (x: number, y: number) => number;
}
interface State {
  k: number;
  tx: number;
  ty: number;
  clip: Float32Array | null;
  fillStyle: string | Gradient;
  strokeStyle: string | Gradient;
  lineWidth: number;
  globalCompositeOperation: string;
  globalAlpha: number;
  imageSmoothingEnabled: boolean;
}

const parse = (css: string): Rgba => {
  if (css.startsWith('#')) {
    const h = css.length === 4 ? [...css.slice(1)].map((c) => c + c).join('') : css.slice(1);
    return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)).concat(1) as Rgba;
  }
  const n = css.match(/[\d.]+/g)!.map(Number);
  return [n[0]!, n[1]!, n[2]!, n[3] ?? 1];
};
/** 一个像素里取这么多个点算盖住了多少 */
const SUB = 8;

export class SoftContext {
  private s: State = { k: 1, tx: 0, ty: 0, clip: null, fillStyle: '#000', strokeStyle: '#000', lineWidth: 1, globalCompositeOperation: 'source-over', globalAlpha: 1, imageSmoothingEnabled: true };
  private stack: State[] = [];
  private path: Shape[] = [];
  private pen: { x: number; y: number }[] = [];
  /** 描圆用（放大镜的圈） */
  private ring: { x: number; y: number; r: number } | null = null;
  lineCap = 'butt';
  lineJoin = 'miter';
  shadowBlur = 0;
  shadowColor = '';
  shadowOffsetY = 0;
  imageSmoothingQuality = 'low';
  constructor(readonly canvas: SoftCanvas) {}

  get fillStyle() { return this.s.fillStyle; }
  set fillStyle(v) { this.s.fillStyle = v; }
  get strokeStyle() { return this.s.strokeStyle; }
  set strokeStyle(v) { this.s.strokeStyle = v; }
  get lineWidth() { return this.s.lineWidth; }
  set lineWidth(v) { this.s.lineWidth = v; }
  get globalCompositeOperation() { return this.s.globalCompositeOperation; }
  set globalCompositeOperation(v) { this.s.globalCompositeOperation = v; }
  get globalAlpha() { return this.s.globalAlpha; }
  set globalAlpha(v) { this.s.globalAlpha = v; }
  get imageSmoothingEnabled() { return this.s.imageSmoothingEnabled; }
  set imageSmoothingEnabled(v) { this.s.imageSmoothingEnabled = v; }

  save() { this.stack.push({ ...this.s }); }
  restore() { this.s = this.stack.pop() ?? this.s; }
  setTransform(k: number, _b: number, _c: number, _d: number, tx: number, ty: number) { Object.assign(this.s, { k, tx, ty }); }
  getTransform() { return { a: this.s.k, d: this.s.k, e: this.s.tx, f: this.s.ty }; }
  translate(x: number, y: number) { this.s.tx += x * this.s.k; this.s.ty += y * this.s.k; }
  scale(k: number) { this.s.k *= k; }
  private at = (x: number, y: number): [number, number] => [x * this.s.k + this.s.tx, y * this.s.k + this.s.ty];

  beginPath() { this.path = []; this.pen = []; this.ring = null; }
  closePath() {}
  rect(x: number, y: number, w: number, h: number) { this.roundRect(x, y, w, h, 0); }
  roundRect(x: number, y: number, w: number, h: number, radii: number | number[]) {
    const [x0, y0] = this.at(x, y);
    const [x1, y1] = this.at(x + w, y + h);
    const [tl, tr, br, bl] = (typeof radii === 'number' ? [radii, radii, radii, radii] : radii).map((r) => r * this.s.k) as [number, number, number, number];
    const cx = (x0 + x1) / 2;
    const cy = (y0 + y1) / 2;
    this.path.push({
      box: [x0, y0, x1, y1],
      depth: (px, py) => {
        const r = py < cy ? (px < cx ? tl : tr) : px < cx ? bl : br;
        const qx = Math.abs(px - cx) - (x1 - x0) / 2 + r;
        const qy = Math.abs(py - cy) - (y1 - y0) / 2 + r;
        return r - Math.min(0, Math.max(qx, qy)) - Math.hypot(Math.max(0, qx), Math.max(0, qy));
      },
    });
  }
  arc(x: number, y: number, radius: number) {
    const [cx, cy] = this.at(x, y);
    const r = radius * this.s.k;
    this.ring = { x: cx, y: cy, r };
    this.path.push({ box: [cx - r, cy - r, cx + r, cy + r], depth: (px, py) => r - Math.hypot(px - cx, py - cy) });
  }
  moveTo(x: number, y: number) { const [px, py] = this.at(x, y); this.pen = [{ x: px, y: py }]; }
  lineTo(x: number, y: number) { const [px, py] = this.at(x, y); this.pen.push({ x: px, y: py }); }

  /** 每个像素盖住了多少，画完再乘上裁剪 */
  private cover(shapes: Shape[], paint: (i: number, x: number, y: number, a: number) => void) {
    const { width, height } = this.canvas;
    const x0 = Math.max(0, Math.floor(Math.min(...shapes.map((s) => s.box[0]))));
    const y0 = Math.max(0, Math.floor(Math.min(...shapes.map((s) => s.box[1]))));
    const x1 = Math.min(width, Math.ceil(Math.max(...shapes.map((s) => s.box[2]))));
    const y1 = Math.min(height, Math.ceil(Math.max(...shapes.map((s) => s.box[3]))));
    for (let y = y0; y < y1; y += 1) {
      for (let x = x0; x < x1; x += 1) {
        // 离边超过半条对角线：整格都在里面 / 外面，不用一点点数
        let deep = -Infinity;
        for (const s of shapes) deep = Math.max(deep, s.depth(x + 0.5, y + 0.5));
        if (deep <= -0.7072) continue;
        if (deep >= 0.7072) {
          paint(y * width + x, x, y, 1);
          continue;
        }
        let n = 0;
        for (let v = 0; v < SUB; v += 1) for (let u = 0; u < SUB; u += 1) if (shapes.some((s) => s.depth(x + (u + 0.5) / SUB, y + (v + 0.5) / SUB) >= 0)) n += 1;
        if (n) paint(y * width + x, x, y, n / (SUB * SUB));
      }
    }
  }
  private blend(i: number, c: Rgba, cover: number) {
    const clipped = cover * (this.s.clip ? this.s.clip[i]! : 1);
    const a = c[3] * this.s.globalAlpha * clipped;
    const px = this.canvas.px;
    const o = i * 4;
    // 按画上去的有多实留多少。没画到的地方浏览器会整个擦掉，这里只管画到的那一片，用的人都是整片画满
    if (this.s.globalCompositeOperation === 'destination-in') {
      for (let k = 0; k < 4; k += 1) px[o + k]! *= 1 - clipped + a;
      return;
    }
    const under = px[o + 3]!;
    const op = this.s.globalCompositeOperation;
    // 只留原来有东西的地方，换成画上去的颜色。没画到的地方同上
    if (op === 'source-in') {
      for (let k = 0; k < 4; k += 1) px[o + k] = px[o + k]! * (1 - clipped) + (k < 3 ? c[k as 0]! : 1) * a * under;
      return;
    }
    if (!a) return;
    // source-atop 只画在已经有东西的地方，原来多透明还是多透明
    const amount = op === 'source-atop' ? a * under : a;
    if (op === 'destination-out') {
      for (let k = 0; k < 4; k += 1) px[o + k]! *= 1 - a;
      return;
    }
    // 存的是乘过透明度的
    for (let k = 0; k < 3; k += 1) px[o + k] = c[k as 0]! * amount + px[o + k]! * (1 - a);
    px[o + 3] = amount + under * (1 - a);
  }
  private colorOf(style: string | Gradient): (x: number, y: number) => Rgba {
    if (typeof style === 'string') {
      const c = parse(style);
      return () => c;
    }
    const { stops, x0, y0 } = style;
    const { k, tx, ty } = this.s;
    const dx = style.x1 - x0;
    const dy = style.y1 - y0;
    return (x, y) => {
      const t = Math.max(0, Math.min(1, (((x + 0.5 - tx) / k - x0) * dx + ((y + 0.5 - ty) / k - y0) * dy) / (dx * dx + dy * dy)));
      const n = Math.max(1, stops.findIndex(([at]) => at >= t));
      const [from, a] = stops[n - 1]!;
      const [to, b] = stops[n]!;
      return a.map((v, i) => v + (b[i]! - v) * ((t - from) / (to - from))) as Rgba;
    };
  }
  fill() {
    const color = this.colorOf(this.s.fillStyle);
    if (this.path.length) this.cover(this.path, (i, x, y, a) => this.blend(i, color(x, y), a));
  }
  stroke() {
    const pts = this.pen;
    const color = this.colorOf(this.s.strokeStyle);
    const r = (this.s.lineWidth * this.s.k) / 2;
    const c = this.ring;
    if (c) {
      const out = c.r + r;
      const ring: Shape = { box: [c.x - out, c.y - out, c.x + out, c.y + out], depth: (x, y) => r - Math.abs(Math.hypot(x - c.x, y - c.y) - c.r) };
      this.cover([ring], (i, x, y, a) => this.blend(i, color(x, y), a));
    }
    // 长度是零的那几段不画，和浏览器一样
    const lines = pts.slice(1).flatMap((b, i) => (b.x === pts[i]!.x && b.y === pts[i]!.y ? [] : [{ a: pts[i]!, b }]));
    if (!lines.length) return;
    // 全当圆头、圆拐角：打码的涂抹就是这样描的
    const shapes = lines.map(({ a, b }): Shape => {
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const len = dx * dx + dy * dy || 1;
      return {
        box: [Math.min(a.x, b.x) - r, Math.min(a.y, b.y) - r, Math.max(a.x, b.x) + r, Math.max(a.y, b.y) + r],
        depth: (x, y) => {
          const t = Math.max(0, Math.min(1, ((x - a.x) * dx + (y - a.y) * dy) / len));
          return r - Math.hypot(x - a.x - t * dx, y - a.y - t * dy);
        },
      };
    });
    this.cover(shapes, (i, x, y, a) => this.blend(i, color(x, y), a));
  }
  clip() {
    const { width, height } = this.canvas;
    const next = new Float32Array(width * height);
    if (this.path.length) this.cover(this.path, (i, _x, _y, a) => (next[i] = a * (this.s.clip ? this.s.clip[i]! : 1)));
    this.s.clip = next;
  }
  private box(x: number, y: number, w: number, h: number, paint: (i: number, x: number, y: number, a: number) => void) {
    const [x0, y0] = this.at(x, y);
    const [x1, y1] = this.at(x + w, y + h);
    const { width, height } = this.canvas;
    for (let py = Math.max(0, Math.floor(y0)); py < Math.min(height, Math.ceil(y1)); py += 1) {
      const cy = Math.min(py + 1, y1) - Math.max(py, y0);
      for (let px = Math.max(0, Math.floor(x0)); px < Math.min(width, Math.ceil(x1)); px += 1) paint(py * width + px, px, py, cy * (Math.min(px + 1, x1) - Math.max(px, x0)));
    }
  }
  fillRect(x: number, y: number, w: number, h: number) {
    const color = this.colorOf(this.s.fillStyle);
    this.box(x, y, w, h, (i, px, py, a) => this.blend(i, color(px, py), a));
  }
  clearRect(x: number, y: number, w: number, h: number) {
    this.box(x, y, w, h, (i, _x, _y, a) => a >= 1 && this.canvas.px.fill(0, i * 4, i * 4 + 4));
  }
  strokeRect() {}
  drawImage(src: SoftCanvas, ...n: number[]) {
    const [sx, sy, sw, sh, dx, dy, dw, dh] = (n.length === 8 ? n : [0, 0, src.width, src.height, n[0], n[1], n[2] ?? src.width, n[3] ?? src.height]) as [number, number, number, number, number, number, number, number];
    const { k, tx, ty, imageSmoothingEnabled: smooth } = this.s;
    const pick = (x: number, y: number) => {
      const o = (Math.max(0, Math.min(src.height - 1, y)) * src.width + Math.max(0, Math.min(src.width - 1, x))) * 4;
      return [src.px[o]!, src.px[o + 1]!, src.px[o + 2]!, src.px[o + 3]!] as Rgba;
    };
    this.box(dx, dy, dw, dh, (i, px, py, a) => {
      const u = sx + (((px + 0.5 - tx) / k - dx) / dw) * sw;
      const v = sy + (((py + 0.5 - ty) / k - dy) / dh) * sh;
      let c: Rgba;
      if (!smooth) c = pick(Math.floor(u), Math.floor(v));
      else {
        const x = Math.floor(u - 0.5);
        const y = Math.floor(v - 0.5);
        const fx = u - 0.5 - x;
        const fy = v - 0.5 - y;
        const [p, q, r, s] = [pick(x, y), pick(x + 1, y), pick(x, y + 1), pick(x + 1, y + 1)];
        c = p.map((_, m) => (p[m]! * (1 - fx) + q[m]! * fx) * (1 - fy) + (r[m]! * (1 - fx) + s[m]! * fx) * fy) as Rgba;
      }
      const solid = c[3] || 1;
      this.blend(i, [c[0] / solid, c[1] / solid, c[2] / solid, c[3]], a);
    });
  }
  createLinearGradient(x0: number, y0: number, x1: number, y1: number): Gradient {
    const stops: [number, Rgba][] = [];
    return { x0, y0, x1, y1, stops, addColorStop: (at, color) => void stops.push([at, parse(color)]) };
  }
  createImageData(width: number, height: number) { return { width, height, data: new Uint8ClampedArray(width * height * 4) }; }
  putImageData(img: { width: number; height: number; data: Uint8ClampedArray }) { this.canvas.load(img.data); }
}

export class SoftCanvas {
  /** 乘过透明度的 RGBA，颜色 0–255、透明度 0–1 */
  px: Float32Array;
  private ctx = new SoftContext(this);
  constructor(private w: number, private h: number) {
    this.px = new Float32Array(w * h * 4);
  }
  get width() { return this.w; }
  set width(v) { this.w = v; this.px = new Float32Array(this.w * this.h * 4); }
  get height() { return this.h; }
  set height(v) { this.h = v; this.px = new Float32Array(this.w * this.h * 4); }
  getContext() { return this.ctx; }
  load(data: Uint8ClampedArray) {
    for (let i = 0; i < data.length; i += 4) {
      const a = data[i + 3]! / 255;
      for (let k = 0; k < 3; k += 1) this.px[i + k] = data[i + k]! * a;
      this.px[i + 3] = a;
    }
    return this;
  }
}

/** 标注层叠到原图上：和后端出图时做的一样 */
export function composite(image: Uint8ClampedArray, layer: SoftCanvas): Uint8ClampedArray {
  const out = new Uint8ClampedArray(image.length).fill(255);
  for (let i = 0; i < image.length; i += 4) for (let k = 0; k < 3; k += 1) out[i + k] = layer.px[i + k]! + image[i + k]! * (1 - layer.px[i + 3]!);
  return out;
}
