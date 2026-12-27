import { describe, expect, it } from 'vitest';

import { redo, startSteps, step, undo, type Steps } from './steps';

const run = <T>(s: Steps<T>, ...fns: ((s: Steps<T>) => Steps<T>)[]) => fns.reduce((v, f) => f(v), s);

describe('拼图的撤销、重做', () => {
  it('按住方向键 120 下是一步，撤销一次回到原位，重做一次到最后', () => {
    let s = startSteps(650);
    for (let i = 1; i <= 120; i += 1) s = step(s, 650 + i, { index: 0, at: i * 30 });
    expect(s.now).toBe(770);
    const back = undo(s);
    expect(back.now).toBe(650);
    expect(undo(back)).toBe(back);
    expect(redo(back).now).toBe(770);
  });

  it('停久了、换了一块、中间撤销过，都另起一步', () => {
    const a = run(startSteps(0), (s) => step(s, 1, { index: 0, at: 0 }), (s) => step(s, 2, { index: 0, at: 900 }));
    expect(undo(a).now).toBe(1);
    const b = run(startSteps(0), (s) => step(s, 1, { index: 0, at: 0 }), (s) => step(s, 2, { index: 1, at: 100 }));
    expect(undo(b).now).toBe(1);
    // 横排之后马上微调：不能并进横排那一步
    const c = run(startSteps(0), (s) => step(s, 1), (s) => step(s, 2, { index: 0, at: 100 }));
    expect(undo(c).now).toBe(1);
    const d = run(startSteps(0), (s) => step(s, 1, { index: 0, at: 0 }), undo, (s) => step(s, 5, { index: 0, at: 100 }));
    expect(undo(d).now).toBe(0);
  });

  it('横排、竖排，撤销两次再重做两次原样回来；撤销后改了新的，就没有可重做的', () => {
    const s = run(startSteps('原位'), (v) => step(v, '横排'), (v) => step(v, '竖排'));
    expect(run(s, undo, undo).now).toBe('原位');
    expect(run(s, undo, undo, redo).now).toBe('横排');
    expect(run(s, undo, undo, redo, redo)).toMatchObject({ now: '竖排', future: [] });
    const other = run(s, undo, (v) => step(v, '拖了一下'));
    expect(redo(other)).toBe(other);
    expect(undo(other).now).toBe('横排');
  });

  it('最多记 100 步', () => {
    let s = startSteps(0);
    for (let i = 1; i <= 130; i += 1) s = step(s, i);
    for (let i = 0; i < 200; i += 1) s = undo(s);
    expect(s.now).toBe(30);
  });
});
