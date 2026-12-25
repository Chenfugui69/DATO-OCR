// 划词面板里的几段对话：收起面板时不拆，半小时内又划同一段就回到原样；划了别的，还能从「刚才的对话」回去。
// 这里只算「留哪几段、该回到哪一段」，画面在 TranslatePopup。

import type { ChatDraft } from '@/lib/types';

/** 收起之后留多久。Rust 那边窗口多留一会儿（lifecycle.rs 的 RELEASE_CHAT_AFTER），由页面先收拾 */
export const KEEP_MS = 30 * 60_000;

export interface Session {
  key: string;
  /** 聊的是哪段文字 */
  text: string;
  /** 最后一次看见它（收起、换成别的）是什么时候 */
  seen: number;
  /** 打开时输入框里先放什么 */
  draft: ChatDraft | null;
  /** 直接问这句（在底下那条小输入框里打好的） */
  ask: { id: number; text: string } | null;
  busy: boolean;
  turns: number;
  /** 有没发出去的字或图 */
  ownDraft: boolean;
  /** 一句话说这是哪段对话，写在「接着聊」后面 */
  label: string;
}

/** 有东西可留：聊过，或者打了字、加了图没发 */
export const hasContent = (s: Session): boolean => s.turns > 0 || s.ownDraft || s.ask !== null;

const alive = (s: Session, now: number): boolean => hasContent(s) && now - s.seen < KEEP_MS;

/** 又划了这段文字：回到哪一段对话；没有就是正常翻译 */
export function resumable(list: Session[], text: string, now: number): Session | null {
  const same = text.trim();
  return list.filter((s) => s.text.trim() === same && alive(s, now)).sort((a, b) => b.seen - a.seen)[0] ?? null;
}

/** 「刚才的对话」指的是哪一段：别的文字里最近看见的那段。这段文字已经开始问了，就轮到它，不再提上一段 */
export function previous(list: Session[], current: string | null, now: number): Session | null {
  if ((list.find((s) => s.key === current)?.turns ?? 0) > 0) return null;
  return list.filter((s) => s.key !== current && alive(s, now)).sort((a, b) => b.seen - a.seen)[0] ?? null;
}

/**
 * 哪几段接着留：这段文字的、正开着的、刚才的，还有没答完的（答完、存进历史就拿掉）。
 * 没拿掉任何一段就原样返回，页面不用重画
 */
export function tidy(list: Session[], current: string | null, shown: string | null, now: number): Session[] {
  const last = previous(list, current, now)?.key;
  const kept = list.filter((s) => s.key === shown || s.busy || s.key === last || (s.key === current && (alive(s, now) || s.key === shown)));
  return kept.length === list.length ? list : kept;
}
