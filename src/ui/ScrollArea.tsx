// 实底上的滚动区：内容滚到边上时淡出去，不是被一刀切断。
//
// 做法是在滚动区上面盖一条从底色到透明的渐变，不用 mask 也不用模糊：mask 每滚一帧都要把整块内容先画到离屏再套，
// WebView2 上还有整块画不出来的先例；底是纯色时盖一条渐变看起来一模一样，而且滚动的内容不受影响。
// 所以只能用在纯色底上（底色用 --cn-scroll-bg 给，默认是页面底色）。半透明的面板、顶上有吸顶条的列表不要用。
//
// ref 接在里面真正滚动的那一层上（虚拟列表、滚动监听都要用它）。

import clsx from 'clsx';
import { forwardRef, useImperativeHandle, useLayoutEffect, useRef, type HTMLAttributes } from 'react';

export interface ScrollAreaProps extends HTMLAttributes<HTMLDivElement> {
  /** 哪边淡出 */
  edges?: 'top' | 'both';
  /** 停在头 / 尾时把那一边的渐变藏起来。内容顶上本来就留着空白的（渐变盖在空白上看不出来）不用开，少一个滚动监听 */
  watch?: boolean;
}

export const ScrollArea = forwardRef<HTMLDivElement, ScrollAreaProps>(function ScrollArea({ edges = 'top', watch = false, className, ...rest }, ref) {
  const own = useRef<HTMLDivElement>(null);
  useImperativeHandle(ref, () => own.current!, []);
  // 只改外面那层的 DOM 属性，不进 React 状态：滚动时不会重新渲染
  useLayoutEffect(() => {
    const el = own.current;
    if (!watch || !el) return;
    const box = el.parentElement!;
    const sync = () => {
      box.toggleAttribute('data-at-top', el.scrollTop <= 2);
      if (edges === 'both') box.toggleAttribute('data-at-end', el.scrollHeight - el.clientHeight - el.scrollTop <= 2);
    };
    // 内容变高变矮、换成另一份内容时也要重新看一眼，滚动条也可能跟着出现、消失
    const measure = () => {
      box.style.setProperty('--cn-scroll-bar', `${el.offsetWidth - el.clientWidth}px`);
      sync();
    };
    el.addEventListener('scroll', sync, { passive: true });
    const resized = new ResizeObserver(measure);
    const watchChildren = () => {
      resized.disconnect();
      resized.observe(el);
      for (const child of el.children) resized.observe(child);
      measure();
    };
    watchChildren();
    const swapped = new MutationObserver(watchChildren);
    swapped.observe(el, { childList: true });
    return () => {
      el.removeEventListener('scroll', sync);
      resized.disconnect();
      swapped.disconnect();
    };
  }, [watch, edges]);
  return (
    <div className="cn-scroll" data-edges={edges}>
      <div ref={own} className={clsx('cn-scroll__body', className)} {...rest} />
    </div>
  );
});
