import { afterEach, describe, expect, it, vi } from 'vitest';

import type { editor } from '@/lib/ipc';
import { SoftCanvas } from '@/views/annotate/canvas.testkit';
import { AnnotationEngine } from '@/views/annotate/engine';
import { defaultToolOptions } from '@/views/annotate/model';
import { rgbaSource } from '@/views/annotate/pixels';

import { handOver, reportDrawn } from './handOver';

const png = new Uint8Array([1, 2, 3]);

/** 假的标注引擎：和真的一样，叫导出时当场就画好 */
function drawing(marks: string[], text: string | null = null) {
  const self = {
    marks,
    text,
    drawing: false,
    end: () => undefined,
    exported: [] as string[],
    commitText: () => {
      self.marks.push(self.text!);
      self.text = null;
    },
    exportLayer: async () => {
      self.exported = [...self.marks];
      await Promise.resolve();
      return self.exported.length ? { png, at: [3, 4] as [number, number] } : null;
    },
  };
  return self;
}

const sender = () => vi.fn<typeof editor.handOver>(() => Promise.resolve());

afterEach(() => vi.unstubAllGlobals());

describe('handOver', () => {
  it('真的标注引擎：交出去的盖着打码，紧跟着换图、清空也不会变成空的', async () => {
    vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
      convertToBlob = () => Promise.resolve(new Blob([this.px.buffer as ArrayBuffer]));
    });
    const engine = new AnnotationEngine();
    engine.setClip({ x: 0, y: 0, width: 60, height: 40 });
    engine.setBackdrop({ pixels: rgbaSource(60, 40, new Uint8ClampedArray(60 * 40 * 4).fill(255)), bitmap: null });
    engine.addAll([{ kind: 'mosaicRect', id: 'phone', rect: { x: 10, y: 8, width: 30, height: 12 }, mode: 'pixelate' }]);
    const send = sender();
    const done = handOver(5, engine, false, send);
    engine.reset();
    engine.setBackdrop({ pixels: null, bitmap: null });
    await done;
    const [meta, layer] = send.mock.calls[0]!;
    const [x, y] = meta.annotationAt!;
    const px = new Float32Array(layer.buffer as ArrayBuffer);
    const width = 31;
    // 打码块正中间是实的，底下的字透不出来
    expect(px[((14 - y) * width + 25 - x) * 4 + 3]).toBe(1);
    expect(meta).toEqual({ ask: 5, annotationAt: [x, y], failed: null });
  });

  it('打码拖到一半：也算画好的，不能把露着的交出去', async () => {
    vi.stubGlobal('OffscreenCanvas', class extends SoftCanvas {
      convertToBlob = () => Promise.resolve(new Blob([this.px.buffer as ArrayBuffer]));
    });
    vi.stubGlobal('requestAnimationFrame', () => 1);
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    const engine = new AnnotationEngine();
    engine.setClip({ x: 0, y: 0, width: 60, height: 40 });
    engine.setBackdrop({ pixels: rgbaSource(60, 40, new Uint8ClampedArray(60 * 40 * 4).fill(255)), bitmap: null });
    const options = defaultToolOptions();
    engine.begin('mosaic', { x: 10, y: 8 }, { ...options, mosaic: { ...options.mosaic, shape: 'rect' } });
    engine.update({ x: 40, y: 20 }, false);
    const send = sender();
    await handOver(6, engine, false, send);
    expect(send.mock.calls[0]![0]).toEqual({ ask: 6, annotationAt: [10, 8], failed: null });
  });

  it('把画的交出去；问完马上清掉、换图也不影响', async () => {
    const send = sender();
    const d = drawing(['打码']);
    const done = handOver(7, d, false, send);
    d.marks.length = 0;
    await done;
    expect(d.exported).toEqual(['打码']);
    expect(send).toHaveBeenCalledWith({ ask: 7, annotationAt: [3, 4], failed: null }, png);
  });

  it('还在打的字也算上', async () => {
    const d = drawing([], '备注');
    await handOver(1, d, false, sender());
    expect(d.exported).toEqual(['备注']);
  });

  it('一笔没画、页面还没换到这份图上：说没有', async () => {
    for (const d of [drawing([]), null]) {
      const send = sender();
      await handOver(2, d, false, send);
      expect(send).toHaveBeenCalledWith({ ask: 2, annotationAt: null, failed: null }, new Uint8Array());
    }
  });

  it('导出失败、自动打码还没打完：说交不出来，不能说成没画', async () => {
    const broken = { ...drawing(['打码']), exportLayer: () => Promise.reject(new Error('x')) };
    for (const [d, redacting, failed] of [[broken, false, 'broken'], [drawing([]), true, 'redacting']] as const) {
      const send = sender();
      await handOver(3, d, redacting, send);
      expect(send).toHaveBeenCalledWith({ ask: 3, annotationAt: null, failed }, new Uint8Array());
    }
  });
});

describe('reportDrawn', () => {
  const mask = (id: string, x = 10) => ({ kind: 'mosaicRect' as const, id, rect: { x, y: 8, width: 30, height: 12 }, mode: 'pixelate' as const });
  const watch = () => {
    const engine = new AnnotationEngine();
    engine.setClip({ x: 0, y: 0, width: 60, height: 40 });
    const told: boolean[] = [];
    return { engine, told, stop: reportDrawn(engine, (drawn) => told.push(drawn)) };
  };

  it('画了第一笔说有，撤销光了说没有，重做回来又说有；中间的不重复说', () => {
    const { engine, told } = watch();
    engine.addAll([mask('a')]);
    engine.addAll([mask('b')]);
    expect(told).toEqual([true]);
    engine.undo();
    expect(told).toEqual([true]);
    engine.undo();
    engine.redo();
    expect(told).toEqual([true, false, true]);
  });

  it('页面重新加载、换了一张：一笔没有也不说，不能盖掉以前说过的「有」', () => {
    const { engine, told, stop } = watch();
    engine.setClip({ x: 0, y: 0, width: 50, height: 40 });
    engine.select(null);
    expect(told).toEqual([]);
    engine.addAll([mask('a')]);
    stop();
    engine.reset();
    expect(told).toEqual([true]);
  });

  it('和交出去的对得上：还在打的字算，画到图外面的不算', () => {
    const { engine, told } = watch();
    engine.addAll([mask('out', 200)]);
    expect(told).toEqual([]);
    engine.text = { at: { x: 1, y: 1 }, content: '', color: '#000', fontSize: 12, bold: false };
    engine.updateText('备');
    expect(told).toEqual([true]);
    engine.updateText(' ');
    expect(told).toEqual([true, false]);
  });
});
