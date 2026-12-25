// 划词面板多大、摆在窗口的哪一块。都是算数，不碰页面和窗口。
//
// 窗口比面板大：四周各留 PAD 的透明边画阴影，顶上（有时底下）再多留一截给对话往外长，叫「预留」。
// 设置里记的宽高、Rust 摆位用的宽高，说的都是面板本身。窗口、面板、收鼠标的那一块之间怎么换算只写在这里，
// 对应的 Rust 那份在 src-tauri/src/translate/frame.rs，改一边要改两边。

import { isMac } from '@/lib/platform';

/** 窗口四周留给阴影的透明边。macOS 点在这圈上会落到底下的程序里，可以宽一点；Windows 做不到，只留够画阴影 */
export const PAD = isMac ? 40 : 28;

/** 面板最小多大 */
export const MIN_W = 320;
export const MIN_H = 200;
/** 侧边：译文那一列、对话那一列最窄多少 */
export const MIN_TRANS_W = 360;
export const MIN_AI_W = 280;
/** 抽屉：开着对话时译文至少露出多高 */
export const MIN_TRANS_H = 110;
/** 对话最矮：拖小横条、拖边时不能比这再矮 */
export const MIN_CHAT_H = 200;
/** 聊起来以后至少这么高 */
export const CHAT_H = 232;
/** 对话变长时一次至少长多高：一行一行长的话每几十毫秒就要改一次面板，不顺 */
export const GROW_STEP = 96;

export interface Size {
  w: number;
  h: number;
}
export interface Box extends Size {
  x: number;
  y: number;
}
/** 透明边以外，窗口顶上、底下还空着多少 */
export interface Spare {
  top: number;
  bottom: number;
}

/** 面板在窗口里的哪一块 */
export const boxIn = (win: Size, spare: Spare): Box => ({
  x: PAD,
  y: PAD + spare.top,
  w: win.w - PAD * 2,
  h: win.h - PAD * 2 - spare.top - spare.bottom,
});

/** 装得下这么大的面板的窗口（不算预留） */
export const windowFor = (panel: Size): Size => ({ w: panel.w + PAD * 2, h: panel.h + PAD * 2 });

/**
 * 窗口里收鼠标、显示出来的那一块；null = 整个窗口。
 * macOS 只留面板本身：窗口本来就透明，阴影照样看得见，点在阴影上落到底下的程序里。
 * Windows 的窗口区域真的会把画面裁掉，得带上四周的阴影。
 */
export function regionOf(box: Box, win: Size, clickThrough = isMac): Box | null {
  if (clickThrough) return box;
  const r = { x: box.x - PAD, y: box.y - PAD, w: box.w + PAD * 2, h: box.h + PAD * 2 };
  return r.x <= 0 && r.y <= 0 && r.x + r.w >= win.w && r.y + r.h >= win.h ? null : r;
}

/** 两块都盖得住的一块 */
export function union(a: Box, b: Box): Box {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, w: Math.max(a.x + a.w, b.x + b.w) - x, h: Math.max(a.y + a.h, b.y + b.h) - y };
}

/** 点在不在面板上。贴着外沿的 12 是拖边改大小的地方，也算 */
export const onPanel = (box: Box, [x, y]: [number, number], margin = 12): boolean =>
  x >= box.x - margin && x <= box.x + box.w + margin && y >= box.y - margin && y <= box.y + box.h + margin;

// ───────────────────────── 往哪边长 ─────────────────────────

/** 面板变高变矮时怎么摆：平时多高、那时预留多少、两头各还能长多少、先往哪边 */
export interface Stand {
  h: number;
  spare: Spare;
  room: { up: number; down: number };
  /** 抽屉往上长（输入框不动），侧边往下长 */
  first: 'up' | 'down';
}

/** 最高能到多高 */
export const reach = (s: Stand): number => s.h + s.room.up + s.room.down;

/** 面板要这么高时，窗口两头各剩多少。同一个高度永远摆在同一个地方，来回几趟也不会走样 */
export function spareAt(s: Stand, height: number): Spare {
  const grow = Math.min(height, reach(s)) - s.h;
  const up = s.first === 'up';
  if (grow <= 0) return up ? { ...s.spare, top: s.spare.top - grow } : { ...s.spare, bottom: s.spare.bottom - grow };
  const a = Math.min(grow, up ? s.room.up : s.room.down);
  const b = grow - a;
  return up ? { top: s.spare.top - a, bottom: s.spare.bottom - b } : { top: s.spare.top - b, bottom: s.spare.bottom - a };
}

/** 屏幕可用区域里，面板上面、下面各还有多少地方 */
export const roomAround = (panelY: number, h: number, work: { y: number; h: number }): { above: number; below: number } => ({
  above: Math.max(0, Math.floor(panelY - work.y)),
  below: Math.max(0, Math.floor(work.y + work.h - panelY - h)),
});

/**
 * 抽屉展开之前：往上、往下各能长多少，窗口要不要先放大。
 * `need`：最多还要长多少。先用顶上的预留；不够就往下长；底下也不够（弹出时贴着屏幕顶，后来被拖到了底下）才把窗口往上扩。
 */
export function makeRoom(need: number, spare: Spare, around: { above: number; below: number }): { up: number; down: number; addTop: number; addBottom: number } {
  const have = Math.min(spare.top, around.above);
  const up = Math.min(need, have);
  const down = Math.min(need - up, around.below);
  const more = have === spare.top ? Math.min(need - up - down, around.above - have) : 0;
  return { up: up + more, down, addTop: more, addBottom: Math.max(0, down - spare.bottom) };
}

// ───────────────────────── 译文和对话各多高 ─────────────────────────

export interface Fit {
  /** 没开对话时面板多高 */
  base: number;
  /** 译文真的用到多高（`keepOf`） */
  keep: number;
  /** 对话最高多高（设置里的抽屉高度，拖小横条改的就是它） */
  limit: number;
  /** 开着对话时用户动手拖过：那时面板多高。之后别自己缩得比这矮，不然刚拖大就弹回去 */
  dragged?: number;
}

/** 译文那一块要多高：最后一张的底边再留 6。长的最多到「问 AI」那条上面，剩下的在里面滚 */
export const keepOf = (contentBottom: number, base: number): number => Math.max(48, Math.min(Math.ceil(contentBottom) + 6, base - 56));

/** 开着对话时面板最高多高：译文至少露出一半，用户拖得更高就听他的。没拖过时和 Rust 弹出时算预留的 `frame::reserve` 一样 */
export const tallest = ({ base, limit, dragged = 0 }: Pick<Fit, 'base' | 'limit' | 'dragged'>): number =>
  Math.max(base, dragged, Math.max(MIN_TRANS_H, Math.round(base / 2)) + limit);

/**
 * 对话那一块该多高。`need` 是内容全摊开要多高，`now` 是现在多高（刚展开是 0）。
 * 没聊的时候内容多高就多高；聊起来只长不缩，免得一边答一边上下晃，到 limit 为止，再长就在里面滚。
 */
export function chatHeight(need: number, stage: 'empty' | 'chat', now: number, limit: number): number {
  if (stage === 'empty') return Math.min(need, Math.max(limit, MIN_CHAT_H));
  const least = Math.min(CHAT_H, limit);
  if (now >= least && need <= now) return Math.min(now, limit);
  return Math.min(limit, Math.max(least, need, now + GROW_STEP));
}

/** 面板该多高：译文用到的高 + 对话。没聊时比平时矮就矮下去，不留一截空的 */
export const panelHeight = (fit: Fit, chat: number): number => Math.min(tallest(fit), fit.keep + chat);

/** 侧边版式：两列里高的那个说了算，用户拖得更高就听他的；最高到 `limit` */
export const sideHeight = ({ keep, limit, dragged = 0 }: Pick<Fit, 'keep' | 'limit' | 'dragged'>, chat: number): number => Math.min(limit, Math.max(keep, chat, MIN_H, dragged));

/** 拖完以后对话最高多高：往大里拖不能反而把上限压低（没聊几句时对话还矮着），往小里拖才听拖出来的 */
export const limitAfter = (limit: number, now: number, grew: boolean): number => (grew ? Math.max(limit, now) : now);

// ───────────────────────── 底色 ─────────────────────────

/**
 * 开着毛玻璃时面板的底色盖住玻璃多少。滑块 45%（默认）盖 94%：背后一半深一半浅时，面板上下还是一个颜色；
 * 调到 30% 盖七成半，透得出背后的颜色；100% 全盖住。
 */
export const tintOf = (opacity: number): number => Math.round((1 - 2.17 * (1 - Math.min(1, Math.max(0.3, opacity))) ** 6) * 1000) / 1000;
