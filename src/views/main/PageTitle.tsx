// 页面标题和数量：大的一份在列表最上面跟着滚；它滚到顶栏底下之后，顶栏里淡入小的一份（像 iOS 的大标题收起）。
// 什么时候算滚走由 useHeadEdge 看着，给页面标上 data-title-gone，这里不管，滚动时不重新渲染。

interface Head {
  title: string;
  /** 「共 128 条」。没有就不写 */
  count?: string | false;
}

export function PageTitle({ title, count }: Head) {
  return (
    <header className="lib-group__head">
      <h1 className="page__title" data-page-title>
        {title}
      </h1>
      {count && <span className="cn-numeric">{count}</span>}
    </header>
  );
}

/**
 * 顶栏里的小标题，要放在 .edge-glass 里。
 * `below`：顶栏左边有筛选，写到筛选下面一行（顶栏要再套 .lib-bar--below，玻璃才多盖这一行）。
 * `on`：不跟 data-title-gone 走，自己说了算（截图库里它写的是现在看到哪一天）。
 */
export function BarTitle({ title, count, below, on }: Head & { below?: boolean; on?: boolean }) {
  return (
    // 读屏已经读过大标题了
    <span className="bar-title" data-below={below || undefined} data-on={on} aria-hidden>
      <span className="cn-truncate">{title}</span>
      {count && <span className="cn-numeric">{count}</span>}
    </span>
  );
}
