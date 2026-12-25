import { describe, expect, it } from 'vitest';

import { NOTCH, ZOOM_PER_NOTCH } from '@/lib/wheel';

import { pinRoll } from './pinWheel';

const wheel = (deltaY: number, more: Partial<WheelEvent & { wheelDeltaY: number }> = {}) => ({ deltaX: 0, deltaY, deltaMode: 0, ctrlKey: false, ...more });
/** 鼠标拨一格：像素数跟着显示缩放变，wheelDeltaY 总是 120 */
const notch = (dir: 1 | -1, scale = 1, ctrlKey = false) => wheel((-dir * 100) / scale, { wheelDeltaY: dir * 120, ctrlKey });

describe('贴图上的滚轮换算成几格', () => {
  it('往上滚一格是 +1，往下是 -1，而且是一整格（要补过程）', () => {
    expect(pinRoll(notch(1))).toEqual({ zoom: 1, opacity: 0, direct: false });
    expect(pinRoll(notch(-1))).toEqual({ zoom: -1, opacity: 0, direct: false });
  });

  it('显示缩放 150%、300% 时一格还是一格，按着 Ctrl 也不会被当成捏合', () => {
    expect(pinRoll(notch(1, 1.5))).toEqual({ zoom: 1, opacity: 0, direct: false });
    expect(pinRoll(notch(-1, 3, true))).toEqual({ zoom: 0, opacity: -1, direct: false });
  });

  it('触控板的小增量按量算，直接跟手', () => {
    const roll = pinRoll(wheel(-NOTCH / 10, { wheelDeltaY: 12 }));
    expect(roll?.zoom).toBeCloseTo(0.1);
    expect(roll?.direct).toBe(true);
  });

  it('按着 Ctrl 滚一格调不透明度，不缩放', () => {
    expect(pinRoll(notch(-1, 1, true))).toEqual({ zoom: 0, opacity: -1, direct: false });
  });

  it('捏合（带 Ctrl 的小增量）是缩放：10 像素约 10%', () => {
    // 捏合事件的 wheelDeltaY 也是 ±120，不能靠它认
    const roll = pinRoll(wheel(-10, { ctrlKey: true, wheelDeltaY: 120 }));
    expect(roll?.opacity).toBe(0);
    expect(ZOOM_PER_NOTCH ** (roll?.zoom ?? 0)).toBeCloseTo(Math.exp(0.1));
  });

  it('横着滚不算', () => {
    expect(pinRoll(wheel(0, { deltaX: 80 }))).toBeNull();
  });
});
