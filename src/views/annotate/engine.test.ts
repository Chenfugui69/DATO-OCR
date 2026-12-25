import { describe, expect, it } from 'vitest';

import { AnnotationEngine } from './engine';
import type { Annotation } from './model';

const rect = (id: string): Annotation => ({ kind: 'rect', id, rect: { x: 0, y: 0, width: 10, height: 10 }, color: '#FF3B30', lineWidth: 2, filled: false });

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
