import { describe, expect, it, vi } from 'vitest';

import type { WindowInfo } from '@/lib/types';
import { notify } from '@/ui/overlays';
import { contains, intersect, type Rect } from '@/views/capture/geometry';

import { blockDuringRedact, cancelRedact, redactAnnotations, redactBusy, runRedact } from './autoRedact';
import { chatLayout, chatMasks, visibleChats } from './chatRedact';
import type { AnnotationEngine } from './engine';
import { defaultToolOptions } from './model';
import { bmpSource, rgbaSource } from './pixels';
import { profileKinds } from './redactProfiles';

vi.mock('@/i18n', () => ({ default: { t: (key: string) => key } }));
vi.mock('@/ui/overlays', () => ({ notify: { success: vi.fn(), info: vi.fn(), error: vi.fn() } }));

const screen = { x: -1920, y: -120, width: 1920, height: 1080 };
const monitor = { bounds: screen, workArea: screen, scaleFactor: 1.5, isPrimary: false, id: 2, name: 'test' };
const win = (appName: string, local: Rect): WindowInfo => ({
  appName, title: '微信', processId: 1, handle: 1, zOrder: 0, children: [],
  bounds: { ...local, x: local.x + screen.x, y: local.y + screen.y },
});
const full = { x: 0, y: 0, width: 480, height: 200 };
const line = { text: '明天下午见', x: 90, y: 48, width: 100, height: 16 };
const textLayout = (clients: Rect[]) => ({ scale: 1, rows: [], panels: [], clients, headers: [], avatars: [], nicknames: [], previews: [], messages: [], patches: [], hint: true });

// 只画模拟的左右气泡和头像，像素顺序与冻结屏幕读回的 0xffBBGGRR 一致。
function picture(scale: number, dark: boolean, avatars: boolean | 'text', custom?: { side: number; gap: number; offset: number }) {
  const frame = { ...full, width: full.width * scale, height: full.height * scale };
  const ink = 0xff191919;
  const pixels = (r: Rect, step = 1) => {
    const width = Math.ceil(r.width / step);
    const data = new Uint32Array(width * Math.ceil(r.height / step)).fill(dark ? 0xff242424 : 0xfff5f5f5);
    const fill = (x: number, y: number, w: number, h: number, color: number) => {
      const x0 = Math.max(0, Math.ceil((x * scale - r.x) / step));
      const x1 = Math.min(width, Math.ceil(((x + w) * scale - r.x) / step));
      const y0 = Math.max(0, Math.ceil((y * scale - r.y) / step));
      const y1 = Math.min(data.length / width, Math.ceil(((y + h) * scale - r.y) / step));
      if (x1 > x0) for (let j = y0; j < y1; j++) data.fill(color, j * width + x0, j * width + x1);
    };
    if (custom) {
      const { side, gap, offset } = custom;
      for (const sent of [true, false]) {
        const y = sent ? 30 : 99;
        fill(232, y, 128, 44, sent ? 0xff69ec95 : 0xffffffff);
        fill(250, y + 13, 87, 13, ink);
        const x = sent ? 360 + gap : 232 - gap - side;
        fill(x, y - offset, side, side, 0xff993333);
        if (offset > 15) fill(232, y - 15, 51, 10, 0xff868686);
      }
      return data;
    }
    fill(68, 36, 148, 40, dark ? 0xff383838 : 0xffffffff);
    fill(280, 120, 128, 40, dark ? 0xff559942 : 0xff69ec95);
    if (avatars) {
      for (const [x, y] of [[20, 36], [418, 120]] as const) {
        fill(x, y, 38, 38, avatars === 'text' ? 0xffffffff : 0xff993333);
        if (avatars === 'text') fill(x + 9, y + 9, 20, 20, ink);
      }
    }
    for (let i = 0; i < 5; i++) {
      fill(92 + i * 17, 48, 8, 14, dark ? 0xffeeeeee : ink);
      fill(298 + i * 17, 132, 8, 14, ink);
    }
    return data;
  };
  return { ...frame, pixels };
}

// 模拟副屏中的 Windows 微信。左边是两行会话预览，右边有浅灰 / 深灰气泡、纯底消息和绿色发送气泡。
function desktop(s: number, dark: boolean, whiteHead = false) {
  const box = (x: number, y: number, width: number, height: number) => ({
    x: Math.round(x * s), y: Math.round(y * s), width: Math.round(width * s), height: Math.round(height * s),
  });
  const frame = box(0, 0, 960, 552);
  const client = box(40, 36, 880, 472);
  const pixels = new Uint32Array(frame.width * frame.height).fill(0xffd0c6b0);
  const draw = (r: Rect, c: number) => {
    for (let y = r.y; y < r.y + r.height; y++) pixels.fill(c, y * frame.width + r.x, y * frame.width + r.x + r.width);
  };
  const ink = dark ? 0xffeeeeee : 0xff191919, dim = dark ? 0xff888888 : 0xff999999;
  const side = dark ? 0xff232323 : 0xfff7f7f7;
  draw(client, dark ? 0xff171717 : 0xffffffff);
  draw(box(40, 36, 258, 472), side);
  draw(box(40, 36, 48, 472), 0xff333333);
  const heads = [box(100, 116, 42, 42), box(100, 182, 42, 42), box(320, 144, 40, 40), box(850, 238, 40, 40), box(320, 322, 40, 40)];
  for (const a of heads) {
    draw(a, whiteHead && a === heads[0] ? 0xffffffff : 0xff985533);
    draw({ x: a.x + Math.round(9 * s), y: a.y + Math.round(9 * s), width: Math.round(23 * s), height: Math.round(19 * s) }, 0xff33bb99);
  }
  draw(box(374, 164, 153, 40), dark ? 0xff343434 : 0xffeeeeee);
  draw(box(694, 238, 144, 40), dark ? 0xff559942 : 0xff69ec95);
  const labels = [box(156, 118, 54, 15), box(156, 184, 46, 15), box(378, 145, 41, 12)];
  const texts = [box(156, 142, 105, 13), box(156, 208, 94, 13), box(387, 177, 103, 14), box(710, 250, 96, 14), box(376, 334, 126, 15)];
  const letters = (r: Rect, c: number) => {
    for (let x = 0; x < r.width; x += Math.round(12 * s)) draw({ ...r, x: r.x + x, width: Math.min(r.width - x, Math.round(8 * s)) }, c);
  };
  labels.forEach((r, i) => letters(r, i === 2 ? dim : ink));
  texts.forEach((r, i) => letters(r, i < 2 ? dim : i === 3 ? 0xff222222 : ink));
  const blocks = [...labels.map((r) => ({ ...r, text: '联系人' })), ...texts.map((r) => ({ ...r, text: '今天下午有空吗' }))];
  const src = { ...frame, ...rgbaSource(frame.width, frame.height, new Uint8ClampedArray(pixels.buffer)) };
  const session = { monitor: { ...monitor, scaleFactor: s }, windows: [win('Weixin.exe', client)] };
  return { src, client, session, heads, labels, texts, blocks, box };
}

const covered = (rects: Rect[], r: Rect) => rects.some((m) => {
  const p = intersect(m, r);
  return p?.width === r.width && p.height === r.height;
});

// 两行文字同色、底部截断、未读标记与头像相连，末行只剩昵称上半截。
function conversationList(s: number, dark: boolean) {
  const box = (x: number, y: number, width: number, height: number) => ({
    x: Math.round(x * s), y: Math.round(y * s), width: Math.round(width * s), height: Math.round(height * s),
  });
  const frame = box(0, 0, 940, 515);
  const data = new Uint32Array(frame.width * frame.height).fill(dark ? 0xff232323 : 0xffffffff);
  const draw = (area: Rect, color: number) => {
    const r = intersect(area, frame)!;
    for (let y = r.y; y < r.y + r.height; y++) data.fill(color, y * frame.width + r.x, y * frame.width + r.x + r.width);
    return r;
  };
  const ink = dark ? 0xffeeeeee : 0xff181818;
  draw(box(0, 0, 280, 515), dark ? 0xff3d3d3d : 0xffeeeeee);
  const search = draw(box(83, 49, 44, 12), ink);
  const title = draw(box(296, 49, 28, 13), ink);
  const labels: Rect[] = [title], previews: Rect[] = [], heads: Rect[] = [];
  for (let i = 0; i < 7; i++) {
    const y = 92 + i * 65;
    if (i === 0) draw(box(60, y - 12, 220, 65), 0xff68a63d);
    heads.push(draw(box(70, y, 40, 40), 0xff7744bb));
    if (i === 2) draw(box(102, y - 7, 22, 12), 0xff3456dd);
    labels.push(draw(box(118, y + 5, i === 2 ? 13 : 36, 13), i === 0 ? 0xffffffff : ink));
    if (i === 5) labels.push(draw(box(163, y + 5, 15, 13), 0xff2233cc));
    if (i < 6) previews.push(draw(box(118, y + 24, 104, 13), i === 0 ? 0xffffffff : ink));
  }
  const body = draw(box(372, 151, 180, 15), ink);
  const src = { ...frame, ...rgbaSource(frame.width, frame.height, new Uint8ClampedArray(data.buffer)) };
  return { src, labels, heads, previews, body, search, box };
}

describe('微信桌面版关闭聊天正文', () => {
  it.each([1, 1.25, 1.5, 2])('缩放 %s，选中行、单字、表情、底部截断及系统标题栏下的会话名均单独遮挡', (s) => {
    for (const dark of [false, true]) {
      const { src, labels, heads, previews, body, search } = conversationList(s, dark);
      const session = { monitor: { ...monitor, scaleFactor: s }, windows: [win('Weixin.exe', src)] };
      for (const snapshot of [session, undefined]) {
        const layout = chatLayout(src, [src], s, snapshot);
        const names = chatMasks(layout, [], s, ['nickname']);
        const avatars = chatMasks(layout, [], s, ['avatar']);
        for (const label of labels) expect(covered(names, label), JSON.stringify({ label, names })).toBe(true);
        for (const head of heads) expect(covered(avatars, head), JSON.stringify({ head, avatars })).toBe(true);
        expect([...avatars, ...names].some((r) => [...previews, body, search].some((t) => intersect(r, t)))).toBe(false);
        const messages = chatMasks(layout, labels.map((r) => ({ ...r, text: '联系人' })), s, ['message']);
        expect(messages.some((m) => labels.some((l) => intersect(l, m)))).toBe(false);
        const summaries = chatMasks(layout, [], s, ['preview']);
        for (const row of previews) expect(covered(summaries, row), JSON.stringify({ row, summaries })).toBe(true);
        expect(summaries.some((r) => [...labels, body, search].some((t) => intersect(r, t)))).toBe(false);
      }
    }
  });

  it('会话列表上方或中途被遮住时，不对遮挡窗口补打昵称', () => {
    const { src, box } = conversationList(1.5, true);
    const front = box(95, 205, 116, 87);
    const session = { monitor, windows: [win('other.exe', front), win('Weixin.exe', src)] };
    const layout = chatLayout(src, [src], 1.5, session);
    expect(layout.nicknames.length).toBeGreaterThan(4);
    expect([...layout.avatars, ...layout.nicknames, ...layout.previews].some((r) => intersect(r, front))).toBe(false);
  });

  it('头像和昵称已连成一片时，补打左侧会话摘要，覆盖空格后的附件名和截断链接', () => {
    const { src, box, heads, previews, body } = conversationList(1.5, true);
    const pixels = src.pixels(src);
    const fill = (r: Rect, color: number) => {
      for (let y = r.y; y < r.y + r.height; y++) pixels.fill(color, y * src.width + r.x, y * src.width + r.x + r.width);
    };
    const endings: Rect[] = [];
    for (const [i, a] of heads.slice(0, previews.length).entries()) {
      fill(a, 0xff515151);
      fill({ ...a, width: 140 + i * 7, height: 26 }, 0xff515151);
      const ending = { ...previews[i]!, x: box(241, 0, 0, 0).x, width: 40 };
      fill(ending, 0xff828282);
      endings.push(ending);
    }
    const image = rgbaSource(src.width, src.height, new Uint8ClampedArray(pixels.buffer));
    const session = { monitor, windows: [win('Weixin.exe', src)] };
    const blocks = [...previews, ...endings, body].map((r) => ({ ...r, text: '测试' }));
    for (const snapshot of [session, undefined]) {
      const layout = chatLayout(image, [src], 1.5, snapshot);
      for (const ocr of [blocks, []]) {
        const left = chatMasks(layout, ocr, 1.5, ['preview']);
        const right = chatMasks(layout, ocr, 1.5, ['message']);
        for (const r of [...previews, ...endings]) {
          expect(covered(left, r), JSON.stringify({ left, r })).toBe(true);
          expect(right.some((m) => intersect(m, r))).toBe(false);
        }
        expect(left.some((r) => intersect(r, body))).toBe(false);
      }
    }
  });

  it('仅选择新版微信第二排标题栏时，从实际窗口起点确认标题，排除搜索和消息行', () => {
    const { src, box, labels, search } = conversationList(1.5, false);
    const session = { monitor, windows: [win('Weixin.exe', src)] };
    const title = labels[0]!;
    const blocks = [{ ...title, text: '讨论组' }, { ...search, text: '搜索' }, { ...box(352, 86, 98, 15), text: '晚上见' }];
    const layout = chatLayout(src, [box(70, 37, 650, 70)], 1.5, session);
    const names = chatMasks(layout, blocks, 1.5, ['nickname']);
    expect(names, JSON.stringify(layout)).toHaveLength(1);
    expect(covered(names, title)).toBe(true);
  });

  it('整块 4K 屏幕上有小窗时，客户端可见区域以外的桌面不占用采样点', () => {
    const { src, labels } = conversationList(1.5, true);
    const bounds = { x: 0, y: 0, width: 3840, height: 2160 };
    const client = { x: 563, y: 97, width: src.width, height: src.height };
    const pixels = vi.fn((_r: Rect, step?: number) => src.pixels(src, step));
    const session = { monitor: { ...monitor, bounds }, windows: [{ ...win('Weixin.exe', client), bounds: client }] };
    const layout = chatLayout({ ...bounds, pixels }, [bounds], 1.5, session);
    expect(pixels).toHaveBeenCalledWith(client, 3);
    for (const r of labels) expect(covered(layout.nicknames, { ...r, x: client.x + r.x, y: client.y + r.y })).toBe(true);
  });

  it('截图实际读取的倒序 BGR 位图，在副屏非零起点的裁剪区域不重复加选区偏移', () => {
    const scale = 1.25;
    const { src, box, session, heads } = desktop(scale, false);
    const pixels = src.pixels(src);
    const stride = (src.width * 3 + 3) & ~3;
    const data = new Uint8Array(54 + stride * src.height);
    const view = new DataView(data.buffer);
    data.set([0x42, 0x4d]);
    view.setUint32(10, 54, true);
    view.setInt32(18, src.width, true);
    view.setInt32(22, src.height, true);
    view.setUint16(28, 24, true);
    for (let y = 0; y < src.height; y++) {
      let offset = 54 + (src.height - y - 1) * stride;
      for (let x = 0; x < src.width; x++) {
        const c = pixels[y * src.width + x]!;
        data[offset++] = c >>> 16;
        data[offset++] = c >>> 8;
        data[offset++] = c;
      }
    }
    const clip = box(310, 118, 589, 178);
    const layout = chatLayout(bmpSource(data.buffer)!, [clip], scale, session);
    const masks = chatMasks(layout, [], scale, ['avatar']);
    expect(masks).toHaveLength(2);
    expect(covered(masks, heads[2]!)).toBe(true);
    expect(covered(masks, heads[3]!)).toBe(true);
  });

  it.each([1, 1.25, 1.5, 1.75, 2])('副屏缩放 %s，完整窗口中的会话列表、群聊名、双侧头像和无气泡头像，与正文独立', (s) => {
    for (const dark of [false, true]) {
      const { src, client, session, heads, labels, texts, blocks } = desktop(s, dark);
      const layout = chatLayout(src, [client], s, session);
      const avatars = chatMasks(layout, blocks, s, ['avatar']);
      const names = chatMasks(layout, blocks, s, ['nickname']);
      for (const head of heads) expect(covered(avatars, head), JSON.stringify({ dark, head, avatars })).toBe(true);
      for (const name of labels) expect(covered(names, name), JSON.stringify({ dark, name, names })).toBe(true);
      const previews = chatMasks(layout, blocks, s, ['preview']);
      for (const preview of texts.slice(0, 2)) expect(covered(previews, preview), JSON.stringify({ dark, preview, previews })).toBe(true);
      expect(chatMasks(layout, blocks, s, ['message']).some((r) => texts.slice(0, 2).some((t) => intersect(r, t)))).toBe(false);
      for (const level of ['low', 'medium'] as const) {
        const result = chatMasks(layout, blocks, s, profileKinds(undefined, level));
        expect(result).toEqual([...avatars, ...names, ...previews]);
        expect(result.some((r) => texts.slice(2).some((t) => intersect(r, t)))).toBe(false);
      }
      expect(chatMasks(layout, blocks, s, ['message']).some((r) => labels.some((n) => intersect(r, n)))).toBe(false);
    }
  });

  it('只框列表，关闭窗口探测时仍能分别定位头像、会话名和预览', () => {
    const { src, box, heads, labels, texts, blocks } = desktop(1.5, false);
    const clip = box(96, 105, 188, 127);
    const layout = chatLayout(src, [clip], 1.5);
    expect(layout.hint).toBe(true);
    const avatars = chatMasks(layout, blocks, 1.5, ['avatar']);
    const names = chatMasks(layout, blocks, 1.5, ['nickname']);
    expect(avatars).toHaveLength(2);
    expect(names).toHaveLength(2);
    for (const head of heads.slice(0, 2)) expect(covered(avatars, head)).toBe(true);
    for (const name of labels.slice(0, 2)) expect(covered(names, name)).toBe(true);
    expect([...avatars, ...names].some((r) => texts.some((t) => intersect(r, t)))).toBe(false);
    const previews = chatMasks(layout, blocks, 1.5, ['preview']);
    for (const row of texts.slice(0, 2)) expect(covered(previews, row)).toBe(true);
  });

  it('白头像与浅灰列表底色接近，仍按头像归类，不把左侧导航条当头像', () => {
    const { src, client, session, heads, labels, texts, blocks, box } = desktop(1, false, true);
    const layout = chatLayout(src, [client], 1, session);
    const avatars = chatMasks(layout, blocks, 1, ['avatar']);
    const names = chatMasks(layout, blocks, 1, ['nickname']);
    expect(covered(avatars, heads[0]!), JSON.stringify(layout)).toBe(true);
    expect(covered(names, labels[0]!)).toBe(true);
    expect(avatars.some((r) => intersect(r, box(40, 36, 48, 472)))).toBe(false);
    expect(chatMasks(layout, blocks, 1, ['message']).some((r) => intersect(r, heads[0]!))).toBe(false);
    expect([...avatars, ...names].some((r) => texts.some((t) => intersect(r, t)))).toBe(false);
  });

  it('选区含窗口外留白时，会话列表和对话面板不能整块当作气泡', () => {
    const { src, session, heads, labels, texts, blocks } = desktop(1, false);
    const layout = chatLayout(src, [src], 1, session);
    const result = chatMasks(layout, blocks, 1, ['avatar', 'nickname']);
    expect(heads.every((r) => covered(result, r)), JSON.stringify(result)).toBe(true);
    expect(labels.every((r) => covered(result, r))).toBe(true);
    expect(result.some((r) => texts.some((t) => intersect(r, t)))).toBe(false);
    expect(layout.messages.every((m) => m.height < 80)).toBe(true);
  });

  it('前景遮住部分列表和一个完整头像时，只能盖可见窗口中的头像', () => {
    const { src, client, session, heads, blocks, box } = desktop(1.25, true);
    const front = box(50, 65, 170, 136);
    const layout = chatLayout(src, [client], 1.25, { ...session, windows: [win('chrome.exe', front), ...session.windows] });
    const masks = chatMasks(layout, blocks, 1.25, ['avatar', 'nickname']);
    expect(masks.some((r) => intersect(r, front))).toBe(false);
    expect(masks.some((r) => intersect(r, heads[1]!))).toBe(true);
    expect(covered(masks, heads[2]!)).toBe(true);
  });

  it('私聊图片里连续收到两条消息，没有昵称、发送方气泡和窗口元数据时也保留头像候选', () => {
    const src = picture(1, false, true);
    const repeated = {
      ...src, pixels: (r: Rect, step = 1) => {
        const data = src.pixels(r, step);
        const stride = Math.ceil(r.width / step);
        data.copyWithin(stride * (84 / step), 0, stride * (84 / step));
        return data;
      },
    };
    const layout = chatLayout(repeated, [full], 1);
    expect(chatMasks(layout, [line], 1, ['avatar'])).toHaveLength(2);
    expect(chatMasks(layout, [line], 1, ['nickname'])).toEqual([]);
    expect(chatMasks(layout, [line], 1, ['message'])).toHaveLength(2);
  });

  it('采样没找到浅色昵称时用识字框和头像、气泡位置补齐，不把普通消息当昵称', () => {
    const avatar = { x: 18, y: 78, width: 44, height: 44 };
    const bubble = { x: 74, y: 100, width: 154, height: 42 };
    const name = { text: '群昵称', x: 76, y: 82, width: 54, height: 14 };
    const normal = { ...name, text: '好', y: 112 };
    const layout = { ...textLayout([full]), avatars: [avatar], messages: [bubble], patches: [avatar, bubble] };
    expect(chatMasks(layout, [name, normal], 1, ['message'])).toEqual([bubble]);
    const names = chatMasks(layout, [name, normal], 1, ['nickname']);
    expect(names).toHaveLength(1);
    expect(covered(names, name)).toBe(true);
    expect(intersect(names[0]!, bubble)).toBeNull();
    expect(chatMasks({ ...layout, avatars: [] }, [name, normal], 1, ['nickname'])).toEqual([]);
  });
});

describe('聊天打码的范围', () => {
  it('副屏负坐标，挡在上面的浏览器不打码，浏览器标题叫微信也不是客户端', () => {
    const front = win('msedge', { ...full, width: 240 });
    const behind = win('Weixin.exe', full);
    expect(visibleChats(full, { monitor, windows: [front] })).toEqual([]);
    expect(visibleChats(full, { monitor, windows: [win('chrome', full), behind] })).toEqual([]);
    const clients = visibleChats(full, { monitor, windows: [front, behind] });
    expect(clients).toEqual([{ ...full, x: 240, width: 240 }]);
    const masks = chatMasks(textLayout(clients), [line, { ...line, x: 280 }], 1.5);
    expect(masks).toEqual([{ x: 277, y: 45, width: 106, height: 22 }]);
  });

  it('前景窗口的边缘经过消息高度但没有盖住消息时，整行都要打码', () => {
    const front = win('msedge', { ...full, width: 42, height: 52 });
    const clients = visibleChats(full, { monitor, windows: [front, win('WeChat', full)] });
    expect(chatMasks(textLayout(clients), [line], 1)).toEqual([{ x: 88, y: 46, width: 104, height: 20 }]);
  });

  it.each([1, 1.25, 1.5, 2])('浅色和深色、缩放 %s，非客户端截图也能从气泡找到消息和头像', (s) => {
    for (const dark of [true, false]) {
      const src = picture(s, dark, true);
      const layout = chatLayout(src, [src], s);
      expect(layout.hint).toBe(true);
      expect(layout.clients).toEqual([]);
      expect(layout.patches).toHaveLength(4);
      for (const [x, y] of [[32, 48], [95, 48], [300, 132], [436, 133]] as const) {
        expect(layout.patches.some((r) => contains(r, { x: x * s, y: y * s }))).toBe(true);
      }
      expect(chatMasks(layout, [line], s)).toEqual(layout.patches);
    }
  });

  it.each([
    { side: 44, gap: 13, offset: 4 }, // 实测：左气泡 (232,99)，头像覆盖 x=175…218、y=95…138
    { side: 32, gap: 8, offset: 0 },
    { side: 40, gap: 12, offset: 19 },
    { side: 52, gap: 16, offset: 24 },
  ])('两侧头像四条边全部盖住，避免固定尺寸漏边 %o', (sample) => {
    const { side, gap, offset } = sample;
    for (const s of [1, 1.25, 1.5, 2]) {
      const src = picture(s, false, true, sample);
      const layout = chatLayout(src, [src], s, { monitor, windows: [win('Weixin', src)] });
      for (const sent of [true, false]) {
        const x = (sent ? 360 + gap : 232 - gap - side) * s;
        const y = ((sent ? 30 : 99) - offset) * s;
        const expected = { x, y, width: side * s, height: side * s };
        const mask = chatMasks(layout, [], s, ['avatar']).find((r) => contains(r, { x: x + side * s / 2, y: y + side * s / 2 }));
        expect(mask).toBeDefined();
        expect(intersect(mask!, expected)).toEqual(expected);
        expect(mask!.width).toBeLessThanOrEqual((side + 8) * s);
        expect(mask!.height).toBeLessThanOrEqual((side + 8) * s);
      }
    }
  });

  it.each([1, 1.25, 1.5, 2])('缩放 %s，头像、群聊昵称、气泡分别独立，缺少识字结果时也只返回已勾选的类型', (s) => {
    const src = picture(s, false, true, { side: 40, gap: 12, offset: 19 });
    const layout = chatLayout(src, [src], s, { monitor, windows: [win('Weixin', src)] });
    const blocks = [30, 99].flatMap((y) => [
      { text: '小明', x: 232 * s, y: (y - 15) * s, width: 51 * s, height: 10 * s },
      { text: '明天见', x: 250 * s, y: (y + 13) * s, width: 87 * s, height: 13 * s },
    ]);
    const avatars = chatMasks(layout, blocks, s, ['avatar']);
    const names = chatMasks(layout, blocks, s, ['nickname']);
    const body = chatMasks(layout, blocks, s, ['message']);
    expect(avatars).toHaveLength(2);
    expect(names).toHaveLength(2);
    expect(body).toHaveLength(2);
    for (const [i, b] of blocks.entries()) {
      const expected = { x: b.x, y: b.y, width: b.width, height: b.height };
      const nickname = i % 2 === 0;
      expect((nickname ? names : body).some((r) => intersect(r, expected)?.width === b.width && intersect(r, expected)?.height === b.height)).toBe(true);
      expect([...avatars, ...(nickname ? body : names)].some((r) => intersect(r, expected))).toBe(false);
    }
    expect(chatMasks(layout, [], s, ['avatar', 'nickname'])).toEqual([...avatars, ...names]);
    expect(chatMasks(layout, [], s, ['message'])).toEqual(body);
    expect(chatMasks(layout, blocks, s, ['chat'])).toEqual(layout.patches);
    expect(chatMasks(layout, blocks, s, ['phone', 'url'])).toEqual([]);
  });

  it('只勾标题和昵称时，已知的客户端可识别独立会话标题，不会遮住按钮和普通短消息', () => {
    const src = picture(1, false, false);
    const session = { monitor, windows: [win('WeChat', full)] };
    const layout = chatLayout(src, [full], 1, session);
    const title = { text: '项目组 (12)', x: 188, y: 12, width: 98, height: 18 };
    const search = { ...title, text: '搜索', x: 20, width: 42 };
    const short = { ...line, text: '好的', y: 38, width: 32 }; // 位于标题栏下边缘，但明确在气泡内
    const plain = { ...short, y: 89 };
    const blocks = [title, search, short, line, plain];
    expect(chatMasks(layout, blocks, 1, ['avatar'])).toEqual([]);
    expect(chatMasks(layout, blocks, 1, ['nickname'])).toEqual([{ x: 185, y: 9, width: 104, height: 24 }]);
    const messages = chatMasks(layout, blocks, 1, ['message']);
    expect(messages.some((r) => intersect(r, title))).toBe(false);
    expect(messages.some((r) => intersect(r, search))).toBe(false);
    expect(messages.some((r) => intersect(r, short))).toBe(true);
    expect(messages.some((r) => intersect(r, plain))).toBe(true);
    const crop = chatLayout(src, [{ ...full, y: 75, height: 125 }], 1, session);
    expect(chatMasks(crop, [plain], 1, ['nickname'])).toEqual([]);
    const shifted = chatLayout(src, [full], 1, { monitor, windows: [win('Weixin', { ...full, y: -100, height: 300 })] });
    expect(chatMasks(shifted, [title], 1, ['nickname'])).toEqual([]);
    expect(chatMasks(chatLayout(src, [full], 1), blocks, 1, ['nickname'])).toEqual([]);
  });

  it('白底带字的方形头像不能作为一条气泡，反过来把相邻的消息文字当头像', () => {
    const src = picture(1, false, 'text');
    const layout = chatLayout(src, [full], 1, { monitor, windows: [win('WeChat', full)] });
    const avatars = chatMasks(layout, [line], 1, ['avatar']);
    const messages = chatMasks(layout, [line], 1, ['message']);
    expect(avatars).toHaveLength(2);
    expect(messages).toHaveLength(2);
    for (const p of [{ x: 35, y: 55 }, { x: 438, y: 138 }]) {
      expect(avatars.some((r) => contains(r, p))).toBe(true);
      expect(messages.some((r) => contains(r, p))).toBe(false);
    }
    for (const p of [{ x: 134, y: 55 }, { x: 342, y: 138 }]) {
      expect(avatars.some((r) => contains(r, p))).toBe(false);
      expect(messages.some((r) => contains(r, p))).toBe(true);
    }
  });

  it('图片只截到一条收到的群消息时，头像和上方昵称共同确认布局', () => {
    const src = picture(1, false, true, { side: 40, gap: 12, offset: 19 });
    const clip = { x: 132, y: 76, width: 272, height: 86 };
    const layout = chatLayout(src, [clip], 1);
    expect(layout.clients).toEqual([]);
    expect(chatMasks(layout, [], 1, ['avatar'])).toHaveLength(1);
    expect(chatMasks(layout, [], 1, ['nickname'])).toHaveLength(1);
    expect(chatMasks(layout, [], 1, ['message'])).toHaveLength(1);
    const noLabel = picture(1, false, true, { side: 40, gap: 12, offset: 0 });
    expect(chatLayout(noLabel, [clip], 1).patches).toEqual([]);
  });

  it('未勾选消息时，只对明确的号码、网址等字段打码，聊天内外规则相同', () => {
    const chat = chatLayout(picture(1, false, true), [full], 1, { monitor, windows: [win('Weixin', full)] });
    const opt = { scale: 1, clip: full, mosaic: defaultToolOptions().mosaic };
    const link = { ...line, text: '请看 example.org 谢谢', width: 122 };
    const phone = { ...line, text: '电话 13800138000 谢谢', y: 132, x: 285 };
    for (const kind of ['url', 'phone']) {
      const regular = redactAnnotations([link, phone], [kind], opt);
      const inChat = redactAnnotations([link, phone], [kind], { ...opt, chat });
      expect(regular).toHaveLength(1);
      expect(inChat).toHaveLength(1);
      const field = kind === 'url' ? link : phone;
      for (const mask of [...regular, ...inChat]) {
        if (mask.kind !== 'mosaicRect') throw new Error('expected mosaic');
        expect(mask.rect.x).toBeGreaterThan(field.x);
        expect(mask.rect.x + mask.rect.width).toBeLessThan(field.x + field.width);
      }
    }
    expect(redactAnnotations([link, phone], ['avatar', 'nickname'], { ...opt, chat })).toHaveLength(2);
  });

  it('纯色画面和独立的绿色按钮不触发，客户端选区只扫描框内', () => {
    const src = picture(1, false, false);
    const clip = { x: 256, y: 100, width: 214, height: 96 };
    const session = { monitor, windows: [win('WeChat', full)] };
    expect(chatLayout(src, [clip], 1).hint).toBe(false);
    expect(chatLayout(src, [{ ...full, height: 25 }], 1, session).hint).toBe(false);
    const layout = chatLayout(src, [clip], 1, session);
    expect(layout.hint).toBe(true);
    expect(layout.clients).toEqual([clip]);
    expect(layout.patches).toHaveLength(1);
    expect(intersect(clip, layout.patches[0]!)).toEqual(layout.patches[0]);
  });

  it('多选区不读空隙，选区外的聊天不触发。读像素失败时仍能按窗口盖昵称和正文', () => {
    const src = { ...full, pixels: vi.fn(() => { throw new Error('read failed'); }) };
    const session = { monitor, windows: [win('微信', { ...full, width: 220 })] };
    const frames = [{ ...full, width: 180 }, { ...full, x: 310, width: 100 }];
    const layout = chatLayout(src, frames, 1, session);
    expect(src.pixels.mock.calls.map((a: unknown[]) => a[0])).toEqual(frames);
    expect(layout.clients).toEqual([frames[0]]);
    expect(chatMasks(layout, [line], 1)).toEqual([{ x: 88, y: 46, width: 92, height: 20 }]);
  });

  it('关掉聊天后仅识别已勾选的号码，气泡内的手机号不会叠两层', () => {
    const phone = { ...line, text: '13800138000' };
    const chat = chatLayout(picture(1, false, true), [full], 1, { monitor, windows: [win('Weixin', full)] });
    const opt = { chat, scale: 1, clip: full, mosaic: defaultToolOptions().mosaic };
    expect(redactAnnotations([line], ['phone'], opt)).toEqual([]);
    expect(redactAnnotations([phone], ['phone'], opt)).toHaveLength(1);
    expect(redactAnnotations([phone], ['chat', 'phone'], opt)).toHaveLength(4);
  });
});

describe('自动打码异步流程', () => {
  const params = () => ({
    engine: { addAll: vi.fn(), select: vi.fn(), text: null, backdrop: { pixels: null, bitmap: null } } as unknown as AnnotationEngine,
    chat: () => chatLayout(picture(1, false, true), [full], 1),
    clip: full, kinds: ['chat'], scale: 1, mosaic: () => defaultToolOptions().mosaic, stillValid: () => true,
  });

  it('OCR 失败仍按像素打码，整批可撤销并提示用户检查', async () => {
    const p = params();
    const count = await runRedact({ ...p, fetch: async () => { throw new Error('ocr unavailable'); } });
    expect(count).toBe(4);
    expect(p.engine.addAll).toHaveBeenCalledTimes(1);
    expect(notify.info).toHaveBeenCalledWith('redact.chatPartial');
    expect(notify.success).not.toHaveBeenCalled();
    expect(redactBusy()).toBe(false);
  });

  it('像素没读成时，靠识字盖住了一部分也要提示检查', async () => {
    const src = { ...full, pixels: () => { throw new Error('read failed'); } };
    const session = { monitor, windows: [win('Weixin', full)] };
    const count = await runRedact({ ...params(), chat: () => chatLayout(src, [full], 1, session), fetch: async () => [line] });
    expect(count).toBe(1);
    expect(notify.info).toHaveBeenLastCalledWith('redact.chatPartial');
  });

  it('换选区和取消后都不会往新画面盖旧内容，迟到的错误也不弹出', async () => {
    const p = params();
    const task = runRedact({ ...p, fetch: async () => [line] });
    cancelRedact(true);
    expect(await task).toBeNull();
    expect(await runRedact({ ...p, stillValid: () => false, fetch: async () => [line] })).toBeNull();
    expect(await runRedact({ ...p, chat: undefined, stillValid: () => false, fetch: async () => { throw new Error('old'); } })).toBeNull();
    expect(notify.error).not.toHaveBeenCalled();
    expect(p.engine.addAll).not.toHaveBeenCalled();
    expect(redactBusy()).toBe(false);
  });

  it('识字期间立即拦截导出，用户主动取消或打码已落图后才放行；旧任务不能解锁新任务', async () => {
    const p = params();
    const run = () => runRedact({ ...p, fetch: async () => [line] });
    expect(blockDuringRedact()).toBe(false);
    const old = run();
    expect(blockDuringRedact()).toBe(true);
    expect(notify.info).toHaveBeenCalledWith('redact.wait');
    const cancelled = run(); // 再点一次自动打码
    expect(blockDuringRedact()).toBe(false);
    let resolve!: (blocks: typeof line[]) => void;
    const delayed = new Promise<typeof line[]>((done) => { resolve = done; });
    const next = runRedact({ ...p, fetch: () => delayed });
    expect(blockDuringRedact()).toBe(true);
    expect(await old).toBeNull();
    expect(await cancelled).toBeNull();
    expect(blockDuringRedact()).toBe(true);
    resolve([line]);
    expect(await next).toBe(4);
    expect(p.engine.addAll).toHaveBeenCalledTimes(1);
    expect(blockDuringRedact()).toBe(false);
  });

  it('自定义只选头像时直接打码，识字引擎不启动；自定义只选昵称不会打正文', async () => {
    const { src, client, session, blocks, heads, labels } = desktop(1.25, false);
    const layout = chatLayout(src, [client], 1.25, session);
    const p = { ...params(), chat: () => layout, clip: client, scale: 1.25, fetch: vi.fn(async () => blocks) };
    const profiles = { low: ['avatar'], medium: ['nickname'], high: ['message'] };
    expect(await runRedact({ ...p, kinds: profileKinds(profiles, 'low') })).toBe(heads.length);
    expect(p.fetch).not.toHaveBeenCalled();
    expect(await runRedact({ ...p, kinds: profileKinds(profiles, 'medium') })).toBe(labels.length);
    expect(p.fetch).toHaveBeenCalledOnce();
    expect(p.engine.addAll).toHaveBeenCalledTimes(2);
  });
});
