import { useState } from 'react';

import type { CaptureSettings, RedactLevel } from '@/lib/types';

import { REDACT_KINDS, redactKindsOf, type RedactKind } from './redact';

export const REDACT_LEVELS: RedactLevel[] = ['low', 'medium', 'high'];
export const CHAT_KINDS: RedactKind[] = ['avatar', 'nickname', 'preview', 'message'];
export const FIELD_KINDS = REDACT_KINDS.filter((k) => !CHAT_KINDS.includes(k));

/** 与 Rust 中的新装默认值保持一致。恢复时只重置正在编辑的这一档。 */
export const DEFAULT_PROFILES: Record<RedactLevel, RedactKind[]> = {
  low: ['avatar', 'nickname', 'preview'],
  medium: ['avatar', 'nickname', 'preview', 'phone', 'email', 'idCard', 'bankCard', 'ipv4', 'secret'],
  high: [...REDACT_KINDS],
};

export function profileKinds(profiles: CaptureSettings['redactProfiles'] | undefined, level: RedactLevel) {
  return redactKindsOf(profiles?.[level] ?? DEFAULT_PROFILES[level]);
}

/** 只改这一组勾选，另一组（聊天/敏感字段）保持原样。空数组表示主动全部取消。 */
export function replaceKinds(current: string[], group: RedactKind[], next: RedactKind[]) {
  return REDACT_KINDS.filter((k) => (group.includes(k) ? next : current).includes(k));
}

/** 工具条换档只影响当前截图或编辑文档，不改下一张图片的默认保护范围。 */
export function useRedactProfile(cfg: CaptureSettings | undefined, id: string | number | undefined) {
  const [choice, setChoice] = useState<{ id: typeof id; level: RedactLevel }>();
  const level = choice && choice.id === id ? choice.level : cfg?.redactLevel ?? 'medium';
  const profiles = cfg?.redactProfiles;
  return { level, profiles, kinds: profileKinds(profiles, level), onLevel: (value: RedactLevel) => setChoice({ id, level: value }) };
}
