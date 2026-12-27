import { describe, expect, it } from 'vitest';

import { frost } from './toolbarGlass';

const paint = (w: number, h: number, color: (x: number, y: number) => [number, number, number]) => {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) data.set([...color(x, y), 255], (y * w + x) * 4);
  return data;
};

describe('磨砂底图', () => {
  it('黑白分界线变成平滑的过渡，不是一格格的', () => {
    const [w, h] = [40, 12];
    const data = paint(w, h, (x) => (x < 20 ? [0, 0, 0] : [255, 255, 255]));
    frost(data, w, h, 2, 1.6);
    const row = Array.from({ length: w }, (_, x) => data[(5 * w + x) * 4]!);
    expect(row[0]).toBe(0);
    expect(row[w - 1]).toBe(255);
    for (let x = 1; x < w; x++) expect(row[x]!).toBeGreaterThanOrEqual(row[x - 1]!);
    // 一格最多跳两成；没模糊的话这里是 255
    expect(Math.max(...row.slice(1).map((v, i) => v - row[i]!))).toBeLessThan(56);
    // σ 是 2 格：离分界线 2.5 格的地方，高斯该是 10.6% 和 89.4%。和 CSS 的 blur(16px) 一样糊
    expect(row[17]! / 255).toBeCloseTo(0.106, 1);
    expect(row[22]! / 255).toBeCloseTo(0.894, 1);
  });

  it('横着竖着一样糊', () => {
    const n = 24;
    const across = paint(n, n, (x) => (x < 12 ? [0, 0, 0] : [255, 255, 255]));
    const down = paint(n, n, (_, y) => (y < 12 ? [0, 0, 0] : [255, 255, 255]));
    frost(across, n, n, 2, 1);
    frost(down, n, n, 2, 1);
    for (let i = 0; i < n; i++) expect(Math.abs(across[(10 * n + i) * 4]! - down[(i * n + 10) * 4]!)).toBeLessThanOrEqual(1);
  });

  it('纯色图一个像素都不变，四边不发灰', () => {
    const data = paint(9, 7, () => [200, 200, 200]);
    frost(data, 9, 7, 2, 1.6);
    expect([...data]).toEqual([...paint(9, 7, () => [200, 200, 200])]);
  });

  it('颜色变鲜，灰的还是灰的，不透明度不动', () => {
    const data = paint(6, 6, () => [120, 100, 90]);
    frost(data, 6, 6, 2, 1.6);
    expect(data[0]!).toBeGreaterThan(120);
    expect(data[2]!).toBeLessThan(90);
    expect(data[3]).toBe(255);
  });

  it('只有一格的图也不越界', () => {
    const data = paint(1, 1, () => [10, 20, 30]);
    frost(data, 1, 1, 2, 1);
    expect([...data]).toEqual([10, 20, 30, 255]);
  });
});
