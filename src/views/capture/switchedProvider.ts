// 截图翻译：设置里指定的翻译源没翻出来时，后端会按顺序换别的源（总得翻出来）。换了谁要当场说清楚，
// 不然用户以为还是自己选的那家翻的，原文交给了谁也不知道。

import type { ProviderInfo } from '@/lib/types';

/** 换过源的话返回两边的名字（`wanted` 是 null：指定的那个已经从列表里删掉了，说不出名字）；没换返回 null */
export function switchedProvider(wanted: string | undefined, used: string, providers: Pick<ProviderInfo, 'id' | 'name'>[]): { wanted: string | null; used: string } | null {
  if (!wanted || wanted === 'auto' || !used || used === wanted) return null;
  const name = (id: string) => providers.find((p) => p.id === id)?.name;
  return { wanted: name(wanted) ?? null, used: name(used) ?? used };
}
