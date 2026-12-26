// 打码的「模糊」：看着像把底下真的模糊了一遍，其实先把字换成了假的。纯函数，不碰画布（画在 frostLayer.ts）。
//
// **能从盖住的地方拿什么，和柔和、方格不是一条规矩。** 那两种一个像素都不许看（见 veil.ts 开头）。这里要画出"哪里有字、
// 哪里是照片"，只好看，但只许拿走很粗的版面：
//   底是什么颜色；哪里有一行字、多高多长（取整到很粗的格子上）、字大概什么颜色（浓淡三档、色相）；照片、圆环图、面积图每一大格一个颜色。
// 目标是**把字换成别的一样多的字，画出来一样**。凡是跟着字的笔画变的（墨有多少、哪几格有墨、平均色），不能直接画出来，
// 也不能不留余量就拿来当分界。真的拿原图去模糊不行：已知字体时挨个试候选，140 个姓名、200 个尾号次次对得出来。
// 改完跑 frost.test.ts。
// 做到了多少：界面上的字、大字、二维码，大多数位置换了字一点都看不出；长条的两头正好落在取整的分界上时，会分成两三种。
// 照片里的粗体大字、车牌要差一些，画出来的颜色多少跟着字走，能把候选缩小一截：眼睛看、文字识别都读不出，可是手里正好有几十个
// 候选挨个试的话，八十点以上的字能猜中一到四成；写在平滑的渐变上、底是什么样又一清二楚的，四十多点就几乎次次猜中。对外不要说
// "绝对还原不了"。
//
// 图表（圆环图、面积图）只用色块自己的颜色画，里面写的字不看。图表的形状、各占多少，还有答题卡填涂这类"意思就在哪一格有颜色上"的内容，
// 本来就会留下来，不是漏了：要藏得用纯色。
//
// 有一种情况守不住：**同一串字在一张图里出现很多次、位置各不一样**。每处取整的分界落在不同的地方，每处都漏一丁点，凑在一起
// 就多了：十二处的话，六位数字能猜中一成多，五个字母的英文名能到六成。这种要用纯色。试过右边从左边那头量起（各处就差不多
// 长），十二处的能少三成，可单独一处的尾号、手机号反而漏得多一点，没用。
//
// 三步：
// 1. 每一小格（4 点见方）只记几样：最多的那个颜色、离它最远的颜色、哪几行有墨（scanCells）
// 2. 由小格认出版面（layoutSteps）：先连成一片一片的，证明得了自己是底的才照真的形状、颜色画，别的是墨或者照片（judge）
// 3. 照版面重画一张假的：底色、长条里随机的墨、照片的大格子，再做一遍真的模糊（frostPaint.ts）
//
// 整张图只有一份，固定在图上，打码块只是露出它的一部分：拖着画、改大小、挪位置，同一个地方永远是同一个颜色。
//
// 2、3 两步是一小步一小步走的（`yield`）：5K 图一带要几十毫秒，一口气做完鼠标会卡一下。

/** 一小格的边长（点）、竖着再分几行 */
export const UNIT = 4;
const SUB = 4;
/** 找最近的底色最远看多少格。`LONG`：这一格肯定是写在底上的墨，才看这么远（特别大的字、二维码，笔画交叉的地方离底很远） */
const REACH = 16;
const LONG = 160;
/** 两个颜色差这么多以内算同一种 */
const SAME = 6;
/** 差这么多以内的不会是两种底 */
const SHADE = 2;
/** JPEG 压过的截图，底色上的噪点有多大 */
const NOISE = 10;
/** 两个气泡中间的窄缝：平均色和底色差这么多以内、不超过这么多格宽 */
const NEAR = 24;
const SLIT = 5;
/** JPEG 压过以后，照片外面那圈噪点最多几格宽 */
const HALO = 4;
/** `Cells.bits` 里的一位，见那里 */
const LOOSE = 16;

export interface Cells {
  /** 一小格几个像素 */
  cell: number;
  /** 从整张图的第几列、第几行小格开始 */
  left: number;
  top: number;
  cols: number;
  rows: number;
  /** 最多的那个颜色 */
  a: Uint32Array;
  /** 离它最远的颜色 */
  e: Uint32Array;
  /** 一模一样的占多少（0–255） */
  n: Uint8Array;
  /** 从上到下四行，哪几行有墨（低四位）；`LOOSE`：底色是照旁边的格认的，不是一模一样 */
  bits: Uint8Array;
  /** 平均色，只有照片用 */
  m: Uint32Array;
}

export const cellOf = (scale: number) => Math.max(2, Math.round(UNIT * scale));

export function emptyCells(cols: number, rows: number, cell: number, left = 0, top = 0): Cells {
  const n = cols * rows;
  return { cell, left, top, cols, rows, a: new Uint32Array(n), e: new Uint32Array(n), n: new Uint8Array(n), bits: new Uint8Array(n), m: new Uint32Array(n) };
}

export const chan = (c: number, k: number) => (c >>> (k * 8)) & 255;
export const pack = (r: number, g: number, b: number) => (r | (g << 8) | (b << 16) | (255 << 24)) >>> 0;

/** 两个颜色差多少：三个通道里差得最多的那个 */
export function far(p: number, q: number): number {
  let d = (p & 255) - (q & 255);
  let k = d < 0 ? -d : d;
  d = ((p >>> 8) & 255) - ((q >>> 8) & 255);
  if (d < 0) d = -d;
  if (d > k) k = d;
  d = ((p >>> 16) & 255) - ((q >>> 16) & 255);
  if (d < 0) d = -d;
  return d > k ? d : k;
}
export const alike = (p: number, q: number) => p === q || far(p, q) <= SAME;
/** 两种认准了的底是不是同一种：浅灰的页面、更浅的表头、白卡片各差五级，也是三种 */
const equal = (p: number, q: number) => p === q || far(p, q) <= SHADE;

// ───────────────────────── 一、小格 ─────────────────────────

/**
 * 填满 `out`。`px`：正好从 `out` 左上角开始的像素（不透明），宽 `width`、高 `height`（图的边上可以不够一整格）。
 * `vis` 里是 0 的格看都不看：认噪点时会参考旁边的格，不能参考到选区外面去
 */
export function scanCells(px: Uint32Array, width: number, height: number, out: Cells, vis: Uint8Array | null = null) {
  const { cell, cols, rows } = out;
  const look = new Uint32Array(16);
  // 每一列上面、同一行左边最近一个清一色的格是什么颜色（0 = 还没有）
  const above = new Uint32Array(cols);
  for (let r = 0; r < rows; r += 1) {
    let side = 0;
    const y0 = r * cell;
    const h = Math.min(cell, height - y0);
    // 一格里均匀看 16 个点
    const oy = [0, 1, 2, 3].map((k) => (y0 + Math.floor(((k + 0.5) * h) / 4)) * width);
    for (let c = 0; c < cols; c += 1) {
      const i = r * cols + c;
      if (vis && !vis[i]) continue;
      const x0 = c * cell;
      const w = Math.min(cell, width - c * cell);
      let flat = true;
      for (let k = 0; k < 16; k += 1) {
        const p = px[oy[k >> 2]! + x0 + Math.floor((((k & 3) + 0.5) * w) / 4)]!;
        look[k] = p;
        if (p !== look[0]) flat = false;
      }
      let a = look[0]!;
      if (flat) {
        // 整格一个颜色（界面上绝大多数）
        let all = true;
        for (let y = 0, o = y0 * width + x0; y < h && all; y += 1, o += width) for (let x = 0; x < w; x += 1) if (px[o + x] !== a) all = false;
        if (all) {
          out.a[i] = out.e[i] = out.m[i] = a;
          out.n[i] = 255;
          out.bits[i] = 0;
          side = above[c] = a;
          continue;
        }
      }
      // 这一格的底和旁边的一样，只是带了噪点（JPEG 压过的截图，字的四周都是）：差一点也算
      let loose = 0;
      if (!flat) {
        // 出现最多的
        let most = 0;
        for (let k = 0; k < 16 && most < 9; k += 1) {
          const p = look[k]!;
          let t = 1;
          for (let q = k + 1; q < 16; q += 1) if (look[q] === p) t += 1;
          if (t > most) {
            most = t;
            a = p;
          }
        }
        for (const p of [side, above[c]!]) {
          if (!p) continue;
          let t = 0;
          for (let k = 0; k < 16; k += 1) if (far(look[k]!, p) <= NOISE) t += 1;
          if (t < 4 || t < most * 1.6) continue;
          most = 16;
          a = p;
          loose = NOISE;
          break;
        }
        if (most < 3) {
          // 没有哪个颜色重复：照片。这 16 个点就够了，不用一个个像素看
          let e = a;
          let far1 = 0;
          let sr = 0;
          let sg = 0;
          let sb = 0;
          for (let k = 0; k < 16; k += 1) {
            const p = look[k]!;
            sr += p & 255;
            sg += (p >>> 8) & 255;
            sb += (p >>> 16) & 255;
            const d = far(p, a);
            if (d > far1) {
              far1 = d;
              e = p;
            }
          }
          out.a[i] = a;
          out.e[i] = e;
          out.n[i] = most * 16;
          out.bits[i] = 15;
          out.m[i] = pack((sr + 8) >> 4, (sg + 8) >> 4, (sb + 8) >> 4);
          continue;
        }
      }
      let same = 0;
      let most = 0;
      let e = a;
      let sr = 0;
      let sg = 0;
      let sb = 0;
      for (let y = 0, o = y0 * width + x0; y < h; y += 1, o += width) {
        for (let x = 0; x < w; x += 1) {
          const p = px[o + x]!;
          if (p === a || (loose && far(p, a) <= loose)) {
            same += 1;
            continue;
          }
          sr += p & 255;
          sg += (p >>> 8) & 255;
          sb += (p >>> 16) & 255;
          const d = far(p, a);
          if (d > most) {
            most = d;
            e = p;
          }
        }
      }
      // 有墨的几行：和底差得够多才算，字边上很淡的过渡不算
      const thr = Math.max(26, most * 0.3);
      let bits = 0;
      if (most > thr) {
        for (let y = 0, o = y0 * width + x0; y < h; y += 1, o += width) {
          const bit = 1 << Math.floor((y * SUB) / cell);
          if (bits & bit) continue;
          for (let x = 0; x < w; x += 1) {
            const p = px[o + x]!;
            if (p !== a && far(p, a) > thr) {
              bits |= bit;
              break;
            }
          }
        }
      }
      const total = w * h;
      out.a[i] = a;
      out.e[i] = e;
      out.n[i] = Math.round((same * 255) / total);
      out.bits[i] = loose ? bits | LOOSE : bits;
      out.m[i] = pack(Math.round((sr + same * chan(a, 0)) / total), Math.round((sg + same * chan(a, 1)) / total), Math.round((sb + same * chan(a, 2)) / total));
    }
  }
}

// ───────────────────────── 二、版面 ─────────────────────────

/** `hue`：带色的（只留色相），不然只留浓淡 */
interface Ink {
  color: number;
  hue: boolean;
}
/** 一行字：位置都是取整以后的（点，从整张图的顶上算） */
export interface Line {
  x0: number;
  x1: number;
  /** 正中间在哪、多高 */
  y: number;
  h: number;
  /** 每一段（`CHUNK` 点）什么颜色，段的分界固定在图上。`tones` 是认出来的，`inks` 是取整以后要画的 */
  tones: Ink[];
  inks: number[];
  paper: number;
  /** 字最高能有多高（这一档的上限）、两头最远到哪（往外取整）：这一片的底色从外面补 */
  room: number;
  reach: [number, number];
  /** 取整以前的外框，看版面认得对不对用 */
  raw: [number, number, number, number];
}
export interface Layout {
  cols: number;
  rows: number;
  /** 每格的底色 */
  paper: Uint32Array;
  /** 0 看不到的（选区外面），1 底，2 照片，3 图表（和照片一样糊开，从底色量起） */
  kind: Uint8Array;
  lines: Line[];
  photo: boolean;
  /** 照片里留着的底（气泡、车牌）的外框 */
  panels: Box[];
  /** 图表里每格画成什么颜色：只有认出来的那几块和底，里面的字当成没有 */
  tint: Uint32Array | null;
}

/** 高矮分几档：这么高以下算哪一档。界面上的字全落在第一档里 */
const HEIGHTS: readonly (readonly [number, number])[] = [
  [17, 12],
  [28, 20],
  [46, 32],
  [76, 52],
  [125, 86],
  [205, 140],
];
/** 一行字里隔这么多格以内算连着 */
const GAP = 2;
/** 一行字里换颜色（链接、标红的数字）按多长一段看 */
export const CHUNK = 32;
/** 照片至少有这么多格 */
const PHOTO_MIN = 36;
/** 每做这么多格停一下 */
const REST = 4096;
/** 一行一行做的，隔几行停一下 */
const restOf = (cols: number) => Math.max(1, Math.floor(REST / cols));

/** 矩形里的和：sum[(r, c)] 是左上角到这里的总数 */
function sums(cols: number, rows: number, at: (i: number) => number): Int32Array {
  const s = new Int32Array((cols + 1) * (rows + 1));
  for (let r = 0, i = 0; r < rows; r += 1) {
    let line = 0;
    for (let c = 0; c < cols; c += 1, i += 1) {
      line += at(i);
      s[(r + 1) * (cols + 1) + c + 1] = s[r * (cols + 1) + c + 1]! + line;
    }
  }
  return s;
}

/**
 * `vis`：每格看不看得到（整格都在最后留下来的范围里）。看不到的一样也不用。
 * 每走一小步停一下，外面看着时间决定要不要接着走
 */
export function* layoutSteps(raw: Cells, vis: Uint8Array): Generator<void, Layout> {
  let s = raw;
  const { cols, rows } = s;
  const size = cols * rows;
  const kind = new Uint8Array(size);
  const paper = new Uint32Array(size);
  const { patches, of } = yield* patchesOf(s, vis);
  yield;
  const { spare, charts } = yield* judge(s, vis, { patches, of });
  /** 认准了是底的格：`PAGE` 或者 `PANEL` */
  const sure = new Uint8Array(size);
  for (const p of patches) {
    if (p.role !== PAGE && p.role !== PANEL) continue;
    for (const i of p.cells) {
      sure[i] = p.role;
      paper[i] = evened(s.a[i]!, p.color);
    }
  }
  yield;
  const shade = yield* shadowsOf(s, vis, sure);
  if (shade) {
    // 后面几步都当它是页面，画出来也是页面的颜色，不留深浅：很淡的大字（水印）偶尔也会认成影子，照着深浅画就露出来了
    s = { ...s, a: s.a.slice(), e: s.e.slice(), n: s.n.slice(), bits: s.bits.slice() };
    for (let i = 0; i < size; i += 1) {
      if (!shade[i]) continue;
      s.a[i] = s.e[i] = paper[i] = shade[i]!;
      s.n[i] = 255;
      s.bits[i] = 0;
      sure[i] = PAGE;
    }
  }
  yield;
  let photo = yield* sortRest(s, vis, { patches, of }, spare, sure, paper, kind);
  yield;
  const panels = photo ? yield* tidyPhotos(s, vis, patches, sure, paper, kind) : [];
  const tint = charts.length ? new Uint32Array(size) : null;
  /** 一张圆环图会被薄片断成两组，后一组的格先被前一组填了，所以几组的颜色合在一起认 */
  const parts = new Set(charts.flatMap((c) => [...c.parts]));
  for (const { r0, r1, c0, c1, color } of charts) {
    for (let r = r0; r < r1; r += 1) {
      let last = color;
      for (let c = c0; c < c1; c += 1) {
        const i = r * cols + c;
        // 字、边上的过渡：跟左边那格一样
        if (parts.has(of[i]!)) last = patches[of[i]! - 1]!.color;
        else if (sure[i] || (of[i] && patches[of[i]! - 1]!.cells.length >= PHOTO_MIN && alike(patches[of[i]! - 1]!.color, color))) last = color;
        if (kind[i] !== 1) continue;
        kind[i] = 3;
        tint![i] = last;
        paper[i] = color;
        photo = true;
      }
    }
  }
  // 哪种底都没沾上的，按照片取一片的平均色，不能留着没算出来的 0（纯黑）
  for (let i = 0; i < size; i += 1) if (kind[i] === 1 && !paper[i]) photo = !!(kind[i] = 2);
  yield;
  const lines = yield* linesOf(s, kind, paper);
  yield;
  yield* smoothEdges(s, kind, paper, lines, patches.filter((p) => p.role === PANEL));
  for (const [i, t] of lines.entries()) {
    if (i % 64 === 63) yield;
    // 灰的都是同一种，不用一段段重新算
    const inks = new Map<Ink, number>();
    t.inks = t.tones.map((k) => {
      let ink = inks.get(k);
      if (ink === undefined) inks.set(k, (ink = inkOf(k, t.paper)));
      return ink;
    });
  }
  return { cols, rows, paper, kind, lines, photo, panels, tint };
}

/**
 * 每行字最远碰到哪些小格（已经取整过，和写的是什么字没关系）。下、右不含。整个写在一块卡片、气泡（`panels`）里的，只到卡片边上：
 * 二维码取整以后比卡片还大，不收住的话，卡片的边、外面的页面都当成"字压着的"从旁边接颜色，卡片的白就沿着边拖出去了。
 * 骑在几种底上的一行断成好几条，范围是一样的，只算一次：带底色的数字格子一屏有好几千条
 */
function areasOf(lines: readonly Line[], { left, top, cols, rows }: Cells, panels: readonly Patch[]): Box[] {
  const near = new Nearby(panels.map(({ box: b, color }) => ({ x0: b.c0, x1: b.c1, y0: b.r0 * UNIT, y1: b.r1 * UNIT, box: b, color })));
  const out = new Map<string, Box>();
  for (const t of lines) {
    const c0 = Math.max(0, Math.floor(t.reach[0] / UNIT) - left);
    let area = {
      r0: Math.max(0, Math.floor((t.y - t.room / 2) / UNIT) - 1 - top),
      r1: Math.min(rows, Math.ceil((t.y + t.room / 2) / UNIT) + 1 - top),
      c0,
      c1: Math.max(c0, Math.min(cols, Math.ceil(t.reach[1] / UNIT) - left)),
    };
    const [x0, y0, x1, y1] = t.raw.map((v, k) => v / UNIT - (k & 1 ? top : left)) as [number, number, number, number];
    const spot = { x0, x1: x0, y0: y0 * UNIT, y1: y0 * UNIT };
    const inner = near.around(spot, 0, 0).find(({ box: b, color }) => equal(color, t.paper) && x0 >= b.c0 + 1 && x1 <= b.c1 - 1 && y0 >= b.r0 + 1 && y1 <= b.r1 - 1)?.box;
    if (inner) area = { r0: Math.max(area.r0, inner.r0), r1: Math.min(area.r1, inner.r1), c0: Math.max(area.c0, inner.c0), c1: Math.min(area.c1, inner.c1) };
    out.set(`${area.r0},${area.r1},${area.c0},${area.c1}`, area);
  }
  return [...out.values()];
}

/**
 * 两种底交界的那一排格，一格里两种颜色都有：按各占多少取中间的颜色，气泡、按钮的边和圆角才不会一格一格的。
 *
 * 字压在交界上的那一段不能这么取：里面混着笔画，占多少跟着写的是什么字变。那一段从字的外面接过来
 */
function* smoothEdges(s: Cells, kind: Uint8Array, paper: Uint32Array, lines: readonly Line[], panels: readonly Patch[]): Generator<void, void> {
  const { cols, rows, m } = s;
  const from = paper.slice();
  const areas = areasOf(lines, s, panels);
  yield;
  const written = new Uint8Array(cols * rows);
  for (const { r0, r1, c0, c1 } of areas) for (let r = r0; r < r1; r += 1) written.fill(1, r * cols + c0, r * cols + c1);
  for (let r = 0, i = 0; r < rows; r += 1) {
    for (let c = 0; c < cols; c += 1, i += 1) {
      if (kind[i] !== 1 || written[i] || m[i] === from[i]) continue;
      const own = from[i]!;
      for (const j of [c ? i - 1 : i, c < cols - 1 ? i + 1 : i, r ? i - cols : i, r < rows - 1 ? i + cols : i]) {
        if (kind[j] !== 1 || alike(from[j]!, own) || !between(m[i]!, own, from[j]!)) continue;
        paper[i] = m[i]!;
        break;
      }
    }
  }
  // 一屏带底色的数字格子有好几千条，每条不大；一整行连在一起的、二维码，一条就很大。都按做了多少格停
  const done = { cells: 0 };
  for (const box of areas) yield* bridge(box, cols, rows, kind, from, paper, done);
}

/**
 * 字压着的一片，底色从外面接过来。一排格两头外面是同一种底，那整排都是它；横的接不上再看竖的。中间另有一块别的底（字在
 * 按钮里，外面是页面）的不接：正好在交界上的那一排，不是它的格只会是隔壁那一排的底。
 * `from`：取中间颜色以前的底色，比是不是同一种用
 */
function* bridge({ r0, r1, c0, c1 }: Box, cols: number, rows: number, kind: Uint8Array, from: Uint32Array, paper: Uint32Array, work: { cells: number }): Generator<void, void> {
  const done = new Uint8Array((r1 - r0) * (c1 - c0));
  const mostly = (i: number, step: number, count: number) => {
    let color = 0;
    let lead = 0;
    for (let k = 0, j = i; k < count; k += 1, j += step) {
      if (kind[j] !== 1) continue;
      if (!lead) color = from[j]!;
      lead += equal(from[j]!, color) ? 1 : -1;
    }
    return color;
  };
  /** 往两边各隔一格，是不是两种底 */
  const split = (i: number, beside: number) => {
    const [p, q] = [i - beside * 2, i + beside * 2];
    if (beside === 1 ? i % cols < 2 || i % cols > cols - 3 : p < 0 || q >= from.length) return false;
    return kind[p] === 1 && kind[q] === 1 && !equal(from[p]!, from[q]!);
  };
  /** 从 `i` 起隔 `step` 数 `count` 格。`before`、`after`：两头外面还在不在图里，只剩一头的（字挨着选区的边）照那一头 */
  const fill = (i: number, step: number, count: number, before: boolean, after: boolean, mark: (k: number) => void) => {
    const beside = step === 1 ? cols : 1;
    const end = i + step * count;
    const tips = [before && kind[i - step] === 1 ? i - step : -1, after && kind[end] === 1 ? end : -1].filter((k) => k >= 0);
    const [first, tip] = [tips[0]!, tips[tips.length - 1]!];
    if (!tips.length) {
      // 选区正好和字一样宽，两头都看不到：多半是哪种就是哪种，别的得是隔壁那一排的（正好在交界上）
      const [own, ...rest] = [0, -beside, beside].map((k) => mostly(i + k, step, count));
      const other = (j: number) => kind[j] === 1 && !equal(from[j]!, own!);
      for (let j = i; j !== end; j += step) if (other(j) && !rest.some((v) => equal(from[j]!, v))) return;
      for (let k = 0, j = i; k < count; k += 1, j += step) {
        if (kind[j] === 1) paper[j] = own!;
        mark(k);
      }
      return;
    }
    if (!equal(from[first]!, from[tip]!)) return;
    // 只看得到一头时：那一头正好在交界上（上下是两种底），看不到的那一头上下却是同一种，那已经到气泡外面了，不能一路接过去
    if (tips.length === 1 && split(tip, beside) && !split(tip < i ? end - step : i, beside)) return;
    // 这一排、紧挨着的上下两排（左右两列）里得有一排多半是它，不然是正好挨着气泡的边
    if (![0, -beside, beside].some((k) => equal(mostly(i + k, step, count), from[tip]!))) return;
    for (let j = i; j !== end; j += step) if (kind[j] === 1 && ![tip, tip - beside, tip + beside].some((k) => kind[k] === 1 && alike(from[j]!, from[k]!))) return;
    // 这一排正好在交界上的话，两头再往外也是一样的中间色。不一样的是气泡的边，它的中间色是往旁边化的，不能拿进来。
    // 两头要比平时更像：浅灰页面上的白气泡，沿上的中间色和页面只差五级，放过去就漫到外面了
    const seam = far(paper[first]!, paper[tip]!) <= 3 && tips.every((k) => {
      const out = k < i ? k - step : k + step;
      return kind[out] === 1 && equal(paper[out]!, paper[k]!);
    });
    const color = seam ? paper[first]! : from[first]!;
    for (let k = 0, j = i; k < count; k += 1, j += step) {
      if (kind[j] === 1) paper[j] = color;
      mark(k);
    }
  };
  const w = c1 - c0;
  const spot = (r: number, c: number) => (r - r0) * w + c - c0;
  for (let r = r0; r < r1; r += 1) {
    fill(r * cols + c0, 1, w, c0 > 0, c1 < cols, (k) => (done[spot(r, c0 + k)] = 1));
    if ((work.cells += w) < REST) continue;
    work.cells = 0;
    yield;
  }
  for (let c = c0; c < c1; c += 1) {
    if ((work.cells += r1 - r0) > REST) {
      work.cells = 0;
      yield;
    }
    // 只补横着没接上的几排
    for (let r = r0; r < r1; r += 1) {
      const from = r;
      while (r < r1 && !done[spot(r, c)]) r += 1;
      if (r > from) fill(from * cols + c, cols, r - from, from > 0, r < rows, (k) => (done[spot(from + k, c)] = 1));
    }
  }
  // 还剩的压在卡片的一个角上，横竖两头都不一样。左边外面是一种底、右边外面是一种底的话，这一块多半是哪种就全是它
  const left: (readonly [number, number, number])[] = [];
  for (let r = r0; r < r1; r += 1) for (let c = c0; c < c1; c += 1) if (!done[spot(r, c)] && kind[r * cols + c] === 1) left.push([r * cols + c, r * cols + c0 - 1, r * cols + c1]);
  if (!left.length || !c0 || c1 >= cols) return;
  for (const side of [1, 2] as const) {
    const base = from[left[0]![side]]!;
    if (left.some((v) => kind[v[side]] !== 1 || !equal(from[v[side]]!, base)) || left.filter(([i]) => equal(from[i]!, base)).length * 2 <= left.length) continue;
    for (const v of left) paper[v[0]] = paper[v[side]]!;
    return;
  }
}

/** `c` 的每个通道都在 `p`、`q` 之间（差一点也算） */
function between(c: number, p: number, q: number): boolean {
  for (let k = 0; k < 3; k += 1) {
    const x = chan(p, k);
    const y = chan(q, k);
    const v = chan(c, k);
    if (v < Math.min(x, y) - 10 || v > Math.max(x, y) + 10) return false;
  }
  return true;
}

/** 一口气走完 */
export function finish<T>(steps: Generator<void, T>): T {
  for (;;) {
    const { done, value } = steps.next();
    if (done) return value;
  }
}

/** 连着的一片格，一格比一格颜色差不多 */
interface Patch {
  cells: Int32Array;
  /** 最多的那个颜色。`even`：大半都是它（天空、渐变是慢慢变的，不算） */
  color: number;
  even: boolean;
  /** 一大片一模一样的（见 basesOf） */
  pure: boolean;
  /** 外框，小尾巴、粘在边上的一点不算；碰到几条边（见 shapeOf）。`role`：见下面 */
  box: Box;
  sides: number;
  role: number;
}
interface Patches {
  patches: Patch[];
  /** 每格在第几片里，从 1 数起，0 = 哪片都不在 */
  of: Int32Array;
}
/** 一片格是什么：伸到选区边上的页面、一整块有边有角的（卡片、气泡、按钮、车牌）、写在底上的墨、照片的一部分。0 = 太碎，一格格看 */
const PAGE = 1;
const PANEL = 2;
const INK = 3;
const PHOTO = 4;
/** 小于这么多格的不单独看；多于这么多格的（220 点见方），边上可以有一个台阶（带标签页的编辑区） */
const CRUMB = 8;
const HUGE = 3000;

/**
 * 分片：过半是同一个颜色的格，挨着的差不多就连成一片。可是只和旁边比会一种接一种地串过去（浅灰的页面、更浅的表头、白卡片各差五级；
 * 深色页面挨着照片暗的那一截），所以连好了再看里面有哪几种真的底，各归各的
 */
function* patchesOf(s: Cells, vis: Uint8Array): Generator<void, Patches> {
  const { cols, rows, a, n } = s;
  const size = cols * rows;
  const of = new Int32Array(size);
  const queue = new Int32Array(size);
  const patches: Patch[] = [];
  /** 正在拆的那一片里：1 哪种底都不是，2 起是第几种 */
  const tone = new Uint8Array(size);
  let tail = 0;
  /** 从 `from` 漫开，接在 `queue` 后面。太碎的不要 */
  const grow = function* (from: number): Generator<void, Int32Array | null> {
    const start = tail;
    const id = patches.length + 1;
    of[from] = id;
    queue[tail++] = from;
    for (let q = start; q < tail; q += 1) {
      if (q % REST === REST - 1) yield;
      const i = queue[q]!;
      const c = i % cols;
      for (let d = 0; d < 4; d += 1) {
        if ((d === 0 && !c) || (d === 1 && c === cols - 1)) continue;
        const j = d === 0 ? i - 1 : d === 1 ? i + 1 : d === 2 ? i - cols : i + cols;
        if (j < 0 || j >= size || of[j] || !vis[j] || n[j]! < 128 || tone[j] !== tone[i] || (tone[i]! < 2 && !alike(a[j]!, a[i]!))) continue;
        of[j] = id;
        queue[tail++] = j;
      }
    }
    if (tail - start >= CRUMB) return queue.subarray(start, tail);
    for (let q = start; q < tail; q += 1) of[queue[q]!] = -1;
    tail = start;
    return null;
  };
  const add = (cells: Int32Array, color: number, even: boolean, pure: boolean) => patches.push({ cells, color, even, pure, box: { r0: 0, r1: 0, c0: 0, c1: 0 }, sides: 0, role: 0 });
  for (let from = 0; from < size; from += 1) {
    if (of[from] || !vis[from] || n[from]! < 128) continue;
    const start = tail;
    const all = yield* grow(from);
    if (!all) continue;
    const { most, bases } = yield* basesOf(all, s);
    let same = 0;
    let exact = 0;
    for (const i of all) {
      if (alike(a[i]!, most)) same += 1;
      if (a[i] === most) exact += 1;
    }
    const even = same >= all.length * 0.7;
    if (!bases.length || (bases.length < 2 && (even || exact < same * 0.8))) {
      add(all, most, even, bases.length > 0);
      continue;
    }
    const cells = all.slice();
    tail = start;
    for (const i of cells) {
      of[i] = 0;
      let best = SAME + 1;
      tone[i] = 1;
      for (const [k, c] of bases.entries()) {
        const d = far(a[i]!, c);
        if (d >= best) continue;
        best = d;
        tone[i] = k + 2;
      }
    }
    for (const i of cells) {
      if (of[i]) continue;
      const base = bases[tone[i]! - 2];
      const part = yield* grow(i);
      if (part) add(part, base ?? (yield* basesOf(part, s)).most, base !== undefined, base !== undefined);
    }
    for (const i of cells) tone[i] = 0;
  }
  for (let i = 0; i < size; i += 1) if (of[i]! < 0) of[i] = 0;
  return { patches, of };
}

/**
 * 一片里最多的颜色，和有哪几种真的底：界面上的底一大片都是一模一样的一种颜色，差几级以内的只有别的底；渐变、照片一级接着一级，差一点点的
 * 多得是
 */
function* basesOf(cells: Int32Array, { a, n, cols }: Cells): Generator<void, { most: number; bases: number[] }> {
  const tally = new Map<number, number>();
  /** 其中整格都是、上下左右两格以内也都是的：字边上很淡的过渡会凑出好些一样的，压过的渐变是八个像素一条 */
  const clean = new Map<number, number>();
  for (const [q, i] of cells.entries()) {
    if (q % REST === REST - 1) yield;
    const c = a[i]!;
    tally.set(c, (tally.get(c) ?? 0) + 1);
    if (n[i] === 255 && (a[i - 2] ?? c) === c && (a[i + 2] ?? c) === c && (a[i - cols * 2] ?? c) === c && (a[i + cols * 2] ?? c) === c) clean.set(c, (clean.get(c) ?? 0) + 1);
  }
  let most = a[cells[0]!]!;
  for (const [c, k] of tally) if (k > tally.get(most)!) most = c;
  let bases = [...clean.keys()].filter((c) => clean.get(c)! >= 64);
  for (const by of [2, SAME]) {
    bases = bases.filter((c) => {
      let near = 0;
      for (const [o, k] of tally) if (far(o, c) <= by && (by === 2 || !bases.some((b) => b !== c && far(o, b) <= 2))) near += k;
      return tally.get(c)! > near * 0.5;
    });
  }
  // 有好几种，可是别的颜色也多得是：压过的天空、渐变，一条一条的
  let own = 0;
  for (const [o, k] of tally) if (bases.some((b) => far(o, b) <= 2)) own += k;
  return { most, bases: bases.length > 1 && own < cells.length * 0.7 ? [] : bases };
}

/** 底色只有一种：差一点的都当成它（很淡的水印就藏在那几级里），差得多的（卡片的影子）慢慢放开 */
function evened(c: number, color: number): number {
  const k = Math.min(1, Math.max(0, (far(c, color) - SAME) / (SAME * 2)));
  return k === 1 ? c : k ? pack(...([0, 1, 2].map((h) => Math.round(chan(color, h) + (chan(c, h) - chan(color, h)) * k)) as [number, number, number])) : color;
}

/**
 * 每一片是什么。照真的样子、真的颜色画出来的只有"底"，所以要先证明自己是底：一种颜色，而且要么是伸到选区边上的页面，要么
 * 是规整的一块。证明不了的一律不是：四周多半是底的，是写在上面的墨（再大的字、二维码的黑块也是）；剩下的是照片的一部分
 * （天空、水面再平滑也是，颜色慢慢变、边是毛的）。
 *
 * 返回最大的那片底是什么颜色（往四个方向都碰不到底的墨用它）、图表在哪
 */
function* judge(s: Cells, vis: Uint8Array, { patches, of }: Patches): Generator<void, { spare: number; charts: Chart[] }> {
  const { cols, rows, a, e, n } = s;
  const seen = sums(cols, rows, (i) => vis[i]!);
  const size = seen[seen.length - 1]!;
  const bases: number[] = [];
  const large: number[] = [];
  const bar = new Set<Patch>();
  /** 方方正正、里面什么都没有，可是四周还有同样颜色的，证明不了自己是底 */
  const solid: Patch[] = [];
  for (const p of patches) if (p.cells.length >= 64 && !large.some((c) => alike(c, p.color))) large.push(p.color);
  let proved = false;
  let spare = 0;
  let most = 0;
  let done = 0;
  for (const [k, p] of patches.entries()) {
    if ((done += p.cells.length) > REST) {
      done = 0;
      yield;
    }
    const shape = shapeOf(p, s, vis, large);
    p.box = shape.box;
    p.sides = shape.sides;
    if (!p.even) continue;
    if (isPage(p, shape, size, s, vis, of, k + 1) || (shape.across && isStrip(p, shape, s, vis, of, k + 1)) || (shape.sides > 1 && isRuled(p, s, vis, of, k + 1) !== null)) {
      p.role = PAGE;
      proved ||= shape.neat || shape.sides > 3;
      if (shape.sides < 4) bar.add(p);
    } else if (!shape.across && isPanel(p, shape, s, vis, { patches, of }, k + 1)) {
      p.role = PANEL;
      proved = true;
    } else if (shape.neat && shape.round < 2 && p.cells.length > (shape.box.r1 - shape.box.r0) * (shape.box.c1 - shape.box.c0) * 0.9) solid.push(p);
  }
  for (const p of glyphsOf(patches)) p.role = 0;
  // 一排一样大的卡片，认准了一张，别的也是：那几张的边和照片里的白连着，看不出是方的
  const cards = patches.filter((p) => p.even && p.cells.length >= 300 && Math.min(p.box.r1 - p.box.r0, p.box.c1 - p.box.c0) >= 12);
  const mates = (p: Box, q: Box) => Math.abs(p.r0 - q.r0) < 3 && Math.abs(p.r1 - q.r1) < 3 && Math.abs(p.c1 - p.c0 - q.c1 + q.c0) < 3;
  for (const p of cards) if (!p.role && cards.some((o) => o.role === PANEL && equal(o.color, p.color) && mates(o.box, p.box))) p.role = PANEL;
  for (const p of chartOf(solid, patches)) p.role = PANEL;
  yield;
  // 渐变是一档一档的，每一档都像伸到两边的一条底：一种接一种只差几级的长条有五种以上（页面、工具栏、隔行变色之间差得更多），
  // 或者好些格里是几个只差一点点的颜色（浏览器画渐变会抖），这一档四周也是。比别的几档加起来还大的，是渐变的横幅底下接着的页面
  const bars = patches.filter((p) => p.even && (bar.has(p) || long(p, s) > 0.4));
  const beside = (most: number) => bars.filter((p) => bars.some((o) => far(o.color, p.color) > 2 && far(o.color, p.color) <= most));
  const steps = beside(16);
  const shades = beside(5).reduce<number[]>((l, p) => (l.some((c) => far(c, p.color) <= 2) ? l : [...l, p.color]), []);
  const half = steps.reduce((t, p) => t + p.cells.length, 0) / 2;
  const soft = (i: number) => vis[i] === 1 && n[i]! < 200 && far(a[i]!, e[i]!) <= SAME;
  const dithered = n.reduce((t, _, i) => t + (soft(i) ? 1 : 0), 0) > size * 0.2;
  const fading = (p: Patch) => {
    const id = of[p.cells[0]!];
    let rim = 0;
    let near = 0;
    for (const i of p.cells) {
      for (const j of [i - 1, i + 1, i - cols, i + cols]) {
        if (!vis[j] || of[j] === id) continue;
        rim += 1;
        if (soft(j) && alike(a[j]!, p.color)) near += 1;
      }
    }
    return near > rim * 0.5;
  };
  for (const p of steps) if (bar.has(p) && p.cells.length <= half && (shades.length > 4 || (dithered && fading(p)))) p.role = PHOTO;
  yield;
  yield* settle({ patches, of }, s, vis);
  for (const p of patches) {
    if (p.role !== PAGE && p.role !== PANEL) continue;
    if (!bases.some((c) => alike(c, p.color))) bases.push(p.color);
    if (p.cells.length > most) {
      most = p.cells.length;
      spare = p.color;
    }
  }
  // 一块站得住的底都没有（页面的边是毛的，又没伸满）
  const only = proved ? 0 : twoTone(patches, size);
  if (only) {
    spare = only;
    bases.splice(0, bases.length, only);
    for (const p of patches) p.role = p.even && alike(p.color, only) ? PAGE : 0;
  }
  const own = (c: number) => bases.some((b) => alike(b, c));
  const rims = new Map<number, Rim>();
  for (const [k, p] of patches.entries()) {
    if (p.role) continue;
    if ((done += p.cells.length) > REST) {
      done = 0;
      yield;
    }
    // 四周（跳过笔画边上的过渡，最多四格）是什么：底，还是花的
    let rim = 0;
    let base = 0;
    let mate = 0;
    let busy = 0;
    const beside = new Map<number, number>();
    const count = (id: number) => beside.set(id, (beside.get(id) ?? 0) + 1);
    for (const i of p.cells) {
      const c = i % cols;
      const r = (i - c) / cols;
      for (let d = 0; d < 4; d += 1) {
        const step = d === 0 ? -1 : d === 1 ? 1 : d === 2 ? -cols : cols;
        if ((d === 0 ? c : d === 1 ? cols - 1 - c : d === 2 ? r : rows - 1 - r) < 4 || of[i + step] === k + 1) continue;
        let j = i + step;
        for (let q = 1; q < 4 && vis[j] && n[j]! < 200 && !(n[j]! >= 64 && (own(a[j]!) || own(e[j]!))); q += 1) j += step;
        if (!vis[j] || of[j] === k + 1) continue;
        rim += 1;
        if (n[j]! < 64) busy += 1;
        else if (own(a[j]!) || (n[j]! < 200 && own(e[j]!))) base += 1;
        else if (alike(a[j]!, p.color)) mate += 1;
        if (of[j]) count(of[j]!);
      }
    }
    if (p.even) p.role = busy <= rim * 0.2 && (own(p.color) || (base >= rim * 0.15 && base + mate >= rim * 0.4)) ? INK : PHOTO;
    // 渐变色的大字：几乎整圈都是底。渐变的卡片也是，可是它是规整的一块
    else p.role = base >= rim * 0.9 && !shapeOf(p, s, vis, large).neat ? INK : PHOTO;
    const [on] = [...beside].filter(([j]) => patches[j - 1]!.role === PAGE || patches[j - 1]!.role === PANEL).sort((q, o) => o[1] - q[1]);
    if (p.even && p.role === INK && p.cells.length >= PHOTO_MIN && on && !alike(patches[on[0] - 1]!.color, p.color)) rims.set(k + 1, { on: patches[on[0] - 1]!, apart: base >= rim * 0.6, beside });
  }
  return { spare, charts: chartsOf({ patches, of }, rims, s) };
}

/** 一块墨的四周：写在哪片底上、大半圈是不是底、挨着哪几片（从 1 数起）各几格 */
interface Rim {
  on: Patch;
  apart: boolean;
  beside: Map<number, number>;
}
interface Chart extends Box {
  color: number;
  /** 是哪几片（从 1 数起） */
  parts: ReadonlySet<number>;
}

/**
 * 圆环图、面积图：很大的一块墨，照字画的话是一大团灰。只有两种算，整个外框连着里面的白像照片那样糊开：几种颜色的几截互相挨着、每截大半圈又
 * 都是底（描边的字里外套着，不是这样）；从一条底边往上填满的一整片（见 isArea）
 */
function chartsOf({ patches, of }: Patches, rims: ReadonlyMap<number, Rim>, s: Cells): Chart[] {
  const { cols, rows } = s;
  const out: Chart[] = [];
  const done = new Set<number>();
  for (const [k, { on, apart }] of rims) {
    if (done.has(k)) continue;
    const group = [k];
    const inGroup = new Set(group);
    if (apart) {
      for (const i of group) {
        for (const [j, n] of rims.get(i)!.beside) {
          if (n < TOUCH || !rims.get(j)?.apart || inGroup.has(j) || alike(patches[i - 1]!.color, patches[j - 1]!.color)) continue;
          inGroup.add(j);
          group.push(j);
        }
      }
    }
    // 不管算不算，这一组都看过了：不然涂色的日历、排班表里每一格都把整组再找一遍
    for (const i of group) done.add(i);
    const box = group.map((i) => extent(patches[i - 1]!.cells, cols)).reduce(merge);
    if (Math.min(box.r1 - box.r0, box.c1 - box.c0) < BULKY || (group.length < 2 && !isArea(patches[k - 1]!, box, cols)) || [...new Map(group.map((i) => [patches[i - 1]!.color, i])).values()].some((i) => crowded(patches[i - 1]!, box, patches))) continue;
    // 框里还有别的底，那是一排卡片和中间的缝
    const area = (box.r1 - box.r0) * (box.c1 - box.c0);
    if (patches.some(({ role, color, cells, box: b }) => role === PANEL && !alike(color, on.color) && cells.length > area * 0.05 && b.r0 >= box.r0 - 1 && b.r1 <= box.r1 + 1 && b.c0 >= box.c0 - 1 && b.c1 <= box.c1 + 1)) continue;
    // 往外多盖一圈化开，不出那片底
    const b = on.box;
    const parts = new Set(group);
    // 面积图只有自己这一片：压在线上的字也挨着它，不往外找
    if (group.length > 1) {
      // 薄片、饼图的一块大半圈挨着别的块，不算进上面那一组，可是也是图表的颜色
      for (const i of parts) for (const [j, n] of rims.get(i)!.beside) if (n >= TOUCH && rims.get(j)?.on === on) parts.add(j);
      // 各截之间有缝时，有的截一块都不挨着：和别的截只隔着一条缝、一截薄片，这种颜色的墨框里又只有它一片，也算。中间写的字，就算只有一个，和圆环也隔着整格的底
      const near = patches.map((p, i) => ({ p, i: i + 1 })).filter(({ p: { role, box: q } }) => role === INK && q.r0 < box.r1 && q.r1 > box.r0 && q.c0 < box.c1 && q.c1 > box.c0);
      const lone = near.filter(({ p, i }) => rims.has(i) && near.every((q) => q.i === i || !alike(q.p.color, p.color))).map(({ p, i }) => ({ i, over: beyond(p, i, of, s, on.color) }));
      for (const k of parts) for (const { i, over } of lone) if ((over.get(k) ?? 0) >= TOUCH) parts.add(i);
    }
    out.push({ color: on.color, parts, r0: Math.max(0, b.r0, box.r0 - MELT), r1: Math.min(rows, b.r1, box.r1 + MELT), c0: Math.max(0, b.c0, box.c0 - MELT), c1: Math.min(cols, b.c1, box.c1 + MELT) });
  }
  return out;
}

/** 横着、竖着往外走几格，碰到整格的底（`base`）就停：能走到哪几片（从 1 数起）、各有几格走得到 */
function beyond(p: Patch, id: number, of: ArrayLike<number>, { cols, n, a }: Cells, base: number): Map<number, number> {
  const out = new Map<number, number>();
  for (const i of p.cells) {
    const c = i % cols;
    for (const step of [-1, 1, -cols, cols]) {
      const room = Math.min(SPLIT, step === -1 ? c : step === 1 ? cols - 1 - c : SPLIT);
      let last = id;
      for (let k = 1; k <= room; k += 1) {
        const j = i + k * step;
        if (n[j]! >= 200 && alike(a[j]!, base)) break;
        const o = of[j];
        if (!o || o === last) continue;
        out.set(o, (out.get(o) ?? 0) + 1);
        last = o;
      }
    }
  }
  return out;
}

const merge = (p: Box, q: Box): Box => ({ r0: Math.min(p.r0, q.r0), r1: Math.max(p.r1, q.r1), c0: Math.min(p.c0, q.c0), c1: Math.max(p.c1, q.c1) });

/** 附近还有好几块同样颜色的墨：二维码，中间放着头像的也是 */
function crowded(p: Patch, { r0, r1, c0, c1 }: Box, patches: readonly Patch[]): boolean {
  const h = r1 - r0;
  return patches.filter(({ role, color, box: b }) => role === INK && alike(color, p.color) && b.r0 < r1 + h && b.r1 > r0 - h && b.c0 < c1 + h && b.c1 > c0 - h).length > 4;
}

/** 面积图：横着的（一个字是方的），底边一条线齐着，每一列都从底下一直填到顶上那条曲线，四周看得见 */
function isArea(p: Patch, { r0, r1, c0, c1 }: Box, cols: number): boolean {
  const [w, h] = [c1 - c0, r1 - r0];
  if (w < h * 1.5 || p.sides > 1) return false;
  const tall = new Int32Array(w);
  const top = new Int32Array(w).fill(h);
  for (const i of p.cells) {
    const c = (i % cols) - c0;
    tall[c]! += 1;
    top[c] = Math.min(top[c]!, Math.floor(i / cols) - r0);
  }
  return p.cells.length > w * h * 0.3 && tall.filter((v, c) => v >= (h - top[c]!) * 0.9 - 1).length >= w * 0.8;
}

/** 图表至少这么多格宽、高；两截挨着的地方至少这么多格 */
const BULKY = 20;
const TOUCH = 5;
/** 两截中间的缝、薄片最多这么多格 */
const SPLIT = 8;

/**
 * 和挨着的底只差几级、又没有它大的：很长、很大，里面又没漏着外面那种底的（表格的一行、卡片），才是另一种底；别的多半是很淡的水印字，当成
 * 挨着的那种底，画出来看不见。留着不管的话，下一步会当成照片的边，一大片连着字全糊掉
 */
function* settle({ patches, of }: Patches, { cols, rows, a }: Cells, vis: Uint8Array): Generator<void, void> {
  const queue = patches.filter((p) => p.role === PAGE || p.role === PANEL).sort((p, q) => q.cells.length - p.cells.length);
  const seen = new Set<Patch>();
  let done = 0;
  for (const p of queue) {
    if ((done += p.cells.length) > REST) {
      done = 0;
      yield;
    }
    seen.add(p);
    for (const i of p.cells) {
      const c = i % cols;
      const r = (i - c) / cols;
      for (let d = 0; d < 4; d += 1) {
        const step = d === 0 ? -1 : d === 1 ? 1 : d === 2 ? -cols : cols;
        // 中间隔着一条线、一点噪点的也算挨着
        const room = Math.min(3, d === 0 ? c : d === 1 ? cols - 1 - c : d === 2 ? r : rows - 1 - r);
        let j = i + step;
        for (let k = 1; k < room && vis[j] && !of[j]; k += 1) j += step;
        const o = room > 0 && vis[j] && of[j] ? patches[of[j]! - 1]! : p;
        if (seen.has(o) || (o.role && o.role !== PANEL) || !o.even || o.cells.length > p.cells.length || !alike(o.color, p.color)) continue;
        seen.add(o);
        const fresh = !o.role;
        const { r0, r1, c0, c1 } = o.box;
        const [w, h] = [c1 - c0, r1 - r0];
        let open = 0;
        for (let y = r0; y < r1; y += 1) for (let x = c0; x < c1; x += 1) if (equal(a[y * cols + x]!, p.color)) open += 1;
        if ((w >= LONGEST * 3 || Math.min(w, h) >= 20) && h >= 4 && open <= w * h * 0.08) o.role = PANEL;
        else [o.role, o.color] = [p.role, p.color];
        if (fresh) queue.push(o);
      }
    }
  }
}

/** 影子里一格最多差几级、最宽几格。贴着卡片的那条边至少有一段这么长 */
const GENTLE = 20;
const SHADOW = 14;
const SIDE = 15;

/** `c` 是不是 `page` 蒙了一层淡淡的黑：三个通道一起暗下去，暗的比例差不多。照片里的天空、墙不会正好这样 */
function dimmed(c: number, page: number): boolean {
  if (far(c, page) > PALE) return false;
  let low = Infinity;
  let high = 0;
  for (let k = 0; k < 3; k += 1) {
    const r = (chan(c, k) + 1) / (chan(page, k) + 1);
    if (r < low) low = r;
    if (r > high) high = r;
  }
  return high < 1.02 && high - low < 0.03 + (1 - low) * 0.3;
}

/** 比 `side` 格见方还厚的那些地方去掉，只留窄的 */
function* thinned(on: Uint32Array, cols: number, rows: number, side: number): Generator<void, void> {
  const w = cols + 1;
  const full = sums(cols, rows, (i) => (on[i] ? 1 : 0));
  yield;
  // 每个装得满的方块记一个角，再看哪些格被哪个方块盖着
  const fits = sums(cols, rows, (i) => {
    const c = i % cols;
    const r = (i - c) / cols;
    if (c + side > cols || r + side > rows) return 0;
    return full[(r + side) * w + c + side]! - full[r * w + c + side]! - full[(r + side) * w + c]! + full[r * w + c]! === side * side ? 1 : 0;
  });
  yield;
  for (let r = 0, i = 0; r < rows; r += 1) {
    const y0 = Math.max(0, r - side + 1);
    for (let c = 0; c < cols; c += 1, i += 1) {
      const x0 = Math.max(0, c - side + 1);
      if (on[i] && fits[(r + 1) * w + c + 1]! - fits[y0 * w + c + 1]! - fits[(r + 1) * w + x0]! + fits[y0 * w + x0]!) on[i] = 0;
    }
  }
}

/**
 * 卡片四周淡淡的影子：颜色一点点变，没有哪个颜色站得住，会被当成照片，把卡片里的字、上面的图圈成一整块。分得清的是：窄窄一圈，每格都
 * 很平，只比页面暗一点；一头慢慢变成了页面，另一头一下子就是卡片，中间有长长的一段直边（白页面上的白卡片，和页面连成一片，不能要求
 * 它是单独的一块）。照片泛白、压暗的边也会化进页面，可是它往里接着的是照片。
 * 返回影子的格外面那片页面什么颜色，没有影子就是 null
 */
function* shadowsOf(s: Cells, vis: Uint8Array, sure: Uint8Array): Generator<void, Uint32Array | null> {
  const { cols, rows, a, e, m } = s;
  const size = cols * rows;
  const rest = restOf(cols);
  /** 外面是哪种页面（从页面那一头一格格找进来的），0 = 不是 */
  const page = new Uint32Array(size);
  const queue = new Int32Array(size);
  const soft = (i: number) => vis[i] === 1 && !sure[i] && far(a[i]!, e[i]!) <= GENTLE;
  /** `i` 往一个方向走一格，出去了是 -1 */
  const next = (i: number, d: number) => {
    if (d < 2) return d ? ((i + 1) % cols ? i + 1 : -1) : i % cols ? i - 1 : -1;
    return d === 2 ? i - cols : i + cols < size ? i + cols : -1;
  };
  let end = 0;
  for (let i = 0; i < size; i += 1) {
    if (i % (cols * rest) === 0) yield;
    if (!soft(i)) continue;
    for (let d = 0; d < 4 && !page[i]; d += 1) {
      const j = next(i, d);
      if (j >= 0 && sure[j] && far(m[i]!, a[j]!) <= GENTLE && dimmed(m[i]!, a[j]!)) page[i] = a[j]!;
    }
    if (page[i]) queue[end++] = i;
  }
  if (!end) return null;
  for (let q = 0; q < end; q += 1) {
    if (q % REST === REST - 1) yield;
    const i = queue[q]!;
    for (let d = 0; d < 4; d += 1) {
      const j = next(i, d);
      if (j < 0 || page[j] || !soft(j) || far(m[i]!, m[j]!) > GENTLE || !dimmed(m[j]!, page[i]!)) continue;
      page[j] = page[i]!;
      queue[end++] = j;
    }
  }
  yield;
  yield* thinned(page, cols, rows, SHADOW);
  /** 从卡片这一边往外走，穿过影子就是页面（或者另一张卡片）。照片顶上泛白的一截，左右两头也一下子就是页面，可是穿过去还是照片 */
  const across = (i: number, d: number) => {
    let j = i;
    for (let k = 0; k < SHADOW && j >= 0 && page[j]; k += 1) j = next(j, d);
    return j >= 0 && (sure[j] || (!page[j] && next(j, d) >= 0 && sure[next(j, d)]));
  };
  // 一圈一圈地看：两头都得贴着东西
  const seen = new Uint8Array(size);
  /** 贴着卡片的边在哪几行、哪几列上，各有几格 */
  const lines = new Map<number, number>();
  let any = false;
  for (let from = 0; from < size; from += 1) {
    if (from % (cols * rest) === 0) yield;
    if (!page[from] || seen[from]) continue;
    let edge = 0;
    let card = 0;
    let longest = 0;
    lines.clear();
    end = 1;
    queue[0] = from;
    seen[from] = 1;
    for (let q = 0; q < end; q += 1) {
      const i = queue[q]!;
      for (let d = 0; d < 4; d += 1) {
        const j = next(i, d);
        if (j < 0) continue;
        if (page[j]) {
          if (seen[j]) continue;
          seen[j] = 1;
          queue[end++] = j;
          continue;
        }
        if (!vis[j]) continue;
        // 紧贴着卡片的那一格，一半是卡片
        const k = sure[j] ? j : next(j, d);
        const jump = k >= 0 && sure[k] ? far(m[i]!, a[k]!) : -1;
        if (k === j && jump <= GENTLE) edge += 1;
        if (jump <= NOISE || !across(i, d ^ 1)) continue;
        card += 1;
        const line = d * 65536 + (d < 2 ? i % cols : Math.floor(i / cols));
        const run = (lines.get(line) ?? 0) + 1;
        lines.set(line, run);
        longest = Math.max(longest, run);
      }
    }
    // 两张卡片中间的影子只有一头通到页面，贴着页面的有几格就行
    if (longest >= SIDE && edge > 2 && end * 2 <= (edge + card) * SHADOW) any = true;
    else for (let q = 0; q < end; q += 1) page[queue[q]!] = 0;
  }
  if (!any) return null;
  const from = page.slice();
  for (let i = 0; i < size; i += 1) {
    if (page[i] || sure[i] || !vis[i] || far(a[i]!, e[i]!) > PALE) continue;
    const beside = [0, 1, 2, 3].map((d) => next(i, d)).filter((j) => j >= 0);
    if (beside.some((j) => sure[j])) page[i] = from[beside.find((j) => from[j]) ?? i]!;
  }
  return page;
}

/** 大半地方只有两种差得很远、差不多一样多的颜色：选区正好框着二维码、一个特别大的字。浅的那种当底。不是这样返回 0 */
function twoTone(patches: readonly Patch[], all: number): number {
  const tally: [number, number][] = [];
  for (const p of patches) {
    const t = p.even && tally.find(([c]) => alike(c, p.color));
    if (t) t[1] += p.cells.length;
    else if (p.even) tally.push([p.color, p.cells.length]);
  }
  tally.sort((p, q) => q[1] - p[1]);
  const [p, q] = tally;
  if (!p || !q || p[1] + q[1] < all * 0.5 || q[1] < p[1] * 0.3 || far(p[0], q[0]) < 90) return 0;
  return chan(p[0], 1) > chan(q[0], 1) ? p[0] : q[0];
}

interface Shape {
  box: Box;
  /** 外框是规整的（圆角）矩形、圆 */
  neat: boolean;
  /** 很长的一条，上下是平的，两头看不准（图标、字挨着） */
  blunt: boolean;
  /** 圆角多大（小格数） */
  round: number;
  /** 每边最多一个台阶（带标签页的编辑区） */
  stepped: boolean;
  /** 碰到了几条边（选区的边、别的打码的边） */
  sides: number;
  /** 从左到右、从上到下伸满了 */
  across: boolean;
}

/** 一片格的外形。`large`：图上成片的颜色有哪几种。每一行最左、最右，每一列最上、最下一格都落在同一个圆角矩形上，才算规整。气泡的小尾巴不算 */
function shapeOf(p: Patch, { cols, rows, a, e, n }: Cells, vis: Uint8Array, large: readonly number[]): Shape {
  const box = { r0: rows, r1: 0, c0: cols, c1: 0 };
  const hit = [false, false, false, false];
  for (const i of p.cells) {
    const c = i % cols;
    const r = (i - c) / cols;
    if (c < box.c0) box.c0 = c;
    if (c >= box.c1) box.c1 = c + 1;
    if (r < box.r0) box.r0 = r;
    if (r >= box.r1) box.r1 = r + 1;
    if (!c || !vis[i - 1]) hit[0] = true;
    if (c === cols - 1 || !vis[i + 1]) hit[1] = true;
    if (!r || !vis[i - cols]) hit[2] = true;
    if (r === rows - 1 || !vis[i + cols]) hit[3] = true;
  }
  const w = box.c1 - box.c0;
  const h = box.r1 - box.r0;
  // 每一行最左、最右，每一列最上、最下，离外框多远
  const gaps = [new Int32Array(h).fill(w), new Int32Array(h).fill(w), new Int32Array(w).fill(h), new Int32Array(w).fill(h)] as const;
  for (const i of p.cells) {
    const c = (i % cols) - box.c0;
    const r = Math.floor(i / cols) - box.r0;
    if (c < gaps[0][r]!) gaps[0][r] = c;
    if (w - 1 - c < gaps[1][r]!) gaps[1][r] = w - 1 - c;
    if (r < gaps[2][c]!) gaps[2][c] = r;
    if (h - 1 - r < gaps[3][c]!) gaps[3][c] = h - 1 - r;
  }
  // 小尾巴、粘在边上的一点：三成的行（列）够得着的地方才算外框
  const trim = gaps.map((g) => g.slice().sort()[Math.floor(g.length * 0.3)]!);
  let neat = false;
  let blunt = false;
  let round = 0;
  const half = Math.min(w, h) / 2;
  /** 这一行（列）从外框外面一格到它自己这一截全是字，没有一格是外面那片底：字正好压在边上，看不出边在哪 */
  const hidden = (side: number, k: number) => {
    const at = side < 2 ? (box.r0 + k) * cols + (side ? box.c1 - 1 : box.c0) : (side === 2 ? box.r0 : box.r1 - 1) * cols + box.c0 + k;
    const step = [1, -1, cols, -cols][side]!;
    for (let q = trim[side]! - 1; q < gaps[side as 0]![k]!; q += 1) {
      const i = at + step * q;
      // 选区外面、图外面：气泡从中间切断的，断口上是字还是直角都不算歪
      if (!vis[i] || (side < 2 && Math.floor(i / cols) !== box.r0 + k)) continue;
      if (!(n[i]! < 200 ? far(a[i]!, e[i]!) > 40 : !large.some((v) => alike(v, a[i]!)))) return false;
    }
    return true;
  };
  const disc = half < 9 && Math.abs(w - h) < 2;
  for (const R of [...[0, 1.5, 3, 5, 8, 12].filter((v) => v <= half), ...(Math.abs(w - h) < 2 || half > 12 ? [half] : [])]) {
    if (neat) break;
    // 压着字的行（列）不算数，可是加起来得有七成是看得见的
    let clear = 0;
    // 圆的头像没对齐小格时，靠角上的几行差得多一点
    const slack = disc && R > Math.max(2, half - 1.5) ? 1.7 : 1.2;
    blunt = false;
    neat = gaps.every((g, side) => {
      let fits = 0;
      let off = 0;
      for (let k = 0; k < g.length; k += 1) {
        const x = Math.min(k, g.length - 1 - k) + 0.5;
        const inset = x < R ? R - Math.sqrt(R * R - (R - x) ** 2) : 0;
        if (Math.abs(g[k]! - trim[side]! - inset) <= (x < R ? slack : 1.2)) fits += 1;
        else if (!hidden(side, k)) off += 1;
      }
      clear += fits;
      if (off <= (fits + off) * 0.15) return true;
      blunt = true;
      return side < 2 && w >= h * 4;
    });
    if (clear < (w + h) * 2 * 0.7) neat = false;
    if (neat) round = R;
  }
  return {
    box: { r0: box.r0 + trim[2]!, r1: box.r1 - trim[3]!, c0: box.c0 + trim[0]!, c1: box.c1 - trim[1]! },
    neat,
    blunt,
    round,
    stepped: p.cells.length >= HUGE && gaps.every((g, side) => {
      const off = [...g].filter((v, k) => Math.abs(v - trim[side]!) > 1.2 && !hidden(side, k)).sort((x, y) => x - y);
      return off.filter((v) => Math.abs(v - off[off.length >> 1]!) > 1).length <= g.length * 0.15;
    }),
    sides: hit.filter(Boolean).length,
    across: (hit[0]! && hit[1]!) || (hit[2]! && hit[3]!),
  };
}

/**
 * 页面：伸到三条边以上，或者从一边伸到对边。切在选区边上的字也会碰到边，所以还要够大。没这么大的看是不是一条（见 isStrip）。
 * 只碰着上下（左右）两边、边又不齐的，可能是切剩的一行粗体字，笔画连成了一片：占到一半，或者上面写着别的颜色，才是页面
 */
function isPage(p: Patch, shape: Shape, all: number, s: Cells, vis: Uint8Array, of: Int32Array, id: number): boolean {
  const { neat, sides, across } = shape;
  if ((sides < 3 && !across) || p.cells.length < all * (sides > 3 ? 0.05 : 0.2)) return false;
  if (sides > 2 || neat || p.cells.length >= all * 0.5) return true;
  const { around, other } = insideOf(p, shape, s, vis, of, id);
  return other >= 3 || (around.length > 0 && around.every((c) => far(c, p.color) <= PALE));
}

/** 一条底和旁边差这么多以内（隔行变色、标了颜色的行）。写字、画条码的墨深得多 */
const PALE = 60;
/** 字的一笔再长也没有这么多格（120 点）；切掉了一头的，看不到的那一截可能更长，要再长一点 */
const LONGEST = 30;
const LONGER = 40;

/**
 * 从一边伸到对边的一条：隔行变色的行、选中的行、标题栏、两张卡片中间的缝。条码的一条、选区上下都切在字里时的一竖也是这样，
 * 又直又齐，照着画就全露了。分得开的是：里面写了字（出现了自己和旁边以外的颜色）；或者很长，颜色又浅，或者四周没有第二条
 */
function isStrip(p: Patch, shape: Shape, s: Cells, vis: Uint8Array, of: Int32Array, id: number): boolean {
  const { box, neat } = shape;
  if (!neat) return false;
  const w = box.c1 - box.c0;
  const h = box.r1 - box.r0;
  const { around, written, other, slots } = insideOf(p, shape, s, vis, of, id);
  if (other >= 3) return true;
  const pale = around.length > 0 && around.every((c) => far(c, p.color) <= PALE);
  // 浅的行：字的一横要两头都伸到选区边上才像它，一竖上下都被切断却很常见
  if (pale && w >= h) return w >= LONGEST / 2;
  if (Math.max(w, h) < LONGEST) return false;
  return pale || (w > h && written >= 3 && slots <= SLOTS) || (Math.min(w, h) >= 4 && isAlone(p, box, w > h ? Math.max(8, h * 2) : h / 2, s, vis, of, id));
}

/**
 * 伸到选区两条边上的浅色边栏：文件列表、表格的行号和列头。外框常常不规整（拐了个弯，旁边高亮的一行淡淡的边和它连着），可是和别的底
 * 接着的地方都是长长的直线，颜色又只差一点。不是的话返回 null
 */
function isRuled(p: Patch, { cols, rows, a, n }: Cells, vis: Uint8Array, of: Int32Array, id: number): readonly number[] | null {
  const lines = new Map<number, number>();
  /** 左右上下各有多长的直线 */
  const sides = [0, 0, 0, 0];
  let rim = 0;
  let pale = 0;
  for (const i of p.cells) {
    const c = i % cols;
    const r = (i - c) / cols;
    for (let d = 0; d < 4; d += 1) {
      if ((d === 0 ? c : d === 1 ? cols - 1 - c : d === 2 ? r : rows - 1 - r) < 2) continue;
      const step = d === 0 ? -1 : d === 1 ? 1 : d === 2 ? -cols : cols;
      if (of[i + step] === id) continue;
      // 正好压在边上的那一格两种颜色都有，或者有一条分隔线：看再外面一格
      const j = n[i + step]! >= 200 ? i + step : i + step * 2;
      if (!vis[j] || !of[j] || of[j] === id || n[j]! < 200) continue;
      rim += 1;
      if (far(a[j]!, p.color) <= PALE) pale += 1;
      const line = d * 65536 + (d < 2 ? c : r);
      lines.set(line, (lines.get(line) ?? 0) + 1);
    }
  }
  let straight = 0;
  for (const [line, v] of lines) {
    if (v < 10) continue;
    straight += v;
    sides[line >> 16]! += v;
  }
  return straight >= LONGEST * 2 && straight >= rim * 0.8 && pale >= rim * 0.5 ? sides : null;
}

/** 占整个宽（高）的几成 */
const long = ({ box: { r0, r1, c0, c1 } }: Patch, { cols, rows }: Cells) => Math.max((r1 - r0) / rows, (c1 - c0) / cols);

/**
 * 柱状图：三根以上，一样粗、一样的颜色、底下对得齐齐的，高矮不一，这种颜色的大半都在这一排里。字的几竖没有这么粗还这么齐；条码的条
 * 高矮都一样；二维码里偶尔也凑得出这样三块，可是别处还有一大堆
 */
const COLUMN = 8;
function chartOf(solid: readonly Patch[], patches: readonly Patch[]): Patch[] {
  // 竖着的、横着的一样看：粗细的两头、底边、长出去的那一头
  const views = [
    ({ r0, r1, c0, c1 }: Box) => ({ thick: c1 - c0, base: r1, tall: r1 - r0 }),
    ({ r0, r1, c0, c1 }: Box) => ({ thick: r1 - r0, base: c0, tall: c1 - c0 }),
  ];
  // 先按颜色、粗细、底边分好堆，一堆里只比一次：满屏一样的方块有好几千个
  const out: Patch[] = [];
  const colors: { color: number; all: Patch[]; mine: Patch[] }[] = [];
  const of = (c: number) => colors.filter((g) => alike(g.color, c));
  for (const p of solid) if (!colors.some((g) => g.color === p.color)) colors.push({ color: p.color, all: [], mine: [] });
  for (const p of patches) if (p.even) for (const g of of(p.color)) g.all.push(p);
  for (const p of solid) for (const g of of(p.color)) g.mine.push(p);
  for (const { color, all, mine } of colors) {
    for (const view of views) {
      const rows = new Map<string, { p: Patch; tall: number }[]>();
      const crowds = new Map<string, number>();
      for (const p of mine) {
        const { thick, base, tall } = view(p.box);
        for (let u = -1; u < 2; u += 1) for (let v = -1; v < 2; v += 1) {
          const key = (thick + u) + ',' + (base + v);
          const row = rows.get(key);
          if (row) row.push({ p, tall });
          else rows.set(key, [{ p, tall }]);
        }
      }
      for (const p of mine) {
        if (p.color !== color || out.includes(p)) continue;
        const own = view(p.box);
        if (own.thick < COLUMN) continue;
        const key = own.thick + ',' + own.base;
        const row = rows.get(key)!;
        if (row.length < 3) continue;
        const talls = row.map((o) => o.tall);
        if (Math.max(...talls) - Math.min(...talls) <= 2) continue;
        // 同色的块多出一倍就不像图表了。只数这一排跟前的：页面上常常还有另一张同色的图
        let crowd = crowds.get(key);
        if (crowd === undefined) crowds.set(key, (crowd = countNear(all, row.map((o) => o.p.box), Math.max(...talls) + 8)));
        if (crowd < row.length * 2) out.push(p);
      }
    }
  }
  return out;
}

/** 有几块的中心落在这一排的外框里。`by`：四周放宽几格（太窄的话，放大的二维码里凑巧的一排格子也像图表） */
function countNear(all: readonly Patch[], row: readonly Box[], by: number): number {
  let [r0, r1, c0, c1] = [Infinity, 0, Infinity, 0];
  for (const b of row) {
    r0 = Math.min(r0, b.r0);
    r1 = Math.max(r1, b.r1);
    c0 = Math.min(c0, b.c0);
    c1 = Math.max(c1, b.c1);
  }
  let n = 0;
  for (const { box: b } of all) {
    const r = (b.r0 + b.r1) / 2;
    const c = (b.c0 + b.c1) / 2;
    if (r > r0 - by && r < r1 + by && c > c0 - by && c < c1 + by) n += 1;
  }
  return n;
}

/**
 * 描了边、带影子的方块字（国、口、8、0）：里面露出来的是边和影子的颜色，看着像卡片里写了字。同一行紧挨着还有同样颜色、
 * 不规整的笔画，那它也是字
 */
function glyphsOf(patches: readonly Patch[]): Patch[] {
  const out: Patch[] = [];
  const rest = patches.filter((o) => o.even && !o.role);
  for (const p of patches) {
    const { r0, r1, c0, c1 } = p.box;
    const h = r1 - r0;
    if (p.role !== PANEL || h > 48 || roomy(p.box)) continue;
    let near = 0;
    for (const o of rest) {
      const b = o.box;
      const over = Math.min(b.r1, r1) - Math.max(b.r0, r0);
      if (over < (b.r1 - b.r0) * 0.6 || Math.max(b.c0 - c1, c0 - b.c1) > h * 0.6 || (b.c0 >= c0 && b.c1 <= c1) || !alike(o.color, p.color)) continue;
      near += o.cells.length;
    }
    if (near >= p.cells.length * 0.15) out.push(p);
  }
  return out;
}

/** `Inside.slots` 超过这么多就是条码 */
const SLOTS = 0.2;

interface Inside {
  /** 四边外面隔一两格各是什么底；一共有几格是干净的 */
  around: number[];
  clean: number;
  /** 外面多半是成片的纯色，不是渐变、照片 */
  plain: boolean;
  /** 里面写了东西的有几格；其中不是自己、也不是外面的底的 */
  written: number;
  other: number;
  /** 里面漏出来多少外面的底（「口」「8」的洞。白页面上蓝按钮里的白字也是，可是字没有这么大一片）：整格都是的有几格；一共多少 */
  holes: number;
  open: number;
  /** 一整排（列）从头到尾都漏着外面的底的占几成：条码的条和条之间是这样，写字的不会 */
  slots: number;
  /** 不算最外面一圈，里面一共几格 */
  all: number;
}

/** 一块的里面写了什么、外面是什么。`plain` 要给了 `patches` 才准 */
function insideOf(p: Patch, { box }: Shape, s: Cells, vis: Uint8Array, of: Int32Array, id: number, patches: readonly Patch[] = []): Inside {
  const { cols, rows, a, e, n } = s;
  const { r0, r1, c0, c1 } = box;
  const w = c1 - c0;
  const h = r1 - r0;
  const around: number[] = [];
  let clean = 0;
  let rim = 0;
  let wild = 0;
  for (const [r, c, v, u, count] of [[r0 - 3, c0, 0, 1, w], [r1 + 2, c0, 0, 1, w], [r0, c0 - 3, 1, 0, h], [r0, c1 + 2, 1, 0, h]] as const) {
    let color = 0;
    let lead = 0;
    for (let k = 0; k < count; k += 1) {
      const y = r + v * k;
      const x = c + u * k;
      if (y < 0 || y >= rows || x < 0 || x >= cols || !vis[y * cols + x]) continue;
      const q = a[y * cols + x]!;
      rim += 1;
      // 平平的一格、又不在哪片纯色里：渐变
      if (!patches[of[y * cols + x]! - 1]?.pure && !alike(q, p.color) && (n[y * cols + x]! < 64 || far(q, e[y * cols + x]!) <= GENTLE)) wild += 1;
      if (n[y * cols + x]! < 250) continue;
      if (equal(q, p.color)) continue;
      if (!lead) color = q;
      lead += q === color ? 1 : -1;
    }
    clean += lead;
    if (lead) around.push(color);
  }
  const skip = h < 6 ? 1 : 2;
  let written = 0;
  let other = 0;
  let holes = 0;
  let open = 0;
  const gaps = [new Int32Array(h), new Int32Array(w)] as const;
  for (let r = r0 + skip; r < r1 - skip; r += 1) {
    for (let c = c0 + skip; c < c1 - skip; c += 1) {
      const i = r * cols + c;
      if (of[i] === id && n[i]! >= 250) continue;
      written += 1;
      if (!around.length) continue;
      // 这一格里不是它自己的那种颜色。是外面的底，或者在两者之间（笔画边上的过渡），就是漏出来的
      const own = alike(a[i]!, p.color);
      const ink = own ? e[i]! : a[i]!;
      if (!own && n[i]! >= 250 && around.some((v) => alike(ink, v))) holes += 1;
      if (around.some((v) => between(ink, p.color, v))) {
        open += own ? 255 - n[i]! : n[i]!;
        gaps[0][r - r0]! += 1;
        gaps[1][c - c0]! += 1;
      } else other += 1;
    }
  }
  const [wide, tall] = [w - skip * 2, h - skip * 2];
  // 太短的不看：矮矮的按钮里，字的一竖就从上穿到下
  const through = (list: Int32Array, long: number) => (long < 10 ? 0 : list.filter((k) => k >= long).length / (list.length - skip * 2));
  const slots = Math.max(through(gaps[0], wide), through(gaps[1], tall));
  return { around, clean, plain: wild <= rim * 0.4, written, other, holes, open, slots, all: wide * tall };
}

/** 外面 `by` 格以内有没有别的同样颜色的 */
function isAlone(p: Patch, { r0, r1, c0, c1 }: Box, by: number, { cols, rows, a, n }: Cells, vis: Uint8Array, of: Int32Array, id: number): boolean {
  for (let r = Math.max(0, Math.floor(r0 - by)); r < Math.min(rows, r1 + by); r += 1) {
    for (let c = Math.max(0, Math.floor(c0 - by)); c < Math.min(cols, c1 + by); c += 1) {
      const i = r * cols + c;
      if (r >= r0 && r < r1 && c >= c0 && c < c1) continue;
      if (vis[i] && of[i] !== id && n[i]! >= 128 && alike(a[i]!, p.color)) return false;
    }
  }
  return true;
}

/** 横着写得下一行字的一块：气泡、按钮、标签 */
const roomy = ({ r0, r1, c0, c1 }: Box) => c1 - c0 >= 20 && r1 - r0 >= 7 && c1 - c0 >= (r1 - r0) * 1.6;

/** 规整的一块底，还是凑巧方方正正的墨（「口」「一」、二维码的一格） */
function isPanel(p: Patch, shape: Shape, s: Cells, vis: Uint8Array, { patches, of }: Patches, id: number): boolean {
  const { box, neat, stepped, blunt, round, sides } = shape;
  const w = box.c1 - box.c0;
  const h = box.r1 - box.r0;
  const long = Math.max(w, h);
  if ((!neat && !stepped && long < LONGEST * 3) || Math.min(w, h) < 4) return false;
  const { around, clean, plain, written, other, holes, open, slots, all } = insideOf(p, shape, s, vis, of, id, patches);
  // 四周不是干净的底：垫着渐变、照片的气泡、按钮
  const bare = (!plain || !around.length) && neat && roomy(box) && written >= 3;
  /** 里面漏出来的外面的底不多。面积图、字的外框里漏得多 */
  const full = holes <= all * 0.08;
  if ((full || (neat && sides)) && stepped && Math.min(w, h) > 60 && p.cells.length > w * h * 0.4) return true;
  // 压缩过的表格，一行行的边是毛的：比什么字都长，颜色只差一点，接着别的底的地方都是直线，两条长边都有（过曝的天只有一边）
  if (full && w >= LONGEST * 3 && isRuled(p, s, vis, of, id)?.slice(2).every((v) => v >= w * 0.25)) return true;
  // 两头看不准的，上下外面得是干净的一种底，照片里的一条不是这样
  if (blunt && !bare && clean < w) return false;
  // 比字大得多的不用再看
  if (neat && Math.min(w, h) > 80) return true;
  if (bare) return true;
  if ((!neat && !stepped) || slots > SLOTS || !full || open > all * 255 * (h < 8 ? 0.33 : 0.4)) return false;
  const alone = (by: number) => isAlone(p, box, by, s, vis, of, id);
  // 一头被选区的边切断的一行（表格里标了颜色的、隔行变色的）
  if (neat && w >= LONGER && w >= h * 4 && (written >= 3 || around.every((c) => far(c, p.color) <= PALE))) return true;
  // 横着的、里面有字：气泡、按钮、标签、列表的一行。扁的「口」「日」（吴、量、的）也是横的、中间也露着外面的底，可是紧挨着就有
  // 别的笔画。被选区的边切剩的半截字也像，矮的不算
  if (neat && w >= h * 1.6 && written >= 3 && (other >= 3 || ((!sides || h >= 8) && (w >= (sides ? LONGER : LONGEST) || alone(Math.max(2, Math.ceil(h * 0.4))))))) return true;
  // 卡片、头像、图标：里面写的东西和外面的底不是一个颜色，那就不是洞。字的洞里露出来的只会是外面的底
  if (Math.min(w, h) >= 8 && other >= 3 && open <= all * 255 * (neat ? 0.04 : 0.015)) return true;
  if (!neat) return false;
  // 大的卡片：圆角不大（「0」「8」的角很圆）
  if (Math.min(w, h) >= 34 && round <= 5 && written >= 3) return true;
  // 剩下的（图标、色块）四周得没有别的同样颜色的：字的旁边还有字，二维码的一格隔一格又是黑的。被选区的边切掉一截的，看不到
  // 那一边有没有，不算
  if (Math.min(w, h) < 8 || open > all * 255 * 0.25 || (sides && long < LONGER)) return false;
  return alone(Math.max(Math.min(long, 10) + 1, Math.ceil(long * 0.5)));
}

/** 剩下的格：字密的地方、笔画里面、小图标归到最近的底；花的、附近又没有哪种底色的是照片。返回有没有照片 */
function* sortRest(s: Cells, vis: Uint8Array, { patches, of }: Patches, spare: number, sure: Uint8Array, paper: Uint32Array, kind: Uint8Array): Generator<void, boolean> {
  const { cols, rows, a, e, m, n, bits } = s;
  const rest = restOf(cols);
  const size = cols * rows;
  const w = cols + 1;
  let left = false;
  for (let i = 0; i < size && !left; i += 1) if (vis[i] && !sure[i]) left = true;
  for (let i = 0; i < size; i += 1) if (vis[i]) kind[i] = 1;
  if (!left) return false;
  const box = (t: Int32Array, c: number, r: number, k: number) => {
    const x0 = Math.max(0, c - k);
    const y0 = Math.max(0, r - k);
    const x1 = Math.min(cols, c + k + 1);
    const y1 = Math.min(rows, r + k + 1);
    return t[y1 * w + x1]! - t[y0 * w + x1]! - t[y1 * w + x0]! + t[y0 * w + x0]!;
  };
  yield;
  const seen = sums(cols, rows, (i) => vis[i]!);
  yield;
  const same = sums(cols, rows, (i) => (vis[i] ? n[i]! : 0));
  yield;
  const guess = new Uint8Array(size);
  for (let r = 0, i = 0; r < rows; r += 1) {
    if (r % rest === rest - 1) yield;
    for (let c = 0; c < cols; c += 1, i += 1) {
      if (!vis[i]) continue;
      guess[i] = 1;
      if (sure[i]) continue;
      const role = of[i] ? patches[of[i]! - 1]!.role : 0;
      if (role === PHOTO || (!role && box(same, c, r, 2) < 64 * box(seen, c, r, 2))) {
        guess[i] = 2;
        continue;
      }
      // 上下左右各找最近的底，挑这一带有它的颜色最多的
      let best = -Infinity;
      let pick = 0;
      let near = 0;
      const side = [0, 0, 0, 0];
      for (let d = 0; d < 4; d += 1) {
        const step = d === 0 ? -1 : d === 1 ? 1 : d === 2 ? -cols : cols;
        const room = Math.min(LONG, d === 0 ? c : d === 1 ? cols - 1 - c : d === 2 ? r : rows - 1 - r);
        for (let k = 1, j = i + step; k <= room && vis[j]; k += 1, j += step) {
          if (!sure[j]) continue;
          const p = paper[j]!;
          let t = 0;
          for (let v = Math.max(0, r - 1); v <= Math.min(rows - 1, r + 1); v += 1) {
            for (let u = Math.max(0, c - 1); u <= Math.min(cols - 1, c + 1); u += 1) {
              const o = v * cols + u;
              if (alike(a[o]!, p)) t += 2;
              else if (far(e[o]!, p) <= Math.max(SAME, 0.3 * far(a[o]!, e[o]!))) t += 1;
            }
          }
          side[d] = p;
          if (k > REACH && role !== INK && (!t || far(a[i]!, e[i]!) <= SHARP)) break;
          if (t * 100 - k > best) {
            best = t * 100 - k;
            pick = p;
            near = t;
          }
          break;
        }
      }
      if (best === -Infinity && role === INK && spare) paper[i] = spare;
      else if (best === -Infinity || (!near && role !== INK && n[i]! < 150)) guess[i] = 2;
      // 两边是同一种底就是它，不看这一格里写了什么：字骑在两种底的交界上时，交界才是直的
      else paper[i] = side[0] && side[1] && equal(side[0], side[1]) ? side[0] : side[2] && side[3] && equal(side[2], side[3]) ? side[2] : pick;
    }
  }
  // 抹匀：零星几格不算照片，照片里零星几格也不算底
  const busy = sums(cols, rows, (i) => (guess[i] === 2 ? 1 : 0));
  yield;
  const flood = new Int32Array(size);
  let tail = 0;
  for (let r = 0, i = 0; r < rows; r += 1) {
    if (r % rest === rest - 1) yield;
    for (let c = 0; c < cols; c += 1, i += 1) {
      if (!vis[i] || sure[i]) continue;
      if (box(busy, c, r, 2) * 2 > box(seen, c, r, 2)) {
        kind[i] = 2;
        flood[tail] = i;
        tail += 1;
      } else if (guess[i] === 2) {
        for (let v = Math.max(0, r - 2); v <= Math.min(rows - 1, r + 2); v += 1) {
          for (let u = Math.max(0, c - 2); u <= Math.min(cols - 1, c + 2); u += 1) {
            const j = v * cols + u;
            if (guess[j] !== 1) continue;
            paper[i] = paper[j]!;
            if (!sure[j]) continue;
            v = rows;
            break;
          }
        }
      }
    }
  }
  if (!tail) return false;
  yield;
  // 照片的边：挨着照片、又不是底的格都归照片。两个气泡中间的窄缝先不归：JPEG 压过以后缝里全是噪点，认不准是底，归了照片
  // 的话气泡就糊成一团。窄缝 = 颜色和底差不多，上下或者左右连着不到 20 点。照片里也有这样的暗条，下一步再收
  const thin = (i: number, step: number, before: number, after: number) => {
    const p = paper[i]!;
    // 碰到另一种底也算到头了：白气泡和浅灰的页面只差十几级
    const on = (j: number) => far(m[j]!, p) <= NEAR && (!sure[j] || alike(paper[j]!, p));
    let run = 1;
    for (let k = 1; k <= Math.min(before, SLIT) && on(i - k * step); k += 1) run += 1;
    for (let k = 1; k <= Math.min(after, SLIT) && on(i + k * step); k += 1) run += 1;
    return run <= SLIT;
  };
  const quiet = (i: number) => {
    if (guess[i] !== 1 || far(m[i]!, paper[i]!) > NEAR) return false;
    const c = i % cols;
    const r = (i - c) / cols;
    return thin(i, cols, r, rows - 1 - r) || thin(i, 1, c, cols - 1 - c);
  };
  for (let q = 0; q < tail; q += 1) {
    if (q % REST === 0) yield;
    const i = flood[q]!;
    const c = i % cols;
    for (let v = -1; v <= 1; v += 1) {
      for (let u = -1; u <= 1; u += 1) {
        const j = i + v * cols + u;
        if (c + u < 0 || c + u >= cols || j < 0 || j >= size || kind[j] !== 1 || sure[j] || quiet(j)) continue;
        kind[j] = 2;
        flood[tail] = j;
        tail += 1;
      }
    }
  }
  // 照片里和页面底色差不多的地方（夜景里的黑），照旁边的格认成了底（见 LOOSE）：一片这样的格四周大半是照片，就归照片
  const doubtful = (i: number) => (sure[i] ? (bits[i]! & LOOSE) !== 0 : quiet(i));
  const looked = new Uint8Array(size);
  for (let i = 0; i < size; i += 1) {
    if (looked[i] || kind[i] !== 1 || !doubtful(i)) continue;
    let end = 1;
    let photo = 0;
    let plain = 0;
    flood[0] = i;
    looked[i] = 1;
    for (let q = 0; q < end; q += 1) {
      if (q % REST === REST - 1) yield;
      const o = flood[q]!;
      const c = o % cols;
      for (const j of [c ? o - 1 : -1, c < cols - 1 ? o + 1 : -1, o - cols, o + cols]) {
        if (j < 0 || j >= size || looked[j] || !vis[j]) continue;
        if (kind[j] === 2) photo += 1;
        else if (!doubtful(j)) plain += 1;
        else {
          looked[j] = 1;
          flood[end] = j;
          end += 1;
        }
      }
    }
    if (photo > plain * 1.5) for (const o of flood.subarray(0, end)) kind[o] = 2;
  }
  yield;
  // 太小的不是照片（小图标、一两个字挤成一团）：当成底上的墨。JPEG 压过的彩色气泡，里面一行字也是花的一片，可是格格都露着
  // 底、反差又大
  let any = false;
  const parts = yield* photosOf(kind, cols);
  const tinted = yield* tintedOf(parts, s, vis, sure, kind, paper);
  for (const part of parts) {
    yield;
    let best = 0;
    let lead = 0;
    for (const o of part) {
      for (const j of [o - 1, o + 1, o - cols, o + cols]) {
        if (kind[j] !== 1 || !sure[j]) continue;
        if (!lead) best = paper[j]!;
        lead += alike(paper[j]!, best) ? 1 : -1;
      }
    }
    let bare = 0;
    let sharp = 0;
    const { r0, r1, c0, c1 } = extent(part, cols);
    const low = Math.min(r1 - r0, c1 - c0);
    if (part.length >= PHOTO_MIN && best && low <= 12 && onPanel(part, cols, sure)) {
      for (const o of part) {
        if (Math.min(far(a[o]!, best), far(e[o]!, best)) <= NEAR) bare += 1;
        if (far(a[o]!, e[o]!) > SHARP) sharp += 1;
      }
    }
    if (!best || (part.length >= PHOTO_MIN && !tinted.has(part) && (bare < part.length * 0.6 || sharp < part.length * 0.5))) any = true;
    else {
      for (const o of part) {
        kind[o] = 1;
        paper[o] = best;
      }
    }
  }
  return any;
}

/**
 * 渐变色的大字：没有哪个颜色站得住，会当成照片，一笔一块、每块都不大，糊得又轻，看得出是什么字。和照片分得开的是：里面平平的没有花纹，
 * 整圈都是同一片底、边是清楚的（照片暗到和页面一样的那边不是），外形又不规整（规整的是渐变的图标、头像、卡片）。「1」「0」单看也规整，可是旁边挨着一样高的字
 */
function* tintedOf(parts: readonly Int32Array[], s: Cells, vis: Uint8Array, sure: Uint8Array, kind: Uint8Array, paper: Uint32Array): Generator<void, Set<Int32Array>> {
  const { cols, a, e } = s;
  const out = new Set<Int32Array>();
  const plain: { part: Int32Array; box: Box; neat: boolean }[] = [];
  for (const part of parts) {
    // 一个字再大也没有这么多格（四百多点见方）：整屏的照片不用看
    if (part.length < PHOTO_MIN || part.length > HUGE * 4) continue;
    yield;
    let inner = 0;
    let smooth = 0;
    let rim = 0;
    let base = 0;
    let color = 0;
    let lost = 0;
    let rims = 0;
    let crisp = 0;
    for (const i of part) {
      const c = i % cols;
      const around = [c ? i - 1 : -1, c < cols - 1 ? i + 1 : -1, i - cols, i + cols].filter((j) => j >= 0 && j < kind.length && vis[j]);
      let edge = false;
      for (const j of around) {
        if (kind[j] === 2) continue;
        edge = true;
        rim += 1;
        color ||= paper[j]!;
        if (alike(paper[j]!, color)) base += 1;
      }
      if (around.length < 4) lost += 1;
      if (edge) {
        rims += 1;
        if (Math.max(far(a[i]!, color), far(e[i]!, color)) > PALE) crisp += 1;
      }
      if (edge || around.length < 4) continue;
      inner += 1;
      if (far(a[i]!, e[i]!) <= GENTLE) smooth += 1;
    }
    // 大半圈都在选区边上的，看不出外面是不是底；底也得有认准了的
    if (inner < 4 || smooth < inner * 0.8 || base < rim * 0.95 || crisp < rims * 0.8 || lost > rim * 0.3 || !part.some((i) => sure[i - 1] || sure[i + 1] || sure[i - cols] || sure[i + cols])) continue;
    const { box, neat } = shapeOf({ cells: part, color: 0, even: false, pure: false, box: extent(part, cols), sides: 0, role: 0 }, s, vis, [color]);
    plain.push({ part, box, neat });
  }
  for (const p of plain) if (!p.neat) out.add(p.part);
  // 左右挨着、上下没超出去的跟着算：一样高的字，字里断开的一小块
  for (let grown = out.size > 0; grown; ) {
    grown = false;
    for (const p of plain) {
      if (out.has(p.part)) continue;
      const mate = plain.some(({ part, box }) => {
        const tall = box.r1 - box.r0;
        const over = Math.max(0, box.r0 - p.box.r0) + Math.max(0, p.box.r1 - box.r1);
        return out.has(part) && over <= tall * 0.15 && Math.max(box.c0 - p.box.c1, p.box.c0 - box.c1) < tall;
      });
      if (!mate) continue;
      out.add(p.part);
      grown = true;
    }
  }
  return out;
}

/** 照片有哪几块（上下左右连着的算一块），每块是哪些小格。`which`：3 是图表 */
export function* photosOf(kind: Uint8Array, cols: number, which = 2): Generator<void, Int32Array[]> {
  const size = kind.length;
  const seen = new Uint8Array(size);
  const queue = new Int32Array(size);
  const out: Int32Array[] = [];
  for (let i = 0; i < size; i += 1) {
    if (kind[i] !== which || seen[i]) continue;
    let tail = 1;
    queue[0] = i;
    seen[i] = 1;
    for (let q = 0; q < tail; q += 1) {
      if (q % REST === REST - 1) yield;
      const o = queue[q]!;
      const c = o % cols;
      for (let d = 0; d < 4; d += 1) {
        if ((d === 0 && !c) || (d === 1 && c === cols - 1)) continue;
        const j = d === 0 ? o - 1 : d === 1 ? o + 1 : d === 2 ? o - cols : o + cols;
        if (j < 0 || j >= size || kind[j] !== which || seen[j]) continue;
        seen[j] = 1;
        queue[tail] = j;
        tail += 1;
      }
    }
    out.push(queue.slice(0, tail));
  }
  return out;
}

/** 一块照片的外框：第几行、第几列小格，下、右不含 */
export interface Box {
  r0: number;
  r1: number;
  c0: number;
  c1: number;
}

/** 照片的边是毛的那一边，往外多盖这么多格（`BIG`，照片的一大格）：最外面一圈平均下来就是外面的颜色，看不出边 */
const MELT = 8;

/**
 * 把照片的轮廓收拾整齐。照片暗的地方和深色页面差不多黑（白的地方和白页面差不多白），分不清是照片还是底。照着一格格认出来的
 * 画，边是毛的，压在暗处的时长会另外冒出一团影子；而且边的样子跟着压在上面的字走，等于把字露出去了。
 *
 * 截图里的照片几乎都是矩形、圆角矩形、圆形。所以每一块找出外框，往外还不是页面的接着算照片，配上四个一样大的圆角，整个
 * 补满，宁可多盖一点底。哪一边对不齐（选区里全是照片时，山和天空的交界；抠了图的），那一边就整个盖过去，再多盖一圈化开。返回留在照片里的底（气泡、车牌）
 */
function* tidyPhotos(s: Cells, vis: Uint8Array, patches: readonly Patch[], sure: Uint8Array, paper: Uint32Array, kind: Uint8Array): Generator<void, Box[]> {
  const panels: Box[] = [];
  const { cols, rows } = s;
  const rest = restOf(cols);
  const done = new Uint8Array(kind.length);
  const parts = (yield* photosOf(kind, cols)).filter((p) => p.length >= PHOTO_MIN).sort((p, q) => q.length - p.length);
  for (const part of parts) {
    yield;
    // 一张照片被暗处隔成了几块：大的那块补满时已经盖住了
    if (part.reduce((k, i) => k + done[i]!, 0) > part.length * 0.7) continue;
    yield;
    const box = boxOf(part, s);
    yield;
    const edges = pagesAround(s, kind, box);
    const pages = edges.filter((c) => c);
    const moved = pages.length ? reachOut(s, vis, kind, box, edges) : [0, 0, 0, 0];
    yield;
    let cut = cornersOf(s, vis, paper, kind, box, pages);
    yield;
    const rough = roughOf(part, box, s, moved, isAvatar(box));
    if (rough.some((k) => k >= 0)) {
      // 小的、放在卡片上的是图标，边毛是压缩的噪点，外面就是底，不用化开。三面以上是页面的，是放在页面上的照片，只多盖一行字
      const more = Math.min(box.r1 - box.r0, box.c1 - box.c0) < SMALL / 2 || onPanel(part, cols, sure) ? 0 : pages.length > 2 ? HALO : MELT;
      if (rough[0]! >= 0) box.c0 = Math.max(0, rough[0]! - more);
      if (rough[1]! >= 0) box.c1 = Math.min(cols, rough[1]! + 1 + more);
      if (rough[2]! >= 0) box.r0 = Math.max(0, rough[2]! - more);
      if (rough[3]! >= 0) box.r1 = Math.min(rows, rough[3]! + 1 + more);
      cut = () => false;
    }
    const { r0, r1, c0, c1 } = box;
    const inside = (r: number, c: number) => r >= r0 && r < r1 && c >= c0 && c < c1 && !cut(r, c);
    yield;
    // 伸在框外的一小条（骑在边上的字）还给那一边的页面。外面还有一大块的，是挨着的另一张照片，自己再收拾一遍
    const over = part.filter((i) => !inside(Math.floor(i / cols), i % cols));
    const out = new Uint8Array(over.length ? kind.length : 0);
    for (const i of over) out[i] = 2;
    for (const bit of yield* photosOf(out, cols)) {
      const b = extent(bit, cols);
      if (!pages.length || Math.min(b.r1 - b.r0, b.c1 - b.c0) > 8) {
        if (bit.length < part.length) parts.push(bit);
        continue;
      }
      const page = (b.c1 <= c0 ? edges[0] : b.c0 >= c1 ? edges[1] : b.r1 <= r0 ? edges[2] : b.r0 >= r1 ? edges[3] : 0) || pages[0]!;
      for (const i of bit) {
        kind[i] = 1;
        paper[i] = page;
      }
    }
    yield;
    // 照片里另有规整的一块底（车牌、色块）：连上面的字整块留着。只留认准了的格的话，剩下的就是字的样子。角标、小标签不留
    const kept = patches.filter((p) => p.role === PANEL && Math.min(p.box.r1 - p.box.r0, p.box.c1 - p.box.c0) > 7 && (!nearAny(p.color, pages) || roomy(p.box) || p.cells.length >= 300) && inside((p.box.r0 + p.box.r1) >> 1, (p.box.c0 + p.box.c1) >> 1)).map((p) => p.box);
    panels.push(...kept);
    for (let r = r0; r < r1; r += 1) {
      if (r % rest === 0) yield;
      for (let c = c0; c < c1; c += 1) {
        const i = r * cols + c;
        if (!vis[i] || cut(r, c)) continue;
        done[i] = 1;
        if (kind[i] === 1 && kept.some((b) => r >= b.r0 && r < b.r1 && c >= b.c0 && c < b.c1)) continue;
        kind[i] = 2;
        sure[i] = 0;
      }
    }
  }
  return panels;
}

/** 放在卡片、气泡上的：底是认准了的，边毛只是压缩的噪点、旁边的字 */
function onPanel(part: Int32Array, cols: number, sure: Uint8Array): boolean {
  let panel = 0;
  let page = 0;
  for (const i of part) {
    for (const j of [i - 1, i + 1, i - cols, i + cols]) {
      if (sure[j] === PANEL) panel += 1;
      else if (sure[j] === PAGE) page += 1;
    }
  }
  return panel > page;
}

function extent(cells: Int32Array, cols: number): Box {
  const box = { r0: Infinity, r1: 0, c0: Infinity, c1: 0 };
  for (const i of cells) {
    const c = i % cols;
    const r = (i - c) / cols;
    box.r0 = Math.min(box.r0, r);
    box.r1 = Math.max(box.r1, r + 1);
    box.c0 = Math.min(box.c0, c);
    box.c1 = Math.max(box.c1, c + 1);
  }
  return box;
}

/** 左右上下哪几边是毛的：七成的行（列）对不齐外框。返回照片在那一边最远到第几格，对得齐的是 -1。刚往外挪过的边下面就是页面，不算毛 */
function roughOf(part: Int32Array, box: Box, { cols, rows }: Cells, moved: readonly number[], avatar: boolean): number[] {
  const { r0, r1, c0, c1 } = box;
  const lo = [new Int32Array(rows).fill(cols), new Int32Array(cols).fill(rows)] as const;
  const hi = [new Int32Array(rows).fill(-1), new Int32Array(cols).fill(-1)] as const;
  for (const i of part) {
    const c = i % cols;
    const r = (i - c) / cols;
    lo[0][r] = Math.min(lo[0][r]!, c);
    hi[0][r] = Math.max(hi[0][r]!, c);
    lo[1][c] = Math.min(lo[1][c]!, r);
    hi[1][c] = Math.max(hi[1][c]!, r);
  }
  const all = extent(part, cols);
  // 往外挪过的那几排里本来就没有认出来的照片，不看
  const [top, low, near, end] = [Math.max(r0, all.r0), Math.min(r1, all.r1), Math.max(c0, all.c0), Math.min(c1, all.c1)];
  return ([[lo[0], c0, top, low, all.c0], [hi[0], c1 - 1, top, low, all.c1 - 1], [lo[1], r0, near, end, all.r0], [hi[1], r1 - 1, near, end, all.r1 - 1]] as const).map(([ends, edge, from, to, last], side) => {
    if (moved[side] || avatar) return -1;
    let fits = 0;
    for (let k = from; k < to; k += 1) if (Math.abs(ends[k]! - edge) <= 2) fits += 1;
    return fits < (to - from) * 0.7 ? last : -1;
  });
}

/** 整格一模一样，不是照着旁边认的（见 LOOSE） */
const flat = (s: Cells, i: number) => s.n[i] === 255 && !s.bits[i];
const nearAny = (c: number, list: readonly number[]) => list.some((p) => far(c, p) <= NEAR);

/** 照片暗下去时，一行比一行最多差这么多 */
const FADE = 40;
/** 往里三格和页面差这么多以上，是一条齐边 */
const SHARP = 100;
/** 头像最大多大（小格数） */
const SMALL = 40;
/** 方方的一小块，多半是头像，圆的 */
const isAvatar = ({ r0, r1, c0, c1 }: Box) => Math.max(r1 - r0, c1 - c0) <= Math.min(SMALL, Math.min(r1 - r0, c1 - c0) * 1.25);

/** 外框。头像上下左右会尖下去，占一点点的行也算；别的按矩形算，占到大半的行才算，骑在边上的字就不会撑大它 */
function boxOf(part: Int32Array, { cols, rows }: Cells): Box {
  const across = new Int32Array(rows);
  const down = new Int32Array(cols);
  for (const i of part) {
    const c = i % cols;
    across[(i - c) / cols]! += 1;
    down[c]! += 1;
  }
  const ends = (tally: Int32Array, share: number) => {
    const least = tally.reduce((p, v) => Math.max(p, v), 0) * share;
    return [tally.findIndex((v) => v > least), tally.length - tally.slice().reverse().findIndex((v) => v > least)] as const;
  };
  const frame = (share: number): Box => {
    const [r0, r1] = ends(across, share);
    const [c0, c1] = ends(down, share);
    return { r0, r1, c0, c1 };
  };
  const box = frame(0.12);
  return isAvatar(box) ? box : frame(0.5);
}

/** 外框左、右、上、下外面的页面各是什么颜色（0 = 没有，照片贴着选区的边） */
function pagesAround(s: Cells, kind: Uint8Array, { r0, r1, c0, c1 }: Box): [number, number, number, number] {
  const { cols, rows, a } = s;
  // 从第 `i` 格往外几格以内，头一个清一色的
  const page = (i: number, step: number, room: number) => {
    for (let k = 1, j = i + step; k <= Math.min(room, 6); k += 1, j += step) if (kind[j] === 1 && flat(s, j)) return a[j]!;
    return 0;
  };
  // 隔一行看一次，取最多的
  const common = (at: (k: number) => number, from: number, to: number) => {
    const seen = new Map<number, number>();
    for (let k = from; k < to; k += 2) {
      const c = at(k);
      if (c) seen.set(c, (seen.get(c) ?? 0) + 1);
    }
    let best = 0;
    for (const [c, k] of seen) if (k > (seen.get(best) ?? 0)) best = c;
    return best;
  };
  return [
    common((r) => page(r * cols + c0, -1, c0), r0, r1),
    common((r) => page(r * cols + c1 - 1, 1, cols - c1), r0, r1),
    common((c) => page(r0 * cols + c, -cols, r0), c0, c1),
    common((c) => page((r1 - 1) * cols + c, cols, rows - r1), c0, c1),
  ];
}

/** 四条边各往外挪：外面还不是页面的话，那是照片暗下去的一截。返回左右上下各挪了几格 */
function reachOut(s: Cells, vis: Uint8Array, kind: Uint8Array, box: Box, edges: readonly [number, number, number, number]): [number, number, number, number] {
  const { cols, rows } = s;
  const { r0, r1, c0, c1 } = box;
  const [left, right, top, low] = edges;
  // 页面是什么颜色，看和挪的方向横着的那两边：往下挪时底下可能就是照片自己的黑。那两边都贴着选区的边，就拿别的边的顶上
  const some = edges.find((c) => c) ?? 0;
  const beside = [left || right || some, right || left || some] as const;
  const over = [top || low || some, low || top || some] as const;
  const w = c1 - c0;
  const h = r1 - r0;
  const around = (noisy: boolean): [number, number, number, number] => {
    // 小块的每行只看中间那一半：圆头像越往下越窄，看整行的话两边都是页面。噪点反而是中间多，有噪点的看整行
    const whole = noisy || Math.max(w, h) > SMALL;
    const u = whole ? 0 : w >> 2;
    const v = whole ? 0 : h >> 2;
    const across = { count: w - u * 2, along: 1 };
    const down = { count: h - v * 2, along: cols };
    return [
      darkRun(s, vis, kind, { ...across, first: (r0 - 1) * cols + c0 + u, step: -cols, most: Math.min(r0, h * 2) }, beside, noisy),
      darkRun(s, vis, kind, { ...across, first: r1 * cols + c0 + u, step: cols, most: Math.min(rows - r1, h * 2) }, beside, noisy),
      darkRun(s, vis, kind, { ...down, first: (r0 + v) * cols + c0 - 1, step: -1, most: Math.min(c0, w * 2) }, over, noisy),
      darkRun(s, vis, kind, { ...down, first: (r0 + v) * cols + c1, step: 1, most: Math.min(cols - c1, w * 2) }, over, noisy),
    ];
  };
  // JPEG 压过的截图，页面的颜色也有一两级起伏，照片外面还有一圈噪点：四边都会往外挪。这种要差得多一点才算不是页面
  let more = around(false);
  // 小块（头像）的噪点圈相对更宽：四边头一行都不干净就算
  const noisy = more.every((k) => k > (Math.max(w, h) > SMALL ? 0 : -1));
  if (noisy) more = around(true);
  // 只挪了一两格的不算：没对齐的边、噪点
  const [up, under, back, on] = more.map((k) => (k > (noisy ? HALO : 2) ? k : 0)) as [number, number, number, number];
  box.r0 -= up;
  box.r1 += under;
  box.c0 -= back;
  box.c1 += on;
  return [back, on, up, under];
}

/** 从第 `first` 格起、每行隔 `step`，一行 `count` 格（隔 `along`），最多看 `most` 行 */
interface Rows {
  first: number;
  step: number;
  count: number;
  along: number;
  most: number;
}

/** 一条边往外能挪几行（-1：外面头一行就是干净的页面）：那一行大半不是页面，颜色又和里面那行连得上（照片到页面是一下子变的，照片自己是慢慢暗下去的） */
function darkRun(s: Cells, vis: Uint8Array, kind: Uint8Array, { first, step, count, along, most }: Rows, page: readonly [number, number], noisy: boolean): number {
  const { a, m, n, bits } = s;
  const isPage = (i: number) => {
    const p = a[i]!;
    if (!noisy) return flat(s, i) && (p === page[0] || p === page[1]);
    return n[i]! >= 250 && (bits[i]! > 0 || far(p, page[0]) <= 3 || far(p, page[1]) <= 3);
  };
  /** 第 `k` 行：大半不是页面；三分之二和第 `than` 行颜色差不多；大半和页面颜色差不多 */
  const look = (k: number, than: number) => {
    let seen = 0;
    let own = 0;
    let near = 0;
    let dim = 0;
    for (let q = 0, i = first + k * step; q < count; q += 1, i += along) {
      if (!vis[i]) continue;
      seen += 1;
      if (!isPage(i)) own += 1;
      if (kind[i] === 2 || far(m[i]!, m[i - (k - than) * step]!) <= FADE) near += 1;
      if (far(m[i]!, page[0]) <= FADE || far(m[i]!, page[1]) <= FADE) dim += 1;
    }
    return { own: seen > 0 && own >= seen * 0.5, near: near >= seen * 0.65, dim: dim >= seen * 0.5 };
  };
  // 往里三格还和页面差得远，那是一条齐边（JPEG 压过的彩色气泡），不是照片在暗下去：外面那几行是噪点。头像小，暗得快，不看这个
  if (count > SMALL) {
    let close = 0;
    for (let q = 0, i = first - 3 * step; q < count; q += 1, i += along) if (far(m[i]!, page[0]) <= SHARP || far(m[i]!, page[1]) <= SHARP) close += 1;
    if (close < count * 0.5) return 0;
  }
  let k = 0;
  while (k < most) {
    const { own, near } = look(k, k - 1);
    if (!own) return k || -1;
    if (!near) break;
    k += 1;
  }
  // 照片得已经暗到和页面差不多了。没暗下去就断了的，外面是缝、是别的气泡，不是照片
  if (k >= most || (noisy && k <= HALO) || !look(k - 1, k - 1).dim) return k;
  // 压着一行字（时长、播放数）：再往外不远就是页面、最外面还剩窄窄一条照片、中间只有一行字那么高的话，都算进来
  let end = k;
  let text = k;
  for (; end < most && end < k + 12; end += 1) {
    const { own, near } = look(end, k - 1);
    if (!own) break;
    if (!near) text = end + 1;
  }
  const reached = end < most && end < k + 12;
  return reached && end > text && text - k <= 6 ? end : k;
}

/** 圆角半径挑几种试（小格数）。小块的另外再试一次整个圆的 */
const RADII = [1.5, 2, 2.5, 3, 3.5, 4, 5, 6, 7, 8, 10, 12, 15, 18, 22, 27, 33];

/** 圆角半径 `r` 的角上，从角往里数第 (x, y) 格在不在圆角外面 */
const outside = (r: number, x: number, y: number) => x + 0.5 < r && y + 0.5 < r && (r - x - 0.5) ** 2 + (r - y - 0.5) ** 2 > r * r;

/** 圆角：四个角一样大，挑最对得上的。返回某一格是不是被圆角切掉的。贴着图边、选区边的角是直的 */
function cornersOf(s: Cells, vis: Uint8Array, paper: Uint32Array, kind: Uint8Array, box: Box, pages: readonly number[]): (r: number, c: number) => boolean {
  const { cols, rows, a, m } = s;
  const { r0, r1, c0, c1 } = box;
  const avatar = isAvatar(box);
  const corners = ([[r0, c0, 1, 1], [r0, c1 - 1, 1, -1], [r1 - 1, c0, -1, 1], [r1 - 1, c1 - 1, -1, -1]] as const).filter(([r, c, v, u]) => {
    if (c - u < 0 || c - u >= cols || r - v < 0 || r - v >= rows) return false;
    return vis[(r - v) * cols + c] && vis[r * cols + c - u];
  });
  /** 切掉这一格合不合适：清清楚楚是页面的合适；整格都切掉、颜色又不像页面的不合适；分不清的（暗角、噪点）不算 */
  const score = (R: number, r: number, c: number, x: number, y: number) => {
    const i = r * cols + c;
    if (kind[i] === 1 && flat(s, i) && pages.includes(a[i]!)) return 1;
    // 头像的角上，带噪点的页面也算是页面
    if (avatar && kind[i] === 1 && nearAny(paper[i]!, pages)) return 0.5;
    return outside(R, x + 0.5, y + 0.5) && !nearAny(m[i]!, pages) ? -1 : 0;
  };
  const half = Math.min(c1 - c0, r1 - r0) / 2;
  let radius = 0;
  let best = 0;
  for (const R of [...RADII.filter((v) => v < half), ...(half <= SMALL / 2 ? [half] : [])]) {
    let sum = 0;
    for (const [r, c, v, u] of corners) for (let y = 0; y < R; y += 1) for (let x = 0; x < R; x += 1) if (outside(R, x, y)) sum += score(R, r + v * y, c + u * x, x, y);
    if (sum > best) {
      best = sum;
      radius = R;
    }
  }
  // 每一格都要问一遍，大多数不在角上
  const off = [Math.ceil(r0 + radius), Math.floor(r1 - radius), Math.ceil(c0 + radius), Math.floor(c1 - radius)] as const;
  return (r, c) => {
    if (!radius || (r >= off[0] && r < off[1]) || (c >= off[2] && c < off[3])) return false;
    for (const [y, x, v, u] of corners) {
      const p = (c - x) * u;
      const q = (r - y) * v;
      if (p < radius && q < radius && outside(radius, p, q)) return true;
    }
    return false;
  };
}

/** 一段墨（`CHUNK` 点长）：和底色差多少，三个通道各自加起来。颜色从这里推，不看单独一格 */
interface Part {
  sum: [number, number, number];
  /** 每格各自朝哪个颜色偏，加起来。都朝一边的（一种颜色的字）加起来的长度就是格数 */
  turn: [number, number, number];
  cells: number;
  /** 带色的几格从第几列到第几列 */
  from: number;
  to: number;
}
interface Blob {
  x0: number;
  x1: number;
  y0: number;
  y1: number;
  area: number;
  /** 其中和左边那一格一模一样的：横杠都是，字不是 */
  level: number;
  most: number;
  paper: number;
  parts: Map<number, Part>;
  /** 同一行字压在另一种底上的那一截，墨看得更清楚：字的颜色照它的（见 joined） */
  twin?: Blob;
}

/** 离灰这么远才算带色 */
const TINTED = 70;
const tinted = (c: number) => Math.max(chan(c, 0), chan(c, 1), chan(c, 2)) - Math.min(chan(c, 0), chan(c, 1), chan(c, 2)) > TINTED;

/**
 * 从"和底色差多少"推墨是什么颜色：顺着这个方向，走到最深那一格那么远。一格里盖了多少墨只影响走多远，不影响方向，所以写的是
 * 什么字颜色都一样。Windows 的 ClearType 给黑字左右各描一红一蓝，单看一格是彩色的，一整段加起来正好抵消，还是黑的
 */
function toneOf(paper: number, v: readonly number[], most: number): number {
  const reach = most / Math.max(1e-6, ...v.map(Math.abs));
  return pack(...(v.map((d, k) => Math.max(0, Math.min(255, Math.round(chan(paper, k) + d * reach)))) as [number, number, number]));
}

/** 认字：同一种底上、一行里挨着的墨连成一条 */
function* linesOf(s: Cells, kind: Uint8Array, paper: Uint32Array): Generator<void, Line[]> {
  const { cols, rows, a, e, m, bits } = s;
  const rest = restOf(cols);
  const size = cols * rows;
  // 有墨的几行、和底差多少
  const ink = new Uint8Array(size);
  const deep = new Uint8Array(size);
  /** 紧挨着照片，或者挨着另一种底、墨色就是那种底（圆角、交界处的过渡）：不是字 */
  const border = (i: number, p: number, c: number) => {
    const x = i % cols;
    const y = (i - x) / cols;
    for (let v = Math.max(0, y - 1); v <= Math.min(rows - 1, y + 1); v += 1) {
      for (let u = Math.max(0, x - 1); u <= Math.min(cols - 1, x + 1); u += 1) {
        const j = v * cols + u;
        if (kind[j]! > 1) return true;
        if (kind[j] === 1 && !alike(paper[j]!, p) && between(c, p, paper[j]!)) return true;
      }
    }
    return false;
  };
  for (let i = 0; i < size; i += 1) {
    if (i % REST === 0) yield;
    if (kind[i] !== 1) continue;
    const p = paper[i]!;
    const own = alike(a[i]!, p);
    const rows4 = bits[i]! & 15;
    if (own && !rows4) continue;
    const c = own || far(e[i]!, p) > far(a[i]!, p) ? e[i]! : a[i]!;
    const d = far(c, p);
    if (d < 26 || border(i, p, c)) continue;
    ink[i] = own ? rows4 : 15;
    deep[i] = d;
  }
  yield;
  yield* dropRules(s, ink);
  yield;
  // 一行一行地扫，隔不到两格的连成一段，上下挨着的段算一块
  const runs: number[] = []; // y, x0, x1, 归哪块
  const up: number[] = [];
  const find = (k: number): number => {
    while (up[k] !== k) k = up[k] = up[up[k]!]!;
    return k;
  };
  let prev = 0;
  let prevEnd = 0;
  for (let r = 0; r < rows; r += 1) {
    if (r % rest === rest - 1) yield;
    const base = r * cols;
    for (let k = 0; k < SUB; k += 1) {
      const start = runs.length;
      for (let c = 0; c < cols; ) {
        if (!((ink[base + c]! >> k) & 1)) {
          c += 1;
          continue;
        }
        const x0 = c;
        let end = c;
        const p = paper[base + c]!;
        for (let g = 0, q = c + 1; q < cols && g <= GAP && kind[base + q] === 1 && alike(paper[base + q]!, p); q += 1) {
          if ((ink[base + q]! >> k) & 1) {
            end = q;
            g = 0;
          } else g += 1;
        }
        c = end + 1;
        const id = up.length;
        up.push(id);
        runs.push(r * SUB + k, x0, end + 1, id);
      }
      for (let q = start, o = prev; q < runs.length; q += 4) {
        while (o < prevEnd && runs[o + 2]! <= runs[q + 1]!) o += 4;
        for (let t = o; t < prevEnd && runs[t + 1]! < runs[q + 2]!; t += 4) {
          // 上下写在两种底上的不算一块：各按各的底画
          if (!alike(paper[Math.floor(runs[t]! / SUB) * cols + runs[t + 1]!]!, paper[base + runs[q + 1]!]!)) continue;
          const x = find(runs[t + 3]!);
          const y = find(runs[q + 3]!);
          if (x !== y) up[Math.max(x, y)] = Math.min(x, y);
        }
      }
      prev = start;
      prevEnd = runs.length;
    }
  }
  yield;
  const blobs = new Map<number, Blob>();
  let done = 0;
  for (let q = 0; q < runs.length; q += 4) {
    done += runs[q + 2]! - runs[q + 1]!;
    if (done > REST) {
      done = 0;
      yield;
    }
    const id = find(runs[q + 3]!);
    const row = Math.floor(runs[q]! / SUB) * cols;
    let b = blobs.get(id);
    if (!b) blobs.set(id, (b = { x0: Infinity, x1: 0, y0: Infinity, y1: 0, area: 0, level: 0, most: 0, paper: paper[row + runs[q + 1]!]!, parts: new Map() }));
    for (let c = runs[q + 1]!; c < runs[q + 2]!; c += 1) {
      const i = row + c;
      if (!ink[i]) continue;
      const d = deep[i]!;
      if (d > b.most) b.most = d;
      // 淡底色的小标签（绿底绿字）：底色也算进来的话，字的颜色就看不出来了
      if (d < 60 && b.most >= 60) continue;
      const p = paper[i]!;
      // 正好在两种底的交界上：另一种底也混在里面，看不出墨是什么颜色
      if ([i - 1, i + 1, i - cols, i + cols].some((j) => kind[j] === 1 && !alike(paper[j]!, p))) continue;
      const at = Math.floor(((c + s.left) * UNIT) / CHUNK);
      const v = [0, 1, 2].map((h) => chan(m[i]!, h) - chan(p, h));
      const long = Math.hypot(...v);
      if (!long) continue;
      let part = b.parts.get(at);
      if (!part) b.parts.set(at, (part = { sum: [0, 0, 0], turn: [0, 0, 0], cells: 0, from: Infinity, to: 0 }));
      for (let h = 0; h < 3; h += 1) {
        part.sum[h]! += v[h]!;
        part.turn[h]! += v[h]! / long;
      }
      part.cells += 1;
      if (!tinted(toneOf(p, v, d))) continue;
      part.from = Math.min(part.from, c);
      part.to = Math.max(part.to, c + 1);
    }
  }
  yield;
  // 外框只算墨够深的格：字边上淡淡的一点会跟着写的是什么字变
  for (let q = 0; q < runs.length; q += 4) {
    const b = blobs.get(find(runs[q + 3]!))!;
    const y = runs[q]!;
    const row = Math.floor(y / SUB) * cols;
    for (let c = runs[q + 1]!; c < runs[q + 2]!; c += 1) {
      if (!((ink[row + c]! >> (y % SUB)) & 1)) continue;
      b.area += 1;
      if (c > runs[q + 1]! && far(m[row + c]!, m[row + c - 1]!) <= SAME) b.level += 1;
      if (deep[row + c]! < b.most * 0.4) continue;
      if (c < b.x0) b.x0 = c;
      if (c + 1 > b.x1) b.x1 = c + 1;
      if (y < b.y0) b.y0 = y;
      if (y + 1 > b.y1) b.y1 = y + 1;
    }
  }
  yield;
  const out: Line[] = [];
  for (const b of yield* joined([...blobs.values()])) {
    out.push(lineOf(b, s.left, s.top * UNIT));
    if (out.length % 64 === 0) yield;
  }
  return out;
}

/** 表格线、边框不是字：很细、很长的先擦掉，不然一张表连着框线会粘成一整块 */
function* dropRules(s: Cells, ink: Uint8Array): Generator<void, void> {
  const { cols, rows, n } = s;
  const rest = restOf(cols);
  // 横的：连着十五格以上，上下隔两行（一行 1 点）大多没有墨
  const bit = (r: number, k: number, c: number) => {
    const y = r * SUB + k;
    return y >= 0 && y < rows * SUB ? (ink[Math.floor(y / SUB) * cols + c]! >> (y % SUB)) & 1 : 0;
  };
  const gone: number[] = [];
  for (let r = 0; r < rows; r += 1) {
    if (r % rest === rest - 1) yield;
    for (let k = 0; k < SUB; k += 1) {
      for (let c = 0; c < cols; ) {
        let q = c;
        let thin = 0;
        while (q < cols && (ink[r * cols + q]! >> k) & 1) {
          if (!bit(r, k - 2, q) && !bit(r, k + 2, q)) thin += 1;
          q += 1;
        }
        if (q - c >= 15 && thin >= (q - c) * 0.75) gone.push(r, k, c, q);
        c = Math.max(q, c + 1);
      }
    }
  }
  // 竖的：连着十二格以上，这一格里大半还是底，左右大多没有墨
  for (let c = 0; c < cols; c += 1) {
    if (c % 16 === 0) yield;
    for (let r = 0; r < rows; ) {
      let q = r;
      let thin = 0;
      while (q < rows && ink[q * cols + c] === 15 && n[q * cols + c]! >= 100) {
        if (!(c && ink[q * cols + c - 1]) && !(c < cols - 1 && ink[q * cols + c + 1])) thin += 1;
        q += 1;
      }
      if (q - r >= 12 && thin >= (q - r) * 0.6) for (let k = r; k < q; k += 1) ink[k * cols + c] = 0;
      r = Math.max(q, r + 1);
    }
  }
  for (let g = 0; g < gone.length; g += 4) for (let c = gone[g + 2]!; c < gone[g + 3]!; c += 1) ink[gone[g]! * cols + c]! &= ~(1 << gone[g + 1]!);
}

/** 一大片里挑挨得着的：按位置分格子放好，不用两两都比。满屏带底色的数字格子，一带有好几千块 */
class Nearby<T extends Pick<Blob, 'x0' | 'x1' | 'y0' | 'y1'>> {
  /** 一格多宽（小格）、多高（点） */
  private static readonly SIZE = [16, 64] as const;
  private spots = new Map<number, T[]>();

  constructor(list: readonly T[]) {
    for (const b of list) this.each(b, 0, 0, (at) => {
      const spot = this.spots.get(at);
      if (spot) spot.push(b);
      else this.spots.set(at, [b]);
    });
  }

  private each(b: Pick<Blob, 'x0' | 'x1' | 'y0' | 'y1'>, wide: number, tall: number, visit: (at: number) => void) {
    const [w, h] = Nearby.SIZE;
    for (let v = Math.floor((b.y0 - tall) / h); v <= Math.floor((b.y1 + tall) / h); v += 1) for (let u = Math.floor((b.x0 - wide) / w); u <= Math.floor((b.x1 + wide) / w); u += 1) visit(v * 65536 + u);
  }

  /** `b` 四周左右 `wide`、上下 `tall` 以内的，会有重复、也有远一点的 */
  around(b: Pick<Blob, 'x0' | 'x1' | 'y0' | 'y1'>, wide: number, tall: number): T[] {
    const out: T[] = [];
    this.each(b, wide, tall, (at) => {
      for (const o of this.spots.get(at) ?? []) out.push(o);
    });
    return out;
  }
}

/** 骑在几种底上、本来是同一行字的几块。外框是合起来的 */
interface Group {
  x0: number;
  x1: number;
  y0: number;
  y1: number;
  members: Blob[];
  /** 不止一种底 */
  mixed: boolean;
}

/** 一行字骑在两种底上，断成了几块：各画各的底、各的颜色，位置、长短照合起来的算。只看自己那一半的话，断口在哪跟着字走 */
function* bridged(list: readonly Blob[]): Generator<void, void> {
  let groups = list.map((b): Group => ({ x0: b.x0, x1: b.x1, y0: b.y0, y1: b.y1, members: [b], mixed: false }));
  let work = 0;
  const same = (p: Group, q: Group) => !p.mixed && !q.mixed && alike(p.members[0]!.paper, q.members[0]!.paper);
  const meets = (p: Group, q: Group) => {
    const across = Math.min(p.x1, q.x1) - Math.max(p.x0, q.x0);
    const down = Math.min(p.y1, q.y1) - Math.max(p.y0, q.y0);
    const w = Math.min(p.x1 - p.x0, q.x1 - q.x0);
    const h = Math.min(p.y1 - p.y0, q.y1 - q.y0);
    // 一两格宽的是圆角、边框的零头。两行字之间也只隔几点：只有矮矮的半行字才许隔开一格
    return w >= 3 && ((across >= w * 0.5 && down >= (h <= 8 ? -4 : -2)) || (across >= -2 && down >= h * 0.3));
  };
  // 挨得着的一次全归到一起，外框变大了再看一遍，直到不变
  for (let changed = true; changed; ) {
    changed = false;
    const to = new Map<Group, Group>();
    const find = (g: Group): Group => {
      let k = g;
      for (let up = to.get(k); up; up = to.get(k)) k = up;
      if (k !== g) to.set(g, k);
      return k;
    };
    const near = new Nearby(groups);
    yield;
    for (const g of groups) {
      for (const o of near.around(g, 2, 4)) {
        if ((work += 1) % REST === 0) yield;
        if (o === g || same(g, o) || !meets(g, o)) continue;
        const [p, q] = [find(g), find(o)];
        if (p !== q) to.set(q, p);
      }
    }
    for (const g of groups) {
      const p = find(g);
      if (p === g) continue;
      changed = true;
      p.x0 = Math.min(p.x0, g.x0);
      p.x1 = Math.max(p.x1, g.x1);
      p.y0 = Math.min(p.y0, g.y0);
      p.y1 = Math.max(p.y1, g.y1);
      p.mixed ||= !same(p, g);
      for (const b of g.members) p.members.push(b);
    }
    groups = groups.filter((g) => !to.has(g));
    yield;
  }
  const clear = (b: Blob) => [...b.parts.values()].reduce((sum, p) => sum + p.cells, 0);
  for (const { x0, x1, y0, y1, members } of groups) {
    if (members.length < 2) continue;
    // 墨看得最清楚的那一块；和它同一种底的，看另一种底上最清楚的
    const list = members.map((b) => ({ b, seen: clear(b) })).sort((p, q) => q.seen - p.seen);
    if ((work += list.length) % REST < list.length) yield;
    const best = list[0]!;
    const second = list.find(({ b }) => !alike(b.paper, best.b.paper));
    for (const { b, seen } of list) {
      const twin = alike(b.paper, best.b.paper) ? second : best;
      if (twin && twin.seen > seen) b.twin = twin.b;
      Object.assign(b, { x0, x1, y0, y1 });
    }
  }
}

/** 竖着的条码：上下一条条横杠，每条从头到尾一个样，两头对得齐齐的。隔这么远（点）以内算同一个 */
const RUNGS = 20;
function rungs(o: Blob, b: Blob, gap: number): boolean {
  if (gap > Math.max(RUNGS, Math.min(o.y1 - o.y0, b.y1 - b.y0) * 4) || Math.abs(o.x0 - b.x0) > 1 || Math.abs(o.x1 - b.x1) > 1) return false;
  return [o, b].every((v) => v.x1 - v.x0 >= 8 && v.level >= v.area * 0.8);
}

/** 去掉剩下的线头、边框，同一行上挨得近的并成一条 */
function* joined(blobs: Blob[]): Generator<void, Blob[]> {
  let list = blobs.filter((b) => {
    const w = (b.x1 - b.x0) * UNIT;
    const h = b.y1 - b.y0;
    // 1–3 点大的碎点（小数点、JPEG 的噪点）不要：有没有、在哪，全看旁边写的是什么字
    // 全在两种底的交界上的一小点，是圆角、噪点
    if (!b.parts.size && w <= UNIT * 3) return false;
    return !(h <= 3 && w <= UNIT * 2) && !(h <= 2 && w > 12) && !(w <= UNIT && h > 20) && !(h > 24 && w > 24 && b.area / ((b.x1 - b.x0) * h) < 0.1);
  });
  let work = 0;
  for (let changed = true; changed; ) {
    yield;
    changed = false;
    list.sort((p, q) => p.y0 - q.y0 || p.x0 - q.x0);
    const out: Blob[] = [];
    // 按从上到下排好了：底边比这一块的顶边还高的，后面的也都碰不着
    let first = 0;
    let tall = 0;
    for (const b of list) {
      while (first < out.length && out[first]!.y0 + tall + Math.max(RUNGS, (b.y1 - b.y0) * 4) < b.y0) first += 1;
      let hit: Blob | null = null;
      for (let k = first; k < out.length && !hit; k += 1) {
        if ((work += 1) % (REST * 4) === 0) yield;
        const o = out[k]!;
        const h = Math.max(o.y1 - o.y0, b.y1 - b.y0);
        const low = Math.min(o.y1 - o.y0, b.y1 - b.y0);
        const over = Math.min(o.y1, b.y1) - Math.max(o.y0, b.y0);
        const gap = Math.max(b.x0 - o.x1, o.x0 - b.x1) * UNIT;
        // 上下紧挨着的两大块是同一个二维码：字的两行之间总有空
        const stacked = over > -2 && h > 40 && -gap >= Math.min(o.x1 - o.x0, b.x1 - b.x0) * UNIT * 0.5;
        if ((stacked || over >= low * 0.3) && gap < (low * 3 < h ? Math.max(8, low * 1.1) : h * 1.1) && alike(o.paper, b.paper)) hit = o;
        else if (over < 0 && alike(o.paper, b.paper) && rungs(o, b, -over)) hit = o;
      }
      if (!hit) {
        out.push(b);
        tall = Math.max(tall, b.y1 - b.y0);
        continue;
      }
      changed = true;
      hit.x0 = Math.min(hit.x0, b.x0);
      hit.x1 = Math.max(hit.x1, b.x1);
      hit.y0 = Math.min(hit.y0, b.y0);
      hit.y1 = Math.max(hit.y1, b.y1);
      tall = Math.max(tall, hit.y1 - hit.y0);
      hit.area += b.area;
      hit.level += b.level;
      hit.most = Math.max(hit.most, b.most);
      for (const [at, p] of b.parts) hit.parts.set(at, merged(hit.parts.get(at), p));
    }
    list = out;
  }
  yield;
  yield* bridged(list);
  yield;
  // 贴着一行字、又矮又淡的几点，是那行字的噪点：去掉
  const near = new Nearby(list);
  yield;
  const crumb = (b: Blob) =>
    b.y1 - b.y0 <= 4 &&
    near.around(b, 2, 8).some((o) => b.most <= o.most * 0.4 && b.x0 <= o.x1 + 2 && o.x0 <= b.x1 + 2 && b.y0 <= o.y1 + 8 && o.y0 <= b.y1 + 8 && alike(o.paper, b.paper));
  return list.filter((b) => !crumb(b));
}

function merged(a: Part | undefined, b: Part): Part {
  if (!a) return b;
  const add = (p: readonly number[], q: readonly number[]) => p.map((v, k) => v + q[k]!) as [number, number, number];
  return { sum: add(a.sum, b.sum), turn: add(a.turn, b.turn), cells: a.cells + b.cells, from: Math.min(a.from, b.from), to: Math.max(a.to, b.to) };
}

/** 宽不超过高的这么多倍算孤零零的一小块（一个表情、一个字、小图标），再宽就是一串字 */
const ROUND = 1.6;
/** 一种颜色的字，每格都朝一个方向偏；表情、小图标几种颜色混着 */
const PURE = 0.93;

/**
 * 一行字每一段什么颜色（第 `k0`–`k1` 段）。没有墨的段跟着左边的，行首的跟着头一段有墨的。
 *
 * 只有连着一串、只有一种颜色的才留色（链接、标红的数字）。孤零零的一小块（表情、小图标）、几种颜色混着的一律用灰：表情统共就
 * 那么几十个，颜色一露就猜得出是哪个
 */
function tonesOf(b: Blob, k0: number, k1: number): Ink[] {
  const h = (b.y1 - b.y0) / UNIT;
  const hued = new Set<number>();
  for (let k = k0; k <= k1; ) {
    let end = k;
    let run: Part | undefined;
    for (; end <= k1; end += 1) {
      const p = b.parts.get(end);
      // 照整行最深的墨看，不照这一段的：这一段可能只碰到字的一点淡边，看着像灰的
      if (!p || !tinted(toneOf(b.paper, p.sum, b.most))) break;
      run = merged(run, p);
    }
    if (run && run.to - run.from > Math.max(h * ROUND, DOT / UNIT - 1) && Math.hypot(...run.turn) >= run.cells * PURE) for (let q = k; q < end; q += 1) hued.add(q);
    k = Math.max(end, k + 1);
  }
  // 灰的都用一种：比底深还是浅，看没有色的那些墨
  let light = 0;
  for (const [k, p] of b.parts) if (!hued.has(k)) light += p.sum[0] + p.sum[1] + p.sum[2];
  const grey: Ink = { color: toneOf(b.paper, light > 0 ? [1, 1, 1] : [-1, -1, -1], b.most), hue: false };
  const of = (k: number): Ink | undefined => {
    const p = b.parts.get(k);
    if (!p) return undefined;
    return hued.has(k) ? { color: toneOf(b.paper, p.sum, b.most), hue: true } : grey;
  };
  const all = Array.from({ length: k1 - k0 + 1 }, (_, i) => of(k0 + i));
  let last = all.find((c) => c) ?? grey;
  return all.map((c) => (last = c ?? last));
}

/** 孤零零的一小块最多多大（点），再大的照一行字算 */
const DOT = 28;
/** 都画成这么大的一团 */
const DOT_WIDE = 24;
const DOT_TALL = 20;

/** 孤零零的一小块：大小、浓淡都一样，只留个大概的位置。表情高一点矮一点、深一点浅一点，都能把候选去掉一大半 */
function dotOf(b: Blob, left: number, down: number): Line {
  const from = (left + b.x0) * UNIT;
  const to = (left + b.x1) * UNIT;
  const x0 = Math.floor((from + to) / 2 / DOT_WIDE) * DOT_WIDE;
  let light = 0;
  for (const p of b.parts.values()) light += p.sum[0] + p.sum[1] + p.sum[2];
  return {
    x0,
    x1: x0 + DOT_WIDE,
    y: Math.round((down + (b.y0 + b.y1) / 2) / 8) * 8,
    h: DOT_TALL,
    tones: [{ color: toneOf(b.paper, light > 0 ? [1, 1, 1] : [-1, -1, -1], 110), hue: false }],
    inks: [],
    paper: b.paper,
    room: DOT + 8,
    reach: [x0 - DOT_WIDE, x0 + DOT_WIDE * 2],
    raw: [from, down + b.y0, to, down + b.y1],
  };
}

/** 一块墨 → 一个长条：位置、高矮、两头全部取整。`left`（小格）、`down`（点）：这一截从整张图的哪里开始 */
function lineOf(b: Blob, left: number, down: number): Line {
  const from = (left + b.x0) * UNIT;
  const to = (left + b.x1) * UNIT;
  const h = b.y1 - b.y0;
  if (to - from <= DOT && h <= DOT && to - from <= h * ROUND) return dotOf(b, left, down);
  const grade = HEIGHTS.find((g) => h <= g[0]);
  const H = grade ? grade[1] : 140 * 1.6 ** Math.ceil(Math.log(h / 205) / Math.log(1.6));
  const q = Math.max(4, Math.round(H * 0.25));
  // 两头也取整，右边更粗：手机号里 1 比别的数字窄，几位数一换长短就变
  const near = Math.max(16, H * 0.8);
  const wide = Math.max(24, H * 1.4);
  const x0 = Math.floor((from + 2) / near + 0.35) * near;
  const x1 = Math.max(x0 + near, Math.ceil((to - 2) / wide - 0.35) * wide);
  return {
    x0,
    x1,
    y: Math.round((down + (b.y0 + b.y1) / 2) / q) * q,
    h: H,
    tones: tonesOf(b.twin ?? b, Math.floor(x0 / CHUNK), Math.floor((x1 - 1) / CHUNK)),
    inks: [],
    paper: b.paper,
    room: Math.max(grade ? grade[0] : H * 1.5, h) + q,
    reach: [Math.min(x0, Math.floor((from - 4) / near) * near), Math.max(x1, Math.ceil((to + 4) / wide) * wide)],
    raw: [from, down + b.y0, to, down + b.y1],
  };
}

/** 字的颜色：浓淡分三档，带色的只留色相（二十四种） */
function inkOf({ color: c, hue: colorful }: Ink, paper: number): number {
  const v = [0, 1, 2].map((k) => chan(c, k) - chan(paper, k));
  const most = Math.max(...v.map(Math.abs));
  const level = most > 150 ? 0.82 : most > 75 ? 0.48 : 0.25;
  const [r, g, b] = [chan(c, 0), chan(c, 1), chan(c, 2)];
  const hi = Math.max(r, g, b);
  const lo = Math.min(r, g, b);
  const up = v[0]! + v[1]! + v[2]! > 0;
  if (colorful && hi > lo) {
    const raw = hi === r ? (g - b) / (hi - lo) : hi === g ? 2 + (b - r) / (hi - lo) : 4 + (r - g) / (hi - lo);
    const hue = (Math.round((raw + 6) * 4) / 4) % 6;
    const f = (k: number) => {
      const t = (k + hue * 2) % 12;
      return Math.round(255 * ((up ? 0.62 : 0.5) - (up ? 0.33 : 0.38) * Math.max(-1, Math.min(t - 3, 9 - t, 1))));
    };
    return pack(f(0), f(8), f(4));
  }
  const to = up ? 255 : 16;
  return pack(...([0, 1, 2].map((k) => Math.round(chan(paper, k) + (to - chan(paper, k)) * level)) as [number, number, number]));
}
