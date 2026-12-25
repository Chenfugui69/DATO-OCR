import { describe, expect, it, vi } from 'vitest';

import { guessLines, justFailed, markFailed, markWorked } from './waiting';

const EN = 'The quick brown fox jumps over the lazy dog. Adjust the settings and this panel follows, at exactly the size you will see when translating.';

describe('译文占几行', () => {
  it('英译中按短四成算，和真的译文行数一样', () => {
    // 面板 380 宽时字能写 332：大字（17）三行，小字（14）两行，和真的那句译文一样
    expect(guessLines(EN, 'auto', 17, 332)).toBe(3);
    expect(guessLines(EN, 'zh', 14, 332)).toBe(2);
  });
  it('中译英变长，同一种文字之间不变', () => {
    const zh = '敏捷的棕色狐狸跳过了那只懒狗。调整设置后，此面板将按照您在翻译时看到的大小进行调整。';
    expect(guessLines(zh, 'en', 14, 332)).toBeGreaterThan(guessLines(zh, 'ja', 14, 332));
  });
  it('一段至少一行，最多六行', () => {
    expect(guessLines('ok', 'auto', 14, 332)).toBe(1);
    expect(guessLines('one\ntwo\n\nthree', 'auto', 14, 332)).toBe(3);
    expect(guessLines(EN.repeat(50), 'auto', 14, 332)).toBe(6);
    expect(guessLines('a\n'.repeat(40), 'auto', 14, 332)).toBe(6);
  });
});

describe('刚失败过的源', () => {
  it('五分钟内算刚失败，翻出来一次就不算了', () => {
    vi.useFakeTimers();
    expect(justFailed('bing')).toBe(false);
    markFailed('bing');
    expect(justFailed('bing')).toBe(true);
    expect(justFailed('google')).toBe(false);
    vi.advanceTimersByTime(5 * 60_000 + 1);
    expect(justFailed('bing')).toBe(false);
    markFailed('bing');
    markWorked('bing');
    expect(justFailed('bing')).toBe(false);
    vi.useRealTimers();
  });
});
