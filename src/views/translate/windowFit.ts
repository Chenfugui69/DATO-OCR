// 窗口高度跟着内容走：量一次，变了才告诉窗口。

export interface WindowFit {
  /** 量一次，和上次告诉窗口的一样就不再说 */
  fit: () => void;
  /** 窗口的高度被别处改过了（每次显示时 Rust 先改回一条输入框高）：上次的不算数，一定再说一次 */
  refit: () => void;
}

/** `measure` 量现在该多高，`apply` 告诉窗口 */
export function windowFit(measure: () => number, apply: (height: number) => void): WindowFit {
  let last = 0;
  const fit = () => {
    const h = measure();
    if (h === last) return;
    last = h;
    apply(h);
  };
  return {
    fit,
    refit: () => {
      last = 0;
      fit();
    },
  };
}
