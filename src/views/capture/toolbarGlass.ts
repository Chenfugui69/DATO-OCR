import { canvasToBlob, context2d, createCanvas } from '@/lib/canvas';

/**
 * 冻结画面在另一个原生窗口，backdrop-filter 采不到。每次截图只做一张小图，
 * 拖动时按工具条坐标平移背景。先缩小再模糊，避开整张 4K 图的滤镜开销。
 */
export async function glassOf(bmp: ImageBitmap): Promise<string> {
  const w = Math.max(1, Math.round(bmp.width / 8));
  const h = Math.max(1, Math.round(bmp.height / 8));
  const pad = 8;
  const sample = createCanvas(w + 2 * pad, h + 2 * pad);
  const src = context2d(sample);
  const canvas = createCanvas(w, h);
  const ctx = context2d(canvas);
  if (!src || !ctx) throw new Error('no 2d context');

  // 只把边缘一列/行延展到滤镜外沿。直接放大整张图会让屏幕两头的取样错位几十像素。
  src.drawImage(bmp, pad, pad, w, h);
  src.drawImage(sample, pad, pad, 1, h, 0, pad, pad, h);
  src.drawImage(sample, pad + w - 1, pad, 1, h, pad + w, pad, pad, h);
  src.drawImage(sample, 0, pad, sample.width, 1, 0, 0, sample.width, pad);
  src.drawImage(sample, 0, pad + h - 1, sample.width, 1, 0, pad + h, sample.width, pad);
  ctx.filter = 'blur(2.5px) saturate(1.6)';
  ctx.drawImage(sample, -pad, -pad);
  return URL.createObjectURL(await canvasToBlob(canvas));
}
