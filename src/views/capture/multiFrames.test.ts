import { describe, expect, it } from 'vitest';

import { area, intersect, type Rect } from './geometry';
import {
  activate,
  activeFrame,
  addFrame,
  collageBox,
  doneAction,
  frameAt,
  grow,
  inFrames,
  maskPieces,
  pushStep,
  readAreas,
  removeFrame,
  startMulti,
  thinOutline,
  undoesFrames,
  unionOf,
  withActive,
  type PickStep,
} from './multiFrames';

const r = (x: number, y: number, width: number, height: number): Rect => ({ x, y, width, height });
const screen = r(0, 0, 200, 100);

/** 一个点一个点数：几个框盖住的面积 */
function covered(frames: Rect[], bounds: Rect): number {
  let n = 0;
  for (let y = bounds.y; y < bounds.y + bounds.height; y += 1)
    for (let x = bounds.x; x < bounds.x + bounds.width; x += 1)
      if (frames.some((f) => x >= f.x && x < f.x + f.width && y >= f.y && y < f.y + f.height)) n += 1;
  return n;
}

describe('maskPieces', () => {
  const cases: Record<string, Rect[]> = {
    没有框: [],
    一个框: [r(20, 20, 40, 30)],
    两框分开: [r(10, 10, 40, 30), r(100, 50, 60, 40)],
    两框叠着: [r(10, 10, 60, 50), r(40, 30, 80, 60)],
    一个包一个: [r(10, 10, 120, 80), r(40, 30, 20, 20)],
    贴着屏幕边: [r(0, 0, 50, 100), r(150, 60, 50, 40)],
    伸到屏幕外: [r(-20, -10, 60, 40), r(180, 80, 80, 80)],
    'L 形三框': [r(10, 10, 40, 30), r(10, 40, 40, 40), r(50, 60, 90, 20)],
    左右紧挨: [r(20, 20, 40, 30), r(60, 20, 40, 30)],
    整块屏: [r(0, 0, 200, 100)],
  };
  for (const [name, frames] of Object.entries(cases)) {
    it(`${name}：压暗的和框加起来正好是整块屏，互不重叠`, () => {
      const pieces = maskPieces(frames, screen);
      const dark = pieces.reduce((n, p) => n + area(p), 0);
      expect(dark + covered(frames, screen)).toBe(area(screen));
      for (const [i, a] of pieces.entries()) {
        expect(a.width > 0 && a.height > 0).toBe(true);
        for (const f of frames) expect(intersect(a, f)).toBeNull();
        for (const b of pieces.slice(i + 1)) expect(intersect(a, b)).toBeNull();
      }
    });
  }

  it('左右没变的上下并成一块，不多切', () => {
    // 一个框：上、下、左、右四块，和单选区一样
    expect(maskPieces([r(20, 20, 40, 30)], screen)).toHaveLength(4);
    expect(maskPieces([], screen)).toEqual([screen]);
    expect(maskPieces([screen], screen)).toEqual([]);
  });

  it('只算给的范围里的（外接矩形里的空处）', () => {
    const frames = [r(10, 10, 20, 20), r(50, 10, 20, 20)];
    expect(maskPieces(frames, r(10, 10, 60, 20))).toEqual([r(30, 10, 20, 20)]);
  });
});

describe('几个框', () => {
  it('加、挪、换、删', () => {
    let m = startMulti(r(0, 0, 10, 10), null);
    m = addFrame(m, r(50, 0, 10, 10));
    expect(m.active).toBe(2);
    const first = m.frames[0];
    m = withActive(m, r(60, 5, 20, 10), null);
    // 改的只有正在调的那个，别的连对象都没换
    expect(m.frames[0]).toBe(first);
    expect(activeFrame(m).rect).toEqual(r(60, 5, 20, 10));
    expect(unionOf(m.frames)).toEqual(r(0, 0, 80, 15));
    m = activate(m, 1);
    expect(activate(m, 1)).toBe(m);
    // 删掉正在调的：换成剩下的最后一个
    const left = removeFrame(m, 1)!;
    expect(left.active).toBe(2);
    expect(left.frames).toHaveLength(1);
    // 编号不重复用
    expect(addFrame(left, r(0, 0, 9, 9)).active).toBe(3);
    // 删别的：正在调的不变
    expect(removeFrame(m, 2)!.active).toBe(1);
    expect(removeFrame(left, 2)).toBeNull();
  });

  it('点中哪个：正在调的优先，再从后加的往前；边上能直接改大小', () => {
    let m = startMulti(r(0, 0, 100, 100), null);
    m = addFrame(m, r(50, 50, 100, 100));
    const p = { x: 75, y: 75 };
    expect(frameAt(m, p, 7)).toMatchObject({ frame: { id: 2 }, handle: null });
    expect(frameAt(activate(m, 1), p, 7)).toMatchObject({ frame: { id: 1 }, handle: null });
    // 压在正在调的那个的角上
    expect(frameAt(m, { x: 148, y: 152 }, 7)).toMatchObject({ frame: { id: 2 }, handle: 'se' });
    // 没在调的框，边也能拖
    expect(frameAt(m, { x: 0, y: 30 }, 7)).toMatchObject({ frame: { id: 1 }, handle: 'w' });
    expect(frameAt(m, { x: 180, y: 20 }, 7)).toBeNull();
    expect(inFrames(m, { x: 10, y: 10 })).toBe(true);
    expect(inFrames(m, { x: 120, y: 10 })).toBe(false);
  });

  it('自由画的框没有边可拖', () => {
    const m = startMulti(r(0, 0, 100, 100), [{ x: 0, y: 0 }, { x: 99, y: 0 }, { x: 50, y: 99 }]);
    expect(frameAt(m, { x: 0, y: 50 }, 7)).toMatchObject({ handle: null });
    expect(frameAt(m, { x: 102, y: 50 }, 7)).toBeNull();
  });

  it('留边', () => {
    expect(grow(r(10, 10, 20, 20), 16)).toEqual(r(-6, -6, 52, 52));
    // 留边存的是逻辑像素：2 倍屏上 16 就是 32 个像素
    const m = addFrame(startMulti(r(100, 100, 50, 50), null), r(200, 120, 50, 50));
    expect(collageBox(m.frames, 16, 2)).toEqual(r(68, 68, 214, 134));
    expect(collageBox(m.frames, 0, 1.5)).toEqual(r(100, 100, 150, 70));
  });
});

describe('撤销：框和标注两本记录', () => {
  const step = (marks: number): PickStep => ({ multi: null, selection: null, shape: null, marks });

  it('谁更晚就先退谁', () => {
    // 进拼图、加框（标注一步都没有）→ 画了一个箭头 → 再加框
    let h = pushStep(pushStep([], step(0)), step(0));
    expect(undoesFrames(h, 0, false)).toBe(true);
    expect(undoesFrames(h, 1, true)).toBe(false);
    h = pushStep(h, step(1));
    expect(undoesFrames(h, 1, true)).toBe(true);
    // 退掉最后那个框 → 箭头 → 前两个框
    h = h.slice(0, -1);
    expect(undoesFrames(h, 1, true)).toBe(false);
    expect(undoesFrames(h, 0, false)).toBe(true);
    expect(undoesFrames(h.slice(0, -1), 0, false)).toBe(true);
    expect(undoesFrames([], 0, false)).toBe(false);
  });

  it('标注的老记录被丢掉以后，照样分得出先后，也不会卡住', () => {
    // 加框之后又画了 120 步标注：只留得下 100 步，depth 仍然是 120
    const h = [step(0)];
    expect(undoesFrames(h, 120, true)).toBe(false);
    // 标注退到底了，depth 停在丢掉的 20 上
    expect(undoesFrames(h, 20, false)).toBe(true);
  });

  it('太久以前的步数丢掉', () => {
    let h: PickStep[] = [];
    for (let i = 0; i < 130; i += 1) h = pushStep(h, step(i));
    expect(h).toHaveLength(100);
    expect(h[0]!.marks).toBe(30);
  });
});

describe('thinOutline', () => {
  it('直线上多余的点去掉，拐角留着', () => {
    const line = Array.from({ length: 50 }, (_, x) => ({ x, y: 0 }));
    const down = Array.from({ length: 50 }, (_, y) => ({ x: 49, y: y + 1 }));
    expect(thinOutline([...line, ...down])).toEqual([{ x: 0, y: 0 }, { x: 49, y: 0 }, { x: 49, y: 50 }]);
  });

  it('一笔画成直线：至少留三个点，少于三个后端会当成整个矩形', () => {
    const line = Array.from({ length: 40 }, (_, i) => ({ x: i * 3, y: i * 2 }));
    expect(thinOutline(line)).toEqual([{ x: 0, y: 0 }, { x: 60, y: 40 }, { x: 117, y: 78 }]);
  });

  it('画一圈回到起点：形状不变，点少一大截', () => {
    const circle = Array.from({ length: 2001 }, (_, i) => {
      const a = (i / 2000) * Math.PI * 2;
      return { x: Math.round(500 + 300 * Math.cos(a)), y: Math.round(500 + 300 * Math.sin(a)) };
    });
    const thin = thinOutline(circle);
    expect(thin.length).toBeLessThan(300);
    expect(thin.length).toBeGreaterThan(20);
    // 圆的面积差不到千分之五
    const areaOf = (ps: { x: number; y: number }[]) => Math.abs(ps.reduce((n, p, i) => n + p.x * ps[(i + 1) % ps.length]!.y - ps[(i + 1) % ps.length]!.x * p.y, 0) / 2);
    expect(Math.abs(areaOf(thin) / areaOf(circle) - 1)).toBeLessThan(0.005);
  });
});

describe('readAreas', () => {
  const frames = (...rects: Rect[]) => rects.map((rect, id) => ({ id, rect, shape: null }));

  it('隔得开的各识各的', () => {
    const list = frames(r(0, 0, 50, 50), r(100, 0, 50, 50));
    expect(readAreas(list, 8)).toEqual([r(0, 0, 50, 50), r(100, 0, 50, 50)]);
  });

  it('挨着的、叠着的并成一块：一串号码被切成两半也认得出', () => {
    expect(readAreas(frames(r(0, 0, 50, 50), r(54, 0, 50, 50)), 8)).toEqual([r(0, 0, 104, 50)]);
    expect(readAreas(frames(r(0, 0, 50, 50), r(30, 20, 50, 50)), 8)).toEqual([r(0, 0, 80, 70)]);
    // 一个连着一个，中间那个是后加的
    expect(readAreas(frames(r(0, 0, 50, 20), r(100, 0, 50, 20), r(48, 0, 54, 20)), 0)).toEqual([r(0, 0, 150, 20)]);
  });

  it('并完之后互不重叠，每个框都在某一块里', () => {
    const list = frames(r(0, 0, 50, 50), r(40, 40, 60, 20), r(200, 10, 20, 20), r(120, 0, 30, 90), r(205, 25, 40, 40));
    const areas = readAreas(list, 4);
    for (const [i, x] of areas.entries()) for (const y of areas.slice(i + 1)) expect(intersect(x, y)).toBeNull();
    for (const f of list) expect(areas.some((x) => { const hit = intersect(x, f.rect); return !!hit && area(hit) === area(f.rect); })).toBe(true);
  });
});

describe('按「完成」做什么', () => {
  it('普通、翻译：一块直接复制，好几块先排版', () => {
    for (const intent of ['normal', 'translate'] as const) {
      expect(doneAction(intent, 1)).toBe('copy');
      expect(doneAction(intent, 3)).toBe('arrange');
    }
  });

  it('按「截图识字」进来的，框几块都是识字', () => {
    expect(doneAction('ocr', 1)).toBe('ocr');
    expect(doneAction('ocr', 3)).toBe('ocr');
  });

  it('长截图只有一块才是长截图', () => {
    expect(doneAction('longshot', 1)).toBe('longshot');
    expect(doneAction('longshot', 2)).toBe('arrange');
  });
});
