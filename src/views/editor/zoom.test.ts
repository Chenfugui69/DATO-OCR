import { describe, expect, it } from 'vitest';

import { clampZoom, fitZoom, nextTarget, openZoom, snapZoom, stepZoom, wholeZoom, zoomLimits, type Room } from './zoom';

const room: Room = { width: 1500, height: 956, bottom: 118, dpr: 2 };
const shot = { width: 2880, height: 1800 };
const wide = { width: 5120, height: 2880 };
const long = { width: 1080, height: 16000 };
const small = { width: 300, height: 200 };

describe('编辑窗口的缩放', () => {
  it('刚打开：不超过 100%，宽了缩到放得下，长图不管高', () => {
    expect(openZoom(shot, room)).toBe(1);
    expect(openZoom(small, room)).toBe(1);
    expect(openZoom(long, room)).toBe(1);
    expect(openZoom(wide, room) * wide.width).toBeCloseTo((1500 - 48) * 2);
  });
  it('适应窗口：整张看得见；长图按宽度', () => {
    expect(fitZoom(shot, room) * shot.height).toBeCloseTo((956 - 24 - 118) * 2);
    expect(fitZoom(long, room)).toBe(1);
    expect(fitZoom(small, room)).toBe(1);
  });
  it('一定缩得到整张看得见，也一定回得到 100%', () => {
    for (const img of [shot, wide, long, small, { width: 20, height: 12 }]) {
      const [lo, hi] = zoomLimits(img, room);
      expect(lo).toBeLessThanOrEqual(wholeZoom(img, room));
      expect(lo).toBeLessThanOrEqual(1);
      expect(hi).toBe(16);
    }
  });
  it('按键一档一档，从半路上也走到整档，来回回到 100%', () => {
    const lim = zoomLimits(shot, room);
    expect(stepZoom(1, 1, lim)).toBe(1.25);
    expect(stepZoom(1.1, 1, lim)).toBe(1.25);
    expect(stepZoom(1.1, -1, lim)).toBe(1);
    expect(stepZoom(16, 1, lim)).toBe(16);
    expect(stepZoom(lim[0], -1, lim)).toBe(lim[0]);
  });
  it('滚着过 100% 会贴一下，但每帧一点点也滚得过去', () => {
    let raw = 0.9;
    const seen = new Set<number>();
    for (let i = 0; i < 60; i += 1) {
      raw = clampZoom(raw * 1.004, [0.1, 16]);
      seen.add(snapZoom(raw, 0.5));
    }
    expect(seen.has(1)).toBe(true);
    expect(snapZoom(raw, 0.5)).toBeGreaterThan(1.05);
  });
  it('点百分比：适应窗口 ↔ 100%；长图、小图', () => {
    expect(nextTarget(3, shot, room)).toBe('fit');
    expect(nextTarget(1, shot, room)).toBe('fit');
    expect(nextTarget(fitZoom(shot, room), shot, room)).toBe('actual');
    expect(nextTarget(1, long, room)).toBe('whole');
    expect(nextTarget(wholeZoom(long, room), long, room)).toBe('fit');
    expect(nextTarget(1, small, room)).toBe(null);
    expect(nextTarget(4, small, room)).toBe('fit');
  });
});
