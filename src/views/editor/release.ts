// 编辑窗口关掉时放掉图：一张长图解码后有几百兆，不能一直占着。
//
// 关窗只是把窗口藏起来，页面还在。不能问「窗口可不可见」：macOS 上按 ⌘H 藏起整个程序、最小化时窗口也不可见，
// 那时放掉的话，回来排好的拼图、画的标注全没了。问后端：它关窗时先清掉文档再藏窗口，问到没有文档才是真的关了。
// 没输出过的拼图例外：后端先藏窗口，替用户存好了才清文档，那时另外发空的 `editor-open` 来。

interface Page {
  readonly visibilityState: DocumentVisibilityState;
  addEventListener: (type: 'visibilitychange', fn: () => void) => void;
  removeEventListener: (type: 'visibilitychange', fn: () => void) => void;
}

/**
 * 看着页面，真的关窗了就调 `release`。返回摘掉监听的函数。
 * `current`：后端现在的文档；`token`：页面上的文档换一次就变一次，问的这会儿又打开了新的就不动它
 */
export function releaseOnClose(page: Page, current: () => Promise<unknown>, token: () => number, release: () => void): () => void {
  const onVisibility = () => {
    if (page.visibilityState !== 'hidden') return;
    const at = token();
    current()
      .then((doc) => {
        if (!doc && at === token() && page.visibilityState === 'hidden') release();
      })
      // 问不到就留着：多占点内存，好过把用户的东西弄没
      .catch(() => undefined);
  };
  page.addEventListener('visibilitychange', onVisibility);
  return () => page.removeEventListener('visibilitychange', onVisibility);
}
