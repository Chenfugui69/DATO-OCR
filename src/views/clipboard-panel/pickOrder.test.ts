import { expect, it } from 'vitest';

import { panelNumberMode, panelNumberShortcut, pickOrder } from './pickOrder';

const cards = [{ id: 44 }, { id: 8 }, { id: 91 }];

it('先中间再右再左，历史重新排序也不影响发送顺序和序号', () => {
  const picked = new Set([8, 91, 44]);
  for (const list of [cards, [...cards].reverse()]) {
    expect([...pickOrder(picked, list)]).toEqual([[8, 1], [91, 2], [44, 3]]);
  }
});

it('取消再选排到末尾，过滤掉的记录不发送、不留空号', () => {
  const picked = new Set([91, 22, 8, 44]);
  picked.delete(91);
  picked.add(91);
  expect([...pickOrder(picked, cards)]).toEqual([[8, 1], [44, 2], [91, 3]]);
  expect(pickOrder(picked, []).size).toBe(0);
});

const modifiers = { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, repeat: false };

it.each([false, true])('数字直接粘贴，Ctrl 加数字切换勾选，搜索输入不受影响，mac=%s', (mac) => {
  for (let n = 1; n <= 9; n++) {
    const e = { ...modifiers, key: String(n) };
    expect(panelNumberShortcut(e, false, mac)).toEqual({ index: n - 1, action: 'paste' });
    expect(panelNumberShortcut(e, true, mac)).toBeNull();
    for (const searching of [false, true]) {
      expect(panelNumberShortcut({ ...e, ctrlKey: true }, searching, mac)).toEqual({ index: n - 1, action: 'toggle' });
    }
  }
});

it('⌘ 加数字在 Mac 上提示并切换勾选，Windows 同一组合留给系统', () => {
  for (const searching of [false, true]) {
    for (let n = 1; n <= 9; n++) {
      const e = { ...modifiers, key: String(n), metaKey: true };
      expect(panelNumberMode(e, true)).toBe('toggle');
      expect(panelNumberShortcut(e, searching, true)).toEqual({ index: n - 1, action: 'toggle' });
      expect(panelNumberShortcut({ ...e, repeat: true }, searching, true)?.action).toBe('ignore');
      expect(panelNumberMode(e, false)).toBeNull();
      expect(panelNumberShortcut(e, searching, false)).toBeNull();
    }
  }
});

it.each([false, true])('重复键、其他组合键不会反复勾选或意外粘贴，mac=%s', (mac) => {
  const e = { ...modifiers, key: '3', ctrlKey: true };
  for (const ctrlKey of [false, true]) {
    expect(panelNumberShortcut({ ...e, ctrlKey, repeat: true }, false, mac)?.action).toBe('ignore');
  }
  for (const extra of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { key: '0' }, { key: 'Enter' }]) {
    expect(panelNumberShortcut({ ...e, ...extra }, false, mac)).toBeNull();
  }
});
