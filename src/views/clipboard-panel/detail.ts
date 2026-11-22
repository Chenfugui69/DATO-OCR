// 看预览用的剪贴板详情（面板里的预览、按住 Shift 的悬浮预览）。

import { invoke } from '@tauri-apps/api/core';

import { AppError } from '@/lib/ipc';
import type { ClipDetail } from '@/lib/types';

/** 面板里的文字预览、按住 Shift 的悬浮预览最多看这么多字 */
export const PREVIEW_MAX_CHARS = 20_000;
export const PEEK_MAX_CHARS = 4_000;

/**
 * 只取前 `maxChars` 个字的详情（看预览用）：一条文字可能有几 MB，整段走 IPC 又整段渲染，悬浮预览要卡一下。
 * 截断时 contentText 末尾带"…"，HTML / RTF 不给。`clipboard.get` 在 lib/ipc.ts（不归剪贴板这边改），
 * 所以这里直接调命令的可选参数 maxChars
 */
export async function clipDetailPreview(id: number, maxChars: number): Promise<ClipDetail> {
  try {
    return await invoke<ClipDetail>('clipboard_get', { id, maxChars });
  } catch (err) {
    if (err instanceof AppError) throw err;
    const e = err as { code?: string; message?: string } | null;
    throw new AppError(e?.code ?? 'error', e?.message ?? String(err));
  }
}
