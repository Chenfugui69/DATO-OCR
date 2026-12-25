// 划词面板在窗口里的摆法：平时贴着四周的透明边（和预留）摆；展开、长高、收起时先按原来的样子定住，
// 再用一条曲线走到新的样子，毛玻璃、收鼠标的那一块跟着走。窗口本身在这期间不变，才不会一顿一顿地跳。
//
// 每次展开 / 收起 / 长高是一「趟」。中间又弹出来了、又收起了、又点了一下，前一趟就作废：
// 它后面的步子都不能再碰窗口（`alive`），不然会剩下半截面板或者一块空玻璃。

import { useRef, useState, type CSSProperties, type RefObject } from 'react';
import { flushSync } from 'react-dom';

import { system } from '@/lib/ipc';
import { still } from '@/views/ai/motion';

import { boxIn, PAD, regionOf, union, type Box, type Size, type Spare } from './panel';

export const ANIM_MS = 340;
export const EASE = 'cubic-bezier(0.32, 0.72, 0, 1)';

export const frame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));
export const wait = (ms: number) => new Promise<void>((r) => window.setTimeout(r, ms));

const winSize = (): Size => ({ w: window.innerWidth, h: window.innerHeight });
const rectOf = (b: Box) => ({ x: b.x, y: b.y, width: b.w, height: b.h });
const sameBox = (a: Box, b: Box) => Math.abs(a.x - b.x) + Math.abs(a.y - b.y) + Math.abs(a.w - b.w) + Math.abs(a.h - b.h) < 0.5;

/** 改窗口前等几帧（见 `moveWindow`） */
const MOVE_DELAY_FRAMES = 1;

/**
 * 面板往外长的时候，毛玻璃背板的动画晚几帧再开始。背板是系统合成器做的动画，命令一到就动；页面的
 * 过渡要过两三帧才上屏。同时开始的话背板跑在前面，面板还没长到那里就先露出一条空的毛玻璃
 * （连拍里看得到，背后是浅色窗口时很显眼）。晚一点只是面板最前沿那一小条暂时没有模糊，看不出来。
 * 收起时相反，背板先缩没关系，不用等
 */
async function lagBackdrop(el: HTMLElement | null) {
  // 先等页面这边的过渡真的开始（刚挂上对话区、主线程正忙的时候，可能要过好几帧），再多让两帧
  const running = el?.getAnimations?.() ?? [];
  await Promise.race([Promise.all(running.map((a) => a.ready.catch(() => undefined))), wait(160)]);
  for (let i = 0; i < 2; i += 1) await frame();
}

function build(el: RefObject<HTMLElement>, blur: () => boolean, setSpare: (s: Spare) => void, setHeld: (h: (Box & { ms: number }) | null) => void) {
  let spare: Spare = { top: 0, bottom: 0 };
  let held = false;
  let round = 0;
  let moving = false;

  const put = (next: Spare) => {
    spare = next;
    held = false;
    setSpare(next);
    setHeld(null);
  };
  const hold = (box: Box, ms: number) => {
    held = true;
    setHeld({ ...box, ms });
  };
  /** 告诉系统面板现在是哪一块：收鼠标的范围、毛玻璃的范围 */
  const tell = (box: Box) => {
    void system.setRegion(((r) => r && rectOf(r))(regionOf(box, winSize())));
    // 没有预留就是铺满（四周的透明边系统那边会扣），窗口变大小时自己跟着变
    if (blur()) void system.backdrop(spare.top > 0 || spare.bottom > 0 || held ? rectOf(box) : null);
  };

  return {
    spare: () => spare,
    /** 面板现在在窗口的哪一块；正在动的话是这一刻的样子 */
    box(): Box {
      if (!held || !el.current) return boxIn(winSize(), spare);
      const r = el.current.getBoundingClientRect();
      return { x: r.left, y: r.top, w: r.width, h: r.height };
    },
    /** 正在展开 / 收起 / 长高 */
    moving: () => moving,
    /** 开始新的一趟，前一趟作废 */
    begin(): number {
      moving = true;
      return ++round;
    },
    alive: (mine: number) => mine === round,
    end(mine: number) {
      if (mine === round) moving = false;
    },
    cancel() {
      round += 1;
      moving = false;
    },
    put,
    hold,
    tell,
    /** 停在新的样子上 */
    rest(next: Spare, also?: () => void) {
      flushSync(() => {
        put(next);
        also?.();
      });
      tell(boxIn(winSize(), next));
    },
    /**
     * 从 `from` 走到 `goal`（要等页面排好才知道多大的，给一个函数，定住之后才问）。
     * `before`：定住的那一刻页面上跟着变的；`along`：开始走的那一刻跟着变的（和外框同一条曲线）。
     * 走完还定在那里，由调用的人接着 `rest`。返回 false = 半路作废了，后面什么都别做
     */
    async glide(mine: number, from: Box, goal: Box | (() => Box), { ms = ANIM_MS, before, along }: { ms?: number; before?: () => void; along?: () => void } = {}): Promise<boolean> {
      flushSync(() => {
        before?.();
        hold(from, 0);
      });
      const to = typeof goal === 'function' ? goal() : goal;
      if (ms === 0 || still()) {
        flushSync(() => {
          along?.();
          hold(to, 0);
        });
        return true;
      }
      void system.setRegion(((r) => r && rectOf(r))(regionOf(union(from, to), winSize())));
      await frame();
      await frame();
      if (mine !== round) return false;
      flushSync(() => {
        along?.();
        hold(to, ms);
      });
      if (blur() && !sameBox(from, to)) {
        const go = () => mine === round && void system.backdrop(rectOf(to), ms);
        if (to.h > from.h || to.w > from.w) void lagBackdrop(el.current).then(go);
        else go();
      }
      await wait(ms + 40);
      return mine === round;
    },
    /**
     * 改窗口的位置大小，面板在屏幕上一动不动：外框先在页面里挪到 \`box\`（按新窗口算的位置）。
     * 两件事要落在同一帧，不然会闪一下：网页改了之后要过一两帧才真正上屏，改窗口却几乎立刻生效，所以等网页这一帧交出去了再改。
     */
    async moveWindow(at: { x: number; y: number }, size: Size, box: Box, also?: () => void) {
      flushSync(() => {
        also?.();
        hold(box, 0);
      });
      const delay = (window as unknown as { __moveDelay?: number }).__moveDelay ?? MOVE_DELAY_FRAMES;
      for (let i = 0; i < delay; i += 1) await frame();
      await system.setBounds(at.x, at.y, size.w, size.h, blur() ? rectOf(box) : undefined);
      // 页面知道自己变大了要晚一两帧，后面的位置都按新的大小算，等它
      for (let i = 0; i < 12 && (Math.abs(window.innerWidth - size.w) > 1 || Math.abs(window.innerHeight - size.h) > 1); i += 1) await frame();
    },
  };
}

export type Stage = ReturnType<typeof build>;

/** 面板的外框。`style` 挂在外框上，`moving` 是这会儿走一趟要多久（0 = 没在走） */
export function useStage(el: RefObject<HTMLElement>, blur: boolean): { stage: Stage; spare: Spare; moving: number; style: CSSProperties } {
  const blurNow = useRef(blur);
  blurNow.current = blur;
  const [spare, setSpare] = useState<Spare>({ top: 0, bottom: 0 });
  const [held, setHeld] = useState<(Box & { ms: number }) | null>(null);
  const [stage] = useState(() => build(el, () => blurNow.current, setSpare, setHeld));
  const style: CSSProperties = held
    ? {
        left: held.x,
        top: held.y,
        width: held.w,
        height: held.h,
        transition: held.ms > 0 ? ['left', 'top', 'width', 'height'].map((p) => `${p} ${held.ms}ms ${EASE}`).join(', ') : 'none',
      }
    : { left: PAD, right: PAD, top: PAD + spare.top, bottom: PAD + spare.bottom };
  return { stage, spare, moving: held?.ms ?? 0, style };
}
