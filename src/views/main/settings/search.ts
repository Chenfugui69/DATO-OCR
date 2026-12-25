// 设置里的搜索：所有分类都画出来，只留标题、说明里有这些字的行。
//
// 直接改 DOM 上的标记（.set-miss），不动各个设置项自己的渲染：几百行设置不用每打一个字都重新渲染一遍。
// 哪些留下由 matchGroup 决定，它不碰 DOM，单独写了测试。

/** 一行能被搜到的字，和它外面套着的容器（两栏、「更多」这些）的序号 */
export interface SearchItem {
  text: string;
  boxes: number[];
}

export const wordsOf = (query: string): string[] => query.trim().toLowerCase().split(/\s+/).filter(Boolean);

/**
 * 一组里哪几行、哪几个容器留下。`head` 是分类名加组标题：它对上了整组都留；
 * 几个词可以一半在标题里、一半在行里（「剪贴板 动画」）。`title` 只是组标题：行里只写了「颜色」的，
 * 连着组标题搜「选区框颜色」也要搜得到。
 */
export function matchGroup(
  { head, title = '' }: { head: string; title?: string },
  items: SearchItem[],
  boxCount: number,
  words: string[],
): { items: boolean[]; boxes: boolean[]; any: boolean } {
  const top = head.toLowerCase();
  const whole = words.every((w) => top.includes(w));
  const kept = items.map(({ text }) => {
    const label = text.toLowerCase();
    const joined = title.toLowerCase() + label;
    return whole || words.every((w) => top.includes(w) || joined.includes(w));
  });
  const boxes = Array.from({ length: boxCount }, (_, b) => items.some((item, i) => kept[i] && item.boxes.includes(b)));
  return { items: kept, boxes, any: kept.some(Boolean) };
}

/** 算一行的：设置行、AI 服务和翻译源那种行；`data-item` 是要整块留下或藏掉的（一家服务、关于里的那块标志） */
const ITEM = '.set-row, .svc, [data-item]';
/** 装着好几行的容器：里面一行都没留下时自己也要藏起来，不然剩一块空白。
 *  整块灰底也算：只有组的说明（写在灰底外面）对上时，不留一条空的灰底 */
const BOX = '.set-rows, .set-grid, .set-more, .set-sub';

/** 设置行只认标题和说明，不认右边、下面那些控件里的字：下拉的当前值、按钮样式预览里夹的样式表都不该命中 */
function textOf(el: HTMLElement): string {
  const label = el.matches('.set-row') ? (el.querySelector('.set-row__label') ?? el) : el;
  return `${label.textContent?.trim() ?? ''} ${el.dataset.search ?? ''}`;
}

/** 按搜索词藏掉对不上的行和组，返回有命中的分类；没有搜索词时全部恢复、返回 null */
export function filterSettings(root: HTMLElement | null, query: string): Set<string> | null {
  if (!root) return null;
  const words = wordsOf(query);
  if (!words.length) {
    // 平时（没在搜索）每次设置变了都会走到这里，页面上没有藏起来的就什么都不用做
    for (const el of root.querySelectorAll('.set-miss')) el.classList.remove('set-miss');
    return null;
  }
  const hits = new Set<string>();
  for (const group of root.querySelectorAll<HTMLElement>('.set-group')) {
    const rows = [...group.querySelectorAll<HTMLElement>(ITEM)].filter((el) => !el.parentElement?.closest(ITEM));
    const boxes = [...group.querySelectorAll<HTMLElement>(BOX)].filter((el) => !el.closest(ITEM));
    const found = matchGroup(
      { head: group.dataset.search ?? '', title: group.dataset.title },
      rows.map((el) => ({ text: textOf(el), boxes: boxes.flatMap((box, i) => (box.contains(el) ? [i] : [])) })),
      boxes.length,
      words,
    );
    rows.forEach((el, i) => el.classList.toggle('set-miss', !found.items[i]));
    boxes.forEach((el, i) => el.classList.toggle('set-miss', !found.boxes[i]));
    group.classList.toggle('set-miss', !found.any);
    if (found.any && group.dataset.section) hits.add(group.dataset.section);
  }
  return hits;
}
