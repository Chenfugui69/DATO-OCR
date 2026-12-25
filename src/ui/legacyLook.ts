// 剪贴板面板那几个窗口沿用改版前的样子（见 tokens.css 最后一节）。
// 尺寸和颜色靠令牌落回旧值；图标的线宽、大小是组件里传的，不走样式，只能在这里分一下。

import { windowLabel } from '@/lib/platform';

export const legacyLook = ['clipboard', 'preview', 'clip-peek', 'clip-ghost'].includes(windowLabel());
