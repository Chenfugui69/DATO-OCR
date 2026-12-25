// 原始像素源：放大镜、取色、打码看四周的颜色都直接读原始像素，不经过任何已叠加标注的画布。

import { context2d, createCanvas, type AnyCanvas } from '@/lib/canvas';
import { isMac } from '@/lib/platform';
import type { Rect } from '@/views/capture/geometry';

export interface PixelSource {
  width: number;
  height: number;
  /** 越界返回 null */
  get(x: number, y: number): [number, number, number] | null;
  /**
   * 每一小块里均匀地取 n×n 个点，RGBA，一块接一块（打码看外面一圈的颜色用）。**只取点，不许平滑缩放**：
   * 平滑会把旁边的像素也带进来，挨着打码块的就带上了底下的内容（见 veil.ts 开头）。图外面的点给白的
   */
  samplePatches(rects: readonly Rect[], n: number): Uint8ClampedArray;
}

/** 解析我们自己编码的 24bpp 自下而上 BMP（`imaging::encode_bmp24`）。 */
export function bmpSource(buffer: ArrayBuffer): PixelSource | null {
  const view = new DataView(buffer);
  if (view.byteLength < 54 || view.getUint8(0) !== 0x42 || view.getUint8(1) !== 0x4d) return null;
  const dataOffset = view.getUint32(10, true);
  const width = view.getInt32(18, true);
  const rawHeight = view.getInt32(22, true);
  const bpp = view.getUint16(28, true);
  if (bpp !== 24 && bpp !== 32) return null;
  const height = Math.abs(rawHeight);
  const topDown = rawHeight < 0;
  const bytes = bpp / 8;
  const stride = (width * bytes + 3) & ~3;
  const data = new Uint8Array(buffer);
  const offsetOf = (x: number, y: number) => dataOffset + (topDown ? y : height - 1 - y) * stride + x * bytes;

  return makeSource(width, height, (x, y) => {
    const o = offsetOf(x, y);
    return [data[o + 2] ?? 0, data[o + 1] ?? 0, data[o] ?? 0];
  });
}

/** 任意 RGBA 像素数组（编辑器里的图片解码后）。 */
export function rgbaSource(width: number, height: number, data: Uint8ClampedArray): PixelSource {
  return makeSource(width, height, (x, y) => {
    const o = (y * width + x) * 4;
    return [data[o] ?? 0, data[o + 1] ?? 0, data[o + 2] ?? 0];
  });
}

/**
 * 基于位图的像素源，按 256×256 分块懒读取。编辑器里的长图（1080×32000）整张
 * getImageData 要 138MB，分块读只碰到真要看颜色的地方。
 */
export function bitmapSource(bitmap: ImageBitmap): PixelSource {
  const TILE = 256;
  const tiles = new Map<string, ImageData>();
  const ctx = context2d(createCanvas(TILE, TILE), { willReadFrequently: true });
  const tileOf = (tx: number, ty: number): ImageData | null => {
    const key = `${tx},${ty}`;
    let tile = tiles.get(key);
    if (!tile && ctx) {
      ctx.clearRect(0, 0, TILE, TILE);
      ctx.drawImage(bitmap, tx * TILE, ty * TILE, TILE, TILE, 0, 0, TILE, TILE);
      tile = ctx.getImageData(0, 0, TILE, TILE);
      tiles.set(key, tile);
    }
    return tile ?? null;
  };
  const source = makeSource(bitmap.width, bitmap.height, (x, y) => {
    const tile = tileOf(Math.floor(x / TILE), Math.floor(y / TILE));
    if (!tile) return [0, 0, 0];
    const o = ((y % TILE) * TILE + (x % TILE)) * 4;
    return [tile.data[o] ?? 0, tile.data[o + 1] ?? 0, tile.data[o + 2] ?? 0];
  });
  // 几十小块拼在一张小画布上，只读回来一次：每块各读一次的话光等显卡就要几十毫秒
  let board: AnyCanvas | null = null;
  source.samplePatches = (rects, n) => {
    const rows = Math.max(1, rects.length * n);
    board ??= createCanvas(n, rows);
    // 改宽高会清空画布、把设置都复位
    board.width = n;
    board.height = rows;
    // WebKit 上位图在显卡里，画到"常要读回"的画布会先把整张搬回内存（5K 图一次 6ms，六十几块就是 400ms；不要这个
    // 标记总共 1ms）；Chromium 反过来，位图在内存里，直接在内存里取点最快（0.2ms，不要标记 7ms）
    const c = context2d(board, { willReadFrequently: !isMac });
    if (!c) return new Uint8ClampedArray(rows * n * 4).fill(255);
    // 透明的地方按白底算：编辑窗口里图就垫在白底上
    c.fillStyle = '#fff';
    c.fillRect(0, 0, n, rows);
    // 关掉平滑 = 每个目标像素只取原图上一个点
    c.imageSmoothingEnabled = false;
    rects.forEach((r, i) => c.drawImage(bitmap, r.x, r.y, r.width, r.height, 0, i * n, n, n));
    return c.getImageData(0, 0, n, rows).data;
  };
  return source;
}

function makeSource(width: number, height: number, read: (x: number, y: number) => [number, number, number]): PixelSource {
  return {
    width,
    height,
    get(x, y) {
      if (x < 0 || y < 0 || x >= width || y >= height) return null;
      return read(Math.floor(x), Math.floor(y));
    },
    samplePatches(rects, n) {
      const out = new Uint8ClampedArray(rects.length * n * n * 4).fill(255);
      let o = 0;
      for (const r of rects) {
        for (let v = 0; v < n; v += 1) {
          const y = Math.floor(r.y + ((v + 0.5) * r.height) / n);
          for (let u = 0; u < n; u += 1, o += 4) {
            const x = Math.floor(r.x + ((u + 0.5) * r.width) / n);
            if (x < 0 || y < 0 || x >= width || y >= height) continue;
            const p = read(x, y);
            out[o] = p[0];
            out[o + 1] = p[1];
            out[o + 2] = p[2];
          }
        }
      }
      return out;
    },
  };
}
