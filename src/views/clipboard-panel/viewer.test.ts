import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { showDecoded } from './viewer';

vi.mock('@tauri-apps/api/core', () => ({ convertFileSrc: (path: string) => path, invoke: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));

/** 还能用的地址 */
const live = new Set<string>();
let decoded: () => void;

beforeEach(() => {
  live.clear();
  let n = 0;
  vi.spyOn(URL, 'createObjectURL').mockImplementation(() => {
    const url = `blob:${++n}`;
    live.add(url);
    return url;
  });
  vi.spyOn(URL, 'revokeObjectURL').mockImplementation((url) => void live.delete(url));
  vi.stubGlobal('Image', class {
    src = '';
    decode = () => new Promise<void>((done) => (decoded = done));
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('不看了就把大图的地址收回来，再看同一张时不会先画一下作废的地址', async () => {
  const blob = new Blob(['x']);
  let ready: { blob: Blob; url: string } | null = null;
  const show = (r: typeof ready) => (ready = r);

  const close = showDecoded(blob, show);
  expect(ready).toBeNull();
  decoded();
  await Promise.resolve();
  expect(ready).toEqual({ blob, url: 'blob:1' });
  expect(live).toContain('blob:1');
  close();
  expect(ready).toBeNull();
  expect(live.size).toBe(0);

  // 再看同一张；没等解码完就又走了，晚到的那次不算
  const leave = showDecoded(blob, show);
  leave();
  decoded();
  await Promise.resolve();
  expect(ready).toBeNull();
  expect(live.size).toBe(0);
});
