// 页面顶上那条玻璃（main.css 的 .edge-glass）的开关：滚动区离开最顶上时，给页面标上 data-scrolled，玻璃淡出来。
//
// - page：滚动区和顶栏的父元素，--head-h、data-scrolled 都写在它上面
// - head：盖在滚动区上面的那一条。它多高就把 --head-h 写成多高（筛选折成两行时跟着变），
//   鼠标停在它或者标题栏上滚滚轮，照样滚下面的列表。没有盖着的东西（只要 data-scrolled）就传 null
// - 滚动区里标了 data-page-title 的大标题整个滚到 head 底下时，再标上 data-title-gone，顶栏里的小标题淡出来（PageTitle.tsx）
// - scroller：滚动区，要是定位元素（position: relative），不然哨兵不跟着内容滚
//
// 全部直接改 DOM，不走 React 状态：滚动时一行脚本都不跑，页面也不会重新渲染。

import { useLayoutEffect, useRef, type RefObject } from 'react';

import { isMac } from '@/lib/platform';
import { wheelTicks } from '@/lib/wheel';

/** 滚过这么多才算离开最顶上：列表顶上本来就留着 6px 空，刚动一点时玻璃底下还没有东西 */
const SCROLLED_AT = 5;
/** 隔这么久（毫秒）没动静，下一下算新的一次 */
const PAUSE_MS = 200;

type Ref = RefObject<HTMLElement | null>;

export function useHeadEdge(page: Ref, head: Ref | null, scroller: Ref): void {
  const live = useRef<{ page: HTMLElement; head: HTMLElement | null; scroller: HTMLElement; stop: () => void } | null>(null);

  // 每次渲染完看一眼，元素换了才重新挂：有的页面要等数据回来才画出来，第一次渲染时这几个元素还没有
  useLayoutEffect(() => {
    const now = { page: page.current, head: head?.current ?? null, scroller: scroller.current };
    const old = live.current;
    if (old && old.page === now.page && old.head === now.head && old.scroller === now.scroller) return;
    old?.stop();
    live.current =
      now.page && now.scroller ? { page: now.page, head: now.head, scroller: now.scroller, stop: attach(now.page, now.head, now.scroller) } : null;
  });
  useLayoutEffect(
    () => () => {
      live.current?.stop();
      live.current = null;
    },
    [],
  );
}

/**
 * 换了筛选、搜索词（`key` 变了）就回到最顶上，不然是从新列表的中间看起。
 * 新结果没回来时旧的还垫着（`waiting`）：等新的来了再回，不然旧列表会先跳一下
 */
export function useTopOnChange(scroller: Ref, key: string, waiting: boolean): void {
  const at = useRef(key);
  useLayoutEffect(() => {
    if (waiting || at.current === key) return;
    at.current = key;
    if (scroller.current) scroller.current.scrollTop = 0;
  }, [scroller, key, waiting]);
}

function attach(page: HTMLElement, head: HTMLElement | null, scroller: HTMLElement): () => void {
  // 大标题：一直在 DOM 里（换分类只换字），挂的时候找一次就够
  const title = head && scroller.querySelector('[data-page-title]');
  // 滚动区最顶上放一个看不见的哨兵，它滚出去了 = 离开最顶上
  const mark = document.createElement('i');
  mark.ariaHidden = 'true';
  mark.style.cssText = `position:absolute;top:0;left:0;width:1px;height:${SCROLLED_AT}px;pointer-events:none`;
  scroller.prepend(mark);
  const seen = new IntersectionObserver(
    (entries) => {
      const last = entries[entries.length - 1];
      if (last) page.dataset.scrolled = String(!last.isIntersecting);
    },
    { root: scroller },
  );
  seen.observe(mark);

  const stopHead = head && attachHead(page, head, scroller, title);
  return () => {
    seen.disconnect();
    mark.remove();
    delete page.dataset.scrolled;
    stopHead?.();
  };
}

function attachHead(page: HTMLElement, head: HTMLElement, scroller: HTMLElement, title: Element | null | undefined): () => void {
  let height = -1;
  let gone: IntersectionObserver | undefined;
  /** 大标题的下沿过了顶栏的下沿才算滚走：早了的话，大的还在从小的后面经过，两个标题叠在一起 */
  const watchTitle = () => {
    gone?.disconnect();
    if (!title) return;
    gone = new IntersectionObserver(
      (entries) => {
        const last = entries[entries.length - 1];
        // 窗口矮到标题在下沿外面也是「不相交」，那不算滚走
        if (last) page.dataset.titleGone = String(!last.isIntersecting && last.boundingClientRect.top < height);
      },
      { root: scroller, rootMargin: `${-height}px 0px 0px` },
    );
    gone.observe(title);
  };
  const measure = () => {
    if (head.offsetHeight === height) return;
    height = head.offsetHeight;
    page.style.setProperty('--head-h', `${height}px`);
    watchTitle();
  };
  // 不在这里当场量：一量就要先把整页排一遍，再写 --head-h 又得整页重算，几百张图的截图库切过来会多顿几十毫秒。
  // 挂上时它自己会先来一次，在排完版、上屏之前，看不到中间状态
  const resized = new ResizeObserver(measure);
  resized.observe(head);

  // 顶栏、标题栏不在滚动区里，滚轮滚不动下面的列表：转过去
  let goal = 0;
  let last = -PAUSE_MS;
  let smooth = false;
  const onWheel = (e: WheelEvent) => {
    // 带 ctrl 的是触控板捏合；滚动区里面的它自己会滚
    if (e.ctrlKey || !e.deltaY || (e.target instanceof Node && scroller.contains(e.target))) return;
    // 平不平滑只看头一下，一次里不换：触控板划得快时中间也有上百的大步，半路换成平滑再换回来，没走完的那截就丢了
    const fresh = e.timeStamp - last >= PAUSE_MS;
    last = e.timeStamp;
    // Windows 上头一下就是一整格的是鼠标滚轮，要自己补上平滑；触控板是从小步开始的。看拨了几格，不看多少像素：
    // 显示缩放 175% 时一格只有 57 像素。macOS 不用补：滚轮在 Rust 里已经换成连续的小增量了（platform/macos/wheel.rs）
    if (fresh) smooth = !isMac && wheelTicks(e) !== 0 && document.documentElement.dataset.reducedMotion !== 'true';
    if (!smooth) {
      scroller.scrollTop += e.deltaY;
      return;
    }
    // 连着拨几格：从上一格要去的地方接着加，不从半路上算，不然越拨越慢
    const from = fresh ? scroller.scrollTop : goal;
    goal = Math.max(0, Math.min(scroller.scrollHeight - scroller.clientHeight, from + e.deltaY));
    scroller.scrollTo({ top: goal, behavior: 'smooth' });
  };
  const area = page.closest<HTMLElement>('.content') ?? page;
  area.addEventListener('wheel', onWheel, { passive: true });

  return () => {
    resized.disconnect();
    gone?.disconnect();
    delete page.dataset.titleGone;
    area.removeEventListener('wheel', onWheel);
    page.style.removeProperty('--head-h');
  };
}
