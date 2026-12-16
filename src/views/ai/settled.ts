// 流式回答里"已经定下来"的那一段：之后再来的内容不会改变它渲染出来的样子，不用每次都重新排版。
//
// 只在顶层空行处切：切口前面的代码块都已闭合；切口后面的第一行已经完整到了，而且不是列表项、
// 不是缩进的续行（不然它可能接着前面的列表或代码，切开渲染会变样）。文中有引用式链接的定义
// （`[x]: 地址`）或能跨空行的 HTML 块时不切。回答结束后整段再完整渲染一次，最终样子和原来一样。

const FENCE = /^ {0,3}(`{3,}|~{3,})/;
const LIST_ITEM = /^ {0,3}([-*+]|\d{1,9}[.)])(\s|$)/;
const INDENTED = /^(\t| )/;
const REF_DEF = /^ {0,3}\[[^\]]+\]:/m;
/** 能跨空行的 HTML 块（<pre>、注释之类），有就不切 */
const HTML_SPAN = /^ {0,3}<(?:pre|script|style|textarea|!|\?)/im;

/** `content` 开头多长一段已经定下来了（0 表示还没有）。返回的位置在某个空行之后，一定是单调不减的。 */
export function settledEnd(content: string): number {
  if (REF_DEF.test(content) || HTML_SPAN.test(content)) return 0;
  let end = 0;
  let fence: string | null = null;
  let prevBlank = false;
  let prevWasBlockEnd = false;
  let pos = 0;
  while (pos < content.length) {
    const nl = content.indexOf('\n', pos);
    // 最后一行还没收完，不能拿来判断
    if (nl < 0) break;
    const line = content.slice(pos, nl);
    const blank = line.trim() === '';
    if (fence !== null) {
      const m = FENCE.exec(line);
      if (m && m[1]![0] === fence[0] && m[1]!.length >= fence.length && line.trim() === m[1]) fence = null;
    } else if (!blank) {
      // 上一行是空行、再往上是一个能收尾的块：这一行开头就是切口
      if (prevBlank && prevWasBlockEnd && !LIST_ITEM.test(line) && !INDENTED.test(line)) end = pos;
      const m = FENCE.exec(line);
      if (m) fence = m[1]!;
    }
    if (!blank) prevWasBlockEnd = fence === null && !LIST_ITEM.test(line) && !INDENTED.test(line);
    prevBlank = blank && fence === null;
    pos = nl + 1;
  }
  return end;
}
