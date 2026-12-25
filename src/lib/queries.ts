// 数据库数据走 TanStack Query（规格 01 §4.2：服务端状态不放 Zustand）。

import { keepPreviousData, useInfiniteQuery, useQueryClient, type InfiniteData, type QueryClient } from '@tanstack/react-query';
import { useRef } from 'react';

import { useEvent } from './events';
import { clipboard, library, ocr } from './ipc';
import type { ClipPage, ClipQuery, ShotQuery } from './types';

export function useClipItems(query: Omit<ClipQuery, 'cursor' | 'limit'>, limit = 50) {
  return useInfiniteQuery({
    queryKey: ['clips', query],
    queryFn: ({ pageParam }) => clipboard.query({ ...query, cursor: pageParam, limit }),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor,
    // 换筛选 / 搜索词时新结果到之前先留着上一次的，不然中间有一帧是空列表，卡片闪一下
    placeholderData: keepPreviousData,
  });
}

export function useShots(query: Omit<ShotQuery, 'cursor' | 'limit'>, limit = 60) {
  return useInfiniteQuery({
    queryKey: ['shots', query],
    queryFn: ({ pageParam }) => library.query({ ...query, cursor: pageParam, limit }),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor,
    // 同上：换筛选、边打字边搜时整页图不会先没了再出来
    placeholderData: keepPreviousData,
  });
}

export function useOcrHistory(keyword: string, limit = 40) {
  return useInfiniteQuery({
    queryKey: ['ocr-history', keyword],
    queryFn: ({ pageParam }) => ocr.history({ keyword, offset: pageParam, limit }),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, p) => n + p.items.length, 0);
      return loaded < last.total ? loaded : undefined;
    },
    placeholderData: keepPreviousData,
  });
}

/**
 * 剪贴板列表只留第一页再重拉。无限查询失效时会把已经加载的 N 页按顺序全部重查一遍，
 * 常驻的面板滚过几次就是几十页；面板每次弹出都回到最前面，后面的页滚到了再拉
 */
export function refetchClipsFirstPage(qc: QueryClient) {
  qc.setQueriesData<InfiniteData<ClipPage, string | null>>({ queryKey: ['clips'] }, (d) =>
    d && d.pages.length > 1 ? { pages: d.pages.slice(0, 1), pageParams: d.pageParams.slice(0, 1) } : d,
  );
  return qc.invalidateQueries({ queryKey: ['clips'] });
}

/**
 * 数据变化事件 → 让对应查询失效重拉。
 * `clipsLive`：剪贴板列表这会儿有没有人看（常驻的面板藏着时给 false）。没人看时只标记过期、不立即重查，
 * 等显示出来时再拉（面板弹出时自己调 `refetchClipsFirstPage`）。
 */
export function useLiveInvalidation(clipsLive?: () => boolean) {
  const qc = useQueryClient();
  const liveRef = useRef(clipsLive);
  liveRef.current = clipsLive;
  useEvent('clipboard-changed', () => {
    const live = liveRef.current?.() ?? true;
    void qc.invalidateQueries({ queryKey: ['clips'], refetchType: live ? 'active' : 'none' });
    void qc.invalidateQueries({ queryKey: ['clip-stats'] });
    void qc.invalidateQueries({ queryKey: ['clip-groups'] });
  });
  useEvent('library-changed', () => void qc.invalidateQueries({ queryKey: ['shots'] }));
  useEvent('ocr-history-changed', () => void qc.invalidateQueries({ queryKey: ['ocr-history'] }));
}
