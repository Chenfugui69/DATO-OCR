import { describe, expect, it } from 'vitest';

import { hasContent, KEEP_MS, previous, resumable, tidy, type Session } from './sessions';

const NOW = 1_000_000_000;
const make = (key: string, part: Partial<Session> = {}): Session => ({
  key,
  text: `文字 ${key}`,
  seen: NOW - 1000,
  draft: null,
  ask: null,
  busy: false,
  turns: 2,
  ownDraft: false,
  label: key,
  ...part,
});
const keys = (list: Session[]) => list.map((s) => s.key).join('');

describe('又划了一段文字，回到哪一段对话', () => {
  it('同一段文字就回去，两头的空白不算', () => {
    expect(resumable([make('a'), make('b')], ' 文字 a\n', NOW)?.key).toBe('a');
    expect(resumable([make('a')], '别的文字', NOW)).toBeNull();
  });
  it('只打了字、加了图没发的也算；什么都没有的不算', () => {
    expect(resumable([make('a', { turns: 0, ownDraft: true })], '文字 a', NOW)?.key).toBe('a');
    expect(resumable([make('a', { turns: 0 })], '文字 a', NOW)).toBeNull();
    expect(hasContent(make('a', { turns: 0, ask: { id: 1, text: '问' } }))).toBe(true);
  });
  it('过了半小时就是新的', () => {
    expect(resumable([make('a', { seen: NOW - KEEP_MS + 1 })], '文字 a', NOW)?.key).toBe('a');
    expect(resumable([make('a', { seen: NOW - KEEP_MS })], '文字 a', NOW)).toBeNull();
  });
  it('同一段文字聊过两回，回到最近那回', () => {
    expect(resumable([make('a', { text: 'x', seen: NOW - 9 }), make('b', { text: 'x', seen: NOW - 5 })], 'x', NOW)?.key).toBe('b');
  });
});

describe('刚才的对话', () => {
  it('是别的文字里最近的一段', () => {
    const list = [make('a', { seen: NOW - 9 }), make('b', { seen: NOW - 5 })];
    expect(previous(list, null, NOW)?.key).toBe('b');
    // 现在这段还没聊：提的是上一段
    expect(previous([list[0]!, make('b', { turns: 0 })], 'b', NOW)?.key).toBe('a');
  });
  it('这段文字开始问了就不再提；只是打开看看、打了字没发的还提', () => {
    const list = [make('a'), make('b', { turns: 2 })];
    expect(previous(list, 'b', NOW)).toBeNull();
    expect(previous([make('a'), make('b', { turns: 0, ownDraft: true })], 'b', NOW)?.key).toBe('a');
  });
});

describe('哪几段接着留', () => {
  it('现在这段加上一段，再早的拿掉', () => {
    const list = [make('a', { seen: NOW - 9 }), make('b', { seen: NOW - 5 }), make('c', { turns: 0, ownDraft: true })];
    expect(keys(tidy(list, 'c', null, NOW))).toBe('bc');
  });
  it('开始问新的，上一段就拿掉；它还没答完的话等答完', () => {
    expect(keys(tidy([make('a'), make('b')], 'b', 'b', NOW))).toBe('b');
    const busy = [make('a', { busy: true }), make('b')];
    expect(keys(tidy(busy, 'b', 'b', NOW))).toBe('ab');
    expect(keys(tidy([make('a', { busy: false }), make('b')], 'b', 'b', NOW))).toBe('b');
  });
  it('正开着的一定留，哪怕还是空的；收起来还是空的就拿掉', () => {
    const list = [make('a', { turns: 0 })];
    expect(keys(tidy(list, 'a', 'a', NOW))).toBe('a');
    expect(keys(tidy(list, 'a', null, NOW))).toBe('');
  });
  it('到点了都拿掉，没答完的除外', () => {
    const old = { seen: NOW - KEEP_MS - 1 };
    expect(keys(tidy([make('a', old), make('b', { ...old, busy: true })], null, null, NOW))).toBe('b');
  });
  it('没有要拿掉的就原样给回来', () => {
    const list = [make('a')];
    expect(tidy(list, 'a', null, NOW)).toBe(list);
  });
});
