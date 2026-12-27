// 拼图排版的撤销、重做。

/** 连着微调同一块，隔不到这么久的合成一步（和截图界面里挪框一样）：按住方向键 120 下，一次撤销回到原位 */
const NUDGE_MERGE_MS = 800;
const MAX_STEPS = 100;

export interface Steps<T> {
  past: readonly T[];
  now: T;
  future: readonly T[];
  /** 上一步是用方向键挪的哪一块、什么时候 */
  nudged: { index: number; at: number } | null;
}

export const startSteps = <T>(now: T): Steps<T> => ({ past: [], now, future: [], nudged: null });

/** 走一步。`nudge`：用方向键挪的 */
export function step<T>(s: Steps<T>, now: T, nudge: { index: number; at: number } | null = null): Steps<T> {
  const again = nudge && s.nudged?.index === nudge.index && nudge.at - s.nudged.at < NUDGE_MERGE_MS;
  return { past: again ? s.past : [...s.past, s.now].slice(-MAX_STEPS), now, future: [], nudged: nudge };
}

export const undo = <T>(s: Steps<T>): Steps<T> =>
  s.past.length ? { past: s.past.slice(0, -1), now: s.past.at(-1)!, future: [s.now, ...s.future], nudged: null } : s;

export const redo = <T>(s: Steps<T>): Steps<T> =>
  s.future.length ? { past: [...s.past, s.now], now: s.future[0]!, future: s.future.slice(1), nudged: null } : s;
