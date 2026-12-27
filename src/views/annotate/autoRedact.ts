// 自动打码（截图遮罩、图片编辑窗口共用）：识字 → 找敏感内容 → 在对应位置盖上打码块。入口在「马赛克」的二级菜单里。
//
// 加出来的就是普通的框选打码（和手动画的同一种），一次加的算一步撤销，每块都能单独选中、拖动、删掉。
// 识字要一两秒：同一时间只跑一个，再点一下按钮取消。识字本身停不下来（后端引擎在跑），取消只是不要它的结果了。

import { useEffect, useMemo, useState, useSyncExternalStore } from 'react';

import i18n from '@/i18n';
import type { OcrTextBlock, SessionInfo } from '@/lib/types';
import { notify } from '@/ui/overlays';
import type { Rect } from '@/views/capture/geometry';
import type { MultiFrames } from '@/views/capture/multiFrames';

import { chatLayoutSoon, chatMasks, coveredBy, type ChatLayout } from './chatRedact';
import type { AnnotationEngine } from './engine';
import { newId, type Annotation, type ToolOptions } from './model';
import type { PixelSource } from './pixels';
import { redactKindsOf, redactRegions } from './redact';
import { CHAT_KINDS } from './redactProfiles';

/**
 * 在选区稳定后再提示；点得更快时立即算同一份结果。不保留上一个选区的像素或提示。
 * `scale` 是这张图自己的倍率（头像、行距多大按它算），不是窗口所在那块屏的；不知道就给 null
 */
export function useChatRedact(
  pixels: PixelSource | null,
  kinds: readonly string[] | undefined,
  scale: number | null,
  session?: SessionInfo | null,
  selection?: Rect,
  multi?: MultiFrames | null,
) {
  const enabled = redactKindsOf(kinds).some((kind) => CHAT_KINDS.includes(kind));
  const scan = useMemo(() => {
    if (!pixels || !enabled) return null;
    const frames = multi?.frames.map((f) => f.rect) ?? [selection ?? { x: 0, y: 0, width: pixels.width, height: pixels.height }];
    let result: Promise<ChatLayout> | undefined;
    const read = () => (result ??= chatLayoutSoon(pixels, frames, scale, session ?? undefined));
    // 几万像素高的长图，要不要提示看前几段就够了，点了按钮再从头到尾找
    const tall = frames.some((f) => f.height > f.width * 6);
    return { key: Symbol(), read, peek: () => (tall ? chatLayoutSoon(pixels, frames, scale, session ?? undefined, true) : read()) };
  }, [pixels, enabled, scale, session, selection, multi]);
  const [hint, setHint] = useState<symbol | null>(null);
  useEffect(() => {
    if (!scan) return;
    const timer = window.setTimeout(() => {
      // 算完时选区可能已经换了：记下的是哪一次的，对不上就不提示
      void scan.peek().then((layout) => {
        if (layout.hint) setHint(scan.key);
      });
    }, 180);
    return () => window.clearTimeout(timer);
  }, [scan]);
  return { hint: scan?.key === hint, read: scan?.read };
}

/** 识出来的矩形 → 打码标注，样子和颜色用工具条上现在选着的 */
export function redactAnnotations(
  blocks: OcrTextBlock[],
  kinds: readonly string[] | null | undefined,
  o: { clip: Rect | null; scale: number | null; mosaic: ToolOptions['mosaic']; chat?: ChatLayout; pixels?: PixelSource | null },
): Annotation[] {
  const enabled = redactKindsOf(kinds);
  const scale = o.scale ?? o.chat?.scale ?? 1;
  const patches = o.chat ? chatMasks(o.chat, blocks, scale, enabled) : [];
  const regions = redactRegions(blocks, enabled, { clip: o.clip, minPad: 2 * scale, pixels: o.pixels, bubbles: o.chat?.messages });
  const rects = [...patches, ...regions.map((r) => r.rect).filter((r) => !coveredBy(patches, r))];
  return rects.map((rect) => ({ kind: 'mosaicRect', id: newId(), rect, mode: o.mosaic.mode, color: o.mosaic.color }));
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

/** 快捷键和按钮走同一个同步检查。此时标注还没落图，不能导出或把原图送去识别。 */
export function blockDuringRedact(): boolean {
  if (!redactBusy()) return false;
  notify.info(i18n.t('redact.wait'));
  return true;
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
  fetch: (current: () => boolean) => Promise<OcrTextBlock[]>;
  chat?: () => ChatLayout | Promise<ChatLayout>;
  kinds: readonly string[] | null | undefined;
  clip: Rect | null;
  /** 图自己的倍率，不知道就给 null（见 useChatRedact） */
  scale: number | null;
  /** 识完字再问：识字要一两秒，这中间可能换了样子 */
  mosaic: () => ToolOptions['mosaic'];
  stillValid: () => boolean;
}): Promise<number | null> {
  if (running !== null) {
    cancelRedact();
    return null;
  }
  const enabled = redactKindsOf(p.kinds);
  if (enabled.length === 0) {
    notify.info(i18n.t('redact.noKinds'));
    return null;
  }
  const id = ++seq;
  running = id;
  changed();
  const mine = () => running === id;
  const current = () => mine() && p.stillValid();
  try {
    const chat = await p.chat?.();
    if (!current()) return null;
    // 只勾头像时无需等待识字引擎，也不受识字模型缺失或失败影响。
    const avatarOnly = enabled.length === 1 && enabled[0] === 'avatar';
    let blocks: OcrTextBlock[] = [];
    let partial = !!chat?.failed;
    try {
      if (!avatarOnly) blocks = await p.fetch(current);
    } catch (err) {
      // 识字引擎异常时仍可盖住已经找到的气泡，但不能暗示所有文字都盖好了。
      if (!chat || !chatMasks(chat, [], p.scale ?? chat.scale, enabled).length) throw err;
      partial = true;
    }
    if (!current()) return null;
    const list = redactAnnotations(blocks, enabled, { clip: p.clip, scale: p.scale, mosaic: p.mosaic(), chat, pixels: p.engine.backdrop.pixels });
    if (!list.length) {
      notify.info(i18n.t(avatarOnly || blocks.length ? 'redact.none' : 'redact.noText'));
      return 0;
    }
    if (p.engine.text) p.engine.commitText();
    p.engine.select(null);
    // 一次加的这一批算一步撤销
    p.engine.addAll(list);
    if (partial || (!avatarOnly && !blocks.length)) notify.info(i18n.t('redact.chatPartial'));
    else notify.success(i18n.t('redact.done', { count: list.length }));
    return list.length;
  } catch (err) {
    if (!current()) return null;
    notify.error(i18n.t('redact.failed', { reason: err instanceof Error ? err.message : String(err) }));
    return null;
  } finally {
    if (mine()) {
      running = null;
      changed();
    }
  }
}
