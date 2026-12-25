// 两步验证页的纯函数：显示验证码、网站填得对不对、倒计时剩多少。不碰界面，配着 totpText.test.ts。

import type { OtpFailed, TotpAccount } from '@/lib/types';

/** 验证码分成两半，中间空一格，好念：123 456、1234 5678、1234 567 */
export function halves(code: string): [string, string] {
  const half = Math.ceil(code.length / 2);
  return [code.slice(0, half), code.slice(half)];
}

/** 显示的名字：没有服务名就用账号。都没有的是空串，由界面写「没有名字」 */
export const nameOf = (a: { issuer: string; account: string }) => a.issuer || a.account;

/** 名字前面那个圆里的字：第一个字母或汉字，表情符号这种占两个编码的也算一个 */
export const initialOf = (name: string) => [...name.trim()][0]?.toUpperCase() ?? '?';

/** 搜索：服务、账号、网站里有就算，几个词都要有 */
export function matches(a: TotpAccount, keyword: string): boolean {
  const text = [a.issuer, a.account, ...a.hosts].join('\n').toLowerCase();
  return keyword
    .toLowerCase()
    .split(/\s+/)
    .every((word) => text.includes(word));
}

/**
 * 用户填的网站 → 网站名。整个网址、带 www. 的都收；不像网站的是 null。
 * 和后端 `sites::normalize_host` 一个意思，这里只为当场告诉用户填错了，最后以后端整理的为准
 */
export function siteOf(text: string): string | null {
  const raw = text.trim();
  if (!raw || /\s/.test(raw)) return null;
  try {
    const { hostname } = new URL(raw.includes('://') ? raw : `https://${raw}`);
    const host = hostname.replace(/\.$/, '').replace(/^www\./, '');
    if (host !== 'localhost' && !/^[^.].*\.[^.]{2,}$/.test(host) && !/^\d+(\.\d+){3}$/.test(host)) return null;
    return host;
  } catch {
    return null;
  }
}

/** 这一轮还剩几分之几（0–1）。按时间的验证码都从整点起算，不用问后端 */
export function leftOf(periodSecs: number, now: number): number {
  const span = periodSecs * 1000;
  return 1 - (now % span) / span;
}

/** 剩这么多秒以内算快换了 */
export const ENDING_SECS = 5;

/** 「最近删除」里还留几天。后端满 30 天就清 */
export function daysLeft(deletedAt: number, now = Date.now()): number {
  return Math.max(1, Math.ceil(30 - (now - deletedAt) / 86_400_000));
}

/** 第几张、第几张：连着三张以上的写成一段，`[1, 3, 4, 5]` → `1、3–5` */
export function pagesText(pages: readonly number[], separator: string): string {
  const runs: [number, number][] = [];
  for (const page of pages) {
    const last = runs[runs.length - 1];
    if (last && page === last[1] + 1) last[1] = page;
    else runs.push([page, page]);
  }
  return runs.flatMap(([a, b]) => (b - a >= 2 ? [`${a}–${b}`] : a === b ? [`${a}`] : [`${a}`, `${b}`])).join(separator);
}

/** 几张图没认出来的原因，一样的只说一次 */
export const reasonsOf = (failed: readonly OtpFailed[]) => [...new Set(failed.map((f) => f.why))];

/** 把第 `from` 个挪到第 `to` 个 */
export function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}
