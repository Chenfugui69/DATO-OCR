// 编辑窗口缩放的纯计算。倍数一律是「设备像素 / 图像像素」：1 = 100%，图上一个像素正好是屏幕上一个像素。
// 从 50% 滚到 55% 和从 200% 滚到 220% 要一样的手感，所以累加都按 ln 算（和贴图的 pin_zoom.rs 一样）。

/** 图离画布上边、左右边多远 */
export const PAD = 24;
/** 离 100%、适应窗口这么近（ln）就当成正好：文字只有正好 100% 时才一个像素对一个像素。和贴图同一个数 */
const SNAP = 0.025;
const MAX = 16;
/** ⌘ + / ⌘ − 一档一档走 */
const STEPS = [0.05, 0.1, 0.17, 0.25, 0.33, 0.5, 0.67, 0.75, 1, 1.25, 1.5, 2, 3, 4, 6, 8, 12, 16];

/** 看得见的地方有多大（CSS 像素）；bottom：图下面让给工具条的 */
export interface Room {
  width: number;
  height: number;
  bottom: number;
  dpr: number;
}
export interface Size {
  width: number;
  height: number;
}
/** 'open' = 刚打开时的样子（不超过 100%，宽了缩到放得下，高的往下滚），'fit' = 适应窗口。这两个跟着窗口大小走，数字不跟 */
export type Zoom = 'open' | 'fit' | number;

export const openZoom = (img: Size, r: Room) => Math.min(1, (Math.max(200, r.width - PAD * 2) * r.dpr) / img.width);
/** 整张都看得见 */
export const wholeZoom = (img: Size, r: Room) => Math.min(openZoom(img, r), (Math.max(120, r.height - PAD - r.bottom) * r.dpr) / img.height);
/** 适应窗口：整张看得见。长图整张缩进来只剩一条、什么都看不清，还是按宽度 */
export function fitZoom(img: Size, r: Room): number {
  const open = openZoom(img, r);
  const whole = wholeZoom(img, r);
  return whole >= open * 0.4 ? whole : open;
}
export function zoomOf(z: Zoom, img: Size, r: Room): number {
  return z === 'open' ? openZoom(img, r) : z === 'fit' ? fitZoom(img, r) : z;
}
/** 最小 10%，短边在屏幕上至少留 48；但一定缩得到整张看得见，也一定回得到 100% */
export function zoomLimits(img: Size, r: Room): [number, number] {
  return [Math.min(1, wholeZoom(img, r), Math.max(0.1, (48 * r.dpr) / Math.min(img.width, img.height))), MAX];
}
export const clampZoom = (z: number, [lo, hi]: [number, number]) => Math.max(lo, Math.min(hi, z));
/** 滚着缩放时落到哪：靠近 100%、适应窗口就贴上去。`raw` 自己不贴，不然每帧一点点的增量永远挣不开 */
export function snapZoom(raw: number, fit: number): number {
  for (const at of [1, fit]) if (Math.abs(Math.log(raw / at)) < SNAP) return at;
  return raw;
}
export function stepZoom(z: number, dir: 1 | -1, limits: [number, number]): number {
  const next = dir > 0 ? STEPS.find((s) => s > z * 1.01) : [...STEPS].reverse().find((s) => s < z * 0.99);
  return clampZoom(next ?? (dir > 0 ? limits[1] : limits[0]), limits);
}
export type ZoomTarget = 'fit' | 'actual' | 'whole';
/** 点一下百分比（⌘0）去哪：先回适应窗口；已经是了就去 100%；这两个是一回事（长图）就看整张 */
export function nextTarget(z: number, img: Size, r: Room): ZoomTarget | null {
  const same = (a: number, b: number) => Math.abs(a / b - 1) < 0.005;
  const fit = fitZoom(img, r);
  if (!same(z, fit)) return 'fit';
  if (!same(fit, 1)) return 'actual';
  return same(wholeZoom(img, r), fit) ? null : 'whole';
}
