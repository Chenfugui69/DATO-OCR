// 两种编辑窗口（拼图排版、图片标注）共用的按键和输出规矩。

import { isMac } from '@/lib/platform';

type Key = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'repeat'>;

/** 撤销、重做。重做是 ⌘⇧Z（Windows 上 Ctrl+Shift+Z、Ctrl+Y 都行）：不分开的话，想重做反而又退了一步 */
export function historyKey(e: Key, mac = isMac): 'undo' | 'redo' | null {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return null;
  const k = e.key.toLowerCase();
  if (k === 'z') return e.shiftKey ? 'redo' : 'undo';
  return k === 'y' && !mac && !e.shiftKey ? 'redo' : null;
}

/**
 * 按住不放时系统自动重复的回车、⌘C、⌘S 这些，不算又按了一次。在截图界面里回车按得久一点，
 * 重复的回车会落到刚打开的编辑窗口上，等于马上点了「完成」，窗口一闪就关
 */
export const isHeld = (e: Key): boolean => e.repeat && (e.key === 'Enter' || ((e.ctrlKey || e.metaKey) && 'cspwt'.includes(e.key.toLowerCase())));

/** 比这还高（像素）的图很多程序粘贴不了，点「完成」改为保存（规格 03 §7） */
const TOO_LONG_TO_PASTE = 8000;
export const tooLongToPaste = (height: number): boolean => height > TOO_LONG_TO_PASTE;
