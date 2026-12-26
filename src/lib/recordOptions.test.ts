import { describe, expect, it } from 'vitest';

import { videoLengthOptions, videoQualityRange } from './recordOptions';

describe('录屏选项', () => {
  const minutes = (count: number) => `${count}分`;

  it('画质可选 70%，60 分钟上限不会重复出现', () => {
    const { min, max, step } = videoQualityRange;
    expect(70).toBeGreaterThanOrEqual(min);
    expect(70).toBeLessThanOrEqual(max);
    expect((70 - min) % step).toBe(0);
    const options = videoLengthOptions(3600, minutes);
    expect(options.map((o) => Number(o.value))).toEqual([60, 180, 300, 600, 1800, 3600]);
    expect(options.at(-1)?.label).toBe('60分');
  });

  it('旧配置里的非预设时长仍按顺序显示', () => {
    expect(videoLengthOptions(900, minutes)[4]).toEqual({ value: '900', label: '15分' });
    expect(videoLengthOptions(90, minutes)[1]).toEqual({ value: '90', label: '01:30' });
    expect(videoLengthOptions(10, minutes)[0]).toEqual({ value: '10', label: '00:10' });
  });
});
