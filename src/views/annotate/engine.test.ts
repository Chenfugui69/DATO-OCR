import { describe, expect, it } from 'vitest';

import { AnnotationEngine } from './engine';
import { defaultToolOptions, type Annotation } from './model';

const rect = (id: string): Annotation => ({ kind: 'rect', id, rect: { x: 0, y: 0, width: 10, height: 10 }, color: '#FF3B30', lineWidth: 2, filled: false });

describe('AnnotationEngine 重做', () => {
  const kinds = (e: AnnotationEngine) => e.annotations.map((a) => a.id);

  it('撤销几步就能重做几步，画过的样子原样回来', () => {
    const e = new AnnotationEngine();
    e.addAll([rect('a')]);
    e.addAll([rect('b')]);
    e.select('a');
    e.deleteSelected();
    expect(kinds(e)).toEqual(['b']);
    e.undo();
    e.undo();
    expect(kinds(e)).toEqual(['a']);
    e.redo();
    expect(kinds(e)).toEqual(['a', 'b']);
    e.redo();
    expect(kinds(e)).toEqual(['b']);
    expect(e.canRedo).toBe(false);
    e.redo();
    expect(kinds(e)).toEqual(['b']);
    // 重做过的还能再撤销
    e.undo();
    expect(kinds(e)).toEqual(['a', 'b']);
    expect(e.depth).toBe(2);
  });

  it('撤销之后又画了新的，就没有可重做的', () => {
    const e = new AnnotationEngine();
    e.addAll([rect('a')]);
    e.undo();
    expect(e.canRedo).toBe(true);
    e.addAll([rect('b')]);
    expect(e.canRedo).toBe(false);
    e.redo();
    expect(kinds(e)).toEqual(['b']);
    e.reset();
    expect(e.canRedo).toBe(false);
  });

  it('撤销之后马上又改样式：另算一步，重做不会把它盖掉', () => {
    const e = new AnnotationEngine();
    const color = (c: string) => ({ ...defaultToolOptions(), rect: { ...defaultToolOptions().rect, color: c } });
    e.addAll([rect('a')]);
    e.select('a');
    e.applyOptions(color('#111111'));
    e.undo();
    e.select('a');
    e.applyOptions(color('#222222'));
    expect(e.canRedo).toBe(false);
    e.undo();
    expect(e.annotations[0]).toEqual(rect('a'));
  });
});

/** 拼图的撤销靠它和框的记录比先后（capture/multiFrames.ts 的 undoesFrames） */
describe('AnnotationEngine.depth', () => {
  it('每改一步加一，撤销减一，重来归零', () => {
    const e = new AnnotationEngine();
    expect(e.depth).toBe(0);
    e.addAll([rect('a'), rect('b')]);
    e.addAll([rect('c')]);
    expect(e.depth).toBe(2);
    e.undo();
    expect(e.depth).toBe(1);
    e.reset();
    expect(e.depth).toBe(0);
  });

  it('撤销记录满了以后还接着涨，不然分不出谁更晚', () => {
    const e = new AnnotationEngine();
    for (let i = 0; i < 130; i += 1) e.addAll([rect(`r${i}`)]);
    expect(e.depth).toBe(130);
    let steps = 0;
    while (e.canUndo) {
      e.undo();
      steps += 1;
    }
    expect(steps).toBe(100);
    expect(e.depth).toBe(30);
  });
});

/** 导出的范围（拼图时标注层只包到真的有东西、又在外接矩形里的地方） */
describe('AnnotationEngine.contentBounds', () => {
  it('拼图时按外接矩形裁，换回单选区就只认它自己', () => {
    const e = new AnnotationEngine();
    const left = { x: 0, y: 0, width: 100, height: 100 };
    const right = { x: 300, y: 50, width: 100, height: 100 };
    e.setClip({ x: 0, y: 0, width: 400, height: 150 }, [{ rect: left }, { rect: right }]);
    e.addAll([{ ...rect('a'), rect: { x: 50, y: 50, width: 1000, height: 20 } } as Annotation]);
    const b = e.contentBounds()!;
    expect(b.x + b.width).toBe(400);
    expect(b.y).toBeGreaterThan(40);
    e.setClip(left);
    expect(e.contentBounds()!.x + e.contentBounds()!.width).toBe(100);
  });
});
