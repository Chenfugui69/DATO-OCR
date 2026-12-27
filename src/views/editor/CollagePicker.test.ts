import { describe, expect, it, vi } from 'vitest';

import type { Shot, ShotPage } from '@/lib/types';

import { collageCandidates, toggleCollagePick } from './CollagePicker';

vi.mock('@/lib/platform', () => ({ isMac: false, windowLabel: () => 'editor' }));
vi.mock('@/lib/events', () => ({}));
vi.mock('@/lib/queries', () => ({}));
vi.mock('@/lib/format', () => ({}));

function shot(id: number, kind: Shot['kind'] = 'normal'): Shot {
  return {
    id, kind, filePath: `${id}.png`, thumbPath: null, width: 40, height: 30, sizeBytes: 120,
    sourceApp: null, ocrText: null, note: null, hasAnnotations: false, favorite: false, createdAt: id,
  };
}

function page(...items: Shot[]): ShotPage {
  return { items, nextCursor: null, total: items.length };
}

describe('编辑器从截图库添加拼图', () => {
  it('跳过当前图、动图和翻页时的重复记录，保留长截图', () => {
    const pages = [page(shot(6), shot(5, 'gif')), page(shot(4), shot(3, 'longshot')), page(shot(3, 'longshot'), shot(2))];
    expect(collageCandidates(pages, 6).map((s) => s.id)).toEqual([4, 3, 2]);
    expect(collageCandidates(pages, null).map((s) => s.id)).toEqual([6, 4, 3, 2]);
  });

  it('按点选顺序保留跨搜索的图片，取消重选时排到最后', () => {
    const picked = [shot(4), shot(8), shot(2), shot(8), shot(8)].reduce<Shot[]>(toggleCollagePick, []);
    expect(picked.map((s) => s.id)).toEqual([4, 2, 8]);
  });

  it('已含当前图，最多再选九张，满额时仍能取消或更换', () => {
    const nine = Array.from({ length: 9 }, (_, i) => shot(i + 1));
    expect(toggleCollagePick(nine, shot(10))).toBe(nine);
    const changed = toggleCollagePick(toggleCollagePick(nine, shot(6)), shot(10));
    expect(changed.map((s) => s.id)).toEqual([1, 2, 3, 4, 5, 7, 8, 9, 10]);
  });
});
