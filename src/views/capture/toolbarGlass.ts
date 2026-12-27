import { canvasToBlob, context2d, createCanvas } from '@/lib/canvas';

/** 小图里一格是几个逻辑像素 */
const CELL = 8;
/** 模糊半径（逻辑像素）和提饱和：和设置预览、编辑窗口的 `blur(16px) saturate(160%)` 同一个数（annotate.css） */
const BLUR = 16;
const SATURATE = 1.6;

/**
 * 冻结画面在另一个原生窗口，backdrop-filter 采不到。每次截图只做一张小图，
 * 拖动时按工具条坐标平移背景。先缩小再模糊，避开整张 4K 图的滤镜开销。
 *
 * 按逻辑像素取样（`scale` 是这块屏的缩放）：以前按实际像素，Retina 屏只有普通屏一半糊，和设置里的预览对不上。
 */
export async function glassOf(bmp: ImageBitmap, scale: number): Promise<string> {
  const step = CELL * Math.max(1, scale);
  const w = Math.max(1, Math.round(bmp.width / step));
  const h = Math.max(1, Math.round(bmp.height / step));
  const small = createCanvas(w, h);
  const ctx = context2d(small, { willReadFrequently: true });
  // WebKit 把背景图放大时插值很粗，明暗交界处看得出台阶。先在画布上平滑地放大一倍，剩下的差距就看不出来了
  const canvas = createCanvas(w * 2, h * 2);
  const out = context2d(canvas);
  if (!ctx || !out) throw new Error('no 2d context');

  ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(bmp, 0, 0, w, h);
  const image = ctx.getImageData(0, 0, w, h);
  frost(image.data, w, h, BLUR / CELL, SATURATE);
  ctx.putImageData(image, 0, 0);

  out.imageSmoothingQuality = 'high';
  out.drawImage(small, 0, 0, w * 2, h * 2);
  return URL.createObjectURL(await canvasToBlob(canvas));
}

/**
 * 高斯模糊加提饱和，直接改传进来的像素。`sigma` 的单位是格。
 * 不用画布的 ctx.filter：WebKit 没有它，赋值不报错也不起作用，macOS 上底下就成了一格格的马赛克；
 * 两个平台都自己算，看起来才一样。
 */
export function frost(data: Uint8ClampedArray, w: number, h: number, sigma: number, saturate: number) {
  const reach = Math.ceil(sigma * 3);
  const kernel = Float32Array.from({ length: reach * 2 + 1 }, (_, i) => Math.exp(-((i - reach) ** 2) / (2 * sigma * sigma)));
  const total = kernel.reduce((sum, k) => sum + k, 0);
  // 中间结果用小数存：两遍都取整的话，大片渐变上会出一道道的色阶
  const rgb = new Float32Array(w * h * 3);
  for (let i = 0; i < w * h; i++) for (let c = 0; c < 3; c++) rgb[i * 3 + c] = data[i * 4 + c]! / total ** 2;
  // 每一遍都顺手转置：横着糊完，竖的那一遍还是同一段代码，出来正好转回原样
  const out = blurRows(blurRows(rgb, w, h, kernel), h, w, kernel);
  for (let i = 0; i < w * h; i++) {
    const r = out[i * 3]!;
    const g = out[i * 3 + 1]!;
    const b = out[i * 3 + 2]!;
    // 和 CSS 的 saturate() 同一个算法
    const gray = 0.213 * r + 0.715 * g + 0.072 * b;
    data[i * 4] = gray + (r - gray) * saturate;
    data[i * 4 + 1] = gray + (g - gray) * saturate;
    data[i * 4 + 2] = gray + (b - gray) * saturate;
  }
}

function blurRows(src: Float32Array, w: number, h: number, kernel: Float32Array): Float32Array {
  const reach = (kernel.length - 1) / 2;
  const dst = new Float32Array(src.length);
  const line = new Float32Array((w + reach * 2) * 3);
  for (let y = 0; y < h; y++) {
    // 伸到图外面的取边上那一格，四边才不会发灰、发黑
    for (let x = -reach; x < w + reach; x++) {
      const from = (y * w + Math.min(w - 1, Math.max(0, x))) * 3;
      const to = (x + reach) * 3;
      line[to] = src[from]!;
      line[to + 1] = src[from + 1]!;
      line[to + 2] = src[from + 2]!;
    }
    for (let x = 0; x < w; x++) {
      let r = 0;
      let g = 0;
      let b = 0;
      for (let k = 0, i = x * 3; k < kernel.length; k++, i += 3) {
        const weight = kernel[k]!;
        r += line[i]! * weight;
        g += line[i + 1]! * weight;
        b += line[i + 2]! * weight;
      }
      const o = (x * h + y) * 3;
      dst[o] = r;
      dst[o + 1] = g;
      dst[o + 2] = b;
    }
  }
  return dst;
}
