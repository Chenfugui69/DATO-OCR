// 截图时用现成的窗口快照，图片编辑器和关闭了窗口检测的截图则看气泡。
// 只处理选区里的原始像素，提示不启动 OCR。所有位置都是当前屏幕 / 图片的物理像素。
import { isMac } from '@/lib/platform';
import type { SessionInfo } from '@/lib/types';
import { area, bottom, contains, intersect, right, union, type Rect } from '@/views/capture/geometry';
import { grow, maskPieces } from '@/views/capture/multiFrames';

import { centerOf, contrast, inkSpan, median, overlap, seamAt, SLICE, tone, type Grid, type Source } from './chatGrid';
import { contacts, conversationLists, refine } from './chatList';
import { matchRect, redactKindsOf, type TextBlock } from './redact';

export interface ChatLayout {
  /** 版面按几倍算的。编辑窗口里的图不一定知道倍率，找的时候才认出来，盖的时候要用同一个 */
  scale: number;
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
  /**
   * 会话列表每一行右边的文字区，上半行名字、下半行摘要。识字补漏按位置归类，不猜颜色和字号。
   * `within`：这一行所在的窗口露着哪几块。前面的窗口压着列表时，压在上面的字不是这一行的
   */
  rows: (Row & { within: Rect[] })[];
  /** 从头像和气泡推出来的对话区。没有窗口信息时，标题和漏掉的正文只在它里面找。 */
  panels: Panel[];
  /** 框在聊天窗口的一块纯色留白上时，不提示。 */
  hint: boolean;
  /** 有一块没看成（画布读不回来）。打完码要告诉用户只盖了一部分，不能当成都盖好了。 */
  failed?: boolean;
}

/** `title`：第一条消息以上、会话名可能在的那一带；上面没有地方就是 null */
interface Panel { body: Rect; title: Rect | null }

/** `under`：群成员那样一格一格的，名字在头像下面，不在右边 */
interface Row { name: Rect; preview: Rect; under?: boolean }

type Snapshot = Pick<SessionInfo, 'monitor' | 'windows'>;

// Windows 是进程文件名，macOS 是应用名。网页标题里写了「微信」不能算。
// macOS 上 WhatsApp 的应用名开头有一个看不见的方向符，「信息」是系统自带的那个。
const CLIENT = /^\u200e?(?:信息|messages|imessage|weixin|wechat|微信|微信电脑版|wxwork|wecom|企业微信|qq|qqnt|tim|telegram(?: desktop)?|whatsapp|feishu|飞书|lark|dingtalk|钉钉)(?:\.exe)?$/i;

/** 一个聊天窗口看得见的几块（被别的窗口挡住一部分时不止一块），和它自己的顶栏。`headers` 起的几样见 ScanOptions */
interface ChatWindow { clients: Rect[]; headers: Rect[]; bars: Rect[]; titles: Rect[]; panes: Rect[] }

/** 顶层窗口按从上到下的顺序排列。扣掉挡住聊天窗口的其它应用，包括部分遮挡、跨屏和负坐标。 */
function chatWindows(clip: Rect, session: Snapshot, scale: number): ChatWindow[] {
  const { x, y } = session.monitor.bounds;
  const covers: Rect[] = [], out: ChatWindow[] = [];
  for (const win of session.windows) {
    const bounds = { ...win.bounds, x: win.bounds.x - x, y: win.bounds.y - y };
    const r = intersect(clip, bounds);
    if (!r) continue;
    if (CLIENT.test(win.appName)) {
      const clients = maskPieces(covers, r).filter((p) => p.width >= 12 && p.height >= 8);
      const headers: Rect[] = [], bars: Rect[] = [], titles: Rect[] = [], panes: Rect[] = [];
      // 宽窗口左侧通常是搜索框，右上角是窗口按钮。独立会话窗口没有搜索栏。
      const wide = bounds.width >= 650 * scale;
      const left = Math.round((wide ? 180 : 6) * scale);
      // Windows 新版微信把会话名放在系统按钮下一排，顶部选区可能只截到这排，根本没有列表。
      // macOS 中文系统里应用名也叫「微信」，但会话名和红黄绿按钮同一排，按 72 点算会把滚到顶上的头像当成标题栏。
      const stacked = !isMac && wide && /^(?:weixin|微信|微信电脑版)(?:\.exe)?$/i.test(win.appName);
      const header = {
        x: bounds.x + left, y: bounds.y + Math.round(4 * scale),
        width: bounds.width - left - Math.round(36 * scale), height: Math.round((stacked ? 72 : 44) * scale),
      };
      // 这一条里不会有消息。macOS 上搜索框像气泡、旁边的红黄绿按钮像头像，要从窗口最左边算起；
      // Windows 上最左边是自己的头像，让开它。
      const nav = Math.round(64 * scale);
      const bar = isMac ? { ...bounds, height: Math.round(48 * scale) } : stacked ? { ...header, x: bounds.x + nav, width: bounds.width - nav } : null;
      for (const part of clients) {
        const band = intersect(header, part);
        if (band) headers.push(band);
        // 独立会话窗口的左上角是红黄绿按钮
        const lights = isMac && !wide ? Math.round(64 * scale) : 0;
        const row = !stacked && intersect({ ...header, x: header.x + lights, width: header.width - lights }, part);
        if (row) titles.push(row);
        // 分栏线从窗口左边往右找：选区要带着窗口左边，顶栏以下
        const pane = part.x <= bounds.x + 100 * scale && intersect(part, { ...bounds, y: bounds.y + Math.round(80 * scale), height: bounds.height - Math.round(84 * scale) });
        if (pane && wide) panes.push({ ...pane, x: bounds.x });
        const top = bar && intersect(bar, part);
        if (top) bars.push(top);
      }
      if (clients.length) out.push({ clients, headers, bars, titles, panes });
    }
    if (area(r) === area(clip)) break;
    covers.push(r);
  }
  return out;
}

export function visibleChats(clip: Rect, session: Snapshot): Rect[] {
  return chatWindows(clip, session, session.monitor.scaleFactor).flatMap((w) => w.clients);
}

const aligned = (a: Rect, b: Rect, scale: number) =>
  Math.abs(a.x - b.x) <= 5 * scale && Math.abs(a.width - b.width) <= 6 * scale &&
  Math.abs(a.y - b.y) >= a.height && Math.abs(a.y - b.y) <= 110 * scale;

/** 遮挡边缘会把同一行字所在的可见区域切成几块，不能只保留中心点所在的那一块。 */
function visibleParts(rect: Rect, clients: Rect[]): Rect[] {
  const parts = clients.map((client) => intersect(rect, client)).filter((part): part is Rect => !!part);
  return parts.reduce((sum, part) => sum + area(part), 0) === area(rect) ? [rect] : parts;
}

/** `outline`：里外同一个颜色，只靠一圈描边分开。文件卡片是这样，表格的格子也是 */
type Bubble = { rect: Rect; sent: boolean; avatar: Rect | null; nickname: Rect | null; outline: boolean };

function looksLikeAvatar(candidate: Bubble, owner: Bubble): boolean {
  const part = owner.avatar && intersect(candidate.rect, owner.avatar);
  return !!part && area(part) >= area(candidate.rect) * 0.65;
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
        // 头像四周是空的。周围也填满了的，是卡片、表格的一角。
        if (surround > 0.35) continue;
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

/** 群消息的昵称：头像右边、贴着头像上沿的一小行字，下面隔一点空才是气泡、图片或文件 */
function nameBeside(source: Source, avatar: Rect, clip: Rect, limit: number, scale: number, cut: boolean): Rect | null {
  // 头像被输入框截掉了大半时，昵称也只剩上半截，下面看不到空的那一条
  const y0 = avatar.y - Math.round((cut ? 0 : 4) * scale);
  const box = intersect({ x: right(avatar) + Math.round(3 * scale), y: y0, width: Math.round(264 * scale), height: cut ? avatar.height : Math.round(30 * scale) }, clip);
  if (!box || box.width < 24 * scale || box.height < (cut ? 4 : 8) * scale) return null;
  const data = source.pixels(box, 1), w = box.width;
  if (data.length < w * box.height) return null;
  const inked = (y: number) => {
    for (let x = 1; x < Math.min(w, 90 * scale); x++) if (contrast(data[y * w + x]!, data[y * w]!) >= 24) return true;
    return false;
  };
  let top = 0;
  while (top < box.height && !inked(top)) top++;
  let end = top;
  // 「二」「三」的几笔之间也是空的，空出两个点以上才算到头
  for (let y = top, blank = 0; y < box.height && blank < 2 * scale; y++) {
    if (inked(y)) {
      end = y + 1;
      blank = 0;
    } else blank++;
  }
  const height = end - top, y = box.y + top;
  if (height < 0.8 * scale || height > 18 * scale || y > avatar.y + 10 * scale || y + height > limit || (end >= box.height && !cut)) return null;
  const span = inkSpan(data, w, { x: 1, y: top, width: w - 1, height }, 0, 14 * scale, 22 * scale, 24);
  // 文件卡片上沿的描边
  if (span && span.height < 3 * scale && span.width > 24 * scale) return null;
  if (span && cut) {
    // 图片和气泡从头像上沿就开始，而且是实心的；字的笔画之间有空
    let ink = 0;
    for (let j = span.y; j < bottom(span); j++) for (let x = span.x; x < right(span); x++) if (contrast(data[j * w + x]!, data[j * w]!) >= 24) ink++;
    if (top < 1.5 * scale || ink > area(span) * 0.65) return null;
  }
  return span && { ...span, x: span.x + box.x, y: span.y + box.y };
}

/**
 * 顶栏里从左往右第一段字就是会话名。只框了顶栏这一条时，系统识字有时只认出右上角的三个点，
 * 名字整个漏掉，所以按像素也找一遍。字的上下都要空着：滚到顶上的气泡会顶到边
 */
function headerTitle(source: Source, band: Rect, scale: number): Rect | null {
  // 会话列表的分界线一直画到顶上，名字在它右边
  let x = band.x;
  for (let line = seamAt(source, x, band.x + 300 * scale, band.y, bottom(band)); line != null; line = seamAt(source, x, band.x + 300 * scale, band.y, bottom(band))) x = line + Math.ceil(3 * scale);
  // 最右边是「更多」按钮
  const box = { x, y: band.y, width: right(band) - Math.round(60 * scale) - x, height: band.height };
  if (box.width < 40 * scale || box.height < 14 * scale) return null;
  const data = source.pixels(box, 1), w = box.width;
  if (data.length < w * box.height) return null;
  const inked = (y: number) => {
    for (let i = 1; i < w; i++) if (contrast(data[y * w + i]!, data[y * w]!) >= 40) return true;
    return false;
  };
  // 顶栏矮的，底下的分隔线、滚上来的消息也在这一条里：从上往下，取第一段上下都空着的
  const blank = 2 * scale;
  for (let y = 0, top = -1, end = 0; y <= box.height; y++) {
    if (y < box.height && inked(y)) {
      if (top < 0) top = y;
      end = y + 1;
    } else if (top >= 0 && (y === box.height || y - end >= 5 * scale)) {
      const height = end - top;
      const span = top >= blank && end <= box.height - blank && height >= 7 * scale && height <= 26 * scale ? inkSpan(data, w, { x: 1, y: top, width: w - 1, height }, 0, 16 * scale, w, 40) : null;
      if (span && span.width >= 5 * scale && span.height >= 7 * scale) return { ...span, x: span.x + x, y: span.y + band.y };
      top = -1;
    }
  }
  return null;
}

/**
 * 顶栏里的一个方块（`shapes` 是全部）是不是对方的头像。飞书的在最左边，名字跟在右边；「信息」的在正中间，名字在它下面。
 * 右边的通话、详情按钮也有一样大的，还常常连着几个
 */
function headerAvatar(band: Rect, s: Rect, shapes: Rect[], middle: number, scale: number): boolean {
  const { x, y } = centerOf(s);
  return contains(band, { x, y }) && (s.x - band.x <= 48 * scale || Math.abs(x - middle) <= 24 * scale) && !shapes.some((o) => o !== s && Math.abs(centerOf(o).y - y) <= 4 * scale && Math.abs(o.width - s.width) <= 4 * scale && Math.max(o.x - right(s), s.x - right(o)) <= 24 * scale);
}

interface ScanOptions {
  clients: Rect[];
  bars: Rect[];
  /** 顶栏里会话名可能在的那一条（会话名和窗口按钮同一排的） */
  titles: Rect[];
  /** 带着左边的窗口，顶栏以下的部分：里面有一条从上到下的分栏线 */
  panes: Rect[];
  trusted: boolean;
}

/** `talk`：会话列表的分界线右边，对话区从这里开始（没有列表就是 0） */
interface Found { avatars: Rect[]; nicknames: Rect[]; previews: Rect[]; messages: Rect[]; rows: Row[]; panels: Panel[]; talk: number }

/** 找有字、四周留白的气泡。按背景色连通，字、表情和小图标在里面挖的洞不割断同一个气泡。 */
function* bubbles(g: Grid, tags: Uint8Array, queue: Uint32Array, source: Source, toRect: (r: Rect) => Rect | null): Generator<void, Bubble[]> {
  const { data, w, h, unit } = g;
  for (let i = 0; i < tags.length; i++) {
    if (i % SLICE === SLICE - 1) yield;
    tags[i] = tone(data[i]!);
  }
  const found: Bubble[] = [];
  const fine = inkCounter(source, g.clip, Math.ceil(100 * unit) * g.step);
  for (let pos = 0, work = 0; pos < tags.length; pos++) {
    if (++work >= SLICE) {
      work = 0;
      yield;
    }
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
      // 一整片窗口底色就有几十万个点，中途也要让一让
      if ((i & 0xffff) === 0xffff) yield;
    }
    work += count;
    // 深色主题里输入框的边线和气泡几乎同色，压在线上的那条消息会和整条线连成一片。
    // 最上、最下一两行比中间宽出很多的，是连上去的线，不算
    if (lastY > top + 3 && lastY - top < 520 * unit) {
      const rows = lastY - top + 1, from = new Int32Array(rows).fill(w), to = new Int32Array(rows).fill(-1);
      for (let i = 0; i < count; i++) {
        const j = queue[i]!, y = Math.floor(j / w) - top, x = j % w;
        if (x < from[y]!) from[y] = x;
        if (x > to[y]!) to[y] = x;
      }
      const usual = median(Array.from(to, (x, y) => x - from[y]! + 1));
      if (lastX - left + 1 > usual * 1.2) {
        let first = 0, last = rows - 1;
        const line = (y: number) => to[y]! - from[y]! + 1 > usual * 1.2;
        while (first < 2 && line(first)) first++;
        while (last > rows - 3 && line(last)) last--;
        if (first > 0 || last < rows - 1) {
          left = Math.min(...from.subarray(first, last + 1));
          lastX = Math.max(...to.subarray(first, last + 1));
          let inside = 0;
          for (let i = 0; i < count; i++) {
            const y = Math.floor(queue[i]! / w) - top;
            if (y >= first && y <= last) inside++;
          }
          count = inside;
          lastY = top + last;
          top += first;
        }
      }
    }
    const width = lastX - left + 1, height = lastY - top + 1;
    const size = width * height;
    if (width < 21 * unit || height < 18 * unit || height > 520 * unit || width > 820 * unit || count < size * 0.54) continue;
    // 避免把整片窗口背景或空白按钮认成一条消息。
    if (size > tags.length * 0.78 || (top === 0 && lastY === h - 1)) continue;
    let ink = 0;
    for (let y = top + 1; y < lastY; y++) {
      for (let x = left + 1; x < lastX; x++) {
        if (contrast(data[y * w + x]!, data[pos]!) > 52) ink++;
      }
    }
    const rect = toRect({ x: left, y: top, width, height })!;
    const enough = Math.max(2, size * 0.008);
    // 「1」「一」这样只有一两笔的消息，字可能整个落在两个点之间。小块按原始分辨率再数一遍
    if (ink < enough || size - count < 2) {
      if (width > 60 * unit) continue;
      const dots = fine.count(rect, data[pos]!);
      // 读一次像素比算同样多的点慢，读得多了也要让一让
      work += fine.cost;
      if (dots < enough * g.step * g.step * 0.5) continue;
    }
    const sent = tag === 1;
    const box = avatarBox(data, w, sent ? lastX + 1 : left, top, sent, unit);
    const name = box && nicknameBox(data, w, box, left, lastX + 1, top, sent, unit);
    const outside = ([[left - 3, top + height / 2], [lastX + 3, top + height / 2], [left + width / 2, top - 3], [left + width / 2, lastY + 3]] as const)
      .filter(([x, y]) => x >= 0 && x < w && y >= 0 && y < h && contrast(data[Math.floor(y) * w + Math.floor(x)]!, data[pos]!) <= 3);
    found.push({ rect, sent, avatar: box && toRect(box), nickname: name && toRect(name), outline: outside.length >= 2 });
  }
  return found;
}

/**
 * 数一块里面有多少个像素和底色差得多，按原始分辨率。四边不算，免得把描边当成字。
 * 一般的画面只数几块，各读各的；表格有上千个空格子，WebKit 上从位图读一次要半毫秒，数过几十块就改成
 * 整条读：块是从上往下找到的，一条能用很多次。`cost`：最近这一次读像素相当于算多少个点
 */
function inkCounter(source: Source, clip: Rect, band: number) {
  let strip: Rect | null = null, data: Uint32Array = new Uint32Array(), times = 0;
  const counter = {
    cost: 0,
    count(r: Rect, bg: number): number {
      counter.cost = 0;
      if (!strip || r.x < strip.x || r.y < strip.y || right(r) > right(strip) || bottom(r) > bottom(strip)) {
        strip = ++times > 24 ? { ...clip, y: r.y, height: Math.min(bottom(clip) - r.y, Math.max(r.height, band)) } : r;
        data = source.pixels(strip, 1);
        counter.cost = 4000 + strip.width * strip.height;
      }
      const edge = Math.ceil(r.height * 0.12), from = (r.y - strip.y) * strip.width + r.x - strip.x;
      let n = 0;
      for (let y = edge; y < r.height - edge; y++) for (let x = edge; x < r.width - edge; x++) if (contrast(data[from + y * strip.width + x]!, bg) > 52) n++;
      return n;
    },
  };
  return counter;
}

/** 对话区里竖着的一列头像。收到的在左、发出的在右，同一列的横坐标和边长都一样。 */
interface Column { x: number; width: number; sent: boolean; sure: number }

/**
 * 这一列里看得见的头像，一个一个从上到下。跨过这一列的线、图片和长句子不算。
 * `hasMessage`：这个高度上有没有一条消息，只看得见中间图案的要靠它确认。`bubbles`：认准了的气泡
 */
function strips(g: Grid, column: Column, scale: number, bubbles: Rect[], hasMessage: (r: Rect) => boolean): Rect[] {
  const { data, w, h, clip, step, unit } = g;
  const from = Math.round((column.x - clip.x) / step), to = Math.round((column.x + column.width - clip.x) / step);
  // 每一行取点都差零点几个，左右各放宽一个点。再往外两三个点高的地方应当是空的
  const x0 = Math.max(0, from - 1), x1 = Math.min(w, to + 1), margin = Math.max(2, Math.round(3 * unit));
  // 拿远离气泡的那一侧当底色，气泡的小尖角会伸到另一侧
  const before = from - margin >= 0 ? from - margin : to + margin, after = to + margin < w ? to + margin : from - margin;
  const [outer, inner] = column.sent ? [after, before] : [before, after];
  if (x1 - x0 < 4 || outer < 0 || outer >= w || inner < 0 || inner >= w) return [];
  interface Strip { top: number; end: number; cut: boolean; columns: Set<number>; crossed: number; widths: number[] }
  const out: Strip[] = [];
  // 气泡离头像很近时，内侧那一点就落在气泡上了，不是有东西横穿过去
  const across = (x: number, r: Rect) => clip.x + x * step >= r.x && clip.x + x * step < right(r);
  const close = bubbles.filter((r) => across(inner, r) && !across((from + to) / 2, r));
  const besideOf = Array.from({ length: h }, (_, y) => close.filter((r) => clip.y + y * step >= r.y && clip.y + y * step < bottom(r)));
  // 头像外侧被选区裁掉时，底色只能从内侧取：落在气泡上的那几行用旁边一行的
  const plain = besideOf.map((list, y) => (outer !== inner || !list.length ? y : -1)), some = plain.find((y) => y >= 0) ?? 0;
  for (let y = 0; y < h; y++) if (plain[y]! < 0) plain[y] = y > 0 ? plain[y - 1]! : some;
  const bgAt = (y: number) => data[plain[y]! * w + outer]!;
  // 顶栏、输入框的边线：左右留白处的颜色也跟着变
  const wall = (y: number, bg: number) => y < 0 || y >= h || contrast(bgAt(y), bg) > 3;
  for (let y = 0, open: Strip | null = null; y < h; y++) {
    const bg = bgAt(y), inked: number[] = [];
    const beside = besideOf[y]!;
    for (let x = x0; x < x1; x++) if (contrast(data[y * w + x]!, bg) > 5 && !beside.some((r) => across(x, r))) inked.push(x);
    const crossed = !beside.length && contrast(data[y * w + inner]!, bg) > 5;
    // 白头像落在白底上只看得见里面的字，字的几笔之间可能断开
    if (inked.length && open && y - open.end <= 6 * unit && !wall(y - 1, bg)) {
      open.end = y + 1;
      open.crossed += Number(crossed);
      open.widths.push(inked.length);
      for (const x of inked) open.columns.add(x);
    } else if (inked.length) {
      open = { top: y, end: y + 1, cut: wall(y - 1, bg) || wall(y - 2, bg), columns: new Set(inked), crossed: Number(crossed), widths: [inked.length] };
      out.push(open);
    } else if (open && y - open.end <= 1 && wall(y, bgAt(open.end - 1))) {
      open.cut = true;
    }
    if (open && y === h - 1 && open.end >= h - 1) open.cut = true;
  }
  const side = to - from;
  // 颜色和背景太接近的头像，轮廓只连出一部分，量窄了。看得见的几段都比这一列宽，就按它们的高重来
  const heights = out.filter((s) => !s.cut && s.end - s.top >= 24 * unit && s.end - s.top <= 60 * unit).map((s) => s.end - s.top);
  if (heights.length >= 2 && median(heights) > side + 1) return strips(g, { ...column, width: median(heights) * step }, scale, bubbles, hasMessage);
  return out.flatMap((s): Rect[] => {
    const height = s.end - s.top, left = Math.min(...s.columns), end = Math.max(...s.columns) + 1;
    // 图片、长句子横穿过去，右边那一列几乎每行都有东西
    if (height > side * 1.2 || s.crossed > height * 0.45) return [];
    const inked = s.columns.size, centered = Math.abs((left + end - from - to) / 2) <= side * 0.2;
    // 一排图标加起来也够宽，可每一行都只有几笔
    const full = inked >= side * 0.8 && median(s.widths) >= side * 0.45;
    const x = full ? Math.min(column.x, clip.x + left * step) : column.x;
    const rect = { x, y: clip.y + s.top * step, width: Math.max(column.x + column.width, full ? clip.x + end * step : 0) - x, height: height * step };
    if (full && (height >= side * 0.8 || (height >= side * 0.6 && !s.crossed))) {
      // 浅色头像的上下边和背景分不清，量矮了的补成正方
      const short = s.cut ? 0 : Math.max(0, rect.width - rect.height);
      return [{ ...rect, y: rect.y - short / 2, height: rect.height + short }];
    }
    // 顶栏下沿、输入框上沿截掉一部分的头像，剩几个点高也要盖。圆头像的头尾比较窄。
    // 有的输入框上面没有画线：一头齐刷刷断开、几乎和头像一样宽的，也是截掉的
    const wide = (rows: number[]) => rows.every((n) => n >= side * 0.7);
    const flat = full && !s.crossed && (wide(s.widths.slice(0, 2)) || wide(s.widths.slice(-2)));
    if (((s.cut && median(s.widths) >= side * 0.45) || flat) && height >= Math.max(2, 3 * unit) && inked >= side * 0.5 && centered) return [rect];
    // 看不出边框的头像：里面的图案居中，按整格补齐。输入框上面那排图标落在这一列时，图标之间是空的
    if (!s.cut && height >= side * 0.25 && height <= side && inked >= side * 0.25 && inked < side * 0.8 && inked >= (end - left) * 0.6 && centered) {
      const whole = { ...rect, y: rect.y + rect.height / 2 - column.width / 2, height: column.width };
      return hasMessage(whole) ? [whole] : [];
    }
    return [];
    // 居中、补成正方都要除以二，会带出半个像素。后面要按这个位置去读像素，下标不能是小数
  }).map((r) => intersect(roundOut(r), clip)).filter((r): r is Rect => !!r && r.height >= 2 * scale);
}

/**
 * 旁边都是图片、文件，没有一条带气泡的消息，头像的轮廓又没单独连出来（紧贴着输入框的边线、
 * 白头像落在白底上只看得见里面的字）：在对话区最靠边的那一条里从上到下找。
 * 有一个方块就算一列；只有孤零零的字时，至少 `least` 个对得齐才算。旁边都要有消息。
 * `bubble`：这一侧的气泡从哪开始（没有气泡是 null）。头像都在它外面，头像小、间距窄时气泡离边不到 66 点
 */
function edgeColumn(g: Grid, wall: number, bubble: number | null, sent: boolean, scale: number, least: number, hasMessage: (r: Rect) => boolean): Column | null {
  const { data, w, h, clip, step, unit } = g;
  const room = bubble == null ? 0 : Math.abs(bubble - wall), reach = room > 40 * scale && room < 90 * scale ? room - 3 * scale : 66 * scale;
  const near = wall + (sent ? -8 : 8) * scale, far = wall + (sent ? -reach : reach);
  const x0 = Math.max(0, Math.round((Math.min(near, far) - clip.x) / step)), x1 = Math.min(w - 1, Math.round((Math.max(near, far) - clip.x) / step));
  if (x1 - x0 < 30 * unit) return null;
  const side = 38 * scale, boxes: Rect[] = [], centers: number[] = [];
  let open: { top: number; end: number; left: number; right: number } | null = null;
  const close = () => {
    if (!open) return;
    const r = { x: clip.x + open.left * step, y: clip.y + open.top * step, width: (open.right - open.left) * step, height: (open.end - open.top) * step };
    open = null;
    if (r.width >= 28 * scale && r.width <= 48 * scale && r.height >= r.width * 0.85 && r.height <= r.width * 1.18) {
      if (hasMessage(r)) boxes.push(r);
    } else if (r.width >= 6 * scale && r.width <= 34 * scale && r.height >= 8 * scale && r.height <= 36 * scale) {
      const { x, y } = centerOf(r);
      if (hasMessage({ x: x - side / 2, y: y - side / 2, width: side, height: side })) centers.push(x);
    }
  };
  for (let y = 0; y < h; y++) {
    // 靠墙那一侧总是空的，另一侧隔几行就有气泡和昵称，只看这一行从墙边连过来的一段
    const bg = data[y * w + (sent ? x1 : x0)]!;
    let first = -1, last = -1;
    for (let i = 1; i < x1 - x0; i++) {
      const x = sent ? x1 - i : x0 + i;
      if (contrast(data[y * w + x]!, bg) <= 5) {
        if (first >= 0 && i - last > 6 * unit) break;
        continue;
      }
      if (first < 0) first = i;
      last = i;
    }
    if (first < 0) {
      if (open && y - open.end > 4 * unit) close();
      continue;
    }
    const left = sent ? x1 - last : x0 + first, end = (sent ? x1 - first : x0 + last) + 1;
    open = open ? { top: open.top, end: y + 1, left: Math.min(open.left, left), right: Math.max(open.right, end) } : { top: y, end: y + 1, left, right: end };
  }
  close();
  if (boxes.length) return { x: median(boxes.map((r) => r.x)), width: median(boxes.map((r) => r.width)), sent, sure: 0 };
  if (!centers.length) return null;
  const x = median(centers);
  return centers.filter((c) => Math.abs(c - x) <= 3 * scale).length >= least ? { x: x - side / 2, width: side, sent, sure: 0 } : null;
}

/** 头像旁边是一张图片或表情：贴着头像、往下一直伸过头像底边的一整块 */
function mediaBeside(g: Grid, avatar: Rect, toRight: boolean, scale: number): boolean {
  const { data, w, h, clip, step } = g;
  const col = (x: number) => Math.round((x - clip.x) / step), dir = toRight ? 1 : -1;
  const near = toRight ? right(avatar) : avatar.x, gap = col(near + dir * 3 * scale), at = col(near + dir * 24 * scale);
  if (gap < 0 || gap >= w || at < 0 || at >= w) return false;
  let filled = 0, rows = 0;
  for (let y = Math.round((avatar.y + 24 * scale - clip.y) / step); y < (avatar.y + avatar.height + 24 * scale - clip.y) / step; y++, rows++) {
    if (y >= 0 && y < h && contrast(data[y * w + at]!, data[y * w + gap]!) > 8) filled++;
  }
  return rows > 0 && filled >= rows * 0.9;
}

/**
 * 头像旁边是一张卡片（聊天记录、名片、小程序）：底色和聊天区可能一样，只画了一圈一个点宽的细边，隔几个像素取一个常踩不到。
 * 按原始像素找那条竖边：贴着头像，从昵称下面一直伸过头像底边
 */
function cardBeside(source: Source, clip: Rect, avatar: Rect, toRight: boolean, scale: number): boolean {
  const far = Math.round(26 * scale), top = avatar.y + 24 * scale;
  const box = intersect(roundOut({ x: toRight ? right(avatar) : avatar.x - far, y: top, width: far, height: bottom(avatar) + 10 * scale - top }), clip);
  if (!box || box.width < far * 0.8 || box.height < 16 * scale) return false;
  const data = source.pixels(box, 1), w = box.width, gap = toRight ? Math.round(3 * scale) : w - 1 - Math.round(3 * scale);
  for (let i = Math.round(5 * scale); i < w; i++) {
    const x = toRight ? i : w - 1 - i;
    let edge = 0;
    for (let y = 0; y < box.height; y++) if (contrast(data[y * w + x]!, data[y * w + gap]!) > 5) edge++;
    if (edge >= box.height * 0.9) return true;
  }
  return false;
}

/** 横坐标和边长都差不多的归成一列。`exact` 是按轮廓量出来的，比从气泡旁边试出来的准 */
function avatarColumns(members: { rect: Rect; sent: boolean; sure: boolean; exact: boolean }[], scale: number) {
  const groups: (typeof members)[] = [];
  for (const m of members) {
    const near = groups.find((list) => {
      const ref = list.find((o) => o.exact) ?? list[0]!;
      return Math.abs(centerOf(ref.rect).x - centerOf(m.rect).x) <= 5 * scale && Math.abs(ref.rect.width - m.rect.width) <= (ref.exact && m.exact ? 9 : 16) * scale;
    });
    if (near) near.push(m);
    else groups.push([m]);
  }
  return groups.map((list) => {
    const exact = list.filter((m) => m.exact), from = exact.length ? exact : list;
    let x = median(from.map((m) => m.rect.x)), width = median(from.map((m) => m.rect.width));
    // 全是从气泡旁边试出来的：白头像只看得见里面的图案，框偏小，按平常的大小补足
    if (!exact.length && width < 34 * scale) {
      x -= (36 * scale - width) / 2;
      width = 36 * scale;
    }
    return {
      x, width,
      sent: list.filter((m) => m.sent).length * 2 > list.length, sure: list.filter((m) => m.sure).length, count: list.length,
    };
  });
}

function* scanChat(g: Grid, scale: number, source: Source, { clients, bars, titles, panes, trusted }: ScanOptions): Generator<void, Found> {
  const { data, clip, step } = g;
  const toRect = (r: Rect) => intersect({ x: clip.x + r.x * step, y: clip.y + r.y * step, width: r.width * step, height: r.height * step }, clip);
  const fromSample = (r: Rect) => toRect(r)!;
  const tags = new Uint8Array(data.length), queue = new Uint32Array(data.length);
  const found = yield* bubbles(g, tags, queue, source, toRect);
  yield;
  const { found: beside, squares, partial } = yield* contacts(g, tags, queue);
  yield;
  // 关了窗口检测、在编辑窗口里打开时，有头像的绿色气泡、带昵称的消息也能说明这是聊天
  const chatty = clients.length > 0 || found.some((b) => b.avatar && !b.outline && (b.sent || b.nickname));
  const boxes = found.map((b) => ({ x: (b.rect.x - clip.x) / step, y: (b.rect.y - clip.y) / step, width: b.rect.width / step, height: b.rect.height / step }));
  // 整个窗口的分栏线。离左边很远的，也可能是独立聊天窗口右边的成员栏：左边真有一列会话时才信（far）
  const paneFrom = (from: number, to: number) => panes.reduce<number | null>((x, p) => x ?? seamAt(source, p.x + from * scale, Math.min(right(p), p.x + to * scale), p.y, bottom(p), 0.95), null);
  const pane = paneFrom(140, 470), far = pane ?? paneFrom(470, 720);
  const lists = yield* conversationLists(g, squares, boxes, {
    // 知道是聊天窗口，只有一个会话也要盖住；什么都不知道时，两行加一条通到底的分界线
    trusted: chatty, least: chatty ? 1 : trusted ? 2 : 3, pane: far == null ? null : Math.floor((far - clip.x) / step),
    seam: (x0, x1, y0, y1) => {
      const x = seamAt(source, clip.x + x0 * step, Math.min(right(clip), clip.x + x1 * step), clip.y + y0 * step, Math.min(bottom(clip), clip.y + y1 * step));
      return x == null ? null : Math.floor((x - clip.x) / step);
    },
  });
  yield;
  for (const l of lists) yield* refine(source, g, l, scale);
  const listed = lists.flatMap((l) => l.rows), shapes = squares.map(fromSample);
  // 表情面板：比头像小，一排好几个一样大。头像同一个高度上最多两三个
  const emoji = (r: Rect) => r.width < 33 * scale && shapes.filter((p) => Math.abs(centerOf(p).y - centerOf(r).y) <= 3 * scale && Math.abs(p.width - r.width) <= 4 * scale).length >= 5;
  const rows = [...listed, ...beside.filter((a) => !listed.some((r) => contains(r.avatar, centerOf(a.avatar))))]
    .map((r) => ({ avatar: fromSample(r.avatar), name: r.name && fromSample(r.name), preview: r.preview && fromSample(r.preview), inList: r.inList }))
    .filter((r) => r.inList || !emoji(r.avatar))
    .filter(({ avatar, name, inList }, _, all) => clients.length
      ? clients.some((c) => intersect(c, avatar))
      : inList || (name && all.some((other) => other.name && aligned(avatar, other.avatar, scale))));
  const inList = rows.filter((r) => r.inList);
  const listTop = Math.min(...inList.map((r) => r.avatar.y)), listEnd = Math.max(...lists.flatMap((l) => l.zones.map((z) => clip.x + right(z.name) * step)));
  const avatars: Rect[] = [], messages: Rect[] = [], nicknames: Rect[] = [], previews: Rect[] = [];
  const add = (out: Rect[], part: Rect | null | undefined, limit?: number) => {
    if (!part || out.some((p) => contains(p, centerOf(part)))) return;
    const r = intersect(grow(part, step), clip);
    if (!r) return;
    // 昵称向下扩边时也要止于下一行之前。
    if (limit != null) r.height = Math.min(r.height, limit - r.y);
    if (clients.length) out.push(...visibleParts(r, clients));
    else out.push(r);
  };
  // 只框顶部横条时，搜索区和标题底色也像气泡，旁边的标题会被错当作头像。
  // 几乎整个框都在这一条里才丢：滚到顶上、只露下半截的头像，中心也可能落在里面
  const inBar = (r: Rect) => bars.some((b) => {
    const part = intersect(b, r);
    return !!part && area(part) >= area(r) * 0.8;
  });
  // 列表没认出来，也要知道对话区从哪开始，不然最左边那条导航栏会被当成对话区
  const edge = lists.map((l) => l.edge).filter((x): x is number => x != null).map((x) => clip.x + x * step)[0] ?? pane ?? undefined;
  const wall = edge ?? (clients.length ? Math.min(...clients.map((c) => c.x)) : clip.x), end = clients.length ? Math.max(...clients.map(right)) : right(clip);
  const usable = found.filter((b) => {
    const center = centerOf(b.rect);
    // 顶栏和对话区同一个底色、窗口又不高时，整块对话区也像一个大气泡
    if (edge != null && b.rect.x <= edge + 8 * scale && b.rect.width >= (end - edge) * 0.85) return false;
    if (clients.length && !clients.some((c) => contains(c, center))) return false;
    if (bars.some((r) => contains(r, center))) return false;
    // 列表和它左边那几栏里没有消息：搜索框、加号、选中的那一行都像气泡
    if (center.x < listEnd) return false;
    if (inList.some((r) => contains(b.rect, centerOf(r.avatar)))) return false;
    // 框选整个窗口时，会话列表或对话区的底色也形成大矩形。气泡不会把头像包在里面。
    if (b.rect.height > 64 * scale && rows.some((r) => contains(b.rect, centerOf(r.avatar)))) return false;
    // 白底头像里有图案时也能通过气泡检测，甚至会把旁边的绿色气泡反认成头像。
    // 另一条消息已将它定位为头像时去掉伪气泡。两个小方块互相指向时优先绿色发送气泡。
    if (b.rect.width <= 64 * scale && b.rect.height <= 64 * scale) {
      // 白头像旁边是图片：它自己没有头像，另一边紧挨着一大块
      if (!b.avatar && Math.abs(b.rect.width - b.rect.height) <= 4 * scale && [true, false].some((toRight) => mediaBeside(g, b.rect, toRight, scale))) return false;
      // 「好」这样一个字的绿色气泡也是方的，右边的头像会被当成它的名字和正文
      if (!(b.sent && b.avatar) && rows.some((r) => r.name && contains(r.avatar, center))) return false;
      if (found.some((other) =>
        other !== b && looksLikeAvatar(b, other) && (!looksLikeAvatar(other, b) || (other.sent && !b.sent)),
      )) return false;
    }
    return true;
  }).map((b) => (b.avatar && inBar(b.avatar) ? { ...b, avatar: null, nickname: null } : b));
  // 没有窗口信息时要求更强的证据。普通网页上的绿色按钮、白色卡片单独出现都不算。
  const strong = usable.filter((b) => {
    // 绿色的头像像一条绿色的短消息，旁边的昵称和正文又像它的头像。别的消息的头像也在这一列，就是头像
    if (b.sent && b.rect.width <= 52 * scale && b.rect.height <= 52 * scale && usable.some((o) => !o.sent && o.avatar &&
      Math.abs(centerOf(o.avatar).x - centerOf(b.rect).x) <= 6 * scale && Math.abs(o.avatar.width - b.rect.width) <= 10 * scale)) return false;
    if (clients.length) return true;
    if (!b.avatar || b.outline) return false;
    // 收到的气泡也可能是唯一一条，头像和上方昵称同时出现时已有足够的布局证据。
    return b.sent || !!b.nickname || found.some((other) => !other.outline &&
      (bottom(other.rect) <= b.rect.y || bottom(b.rect) <= other.rect.y) &&
      // 发出的长消息左边会伸到收到的气泡左边去，比的是头像
      (other.sent ? (b.rect.x < other.rect.x || (other.avatar && right(b.avatar!) < other.avatar.x)) && Math.abs(other.rect.y - b.rect.y) < 380 * scale :
        other.avatar && aligned(b.avatar!, other.avatar, scale)));
  });
  yield;

  // 气泡旁找得到头像，图片、文件、表情旁边却没有气泡可跟。头像总在固定的一两列上：
  // 认准了列，就把这一列从上到下看一遍，被截掉一半的、白底上只剩一个字的也在里面
  const texts = lists.flatMap((l) => l.zones.map((z) => fromSample(union(z.name, z.preview))));
  const outer = shapes.filter((s) => !emoji(s) && !inList.some((r) => overlap(r.avatar, s) > 0.5) && !texts.some((t) => contains(t, centerOf(s))) && !strong.some((b) => contains(b.rect, centerOf(s))) &&
    !inBar(s) && (!clients.length || clients.some((c) => contains(c, centerOf(s)))));
  const sliced = (clients.length ? partial.map(fromSample) : []).filter((s) => !inBar(s) && !found.some((b) => overlap(b.rect, s) > 0.5) && !inList.some((r) => intersect(r.avatar, s)) && !texts.some((t) => contains(t, centerOf(s))) && clients.some((c) => contains(c, centerOf(s))));
  const sideOf = (r: Rect) => strong.length > 0 && strong.every((b) => right(b.rect) <= r.x + 4 * scale || (b.sent && b.rect.x < r.x));
  const candidates = [
    ...strong.filter((b) => b.avatar).map((b) => ({ rect: b.avatar!, sent: b.sent, sure: true, exact: false })),
    ...rows.filter((r) => !r.inList && !strong.some((b) => overlap(b.rect, r.avatar) > 0.6)).map((r) => ({ rect: r.avatar, sent: false, sure: !!r.name, exact: true })),
    ...outer.filter((s) => !rows.some((r) => !r.inList && overlap(r.avatar, s) > 0.5)).map((rect) => ({ rect, sent: sideOf(rect), sure: false, exact: true })),
    ...sliced.filter((s) => s.width > s.height).map((rect) => ({ rect, sent: sideOf(rect), sure: false, exact: true })),
  ];
  const all = avatarColumns(candidates, scale).filter((c) => (edge == null || c.x >= edge) && c.width >= 24 * scale && c.width <= 60 * scale);
  // 头像里的图案偶尔自成一列，比头像窄，套在真正的那一列里面：并进去
  const nested = (c: (typeof all)[number]) => all.find((o) => o !== c && o.width > c.width && o.count >= c.count && Math.abs(o.x + o.width / 2 - c.x - c.width / 2) < 16 * scale);
  const grouped = all.filter((c) => !nested(c)).map((c) => ({ ...c, sure: c.sure + all.filter((o) => nested(o) === c).reduce((n, o) => n + o.sure, 0) }));
  const middle = (wall + end) / 2;
  const nearEdge = (r: Rect) => (centerOf(r).x < middle ? r.x - wall <= 44 * scale : end - right(r) <= 48 * scale);
  yield;
  // 什么线索都没有、只有图片的对话：方块贴着两边，旁边紧挨着比它高得多的一整块，至少两条才算
  const media = trusted && !strong.length ? outer.filter((s) => s.width >= 28 * scale && s.width <= 48 * scale && nearEdge(s) && mediaBeside(g, s, centerOf(s).x < middle, scale)) : [];
  // 只截了会话列表，右边没有对话区可找
  const settled = edge != null || (!lists.length && (clients.length > 0 || strong.length > 0 || media.length >= 2));
  // 全是图片的对话没有一个气泡：知道是聊天窗口时，最靠边的那一列方块就是头像。再往里的是图片和表情里的图案
  const columns = grouped.filter((c) => {
    if (c.sure) return true;
    if (!settled) return false;
    const onLeft = c.x + c.width / 2 < middle;
    if (grouped.some((o) => o !== c && o.x + o.width / 2 < middle === onLeft && (o.sure || (onLeft ? o.x < c.x : o.x > c.x)))) return false;
    return c.count >= 2 || nearEdge({ x: c.x, y: 0, width: c.width, height: 0 });
  });
  // 对话区里左右被切掉一半的，看不出这一列有多宽，直接盖。别的要和认出来的头像对得齐、没切的那一边一样长
  for (const s of sliced) {
    const near = (a: number, b: number) => Math.abs(a - b) <= 4 * scale;
    if (s.width < s.height && (edge == null || s.x >= edge) || rows.some(({ avatar: a }) => (s.width < s.height
      ? near(a.height, s.height) && (near(a.x, s.x) || near(right(a), right(s)))
      : near(a.width, s.width) && near(a.x, s.x)))) add(avatars, s);
  }
  const messageBeside = (sent: boolean) => (r: Rect) => mediaBeside(g, r, !sent, scale) || cardBeside(source, clip, r, !sent, scale) ||
    found.some((b) => b.rect.y < bottom(r) && bottom(b.rect) > r.y && (sent ? right(b.rect) <= r.x + 2 * scale : b.rect.x >= right(r) - 2 * scale));
  yield;
  const beyond: Column[] = [];
  for (const sent of settled ? [false, true] : []) {
    if (columns.some((c) => c.sure && c.x + c.width / 2 > middle === sent)) continue;
    // 旁边是气泡就很可靠，一个就行；全是图片时要两个
    const edges = strong.filter((b) => b.sent === sent).map((b) => (sent ? right(b.rect) : b.rect.x));
    const column = edgeColumn(g, sent ? end : wall, edges.length ? (sent ? Math.max(...edges) : Math.min(...edges)) : null, sent, scale, edges.length ? 1 : 2, messageBeside(sent));
    if (column) beyond.push(column);
    yield;
  }
  // 同一个对话里两边的头像一样大。有一边量窄了（全是浅色头像），按另一边的补足
  const widest = Math.max(0, ...columns.filter((c) => c.sure).map((c) => c.width));
  const every: Column[] = [...columns, ...beyond].map((c) => {
    const short = c.width < widest && c.width >= widest * 0.7 ? widest - c.width : 0, x = Math.floor(c.x - short / 2);
    return { ...c, x, width: Math.ceil(c.x + c.width + short / 2) - x };
  });
  const parts: { rect: Rect; column: Column }[] = [];
  for (const column of every) {
    for (const rect of strips(g, column, scale, strong.map((b) => b.rect), messageBeside(column.sent))) {
      if (!inBar(rect) && !strong.some((b) => b.rect.width > column.width * 1.6 && contains(b.rect, centerOf(rect)))) parts.push({ rect, column });
    }
    yield;
  }
  for (const p of parts) {
    add(avatars, p.rect);
    if (p.column.sent || p.column.x + p.column.width / 2 > middle) continue;
    const bubble = strong.filter((b) => !b.sent && b.rect.x >= right(p.rect) && b.rect.y < bottom(p.rect) && bottom(b.rect) > p.rect.y).sort((a, b) => a.rect.y - b.rect.y)[0];
    // 气泡和头像上沿齐平，中间没有地方放昵称
    if (bubble && bubble.rect.y - p.rect.y < 10 * scale) continue;
    const limit = bubble ? bubble.rect.y + step : Infinity;
    add(nicknames, nameBeside(source, p.rect, clip, limit, scale, p.rect.height < 20 * scale), bubble ? bubble.rect.y : undefined);
    yield;
  }
  const columnOf = (r: Rect) => every.find((c) => Math.abs(c.x + c.width / 2 - centerOf(r).x) <= 5 * scale);
  for (const b of strong) {
    const mine = every.filter((c) => (b.sent ? c.x >= right(b.rect) - 2 * scale : right({ ...b.rect, x: c.x, width: c.width }) <= b.rect.x + 2 * scale));
    const column = b.avatar && columnOf(b.avatar);
    // 同一侧的头像都在一列上，只有它试出来的位置不在：多半套到了旁边的图片或文字上
    const stray = b.avatar && !column && mine.some((c) => c.sure > 1);
    const near = parts.find((p) => mine.includes(p.column) && p.rect.y < bottom(b.rect) + 4 * scale && bottom(p.rect) > b.rect.y - 26 * scale);
    // 看的是同一个头像才不用再加：消息挨得近时，`near` 可能是上一条的
    const done = column && parts.some((p) => mine.includes(p.column) && intersect(p.rect, b.avatar!));
    if (b.avatar && !stray && !done) add(avatars, column ? { ...b.avatar, x: column.x, width: column.width } : b.avatar);
    // 头像和气泡上沿齐平时中间没有昵称。滚到顶上的那条，试出来的头像会偏上，把顶栏的边线当成昵称
    const nickname = b.nickname;
    if (nickname && (!near || b.rect.y - near.rect.y >= 10 * scale) && !nicknames.some((r) => intersect(r, nickname))) add(nicknames, nickname, b.rect.y);
    add(messages, b.rect);
  }
  // 气泡没有头像可认、但左右边缘和别的气泡对齐：一条长消息被切开的下半截、同一个人连着发的第二条、文件卡片
  if (!clients.length && strong.length) {
    for (const b of usable) {
      if (strong.includes(b) || !strong.some((o) => o.sent === b.sent && Math.abs(b.sent ? right(o.rect) - right(b.rect) : o.rect.x - b.rect.x) <= 4 * scale)) continue;
      add(messages, b.rect);
    }
  }
  // 列表拖得很宽时，搜索框和旁边的加号也在这一条里：知道分界线就从那里开始找
  const talk = lists.some((l) => l.edge != null) ? edge! + Math.ceil(3 * scale) : 0;
  for (const band of after(titles, talk)) add(nicknames, headerTitle(source, band, scale));
  // 比头像小的是图标；没找到分界线时，列表上面的加号也在这一条里，它有 28 点
  if (edge != null || !panes.length) {
    const least = (edge != null ? 26 : 30) * scale, large = shapes.filter((s) => s.width >= least && s.x >= (edge ?? 0));
    for (const band of after(titles, edge ?? 0)) for (const s of large) if (headerAvatar(band, s, large, (wall + end) / 2, scale)) add(avatars, s);
  }
  for (const l of lists) if (l.title) add(nicknames, fromSample(l.title));
  const steady = columns.some((c) => c.sure > 1);
  for (const { avatar, name, preview, inList: listRow } of rows) {
    if (messages.some((m) => contains(m, centerOf(avatar))) || (!listRow && inBar(avatar))) continue;
    // 链接、小程序卡片里的方图旁边也有字。头像那一列已经认准了，不在列上的就不是头像。分界线左边的可能是会话列表里的：
    // 要和别的会话头像对齐，搜索框旁边的加号就不是；一行会话都没认出来的，看大小，加号有 28 点
    const inside = edge != null && right(avatar) <= edge && (inList.length ? inList.some((r) => Math.abs(r.avatar.x - avatar.x) <= 5 * scale) : avatar.width >= 33 * scale);
    if (!listRow && !name && steady && !columnOf(avatar) && !inside) continue;
    add(avatars, avatar);
    if (name && !messages.some((m) => intersect(m, name))) add(nicknames, name, preview?.y);
    if (!preview) continue;
    // 群里的「昵称 + 正文」和会话列表的「名字 + 摘要」长得一样，正文已经在气泡里的就是正文
    if (!listRow && messages.some((m) => intersect(m, preview))) continue;
    // 单条群聊也可能是「昵称 + 正文」。没有分隔线时，至少要求相邻的两行在同一列。
    const talk = (edge != null && avatar.x >= edge) || strong.some((b) => b.avatar && columnOf(b.avatar) && columnOf(b.avatar) === columnOf(avatar));
    const paired = listRow || (!talk && rows.some((r) => r.preview && aligned(avatar, r.avatar, scale)));
    add(paired ? previews : messages, preview);
  }
  // 自己的头像在最左边那条导航栏顶上，旁边什么字都没有
  const nav = inList.length ? Math.min(...inList.map((r) => r.avatar.x)) : null;
  if (nav != null) {
    const own = outer.filter((s) => right(s) < nav && nav - s.x <= 110 * scale && s.y < listTop + 60 * scale).sort((a, b) => a.y - b.y)[0];
    if (own) add(avatars, own);
  }

  const zones = lists.flatMap((l) => l.zones).flatMap(({ name, preview }) => {
    const a = toRect(name), b = toRect(preview);
    const empty = { x: 0, y: 0, width: 0, height: 0 };
    return a || b ? [{ name: a ?? empty, preview: b ?? empty }] : [];
  });
  // 真的有气泡（绿色的头像也像一条短消息，不算）：左右对齐的头像是对话区里的
  const talking = strong.some((b) => b.avatar && b.rect.width > 52 * scale);
  // 名字和摘要挨得近时，两行开头的字合起来也像一个方块
  const heads = shapes.filter((s) => s.width >= 28 * scale && !inBar(s) && !texts.some((t) => contains(t, centerOf(s))) && clients.some((c) => contains(c, centerOf(s))));
  const loose = looseHeads(source, clip, heads, zones, scale, {
    middle, end, whole: !lists.length,
    // 列表到分界线为止，窗口的右边框不是；带列表的聊天窗口正好只截了列表的，到选区右边。朋友圈那样的小窗口也是一列头像，旁边是正文，不算
    limit: (x, side) => edge ?? (talking || !panes.length ? null : seamAt(source, x + side * 2, Math.min(x + side * 14, end - 8 * scale), clip.y, bottom(clip)) ?? (clip.width <= 480 * scale ? right(clip) : null)),
  });
  for (const r of loose.avatars) add(avatars, r);
  for (const r of loose.names) add(nicknames, r);
  zones.push(...loose.zones);
  return { avatars, nicknames, previews, messages, rows: zones, panels: panelOf(g, strong, parts.map((p) => p.rect), edge, clients, scale), talk };
}

interface LooseOptions {
  /** 一列头像右边的字到哪为止（分界线）。不是列表就是 null */
  limit: (x: number, side: number) => number | null;
  /** 对话区的正中间、窗口的右边 */
  middle: number;
  end: number;
  /** 一个会话列表都没认出来 */
  whole: boolean;
}

/**
 * 旁边不是「名字加摘要」的头像：通讯录、搜索结果只有一行字；群成员是一格一格的，名字在头像下面；
 * 也有会话列表的字被别的窗口挡住、只剩头像的。`taken`：会话列表已经认出来的几行。
 * `zones` 给识字补漏用：里面的字都是名字。
 * 只在知道是聊天窗口时找：歌单、文件、后台菜单也是左边一栏「方块加一行字」，光看画面分不开
 */
function looseHeads(source: Source, clip: Rect, heads: Rect[], taken: Row[], scale: number, o: LooseOptions) {
  const avatars: Rect[] = [], names: Rect[] = [], zones: Row[] = [], done = new Set<Rect>();
  const same = (p: Rect, q: Rect) => Math.abs(p.width - q.width) <= 4 * scale;
  const zone = (r: Rect, under = false) => zones.push({ name: r, preview: { ...r, y: bottom(r), height: 0 }, under });
  const nameIn = (box: Rect | null, gap: number): Rect[] => {
    if (!box || box.width < 12 * scale || box.height < 8 * scale || [...taken, ...zones].some((z) => intersect(z.name, box) || intersect(z.preview, box))) return [];
    const span = inkSpan(source.pixels(box, 1), box.width, { x: 1, y: 0, width: box.width - 1, height: box.height }, 0, gap, box.width, 24);
    return span ? [{ ...span, x: span.x + box.x, y: span.y + box.y }] : [];
  };
  for (const s of heads) {
    // 设置、收藏左边那栏的图标也是一列方块加一行字，比头像小
    if (done.has(s) || s.width < 33 * scale) continue;
    const column = heads.filter((p) => Math.abs(p.x - s.x) <= 3 * scale && same(p, s)).sort((p, q) => p.y - q.y), x = Math.round(Math.max(...column.map(right)) + 3 * scale);
    const limit = column.length < 3 ? null : o.limit(x, s.width);
    if (limit == null || x > limit) continue;
    // 右边还并排着一样大的：一格一格的（工作台、小程序），不是一行一个的名单
    if (column.filter((p) => heads.some((q) => q.x > right(p) && q.x < limit && Math.abs(q.y - p.y) <= 2 * scale && same(p, q))).length * 2 > column.length) continue;
    // 「信息」的名字比头像还高出一点，上下放宽一些，不伸到旁边两行
    const pitch = Math.min(...column.slice(1).map((p, i) => p.y - column[i]!.y)), margin = Math.round(Math.min(s.height * 0.3, Math.max(0, pitch - s.height) / 2));
    const found = column.map((p) => nameIn(intersect({ x, y: p.y - margin, width: Math.round(limit - 2 * scale) - x, height: p.height + margin * 2 }, clip), 14 * scale));
    for (const p of column) done.add(p);
    avatars.push(...column);
    names.push(...found.flat());
    // 浅色的头像轮廓连不出来，漏了的几行靠识字补：头像右边、分界线左边的字都是名字
    const top = Math.max(clip.y, column[0]!.y - s.height * 2);
    if (o.whole) zone({ x, y: top, width: limit - x, height: bottom(clip) - top });
  }
  // 成员栏贴着窗口右边，一行四五个。工作台、小程序、表情也是一格一格的，铺满整个右边，一行更多
  const grid = heads.filter((s) => !done.has(s) && s.x > o.middle && s.width <= 44 * scale);
  for (const s of grid) {
    // 这一排从 `s` 往两边连着的。会话列表、对话里的头像也可能正好一样高
    const level = heads.filter((p) => Math.abs(p.y - s.y) <= 2 * scale && same(p, s)).sort((p, q) => p.x - q.x), at = level.indexOf(s);
    let from = at, to = at;
    while (from > 0 && level[from]!.x - level[from - 1]!.x <= s.width * 3.5) from--;
    while (to < level.length - 1 && level[to + 1]!.x - level[to]!.x <= s.width * 3.5) to++;
    const row = level.slice(from, to + 1);
    const pitch = row.filter((p) => p !== s).map((p) => Math.abs(p.x - s.x)).sort((p, q) => p - q);
    if (pitch.length < 2 || pitch[0]! > s.width * 2.5 || row.length > 5 || row.some((p) => o.end - p.x > 320 * scale)) continue;
    const box = intersect(roundOut({ x: centerOf(s).x - pitch[0]! / 2, y: bottom(s) + scale, width: pitch[0]!, height: 21 * scale }), clip);
    // 名字下面空一点才是下一排。表情面板一格挨一格，往下找到的是下一排的表情
    const found = nameIn(box, pitch[0]!);
    if (!box || found.some((n) => bottom(n) > bottom(box) - 2 * scale)) continue;
    avatars.push(s);
    names.push(...found);
    zone(box, true);
  }
  return { avatars, names, zones };
}

/** `x` 从中间穿过的只留右边那一半。整个在左边的是另一个窗口的，不动 */
const after = (bands: Rect[], x: number) => bands.map((b) => (b.x < x && right(b) > x ? { ...b, x, width: right(b) - x } : b));

/** 对话区多大：左右到头像，上下到第一条、最后一条消息。会话名在它上面 */
function panelOf(g: Grid, strong: Bubble[], heads: Rect[], edge: number | undefined, clients: Rect[], scale: number): Panel[] {
  const all = [...strong.map((b) => b.rect), ...heads];
  // 知道窗口时按窗口算，更准
  if (clients.length || !heads.length || (!strong.length && edge == null)) return [];
  const box = all.reduce(union);
  const x = Math.max(g.clip.x, edge ?? box.x - 30 * scale);
  const y = Math.max(g.clip.y, box.y - 130 * scale);
  const body = { ...box, x: Math.max(x, box.x - 4 * scale), width: 0 };
  body.width = right(box) - body.x;
  const height = box.y - 4 * scale - y;
  // 独立聊天窗口、手机截图的会话名居中，右边不一定到得了最右边那列头像
  return [{ body, title: height >= 14 * scale ? { x, y, width: Math.min(right(g.clip), Math.max(right(box) + 30 * scale, x + 360 * scale)) - x, height } : null }];
}

/**
 * 别的窗口压在上面的那几块，换成这个窗口自己的底色再给出去：前面窗口里的字和底色会让人看错，
 * 以为名字和摘要之间没有空、列表底下垫着一层颜色，整列会话都不认。
 * 导航栏、列表、对话区各是一竖条，底色按列取：这一列看得见的地方里最多的那个颜色
 */
function onlyVisible(source: Source, whole: Rect, clients: Rect[], step: number): Source {
  if (!clients.length || clients.reduce((n, c) => n + area(c), 0) >= area(whole)) return source;
  const rowStep = Math.max(1, Math.floor(whole.height / 64)), sample = source.pixels(whole, step, rowStep), cols = Math.ceil(whole.width / step);
  const plain: (number | undefined)[] = Array.from({ length: cols }, (_, x) => {
    const times = new Map<number, number>();
    for (let i = x, y = whole.y; i < sample.length; i += cols, y += rowStep) {
      if (clients.some((c) => contains(c, { x: whole.x + x * step, y }))) times.set(sample[i]!, (times.get(sample[i]!) ?? 0) + 1);
    }
    return [...times].sort((p, q) => q[1] - p[1])[0]?.[0];
  });
  // 从上到下都被挡住的列，跟旁边的一样
  for (let x = 1; x < cols; x++) plain[x] ??= plain[x - 1];
  for (let x = cols - 2; x >= 0; x--) plain[x] ??= plain[x + 1];
  const pieces = [...clients].sort((p, q) => p.x - q.x);
  return {
    width: source.width, height: source.height,
    pixels(r, dx = 1, dy = dx) {
      const data = source.pixels(r, dx, dy), w = Math.ceil(r.width / dx);
      for (let i = 0, y = r.y; i < data.length; i += w, y += dy) {
        let j = 0;
        const fill = (end: number) => {
          for (; j < Math.min(w, end); j++) data[i + j] = plain[Math.min(cols - 1, Math.max(0, Math.floor((r.x + j * dx - whole.x) / step)))]!;
        };
        // 同一行上露着的几段从左到右排好了，填中间空着的
        for (const c of pieces) if (y >= c.y && y < bottom(c)) {
          fill(Math.ceil((c.x - r.x) / dx));
          j = Math.max(j, Math.ceil((right(c) - r.x) / dx));
        }
        fill(w);
      }
      return data;
    },
  };
}

/** 很高的图切成几段看：每段点数固定，长截图不用一次占住上百兆。上下重叠的一截装得下一个头像加昵称 */
const SEGMENT = 1200, OVERLAP = 100;

function segments(clip: Rect, scale: number): Rect[] {
  const tall = Math.round(SEGMENT * scale), lap = Math.round(OVERLAP * scale);
  if (clip.height <= clip.width * 2 || clip.height <= tall * 1.25) return [clip];
  const out: Rect[] = [];
  for (let y = clip.y; ; y += tall - lap) {
    const height = Math.min(tall, bottom(clip) - y);
    out.push({ ...clip, y, height });
    if (y + height >= bottom(clip)) return out;
  }
}

/** 两段重叠处同一个块会找到两次：包含的去掉，接着的并成一块 */
function merge(out: Rect[], list: Rect[], scale: number) {
  for (const r of list) {
    if (coveredBy(out, r)) continue;
    const i = out.findIndex((p) => intersect(p, r) && Math.abs(p.x - r.x) <= 4 * scale && Math.abs(right(p) - right(r)) <= 4 * scale);
    if (i < 0) out.push(r);
    else out[i] = union(out[i]!, r);
  }
}

function* layoutSteps(source: Source, frames: Rect[], scale: number, session: Snapshot | undefined, maxSegments: number): Generator<void, ChatLayout> {
  const out: ChatLayout = { scale, clients: [], headers: [], avatars: [], nicknames: [], previews: [], messages: [], patches: [], rows: [], panels: [], hint: false };
  // 隔得再稀，名字的笔画就落在两个点之间了。大窗口多花时间，不能少取点
  const step = Math.max(2, Math.floor(2 * scale));
  const blind = !session?.windows.length;
  for (const frame of frames) {
    const clip = intersect(frame, { x: 0, y: 0, width: source.width, height: source.height });
    if (!clip || clip.width < 12 || clip.height < 8) continue;
    // 一个窗口一个窗口地看：各有各的会话列表和分界线，并在一起看，左边窗口的分界线会把右边窗口的列表算成对话区
    const windows = session ? chatWindows(clip, session, scale) : [];
    for (const win of windows.length ? windows : [{ clients: [], headers: [], bars: [], titles: [], panes: [] }]) {
      out.clients.push(...win.clients);
      let talk = 0;
      // 4K 全屏截取小窗口时只看客户端那一块。前景遮挡仍按各个可见片段裁剪。
      const whole = win.clients.length ? win.clients.reduce(union) : clip;
      let own: Source | null = null;
      for (const part of segments(whole, scale).slice(0, maxSegments)) {
        try {
          own ??= onlyVisible(source, whole, win.clients, step);
          const data = own.pixels(part, step), covered = own !== source;
          yield;
          if (!data.some((c) => contrast(c, data[0]!) > 20)) continue;
          if (win.clients.length) out.hint = true;
          const w = Math.ceil(part.width / step), h = Math.floor(data.length / w);
          const hidden = (x: number, y: number) => covered && x >= 0 && x < w && y >= 0 && y < h && !win.clients.some((c) => contains(c, { x: part.x + x * step, y: part.y + y * step }));
          const grid = { data, w, h, clip: part, step, unit: scale / step, hidden };
          const result = yield* scanChat(grid, scale, own, { ...win, titles: win.titles.filter((t) => intersect(t, part)), trusted: blind || win.clients.length > 0 });
          // 看得见窗口、都不是聊天软件：音乐、邮件、应用商店也是一列「方块 + 两行字」，没有气泡就不算聊天
          if (!blind && !win.clients.length && !result.messages.length) continue;
          talk ||= result.talk;
          merge(out.avatars, result.avatars, scale);
          merge(out.nicknames, result.nicknames, scale);
          merge(out.previews, result.previews, scale);
          merge(out.messages, result.messages, scale);
          out.rows.push(...result.rows.map((r) => ({ ...r, within: win.clients })));
          // 长图里只有第一段上面有标题，后面几段的「上面」是前一段的消息
          out.panels.push(...result.panels.map((p) => (part.y > whole.y ? { ...p, title: null } : p)));
        } catch {
          // 画布读回失败也要能继续按窗口和文字打码。
          out.failed = true;
        }
      }
      out.headers.push(...after(win.headers, talk));
    }
  }
  out.patches = [...out.avatars, ...out.nicknames, ...out.previews, ...out.messages];
  out.hint ||= out.patches.length > 0;
  return out;
}

/** 找到了多少成套的内容，以及这些头像的大小像不像头像：倍率猜错时，头像会偏大或偏小 */
function fitness(l: ChatLayout): number {
  if (!l.avatars.length) return 0;
  const side = median(l.avatars.map((a) => Math.max(a.width, a.height))) / l.scale;
  const likely = side >= 32 && side <= 52 ? 1 : 0.5;
  return likely * (l.previews.length * 2 + l.nicknames.length + l.messages.length + l.avatars.length);
}

/**
 * 不知道图是几倍的（命令行打开的文件、手机截图）：先按一倍找，别的倍率要明显更像才换。
 * 只比「谁找到得多」的话，只截了几条消息的图会挑错，本来盖得住的反而漏掉
 */
function* guessSteps(source: Source, frames: Rect[], maxSegments: number): Generator<void, ChatLayout> {
  let best = yield* layoutSteps(source, frames, 1, undefined, 2);
  for (const scale of [2, 3, 1.5]) {
    const other = yield* layoutSteps(source, frames, scale, undefined, 2);
    if (other.avatars.length >= 2 && fitness(other) > fitness(best) * 1.5) best = other;
  }
  return yield* layoutSteps(source, frames, best.scale, undefined, maxSegments);
}

const steps = (source: Source, frames: Rect[], scale: number | null, session: Snapshot | undefined, maxSegments: number) =>
  scale == null ? guessSteps(source, frames, maxSegments) : layoutSteps(source, frames, scale, session, maxSegments);

/** 一口气算完。`scale` 是图自己的倍率，不知道就给 null。 */
export function chatLayout(source: Source, frames: Rect[], scale: number | null, session?: Snapshot): ChatLayout {
  const job = steps(source, frames, scale, session, Infinity);
  for (;;) {
    const r = job.next();
    if (r.done) return r.value;
  }
}

/** 一段最多占住主线程这么久（毫秒），到了就让界面先动。整屏 5K 一口气算完要一百多毫秒，拖选区会卡 */
const TURN = 12;

/** 同上，算一会儿让一会儿。`peek`：只看长图的前几段，够决定要不要提示就行 */
export async function chatLayoutSoon(source: Source, frames: Rect[], scale: number | null, session?: Snapshot, peek = false): Promise<ChatLayout> {
  const job = steps(source, frames, scale, session, peek ? 3 : Infinity);
  let since = performance.now();
  for (;;) {
    const r = job.next();
    if (r.done) return r.value;
    if (performance.now() - since < TURN) continue;
    await new Promise((resolve) => setTimeout(resolve));
    since = performance.now();
  }
}

const DAY = '(?:今天|昨天|前天|刚刚|昨日|今日|어제|오늘|(?:星期|周|週)[一二三四五六日天—–－-]|[月火水木金土日]曜日?|[월화수목금토일]요일|yesterday|today|(?:mon|tues?|wed(?:nes)?|thu(?:rs)?|fri|sat(?:ur)?|sun)(?:day)?|\\d{1,3}\\s*(?:分钟|分鐘|小时|小時|天)前|\\d{2,4}\\s*[年/.-]\\s*\\d{1,2}(?:\\s*[月/.-]\\s*\\d{1,2}\\s*日?)?|\\d{1,2}\\s*[/月]\\s*\\d{1,2}\\s*日?)';
const CLOCK = '(?:上午|下午|凌晨|早上|中午|晚上|午前|午後|오전|오후|am|pm)?\\s*\\d{1,2}\\s*[:：.]\\s*\\d{2}(?:[:：]\\d{2})?\\s*(?:am|pm)?';
const TIME = new RegExp(`^(?:${DAY}\\s*(?:${CLOCK})?|${CLOCK})$`, 'i');
const TIME_TAIL = new RegExp(`(?:${DAY}\\s*(?:${CLOCK})?|${CLOCK})$`, 'i');
/** 时间、搜索框、「折叠置顶聊天」那一条（右边的箭头会认成别的字）、右上角的三个点：谁的聊天窗口都有，不是内容 */
const chrome = (text: string) => TIME.test(text) || /^(?:[QＱoO0⌕]?\s*(?:搜索|搜尋|検索|검색|search)|折.置[顶頂]聊天.{0,3}|[^\p{L}\p{N}]+)$/iu.test(text);

/** 输入框上面那排图标（表情、文件夹、剪刀、气泡）认成的字：一个个单字，或者几个连着 */
const ICONS = /^[口ロコメ×✕xX■□◎•©CGDBOo『』「」|｜]{2,8}$/;
const icons = (text: string) => text.split(/\s+/).every((word) => word.replace(/[^\p{L}\p{N}]/gu, '').length < 2 || ICONS.test(word));

/** 对话中间那行系统提示，名字就写在里面。只认微信那几句固定的话 */
const NOTICE = /邀请.{0,60}加入了?群聊|(?:加入|退出|移出)了?(?:本)?群聊|撤回了一条消息|拍了拍|修改群名为|领取了.{0,40}红包|邀請.{0,60}加入了?群組?聊?|收回了?一[則条條]訊息|(?:recalled|unsent) a message|invited .{1,80} to the group|joined the group chat|tickled/i;

// 只在真实的顶栏内使用。过滤时间、控件、应用名和过长的正文。
function titleText(b: TextBlock, scale: number): boolean {
  const text = b.text.trim();
  return b.height >= 11 * scale && b.height <= 30 * scale && b.width <= 420 * scale && text.length <= 40 &&
    !CLIENT.test(text) && !chrome(text) && !/^(?:搜索|查找|通讯录|聊天|设置|发送|更多|文件|收藏|search|chats?|contacts?|settings|[\d\s:：.·…-]+)$/i.test(text) &&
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

/** 识字框四周略扩一圈，取整到像素 */
function padded(b: Rect, scale: number): Rect {
  const x = Math.floor(b.x), y = Math.floor(b.y);
  return grow({ x, y, width: Math.ceil(right(b)) - x, height: Math.ceil(bottom(b)) - y }, Math.ceil(Math.max(2 * scale, b.height * 0.12)));
}

/** 名字和右边的时间常被认成一行。时间贴着列表右边，切掉它，不然每行都盖到头 */
function beforeTime(b: TextBlock, zone: Rect, scale: number): Rect {
  const text = b.text.trimEnd();
  const tail = right(b) > right(zone) - 26 * scale ? text.match(TIME_TAIL) : null;
  if (!tail?.index || !text.slice(0, tail.index).trim()) return b;
  return { x: b.x, y: b.y, height: b.height, width: Math.max(1, matchRect(b, tail.index, text.length, { minPad: 0, padX: 0, padY: 0 }).x - b.x) };
}

/**
 * 把同一行里已经有的那块接长；没有就新加一块。上下是按像素量的，识字框常偏高，只有还不到一半高的才往上下扩。
 * `within`：露着的几块。这一行被前面的窗口挡成几截时，接起来会连挡着的那截也盖上，要再裁一次
 */
function extend(out: Rect[], r: Rect, inside: Rect, within: Rect[]) {
  const i = out.findIndex((p) => contains(inside, centerOf(p)) && Math.min(bottom(p), bottom(r)) - Math.max(p.y, r.y) > 0.3 * Math.min(p.height, r.height) && p.x <= right(r) && right(p) >= r.x);
  if (i < 0) {
    out.push(r);
    return;
  }
  const p = out[i]!, x = Math.min(p.x, r.x), tall = p.height < r.height * 0.55 ? union(p, r) : p;
  const whole = { x, y: tall.y, width: Math.max(right(p), right(r)) - x, height: tall.height };
  out.splice(i, 1, ...(within.length ? visibleParts(whole, within) : [whole]));
}

/**
 * 气泡、头像、昵称单独选。先用像素找到的，再拿识字结果补：识字的一行有完整的左右边界，
 * 像素取点会漏掉很浅的字、断在空格和标点上。顶栏名称和没有识别出气泡的消息只在可见的聊天窗口里补。
 */
export function chatMasks(layout: ChatLayout, blocks: readonly TextBlock[], scale: number, enabled?: readonly string[]): Rect[] {
  const kinds = redactKindsOf(enabled);
  const on = { avatar: kinds.includes('avatar'), nickname: kinds.includes('nickname'), preview: kinds.includes('preview'), message: kinds.includes('message') };
  const nicknames = [...layout.nicknames], previews = [...layout.previews], extra: Rect[] = [];
  const patches = () => [...(on.avatar ? layout.avatars : []), ...(on.nickname ? nicknames : []), ...(on.preview ? previews : []), ...(on.message ? layout.messages : [])];
  if (!on.nickname && !on.preview && !on.message) return patches();
  const lines = blocks.filter((b) => b.text.trim() && b.width > 0 && b.height > 0);
  /** 这一行字是不是压在上面的另一个聊天窗口里的。压着的不是聊天窗口就不管：两边的字常被认成一行，露着的那一截还是要盖 */
  const elsewhere = (b: TextBlock, within: Rect[]) => !within.some((c) => contains(c, centerOf(b))) && layout.clients.some((c) => contains(c, centerOf(b)));
  const rest: TextBlock[] = [];
  /** 认出来的名字，引用里的「某某：」和系统提示用它对 */
  const names = new Set<string>();
  const know = (text: string) => {
    const name = text.trim().replace(/\s*[(（]\d+[)）]$/, '').replace(/(?:…|\.{2,}|·{3,})$/, '');
    if (name.length >= 2) names.add(name);
  };
  for (const b of lines) {
    const zone = layout.rows.filter((r) => !elsewhere(b, r.within) && b.x < right(r.name) && right(b) > r.name.x && bottom(b) > r.name.y && b.y < bottom(r.preview));
    // 右边聊天区里和某一行等高的字不算：中心要在列表里
    const listed = zone.length > 0 && centerOf(b).x >= zone[0]!.name.x && centerOf(b).x < right(zone[0]!.name);
    if (!listed) {
      rest.push(b);
      continue;
    }
    if (chrome(b.text.trim())) continue;
    for (const row of zone) {
      for (const [part, out] of [[row.name, nicknames], [row.preview, previews]] as const) {
        const shared = Math.min(bottom(b), bottom(part)) - Math.max(b.y, part.y);
        // 识字有时把上下两行并成一个框，两行各盖各的
        if (shared < 0.35 * Math.min(b.height, 16 * scale)) continue;
        // 一行字不拦腰切：搜索结果中间夹着小标题，按行距推出来的上下两半会偏半行
        const single = b.height <= 26 * scale, middle = centerOf(b).y;
        if (single && (middle < part.y || middle >= bottom(part))) continue;
        const box = padded(beforeTime(b, part, scale), scale), y = Math.min(part.y, box.y);
        const r = intersect(box, single ? { ...part, y, height: Math.max(bottom(part), bottom(box)) - y } : part);
        if (r) for (const visible of row.within.length ? visibleParts(r, row.within) : [r]) extend(out, visible, part, row.within);
        if (part === row.name) know(b.text.trimEnd().replace(TIME_TAIL, ''));
      }
    }
  }
  const later: TextBlock[] = [];
  for (const b of rest) {
    const center = centerOf(b);
    const atCenter = (r: Rect) => contains(r, center);
    const i = nicknames.findIndex((r) => center.y >= r.y && center.y < bottom(r) && b.x < right(r) && right(b) > r.x);
    if (i >= 0 && b.height <= 30 * scale && !layout.messages.some(atCenter)) {
      know(b.text);
      const r = nicknames[i]!;
      const box = padded(b, scale);
      // 头像上的字和名字有时认成一行：不往头像那边伸
      const head = layout.avatars.find((a) => right(a) <= r.x + scale && right(a) > box.x && a.y < bottom(r) && bottom(a) > r.y);
      const x = b.x >= r.x ? r.x : Math.min(r.x, Math.max(box.x, head ? right(head) : box.x)), end = right(b) <= right(r) ? right(r) : right(box);
      // 名字只找到半截高的（标题按搜索框那一排的高度找，可能偏了几点），按识字框补齐
      const short = r.height < b.height * 0.75;
      const y = short ? Math.min(r.y, box.y) : r.y;
      const wide = { x, y, width: end - x, height: short ? Math.max(bottom(r), bottom(box)) - y : r.height };
      // 昵称紧贴在气泡上面，边上叠着几个像素是正常的；真伸进旁边的气泡就不扩，伸到挡在前面的窗口上也不扩
      const visible = layout.clients.length ? visibleParts(wide, layout.clients) : [wide];
      if (visible.length === 1 && !layout.messages.some((m) => (intersect(m, wide)?.height ?? 0) > 5 * scale)) nicknames[i] = visible[0]!;
      continue;
    }
    later.push(b);
  }
  const all = [...layout.avatars, ...nicknames, ...previews, ...layout.messages];
  /** 对话区里的头像，不算会话列表那一列和它左边的导航栏。右边再远的是另一个窗口的列表 */
  const talkers = layout.avatars.filter((a) => !layout.rows.some((r) => !r.under && right(a) <= r.name.x + 4 * scale && r.name.x - right(a) < 120 * scale));
  /** 从第一条到最后一条消息的那一片。夹在里面的「？」「😄」也是消息，不会是输入框上面的图标、右上角的三个点 */
  const said = [...talkers, ...layout.messages], talk = said.length ? said.reduce(union) : null;
  const put = (r: Rect, within: Rect[]) => {
    for (const part of within.length ? visibleParts(r, within) : [r]) {
      // OCR 有时把两行并成一个框，保留其它未选中的聊天区域。
      for (const piece of maskPieces(all, part)) if (!coveredBy(extra, piece)) extra.push(piece);
    }
  };
  for (const b of later) {
    const center = centerOf(b), text = b.text.trim();
    const atCenter = (r: Rect) => contains(r, center);
    const body = layout.panels.some((p) => atCenter(p.body));
    if (layout.clients.length ? !layout.clients.some(atCenter) : !body && !layout.panels.some((p) => p.title && atCenter(p.title))) continue;
    // 比头像还宽的不是头像上的字：「信息」的会话名紧贴在头像下面，头像的框偏大时会压到它
    const known = layout.messages.some(atCenter) || layout.previews.some(atCenter) || layout.avatars.some((a) => atCenter(a) && b.width <= a.width);
    // 引用的那一小条开头写着是谁说的，和正文在不在一个气泡里都一样
    const who = on.nickname && !on.message ? text.match(/^(.{1,24}?)\s*[:：]/) : null;
    if (who && [...names].some((n) => who[1]!.startsWith(n))) {
      const at = b.text.indexOf(who[1]!);
      extra.push(...visibleParts(roundOut(matchRect(b, at, at + who[1]!.length, { minPad: 2 * scale })), layout.clients.length ? layout.clients : [roundOut(b)]));
    }
    if (known) continue;
    if (NOTICE.test(text) && text.length <= 120) {
      if (on.nickname) put(padded(b, scale), layout.clients);
      continue;
    }
    const inside = !!talk && atCenter(talk);
    if (chrome(text) && !(inside && /^[^\p{L}\p{N}]+$/u.test(text))) continue;
    const header = layout.headers.some(atCenter) || layout.panels.some((p) => p.title && atCenter(p.title));
    if (header && !titleText(b, scale)) continue;
    const name = header || nameAboveMessage(layout, b, scale);
    // 会话列表头像那一竖列、最左边的导航栏里没有消息，搜索框、图标会认成零碎的字
    if (!name && layout.avatars.some((a) => !talkers.includes(a) && center.x >= a.x && center.x < right(a) && b.width < a.width)) continue;
    // 输入框上面那排图标会被认成「口」「×」这样一个个单字：旁边没有头像，也不是上一行折下来的最后一个字，就不是消息
    if (!name && icons(text) && !inside && !talkers.some((a) => a.y < bottom(b) && bottom(a) > b.y) &&
      !lines.some((o) => o.y < b.y && b.y - bottom(o) < b.height && Math.abs(o.x - b.x) <= 4 * scale)) continue;
    if (name ? on.nickname : on.message) put(padded(b, scale), header && layout.headers.length ? layout.headers : layout.clients);
  }
  return [...patches(), ...extra];
}

function roundOut(r: Rect): Rect {
  const x = Math.floor(r.x), y = Math.floor(r.y);
  return { x, y, width: Math.ceil(right(r)) - x, height: Math.ceil(bottom(r)) - y };
}

export const coveredBy = (patches: Rect[], r: Rect) =>
  patches.some((p) => p.x <= r.x && p.y <= r.y && right(p) >= right(r) && bottom(p) >= bottom(r));
