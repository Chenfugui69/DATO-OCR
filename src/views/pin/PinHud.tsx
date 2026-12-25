// 贴图左上角的读数：缩放到百分之几、不透明度多少。只在变化的时候出现，停下约一秒后自己消失。
//
// 放左上角：缩放时网页的画面比窗口晚一两帧，内容是按窗口左上角摆的，离这个角的距离不变，不会抖；
// 放别的角、放中间都会跟着抖。那个角在屏幕外面时，停下来之后放到露出来的那部分（`hudAt`）。
// 自己听 `pin-state`，缩放途中一秒 20 次的更新不用带着整个贴图页面重画。

import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import type { PinState } from '@/lib/types';

/** 最后一次变化后留多久 */
const HOLD_MS = 800;
/** 图这么窄就不显示了（盖住大半张图） */
const MIN_WIDTH = 64;
/** 窄于这个，不透明度只写数字 */
const FULL_TEXT_WIDTH = 132;

export function PinHud({ margin }: { margin: number }) {
  const { t } = useTranslation();
  const [text, setText] = useState('');
  const [on, setOn] = useState(false);
  /** 图的左上角在屏幕外面时放哪（Rust 算好的） */
  const [at, setAt] = useState<[number, number] | null>(null);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  useEvent('pin-state', (p: PinState) => {
    // 收起来了、要关了：马上让开
    if (p.collapsed || p.closing || (p.hud && p.width < MIN_WIDTH)) {
      window.clearTimeout(timer.current);
      setOn(false);
      return;
    }
    if (!p.hud) return;
    const n = Math.round((p.hud === 'zoom' ? p.zoom : p.opacity) * 100);
    setText(p.hud === 'zoom' || p.width < FULL_TEXT_WIDTH ? `${n}%` : t('pin.hudOpacity', { n }));
    setAt(p.hudAt);
    setOn(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setOn(false), HOLD_MS);
  });

  // 淡出的时候字还在
  return (
    <div className="pin-hud" data-on={on || undefined} style={{ left: (at?.[0] ?? margin) + 8, top: (at?.[1] ?? margin) + 8 }} aria-hidden={!on}>
      {text}
    </div>
  );
}
