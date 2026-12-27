import { describe, expect, it } from 'vitest';
import type { EditorDoc } from '@/lib/types';
import { switchDocument } from './editorDocuments';

const image: EditorDoc = { id: 'a', imageId: 'base', screenshotId: 5, width: 80, height: 50, scale: 2 };
const layout: EditorDoc = {
  ...image, id: 'b', imageId: 'parts', screenshotId: null, previousId: image.id,
  collage: { pieces: [], fill: [0, 0, 0, 0], padding: 0 },
};

describe('编辑器和拼图间的切换', () => {
  const opened = switchDocument({ image, layout: null }, layout);

  it('取消时沿用已有文档对象，保留标注、缩放和撤销历史', () => {
    expect(opened.image).toBe(image);
    const back = switchDocument(opened, { ...image });
    expect(back.image).toBe(image);
    expect(back.layout).toBeNull();
  });

  it('排版时页面重新加载过：没有原来的对象可用，返回时照后端给的打开', () => {
    const reloaded = switchDocument({ image: null, layout: null }, layout);
    expect(reloaded).toEqual({ image: null, layout });
    expect(switchDocument(reloaded, image)).toEqual({ image, layout: null });
  });

  it('合并、关闭或收到无关拼图时丢弃旧文档', () => {
    const merged = { ...image, id: 'merged', screenshotId: null };
    expect(switchDocument(opened, merged)).toEqual({ image: merged, layout: null });
    expect(switchDocument(opened, null)).toEqual({ image: null, layout: null });
    expect(switchDocument(opened, { ...layout, previousId: null }).image).toBeNull();
    expect(switchDocument(opened, { ...layout, previousId: 'other' }).image).toBeNull();
  });
});
