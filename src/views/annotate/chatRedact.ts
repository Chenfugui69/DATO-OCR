// 截图时用现成的窗口快照，图片编辑器和关闭了窗口检测的截图则看气泡。
// 只处理选区里的原始像素，提示不启动 OCR。所有位置都是当前屏幕 / 图片的物理像素。
import type { SessionInfo } from '@/lib/types';
import { area, bottom, contains, intersect, right, union, type Rect } from '@/views/capture/geometry';
import { grow, maskPieces } from '@/views/capture/multiFrames';

import type { PixelSource } from './pixels';
import { redactKindsOf, type TextBlock } from './redact';

export interface ChatLayout {
  /** 看得见的客户端和顶部标题栏。标题栏按原窗口定位，不能拿选区上沿代替。 */
  clients: Rect[];
  headers: Rect[];
  avatars: Rect[];
  nicknames: Rect[];
  /** 会话列表第二行的文字、附件名等，与对话区正文分别开关。 */
  previews: Rect[];
  messages: Rect[];
  /** 只靠像素已经能定位的全部聊天块。OCR 失败时仍按实际勾选项取子集。 */
  patches: Rect[];
  /** 框在聊天窗口的一块纯色留白上时，不提示。 */
  hint: boolean;
}

type Snapshot = Pick<SessionInfo, 'monitor' | 'windows'>;
type Source = Pick<PixelSource, 'pixels' | 'width' | 'height'>;

// Windows 是进程文件名，macOS 是应用名。网页标题里写了「微信」不能算。
const CLIENT = /^(?:weixin|wechat|微信|微信电脑版|wxwork|wecom|企业微信|qq|qqnt|tim|telegram(?: desktop)?|whatsapp|feishu|飞书|lark|dingtalk|钉钉)(?:\.exe)?$/i;

/** 顶层窗口按从上到下的顺序排列。扣掉挡住聊天窗口的其它应用，包括部分遮挡、跨屏和负坐标。 */
function chatWindows(clip: Rect, session: Snapshot, scale: number) {
  const { x, y } = session.monitor.bounds;
  const covers: Rect[] = [];
  const clients: Rect[] = [], headers: Rect[] = [], stackedHeaders: Rect[] = [];
  for (const win of session.windows) {
    const bounds = { ...win.bounds, x: win.bounds.x - x, y: win.bounds.y - y };
    const r = intersect(clip, bounds);
    if (!r) continue;
    if (CLIENT.test(win.appName)) {
      const visible = maskPieces(covers, r).filter((p) => p.width >= 12 && p.height >= 8);
      clients.push(...visible);
      // 宽窗口左侧通常是搜索框，右上角是窗口按钮。独立会话窗口没有搜索栏。
      const wide = bounds.width >= 650 * scale;
      const left = Math.round((wide ? 180 : 6) * scale);
      // Windows 新版微信把会话名放在系统按钮下一排，顶部选区可能只截到这排，根本没有列表。
      const stacked = wide && /^(?:weixin|微信|微信电脑版)(?:\.exe)?$/i.test(win.appName);
      const header = {
        x: bounds.x + left, y: bounds.y + Math.round(4 * scale),
        width: bounds.width - left - Math.round(36 * scale), height: Math.round((stacked ? 72 : 44) * scale),
      };
      for (const part of visible) {
        const band = intersect(header, part);
        if (band) headers.push(band);
        if (band && stacked) stackedHeaders.push(band);
      }
    }
    if (area(r) === area(clip)) break;
    covers.push(r);
  }
  return { clients, headers, stackedHeaders };
}

export function visibleChats(clip: Rect, session: Snapshot): Rect[] {
  return chatWindows(clip, session, session.monitor.scaleFactor).clients;
}

// 微信浅色 / 深色的发送气泡为绿色。白底窗口收到的气泡也可能是浅灰色。
function tone(c: number): number {
  const r = c & 255, g = (c >>> 8) & 255, b = (c >>> 16) & 255;
  if (g >= 100 && g - r >= 36 && g - b >= 22 && r >= 32) return 1;
  const lo = Math.min(r, g, b), hi = Math.max(r, g, b);
  if (hi - lo > 9) return 0;
  return lo >= 222 ? 2 : lo >= 35 && hi <= 88 ? 3 : 0;
}

const contrast = (a: number, b: number) =>
  Math.max(Math.abs((a & 255) - (b & 255)), Math.abs(((a >>> 8) & 255) - ((b >>> 8) & 255)), Math.abs(((a >>> 16) & 255) - ((b >>> 16) & 255)));

const centerOf = (r: Rect) => ({ x: r.x + r.width / 2, y: r.y + r.height / 2 });

const aligned = (a: Rect, b: Rect, scale: number) =>
  Math.abs(a.x - b.x) <= 5 * scale && Math.abs(a.width - b.width) <= 6 * scale &&
  Math.abs(a.y - b.y) >= a.height && Math.abs(a.y - b.y) <= 110 * scale;

/** 遮挡边缘会把同一行字所在的可见区域切成几块，不能只保留中心点所在的那一块。 */
function visibleParts(rect: Rect, clients: Rect[]): Rect[] {
  const parts = clients.map((client) => intersect(rect, client)).filter((part): part is Rect => !!part);
  return parts.reduce((sum, part) => sum + area(part), 0) === area(rect) ? [rect] : parts;
}

type Bubble = { rect: Rect; sent: boolean; avatar: Rect | null; nickname: Rect | null };

function looksLikeAvatar(candidate: Bubble, owner: Bubble): boolean {
  const overlap = owner.avatar && intersect(candidate.rect, owner.avatar);
  return !!overlap && area(overlap) >= area(candidate.rect) * 0.65;
}

/**
 * 头像与气泡的间距、边长都不是常数，群聊昵称还会把气泡往下推一行。
 * 在气泡旁的小条带里找有内容、周围留空的方块。用积分图数前景点，试不同大小时无需反复读图。
 * 坐标以采样点为单位，候选框先裁到图内，头像只截到一部分也能盖住。
 */
function avatarBox(data: Uint32Array, w: number, edge: number, top: number, sent: boolean, unit: number): Rect | null {
  const h = data.length / w;
  const radius = Math.max(1, Math.round(4 * unit));
  const min = Math.max(3, Math.floor(24 * unit)), max = Math.ceil(60 * unit);
  const gap = Math.ceil(20 * unit), above = Math.ceil(30 * unit), below = Math.ceil(8 * unit);
  const x0 = sent ? edge : Math.max(0, edge - gap - max - radius);
  const x1 = sent ? Math.min(w, edge + gap + max + radius) : edge;
  const y0 = Math.max(0, top - above - radius), y1 = Math.min(h, top + below + max + radius);
  if (x1 - x0 < min / 2) return null;

  // 取气泡旁边几处留白的中位数，避免把上方的昵称或气泡尖角当成背景色。
  const column = sent ? edge + radius - 1 : edge - radius;
  const bg = [0, 5, 10, 17, 23].map((d) => data[Math.min(h - 1, top + Math.round(d * unit)) * w + column]!).sort((a, b) => a - b)[2]!;
  const stride = x1 - x0 + 1;
  const sum = new Uint32Array(stride * (y1 - y0 + 1));
  for (let y = y0; y < y1; y++) {
    let row = 0;
    for (let x = x0; x < x1; x++) {
      // 白底头像和浅灰聊天背景只差约 10 个色阶，只数深色前景会丢掉头像的四周。
      const c = data[y * w + x]!, delta = contrast(c, bg);
      if (delta > 18 || (delta > 5 && tone(c) === 2)) row++;
      const i = (y - y0 + 1) * stride + x - x0 + 1;
      sum[i] = row + sum[i - stride]!;
    }
  }
  const count = (l: number, t: number, r: number, b: number) => {
    const a = (t - y0) * stride - x0, z = (b - y0) * stride - x0;
    return sum[z + r]! - sum[z + l]! - sum[a + r]! + sum[a + l]!;
  };
  let best = 0;
  let avatar: Rect | null = null;
  for (let side = min; side <= max; side++) {
    for (let d = 1; d <= gap; d++) {
      const l = sent ? edge + d : Math.max(x0, edge - d - side);
      const r = sent ? Math.min(x1, l + side) : edge - d;
      if (r - l < side / 2) break;
      for (let y = top - above; y <= top + below; y++) {
        const t = Math.max(y0, y), b = Math.min(y1, y + side);
        if (b - t < side / 2) continue;
        const size = (r - l) * (b - t);
        const inside = count(l, t, r, b);
        if (inside < size * 0.36) continue;
        const left = Math.max(x0, l - radius), right = Math.min(x1, r + radius);
        const up = Math.max(y0, t - radius), down = Math.min(y1, b + radius);
        const surround = (count(left, up, right, down) - inside) / Math.max(1, (right - left) * (down - up) - size);
        // 相邻的侧栏或下一条消息不应把框带偏。优先包住整个头像，再扣掉多余的空白。
        const score = inside - size * (0.27 + surround);
        if (score > best) {
          best = score;
          avatar = { x: l, y: t, width: r - l, height: b - t };
        }
      }
    }
  }
  return avatar;
}

/** 群聊的头像比气泡高出一行。只沿这一行寻找贴着气泡边缘的短标签，不按消息字数猜昵称。 */
function nicknameBox(data: Uint32Array, w: number, avatar: Rect, left: number, end: number, top: number, sent: boolean, unit: number): Rect | null {
  if (top - avatar.y < 10 * unit) return null;
  const gap = sent ? (end + avatar.x) / 2 : (right(avatar) + left) / 2;
  const bg = data[(top - 1) * w + Math.floor(gap)]!;
  const tolerance = Math.ceil(10 * unit);
  const scan = (reverse: boolean) => {
    const edge = reverse ? end - 1 : left;
    let first = -1, last = -1, y0 = top, y1 = 0;
    for (let i = 0; i < 240 * unit; i++) {
      const x = reverse ? edge - i : edge + i;
      if (x < 0 || x >= w || i - Math.max(0, last) > tolerance) break;
      for (let y = avatar.y; y < top; y++) {
        if (contrast(data[y * w + x]!, bg) <= 20) continue;
        if (first < 0) first = i;
        last = i;
        y0 = Math.min(y0, y);
        y1 = Math.max(y1, y + 1);
      }
    }
    const height = y1 - y0, width = last - first + 1;
    if (first < 0 || width < 4 * unit || height < 4 * unit || height > 22 * unit || top - y1 > tolerance) return null;
    return { x: reverse ? edge - last : edge + first, y: y0, width, height };
  };
  // 部分客户端发出的消息也会显示左对齐昵称。
  return scan(sent) ?? (sent ? scan(false) : null);
}

type TextRow = Rect & { strength: number };
type Contact = { avatar: Rect; name?: Rect; preview?: Rect; inList?: boolean };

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
function contacts(data: Uint32Array, w: number, unit: number, edges: Uint8Array, queue: Uint32Array) {
  const h = data.length / w;
  const found: Contact[] = [], squares: Rect[] = [];
  for (let i = 0; i < data.length; i++) {
    const c = data[i]!;
    // 白底头像与浅灰色列表可能只差几个色阶。
    edges[i] = Number((i % w > 0 && contrast(c, data[i - 1]!) > 5) || (i >= w && contrast(c, data[i - w]!) > 5));
  }
  for (let pos = 0; pos < edges.length; pos++) {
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
    const width = x1 - x0, height = y1 - y0, side = Math.max(width, height);
    // 已经遮住头像和昵称的截图，两块同色遮罩常连成一个倒 L。只把下半段仍有
    // 方形右边界的部分给列表做行距校验，不把单个长条当作头像或气泡。
    if (height >= Math.max(6, 25 * unit) && height <= 62 * unit && width > 1.25 * height && width <= 5 * height) {
      let edge = 0;
      for (let y = y0 + Math.ceil(height * 0.56); y < y1; y++) {
        const i = y * w + x0 + height;
        if (contrast(data[i - 2]!, data[i + 1]!) > 5) edge++;
      }
      if (edge >= 0.28 * height) squares.push({ x: x0, y: y0, width: height, height });
    }
    if (side < 25 * unit || side > 62 * unit || Math.min(width, height) < side * 0.8 || n < 2 * side) continue;
    const avatar = { x: x0, y: y0, width, height };
    if (width >= 6 && y0 > 0 && y1 < h - 1) squares.push(avatar);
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
  const { rows, titles } = conversationLists(data, w, squares);
  return { rows: [...rows, ...found.filter((a) => !rows.some((r) => contains(r.avatar, centerOf(a.avatar))))], titles };
}

// 会话列表选中时，昵称和预览常常同色同高，昵称还可能只有一个字或表情。
// 用至少三个等距方块确定行距，再逐行核对上下两行和面板分隔线。缺了一两个头像的
// 轮廓（未读数、浅色图案、底部截断）也能沿用同一列的位置，不用把正文当名字猜。
function conversationLists(data: Uint32Array, w: number, squares: Rect[]) {
  const h = data.length / w;
  const rows: Contact[] = [], titles: Rect[] = [];
  const cy = (r: Rect) => centerOf(r).y;
  for (const head of squares) {
    if (rows.some((r) => contains(r.avatar, centerOf(head)))) continue;
    const d = head.width;
    const column = squares.filter((a) => Math.abs(a.x - head.x) <= d * 0.12 && Math.abs(a.width - d) <= d * 0.16);
    const next = column.find((a) => cy(a) - cy(head) >= 1.45 * d && cy(a) - cy(head) <= 2 * d);
    if (!next) continue;
    let pitch = cy(next) - cy(head);
    const index = (a: Rect) => Math.round((cy(a) - cy(head)) / pitch);
    const matches = () => column.filter((a) => Math.abs(cy(a) - cy(head) - index(a) * pitch) <= d * 0.18);
    const initial = matches();
    if (initial.length < 3) continue;
    // 采样点取整产生的误差会逐行累积，用最远两个锚点重新估一次行距。
    const distance = (a: Rect, b: Rect) => (cy(b) - cy(a)) / (index(b) - index(a));
    pitch = distance(initial[0]!, initial.at(-1)!);
    const anchors = matches();
    if (anchors.length < 3) continue;
    const first = anchors[0]!, last = anchors.at(-1)!;
    const spacing = distance(first, last);
    const left = Math.round(head.x + 1.1 * d);
    // 会话名右侧常有时间。先找贯穿多行的分隔线，避免把右边聊天区也扫进来。
    let divider = Math.round(head.x + 3 * d);
    for (; divider < Math.min(w, head.x + 10 * d); divider++) {
      let edges = 0;
      const top = Math.floor(cy(first)), end = Math.ceil(cy(last));
      for (let y = top; y < end; y++) {
        const pos = y * w + divider;
        if (contrast(data[pos]!, data[pos - 1]!) > 6) edges++;
      }
      if (edges >= (end - top) * 0.75) break;
    }
    const split = divider < Math.min(w, head.x + 10 * d);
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
    const list: Contact[] = [];
    const background = head.x > 0.15 * d ? head.x - Math.round(0.12 * d) : left;
    for (let i = -5; i <= index(last) - index(first) + 5; i++) {
      const predicted = cy(first) + i * spacing;
      const known = anchors.find((a) => Math.abs(cy(a) - predicted) < d / 4);
      const y = known ? cy(known) : predicted;
      const avatar = known ?? intersect(
        { x: head.x, y: Math.round(y - d / 2), width: d, height: d },
        { x: 0, y: 0, width: w, height: h },
      );
      if (!avatar) continue;
      const name = label(left, divider, y - 0.5 * d, y, 10, background);
      // 文件名、网址和表情后可能留有空白。确定分栏后扫到列表右边缘，避免留下半行。
      const preview = label(left, divider, y + 0.08 * d, y + 0.54 * d, 22, background, split);
      if (!name && !(preview && known)) continue;
      if (!preview && !known && y + d / 2 < h) continue;
      // 向上下延伸时必须看得见头像内容，尤其不能把列表上方的搜索框补成一行。
      if (!known && (y < cy(first) || y > cy(last))) {
        let ink = 0;
        for (let j = avatar.y; j < bottom(avatar); j++) {
          for (let x = avatar.x; x < right(avatar); x++) {
            if (contrast(data[j * w + x]!, data[j * w + background]!) > 14) ink++;
          }
        }
        if (ink < area(avatar) * 0.15) continue;
      }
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
      list.push({ avatar, name, preview, inList: true });
    }
    if (list.filter((r) => r.name && r.preview).length < 2) continue;
    if (!split && !list.some((r) => tone(data[r.avatar.y * w + left]!) === 1)) continue;
    rows.push(...list);
    // 新版微信的会话标题位于系统标题栏下方，与左侧的搜索框平齐。
    // 同时要求搜索框、面板边界和靠左的短标题，不能把裁剪后的第一条消息当成标题。
    const center = cy(list[0]!.avatar) - spacing * 0.87;
    if (!split || center < 0 || !label(head.x, left + d, center - d / 3, center + d / 3, 28)) continue;
    const title = label(divider + Math.round(d * 0.1), divider + 9 * d, center - d * 0.42, center + d * 0.42, 28);
    if (title && title.height < d * 0.65) titles.push({ ...title, width: Math.min(w - title.x, title.width + Math.ceil(d * 0.18)) });
  }
  return { rows, titles };
}

/** 找有字、四周留白的气泡。按背景色连通，字、表情和小图标在里面挖的洞不割断同一个气泡。 */
function bubbles(data: Uint32Array, clip: Rect, step: number, scale: number, clients: Rect[]) {
  const w = Math.ceil(clip.width / step), h = Math.ceil(clip.height / step);
  const tags = new Uint8Array(data.length);
  for (let i = 0; i < tags.length; i++) tags[i] = tone(data[i]!);
  const queue = new Uint32Array(tags.length);
  const found: Bubble[] = [];
  const unit = scale / step;
  const toRect = (x: number, y: number, width: number, height: number) =>
    intersect({ x: clip.x + x * step, y: clip.y + y * step, width: width * step, height: height * step }, clip);
  for (let pos = 0; pos < tags.length; pos++) {
    const tag = tags[pos];
    if (!tag) continue;
    let left = w, top = h, lastX = 0, lastY = 0;
    let count = 1;
    queue[0] = pos;
    tags[pos] = 0;
    const visit = (i: number) => {
      // 深色主题中，背景和消息气泡可能都是深灰。
      if (tags[i] !== tag || contrast(data[i]!, data[pos]!) > 4) return;
      tags[i] = 0;
      queue[count++] = i;
    };
    for (let i = 0; i < count; i++) {
      const j = queue[i]!, x = j % w, y = Math.floor(j / w);
      left = Math.min(left, x);
      lastX = Math.max(lastX, x);
      top = Math.min(top, y);
      lastY = Math.max(lastY, y);
      if (x > 0) visit(j - 1);
      if (x + 1 < w) visit(j + 1);
      if (y > 0) visit(j - w);
      if (y + 1 < h) visit(j + w);
    }
    const width = lastX - left + 1, height = lastY - top + 1;
    const size = width * height;
    if (width < 21 * unit || height < 18 * unit || height > 520 * unit || width > 820 * unit || count < size * 0.54 || size - count < 2) continue;
    // 避免把整片窗口背景或空白按钮认成一条消息。
    if (size > tags.length * 0.78 || (top === 0 && lastY === h - 1)) continue;
    let ink = 0;
    for (let y = top + 1; y < lastY; y++) {
      for (let x = left + 1; x < lastX; x++) {
        if (contrast(data[y * w + x]!, data[pos]!) > 52) ink++;
      }
    }
    if (ink < Math.max(2, size * 0.008)) continue;
    const rect = toRect(left, top, width, height)!;
    const sent = tag === 1;
    const box = avatarBox(data, w, sent ? lastX + 1 : left, top, sent, unit);
    const avatar = box && toRect(box.x, box.y, box.width, box.height);
    const name = box && nicknameBox(data, w, box, left, lastX + 1, top, sent, unit);
    const nickname = name && toRect(name.x, name.y, name.width, name.height);
    found.push({ rect, sent, avatar, nickname });
  }

  const fromSample = (r: Rect) => toRect(r.x, r.y, r.width, r.height)!;
  const contactsFound = contacts(data, w, unit, tags, queue);
  const rows = contactsFound.rows
    .map((r) => ({ avatar: fromSample(r.avatar), name: r.name && fromSample(r.name), preview: r.preview && fromSample(r.preview), inList: r.inList }))
    .filter(({ avatar, name, inList }, _, all) => clients.length
      ? clients.some((c) => intersect(c, avatar))
      : inList || (name && all.some((other) => other.name && aligned(avatar, other.avatar, scale))));
  const avatars: Rect[] = [], messages: Rect[] = [], nicknames: Rect[] = [], previews: Rect[] = [];
  const add = (out: Rect[], part: Rect | null, limit?: number) => {
    if (!part || out.some((p) => contains(p, centerOf(part)))) return;
    const r = intersect(grow(part, step), clip)!;
    // 昵称向下扩边时也要止于下一行之前。
    if (limit != null) r.height = Math.min(r.height, limit - r.y);
    if (clients.length) out.push(...visibleParts(r, clients));
    else out.push(r);
  };
  for (const b of found) {
    const center = centerOf(b.rect);
    if (clients.length && !clients.some((c) => contains(c, center))) continue;
    if (rows.some((r) => r.inList && contains(b.rect, centerOf(r.avatar)))) continue;
    // 框选整个窗口时，会话列表或对话区的底色也形成大矩形。气泡不会把头像包在里面。
    if (b.rect.height > 64 * scale && rows.some((r) => contains(b.rect, centerOf(r.avatar)))) continue;
    // 白底头像里有图案时也能通过气泡检测，甚至会把旁边的绿色气泡反认成头像。
    // 另一条消息已将它定位为头像时去掉伪气泡。两个小方块互相指向时优先绿色发送气泡。
    if (b.rect.width <= 64 * scale && b.rect.height <= 64 * scale) {
      if (rows.some((r) => r.name && contains(r.avatar, center))) continue;
      if (found.some((other) =>
        other !== b && looksLikeAvatar(b, other) && (!looksLikeAvatar(other, b) || (other.sent && !b.sent)),
      )) continue;
    }
    // 没有窗口信息时要求更强的证据。普通网页上的绿色按钮、白色卡片单独出现都不算。
    if (!clients.length) {
      const avatar = b.avatar;
      if (!avatar) continue;
      // 收到的气泡也可能是唯一一条，头像和上方昵称同时出现时已有足够的布局证据。
      if (!b.sent && !b.nickname && !found.some((other) =>
        (bottom(other.rect) <= b.rect.y || bottom(b.rect) <= other.rect.y) &&
        (other.sent ? b.rect.x < other.rect.x && Math.abs(other.rect.y - b.rect.y) < 380 * scale :
          other.avatar && aligned(avatar, other.avatar, scale)),
      )) continue;
    }
    add(avatars, b.avatar);
    add(nicknames, b.nickname, b.rect.y);
    add(messages, b.rect);
  }
  for (const title of contactsFound.titles) add(nicknames, fromSample(title));
  for (const { avatar, name, preview, inList } of rows) {
    if (messages.some((m) => contains(m, centerOf(avatar)))) continue;
    add(avatars, avatar);
    if (name && !messages.some((m) => intersect(m, name))) add(nicknames, name, preview?.y);
    // 单条群聊也可能是「昵称 + 正文」。没有分隔线时，至少要求相邻的两行在同一列。
    if (preview) {
      const paired = inList || rows.some((r) => r.preview && aligned(avatar, r.avatar, scale));
      add(paired ? previews : messages, preview);
    }
  }
  return { avatars, nicknames, previews, messages };
}

/** 拖完框再调。所有选区合计只采约 20 万点，长图和高 DPI 屏也不按原图大小分配。 */
export function chatLayout(source: Source, frames: Rect[], scale: number, session?: Snapshot): ChatLayout {
  const clients: Rect[] = [], headers: Rect[] = [];
  const avatars: Rect[] = [], messages: Rect[] = [], nicknames: Rect[] = [], previews: Rect[] = [];
  let hint = false;
  const scans: { clip: Rect; clients: Rect[]; stackedHeaders: Rect[] }[] = [];
  for (const frame of frames) {
    const clip = intersect(frame, { x: 0, y: 0, width: source.width, height: source.height });
    if (!clip || clip.width < 12 || clip.height < 8) continue;
    const visible = session ? chatWindows(clip, session, scale) : { clients: [], headers: [], stackedHeaders: [] };
    clients.push(...visible.clients);
    headers.push(...visible.headers);
    // 4K 全屏截取小窗口时，外围桌面不应挤占昵称的采样点。前景遮挡仍按各个可见片段裁剪。
    scans.push({ clip: visible.clients.length ? visible.clients.reduce(union) : clip, ...visible });
  }
  const step = Math.max(2, Math.round(2 * scale), Math.ceil(Math.sqrt(scans.reduce((n, f) => n + area(f.clip), 0) / 200_000)));
  for (const { clip, clients: visible, stackedHeaders } of scans) {
    try {
      const data = source.pixels(clip, step);
      if (!data.some((c) => contrast(c, data[0]!) > 20)) continue;
      if (visible.length) hint = true;
      const result = bubbles(data, clip, step, scale, visible);
      // 只框顶部横条时，搜索区和标题底色也像气泡，旁边的标题会被错当作头像。
      const outsideTitle = (rect: Rect) => !stackedHeaders.some((r) => contains(r, centerOf(rect)));
      avatars.push(...result.avatars.filter(outsideTitle));
      nicknames.push(...result.nicknames);
      previews.push(...result.previews);
      messages.push(...result.messages.filter(outsideTitle));
    } catch {
      // 画布读回失败也要能继续按窗口和文字打码。
    }
  }
  const patches = [...avatars, ...nicknames, ...previews, ...messages];
  return { clients, headers, avatars, nicknames, previews, messages, patches, hint: hint || !!patches.length };
}

// 只在真实的顶栏内使用。过滤时间、控件、应用名和过长的正文。
function titleText(b: TextBlock, scale: number): boolean {
  const text = b.text.trim();
  return b.height >= 11 * scale && b.height <= 30 * scale && b.width <= 420 * scale && text.length <= 40 &&
    !CLIENT.test(text) && !/^(?:搜索|查找|通讯录|聊天|设置|发送|更多|文件|收藏|search|chats?|contacts?|settings|[\d\s:：.·…-]+)$/i.test(text) &&
    !/[\n。！？]|https?:\/\//i.test(text);
}

/** 很浅或很细的昵称可能没落在采样点上。识字补漏时，仍要求头像上沿和消息上沿两个锚点同时匹配。 */
function nameAboveMessage(layout: ChatLayout, b: TextBlock, scale: number): boolean {
  if (b.height > 22 * scale || b.width > 260 * scale) return false;
  return layout.avatars.some((a) => {
    if (b.y < a.y - 3 * scale || b.y > a.y + 12 * scale || bottom(b) > a.y + 26 * scale) return false;
    const sent = right(b) <= a.x;
    const gap = sent ? a.x - right(b) : b.x - right(a);
    if (gap < 0 || gap > 26 * scale) return false;
    return layout.messages.some((m) => m.y >= bottom(b) - 2 * scale && m.y <= bottom(b) + 13 * scale &&
      m.y - a.y >= 12 * scale && Math.abs(sent ? right(m) - right(b) : m.x - b.x) <= 16 * scale);
  });
}

/** 气泡、头像、昵称单独选。顶栏名称和没有识别出气泡的消息只在可见的聊天窗口里补。 */
export function chatMasks(layout: ChatLayout, blocks: readonly TextBlock[], scale: number, enabled?: readonly string[]): Rect[] {
  const kinds = redactKindsOf(enabled);
  const names = kinds.includes('nickname'), messages = kinds.includes('message');
  const patches: Rect[] = [];
  if (kinds.includes('avatar')) patches.push(...layout.avatars);
  if (names) patches.push(...layout.nicknames);
  if (kinds.includes('preview')) patches.push(...layout.previews);
  if (messages) patches.push(...layout.messages);
  if (!names && !messages) return patches;
  for (const b of blocks) {
    if (!b.text.trim() || b.width <= 0 || b.height <= 0) continue;
    const center = centerOf(b);
    const atCenter = (r: Rect) => contains(r, center);
    if (!layout.clients.some(atCenter) || layout.patches.some(atCenter)) continue;
    const header = layout.headers.some(atCenter);
    if (header && !titleText(b, scale)) continue;
    if ((header || nameAboveMessage(layout, b, scale)) ? !names : !messages) continue;
    const pad = Math.ceil(Math.max(2 * scale, b.height * 0.12));
    const x = Math.floor(b.x), y = Math.floor(b.y);
    const box = grow({ x, y, width: Math.ceil(right(b)) - x, height: Math.ceil(bottom(b)) - y }, pad);
    for (const part of visibleParts(box, header ? layout.headers : layout.clients)) {
      // OCR 有时把两行并成一个框，保留其它未选中的聊天区域。
      for (const r of maskPieces(layout.patches, part)) {
        if (!coveredBy(patches, r)) patches.push(r);
      }
    }
  }
  return patches;
}

export const coveredBy = (patches: Rect[], r: Rect) =>
  patches.some((p) => p.x <= r.x && p.y <= r.y && right(p) >= right(r) && bottom(p) >= bottom(r));
