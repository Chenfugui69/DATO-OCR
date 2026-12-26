import { describe, expect, it } from 'vitest';

import { windowFit } from './windowFit';

/** 假窗口：`panel` 是面板现在该多高，`win` 是窗口真的多高 */
function setup(panel: number) {
  const s = { panel, win: 120, calls: 0 };
  const f = windowFit(
    () => s.panel,
    (h) => {
      s.win = h;
      s.calls += 1;
    },
  );
  return { s, f };
}

describe('输入翻译的窗口高度', () => {
  it('高度没变就不重复调窗口', () => {
    const { s, f } = setup(258);
    f.fit();
    f.fit();
    expect(s).toEqual({ panel: 258, win: 258, calls: 1 });
  });

  it('再次显示时窗口被改回 120：面板没变也要重新调回去', () => {
    const { s, f } = setup(258);
    f.fit();
    s.win = 120;
    f.refit();
    expect(s.win).toBe(258);
    // 开着再按一次快捷键
    s.win = 120;
    f.refit();
    expect(s.win).toBe(258);
    // 调回去之后照旧：没变就不再调
    f.fit();
    expect(s.calls).toBe(3);
  });
});
