import type { EditorDoc } from '@/lib/types';

export interface EditorDocuments {
  image: EditorDoc | null;
  layout: EditorDoc | null;
}

// 标注引擎以文档对象为单位重置。放弃拼图时复用原对象，保留撤销历史和缩放位置。
export function switchDocument({ image }: EditorDocuments, next: EditorDoc | null): EditorDocuments {
  if (next?.collage) {
    return { image: image && next.previousId === image.id ? image : null, layout: next };
  }
  return { image: image && next?.id === image.id ? image : next, layout: null };
}
