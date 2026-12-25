// 打码换颜色时缓着走，不是一下子换掉：拖着画扫过不同的底色、挨近别的打码块时，要用的颜色会突然变。
//
// 只管屏幕上看到的。导出、复制、贴图、截图翻译的对照图不经过这里，用的永远是终点的颜色。
// 半路上的颜色是"现在的样子"和"要变成的样子"按比例混的，两头都是 veil.ts 准许用的颜色，不会混进盖住的像素。

import type { Rect } from '@/views/capture/geometry';

import type { Rgb } from './veil';

/** 照片上的一片底色：第 (i, j) 个点在图上的 (x + i·mx, y + j·my)，中间的按远近调和 */
export interface Field {
  x: number;
  y: number;
  mx: number;
  my: number;
  w: number;
  h: number;
  /** RGB，不取整：每帧只挪一点点，取整的话挪不动 */
  data: Float32Array;
}

/** 一块打码画成什么样。全是能取中间值的数，才能从现在的样子慢慢走到新的 */
export interface Paint {
  base: Rgb;
  /** 照片、花的背景：四周颜色调出来的一片。null = 整片就是 `base` */
  field: Field | null;
  /** 在底色上挪多少明暗，正的变亮。柔和：这一块的顶上、底下；方格：三档 */
  lifts: readonly number[];
  /** 四个角（左上、右上、右下、左下）是圆的还是直的：1 圆，0 直，中间是圆角外面那一小块盖了几成底色。涂抹的没有角 */
  round: readonly number[];
}

/** 从一种颜色走到另一种要多久（毫秒） */
export const FADE_MS = 180;
/** 小图最多这么多格 */
const MAX_FIELD = 96;

const mixed = (a: number, b: number, t: number) => a + (b - a) * t;

/** (x, y) 处的颜色，写进 `out` 的第 `o` 位起。范围外面的按边上算 */
export function sampleField(f: Field, x: number, y: number, out: Float32Array, o: number): void {
  const u = Math.max(0, Math.min(f.w - 1, (x - f.x) / f.mx));
  const v = Math.max(0, Math.min(f.h - 1, (y - f.y) / f.my));
  const i = Math.min(f.w - 2, Math.floor(u));
  const j = Math.min(f.h - 2, Math.floor(v));
  const a = u - i;
  const b = v - j;
  const p = (j * f.w + i) * 3;
  const q = p + f.w * 3;
  for (let k = 0; k < 3; k += 1) out[o + k] = mixed(mixed(f.data[p + k]!, f.data[p + 3 + k]!, a), mixed(f.data[q + k]!, f.data[q + 3 + k]!, a), b);
}

/** 混出来的小图只算这一块盖得到的地方（`own`），四周多一圈，放大时边上才有邻居 */
function mixField(from: Paint, to: Paint, t: number, own: Rect): Field | null {
  const grid = to.field ?? from.field;
  if (!grid) return null;
  const mx = Math.max(grid.mx, own.width / MAX_FIELD);
  const my = Math.max(grid.my, own.height / MAX_FIELD);
  const i0 = Math.floor((own.x - grid.x) / mx) - 1;
  const j0 = Math.floor((own.y - grid.y) / my) - 1;
  const w = Math.ceil((own.x + own.width - grid.x) / mx) + 2 - i0;
  const h = Math.ceil((own.y + own.height - grid.y) / my) + 2 - j0;
  const out: Field = { x: grid.x + i0 * mx, y: grid.y + j0 * my, mx, my, w, h, data: new Float32Array(w * h * 3) };
  const a = new Float32Array(from.base);
  const b = new Float32Array(to.base);
  for (let j = 0, o = 0; j < h; j += 1) {
    for (let i = 0; i < w; i += 1, o += 3) {
      const x = out.x + i * mx;
      const y = out.y + j * my;
      if (from.field) sampleField(from.field, x, y, a, 0);
      if (to.field) sampleField(to.field, x, y, b, 0);
      for (let k = 0; k < 3; k += 1) out.data[o + k] = mixed(a[k]!, b[k]!, t);
    }
  }
  return out;
}

export function mixPaint(from: Paint, to: Paint, t: number, own: Rect): Paint {
  const list = (a: readonly number[], b: readonly number[]) => b.map((v, i) => mixed(a[i]!, v, t));
  // 角：变直当场就变，变圆慢慢变。变直多半是碰到了别的打码块，慢慢变的话底色会在那块上留一会儿缺口；拖着时来回换也不会闪，
  // 一直是直的，稳下来才圆回去
  const round = to.round.map((v, i) => (v ? mixed(from.round[i]!, v, t) : 0));
  return { base: list(from.base, to.base) as Rgb, field: mixField(from, to, t, own), lifts: list(from.lifts, to.lifts), round };
}

const sameList = (a: ArrayLike<number>, b: ArrayLike<number>) => {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
  return true;
};
/** 小图要比里面的数：算好的颜色存满了会清掉重算，算出来是另一份、可内容一样，不能当成换了颜色 */
const sameField = (a: Field | null, b: Field | null) =>
  a === b || (!!a && !!b && a.x === b.x && a.y === b.y && a.mx === b.mx && a.my === b.my && a.w === b.w && sameList(a.data, b.data));
const samePaint = (a: Paint, b: Paint) => sameList(a.base, b.base) && sameList(a.lifts, b.lifts) && sameList(a.round, b.round) && sameField(a.field, b.field);

/** 差得看不出来（不到半级）：直接到位，不用为它多画十来帧。拖着变高时「柔和」的上下渐变每帧都这样挪一丁点 */
const subtle = (a: Paint, b: Paint) =>
  !a.field && !b.field && sameList(a.round, b.round) && a.base.every((v, i) => Math.abs(v - b.base[i]!) < 0.5) && a.lifts.every((v, i) => Math.abs(v - b.lifts[i]!) < 0.0015);

interface State {
  aim: Paint;
  shown: Paint;
  /** 还要走多少毫秒。0 = 已经到了 */
  left: number;
  at: number;
  pass: number;
}

/** 每块打码现在走到哪了，按 id 记：正在画的那块松手落到图上，id 不变，接着走 */
export class MaskFades {
  private states = new Map<string, State>();
  private now = 0;
  private pass = 0;
  /** 刚画的这一遍里有没走完的：还要再画一帧 */
  moving = false;

  /** `still`：不放动画，颜色直接到位 */
  constructor(private still: () => boolean) {}

  /** 每画一遍之前调一次。同一遍里时间是定住的：放大镜的圆里会把同一块再画一次 */
  begin(now: number) {
    this.now = now;
    this.pass += 1;
    this.moving = false;
  }

  /** 这一块现在该画成什么样。已经到了就原样返回 `aim`（同一个对象），画的人据此知道能不能用存着的小图 */
  step(id: string, aim: Paint, own: Rect): Paint {
    const was = this.states.get(id);
    const settle = () => {
      this.states.set(id, { aim, shown: aim, left: 0, at: this.now, pass: this.pass });
      return aim;
    };
    // 头一次画、换了样式：没有"原来的颜色"可以接着走
    if (!was || was.aim.lifts.length !== aim.lifts.length || was.aim.round.length !== aim.round.length) return settle();
    const turned = !samePaint(was.aim, aim);
    if (!turned && !was.left) return settle();
    if (turned && !was.left && (subtle(was.shown, aim) || this.still())) return settle();
    // 停着的时候不算时间，不然隔一会儿再动，头一帧就走完了。目标一直在变（拖过照片）时每次都从头数：
    // 每帧走剩下的几分之一，停下以后正好再走这么久
    const spent = was.left ? Math.max(0, this.now - was.at) : 0;
    const left = turned ? FADE_MS : was.left;
    if (spent >= left) return settle();
    const shown = mixPaint(was.shown, aim, spent / left, own);
    this.states.set(id, { aim, shown, left: left - spent, at: this.now, pass: this.pass });
    this.moving = true;
    return shown;
  }

  /** 画在屏幕上的这一块，目标是不是和 `aim` 不一样了 */
  differs(id: string, aim: Paint): boolean {
    const was = this.states.get(id);
    return !!was && !samePaint(was.aim, aim);
  }

  /** 一下子跳到别处的（撤销）：旧颜色跟过去反而像闪了一下，不如直接到位 */
  forget(id: string) {
    this.states.delete(id);
  }

  /** 这一遍里没画到的（删了、滚出去了）不留：再露面时直接是该有的颜色。`except`：画在另一层上的那块 */
  sweep(except?: string) {
    for (const [id, s] of this.states) if (s.pass !== this.pass && id !== except) this.states.delete(id);
  }

  clear() {
    this.states.clear();
  }
}
