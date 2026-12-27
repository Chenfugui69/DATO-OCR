import { expect, it } from 'vitest';

import { extendSelection, shotShortcut } from './librarySelection';

const shots = [15, 8, 7, 1].map((id) => ({ id }));

it('全选只加入当前已加载项，保留勾选顺序，翻页或新增截图不扩大删除范围', () => {
  const loaded = shots.slice(0, 3);
  const selection = extendSelection(loaded, [7, 22, 15]);
  loaded.push({ id: 1 });
  expect([...selection]).toEqual([7, 15, 8]);
  expect([...extendSelection(loaded, [...selection])]).toEqual([7, 15, 8, 1]);
});

it('Shift 正向和反向都从起点数到点的那张，锚点已消失时只勾当前项', () => {
  expect([...extendSelection(shots, [], { from: 15, to: 7 })]).toEqual([15, 8, 7]);
  expect([...extendSelection(shots, [1], { from: 1, to: 8 })]).toEqual([1, 7, 8]);
  // 已经勾过的不重新排号
  expect([...extendSelection(shots, [7, 1], { from: 1, to: 15 })]).toEqual([7, 1, 8, 15]);
  expect([...extendSelection(shots, [22], { from: 22, to: 7 })]).toEqual([7]);
  expect([...extendSelection(shots, [8], { from: 8, to: 22 })]).toEqual([8]);
});

const key = { key: 'Delete', ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, repeat: false, isComposing: false };
it.each([true, false])('全选、复制、取消和删除遵循平台习惯，mac=%s', (mac) => {
  const mod = { ...key, ctrlKey: !mac, metaKey: mac };
  expect(shotShortcut({ ...mod, key: 'a' }, mac, false, 0)).toBe('selectAll');
  expect(shotShortcut({ ...mod, key: 'C' }, mac, true, 2)).toBe('copy');
  expect(shotShortcut({ ...key, key: 'Escape' }, mac, true, 0)).toBe('cancel');
  expect(shotShortcut(key, mac, true, 2)).toBe('delete');
  expect(shotShortcut({ ...key, key: 'Backspace' }, mac, true, 2)).toBe(mac ? 'delete' : null);
  expect(shotShortcut({ ...key, key: 'Backspace', metaKey: true }, mac, true, 2)).toBe(mac ? 'delete' : null);
});

it('无勾选、输入法组字、按键重复和其他修饰组合都不触发删除', () => {
  expect(shotShortcut(key, false, true, 0)).toBeNull();
  for (const extra of [{ repeat: true }, { isComposing: true }, { shiftKey: true }, { altKey: true }, { ctrlKey: true }]) {
    expect(shotShortcut({ ...key, ...extra }, false, true, 3)).toBeNull();
  }
});
