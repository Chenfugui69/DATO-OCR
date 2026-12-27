import { useQuery } from '@tanstack/react-query';
import { useState, type ReactNode } from 'react';

import { clipboard } from '@/lib/ipc';
import { assetUrl } from '@/lib/platform';
import type { ClipItem } from '@/lib/types';

type ThumbnailItem = Pick<ClipItem, 'id' | 'lastUsedAt' | 'thumbPath'>;

/**
 * 图片文件卡片现在能显示的预览（数据目录里的相对路径），还没有、出不了是 null。没有时顺便向后端要一次；
 * 多个视图共用请求，已失效的临时文件不反复重试。图片打不开（缓存被清掉了）时调 `onBroken`，会重新要一份。
 * `wanted`：这条是不是图片文件（见 filePicture.ts），不是的不去要。
 */
export function useFilePicture(item: ThumbnailItem, wanted = true): { rel: string | null; onBroken: () => void } {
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
    enabled: wanted && (!item.thumbPath || cacheMissing),
    staleTime: Infinity,
    retry: false,
  });
  const rel = (cacheMissing ? null : item.thumbPath) ?? q.data ?? null;
  return { rel: wanted && rel !== broken ? rel : null, onBroken: () => setBroken(rel) };
}

/** 有预览就显示预览，没有显示 `fallback` */
export function FileThumbnail({ item, fallback }: { item: ThumbnailItem; fallback?: ReactNode }) {
  const { rel, onBroken } = useFilePicture(item);
  return rel ? <img src={assetUrl(rel)} alt="" loading="lazy" decoding="async" draggable={false} onError={onBroken} /> : fallback;
}
