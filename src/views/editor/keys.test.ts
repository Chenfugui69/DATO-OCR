import { describe, expect, it } from 'vitest';

import { historyKey, isHeld } from './keys';

const key = (key: string, mods: Partial<Record<'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'repeat', boolean>> = {}) => ({
  key,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  repeat: false,
  ...mods,
});

describe('编辑窗口的按键', () => {
  it('⌘⇧Z 是重做，不是再退一步；Windows 上 Ctrl+Y 也是', () => {
    expect(historyKey(key('z', { metaKey: true }), true)).toBe('undo');
    expect(historyKey(key('Z', { metaKey: true, shiftKey: true }), true)).toBe('redo');
    expect(historyKey(key('Z', { ctrlKey: true, shiftKey: true }), false)).toBe('redo');
    expect(historyKey(key('y', { ctrlKey: true }), false)).toBe('redo');
    expect(historyKey(key('y', { metaKey: true }), true)).toBeNull();
    expect(historyKey(key('z'), true)).toBeNull();
  });

  it('按住不放的回车、复制、保存不算；方向键、撤销照旧连着走', () => {
    expect(isHeld(key('Enter'))).toBe(false);
    expect(isHeld(key('Enter', { repeat: true }))).toBe(true);
    expect(isHeld(key('s', { metaKey: true, repeat: true }))).toBe(true);
    expect(isHeld(key('z', { metaKey: true, repeat: true }))).toBe(false);
    expect(isHeld(key('ArrowLeft', { repeat: true }))).toBe(false);
  });
});
