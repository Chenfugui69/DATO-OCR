// 对话里用脚本放的几段动画（小块补位、看大图、输入框落到底部）共用的小东西。

import { currentVisuals } from '@/lib/theme';

/** 系统开着"减少动画"：脚本放的动画不经过样式表，要自己跳过 */
export const still = (): boolean =>
  (currentVisuals()?.reducedMotion ?? false) || window.matchMedia('(prefers-reduced-motion: reduce)').matches;

/** 和 tokens.css 的 --cn-ease-sheet 同一条曲线（WAAPI 读不了 CSS 变量） */
export const EASE_SHEET = 'cubic-bezier(0.32, 0.72, 0, 1)';
