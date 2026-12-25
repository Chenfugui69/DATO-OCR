import { describe, expect, it } from 'vitest';

import {
  boxIn,
  CHAT_H,
  chatHeight,
  GROW_STEP,
  keepOf,
  limitAfter,
  makeRoom,
  onPanel,
  PAD,
  panelHeight,
  reach,
  regionOf,
  roomAround,
  sideHeight,
  spareAt,
  tallest,
  tintOf,
  union,
  windowFor,
  type Stand,
} from './panel';

const PANEL = { w: 380, h: 388 };
const withTop = (top: number) => {
  const w = windowFor(PANEL);
  return { w: w.w, h: w.h + top };
};

describe('面板、窗口、收鼠标的那一块', () => {
  it('扣掉透明边和预留，面板还是原来那么大', () => {
    const win = withTop(186);
    expect(boxIn(win, { top: 186, bottom: 0 })).toEqual({ x: PAD, y: PAD + 186, ...PANEL });
    // 记进设置的是面板的大小：开了又关，不会一次比一次大
    expect(boxIn(windowFor(PANEL), { top: 0, bottom: 0 })).toEqual({ x: PAD, y: PAD, ...PANEL });
  });
  it('macOS 只留面板本身，点在阴影、预留上都落到底下', () => {
    const win = withTop(186);
    const box = boxIn(win, { top: 186, bottom: 0 });
    expect(regionOf(box, win, true)).toEqual(box);
  });
  it('Windows 裁窗口时带上四周的阴影；没有预留就不裁', () => {
    const win = withTop(186);
    expect(regionOf(boxIn(win, { top: 186, bottom: 0 }), win, false)).toEqual({ x: 0, y: 186, w: win.w, h: PANEL.h + PAD * 2 });
    expect(regionOf(boxIn(windowFor(PANEL), { top: 0, bottom: 0 }), windowFor(PANEL), false)).toBeNull();
    // 底下也空着（往下长过）：底下那截也裁掉
    const tall = { w: win.w, h: win.h + 100 };
    expect(regionOf(boxIn(tall, { top: 186, bottom: 100 }), tall, false)).toEqual({ x: 0, y: 186, w: win.w, h: PANEL.h + PAD * 2 });
  });
  it('点在面板外沿 12 以内算面板上（拖边改大小），再远就是外面', () => {
    const box = boxIn(withTop(100), { top: 100, bottom: 0 });
    expect(onPanel(box, [box.x - 10, box.y + 5])).toBe(true);
    expect(onPanel(box, [box.x - 13, box.y + 5])).toBe(false);
    // 顶上的预留里
    expect(onPanel(box, [box.x + 50, box.y - 40])).toBe(false);
  });
  it('动的时候两头都盖得住', () => {
    expect(union({ x: 40, y: 200, w: 380, h: 300 }, { x: 40, y: 90, w: 380, h: 410 })).toEqual({ x: 40, y: 90, w: 380, h: 410 });
  });
});

describe('往哪边长', () => {
  const up: Stand = { h: 388, spare: { top: 186, bottom: 0 }, room: { up: 186, down: 0 }, first: 'up' };
  it('抽屉：底边一直不动，矮下去、长上去都是顶边在动', () => {
    expect(spareAt(up, 300)).toEqual({ top: 274, bottom: 0 });
    expect(spareAt(up, 388)).toEqual({ top: 186, bottom: 0 });
    expect(spareAt(up, 500)).toEqual({ top: 74, bottom: 0 });
    // 要的比放得下的还多：到头为止，不会伸到窗口外面
    expect(spareAt(up, 900)).toEqual({ top: 0, bottom: 0 });
    expect(reach(up)).toBe(574);
  });
  it('顶上不够了才往下长，收起时回到原来的地方', () => {
    const s: Stand = { h: 300, spare: { top: 60, bottom: 180 }, room: { up: 60, down: 180 }, first: 'up' };
    expect(spareAt(s, 340)).toEqual({ top: 20, bottom: 180 });
    expect(spareAt(s, 400)).toEqual({ top: 0, bottom: 140 });
    expect(spareAt(s, 300)).toEqual(s.spare);
  });
  it('侧边：顶边不动，往下长', () => {
    const s: Stand = { h: 388, spare: { top: 0, bottom: 232 }, room: { up: 0, down: 232 }, first: 'down' };
    expect(spareAt(s, 250)).toEqual({ top: 0, bottom: 370 });
    expect(spareAt(s, 620)).toEqual({ top: 0, bottom: 0 });
  });
  it('贴着屏幕顶：窗口往下放大；后来拖到了底下：往上放大', () => {
    // 弹出时上面只有 10：预留 10，还差 176，底下有的是地方
    expect(makeRoom(186, { top: 10, bottom: 0 }, { above: 10, below: 600 })).toEqual({ up: 10, down: 176, addTop: 0, addBottom: 176 });
    // 已经放大过，不再放大
    expect(makeRoom(186, { top: 10, bottom: 176 }, { above: 10, below: 600 }).addBottom).toBe(0);
    // 留够了 186，又被拖到贴着屏幕顶：预留伸到屏幕外面去了，不能往那边长
    expect(makeRoom(186, { top: 186, bottom: 0 }, { above: 0, below: 600 })).toEqual({ up: 0, down: 186, addTop: 0, addBottom: 186 });
    // 弹出时贴着顶，拖到了屏幕底下：下面没地方，窗口往上扩
    expect(makeRoom(186, { top: 0, bottom: 0 }, { above: 500, below: 30 })).toEqual({ up: 156, down: 30, addTop: 156, addBottom: 30 });
    // 哪边都不够：有多少算多少
    expect(makeRoom(500, { top: 20, bottom: 0 }, { above: 20, below: 40 })).toEqual({ up: 20, down: 40, addTop: 0, addBottom: 40 });
  });
  it('面板上下各还有多少地方', () => {
    expect(roomAround(125, 400, { y: 25, h: 875 })).toEqual({ above: 100, below: 375 });
    expect(roomAround(-30, 400, { y: 25, h: 300 })).toEqual({ above: 0, below: 0 });
  });
});

describe('译文和对话各多高', () => {
  const fit = { base: 388, keep: 292, limit: 380 };
  it('译文用到多高：最后一张底下留 6；太长的在里面滚', () => {
    expect(keepOf(286, 388)).toBe(292);
    expect(keepOf(900, 388)).toBe(332);
  });
  it('没聊：内容多高就多高，面板跟着矮下去', () => {
    const tall = { ...fit, base: 619 };
    const d = chatHeight(128, 'empty', 0, tall.limit);
    expect(d).toBe(128);
    // 用户截图里那种 619 高的面板，译文只用到 292：打开 AI 收到 420，不再空一大截
    expect(panelHeight(tall, d)).toBe(420);
    // 多打一行、删掉一行都跟着
    expect(chatHeight(150, 'empty', 128, 380)).toBe(150);
    expect(chatHeight(128, 'empty', 150, 380)).toBe(128);
  });
  it('聊起来：至少 232，一次至少长 96，到上限为止，只长不缩', () => {
    expect(chatHeight(170, 'chat', 128, 380)).toBe(CHAT_H);
    expect(chatHeight(232, 'chat', 232, 380)).toBe(232);
    expect(chatHeight(240, 'chat', 232, 380)).toBe(232 + GROW_STEP);
    expect(chatHeight(180, 'chat', 328, 380)).toBe(328);
    expect(chatHeight(5000, 'chat', 328, 380)).toBe(380);
    expect(chatHeight(5000, 'chat', 380, 380)).toBe(380);
    // 又打开一段很长的对话：一步到位
    expect(chatHeight(5000, 'chat', 0, 380)).toBe(380);
  });
  it('一路长到头也停得下来', () => {
    let d = 128;
    const steps: number[] = [];
    for (let need = 150; need < 900; need += 7) {
      const next = chatHeight(need, 'chat', d, 380);
      expect(next).toBeGreaterThanOrEqual(d);
      if (next !== d) steps.push(next);
      d = next;
    }
    expect(steps).toEqual([232, 328, 380]);
  });
  it('拖小横条把上限调到很矮：听用户的', () => {
    expect(chatHeight(900, 'chat', 200, 200)).toBe(200);
    expect(chatHeight(900, 'chat', 328, 200)).toBe(200);
  });
  it('最高的时候译文至少露出一半', () => {
    expect(tallest(fit)).toBe(194 + 380);
    expect(panelHeight(fit, 380)).toBe(574);
    // 面板本来就很高：不会因为开了对话反而变矮
    expect(tallest({ base: 900, limit: 380 })).toBe(900);
  });
  it('侧边：两列里高的那个说了算', () => {
    expect(sideHeight({ keep: 292, limit: 620 }, 190)).toBe(292);
    expect(sideHeight({ keep: 120, limit: 620 }, 260)).toBe(260);
    expect(sideHeight({ keep: 120, limit: 620 }, 900)).toBe(620);
  });
  it('用户拖大了就留在那么大，不弹回去', () => {
    // 拖右下角：574 → 634，多出来的 60 给了对话（328 → 388），译文还是 246
    expect(panelHeight({ base: 388, keep: 246, limit: 388, dragged: 634 }, 388)).toBe(634);
    // 拖小横条：译文多留 90，对话 290，面板还是 574
    expect(panelHeight({ base: 388, keep: 284, limit: 290, dragged: 574 }, 290)).toBe(574);
    // 还没聊就拖到很高：聊起来先用面板里的地方，不接着往外长
    expect(tallest({ base: 388, limit: 380, dragged: 700 })).toBe(700);
    expect(sideHeight({ keep: 292, limit: 620, dragged: 376 }, 190)).toBe(376);
    expect(sideHeight({ keep: 292, limit: 620, dragged: 376 }, 500)).toBe(500);
  });
  it('往大里拖不压低上限，往小里拖听用户的', () => {
    // 只聊了一句、对话才 232 高时拖大 20：上限还是 380，不是 252
    expect(limitAfter(380, 252, true)).toBe(380);
    expect(limitAfter(380, 430, true)).toBe(430);
    expect(limitAfter(380, 290, false)).toBe(290);
  });
});

describe('毛玻璃上盖多少底色', () => {
  it('45% 盖 94%，30% 约七成半，100% 全盖，中间一路往上', () => {
    expect(tintOf(0.45)).toBeCloseTo(0.94, 2);
    expect(tintOf(0.3)).toBeGreaterThan(0.73);
    expect(tintOf(0.3)).toBeLessThan(0.77);
    expect(tintOf(1)).toBe(1);
    let last = 0;
    for (let v = 0.3; v <= 1.001; v += 0.05) {
      const now = tintOf(v);
      expect(now).toBeGreaterThanOrEqual(last);
      last = now;
    }
    // 设置里存了更小的（旧版本）也不会更透
    expect(tintOf(0)).toBe(tintOf(0.3));
  });
});
