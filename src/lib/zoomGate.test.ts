import { describe, expect, it } from 'vitest';

import { createZoomGate } from './wheel';

const ev = (deltaY: number, o: { ctrlKey?: boolean; metaKey?: boolean; wheelDeltaY?: number } = {}) => ({ deltaX: 0, deltaY, deltaMode: 0, ctrlKey: false, metaKey: false, ...o });

describe('createZoomGate', () => {
  it('按着 ⌘ 或 ⌃ 是缩放，不按是滚动；Windows 只认 Ctrl', () => {
    expect(createZoomGate(true)(ev(8, { metaKey: true }), 0)).toBe('zoom');
    expect(createZoomGate(true)(ev(8, { ctrlKey: true }), 0)).toBe('zoom');
    expect(createZoomGate(true)(ev(8), 0)).toBe('scroll');
    expect(createZoomGate(false)(ev(100, { ctrlKey: true, wheelDeltaY: -120 }), 0)).toBe('zoom');
    expect(createZoomGate(false)(ev(100, { metaKey: true, wheelDeltaY: -120 }), 0)).toBe('scroll');
  });
  it('滚完的惯性里按下 ⌘：还是滚；重新用力才变缩放', () => {
    const g = createZoomGate(true);
    [30, 26, 20].forEach((d, i) => expect(g(ev(d), i * 16)).toBe('scroll'));
    [15, 11, 11, 7].forEach((d, i) => expect(g(ev(d, { metaKey: true }), 48 + i * 16)).toBe('scroll'));
    expect(g(ev(12, { metaKey: true }), 120)).toBe('zoom');
  });
  it('缩完松开 ⌘：剩下的惯性不要；停一下再滚就是滚', () => {
    const g = createZoomGate(true);
    expect(g(ev(20, { metaKey: true }), 0)).toBe('zoom');
    expect(g(ev(14), 16)).toBe('drop');
    expect(g(ev(9), 32)).toBe('drop');
    expect(g(ev(9), 300)).toBe('scroll');
  });
  it('Windows 鼠标的一整格：每格照当时按着的键算', () => {
    const g = createZoomGate(false);
    expect(g(ev(100, { wheelDeltaY: -120 }), 0)).toBe('scroll');
    expect(g(ev(100, { ctrlKey: true, wheelDeltaY: -120 }), 40)).toBe('zoom');
    expect(g(ev(100, { wheelDeltaY: -120 }), 80)).toBe('scroll');
  });
  it('Windows 触控板捏合：马上就是缩放', () => {
    const g = createZoomGate(false);
    expect(g(ev(20), 0)).toBe('scroll');
    expect(g(ev(3, { ctrlKey: true, wheelDeltaY: -120 }), 16)).toBe('zoom');
  });
});
