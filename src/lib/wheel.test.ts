import { describe, expect, it } from 'vitest';

import { NOTCH, createStepper, isPinchWheel, speedInDelta, wheelPx, wheelTicks, zoomFactor } from './wheel';

describe('createStepper', () => {
  it('一格正好一档，拨得再快也不跳档', () => {
    const step = createStepper(60);
    expect(step(60, 0)).toBe(1);
    expect(step(140, 100)).toBe(1);
    expect(step(-60, 200)).toBe(-1);
  });

  it('一格被拆成一串小增量，合起来还是一档，走到一半就变', () => {
    const step = createStepper(60);
    const parts = [3, 7, 8, 7, 7, 6, 5, 4, 3, 2, 2, 2, 1, 1, 1, 1];
    const steps = parts.map((px, i) => step(px, i * 16));
    expect(steps.filter((n) => n !== 0)).toEqual([1]);
    expect(steps.indexOf(1)).toBe(4);
    // 紧接着再拨一格，还是一档
    expect(parts.reduce((n, px, i) => n + step(px, 300 + i * 16), 0)).toBe(1);
  });

  it('连着拨三格走三档', () => {
    const step = createStepper(60);
    let steps = 0;
    for (let i = 0; i < 36; i++) steps += step(-5, i * 16);
    expect(steps).toBe(-3);
  });

  it('换方向、停一会儿，零头清掉', () => {
    const step = createStepper(60);
    expect(step(25, 0)).toBe(0);
    expect(step(-25, 10)).toBe(0);
    expect(step(25, 20)).toBe(0);
    expect(step(25, 1000)).toBe(0);
    expect(step(10, 1010)).toBe(1);
  });

  it('一下来得太多，停手之后不会接着走', () => {
    const step = createStepper(60);
    expect(step(1200, 0)).toBe(1);
    expect(step(20, 20)).toBe(0);
  });

  it('一格报得差一丁点也算', () => {
    const step = createStepper(100);
    expect(step(99.99, 0)).toBe(1);
    expect(step(99.99, 100)).toBe(1);
  });

  it('横着滚的不算', () => {
    const step = createStepper(60);
    expect(step(0, 0)).toBe(0);
  });
});

describe('zoomFactor', () => {
  it('往上滚一格放大到 1.1 倍，上下各一格回到原样', () => {
    expect(zoomFactor(-NOTCH)).toBeCloseTo(1.1, 6);
    expect(zoomFactor(-NOTCH) * zoomFactor(NOTCH)).toBeCloseTo(1, 6);
  });

  it('拆成多少个事件都一样', () => {
    let k = 1;
    for (let i = 0; i < 20; i++) k *= zoomFactor(-NOTCH / 20);
    expect(k).toBeCloseTo(1.1, 6);
  });

  it('一次来得再多也有上限', () => {
    expect(zoomFactor(-5000)).toBe(zoomFactor(-240));
  });
});

describe('wheelPx', () => {
  it('按行、按页报的换成像素', () => {
    expect(wheelPx({ deltaX: 0, deltaY: 3, deltaMode: 1 })).toEqual({ x: 0, y: NOTCH });
    expect(wheelPx({ deltaX: -2, deltaY: 7, deltaMode: 0 })).toEqual({ x: -2, y: 7 });
  });
});

// Windows：显示缩放越大，鼠标一格报的像素越少；wheelDeltaY 总是 ±120
describe('Windows 上的一格', () => {
  const notch = (dir: 1 | -1, scale: number, ctrlKey = false) => ({ deltaX: 0, deltaY: (-dir * 100) / scale, deltaMode: 0, ctrlKey, wheelDeltaY: dir * 120 });
  const pinch = (deltaY: number) => ({ deltaX: 0, deltaY, deltaMode: 0, ctrlKey: true, wheelDeltaY: deltaY > 0 ? -120 : 120 });

  // 编辑窗口的工具条、主窗口顶栏上滚：一整格才补平滑。看像素的话 175% 时一格 57 像素，会被当成触控板，一跳一跳
  it('是不是一整格看旧字段，跟显示缩放没关系；触控板的一大步不算', () => {
    for (const scale of [1, 1.5, 1.75, 2.5]) expect(wheelTicks(notch(-1, scale))).toBe(-1);
    expect(wheelTicks({ deltaX: 0, deltaY: 90, deltaMode: 0, wheelDeltaY: -270 })).toBe(0);
  });

  it('显示缩放 100% 到 300%，按不按 Ctrl，拨一格都是一整格，不会当成捏合', () => {
    for (const scale of [1, 1.25, 1.5, 1.75, 2, 3]) {
      for (const ctrl of [false, true]) {
        const up = notch(1, scale, ctrl);
        expect(isPinchWheel(up, false)).toBe(false);
        expect(wheelPx(up, false).y).toBe(-NOTCH);
        expect(zoomFactor(wheelPx(up, false).y)).toBeCloseTo(1.1, 6);
        expect(wheelPx(notch(-1, scale, ctrl), false).y).toBe(NOTCH);
      }
    }
  });

  it('150% 下快拨十格走十档，不隔一格漏一档', () => {
    const step = createStepper(NOTCH);
    let n = 0;
    for (let i = 0; i < 10; i++) n += step(wheelPx(notch(-1, 1.5), false).y, i * 40);
    expect(n).toBe(10);
  });

  it('捏合还是按像素算，直接跟手', () => {
    expect(isPinchWheel(pinch(-8), false)).toBe(true);
    expect(wheelPx(pinch(-8), false).y).toBe(-8);
    // 没按 Ctrl 的小增量是触控板双指，不是捏合
    expect(isPinchWheel({ ...pinch(-8), ctrlKey: false }, false)).toBe(false);
  });

  it('触控板双指、高分辨率滚轮的零头按像素算', () => {
    expect(wheelPx({ deltaX: 0, deltaY: -10, deltaMode: 0, wheelDeltaY: 12 }, false).y).toBe(-10);
  });

  it('React 包了一层的事件也认得出一格', () => {
    const e = notch(-1, 1.5);
    expect(wheelPx({ deltaX: 0, deltaY: e.deltaY, deltaMode: 0, ctrlKey: false, nativeEvent: e }, false).y).toBe(NOTCH);
  });

  it('macOS 不看这个字段：增量已经在 Rust 里换算好了', () => {
    expect(wheelPx({ deltaX: 0, deltaY: 7, deltaMode: 0, wheelDeltaY: -120 }, true).y).toBe(7);
    expect(isPinchWheel(pinch(-8), true)).toBe(false);
  });
});

describe('speedInDelta', () => {
  const fast = { smoothScroll: true, scrollSpeed: 200 };

  it('macOS 开着平滑时才乘过速度', () => {
    expect(speedInDelta(true, 'ocr', fast)).toBe(2);
    expect(speedInDelta(true, 'editor', { smoothScroll: true, scrollSpeed: 50 })).toBe(0.5);
    expect(speedInDelta(true, 'ocr', { ...fast, smoothScroll: false })).toBe(1);
    expect(speedInDelta(false, 'ocr', fast)).toBe(1);
  });

  it('截图遮罩、贴图里的没乘过', () => {
    expect(speedInDelta(true, 'capture', fast)).toBe(1);
    expect(speedInDelta(true, 'pin', fast)).toBe(1);
  });

  it('设置还没读到时当成没乘', () => {
    expect(speedInDelta(true, 'ocr', undefined)).toBe(1);
  });

  it('除回去之后，一格还是一档', () => {
    for (const scrollSpeed of [50, 100, 200]) {
      const k = speedInDelta(true, 'editor', { smoothScroll: true, scrollSpeed });
      const step = createStepper(60);
      // 一格在 Rust 里乘了速度、拆成 12 份
      const parts = Array.from({ length: 12 }, () => (60 * scrollSpeed) / 100 / 12);
      expect(parts.reduce((n, px, i) => n + step(px / k, i * 16), 0)).toBe(1);
    }
  });
});
