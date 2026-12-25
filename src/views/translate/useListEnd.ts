import { useEffect, type RefObject } from 'react';

/**
 * 译文列表下面还有没露出来的，就在列表上挂 `data-more`（样式据此让底边渐渐淡出）；都露出来了就不挂，
 * 最后一张不会发虚。只在"有 / 没有"变的那一下改属性，滚动时别的什么都不碰。
 *
 * 列表是翻译源问回来才有的，卡片会多会少、会变高，所以盯着里面的增减和大小，不只听滚动。
 * `key` 变了（翻译区换了新的）重新认一遍
 */
export function useListEnd(body: RefObject<HTMLElement>, key: unknown) {
  useEffect(() => {
    const el = body.current;
    if (!el) return;
    let list: HTMLElement | null = null;
    const look = () => {
      if (!list) return;
      const more = list.scrollHeight - list.clientHeight - list.scrollTop > 2;
      if (more !== list.hasAttribute('data-more')) list.toggleAttribute('data-more', more);
    };
    const sizes = new ResizeObserver(look);
    const find = () => {
      const now = el.querySelector<HTMLElement>('.tr-box__cards');
      if (now !== list) sizes.disconnect();
      list = now;
      if (!list) return;
      // 已经盯着的再盯一次没有影响
      sizes.observe(list);
      for (const card of list.children) sizes.observe(card);
    };
    find();
    const inside = new MutationObserver(find);
    inside.observe(el, { childList: true, subtree: true });
    el.addEventListener('scroll', look, { capture: true, passive: true });
    return () => {
      sizes.disconnect();
      inside.disconnect();
      el.removeEventListener('scroll', look, { capture: true });
    };
  }, [body, key]);
}
