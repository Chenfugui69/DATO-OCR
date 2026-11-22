// 自动打码（截图遮罩、图片编辑窗口共用）：识字 → 找敏感内容 → 在对应位置加矩形马赛克。
//
// 加出来的就是普通的矩形马赛克标注（和手动画的同一种），一次加的算一步撤销，每块都能单独选中、拖动、删掉。
// 识字要一两秒：同一时间只跑一个，再点一下按钮取消。识字本身停不下来（后端引擎在跑），取消只是不要它的结果了。

import { useSyncExternalStore } from 'react';

import i18n from '@/i18n';
import type { OcrTextBlock } from '@/lib/types';
import { notify } from '@/ui/overlays';
import type { Rect } from '@/views/capture/geometry';

import type { AnnotationEngine } from './engine';
import { newId, type Annotation, type ToolOptions } from './model';
import { redactKindsOf, redactRegions } from './redact';
import { mosaicCell } from './render';

/** 识出来的矩形 → 马赛克标注。格子按字高放大：小格子盖不住大字，字还能认出来 */
export function redactAnnotations(
  blocks: OcrTextBlock[],
  kinds: readonly string[] | null | undefined,
  o: { clip: Rect | null; scale: number; mosaic: ToolOptions['mosaic']; blurReady: boolean },
): Annotation[] {
  const regions = redactRegions(blocks, redactKindsOf(kinds), { clip: o.clip, minPad: 2 * o.scale });
  const base = mosaicCell(o.mosaic.brushSize * o.scale);
  return regions.map((r) => ({
    kind: 'mosaicRect',
    id: newId(),
    rect: r.rect,
    cell: Math.max(base, Math.round(r.rect.height / 3)),
    // 模糊要等整张位图到位；还没到就先用像素化（之后在二级工具条上能改成模糊）
    mode: o.mosaic.mode === 'blur' && !o.blurReady ? 'pixelate' : o.mosaic.mode,
  }));
}

let running: number | null = null;
let seq = 0;
const listeners = new Set<() => void>();
const changed = () => listeners.forEach((fn) => fn());
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};

/** 正在识字找敏感内容 */
export function redactBusy(): boolean {
  return running !== null;
}

/** 工具条上按钮的转圈状态跟着它 */
export function useRedactBusy(): boolean {
  return useSyncExternalStore(subscribe, redactBusy);
}

/** 取消正在进行的那次（按钮再点一下、截图结束 / 换图时 silent） */
export function cancelRedact(silent = false) {
  if (running === null) return;
  running = null;
  changed();
  if (!silent) notify.info(i18n.t('redact.cancelled'));
}

/**
 * 跑一次自动打码。`fetch` 去识字；`stillValid` 结果回来时再确认一下截图 / 图片还是原来那张。
 * 返回加了几块（取消、出错返回 null）
 */
export async function runRedact(p: {
  engine: AnnotationEngine;
  fetch: () => Promise<OcrTextBlock[]>;
  kinds: readonly string[] | null | undefined;
  clip: Rect | null;
  scale: number;
  mosaic: ToolOptions['mosaic'];
  blurReady: () => boolean;
  stillValid: () => boolean;
}): Promise<number | null> {
  if (running !== null) {
    cancelRedact();
    return null;
  }
  if (redactKindsOf(p.kinds).length === 0) {
    notify.info(i18n.t('redact.noKinds'));
    return null;
  }
  const id = ++seq;
  running = id;
  changed();
  const mine = () => running === id;
  try {
    const blocks = await p.fetch();
    if (!mine() || !p.stillValid()) return null;
    const list = redactAnnotations(blocks, p.kinds, { clip: p.clip, scale: p.scale, mosaic: p.mosaic, blurReady: p.blurReady() });
    if (!list.length) {
      notify.info(i18n.t(blocks.length ? 'redact.none' : 'redact.noText'));
      return 0;
    }
    if (p.engine.text) p.engine.commitText();
    p.engine.select(null);
    // 一次加的这一批算一步撤销
    p.engine.addAll(list);
    notify.success(i18n.t('redact.done', { count: list.length }));
    return list.length;
  } catch (err) {
    if (!mine()) return null;
    notify.error(i18n.t('redact.failed', { reason: err instanceof Error ? err.message : String(err) }));
    return null;
  } finally {
    if (mine()) {
      running = null;
      changed();
    }
  }
}
