// 预设色板里的蓝和黄：标注、水印、录制的轨迹和点击、划词圆点共用。
// 蓝就是界面的主色（浅色那一档，画在图上的颜色不跟着主题变），色板和旁边的按钮才不会是两种蓝。

export const PRESET_BLUE = '#0B5CFF';
export const PRESET_YELLOW = '#FFCC00';

/** 以前几处各写各的，用户存下来的可能是这些 */
const OLD: Record<string, string> = {
  '#007AFF': PRESET_BLUE,
  '#0A84FF': PRESET_BLUE,
  '#1677FF': PRESET_BLUE,
  '#FFD60A': PRESET_YELLOW,
};

/** 存着的颜色对应色板上的哪一颗（旧值认成现在的那颗）。只用来标出选中的是谁，画的时候还是照存的画 */
export function presetOf(color: string): string {
  const c = color.toUpperCase();
  return OLD[c] ?? c;
}
