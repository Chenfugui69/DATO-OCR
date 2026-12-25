// 贴图上的滚轮（只有 Windows 用：WebView2 自己收滚轮；macOS 在原生层就接走了，见 platform/macos/pin_surface.rs）。
// 页面只把滚了多少换算成"几格"报上去，缩放、锚点、动画都在 Rust（pin_live.rs）。

import { isPinchWheel, NOTCH, PINCH_PER_PX, scrollPx, wheelTicks, ZOOM_PER_NOTCH } from '@/lib/wheel';

export interface PinRoll {
  /** 缩放几格（往上为正） */
  zoom: number;
  /** 不透明度几格 */
  opacity: number;
  /** 连续的小增量（触控板、捏合、平滑滚动软件）：直接跟手，不用再补过程 */
  direct: boolean;
}

/** 一个滚轮事件是滚了几格。横着滚返回 null */
export function pinRoll(e: Pick<WheelEvent, 'deltaX' | 'deltaY' | 'deltaMode' | 'ctrlKey'> & { wheelDeltaY?: number }): PinRoll | null {
  const px = scrollPx(e).y;
  if (!px) return null;
  // 触控板捏合发的是带 Ctrl 的滚轮
  if (isPinchWheel(e, false)) return { zoom: (-px * PINCH_PER_PX) / Math.log(ZOOM_PER_NOTCH), opacity: 0, direct: true };
  // 鼠标：正好是一格的整数倍。触控板、高分辨率滚轮是零头，按像素算、直接跟手
  const ticks = wheelTicks(e);
  const direct = !ticks;
  const notches = direct ? -px / NOTCH : ticks;
  return e.ctrlKey ? { zoom: 0, opacity: notches, direct } : { zoom: notches, opacity: 0, direct };
}

/** 监听滚轮，一帧里的几个事件合成一次再报。返回取消监听 */
export function listenPinWheel(el: HTMLElement, send: (roll: PinRoll) => void): () => void {
  let sum: PinRoll | null = null;
  let raf = 0;
  const flush = () => {
    raf = 0;
    const roll = sum;
    sum = null;
    if (roll) send(roll);
  };
  const onWheel = (e: WheelEvent) => {
    // 不拦的话按着 Ctrl 会把整个页面放大
    e.preventDefault();
    const roll = pinRoll(e);
    if (!roll) return;
    sum = sum
      ? { zoom: sum.zoom + roll.zoom, opacity: sum.opacity + roll.opacity, direct: sum.direct && roll.direct }
      : roll;
    if (!raf) raf = requestAnimationFrame(flush);
  };
  el.addEventListener('wheel', onWheel, { passive: false });
  return () => {
    cancelAnimationFrame(raf);
    el.removeEventListener('wheel', onWheel);
  };
}
