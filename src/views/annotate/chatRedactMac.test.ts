// 照 macOS 微信的版面画的一组：会话名和红黄绿按钮同一排，列表和聊天区底色只差两个色阶、隔一条 1 点宽的线，
// 窗口能拉得很大。尺寸都是点，乘上倍率画成像素。
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { intersect, type Rect } from '@/views/capture/geometry';
import { grow } from '@/views/capture/multiFrames';

import { redactAnnotations } from './autoRedact';
import { chatLayout, chatLayoutSoon, chatMasks, visibleChats, type ChatLayout } from './chatRedact';
import { defaultToolOptions } from './model';
import { rgbaSource } from './pixels';
import type { TextBlock } from './redact';
import { profileKinds } from './redactProfiles';

const platform = vi.hoisted(() => ({ mac: true }));
vi.mock('@/lib/platform', () => ({ get isMac() { return platform.mac; } }));
vi.mock('@/i18n', () => ({ default: { t: (key: string) => key } }));
vi.mock('@/ui/overlays', () => ({ notify: { success: vi.fn(), info: vi.fn(), error: vi.fn() } }));
beforeEach(() => { platform.mac = true; });

interface Message {
  me?: boolean;
  /** 昵称几个字，不写就是私聊 */
  nick?: number;
  /** `packet`：橙色的红包、转账；`card`：白底细边的名片，名字折成两行 */
  kind?: 'text' | 'image' | 'file' | 'packet' | 'card';
  avatar?: 'color' | 'white';
  words?: number;
}

interface Scene {
  s?: number;
  W?: number;
  H?: number;
  /** 0 = 独立聊天窗口，没有导航栏和列表 */
  list?: number;
  header?: number;
  rows?: number;
  selected?: 'gray' | 'green' | 'none';
  badges?: boolean;
  line?: boolean;
  white?: boolean;
  dark?: boolean;
  messages?: Message[];
  /** 消息往上滚了多少点 */
  scroll?: number;
  /** 前几个是置顶的，下面隔着「折叠置顶聊天」那一条，多高 */
  pins?: number;
  bar?: number;
  /** 摘要一直写到列表右边 */
  long?: boolean;
  /** 对话区的头像多大、离气泡多远 */
  side?: number;
  gap?: number;
  /** 列表里的头像多大 */
  head?: number;
  /** 通讯录：每行只有一个名字，和头像正中间齐平 */
  book?: boolean;
  /** 顶栏里会话名左边对方的头像多大（飞书、「信息」） */
  peer?: number;
  /** 右边开着群成员栏：一格一格的头像，名字在下面，比头像窄 */
  members?: boolean;
  /** 最后再画点别的：按钮、图标，坐标都是点 */
  paint?: (fill: (x: number, y: number, width: number, height: number, color: number) => void) => void;
}

const TEXTS: Message[] = [{ words: 6 }, { me: true, words: 9 }, { words: 14 }, { me: true, words: 4 }, { words: 8 }];
const GROUP: Message[] = [{ nick: 3, words: 12 }, { nick: 2, words: 3 }, { nick: 7, words: 9 }, { me: true, words: 6 }, { nick: 1, words: 5 }];

function mac(o: Scene) {
  const { s = 2, W = 1000, H = 690, list = 250, header = 60, rows = 8, selected = 'gray', badges, line = true, white, dark, messages = TEXTS, scroll = 0, pins = 0, bar = 28, long, side = 36, gap = 10, head: size = 42, book, peer = 0, members, paint } = o;
  const w = Math.round(W * s), h = Math.round(H * s), data = new Uint32Array(w * h);
  const px = (x: number, y: number, width: number, height: number): Rect => {
    const x0 = Math.round(x * s), y0 = Math.round(y * s);
    return { x: x0, y: y0, width: Math.max(1, Math.round((x + width) * s) - x0), height: Math.max(1, Math.round((y + height) * s) - y0) };
  };
  const fill = (x: number, y: number, width: number, height: number, color: number, top = 0) => {
    const r = intersect(px(x, y, width, height), { x: 0, y: Math.round(top * s), width: w, height: h });
    if (r) for (let j = r.y; j < Math.min(h, r.y + r.height); j++) data.fill(color, j * w + r.x, j * w + Math.min(w, r.x + r.width));
  };
  const C = dark
    ? { nav: 0xff2e2e2e, list: 0xff252525, chat: 0xff111111, line: 0xff2a2a2a, ink: 0xffd5d5d5, dim: 0xff8a8a8a, recv: 0xff2c2c2c, search: 0xff333333, sel: 0xff3a3a3a }
    : { nav: 0xffededed, list: 0xfff7f7f7, chat: white ? 0xffffffff : 0xfff5f5f5, line: 0xffe0e0e0, ink: 0xff191919, dim: 0xff9b9b9b, recv: white ? 0xfff0f0f0 : 0xffffffff, search: 0xffe9e9e9, sel: 0xffdedede };
  // 一个字：左边一竖、中间一横，和真的字一样大半是空的
  const text = (x: number, y: number, n: number, size: number, color: number, top = 0): Rect => {
    for (let i = 0; i < n; i++) {
      fill(x + i * size, y, 1.5, size * 0.8, color, top);
      fill(x + i * size, y + size * 0.4, size * 0.7, 1.5, color, top);
    }
    return px(x, y, n * size - size * 0.3, size * 0.8);
  };
  const avatar = (x: number, y: number, size: number, kind: Message['avatar'], i: number, top = 0) => {
    if (kind === 'white') {
      fill(x, y, size, size, 0xffffffff, top);
      fill(x + size * 0.3, y + size * 0.3, size * 0.4, size * 0.4, 0xff222222, top);
    } else {
      fill(x, y, size, size, [0xff995533, 0xff339955, 0xff2288cc][i % 3]!, top);
      fill(x + size * 0.2, y + size * 0.25, size * 0.4, size * 0.3, 0xff33ddee, top);
    }
    return px(x, y, size, size);
  };
  fill(0, 0, W, H, C.chat);
  const nav = list ? 68 : 0, chat = nav + list;
  const out = { heads: [] as Rect[], names: [] as Rect[], previews: [] as Rect[], times: [] as Rect[], talkHeads: [] as Rect[], nicks: [] as Rect[], bodies: [] as Rect[], icons: [] as Rect[], cards: [] as Rect[], members: [] as Rect[] };
  const lights = [0, 1, 2].map((i) => px(12 + i * 20, 12, 12, 12));
  if (list) {
    fill(0, 0, nav, H, C.nav);
    fill(nav, 0, list, H, C.list);
    if (line) fill(chat - 1, 0, 1, H, C.line);
    fill(nav + 12, header / 2 - 14, list - 58, 28, C.search);
    text(nav + 38, header / 2 - 6, 2, 12, C.dim);
    if (pins) {
      fill(nav, header, list - 1, pins * 68 + bar, dark ? 0xff2d2d2d : 0xffececec);
      text(nav + 90, header + pins * 68 + bar / 2 - 5, 6, 11, C.dim);
    }
    for (let i = 0; i < rows; i++) {
      const y = header + i * 68 + (pins && i >= pins ? bar : 0);
      if (y > H) break;
      const on = i === 0 && selected !== 'none';
      if (on) fill(nav, y, list - 1, 68, selected === 'green' ? 0xff68a63d : C.sel);
      const light = on && selected === 'green';
      const visible = (r: Rect) => intersect(r, { x: 0, y: 0, width: w, height: h });
      const head = visible(avatar(nav + 54 - size, y + 34 - size / 2, size, i === 4 ? 'white' : 'color', i));
      if (head) out.heads.push(head);
      // 未读数压在头像右上角，几乎挨着名字
      if (badges) fill(nav + 45, y + 6, 17, 17, 0xff5151fa);
      const name = visible(text(nav + 64, y + (book ? 28 : 16), i === 2 ? 1 : 5, 14, light ? 0xffffffff : C.ink));
      if (name) out.names.push(name);
      if (book) continue;
      const preview = visible(text(nav + 64, y + 40, i === 3 ? 1 : long ? Math.floor((list - 76) / 12) : 10, 12, light ? 0xffffffff : C.dim));
      if (preview) out.previews.push(preview);
      out.times.push(text(chat - 40, y + 18, 3, 9, light ? 0xffffffff : C.dim));
    }
  }
  if (!list || nav) [0xff575fff, 0xff2ebcfe, 0xff40c828].forEach((c, i) => fill(12 + i * 20, 12, 12, 12, c));
  const own = list ? avatar(17, 46, 34, 'color', 1) : null;
  const inputTop = H - 140;
  let y = header + 16 - scroll;
  const seen = (r: Rect) => intersect(r, px(chat, header + 1, W - chat, inputTop - header - 1));
  messages.forEach((m, i) => {
    const top = header + 1, ax = m.me ? W - 20 - side : chat + 20, inset = 20 + side + gap;
    const head = seen(avatar(ax, y, side, m.avatar, i + 1, top));
    if (head) out.talkHeads.push(head);
    let my = y;
    if (m.nick && !m.me) {
      const nick = seen(text(chat + inset, y + 2, m.nick, 12, C.dim, top));
      if (nick) out.nicks.push(nick);
      my += 20;
    }
    let height = 40;
    if (m.kind === 'image') {
      height = 120;
      for (let j = 0; j < 12; j++) fill(m.me ? W - inset - 180 : chat + inset, my + j * 10, 180, 10, 0xff000000 | (0x4a7090 + j * 0x060903), top);
    } else if (m.kind === 'packet' || m.kind === 'card') {
      const packet = m.kind === 'packet', width = packet ? 234 : 220, x = m.me ? W - inset - width : chat + inset, ink = packet ? 0xffffffff : C.ink;
      height = packet ? 88 : 98;
      if (packet) fill(x, my, width, height, 0xff3b9dfa, top);
      else {
        fill(x, my, width, height, C.line, top);
        fill(x + 1, my + 1, width - 2, height - 2, dark ? C.recv : 0xffffffff, top);
      }
      // 左边一个图标，右边上下两行字：和会话列表的一行长得一样
      const icon = packet ? 34 : 44;
      if (packet) {
        fill(x + 14, my + 14, icon, icon, 0xffffffff, top);
        fill(x + 16, my + 16, icon - 4, icon - 4, 0xff3b9dfa, top);
      } else {
        fill(x + 12, my + 12, icon, icon, 0xff3c8cf0, top);
        fill(x + 26, my + 26, 14, 14, 0xffffffff, top);
      }
      for (const [dy, size] of [[16, 15], [packet ? 38 : 37, packet ? 12 : 15]] as const) {
        const words = seen(text(x + icon + 24, my + dy, 7, size, ink, top));
        if (words) out.cards.push(words);
      }
      fill(x + 12, my + height - 28, width - 24, 1, packet ? 0xff8cc4fc : C.line, top);
    } else if (m.kind === 'file') {
      height = 70;
      const x = m.me ? W - inset - 236 : chat + inset;
      fill(x, my, 236, 70, C.line, top);
      fill(x + 1, my + 1, 234, 68, dark ? C.recv : 0xffffffff, top);
      const label = seen(text(x + 12, my + 14, 9, 14, C.ink, top));
      if (label) out.bodies.push(label);
      fill(x + 188, my + 14, 36, 42, 0xff4a57e8, top);
    } else {
      const width = (m.words ?? 5) * 14 + 24, x = m.me ? W - inset - width : chat + inset;
      fill(x, my, width, 40, m.me ? 0xff69ec95 : C.recv, top);
      const body = seen(text(x + 12, my + 14, m.words ?? 5, 14, m.me ? 0xff191919 : C.ink, top));
      if (body) out.bodies.push(body);
    }
    y = my + height + 18;
  });
  // 顶栏和输入框压在消息上面
  fill(chat, 0, W - chat, header, C.chat);
  fill(chat, header, W - chat, 1, C.line);
  const peerHead = peer ? avatar(chat + 14, header / 2 - peer / 2, peer, 'color', 0) : null;
  const title = list ? text(chat + (peer ? peer + 24 : 20), header / 2 - 7, 4, 16, C.ink) : text(W / 2 - 32, header / 2 - 7, 4, 16, C.ink);
  [0, 7, 14].forEach((dx) => fill(W - 40 + dx, header / 2 - 2, 4, 4, C.dim));
  fill(chat, inputTop, W - chat, 140, C.chat);
  fill(chat, inputTop, W - chat, 1, C.line);
  for (let i = 0; i < 4; i++) {
    const x = chat + 18 + i * 36;
    for (const [a, b, c, d] of [[x, inputTop + 12, 20, 1.5], [x, inputTop + 30, 20, 1.5], [x, inputTop + 12, 1.5, 20], [x + 18.5, inputTop + 12, 1.5, 20]] as const) fill(a, b, c, d, C.dim);
    out.icons.push(px(x, inputTop + 12, 20, 20));
  }
  if (members) {
    fill(W - 236, 0, 236, H, C.chat);
    fill(W - 236, 0, 1, H, C.line);
    for (let i = 0; i < 16; i++) {
      const x = W - 222 + (i % 4) * 54, top = 60 + Math.floor(i / 4) * 66;
      avatar(x, top, 36, 'color', i);
      out.members.push(text(x + 5, top + 41, 3, 10, C.dim));
    }
  }
  paint?.(fill);
  const full: Rect = { x: 0, y: 0, width: w, height: h };
  const src = rgbaSource(w, h, new Uint8ClampedArray(data.buffer));
  // 整块读得快一点：测试里有几千点高的图
  src.pixels = (r, step = 1, stepY = step) => {
    // 截图的像素源按下标取数，小数读到的是黑的
    if (![r.x, r.y, r.width, r.height, step, stepY].every(Number.isInteger)) throw new Error(`坐标带小数：${JSON.stringify(r)}`);
    const width = Math.ceil(r.width / step), part = new Uint32Array(width * Math.ceil(r.height / stepY));
    for (let j = 0, i = 0; j < r.height; j += stepY) for (let k = 0; k < r.width; k += step, i++) part[i] = data[(r.y + j) * w + r.x + k]!;
    return part;
  };
  const session = (appName = '微信') => ({
    monitor: { bounds: full, workArea: full, scaleFactor: s, isPrimary: true, id: 1, name: 'test' },
    windows: [{ appName, title: '', processId: 1, handle: 1, zOrder: 0, children: [], bounds: full }],
  });
  return { ...out, src, full, session, title, peerHead, own, lights, s, px, chat, header, list, nav, inputTop, listOnly: px(nav, header, list - 1, H - header), talkOnly: px(chat + 1, header + 2, W - chat - 2, inputTop - header - 4) };
}

/**
 * 把几个窗口摆到一张桌面上，前面的在上面。`p` 是聊天窗口；没有的是别的软件：白底黑字（`dark` 反过来），四周一圈阴影。
 * 返回的 `at` 把窗口里的位置换算到桌面上
 */
function desktop(s: number, W: number, H: number, wins: { app: string; x: number; y: number; w?: number; h?: number; dark?: boolean; p?: ReturnType<typeof mac> }[]) {
  const w = W * s, h = H * s, data = new Uint32Array(w * h).fill(0xffb08040), full: Rect = { x: 0, y: 0, width: w, height: h };
  const bounds = wins.map((o) => ({ x: o.x * s, y: o.y * s, width: o.p?.full.width ?? o.w! * s, height: o.p?.full.height ?? o.h! * s }));
  for (const [i, o] of [...wins.entries()].reverse()) {
    const b = bounds[i]!, clip = intersect(b, full)!;
    if (o.p) {
      const part = o.p.src.pixels({ x: clip.x - b.x, y: clip.y - b.y, width: clip.width, height: clip.height });
      for (let y = 0; y < clip.height; y++) data.set(part.subarray(y * clip.width, (y + 1) * clip.width), (clip.y + y) * w + clip.x);
      continue;
    }
    for (let ring = 8; ring > 0; ring--) {
      const edge = intersect(grow(b, ring * s), full)!, dark = (c: number) => Math.round((c & 255) * 0.985) | (Math.round(((c >> 8) & 255) * 0.985) << 8) | (Math.round(((c >> 16) & 255) * 0.985) << 16) | 0xff000000;
      for (let y = edge.y; y < edge.y + edge.height; y++) for (let x = edge.x; x < edge.x + edge.width; x++) data[y * w + x] = dark(data[y * w + x]!);
    }
    for (let y = clip.y; y < clip.y + clip.height; y++) data.fill(o.dark ? 0xff202020 : 0xffffffff, y * w + clip.x, y * w + clip.x + clip.width);
    for (let y = clip.y + 12 * s; y < clip.y + clip.height - 14 * s; y += 24 * s) for (let x = clip.x + 10 * s; x < clip.x + clip.width - 14 * s; x += 14 * s) for (let j = 0; j < 12 * s; j++) data.fill(o.dark ? 0xffd0d0d0 : 0xff202020, (y + j) * w + x, (y + j) * w + x + 2 * s);
  }
  const src = rgbaSource(w, h, new Uint8ClampedArray(data.buffer));
  src.pixels = (r, step = 1, stepY = step) => {
    const width = Math.ceil(r.width / step), part = new Uint32Array(width * Math.ceil(r.height / stepY));
    for (let j = 0, i = 0; j < r.height; j += stepY) for (let k = 0; k < r.width; k += step, i++) part[i] = data[(r.y + j) * w + r.x + k]!;
    return part;
  };
  const session = {
    monitor: { bounds: full, workArea: full, scaleFactor: s, isPrimary: true, id: 1, name: 'test' },
    windows: wins.map((o, i) => ({ appName: o.app, title: '', processId: i, handle: i, zOrder: i, children: [], bounds: bounds[i]! })),
  };
  return { src, full, session, at: (i: number, list: Rect[]) => list.map((r) => ({ ...r, x: r.x + bounds[i]!.x, y: r.y + bounds[i]!.y })), bounds };
}

const covered = (rects: Rect[], r: Rect) => {
  // 几块拼起来盖住也算：逐列检查，每一列上下都要盖全
  for (let x = r.x; x < r.x + r.width; x++) {
    let y = r.y;
    for (let grown = true; grown && y < r.y + r.height;) {
      grown = false;
      for (const m of rects) if (x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height) {
        y = m.y + m.height;
        grown = true;
      }
    }
    if (y < r.y + r.height) return false;
  }
  return true;
};
const touched = (rects: Rect[], r: Rect) => rects.some((m) => intersect(m, r));
const inside = (list: Rect[], clip: Rect) => list.map((r) => intersect(r, clip)).filter((r): r is Rect => !!r && r.width > 3 && r.height > 3);
const only = (layout: ChatLayout, kinds: string[], blocks: TextBlock[] = []) => chatMasks(layout, blocks, layout.scale, kinds);
const block = (r: Rect, text: string, extra: Partial<TextBlock> = {}): TextBlock => ({ ...r, text, ...extra });

describe('会话列表', () => {
  it.each([249, 250, 251, 252])('列表宽 %s 点，分界线只有 1 点宽、两边只差两个色阶，每一行的名字和摘要都盖全', (list) => {
    for (const s of [1, 2]) {
      const p = mac({ s, list });
      for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [p.full], s, session);
        const names = only(layout, ['nickname']), previews = only(layout, ['preview']), heads = only(layout, ['avatar']);
        for (const r of p.names) expect(covered(names, r), JSON.stringify({ s, r, names })).toBe(true);
        for (const r of p.previews) expect(covered(previews, r), JSON.stringify({ s, r, previews })).toBe(true);
        for (const r of p.heads) expect(covered(heads, r), JSON.stringify({ s, r, heads })).toBe(true);
        // 聊天区的字一个都不能算成摘要
        for (const r of p.bodies) expect(touched([...names, ...previews, ...heads], r)).toBe(false);
      }
    }
  });

  it('没有画分界线，只有两个色阶的差别时也能分栏', () => {
    const p = mac({ line: false });
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    for (const r of p.previews) expect(covered(layout.previews, r)).toBe(true);
    expect(layout.previews.every((r) => r.x + r.width <= p.chat * 2 + 4)).toBe(true);
  });

  it.each(['gray', 'green', 'none'] as const)('只截列表，选中行是 %s 时也盖全，有没有窗口信息都一样', (selected) => {
    const p = mac({ selected });
    for (const session of [p.session(), undefined]) {
      const layout = chatLayout(p.src, [p.listOnly], 2, session);
      expect(layout.hint).toBe(true);
      for (const r of inside(p.names, p.listOnly)) expect(covered(layout.nicknames, r)).toBe(true);
      for (const r of inside(p.previews, p.listOnly)) expect(covered(layout.previews, r)).toBe(true);
    }
  });

  it.each([1, 2])('只有 %s 个会话，带不带未读数字都要盖住', (rows) => {
    for (const badges of [false, true]) {
      for (const s of [1, 2]) {
        const p = mac({ s, rows, badges, messages: TEXTS.slice(0, 2) });
        const layout = chatLayout(p.src, [p.full], s, p.session());
        for (const r of p.heads) expect(covered(layout.avatars, r), JSON.stringify({ s, badges, r, a: layout.avatars })).toBe(true);
        for (const r of p.names) expect(covered(layout.nicknames, r), JSON.stringify({ s, badges, r, n: layout.nicknames })).toBe(true);
        for (const r of p.previews) expect(covered(layout.previews, r), JSON.stringify({ s, badges, r, p: layout.previews })).toBe(true);
      }
    }
  });

  // 第五个会话是浅色头像：置顶 4 个时它紧挨着窄条下面，5 个时紧挨着上面
  it.each([1, 3, 4, 5, 6])('置顶 %s 个，下面隔着「折叠置顶聊天」那一条：上下两截都对得准，三类各盖各的', (pins) => {
    for (const s of [1, 2]) for (const bar of [24, 30]) for (const dark of [false, true]) {
      const p = mac({ s, H: 860, rows: 11, pins, bar, dark }), search = p.px(p.nav + 12, 16, p.list - 58, 28), strip = p.px(p.nav + 90, p.header + pins * 68 + bar / 2 - 5, 66, 11);
      for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [p.full], s, session), where = JSON.stringify({ s, bar, dark, win: !!session });
        const names = only(layout, ['nickname']), previews = only(layout, ['preview']), heads = only(layout, ['avatar']);
        for (const r of p.heads) expect(covered(heads, r), where).toBe(true);
        for (const r of p.names) expect(covered(names, r), where).toBe(true);
        for (const r of p.previews) expect(covered(previews, r), where).toBe(true);
        for (const r of p.previews) expect(touched(names, r), where).toBe(false);
        for (const r of p.names) expect(touched(previews, r), where).toBe(false);
        // 导航栏上自己的头像和第一行差不多高，不能把搜索框和这一行的字当成它的
        expect(touched([...names, ...previews, ...heads], search), where).toBe(false);
        // 窄条上的字谁的列表都有，右边的箭头会认成别的字
        expect(touched(only(layout, ['nickname', 'preview', 'message'], [block(strip, '折叠置顶聊天ヘ')]), strip), where).toBe(false);
      }
    }
  });

  it('行距和头像大小的比例偏大偏小都量得准，不会按行距的一半去推', () => {
    // 行距都是 68 点，改头像大小：行距是头像的 1.48 到 2.27 倍
    for (const head of [30, 34, 38, 46]) for (const s of [1, 2]) {
      const p = mac({ s, head });
      const layout = chatLayout(p.src, [p.full], s, p.session()), where = JSON.stringify({ head, s });
      for (const r of p.names) expect(covered(only(layout, ['nickname']), r), where).toBe(true);
      for (const r of p.previews) expect(covered(only(layout, ['preview']), r), where).toBe(true);
      expect(layout.rows.length, where).toBeLessThanOrEqual(p.heads.length + 1);
    }
  });

  it.each([450, 500])('列表拖到 %s 点宽，长摘要也盖到底；只有两个会话也一样', (list) => {
    for (const s of [1, 2]) for (const rows of [2, 9]) {
      const p = mac({ s, W: 1200, list, rows, long: true });
      for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [p.full], s, session), where = JSON.stringify({ s, rows, win: !!session });
        for (const r of p.previews) expect(covered(only(layout, ['preview']), r), where).toBe(true);
        for (const r of p.names) expect(covered(only(layout, ['nickname']), r), where).toBe(true);
        for (const r of p.bodies) expect(touched(only(layout, ['nickname', 'preview', 'avatar']), r), where).toBe(false);
      }
      // 搜索框、它旁边的加号也在顶栏那一条里，不是会话名
      expect(touched(chatLayout(p.src, [p.full], s, p.session()).nicknames, p.px(p.nav, 0, list - 2, p.header - 4))).toBe(false);
    }
  });

  it('左上角的红黄绿按钮、搜索框都不算头像和消息，自己的头像要盖', () => {
    for (const dark of [false, true]) {
      const p = mac({ dark });
      const layout = chatLayout(p.src, [p.full], 2, p.session());
      for (const r of p.lights) expect(touched(layout.patches, r)).toBe(false);
      expect(touched(layout.patches, p.px(p.nav + 14, 18, 120, 24))).toBe(false);
      expect(covered(layout.avatars, p.own!)).toBe(true);
    }
  });

  it('识字把名字断不开的整行补齐，到分界线和时间为止', () => {
    const p = mac({});
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    // 「夜航船（示例群）」后半截颜色太浅、像素没找到：识字框是完整的
    const row = p.names[1]!, long = { ...row, width: row.width + 90 };
    expect(covered(only(layout, ['nickname'], [block(long, '夜航船（示例群）')]), long)).toBe(true);
    // 名字和时间并成一行：只盖到名字
    const time = p.times[1]!, merged = { ...row, width: time.x + time.width - row.x };
    const cut = only(layout, ['nickname'], [block(merged, '示例名字很长 10:24')]);
    expect(covered(cut, row)).toBe(true);
    expect(touched(cut, { ...time, x: time.x + 20, width: 20 })).toBe(false);
    // 左右两栏并成一行也不能盖到聊天区去
    const across = { ...p.previews[2]!, width: 900 };
    expect(only(layout, ['preview'], [block(across, '摘要和右边的正文')]).every((r) => r.x + r.width <= p.chat * 2 + 4)).toBe(true);
  });
});

describe('窗口大小和倍率', () => {
  it.each([[1200, 800], [1400, 1000], [1440, 870], [1728, 1050]])('%s×%s 点的窗口不会因为取点变稀而漏', (W, H) => {
    const p = mac({ W, H, rows: 20, messages: GROUP });
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    for (const r of [...p.heads, ...p.talkHeads]) expect(covered(layout.avatars, r)).toBe(true);
    for (const r of [...p.names, ...p.nicks]) expect(covered(layout.nicknames, r), JSON.stringify(r)).toBe(true);
    for (const r of p.previews) expect(covered(layout.previews, r)).toBe(true);
  });

  it('很长的截图从头到尾都盖住，一次不读整张；提示只看前几段', async () => {
    const many = Array.from({ length: 16 }, () => GROUP).flat();
    const p = mac({ W: 540, H: 6200, list: 0, messages: many });
    const read = vi.fn(p.src.pixels);
    p.src.pixels = read;
    const layout = chatLayout(p.src, [p.full], 2);
    expect(p.talkHeads.length).toBeGreaterThan(60);
    for (const r of p.talkHeads) expect(covered(layout.avatars, r), JSON.stringify(r)).toBe(true);
    for (const r of p.nicks) expect(covered(layout.nicknames, r), JSON.stringify(r)).toBe(true);
    for (const r of p.bodies) expect([...layout.avatars, ...layout.nicknames, ...layout.previews].filter((m) => intersect(m, r)), JSON.stringify(r)).toEqual([]);
    expect(Math.max(...read.mock.calls.map(([r]) => r.height))).toBeLessThanOrEqual(2400);
    const peek = await chatLayoutSoon(p.src, [p.full], 2, undefined, true);
    expect(peek.hint).toBe(true);
    expect(peek.avatars.length).toBeLessThan(layout.avatars.length);
  });

  it('分块算和一口气算的结果一样', async () => {
    const p = mac({ messages: GROUP });
    for (const session of [p.session(), undefined]) {
      expect(await chatLayoutSoon(p.src, [p.full], 2, session)).toEqual(chatLayout(p.src, [p.full], 2, session));
    }
  });

  it('不知道图是几倍时，和告诉它真倍率找到的一样多；只截了几条消息的也不会挑错', () => {
    for (const s of [1, 2, 3]) {
      const p = mac({ s });
      for (const clip of [p.full, p.talkOnly, p.px(p.chat + 6, p.header + 60, p.full.width / s - p.chat - 12, 190)]) {
        const known = chatLayout(p.src, [clip], s), guessed = chatLayout(p.src, [clip], null);
        expect(guessed.scale, JSON.stringify(clip)).toBe(s);
        expect(guessed.patches).toEqual(known.patches);
        expect(guessed.avatars.length).toBeGreaterThan(1);
      }
    }
  });
});

describe('对话区', () => {
  it('群里带昵称的消息，只开昵称和摘要时正文一个像素都不盖', () => {
    for (const s of [1, 2]) for (const dark of [false, true]) {
      const p = mac({ s, dark, messages: GROUP });
      for (const clip of [p.full, p.talkOnly]) for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [clip], s, session);
        const names = only(layout, ['nickname']), rest = only(layout, ['avatar', 'preview']);
        for (const r of inside(p.nicks, clip)) expect(covered(names, r), JSON.stringify({ s, dark, r, names })).toBe(true);
        for (const r of inside(p.bodies, clip)) expect(touched([...names, ...rest], r)).toBe(false);
      }
    }
  });

  it('图片、文件旁边的头像左右两边都要盖，有没有昵称都一样', () => {
    for (const nick of [undefined, 3]) {
      const messages: Message[] = [{ nick, words: 5 }, { nick, kind: 'image' }, { me: true, kind: 'file' }, { me: true, kind: 'image' }, { nick, kind: 'file' }, { me: true, words: 3 }];
      const p = mac({ H: 1000, messages });
      for (const clip of [p.full, p.talkOnly]) {
        const layout = chatLayout(p.src, [clip], 2, p.session());
        for (const r of inside(p.talkHeads, clip)) expect(covered(layout.avatars, r), JSON.stringify({ r, a: layout.avatars })).toBe(true);
        for (const r of inside(p.nicks, clip)) expect(covered(layout.nicknames, r), JSON.stringify({ r, n: layout.nicknames })).toBe(true);
      }
    }
  });

  it('连着几个红包、名片不是会话列表：里面的字不算名字和摘要，前后收到的气泡还是气泡', () => {
    for (const kind of ['packet', 'card'] as const) for (const nick of [undefined, 3]) for (const s of [1, 2]) for (const list of [250, 0]) {
      const cards = Array.from({ length: 3 }, (): Message => ({ nick, kind }));
      // 窄窗口里名片贴着左边，更像只截了列表
      const p = mac({ s, H: 960, W: list ? 1000 : 400, list, messages: [{ nick, words: 5 }, ...cards, { nick, words: 4 }, { me: true, words: 6 }] });
      for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [p.full], s, session), where = JSON.stringify({ kind, nick, s, list, win: !!session });
        const rest = only(layout, ['avatar', 'nickname', 'preview']);
        for (const r of p.cards) expect(touched(rest, r), where).toBe(false);
        for (const r of p.bodies) expect(covered(only(layout, ['message']), r), where).toBe(true);
        for (const r of p.talkHeads) expect(covered(only(layout, ['avatar']), r), where + JSON.stringify({ r, a: layout.avatars })).toBe(true);
        for (const r of p.nicks) expect(covered(only(layout, ['nickname']), r), where + JSON.stringify({ r, n: layout.nicknames })).toBe(true);
        // 单独一张名片也不算
        if (kind === 'packet') continue;
        const one = mac({ s, W: 400, list: 0, messages: [{ words: 3 }, { kind }, { me: true, words: 6 }] }), alone = chatLayout(one.src, [one.full], s, session && one.session());
        for (const r of one.cards) expect(touched(only(alone, ['avatar', 'nickname', 'preview']), r), where).toBe(false);
        for (const r of one.talkHeads) expect(covered(alone.avatars, r), where).toBe(true);
      }
    }
  });

  it('倍率不是整数时，图片、文件旁边的昵称和头像也要盖', () => {
    const messages: Message[] = [{ nick: 3, words: 5 }, { nick: 4, kind: 'image' }, { me: true, words: 4 }, { nick: 2, kind: 'file' }, { nick: 5, kind: 'image', avatar: 'white' }];
    for (const s of [1.25, 1.5, 1.75, 2.5]) for (const side of [35, 36, 39]) for (const white of [false, true]) {
      const p = mac({ s, H: 900, side, white, messages });
      const layout = chatLayout(p.src, [p.full], s, p.session()), where = JSON.stringify({ s, side, white });
      expect(layout.failed, where).toBeUndefined();
      for (const r of p.talkHeads) expect(covered(layout.avatars, r), where).toBe(true);
      for (const r of p.nicks) expect(covered(layout.nicknames, r), where).toBe(true);
      for (const r of layout.patches) expect([r.x, r.y, r.width, r.height].every(Number.isInteger), where).toBe(true);
    }
  });

  it('对方的头像和背景一个颜色，头像大小、离气泡远近怎么变都盖得住', () => {
    const pale = (m: Message): Message => ({ ...m, avatar: m.me ? 'color' : 'white' });
    for (const s of [1, 2]) for (const side of [34, 36, 40]) for (const gap of [6, 8, 10, 12]) {
      const p = mac({ s, side, gap, white: true, messages: TEXTS.map(pale) });
      const layout = chatLayout(p.src, [p.full], s, p.session());
      // 白底落在白背景上，边在哪看不出来，差一两个点不要紧：看得见的是中间那一块
      for (const r of p.talkHeads) expect(covered(layout.avatars, grow(r, -Math.round(r.width * 0.15))), JSON.stringify({ s, side, gap, r, a: layout.avatars })).toBe(true);
    }
    // 旁边是白底细边的卡片：边只有一个点宽，和聊天区又是一个颜色
    for (const s of [1, 2]) {
      const p = mac({ s, H: 900, white: true, messages: [{ words: 6 }, { kind: 'card' }, { kind: 'file' }, { me: true, words: 4 }, { kind: 'card' }].map((m) => pale(m as Message)) });
      const layout = chatLayout(p.src, [p.full], s, p.session());
      for (const r of p.talkHeads) expect(covered(layout.avatars, grow(r, -Math.round(r.width * 0.15))), JSON.stringify({ s, r, a: layout.avatars })).toBe(true);
    }
  });

  it('只截了聊天区，一条条消息的头像凑巧等距，也不是会话列表', () => {
    for (const s of [1, 2]) for (const kind of ['file', 'card'] as const) for (const W of [620, 1000]) {
      const p = mac({ s, W, H: 1000, list: 210, messages: [{ words: 3 }, { kind }, { kind }, { kind }, { words: 3 }, { me: true, words: 5 }] });
      for (const session of [p.session(), undefined]) {
        const layout = chatLayout(p.src, [p.talkOnly], s, session), where = JSON.stringify({ s, kind, W, win: !!session });
        expect(layout.rows, where).toEqual([]);
        for (const r of inside(p.talkHeads, p.talkOnly)) expect(covered(layout.avatars, r), where).toBe(true);
        for (const r of [...inside(p.bodies, p.talkOnly), ...p.cards]) expect(touched(only(layout, ['avatar', 'nickname', 'preview']), r), where).toBe(false);
      }
    }
  });

  it('一条气泡都没有、全是图片的对话', () => {
    const p = mac({ H: 900, messages: [{ kind: 'image' }, { me: true, kind: 'image' }, { kind: 'image' }, { me: true, kind: 'image' }] });
    for (const session of [p.session(), undefined]) {
      const layout = chatLayout(p.src, [p.talkOnly], 2, session);
      for (const r of inside(p.talkHeads, p.talkOnly)) expect(covered(layout.avatars, r), JSON.stringify({ r, a: layout.avatars })).toBe(true);
    }
  });

  it('白头像落在白底聊天区，只看得见中间的图案，也按整个头像盖', () => {
    const p = mac({ white: true, messages: [{ avatar: 'white', nick: 2, words: 6 }, { me: true, words: 5 }, { avatar: 'white', nick: 2, words: 3 }, { avatar: 'color', nick: 3, words: 4 }] });
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    for (const r of p.talkHeads) expect(covered(layout.avatars, r), JSON.stringify({ r, a: layout.avatars })).toBe(true);
    for (const r of p.nicks) expect(covered(layout.nicknames, r)).toBe(true);
  });

  it('开着聊天正文时，时间、搜索、三个点和输入框上的图标不盖，正文照旧', () => {
    const p = mac({});
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    const clock = p.px(p.chat + 300, 300, 70, 14), dots = p.px(960, 28, 18, 5), search = p.px(p.nav + 38, 24, 24, 12), loose = p.px(p.chat + 90, 505, 60, 14);
    const blocks = [block(clock, '昨天 18:30'), block(dots, '•••'), block(search, 'Q 搜索'), ...p.times.map((r) => block(r, '10:24')), ...p.icons.map((r) => block(r, '回')), ...p.bodies.map((r) => block(r, '今天下午有空吗')), block(loose, '没有气泡的一行')];
    const masks = only(layout, ['message'], blocks);
    for (const r of [clock, dots, search, ...p.times, p.icons[0]!]) expect(touched(masks, r), JSON.stringify(r)).toBe(false);
    for (const r of [...p.bodies, loose]) expect(covered(masks, r)).toBe(true);
    // 一排图标连着认成了一行
    const bar = { ...p.icons[0]!, width: p.icons[3]!.x + p.icons[3]!.width - p.icons[0]!.x };
    for (const text of ['•口x口', '◎口 xロ', 'G×口 コ']) expect(touched(only(layout, ['message'], [block(bar, text)]), bar), text).toBe(false);
  });

  it('高档：折行后只剩一个字的最后一行、夹在消息中间的「？」也要盖', () => {
    const p = mac({ messages: TEXTS.slice(0, 3) });
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    // 没认出气泡的卡片，标题折成两行；它在最后一条消息下面
    const first = p.px(p.chat + 300, 420, 200, 16), last = p.px(p.chat + 300, 440, 14, 16), mark = p.px(p.chat + 300, 130, 10, 16);
    const blocks = [block(first, '今天的草莓很新鲜，满三件包'), block(last, '邮'), block(mark, '？'), ...p.icons.map((r) => block(r, '口'))];
    const masks = only(layout, ['message'], blocks);
    for (const r of [first, last, mark]) expect(covered(masks, r), JSON.stringify(r)).toBe(true);
    for (const r of p.icons) expect(touched(masks, r)).toBe(false);
  });

  it('顶栏矮，分隔线和滚上来的消息也在那一条里时，会话名照样按像素找得到', () => {
    for (const header of [42, 44, 48]) for (const s of [1, 2]) {
      const p = mac({ s, header, scroll: 20 });
      expect(covered(chatLayout(p.src, [p.full], s, p.session()).nicknames, p.title), JSON.stringify({ header, s })).toBe(true);
    }
  });

  it('系统提示里的名字、引用开头的名字按昵称盖，后面的正文留着', () => {
    const p = mac({ messages: GROUP });
    const layout = chatLayout(p.src, [p.full], 2, p.session());
    const notice = p.px(p.chat + 200, 470, 240, 14), quote = p.px(p.chat + 90, 505, 210, 14);
    const chars = Array.from('示例阿木：先把周五的排期定下来', (_, i) => ({ x: quote.x + i * 28, y: quote.y, width: 26, height: quote.height }));
    const blocks = [block(p.names[1]!, '示例阿木'), block(notice, '"墨墨"邀请"一"加入了群聊'), block(quote, '示例阿木：先把周五的排期定下来', { chars })];
    const masks = only(layout, ['nickname'], blocks);
    expect(covered(masks, notice)).toBe(true);
    expect(covered(masks, { ...quote, width: 4 * 28 - 2 })).toBe(true);
    expect(masks.filter((m) => intersect(m, { ...quote, x: quote.x + 6 * 28, width: 100 }))).toEqual([]);
    expect(touched(only(layout, ['avatar', 'preview'], blocks), notice)).toBe(false);
  });
});

describe('不止一个窗口', () => {
  const MEDIUM = ['avatar', 'nickname', 'preview'];

  it('微信和 QQ 左右并排，各有各的会话列表，两边都要盖', () => {
    for (const s of [1, 2]) {
      const left = mac({ s, W: 760, list: 230 }), right = mac({ s, W: 760, list: 260, dark: s === 2, messages: GROUP });
      const d = desktop(s, 1600, 760, [{ app: 'QQ', x: 800, y: 40, p: right }, { app: '微信', x: 20, y: 20, p: left }]);
      const layout = chatLayout(d.src, [d.full], s, d.session);
      const names = only(layout, ['nickname']), previews = only(layout, ['preview']), heads = only(layout, ['avatar']);
      for (const [i, p] of [[0, right], [1, left]] as const) {
        for (const r of d.at(i, [...p.names, p.title])) expect(covered(names, r), JSON.stringify({ s, i, r })).toBe(true);
        for (const r of d.at(i, p.previews)) expect(covered(previews, r), JSON.stringify({ s, i, r })).toBe(true);
        for (const r of d.at(i, [...p.heads, ...p.talkHeads, p.own!])) expect(covered(heads, r), JSON.stringify({ s, i, r })).toBe(true);
        for (const r of d.at(i, p.bodies)) expect(touched(only(layout, MEDIUM), r)).toBe(false);
      }
    }
  });

  it('列表右下角、左下角、中间被别的窗口挡住，露着的行照样盖，前面的窗口一点不盖', () => {
    const p = mac({ messages: GROUP });
    const alone = mac({ W: 420, H: 520, list: 0, messages: TEXTS });
    // 白底的文档压住右下角、左下角、中间一条；从微信里拉出来的独立聊天窗口压住右下角
    const fronts = [
      { app: '备忘录', x: 190, y: 300, w: 560, h: 420 }, { app: '终端', x: 190, y: 300, w: 560, h: 420, dark: true }, { app: '终端', x: 0, y: 340, w: 230, h: 380, dark: true },
      { app: '备忘录', x: 110, y: 240, w: 420, h: 150 }, { app: '终端', x: 122, y: 300, w: 520, h: 420, dark: true }, { app: '微信', x: 200, y: 290, p: alone },
    ];
    for (const front of fronts) {
      const d = desktop(2, 1040, 720, [front, { app: '微信', x: 20, y: 20, p }]), hole = d.bounds[0]!;
      const layout = chatLayout(d.src, [d.bounds[1]!], 2, d.session), at = JSON.stringify(front.p ? 'alone' : front);
      // 露着一大半的才算，压着边的那一点点不管
      const open = (list: Rect[]) => d.at(1, list).filter((r) => !intersect(r, hole));
      const masks = only(layout, MEDIUM);
      for (const r of open(p.names)) expect(covered(masks, r), at + JSON.stringify(r)).toBe(true);
      for (const r of open(p.previews)) expect(covered(masks, r), at + JSON.stringify(r)).toBe(true);
      for (const r of open(p.heads)) expect(covered(masks, r), at + JSON.stringify(r)).toBe(true);
      for (const r of open(p.bodies)) expect(touched(masks, r), at).toBe(false);
      if (!front.p) expect(touched(masks, hole), at).toBe(false);
    }
  });

  it('拉出来的独立聊天窗口压在主窗口的会话列表上：中档不盖它的正文和输入框图标，压着边的会话照样盖', () => {
    for (const s of [1, 2]) for (const [x, y] of [[110, 170], [150, 236]] as const) {
      const p = mac({ s, messages: GROUP }), alone = mac({ s, W: 420, H: 480, list: 0, messages: TEXTS });
      const d = desktop(s, 1040, 720, [{ app: '微信', x, y, p: alone }, { app: '微信', x: 20, y: 20, p }]), hole = d.bounds[0]!, where = JSON.stringify({ s, x, y });
      const front = [...d.at(0, alone.bodies).map((r) => block(r, '好的收到')), ...d.at(0, alone.icons).map((r) => block(r, '口'))];
      const open = (list: Rect[]) => d.at(1, list).filter((r) => !intersect(r, hole));
      const back = open([...p.names, ...p.previews]).map((r) => block(r, '示例名字'));
      const masks = only(chatLayout(d.src, [d.bounds[1]!], s, d.session), MEDIUM, [...front, ...back]);
      for (const r of front) expect(touched(masks, r), where + JSON.stringify(r)).toBe(false);
      for (const r of back) expect(covered(masks, r), where + JSON.stringify(r)).toBe(true);
    }
  });

  it('前面窗口的边正好从一行字中间切过：接长以后也不伸到前面的窗口上', () => {
    // 上面露着一条，左边露着一块；这一行的摘要两块里都有
    const within = [{ x: 0, y: 0, width: 300, height: 210 }, { x: 0, y: 210, width: 120, height: 190 }], front = { x: 120, y: 210, width: 180, height: 190 };
    const layout: ChatLayout = {
      scale: 1, clients: within, headers: [], avatars: [], nicknames: [], previews: [{ x: 74, y: 203, width: 40, height: 14 }], messages: [], patches: [], panels: [], hint: true,
      rows: [{ name: { x: 74, y: 170, width: 220, height: 28 }, preview: { x: 74, y: 198, width: 220, height: 28 }, within }],
    };
    const masks = only(layout, ['preview'], [block({ x: 74, y: 202, width: 190, height: 16 }, '下周二之前给你结果')]);
    expect(covered(masks, { x: 76, y: 203, width: 180, height: 6 })).toBe(true);
    expect(covered(masks, { x: 76, y: 203, width: 40, height: 12 })).toBe(true);
    expect(touched(masks, front), JSON.stringify(masks)).toBe(false);
  });
});

describe('一行字的名字', () => {
  it('通讯录：旁边只有一个名字，也按昵称盖；浅色头像轮廓连不出来的一行靠识字补', () => {
    for (const s of [1, 2]) for (const dark of [false, true]) {
      const p = mac({ s, dark, book: true, messages: [], selected: 'none' }), white = p.names[4]!;
      for (const [clip, session] of [[p.full, p.session()], [p.listOnly, p.session()]] as const) {
        const layout = chatLayout(p.src, [clip], s, session);
        const masks = only(layout, ['avatar', 'nickname'], inside(p.names, clip).map((r) => block(r, '示例名字')));
        for (const r of inside([...p.names, ...p.heads.filter((_, i) => i !== 4)], clip)) expect(covered(masks, r), JSON.stringify({ s, dark, clip, r })).toBe(true);
        expect(covered(only(layout, ['nickname'], [block(white, '示例名字')]), white)).toBe(true);
      }
    }
  });

  it('歌单、文件、后台菜单和通讯录长得一样，不知道窗口时不提示也不盖', () => {
    for (const s of [1, 2]) for (const head of [32, 36, 42]) {
      const p = mac({ s, head, book: true, messages: [], selected: 'none' });
      expect(chatLayout(p.src, [p.full], s), JSON.stringify({ s, head })).toMatchObject({ hint: false, patches: [] });
    }
  });

  it('聊天软件里的设置页、工作台、表情面板：图标比头像小，或者一排铺满，都不是名单', () => {
    const color = (i: number) => [0xff995533, 0xff339955, 0xff2288cc][i % 3]!;
    for (const s of [1, 2]) {
      const p = mac({ s, head: 30, book: true, messages: [], selected: 'none' }), settings = chatLayout(p.src, [p.full], s, p.session('Telegram'));
      for (const r of p.names) expect(touched(only(settings, ['avatar', 'nickname', 'preview'], [block(r, '示例设置')]), r), JSON.stringify({ s, r })).toBe(false);
      // 工作台：一排六个，名字在图标下面
      const icons: Rect[] = [], grid = (x0: number, y0: number, cols: number, rows: number, pitch: number, size: number, words: boolean) => (fill: (x: number, y: number, w: number, h: number, c: number) => void) => {
        for (let i = 0; i < cols * rows; i++) {
          const x = x0 + (i % cols) * pitch, y = y0 + Math.floor(i / cols) * (words ? 84 : pitch);
          // 表情都是黄的
          fill(x, y, size, size, words ? color(i) : 0xff33ccff);
          fill(x + size * 0.2, y + size * 0.25, size * 0.4, size * 0.3, words ? 0xff33ddee : 0xff204060);
          if (words) for (let k = 0; k < 3; k++) fill(x + 5 + k * 10, y + size + 6, 1.5, 8, 0xff555555);
          icons.push({ x: x * s, y: y * s, width: size * s, height: size * s });
        }
      };
      const bench = mac({ s, list: 0, H: 640, messages: [], paint: grid(110, 80, 7, 5, 118, 40, true) });
      const emoji = mac({ s, messages: [], paint: grid(520, 200, 11, 6, 40, 30, false) });
      for (const q of [bench, emoji]) {
        const heads = only(chatLayout(q.src, [q.full], s, q.session('飞书')), ['avatar', 'nickname']);
        // 没有消息的页面上，最靠左的那一列一直会当成头像，不看它
        for (const [i, r] of icons.splice(0, q === bench ? 35 : 66).entries()) if (q !== bench || i % 7) expect(touched(heads, r), JSON.stringify({ s, bench: q === bench, r })).toBe(false);
      }
    }
  });

  it('手机上的「设置」也是一列图标加一行字，不知道窗口时不算', () => {
    const p = mac({ W: 390, H: 844, list: 389, header: 60, rows: 10, book: true, messages: [], selected: 'none' });
    expect(chatLayout(p.src, [p.full], 2).nicknames).toEqual([]);
  });

  it('群成员栏：名字在头像下面，比头像还窄，中档高档都要盖', () => {
    for (const s of [1, 2]) {
      const p = mac({ s, W: 1200, members: true, messages: GROUP });
      const layout = chatLayout(p.src, [p.full], s, p.session()), blocks = p.members.map((r) => block(r, '示例乙'));
      for (const kinds of [['avatar', 'nickname', 'preview'], ['avatar', 'nickname', 'preview', 'message']]) {
        for (const r of p.members) expect(covered(only(layout, kinds, blocks), r), JSON.stringify({ s, kinds, r })).toBe(true);
      }
    }
  });
});

describe('标题', () => {
  it('会话名旁边有对方头像的，头像也要盖；左边的红黄绿按钮、搜索框不动', () => {
    for (const s of [1, 2]) for (const peer of [32, 40]) {
      const p = mac({ s, peer });
      const heads = only(chatLayout(p.src, [p.full], s, p.session('飞书')), ['avatar']);
      expect(covered(heads, p.peerHead!), JSON.stringify({ s, peer, heads })).toBe(true);
      for (const r of [...p.lights, p.px(p.nav + 14, 18, 120, 24)]) expect(touched(heads, r)).toBe(false);
    }
  });

  it('顶栏右边的通话、详情按钮和头像一样大，搜索框旁边的加号也是方的，都不盖', () => {
    for (const s of [1, 2]) for (const peer of [0, 36]) for (const size of [28, 32, 36]) for (const count of [1, 3]) {
      const buttons = Array.from({ length: count }, (_, i) => [1000 - 60 - (i + 1) * (size + 8), 30 - size / 2] as const), plus = [318 - 40, 16] as const;
      const p = mac({ s, peer, messages: GROUP, paint: (fill) => {
        for (const [x, y, n] of [...buttons.map((b) => [...b, size] as const), [...plus, 28] as const]) {
          fill(x, y, n, n, 0xffdcdcdc);
          fill(x + n / 2 - 7, y + n / 2 - 1, 14, 2, 0xff444444);
          fill(x + n / 2 - 1, y + n / 2 - 7, 2, 14, 0xff444444);
        }
      } });
      const heads = only(chatLayout(p.src, [p.full], s, p.session('飞书')), ['avatar']), where = JSON.stringify({ s, peer, size, count });
      if (peer) expect(covered(heads, p.peerHead!), where).toBe(true);
      for (const [x, y] of buttons) expect(touched(heads, p.px(x, y, size, size)), where).toBe(false);
      expect(touched(heads, p.px(...plus, 28, 28)), where).toBe(false);
    }
  });

  it('知道窗口时，识字没认出来也按像素盖住会话名，不盖三个点', () => {
    for (const s of [1, 2]) {
      const p = mac({ s });
      const strip = p.px(p.chat - 40, 2, p.full.width / s - p.chat + 36, p.header - 4);
      for (const clip of [p.full, strip]) {
        const masks = only(chatLayout(p.src, [clip], s, p.session()), ['nickname']);
        expect(covered(masks, p.title), JSON.stringify({ s, clip, masks, t: p.title })).toBe(true);
        expect(touched(masks, p.px(956, p.header / 2 - 4, 30, 8))).toBe(false);
      }
    }
  });

  it('没有窗口信息的独立聊天窗口、手机截图，第一条消息上面的会话名算昵称，时间不算', () => {
    const p = mac({ W: 420, H: 760, list: 0, messages: TEXTS.slice(0, 3) });
    const layout = chatLayout(p.src, [p.full], 2);
    const clock = p.px(190, p.header + 3, 40, 10);
    const names = only(layout, ['nickname'], [block(p.title, '示例阿木'), block(clock, '10:12')]);
    expect(covered(names, p.title)).toBe(true);
    expect(touched(names, { ...clock, y: clock.y + 10 })).toBe(false);
  });
});

describe('哪些窗口算聊天', () => {
  it('消息滚到顶栏下沿、头像只露一截时照样盖，应用名是微信还是 WeChat 结果一样', () => {
    for (const [app, isMac] of [['微信', true], ['WeChat', true], ['Weixin.exe', false]] as const) {
      platform.mac = isMac;
      // Windows 的会话名在第二排，顶栏高一些
      const header = isMac ? 60 : 76;
      for (const scroll of [16, 28, 34, 40]) {
        const p = mac({ header, scroll });
        const layout = chatLayout(p.src, [p.full], 2, p.session(app));
        expect(p.talkHeads[0]!.height).toBeLessThan(72);
        for (const r of p.talkHeads) expect(covered(layout.avatars, r), JSON.stringify({ app, scroll, r, a: layout.avatars })).toBe(true);
        // 滚到顶上的那条是正文，不能因为靠近标题就当成会话名
        const first = p.bodies[0]!;
        const names = only(layout, ['nickname'], [block(first, '好的收到')]);
        expect(touched(names, { ...first, y: first.y + first.height / 2, height: first.height / 2 }), JSON.stringify({ app, scroll })).toBe(false);
      }
    }
  });

  it('系统自带的「信息」和名字前面带隐藏字符的 WhatsApp 都认得', () => {
    const p = mac({ s: 1 });
    for (const app of ['信息', 'Messages', '\u200eWhatsApp', 'WeChat', '微信', 'QQ']) expect(visibleChats(p.full, p.session(app)), app).toHaveLength(1);
    for (const app of ['微信读书', 'Messages 助手', 'Safari浏览器']) expect(visibleChats(p.full, p.session(app)), app).toEqual([]);
  });

  it('知道不是聊天软件时，只有列表、没有气泡的界面不提示也不盖；没有窗口信息只能提示', () => {
    // 邮件、音乐都长这样：一列方块加两行字，右边一条分界线
    const p = mac({ messages: [] });
    expect(chatLayout(p.src, [p.full], 2, p.session('邮件'))).toMatchObject({ hint: false, patches: [] });
    expect(chatLayout(p.src, [p.full], 2).hint).toBe(true);
    // 网页版聊天有气泡，照样认
    const web = mac({});
    expect(chatLayout(web.src, [web.full], 2, web.session('Safari浏览器')).hint).toBe(true);
  });

  it('表格的格子只靠描边分开，不算气泡', () => {
    const w = 900, h = 600, data = new Uint32Array(w * h).fill(0xffffffff);
    for (let y = 0; y < h; y += 26) data.fill(0xffd8d8d8, y * w, y * w + w);
    for (let x = 0; x < w; x += 92) for (let y = 0; y < h; y++) data[y * w + x] = 0xffd8d8d8;
    for (let y = 8; y < h - 20; y += 26) for (let x = 6; x < w - 60; x += 92) for (let i = 0; i < 6; i++) for (let j = 0; j < 10; j++) data[(y + j) * w + x + i * 8] = 0xff202020;
    const src = rgbaSource(w, h, new Uint8ClampedArray(data.buffer));
    expect(chatLayout(src, [{ x: 0, y: 0, width: w, height: h }], 1).hint).toBe(false);
  });

  it('上千个空格子的表格不会一格读一次像素：编辑窗口里每读一次都要等显卡', () => {
    const w = 1920, h = 1080, data = new Uint32Array(w * h).fill(0xffffffff);
    for (let y = 0; y < h; y += 20) data.fill(0xffd4d4d4, y * w, y * w + w);
    for (let x = 0; x < w; x += 48) for (let y = 0; y < h; y++) data[y * w + x] = 0xffd4d4d4;
    const src = rgbaSource(w, h, new Uint8ClampedArray(data.buffer)), read = vi.spyOn(src, 'pixels');
    expect(chatLayout(src, [{ x: 0, y: 0, width: w, height: h }], 1).hint).toBe(false);
    expect(read.mock.calls.length).toBeLessThan(60);
  });
});

it('中档：头像、名字、摘要、昵称都盖住，正文只盖号码', () => {
  const p = mac({ messages: GROUP });
  const layout = chatLayout(p.src, [p.full], 2, p.session());
  const body = p.bodies[0]!;
  const chars = Array.from('打13800138000找我', (_, i) => (i >= 1 && i < 12 ? { x: body.x + 28, y: body.y, width: 200, height: body.height } : null));
  const masks = redactAnnotations([block(body, '打13800138000找我', { chars })], profileKinds(undefined, 'medium'), { clip: p.full, scale: 2, mosaic: defaultToolOptions().mosaic, chat: layout })
    .map((a) => (a.kind === 'mosaicRect' ? a.rect : p.full));
  for (const r of [...p.heads, ...p.talkHeads, ...p.names, ...p.previews, ...p.nicks, p.title]) expect(covered(masks, r), JSON.stringify(r)).toBe(true);
  expect(covered(masks, { ...body, x: body.x + 28, width: 200 })).toBe(true);
  for (const r of p.bodies.slice(1)) expect(touched(masks, r)).toBe(false);
  expect(touched(masks, { ...body, x: body.x + 240, width: 40 })).toBe(false);
});
