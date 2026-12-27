// 按住 Shift 的悬浮预览（PeekView）和大预览窗口（PreviewView）共用：拿要看的那条记录、那张图。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useEffect, useState } from 'react';

import { useEvent } from '@/lib/events';
import { clipboard } from '@/lib/ipc';
import { assetUrl } from '@/lib/platform';
import type { ClipDetail } from '@/lib/types';

import { isFilePicture } from './filePicture';

/**
 * 正在看的那条记录。两个窗口都是藏起来复用的，记录留着缓存；剪贴板一变就得重新拿：同一个临时路径又复制了一张图时，
 * 后端换上新的预览、旧文件已经删了，还拿着旧地址画出来是裂图。
 */
export function useViewedClip(id: number | null, load: (id: number) => Promise<ClipDetail>) {
  const qc = useQueryClient();
  useEvent('clipboard-changed', () => {
    // 没在看的直接扔掉：只标成过期的话，下次看到它会先画一眼旧的
    qc.removeQueries({ queryKey: ['clip-viewed'], type: 'inactive' });
    void qc.invalidateQueries({ queryKey: ['clip-viewed'] });
  });
  return useQuery({ queryKey: ['clip-viewed', id], queryFn: () => load(id!), enabled: id !== null, staleTime: 30_000 });
}

/** 停在一张上这么久才去要它的大图（毫秒） */
const REST_MS = 150;

/** 解码好、可以画的大图 */
interface Ready {
  blob: Blob;
  url: string;
}

/** 给大图一个地址，解码好了才交给 `show`，不然换上去时中间会空一下。返回收尾：不再画它，地址作废 */
export function showDecoded(blob: Blob, show: (ready: Ready | null) => void): () => void {
  const url = URL.createObjectURL(blob);
  const img = new Image();
  let alive = true;
  img.src = url;
  img.decode().then(
    () => alive && show({ blob, url }),
    () => undefined,
  );
  return () => {
    alive = false;
    // 不清掉的话，再看同一张时会先画一下这个已经作废的地址（Windows 上图会空一下）
    show(null);
    URL.revokeObjectURL(url);
  };
}

/**
 * 看大图时画哪张。`standIn`：画的是缩小过的一份，不是原图。
 *
 * 图片记录有原图。图片文件只存了卡片上那张小的（短边 400），铺满大预览窗口是糊的：先拿它垫着，后端从原文件缩好一张
 * 够清楚的再换上；原文件不在了、不能读、本来就小的，一直用小的。GIF 存的就是原样，不用换。
 */
export function useViewedPicture(d: ClipDetail | undefined): { src: string | undefined; standIn: boolean } {
  const picture = !!d && isFilePicture(d);
  const standIn = picture && !/\.gif$/i.test(d.thumbPath!);
  // 按住 Shift 从一排照片上扫过去：停下来的那张才去要，路过的不要
  const [rested, setRested] = useState<string | null>(null);
  const current = standIn ? d.thumbPath : null;
  useEffect(() => {
    const timer = window.setTimeout(() => setRested(current), REST_MS);
    return () => window.clearTimeout(timer);
  }, [current]);
  const large = useQuery({
    // 预览每次换都是新文件名，拿它就认得出是不是同一张
    queryKey: ['clip-large', d?.id, d?.thumbPath],
    queryFn: () => clipboard.largePreview(d!.id),
    enabled: standIn && rested === current,
    staleTime: Infinity,
    gcTime: 60_000,
    retry: false,
  });
  const blob = standIn ? large.data : null;
  const [ready, setReady] = useState<Ready | null>(null);
  useEffect(() => (blob ? showDecoded(blob, setReady) : undefined), [blob]);
  const small = d?.type === 'image' ? d.filePath : picture ? d.thumbPath : null;
  return { src: blob && ready?.blob === blob ? ready.url : assetUrl(small), standIn };
}
