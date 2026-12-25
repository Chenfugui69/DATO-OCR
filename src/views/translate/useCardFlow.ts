import { useLayoutEffect, type RefObject } from 'react';

const FLOW: KeyframeAnimationOptions = { duration: 200, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' };

/**
 * 某张卡片变高、变矮时，下面的卡片滑到新位置，不是一跳；变高的那张从上往下露出来。
 *
 * ResizeObserver 在排版之后、上屏之前回调：这时算出每张卡片挪了多少，用位移动画从原处滑过去。只动 translate 和
 * clip-path，不重新排版。`ids` 变了（开关了某个源、换了顺序）重新认一遍有哪些卡片。
 */
export function useCardFlow(list: RefObject<HTMLElement>, ids: string) {
  useLayoutEffect(() => {
    const el = list.current;
    if (!el) return;
    const cards = [...el.children].filter((c): c is HTMLElement => c instanceof HTMLElement && c.classList.contains('tr-card'));
    const measure = () => cards.map((card) => ({ card, top: card.offsetTop, height: card.offsetHeight }));
    let last = measure();
    let width = el.clientWidth;
    const observer = new ResizeObserver(() => {
      const next = measure();
      const before = last;
      last = next;
      // 面板在变宽变窄：每一帧都在重新折行，跟着滑只会拖泥带水
      const resized = el.clientWidth !== width;
      width = el.clientWidth;
      if (resized || document.documentElement.dataset.reducedMotion === 'true' || folding(el)) return;
      next.forEach(({ card, top, height }, i) => {
        const was = before[i]!;
        const moved = was.top - top;
        const grown = height - was.height;
        // composite: 'add'：上一段还没滑完又变了，接着现在的位置走，不从头来
        if (Math.abs(moved) > 0.5) card.animate([{ translate: `0 ${moved}px` }, { translate: '0 0' }], { ...FLOW, composite: 'add' });
        if (grown > 0.5) {
          const round = getComputedStyle(card).borderRadius;
          card.animate([{ clipPath: `inset(0 0 ${grown}px 0 round ${round})` }, { clipPath: `inset(0 0 0 0 round ${round})` }], FLOW);
        }
      });
    });
    for (const card of cards) observer.observe(card);
    return () => observer.disconnect();
  }, [list, ids]);
}

/** 有卡片正在折叠 / 展开：那段动画自己每一帧都在改高度，下面的卡片已经跟着平滑地挪了 */
const folding = (el: HTMLElement) =>
  el.getAnimations({ subtree: true }).some((a) => a instanceof CSSTransition && a.transitionProperty === 'grid-template-rows');
