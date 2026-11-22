// 剪贴板的临时状态（暂停记录、顺序粘贴的队列）：先问一次，之后听 Rust 发的 clipboard-status。
// 面板、主窗口的剪贴板页都用它。

import { useQuery, useQueryClient } from '@tanstack/react-query';

import { useEvent } from '@/lib/events';
import { clipboard } from '@/lib/ipc';
import type { ClipStatus } from '@/lib/types';

const KEY = ['clip-status'] as const;

export function useClipStatus(): ClipStatus | undefined {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: KEY, queryFn: clipboard.status, staleTime: Infinity });
  useEvent('clipboard-status', (s) => qc.setQueryData(KEY, s));
  return q.data;
}

/** 暂停到几点（本地时间 HH:MM）；一直暂停的是 null */
export function pausedUntilLabel(s: ClipStatus | undefined): string | null {
  if (!s?.paused || s.pausedUntil == null) return null;
  return new Date(s.pausedUntil).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}
