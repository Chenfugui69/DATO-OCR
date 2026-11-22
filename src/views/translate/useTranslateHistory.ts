// 翻译记录的触发点（划词面板、输入翻译共用）：看到的结果什么时候存一条。
//
// - 划词：结果出来、停一小会儿就存（多源时最靠前的源可能晚到，等它一下，免得一次划词存两条）
// - 边打边译（输入翻译、划词面板里改原文）：只存停下来的那一次 —— 停顿较久、复制了结果、面板收起 / 失焦时存，
//   不然每敲一个字就是一条
// - 复制了结果：马上存这一条（用户明确要了它）
// 后端同一段原文 + 目标语言 + 翻译源只留一条，重复存只更新时间；设置里关了"保存翻译记录"时后端什么都不存。

import { useCallback, useEffect, useRef } from 'react';

import { translateHistory } from '@/lib/ipc';
import type { TranslateResult } from '@/lib/types';

import type { ResultListener } from './TranslateBox';

/** 划词：等最靠前的源出结果 */
const SETTLE_MS = 1200;
/** 打字：停这么久算"停下来了" */
const IDLE_MS = 2500;

type Pending = { source: string; result: TranslateResult; origin: 'selection' | 'input' };

/**
 * `origin`：这次是划词还是输入翻译；`typing`：原文正在被用户编辑（边打边译）。
 * 返回给 TranslateBox 的 `onResult`，和面板收起时调的 `flush`。
 */
export function useTranslateHistory(origin: 'selection' | 'input', typing: boolean) {
  const mode = useRef({ origin, typing });
  mode.current = { origin, typing };
  const pending = useRef<Pending | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const lastSaved = useRef('');

  const save = useCallback((p: Pending) => {
    const key = [p.source, p.result.to, p.result.provider, p.result.text].join('\u0001');
    if (key === lastSaved.current) return;
    lastSaved.current = key;
    void translateHistory
      .save({ source: p.source, result: p.result.text, from: p.result.from, to: p.result.to, provider: p.result.provider, origin: p.origin })
      .catch(() => undefined);
  }, []);

  const flush = useCallback(() => {
    window.clearTimeout(timer.current);
    const p = pending.current;
    pending.current = null;
    if (p) save(p);
  }, [save]);

  const onResult = useCallback<ResultListener>(
    (source, result, event) => {
      if (!source.trim() || !result.text.trim()) return;
      const { origin: o, typing: live } = mode.current;
      const next = { source, result, origin: o };
      if (event === 'copied') {
        // 复制的不一定是排第一的源：存它，等着的那条（同一段原文）不要了
        if (pending.current?.source !== source) flush();
        window.clearTimeout(timer.current);
        pending.current = null;
        save(next);
        return;
      }
      // 划词换了一段新的：上一段已经看到了，先存掉（打字时换原文是改字，不存中间稿）
      if (!live && pending.current && pending.current.source !== source) flush();
      pending.current = next;
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(flush, live ? IDLE_MS : SETTLE_MS);
    },
    [flush, save],
  );

  // 窗口失焦 / 藏起来（点了外面、按 Esc、切走）也算停下来了
  useEffect(() => {
    const onHidden = () => document.hidden && flush();
    window.addEventListener('blur', flush);
    document.addEventListener('visibilitychange', onHidden);
    return () => {
      window.removeEventListener('blur', flush);
      document.removeEventListener('visibilitychange', onHidden);
      flush();
    };
  }, [flush]);

  return { onResult, flush };
}
