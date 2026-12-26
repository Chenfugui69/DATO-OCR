import { useQuery } from '@tanstack/react-query';
import { useState, type ReactNode } from 'react';

import { clipboard } from '@/lib/ipc';
import { assetUrl } from '@/lib/platform';
import type { ClipItem } from '@/lib/types';

type ThumbnailItem = Pick<ClipItem, 'id' | 'lastUsedAt' | 'thumbPath'>;

/** 可见卡片优先显示缓存。多个视图共用请求，已失效的临时文件不反复重试。 */
export function FileThumbnail({ item, fallback }: { item: ThumbnailItem; fallback?: ReactNode }) {
  const [broken, setBroken] = useState<string | null>(null);
  const cacheMissing = !!item.thumbPath && broken === item.thumbPath;
  const q = useQuery({
    queryKey: ['clip-file-preview', item.id, item.lastUsedAt, item.thumbPath],
    queryFn: async () => {
      const path = await clipboard.filePreview(item.id);
      // 客户端可能先发布文件路径，再写完图片。只对刚复制的记录延迟重试一次。
      if (path || Date.now() - item.lastUsedAt > 3000) return path;
      await new Promise((resolve) => setTimeout(resolve, 500));
      return clipboard.filePreview(item.id);
    },
    enabled: !item.thumbPath || cacheMissing,
    staleTime: Infinity,
    retry: false,
  });
  const rel = cacheMissing ? q.data : (item.thumbPath ?? q.data);
  return rel && broken !== rel ? (
    <img src={assetUrl(rel)} alt="" loading="lazy" decoding="async" draggable={false} onError={() => setBroken(rel)} />
  ) : fallback;
}
