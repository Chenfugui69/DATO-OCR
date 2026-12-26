import { describe, expect, it } from 'vitest';

import { editTime, moveTrimHandle } from './timeline';

describe('剪辑时间轴', () => {
  it('两次选段都不少于 200 ms，左右拖动不会交叉或超出素材', () => {
    expect(moveTrimHandle([0, 450], 'in', 500, 700)).toEqual([250, 450]);
    expect(moveTrimHandle([250, 700], 'out', 300, 700)).toEqual([250, 450]);
    expect(moveTrimHandle([250, 700], 'in', -1, 700)).toEqual([0, 700]);
    expect(moveTrimHandle([0, 450], 'out', 999, 700)).toEqual([0, 700]);
    expect(moveTrimHandle([0, 700], 'in', 218.8, 700)).toEqual([219, 700]);
  });

  it('极短素材只允许整段保存', () => {
    for (const length of [1, 95, 199, 200]) {
      expect(moveTrimHandle([0, length], 'in', 100, length)).toEqual([0, length]);
      expect(moveTrimHandle([0, length], 'out', 0, length)).toEqual([0, length]);
    }
  });

  it('分、时正确进位，也能显示 60 分钟录制放慢一倍后的时长', () => {
    expect(editTime(59_940)).toBe('00:59.9');
    expect(editTime(59_990)).toBe('01:00.0');
    expect(editTime(3_599_999)).toBe('01:00:00.0');
    expect(editTime(7_200_000)).toBe('02:00:00.0');
  });
});
