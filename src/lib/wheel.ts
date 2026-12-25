// 滚轮用来缩放、调粗细、切层级时怎么算：按滚了多少像素算，不按来了几个事件算。
//
// 按事件算的话，触控板划一下、平滑滚动软件把一格拆成几十个小事件，都会被放大几十倍，一滚就冲到头。
// 页面自己的滚动不归这里管，那是系统的事。
//
// macOS 上普通鼠标的滚轮先经过 Rust 换算（src-tauri/src/platform/macos/wheel.rs）：一格合计正好 60 像素，多半已经拆成
// 一串小增量。Windows 的 WebView2 一格是一整个事件，像素数跟着显示缩放、"一次滚几行"变（100% 是 100，150% 约 67），
// 所以是不是一格看旧字段 `wheelDeltaY`，不看像素。

import { isMac } from './platform';
import { useSettingsStore } from './settings';
import type { Settings } from './types';

/** 拨一格是多少像素。macOS 的值和 wheel.rs 的 NOTCH 是同一个，要改一起改 */
export const NOTCH = isMac ? 60 : 100;
/** 拨一格放大多少倍 */
export const ZOOM_PER_NOTCH = 1.1;
/** 一次最多按这么多像素算，免得一下飞到最大 */
const MAX_ZOOM_PX = 240;
/** 停这么久（毫秒）之后，不到一格的零头不算了 */
const IDLE_MS = 250;

/** 这两种窗口里滚轮不滚东西，只切层级、调粗细、缩放，Rust 那边就没乘速度（wheel.rs 的 `WheelUse::Step`、`Pin`） */
const UNSCALED_VIEWS = ['capture', 'pin'];

/** 页面的滚轮事件，或者 React 包了一层的（旧字段只在原生的那个上有） */
type AnyWheel = Pick<WheelEvent, 'deltaX' | 'deltaY' | 'deltaMode'> & { ctrlKey?: boolean; wheelDeltaY?: number; nativeEvent?: object };
/** 旧字段 `wheelDeltaY`：鼠标拨一格总是 ±120，不管显示缩放是多少、系统设成一次滚几行 */
const TICK = 120;
/**
 * 带 Ctrl 的滚轮，一下不到这么多像素的是触控板捏合（一次多半只有几个像素）。鼠标的一格在 100% 缩放下是 100 像素，
 * 显示缩放越大这个数越小（300% 时约 33），所以不能拿一整格当界线。捏合的 `wheelDeltaY` 也是 ±120，不能靠它认
 */
const PINCH_BELOW = 30;

/** Windows 触控板捏合发的滚轮事件。macOS 的捏合是单独的手势事件（见 attachZoom） */
export function isPinchWheel(e: AnyWheel, mac = isMac): boolean {
  return !mac && !!e.ctrlKey && Math.abs(scrollPx(e).y) < PINCH_BELOW;
}

/** Windows 鼠标拨了几整格，往上为正；触控板、高分辨率滚轮的零头是 0（按像素算） */
export function wheelTicks(e: AnyWheel): number {
  const ticks = ((e.nativeEvent as AnyWheel | undefined) ?? e).wheelDeltaY ?? 0;
  return ticks % TICK === 0 ? ticks / TICK : 0;
}

/** 设置里的「滚动速度」已经乘进增量里几倍了。只有 macOS 开着平滑时才乘 */
export function speedInDelta(mac: boolean, view: string | undefined, general: Pick<Settings['general'], 'smoothScroll' | 'scrollSpeed'> | undefined): number {
  if (!mac || UNSCALED_VIEWS.includes(view ?? '') || !general?.smoothScroll) return 1;
  return general.scrollSpeed > 0 ? general.scrollSpeed / 100 : 1;
}

/** 页面该滚多少像素（有的设备按"行""页"报，统一成像素）。自己接管滚动时用它，「滚动速度」照样管用 */
export function scrollPx(e: Pick<WheelEvent, 'deltaX' | 'deltaY' | 'deltaMode'>): { x: number; y: number } {
  const unit = e.deltaMode === 1 ? NOTCH / 3 : e.deltaMode === 2 ? NOTCH : 1;
  return { x: e.deltaX * unit, y: e.deltaY * unit };
}

/**
 * 拨了多少像素，一格正好是 NOTCH。给缩放、调粗细、切层级用。
 *
 * 「滚动速度」只该管滚动，这里把它除回去：速度调到 200%，拨一格还是一档、还是 1.1 倍。
 * 触控板的增量没乘过速度，页面又分不出来，也会一起除：速度调快了，双指滑着缩放会慢一点（捏合不受影响）。
 *
 * Windows 上鼠标的整格也折算成 NOTCH：显示缩放 150% 时一格只有 67 像素，照原样算的话快拨时隔一格才走一档，
 * 识字图拨一格也放大不到 1.1 倍。
 */
export function wheelPx(e: AnyWheel, mac = isMac): { x: number; y: number } {
  const view = typeof document === 'undefined' ? undefined : document.documentElement.dataset.view;
  const k = speedInDelta(mac, view, useSettingsStore.getState().settings?.general);
  const { x, y } = scrollPx(e);
  const ticks = mac || isPinchWheel(e, mac) ? 0 : wheelTicks(e);
  return { x: x / k, y: ticks && y ? -ticks * NOTCH : y / k };
}

/**
 * 滚一格走一档：往下滚返回 1，往上返回 -1，还不到返回 0。滚过半格就走（四舍五入）—— 一格常常被拆成两三百毫秒的
 * 一串小增量，等整格走完再变会觉得慢半拍。一个事件最多一档，拨得再快也是一格一档。
 * 换了方向、停下来一会儿，零头就清掉。
 */
export function createStepper(step = NOTCH): (px: number, now?: number) => -1 | 0 | 1 {
  let sum = 0;
  let dir = 0;
  let last = -Infinity;
  return (px, now = performance.now()) => {
    if (!px) return 0;
    const sign = px > 0 ? 1 : -1;
    if (sign !== dir || now - last > IDLE_MS) sum = 0;
    dir = sign;
    last = now;
    sum += Math.abs(px);
    if (sum < step / 2) return 0;
    // 走掉一档。一下来得太多的不留着，不然停手之后还会接着走
    sum = Math.min(sum - step, 0);
    return sign;
  };
}

/** 滚了 `px` 像素（往上为负）要乘的倍数：往上滚放大，一格 1.1 倍 */
export function zoomFactor(px: number): number {
  const dy = Math.max(-MAX_ZOOM_PX, Math.min(MAX_ZOOM_PX, px));
  return Math.exp((-dy * Math.log(ZOOM_PER_NOTCH)) / NOTCH);
}

/** 两下隔得比这短（毫秒）、又没有变大：当成上一下的余波 */
const TAIL_MS = 120;
/** 这一下滚轮是缩放、是滚动（交给页面），还是不要（缩放的余波） */
export type ZoomGate = (e: AnyWheel & Pick<WheelEvent, 'metaKey'>, now?: number) => 'zoom' | 'scroll' | 'drop';

/**
 * 按着 ⌘（Windows 是 Ctrl）滚是缩放，不按是滚动。触控板松手后还有一串越来越小的惯性，这时按下 ⌘（滚完马上 ⌘C、⌘S）
 * 不该突然缩放；缩完松开 ⌘，剩下的惯性也不该把图滚走。鼠标的一整格是用户实实在在拨的，每格都照当时按着的键算。
 */
export function createZoomGate(mac = isMac): ZoomGate {
  let last = { at: -Infinity, size: 0, zoom: false };
  // 不用事件自己的时刻：别的平滑滚动软件合成的事件可能不带，全是同一个数
  return (e, now = performance.now()) => {
    const pinch = isPinchWheel(e, mac);
    const want = pinch || !!e.ctrlKey || (mac && e.metaKey);
    const { x, y } = scrollPx(e);
    const size = Math.max(Math.abs(x), Math.abs(y));
    const whole = !mac && !pinch && wheelTicks(e) !== 0;
    const tail = !pinch && !whole && now - last.at < TAIL_MS && size <= last.size;
    const zoom = tail ? last.zoom : want;
    last = { at: now, size, zoom };
    return zoom ? (want ? 'zoom' : 'drop') : 'scroll';
  };
}

/** 捏合手势（WebKit）的事件，不在标准的 DOM 类型里 */
interface PinchEvent extends UIEvent {
  scale: number;
  clientX: number;
  clientY: number;
}

/** 一个事件就有这么多像素的是一整格（Windows 的滚轮，wheelPx 已经折算过显示缩放；关了平滑的 macOS），要自己补上过程；更小的本来就是连续的，直接跟手 */
const WHOLE_NOTCH = NOTCH * 0.9;
/** 弹簧快慢（每秒），约 60ms 走一半。和贴图缩放、macOS 滚轮平滑是同一种弹簧（src-tauri/src/spring.rs） */
const SPRING_W = 30;
/** Windows 触控板捏合发的是带 Ctrl 的滚轮，增量很小，要灵敏些 */
export const PINCH_PER_PX = 0.01;

/**
 * 让一块地方能用滚轮、触控板双指、捏合来缩放。每帧最多调一次 `apply(这一帧要乘的倍数, 鼠标位置)`。
 * `stop()` 停掉没走完的（按按钮、开始拖动时调），`detach()` 摘掉监听。
 * `gate`：不是每一下滚轮都是缩放的地方（编辑窗口：不按键时要滚图）给一个，见 `createZoomGate`。
 */
export function attachZoom(
  el: HTMLElement,
  apply: (factor: number, clientX: number, clientY: number) => void,
  gate?: ZoomGate,
): { stop: () => void; detach: () => void } {
  // 都按 ln(倍数) 算，相加就是相乘
  let direct = 0;
  let spring = 0; // 离目标还差多少（负的 = 还要放大）
  let speed = 0;
  let raf = 0;
  let last = 0;
  let x = 0;
  let y = 0;
  /** 捏合进行中：上一次报的倍数。这时同一个动作还会来滚轮事件，不认 */
  let pinch: number | null = null;

  const frame = (now: number) => {
    const dt = last ? Math.min(0.05, (now - last) / 1000) : 1 / 60;
    last = now;
    let moved = direct;
    direct = 0;
    if (spring || speed) {
      const k = (speed + SPRING_W * spring) * dt;
      const fade = Math.exp(-SPRING_W * dt);
      const before = spring;
      speed = (speed - SPRING_W * k) * fade;
      spring = (spring + k) * fade;
      if (Math.abs(spring) < 0.0005 && Math.abs(speed) < 0.005) spring = speed = 0;
      moved += spring - before;
    }
    raf = spring || speed ? requestAnimationFrame(frame) : 0;
    if (!raf) last = 0;
    if (moved) apply(Math.exp(moved), x, y);
  };
  const kick = () => {
    if (!raf) raf = requestAnimationFrame(frame);
  };
  const stop = () => {
    cancelAnimationFrame(raf);
    raf = last = direct = spring = speed = 0;
  };

  const onWheel = (e: WheelEvent) => {
    const what = pinch === null && gate ? gate(e) : 'zoom';
    if (what === 'scroll') return;
    e.preventDefault();
    if (pinch !== null || what === 'drop') return;
    const px = wheelPx(e).y;
    if (!px) return;
    x = e.clientX;
    y = e.clientY;
    if (isPinchWheel(e)) {
      direct -= px * PINCH_PER_PX;
    } else if (Math.abs(px) >= WHOLE_NOTCH && document.documentElement.dataset.reducedMotion !== 'true') {
      const by = Math.log(zoomFactor(px));
      // 反着拨：没走完的不要了，立刻掉头
      if (spring * by > 0) spring = speed = 0;
      spring -= by;
    } else {
      direct += Math.log(zoomFactor(px));
    }
    kick();
  };
  const onPinchStart = (e: Event) => {
    e.preventDefault();
    stop();
    pinch = 1;
  };
  const onPinch = (e: Event) => {
    e.preventDefault();
    const g = e as PinchEvent;
    if (pinch === null || !(g.scale > 0)) return;
    direct += Math.log(g.scale / pinch);
    pinch = g.scale;
    x = g.clientX;
    y = g.clientY;
    kick();
  };
  const onPinchEnd = (e: Event) => {
    e.preventDefault();
    pinch = null;
  };
  el.addEventListener('wheel', onWheel, { passive: false });
  el.addEventListener('gesturestart', onPinchStart);
  el.addEventListener('gesturechange', onPinch);
  el.addEventListener('gestureend', onPinchEnd);
  return {
    stop,
    detach: () => {
      stop();
      el.removeEventListener('wheel', onWheel);
      el.removeEventListener('gesturestart', onPinchStart);
      el.removeEventListener('gesturechange', onPinch);
      el.removeEventListener('gestureend', onPinchEnd);
    },
  };
}
