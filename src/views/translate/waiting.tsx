// 译文还没回来时卡片里放什么。
//
// 要紧的是高度：以前固定三条灰线，发请求的一瞬间四张卡一起撑到一百多高，结果回来又各自缩回去，下面的卡片
// 每次都跟着跳。现在按译文大概有几行留好位置，结果出来基本不用再挪。

import { useEffect, useLayoutEffect, useState, type RefObject } from 'react';

const WIDE = /[\u2e80-\u9fff\uac00-\ud7af\uf900-\ufaff\uff00-\uffef]/;
const MAX_LINES = 6;

/**
 * 估一下译文有几行。字宽按一个汉字一格、一个西文字母半格算；中译英大约长六成多，英译中大约短四成，
 * 都是占的宽度，不是字数。估不准也只差一两行，由 useCardFlow 滑过去。
 */
export function guessLines(text: string, to: string, fontPx: number, width: number): number {
  const fromCjk = isCjk(text);
  const toCjk = to === 'auto' ? !fromCjk : /^(zh|ja|ko)/.test(to);
  const ratio = fromCjk === toCjk ? 1 : toCjk ? 0.6 : 1.65;
  const perLine = Math.max(120, width) / fontPx;
  let lines = 0;
  // 原文分段，译文也分段：一段至少占一行
  for (const part of text.trim().split(/\n+/)) {
    let em = 0;
    for (const ch of part) em += WIDE.test(ch) ? 1 : 0.5;
    lines += Math.max(1, Math.ceil((em * ratio) / perLine));
    if (lines >= MAX_LINES) return MAX_LINES;
  }
  return Math.max(1, lines);
}

function isCjk(text: string): boolean {
  let cjk = 0;
  let all = 0;
  // 看开头一段就够了，不把两万字都数一遍
  for (const ch of text.slice(0, 400)) {
    all += 1;
    if (WIDE.test(ch)) cjk += 1;
  }
  return cjk > all / 3;
}

/** 灰条，每条正好占一行译文那么高 */
export function Placeholder({ lines }: { lines: number }) {
  return (
    <div className="tr-wait" aria-busy>
      {Array.from({ length: lines }, (_, i) => (
        <i key={i} style={i === lines - 1 ? { width: lines === 1 ? '72%' : '56%' } : undefined} />
      ))}
    </div>
  );
}

/** 一块区域里能写字的宽度：上屏之前量好，占位的行数从第一帧起就是对的 */
export function useTextWidth(box: RefObject<HTMLElement>, inset: number): number {
  const [width, setWidth] = useState(320);
  useLayoutEffect(() => {
    const w = box.current?.clientWidth;
    if (w) setWidth(w - inset);
  }, [box, inset]);
  return width;
}

/**
 * 等多久算久。免费源最多 5 秒就有结果或者报错，轮不到；AI 翻长文要等几十秒（后端按原文长度放宽，见 translate::time_limit），
 * 光有灰条在闪会让人以为卡死了，过了这个点名字后面写一句还在翻
 */
const SLOW_MS = 5500;

/** 这一次（第 `turn` 次请求）已经等得久了 */
export function useSlow(loading: boolean, turn: number): boolean {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    if (!loading) return;
    const id = window.setTimeout(() => setSlow(true), SLOW_MS);
    return () => {
      window.clearTimeout(id);
      setSlow(false);
    };
  }, [loading, turn]);
  return slow;
}

// 每个源上次没翻出来是什么时候（只记在内存里）。几分钟内刚失败过的，这次先只占标题一行，翻出来了再展开：
// 不然一个常年连不上的源每次都先占三行、五秒后又缩回去，下面的卡片跟着跳两次
const failedAt = new Map<string, number>();
const QUIET_MS = 5 * 60_000;

export const justFailed = (provider: string): boolean => Date.now() - (failedAt.get(provider) ?? -Infinity) < QUIET_MS;
export const markFailed = (provider: string): void => void failedAt.set(provider, Date.now());
export const markWorked = (provider: string): void => void failedAt.delete(provider);
