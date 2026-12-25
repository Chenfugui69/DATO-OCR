import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

/** 元素的实际尺寸（ResizeObserver），用来给工具条这类内容会变的浮层定位。 */
/**
 * 量元素的大小，变了自动更新。元素是条件渲染的（一开始不在、后来才出现）就把"它在不在"放进 `deps`，
 * 不然只在第一次挂载时找元素，找不到就再也不量了（二级工具条对不齐就是这么来的）。
 */
export function useElementSize(
  ref: RefObject<HTMLElement | null>,
  fallback: { width: number; height: number },
  deps: unknown[] = [],
) {
  const [size, setSize] = useState(fallback);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      const w = el.offsetWidth;
      const h = el.offsetHeight;
      setSize((s) => (s.width === w && s.height === h ? s : { width: w, height: h }));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- deps 由调用方给
  }, [ref, ...deps]);
  return size;
}

/**
 * 变得很勤的值隔 `ms` 才放行一次；停下来以后，最后那个值一定会放行。
 *
 * 高刷新率的屏上鼠标每秒动一百多次。位置这类靠 transform 挪的东西每帧跟着走不花什么；
 * 文字、放大镜画面每变一次就要重画一次，跟到每秒 60 次就够了。
 */
export function useThrottled<T>(value: T, ms: number): T {
  const state = useRef({ shown: value, at: 0 });
  const [, rerender] = useState(0);
  if (!Object.is(state.current.shown, value) && performance.now() - state.current.at >= ms) {
    state.current = { shown: value, at: performance.now() };
  }
  const pending = !Object.is(state.current.shown, value);
  useEffect(() => {
    if (!pending) return;
    // 这次没放行：到点再渲染一次，免得最后一个值一直压着
    const wait = Math.max(0, ms - (performance.now() - state.current.at));
    const id = window.setTimeout(() => rerender((n) => n + 1), wait);
    return () => window.clearTimeout(id);
  });
  return state.current.shown;
}

/** 内容类的更新最多这么勤（毫秒）。略小于 60Hz 的一帧，60Hz 的屏上每帧都放行 */
export const CONTENT_INTERVAL = 15;

/**
 * 按 Esc 收起整个窗口（划词面板、输入翻译）。下拉框开着时这一下归它：先收下拉框，再按一次才轮到 `onEscape`。
 *
 * 下拉框开没开要在捕获阶段看：它自己也听 Esc、一收到就把菜单拆掉，等冒泡到 window 时已经看不出它刚才开着。
 * 收窗口留到冒泡时，里面的输入框还能自己拦下 Esc（改划词原文时只退出编辑）。
 * 按住不放只算第一下，不然下拉框刚收，自动重复的下一下就把窗口也收了。
 */
export function useEscape(onEscape: () => void): void {
  useEffect(() => {
    let forMenu: KeyboardEvent | null = null;
    const onCapture = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && document.querySelector('[role="listbox"]')) forMenu = e;
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.repeat || e === forMenu) return;
      // 输入法正开着：这一下是取消还没上屏的拼音，不是要收窗口（229 见 lib/platform.ts 的 isImeEnter）
      if (e.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      onEscape();
    };
    window.addEventListener('keydown', onCapture, true);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onCapture, true);
      window.removeEventListener('keydown', onKey);
    };
  }, [onEscape]);
}
