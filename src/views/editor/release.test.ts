import { describe, expect, it, vi } from 'vitest';

import { releaseOnClose } from './release';

function setup(current: () => Promise<unknown>) {
  let state: DocumentVisibilityState = 'visible';
  const fns = new Set<() => void>();
  const page = {
    get visibilityState() {
      return state;
    },
    addEventListener: (_: 'visibilitychange', fn: () => void) => void fns.add(fn),
    removeEventListener: (_: 'visibilitychange', fn: () => void) => void fns.delete(fn),
  };
  let token = 1;
  const release = vi.fn();
  const stop = releaseOnClose(page, current, () => token, release);
  return {
    release,
    stop,
    turn: async (next: DocumentVisibilityState) => {
      state = next;
      for (const fn of fns) fn();
      await new Promise((r) => setTimeout(r));
    },
    set: (next: DocumentVisibilityState) => void (state = next),
    adopt: () => void (token += 1),
  };
}

const doc = { id: 'a' };

describe('releaseOnClose', () => {
  it('⌘H 藏起程序、最小化：后端还有这张图，内容留着', async () => {
    const w = setup(() => Promise.resolve(doc));
    await w.turn('hidden');
    await w.turn('visible');
    expect(w.release).not.toHaveBeenCalled();
  });

  it('真的关窗：后端已经没有了，放掉', async () => {
    const w = setup(() => Promise.resolve(null));
    await w.turn('hidden');
    expect(w.release).toHaveBeenCalledOnce();
  });

  it('问的这会儿又打开了一张，或者窗口又回来了：不动', async () => {
    const pending: ((d: unknown) => void)[] = [];
    const w = setup(() => new Promise((r) => pending.push(r)));
    await w.turn('hidden');
    w.adopt();
    pending[0]!(null);
    await w.turn('hidden');
    w.set('visible');
    pending[1]!(null);
    await new Promise((r) => setTimeout(r));
    expect(w.release).not.toHaveBeenCalled();
  });

  it('问不到就留着；摘掉以后不再问', async () => {
    const current = vi.fn(() => Promise.reject(new Error('x')));
    const w = setup(current);
    await w.turn('hidden');
    expect(w.release).not.toHaveBeenCalled();
    w.stop();
    await w.turn('hidden');
    expect(current).toHaveBeenCalledOnce();
  });
});
