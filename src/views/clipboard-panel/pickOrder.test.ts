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

it('数字要按 Shift 才打得出来的键盘（法语 AZERTY）：按着 ⌘ / Ctrl 认键的位置，不按时认打出来的字', () => {
  const amp = { ...modifiers, key: '&', code: 'Digit1' };
  const e7 = { ...modifiers, key: 'è', code: 'Digit7' };
  for (const searching of [false, true]) {
    expect(panelNumberShortcut({ ...amp, metaKey: true }, searching, true)).toEqual({ index: 0, action: 'toggle' });
    expect(panelNumberShortcut({ ...amp, ctrlKey: true }, searching, false)).toEqual({ index: 0, action: 'toggle' });
    expect(panelNumberShortcut({ ...e7, metaKey: true }, searching, true)).toEqual({ index: 6, action: 'toggle' });
  }
  // 不按修饰键打出来的是 & 和 è：那是在打字，留给搜索框
  expect(panelNumberShortcut(amp, false, true)).toBeNull();
  expect(panelNumberShortcut(e7, false, true)).toBeNull();
  // Shift + 这个键打出来的是数字：粘贴
  const shifted = { ...amp, key: '1', shiftKey: true };
  expect(panelNumberShortcut(shifted, false, true)).toEqual({ index: 0, action: 'paste' });
  expect(panelNumberShortcut(shifted, true, true)).toBeNull();
  // 美式键盘 Shift+1 打出来的是感叹号，⌘⇧3 是系统截屏：都不归这里
  expect(panelNumberShortcut({ ...shifted, key: '!' }, false, true)).toBeNull();
  expect(panelNumberShortcut({ ...shifted, key: '#', code: 'Digit3', metaKey: true }, false, true)).toBeNull();
  // 小键盘关着 NumLock 时 Ctrl+End 是翻到底，不能当成 1
  expect(panelNumberShortcut({ ...modifiers, key: 'End', code: 'Numpad1', ctrlKey: true }, false, false)).toBeNull();
  expect(panelNumberShortcut({ ...modifiers, key: '0', code: 'Digit0', ctrlKey: true }, false, false)).toBeNull();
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
