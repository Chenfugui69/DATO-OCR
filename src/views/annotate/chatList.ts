// 会话列表：等距的一列头像，每个旁边上下两行字。只看取好的点（chatGrid 的 Grid），位置都是取点坐标。
import { area, bottom, contains, intersect, right, union, type Rect } from '@/views/capture/geometry';
import { grow } from '@/views/capture/multiFrames';

import { centerOf, contrast, inkSpan, median, overlap, rowInk, SLICE, tone, type Grid, type Source } from './chatGrid';

type TextRow = Rect & { strength: number };
/** `hidden`：滚到顶栏底下，名字被挡住了 */
export type Contact = { avatar: Rect; name?: Rect; preview?: Rect; inList?: boolean; hidden?: boolean };

/** 在头像旁按行找字。只看与头像相接的一段，遇到空白列就停，避开右侧时间和下一栏。 */
function rowsBeside(data: Uint32Array, w: number, a: Rect, unit: number, dir: 1 | -1): TextRow[] {
  const rows: TextRow[] = [];
  const edge = dir > 0 ? right(a) : a.x - 1;
  const start = edge + dir * Math.max(1, Math.round(2 * unit));
  if (start < 0 || start >= w) return rows;
  const end = Math.min(data.length / w, bottom(a) + Math.round(14 * unit));
  for (let y = Math.max(0, a.y - 1); y < end; y++) {
    const bg = data[y * w + start]!;
    let first = -1, last = -1, strength = 0;
    for (let i = 1; i < 240 * unit; i++) {
      const x = start + dir * i;
      if (x < 0 || x >= w || (first < 0 ? i > 36 * unit : i - last > 10 * unit)) break;
      const diff = contrast(data[y * w + x]!, bg);
      if (diff < 36) continue;
      if (first < 0) first = i;
      last = i;
      strength = Math.max(strength, diff);
    }
    if (first < 0) continue;
    const x = start + dir * (dir > 0 ? first : last);
    const width = last - first + 1;
    const prev = rows.at(-1);
    if (prev && y <= bottom(prev) + Math.round(2 * unit)) {
      const x1 = Math.max(right(prev), x + width);
      prev.x = Math.min(prev.x, x);
      prev.width = x1 - prev.x;
      prev.height = y - prev.y + 1;
      prev.strength = Math.max(prev.strength, strength);
    } else {
      rows.push({ x, y, width, height: 1, strength });
    }
  }
  return rows.filter((r) => r.width >= 5 * unit && r.height >= 5 * unit && r.height <= 25 * unit);
}

/**
 * 会话列表和无明显底色的消息没有可跟踪的气泡。沿颜色边缘找近似方形的头像外轮廓，
 * 再要求它旁边有文字。复用气泡扫描的采样缓冲区，不另读屏幕或启动识字。
 */
export function* contacts(g: Grid, edges: Uint8Array, queue: Uint32Array): Generator<void, { found: Contact[]; squares: Rect[]; partial: Rect[] }> {
  const { data, w, h, unit } = g;
  const found: Contact[] = [], squares: Rect[] = [], partial: Rect[] = [];
  for (let i = 0; i < data.length; i++) {
    if (i % SLICE === SLICE - 1) yield;
    const c = data[i]!, x = i % w, y = (i - x) / w;
    // 白底头像与浅灰色列表可能只差几个色阶。挡在前面的窗口，它的边（还带着阴影）不算，不然被它切掉一半的头像会和整条边连成一片
    edges[i] = Number(((x > 0 && contrast(c, data[i - 1]!) > 5 && !g.hidden(x - 1, y)) || (y > 0 && contrast(c, data[i - w]!) > 5 && !g.hidden(x, y - 1))) && !g.hidden(x, y));
  }
  for (let pos = 0, work = 0; pos < edges.length; pos++) {
    if (++work >= SLICE) {
      work = 0;
      yield;
    }
    if (!edges[pos]) continue;
    let x0 = w, y0 = h, x1 = 0, y1 = 0, n = 1;
    edges[pos] = 0;
    queue[0] = pos;
    for (let i = 0; i < n; i++) {
      const p = queue[i]!, x = p % w, y = Math.floor(p / w);
      x0 = Math.min(x0, x);
      y0 = Math.min(y0, y);
      x1 = Math.max(x1, x);
      y1 = Math.max(y1, y);
      for (let j = Math.max(0, y - 1); j <= Math.min(h - 1, y + 1); j++) {
        for (let k = Math.max(0, x - 1); k <= Math.min(w - 1, x + 1); k++) {
          const q = j * w + k;
          if (!edges[q]) continue;
          edges[q] = 0;
          queue[n++] = q;
        }
      }
    }
    work += n * 4;
    const width = x1 - x0, height = y1 - y0, side = Math.max(width, height);
    // 选区的边、挡在前面的窗口正好从头像中间切过去：一个方向还是头像那么长，另一个方向贴着边
    const mx = (x0 + x1) >> 1, my = (y0 + y1) >> 1;
    const across = (y0 === 0 || y1 === h - 1 || g.hidden(mx, y0 - 1) || g.hidden(mx, y1 + 1)) && width >= 28 * unit && width <= 48 * unit && height >= 4 * unit && height < width;
    const along = (x0 === 0 || x1 === w - 1 || g.hidden(x0 - 1, my) || g.hidden(x1 + 1, my)) && height >= 28 * unit && height <= 48 * unit && width >= 6 * unit && width < height;
    if (across !== along && n >= side) {
      const part = { x: x0, y: y0, width: width + Number(x1 === w - 1), height: height + Number(y1 === h - 1) };
      partial.push(part);
      // 被别的窗口挡得只剩这一个头像，没有别的好对：旁边还有字就算
      if (across && y0 > 0 && y1 < h - 1 && rowsBeside(data, w, part, unit, 1).some((r) => r.y < bottom(part))) found.push({ avatar: part });
    }
    // 已经遮住头像和昵称的截图，两块同色遮罩常连成一个倒 L；未读角标压在头像右上角，
    // 又几乎挨着名字，也会把三样连成一片。头像的左半边总是完整的，按它量边长，
    // 下半段仍有方形右边界的才给列表做行距校验，不把单个长条当作头像或气泡。
    let half: Rect | null = null;
    if (height >= Math.max(6, 25 * unit) && height <= 74 * unit && width >= 0.8 * height && width <= 9 * height && y0 > 0 && y1 < h - 1) {
      let top = h, end = 0;
      const reach = x0 + Math.min(height * 0.5, 22 * unit);
      for (let i = 0; i < n; i++) {
        const p = queue[i]!;
        if (p % w > reach) continue;
        top = Math.min(top, Math.floor(p / w));
        end = Math.max(end, Math.floor(p / w));
      }
      const tall = end - top;
      if (tall >= Math.max(6, 25 * unit) && tall <= 62 * unit && (width > tall || height > tall)) {
        // 只多出一个角标的，外轮廓还是差不多方的，不用再看右边界（圆头像的右下方本来就没有）
        let edge = width <= tall * 1.3 && height <= tall * 1.3 ? tall : 0;
        for (let y = top + Math.ceil(tall * 0.56); y < end; y++) {
          const i = y * w + x0 + tall;
          if (contrast(data[i - 2]!, data[i + 1]!) > 5) edge++;
        }
        if (edge >= 0.28 * tall && x0 + tall < w) half = { x: x0, y: top, width: tall, height: tall };
      }
    }
    if (half) squares.push(half);
    if (side < 25 * unit || side > 62 * unit || Math.min(width, height) < side * 0.8 || n < 2 * side) continue;
    const avatar = half ?? { x: x0, y: y0, width, height };
    if (!half && width >= 6 && y0 > 0 && y1 < h - 1) squares.push(avatar);
    const [top, lower] = rowsBeside(data, w, avatar, unit, 1);
    if (!top || top.y >= bottom(avatar)) {
      const [row] = rowsBeside(data, w, avatar, unit, -1);
      if (row && row.y < bottom(avatar)) found.push({ avatar });
      continue;
    }
    // 只有头像上沿的短行与下一行有间隔、字号或颜色有区别，才是会话名。
    // 普通单条消息、同色等高的两行正文都不能据此判成名字。
    const paired = lower && top.y - y0 <= 8 * unit && bottom(top) - y0 <= 23 * unit &&
      lower.y - bottom(top) >= 3 * unit && lower.y - y0 <= 39 * unit && Math.abs(top.x - lower.x) <= 18 * unit &&
      (Math.abs(top.strength - lower.strength) >= 32 || top.height + 3 * unit <= lower.height);
    found.push(paired ? { avatar, name: top, preview: lower } : { avatar });
  }
  return { found, squares, partial };
}

interface ListOptions {
  /** 在这几列之间找一条从上到下贯穿的竖线，都是取点坐标 */
  seam: (x0: number, x1: number, y0: number, y1: number) => number | null;
  /** 知道是聊天窗口，或者画面里有聊天气泡：版面对得上就算，不再要求看见分界线或绿色选中行 */
  trusted: boolean;
  /** 至少几个等距的头像才算一个列表 */
  least: 1 | 2 | 3;
  /** 按整个窗口量出来的分栏线在第几列。列表拖得特别宽时，从头像往右找不到那么远 */
  pane: number | null;
}

export interface ChatList {
  rows: Contact[];
  zones: { name: Rect; preview: Rect }[];
  title: Rect | null;
  /** 分界线在第几列，没找到是 null */
  edge: number | null;
  /** 头像边长，和头像左边留白处的那一列（量文字时拿它当底色） */
  side: number;
  background: number;
  /** 名字和摘要的分界比头像正中间低几个点（负的是偏上） */
  gap: number;
}

/**
 * 同一列头像里最像等距排列的一组。缺几个（浅色头像、群头像的角标）时隔着一两行也能算出行距；
 * 取点取整的误差逐行累积，用最远的两个反复校正。
 */
function evenlySpaced(column: Rect[], d: number, need: number, fewest: number, most: number): { pitch: number; anchors: Rect[] } | null {
  const cy = (r: Rect) => centerOf(r).y;
  let best: { pitch: number; anchors: Rect[] } | null = null, top = 0;
  for (let i = 0; i < column.length; i++) {
    for (let j = i + 1; j < Math.min(column.length, i + 4); j++) {
      const from = cy(column[i]!), distance = cy(column[j]!) - from;
      for (let k = 1; k <= 3; k++) {
        let pitch = distance / k;
        if (pitch < fewest * d || pitch > most * d) continue;
        const index = (a: Rect) => Math.round((cy(a) - from) / pitch);
        let anchors: Rect[] = [];
        for (let round = 0; round < 3; round++) {
          anchors = column.filter((a) => Math.abs(cy(a) - from - index(a) * pitch) <= d * 0.18);
          const a = anchors[0], b = anchors.at(-1);
          if (!a || !b || index(a) === index(b)) break;
          pitch = (cy(b) - cy(a)) / (index(b) - index(a));
        }
        // 行高的三分之二、一半也能套上隔行的几个头像，可中间那几个就对不上了
        const y0 = Math.min(...anchors.map(cy)), y1 = Math.max(...anchors.map(cy));
        if (anchors.length < column.filter((a) => cy(a) >= y0 && cy(a) <= y1).length * 0.7) continue;
        // 只有两个头像时隔几行都说得通，取最常见的行距。空着的行越少越像：行距的一半也能把每一个都套上
        const score = anchors.length - Math.abs(pitch / d - 1.6) * 0.5 - (Math.round((y1 - y0) / pitch) + 1 - anchors.length) * 0.3;
        if (anchors.length >= need && score > top) {
          top = score;
          best = { pitch, anchors };
        }
      }
    }
  }
  return best;
}

/**
 * 「折叠置顶聊天」那一条窄条把列表隔成上下两截：行距一样，起点错开。认准一截以后，在它两头按同样的行距再找一截。
 * 从上到下排好，认准的那一截也在里面
 */
function sections(column: Rect[], d: number, pitch: number, anchors: Rect[]): Rect[][] {
  const cy = (r: Rect) => centerOf(r).y;
  const out = [anchors];
  for (const dir of [-1, 1]) {
    const end = cy(dir < 0 ? anchors[0]! : anchors.at(-1)!);
    const beyond = column.filter((a) => (cy(a) - end) * dir > 1.1 * d);
    let best: Rect[] = [];
    for (const from of beyond) {
      const group = beyond.filter((a) => {
        const n = (cy(a) - cy(from)) / pitch;
        return Math.abs(n - Math.round(n)) * pitch <= d * 0.18;
      });
      if (group.length > best.length) best = group;
    }
    // 隔得太远的是别的窗口、桌面图标
    if (best.length && Math.min(...best.map((a) => Math.abs(cy(a) - end))) <= pitch * 3.5) out.push(best);
  }
  return out.sort((a, b) => a[0]!.y - b[0]!.y);
}

/** 两个方块之间底色换过又换回来：各在各的卡片里（连着几个红包、转账、名片），不是一列会话。一条细分隔线不算 */
function inCards({ data, w, unit }: Grid, anchors: Rect[], background: number): boolean {
  let apart = 0;
  for (let i = 1; i < anchors.length; i++) {
    const y0 = Math.round(centerOf(anchors[i - 1]!).y), y1 = Math.round(centerOf(anchors[i]!).y);
    const a = data[y0 * w + background]!, b = data[y1 * w + background]!;
    let run = 0, longest = 0;
    for (let y = y0; y < y1; y++) {
      const c = data[y * w + background]!;
      run = contrast(c, a) > 3 && contrast(c, b) > 3 ? run + 1 : 0;
      longest = Math.max(longest, run);
    }
    if (longest >= Math.max(2, Math.round(5 * unit))) apart++;
  }
  return apart * 2 > anchors.length - 1;
}

/** 每个方块左边同高的地方都还有一个，高低差也一样：左边那一列才是头像，这一列是名片、文件上的图 */
function besideHeads(anchors: Rect[], squares: Rect[], d: number, unit: number): boolean {
  const shifts = anchors.flatMap((a) => {
    const head = squares.find((s) => right(s) <= a.x && a.x - right(s) < 1.5 * d && Math.abs(centerOf(s).y - centerOf(a).y) < 0.8 * d);
    return head ? [centerOf(head).y - centerOf(a).y] : [];
  });
  return shifts.length >= anchors.length * 0.75 && shifts.filter((s) => Math.abs(s - median(shifts)) <= Math.max(1.5, 2 * unit)).length >= anchors.length * 0.75;
}

/**
 * 几行文字在哪个高度上都是空的：相对头像正中间几个点。正中间空着就取最靠近正中间的；
 * 正中间有字的是三行（名字加两行摘要），分界在上面那条空的，不能取摘要两行之间的
 */
function blankRow(g: Grid, anchors: Rect[], x0: number, x1: number, background: number, d: number): number | null {
  let best: number | null = null, distance = Infinity;
  for (let o = -Math.round(d * 0.35); o <= Math.round(d * 0.16); o++) {
    const inked = anchors.map((a) => rowInk(g, Math.round(centerOf(a).y) + o, x0, x1, background));
    const off = Math.abs(o - 0.4);
    if (median(inked) <= 0.02 && off < distance && (o <= d * 0.06 || off <= d * 0.1)) {
      best = o;
      distance = off;
    }
  }
  return best;
}

// 会话列表选中时，昵称和预览常常同色同高，昵称还可能只有一个字或表情。
// 用等距方块确定行距，再逐行核对上下两行和面板分隔线。缺了一两个头像的
// 轮廓（未读数、浅色图案、底部截断）也能沿用同一列的位置，不用把正文当名字猜。
export function* conversationLists(g: Grid, squares: Rect[], boxes: Rect[], opts: ListOptions): Generator<void, ChatList[]> {
  const { data, w, h, unit } = g;
  const lists: ChatList[] = [];
  // 看过、不算列表的那几列不用每个方块再来一遍
  const tried = new Set<Rect>();
  const taken = (a: Rect) => tried.has(a) || lists.some((l) => l.rows.some((r) => contains(r.avatar, centerOf(a))));
  const cy = (r: Rect) => centerOf(r).y;
  for (const [i, head] of squares.entries()) {
    // 满屏图标的页面上有上千个方块，每个都要和别的比一遍
    if (i % 32 === 31) yield;
    // 分栏线右边是对话区
    if (opts.pane != null && head.x >= opts.pane) continue;
    // 头像是正方的。文件图标、封面多半宽一些
    if (taken(head) || Math.max(head.width, head.height) > Math.min(head.width, head.height) * 1.15) continue;
    const size = (a: Rect) => Math.min(a.width, a.height);
    const near = squares.filter((a) => Math.abs(a.x - head.x) <= size(head) * 0.12 && size(a) >= size(head) * 0.8 && a.width <= size(head) * 1.4 && a.height <= size(head) * 1.4 && !taken(a));
    // 边长按这一列里最常见的算：碰上浅色头像，轮廓可能只连出一部分
    const d = median(near.map(size));
    // 未读角标只往右上角多出一块，左边和下边仍是头像自己的
    const column = near
      .filter((a) => size(a) >= d * 0.88)
      .map((a) => (a.width > d * 1.12 || a.height > d * 1.12 ? { x: a.x, y: bottom(a) - d, width: d, height: d } : a))
      .sort((a, b) => a.y - b.y).slice(0, 80);
    if (!column.some((a) => overlap(a, head) > 0.6)) continue;
    // 不知道是不是聊天软件时收紧一点：信息流里一条条动态也是头像加两行字，只是隔得更开
    const [fewest, most] = opts.least === 1 ? [1.15, 2.45] : [1.3, 2.1], spaced = evenlySpaced(column, d, Math.max(2, opts.least), fewest!, most!);
    if (!spaced && opts.least > 1) continue;
    if (spaced) for (const a of near) tried.add(a);
    const anchors = spaced?.anchors ?? [column.find((a) => overlap(a, head) > 0.6)!];
    const spacing = spaced?.pitch ?? 1.6 * d;
    const first = anchors[0]!, last = anchors.at(-1)!;
    const left = Math.round(head.x + 1.1 * d);
    // 会话名右侧常有时间。先找贯穿多行的分隔线，避免把右边聊天区也扫进来。列表能拖到头像的十几倍宽
    const limit = Math.min(w, Math.round(head.x + 14 * d));
    let divider = Math.round(head.x + 3 * d);
    if (anchors.length >= 3) {
      const usual = Math.min(w, Math.round(head.x + 10 * d));
      for (; divider < usual; divider++) {
        let edges = 0;
        const top = Math.floor(cy(first)), end = Math.ceil(cy(last));
        for (let y = top; y < end; y++) {
          const pos = y * w + divider;
          if (contrast(data[pos]!, data[pos - 1]!) > 6) edges++;
        }
        if (edges >= (end - top) * 0.75) break;
      }
      // 两栏底色常常几乎一样，只隔一条 1 点宽的线，隔两点取一个有一半机会踩不到，会错过它找到右边卡片的边上去。
      // 按原始像素再看一遍，左边要是还有一条就用左边的
      divider = opts.seam(head.x + 3 * d, divider, cy(first), cy(last)) ?? (divider < usual ? divider : limit);
      // 再往右就进了对话区，图片、气泡的边也有几行高：只认从顶上一直到底的
      if (divider >= limit) divider = opts.seam(usual, limit, 0, h - 1) ?? limit;
    } else {
      // 只有一两行时，头像旁边几十点高的竖线到处都有。真正的分栏线从窗口顶上一直到底
      divider = opts.seam(head.x + 3 * d, limit, 0, h - 1) ?? limit;
    }
    const wide = opts.pane != null && opts.pane > head.x + 3 * d && opts.pane < (divider < limit ? divider : head.x + 18 * d);
    if (wide) divider = opts.pane!;
    const bounded = wide || divider < limit;
    // 选区正好截到列表右边为止：右边没有别的东西，也按有分界处理。头像要靠着选区左边（中间最多隔一条导航栏），
    // 不然聊天区最右边的文件图标加上旁边的头像，也会当成一行
    const split = bounded || (w < head.x + 14 * d && head.x <= 2.4 * d);
    if (anchors.length < 3 && !split) continue;
    // 只有一两行、又有分界线时不看这一条：列表左边那条导航栏上，自己的头像和第一行差不多高
    if ((anchors.length > 2 || !bounded) && besideHeads(anchors, squares, d, unit)) continue;
    // 按列汇总笔画，汉字中间有空白、前面有表情时也覆盖整个词。
    const label = (x0: number, x1: number, y0: number, y1: number, threshold: number, bg = x0, fullRow = false): Rect | undefined => {
      let xMin = w, xMax = -1, yMin = h, yMax = -1;
      for (let x = x0 + 1; x < Math.min(w, x1); x++) {
        if (!fullRow && (xMax < 0 ? x - x0 > d * 0.55 : x - xMax > d * 0.35)) break;
        for (let y = Math.max(0, Math.round(y0)); y < Math.min(h, Math.round(y1)); y++) {
          if (contrast(data[y * w + x]!, data[y * w + bg]!) < threshold) continue;
          xMin = Math.min(xMin, x);
          xMax = x;
          yMin = Math.min(yMin, y);
          yMax = Math.max(yMax, y);
        }
      }
      if (xMax - xMin + 1 < d * 0.08 || yMax < yMin) return;
      return { x: xMin, y: yMin, width: xMax - xMin + 1, height: yMax - yMin + 1 };
    };
    const background = head.x > 0.15 * d ? head.x - Math.round(0.12 * d) : left;
    if (inCards(g, anchors, background)) continue;
    // 名字和摘要之间空着一条，每一行都在同一个高度。微信在头像正中间；「信息」的摘要有两行，要偏上。
    // 一条空的都没有，连成一片的是图片，或者一个字的气泡旁边那列头像
    const reach = Math.min(divider, Math.round(left + 3 * d));
    /** 这一行的文字区没被别的窗口挡住。像不像列表只看这样的几行，被挡住的沿用认出来的行距 */
    const clear = (y: number) => [-0.4, 0.4].every((o) => [left, reach].every((x) => !g.hidden(x, Math.round(y + o * d))));
    const open = anchors.filter((a) => clear(cy(a))), judged = open.length ? open : anchors;
    const gap = blankRow(g, judged, left, reach, background, d);
    if (gap == null) continue;
    // 两行之间也是空的。图片、长消息会一直伸到下一行去
    const between = judged.map((a) => rowInk(g, Math.round(cy(a) + spacing / 2), left, reach, background));
    if (median(between) > 0.3) continue;
    /** 按行距推出来的位置上真的有一个头像：看得见的那几行，左右两边留白、中间有内容 */
    const seen = (box: Rect): Rect | null => {
      const beside = Math.min(w - 1, Math.round(right(box) + Math.max(1, 0.06 * d)));
      let from = -1, best: Rect | null = null, ink = 0;
      for (let y = Math.floor(box.y); y <= Math.ceil(bottom(box)); y++) {
        const bg = data[Math.min(h - 1, y) * w + background]!;
        let hits = 0;
        if (y < h && y < bottom(box) && contrast(data[y * w + beside]!, bg) <= 6) {
          for (let x = Math.floor(box.x); x < right(box); x++) if (contrast(data[y * w + x]!, bg) > 5) hits++;
        }
        if (hits >= box.width * 0.6) {
          if (from < 0) from = y;
          ink += hits;
          continue;
        }
        if (from >= 0 && y - from > (best?.height ?? 0)) best = { x: box.x, y: from, width: box.width, height: y - from };
        from = -1;
      }
      return best && best.height >= Math.max(2, Math.min(4 * unit, box.height * 0.6)) && ink > 0 ? best : null;
    };
    const list: Contact[] = [], centers: number[] = [];
    const textLeft: number[] = [];
    /** 没有贴着头像轮廓时，名字和摘要的第一个字要和别的行对齐，免得把搜索框补成一行 */
    const lined = (r: Rect | undefined) => !!r && textLeft.length > 0 && r.x > left + 1 && r.height < d * 0.48 && Math.abs(r.x - median(textLeft)) <= Math.max(2, 3 * unit);
    /**
     * `group` 是 `y` 所在的那一截。推出来的位置有几成把握：'inside' 前后都有认准了的行，看得见一样东西就算；
     * 'near' 在两截之间，起点可能是另一截的，头像要看得见大半个；不写就是往外推的。
     * 头像被别的窗口挡住的，只看旁边露着的字，不用和别的行对齐
     */
    const read = (y: number, known: Rect | undefined, group: Rect[], sure?: 'inside' | 'near'): Contact | null => {
      const box = known ?? intersect({ x: head.x, y: Math.round(y - d / 2), width: d, height: d }, { x: 0, y: 0, width: w, height: h });
      if (!box) return null;
      const blocked = !known && g.hidden(Math.round(head.x + d / 2), Math.min(h - 1, Math.max(0, Math.round(y))));
      let name = label(left, divider, y - 0.5 * d, y + gap, 10, background, blocked && split);
      // 文件名、网址和表情后可能留有空白。确定分栏后扫到列表右边缘，避免留下半行。
      const preview = label(left, divider, y + gap + 0.08 * d, y + 0.54 * d, 22, background, split);
      if (known) {
        for (const r of [name, preview]) if (r) textLeft.push(r.x);
        // 浅色头像的轮廓可能只连出一部分，补到和别的一样大
        const whole = { x: head.x, y: Math.round(y - d / 2), width: d, height: d };
        return { avatar: intersect(union(known, whole), { x: 0, y: 0, width: w, height: h })!, name, preview, inList: true };
      }
      const visible = seen(box);
      if (sure === 'near' && (visible?.height ?? 0) < d * 0.8) return null;
      // 最底下一行只露出名字时，摘要还在下面，看名字就够了
      const below = y + d * 0.3 > h;
      const shown = name || preview;
      if (!visible && !(blocked ? sure === 'inside' || shown : sure === 'inside' ? shown : lined(name) && (below || lined(preview)))) return null;
      // 滚到顶栏底下的一行：头像只露下半截，名字也被挡住了，那个位置上的字是搜索框里的
      const cut = sure !== 'inside' && y < cy(group[0]!) && visible && visible.height < d * 0.6 ? visible : null;
      const hidden = !!cut && cut.y > box.y + 1 && (!name || centerOf(name).y < cut.y);
      if (hidden) name = undefined;
      // 推出来的位置可能差一个点，四边各放宽一点
      return { avatar: cut ?? intersect(grow(box, 1), { x: 0, y: 0, width: w, height: h })!, name, preview, inList: true, hidden };
    };
    const push = (y: number, row: Contact | null) => {
      if (!row) return;
      list.push(row);
      centers.push(y);
    };
    const groups = spaced ? sections(column, d, spacing, anchors) : [anchors];
    // 中间推出来的位置上看不见头像的有几行。浅色头像会有几行；和认准了的差不多一样多，就是把一条消息的高度当成了两三行
    let unseen = 0;
    for (const pass of [true, false]) {
      for (const group of groups) {
        const top = cy(group[0]!), count = Math.round((cy(group.at(-1)!) - top) / spacing);
        for (let i = 0; i <= count; i++) {
          const y = top + i * spacing, a = group.find((r) => Math.abs(cy(r) - y) < d / 4);
          // 先看认准了的行，再拿它们的文字左边去核对推出来的行
          if (!!a === pass) push(a ? cy(a) : y, read(a ? cy(a) : y, a, group, 'inside'));
          if (!pass && !a && !g.hidden(Math.round(head.x + d / 2), Math.round(y)) && !seen({ x: head.x, y: Math.round(y - d / 2), width: d, height: d })) unseen++;
        }
      }
    }
    if (unseen >= Math.max(2, anchors.length - 1)) continue;
    const colorAt = (y: number) => data[Math.min(h - 1, Math.max(0, Math.round(y))) * w + background]!;
    /** 一截里多数行的底色：置顶的几行常垫着一层灰，选中的那一行不算数 */
    const colorOf = (group: Rect[]) => median(group.map((a) => colorAt(cy(a))));
    /**
     * 往外推到底色变了的地方：窄条那一头还有会话，头像的轮廓却没看出来（只置顶了一个，头像又和底色差不多）。
     * 只能靠字：挪到名字和摘要的高低跟认准了的几行一样为止，挪不到就还在原来的位置
     */
    const offsetOf = (pick: (r: Contact) => Rect | undefined) => median(list.flatMap((r, i) => { const t = pick(r); return t ? [centerOf(t).y - centers[i]!] : []; }));
    const nameAt = offsetOf((r) => r.name), previewAt = offsetOf((r) => r.preview);
    const slide = (y: number, dir: number): number => {
      let best = y, error = Math.max(2, 3 * unit);
      for (let o = Math.round(14 * unit); o <= 42 * unit; o++) {
        const q = y + dir * o;
        const name = label(left, divider, q - 0.5 * d, q + gap, 10, background), preview = label(left, divider, q + gap + 0.08 * d, q + 0.54 * d, 22, background);
        if (!name || !preview || !lined(name) || !lined(preview)) continue;
        const off = Math.abs(centerOf(name).y - q - nameAt) + Math.abs(centerOf(preview).y - q - previewAt);
        if (off < error) {
          best = q;
          error = off;
        }
      }
      return best;
    };
    for (const [n, group] of groups.entries()) for (const dir of [-1, 1]) {
      // 往另一截那边推，推到它跟前为止。两截底色不一样时，看底色就知道这一行是谁的
      const other = groups[n + dir], mine = colorOf(group), told = !!other && contrast(mine, colorOf(other)) > 3;
      // 没认出来的、只看见半截头像的：更远的一行也认出来了，它们就是真的一行，放宽了再看一遍
      const doubtful: number[] = [];
      // 浅色头像配纯表情的名字可能整行都看不出来，隔一行再试一次
      for (let y = cy(dir < 0 ? group[0]! : group.at(-1)!) + dir * spacing, missed = 0, slid = false; missed < 2; y += dir * spacing) {
        if (y < -d / 2 || y > h + d / 2 || (other && centers.some((c) => Math.abs(c - y) < spacing * 0.9))) break;
        if (!other && !slid && contrast(colorAt(y), mine) > 3) {
          y = slide(y, dir);
          slid = true;
        }
        const own = told && [-0.4, 0, 0.4].every((o) => contrast(colorAt(y + o * d), mine) <= 3);
        const row = read(y, undefined, group, own ? 'inside' : other ? 'near' : undefined);
        missed = row ? 0 : missed + 1;
        for (const q of row ? doubtful.splice(0) : []) {
          const again = read(q, undefined, group, 'inside'), i = centers.indexOf(q);
          if (i >= 0 && again) list[i] = again;
          else if (i < 0) push(q, again);
        }
        push(y, row);
        if (!row || row.hidden || row.avatar.height < d * 0.8) doubtful.push(y);
      }
    }
    if (list.filter((r) => r.name && r.preview).length < (anchors.length < 3 ? 1 : 2)) continue;
    if (!split && !opts.trusted && !list.some((r) => tone(data[Math.max(0, Math.round(r.avatar.y)) * w + left]!) === 1)) continue;
    // 群里连着几条一行长的消息，头像也等距，旁边也是「昵称 + 正文」。正文垫着气泡：底色和两边只差一点点，字和底色差得多
    const boxed = anchors.filter((a) => {
      const p = { x: left + d * 0.5, y: cy(a) + d * 0.3 };
      return boxes.some((b) => contains(b, p) && !contains(b, centerOf(a)));
    }).length;
    if (boxed > anchors.length * 0.25) continue;
    const tint = (x: number, y: number) => {
      const c = x >= 0 && x < w ? contrast(data[y * w + x]!, data[y * w + background]!) : 0;
      return Number(c > 3 && c <= 45);
    };
    const tinted = list.filter((r, i) => r.preview && clear(centers[i]!)).map(({ preview }) => {
      const r = preview!, inner = new Map<number, number>();
      let beside = 0;
      for (let y = r.y; y < bottom(r); y++) {
        // 只数同一个颜色的：气泡底色是平的，深色主题里很细的灰字也淡，但深浅不一
        for (let x = r.x; x < right(r); x++) if (tint(x, y)) inner.set(data[y * w + x]!, (inner.get(data[y * w + x]!) ?? 0) + 1);
        beside += tint(r.x - 2, y) + tint(right(r) + 1, y);
      }
      // 气泡颜色深的话，量到的左右边就是气泡自己的边，要看里面
      return Math.max(Math.max(0, ...inner.values()) / area(r), beside / r.height / 2);
    });
    if (tinted.length && median(tinted) > 0.4) continue;
    // 单看每一行：名字和摘要上下连着的不是两行字
    const solid = list.flatMap((r, i) => {
      if (!r.name || !r.preview || !clear(centers[i]!)) return [];
      const x0 = Math.min(r.name.x, r.preview.x), x1 = Math.max(right(r.name), right(r.preview));
      return [Math.min(...[0, 1, 2].map((n) => rowInk(g, Math.round(centers[i]! + gap + n * 1.5 * unit), x0 - 1, x1, background)))];
    });
    if (solid.length && median(solid) > 0.25) continue;
    // 列表里的名字左边对齐。图标网格、错开的卡片对不齐
    const starts = list.flatMap((r, i) => (r.name && clear(centers[i]!) ? [r.name.x] : []));
    if (starts.length > 2 && starts.filter((x) => Math.abs(x - median(starts)) <= Math.max(3, 5 * unit)).length < starts.length * 0.6) continue;
    for (const { name, preview } of list) {
      if (name) {
        // 稀疏笔画（如“一”）或表情可能只有中间落在采样点上。左右略补，不向下盖住预览。
        const end = Math.min(divider, right(name) + Math.min(6, Math.ceil(d * 0.35)));
        name.x = left;
        name.width = end - name.x;
      }
      if (preview) {
        // 细标点和省略号容易落在采样间隙。行尾贴近分栏时多盖一字，仍不过界。
        const pad = Math.ceil(d * (divider - right(preview) < d ? 0.5 : 0.18));
        const end = Math.min(divider - 1, right(preview) + pad);
        preview.x = left;
        preview.width = end - left;
      }
    }
    // 没找到分界线时，列表最多也就六个头像宽，不能把右边聊天区的字也算进来
    const end = split ? divider : Math.min(limit, Math.round(head.x + 6.5 * d));
    const zones = centers.map((y) => ({
      name: { x: left, y: Math.round(y - spacing / 2), width: end - left, height: Math.round(spacing / 2) + gap },
      preview: { x: left, y: Math.round(y) + gap, width: end - left, height: Math.round(spacing / 2) - gap },
    }));
    lists.push({ rows: list, zones, title: null, edge: bounded ? divider : null, side: d, background, gap });
    // 新版微信的会话标题位于系统标题栏下方，与左侧的搜索框平齐。
    // 同时要求搜索框、面板边界和靠左的短标题，不能把裁剪后的第一条消息当成标题。
    const center = Math.min(...centers) - spacing * 0.87;
    if (!bounded || center < 0 || !label(head.x, left + d, center - d / 3, center + d / 3, 28)) continue;
    const title = label(divider + Math.round(d * 0.1), divider + 9 * d, center - d * 0.42, center + d * 0.42, 28);
    if (title && title.height < d * 0.65) lists.at(-1)!.title = { ...title, width: Math.min(w - title.x, title.width + Math.ceil(d * 0.18)) };
  }
  // 会话列表只在分界线左边。右边的是对话区：连着几张卡片也像一列「图加两行字」
  const edge = Math.min(...lists.flatMap((l) => l.edge ?? []));
  // 导航栏上自己的头像和右边第一个会话差不多高，会把那一行的字当成它的：它的文字区里还有一列头像
  const nested = (l: ChatList) => lists.some((o) => o.rows.length > l.rows.length && o.background > l.background && o.background < right(l.zones[0]!.name));
  return lists.filter((l) => l.background < edge && !nested(l));
}

/** 一次读几行。整列一起读，5K 屏上有一百多万个点，会占住界面几十毫秒；一行读一次，编辑窗口里每次都要等显卡 */
const ROWS = 6;

/**
 * 列表认准以后，把整列原样读一遍，重新量每一行的名字和摘要。隔两点取一个时，
 * 「丁一」「J」「。」这样笔画少的名字和省略号常常整个踩空，长名字的首尾也会少一截
 */
export function* refine(source: Source, g: Grid, list: ChatList, scale: number): Generator<void, void> {
  const { clip, step } = g;
  const zone = list.zones.flatMap((z) => [z.name, z.preview]).reduce(union);
  const x0 = Math.max(0, list.background), y0 = Math.max(0, zone.y);
  const whole = intersect({
    x: clip.x + x0 * step, y: clip.y + y0 * step,
    width: (right(zone) - x0) * step, height: (bottom(zone) - y0) * step,
  }, clip);
  if (!whole) return;
  const d = list.side * step, left = zone.x * step + clip.x - whole.x, w = whole.width;
  const order = list.zones.map((z, i) => ({ i, y: z.preview.y * step + clip.y })).sort((a, b) => a.y - b.y);
  for (let n = 0; n < order.length; n += ROWS) {
    const part = order.slice(n, n + ROWS), top = Math.floor(part[0]!.y - list.gap * step - d), end = Math.ceil(part.at(-1)!.y - list.gap * step + d + scale);
    const box = intersect({ ...whole, y: top, height: end - top }, whole);
    if (!box) continue;
    const data = source.pixels(box, 1);
    if (data.length >= w * box.height) for (const { i } of part) again(list.rows[i]!, i, box, data);
    yield;
  }
  function again(row: Contact, i: number, box: Rect, data: Uint32Array) {
    const z = list.zones[i]!, middle = z.preview.y * step + clip.y - box.y, center = middle - list.gap * step;
    const reach = Math.min(d * 0.62, (z.name.height - list.gap) * step - scale);
    const read = (top: number, end: number, gap: number, old: Rect | undefined, least: number): Rect | undefined => {
      const y = Math.max(0, Math.round(top));
      const span = inkSpan(data, w, { x: left, y, width: w - left - step, height: Math.min(box.height, Math.round(end)) - y }, 1, gap, d * 0.6, least);
      // 一两个像素的一点是压缩噪点，或者下一行伸上来的笔画
      if (!span || span.height < 0.8 * scale || span.width < 1.5 * scale) return old;
      const r = { x: (span.x + box.x - clip.x) / step, y: (span.y + box.y - clip.y) / step, width: span.width / step, height: span.height / step };
      return old ? union(old, r) : { ...r, x: zone.x, width: right(r) - zone.x };
    };
    // 被顶栏挡住的名字已经去掉了，不要再从搜索框里找回来
    if (!row.hidden) row.name = read(center - reach, middle + scale, d * 0.35, row.name, 24);
    row.preview = read(middle + 1.5 * scale, center + reach, list.edge == null ? d * 0.35 : w, row.preview, 24);
  }
}
