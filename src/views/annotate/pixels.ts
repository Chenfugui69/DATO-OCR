// 原始像素源：放大镜、取色、打码看颜色都直接读原始像素，不经过任何已叠加标注的画布。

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
  /**
   * 一整块像素（不能超出图），一个像素一个 32 位数：0xffBBGGRR。透明的地方按白底算。打码的「模糊」认版面用。
   * `step`：横竖各隔几个取一个（缩得很小看长图时用），宽高是除下来往上凑整。`stepY`：竖着隔得不一样时另给，
   * 一次取稀稀的几十行——WebKit 上从位图读一次要半毫秒，一行行读太慢
   */
  pixels(rect: Rect, step?: number, stepY?: number): Uint32Array;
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

  const source = makeSource(width, height, (x, y) => {
    const o = offsetOf(x, y);
    return [data[o + 2] ?? 0, data[o + 1] ?? 0, data[o] ?? 0];
  });
  // 一次几十万个像素，一个个调上面的 read 太慢
  source.pixels = (r, step = 1, stepY = step) => {
    const out = new Uint32Array(Math.ceil(r.width / step) * Math.ceil(r.height / stepY));
    for (let y = 0, i = 0; y < r.height; y += stepY) {
      for (let x = 0, o = offsetOf(r.x, r.y + y); x < r.width; x += step, i += 1, o += bytes * step) out[i] = data[o + 2]! | (data[o + 1]! << 8) | (data[o]! << 16) | (255 << 24);
    }
    return out;
  };
  return source;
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
  /**
   * 从位图上取点用的画布要不要打"常要读回"的标记。WebKit 上位图在显卡里，画到有标记的画布会先把整张搬回内存（5K 图一次 6ms，
   * 六十几块就是 400ms；不要标记总共 1ms）。可是一边超过 16384 的图显卡放不下，本来就在内存里，没有标记反而每画一下都把整张
   * 送过去一遍：1080×32000 的长图取四十块要 1 秒，有标记 1ms。Chromium 上位图都在内存里，要标记最快（0.2ms，不要 7ms）
   */
  const readBack = !isMac || Math.max(bitmap.width, bitmap.height) > 16384;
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
    const c = context2d(board, { willReadFrequently: readBack });
    if (!c) return new Uint8ClampedArray(rows * n * 4).fill(255);
    // 透明的地方按白底算：编辑窗口里图就垫在白底上
    c.fillStyle = '#fff';
    c.fillRect(0, 0, n, rows);
    // 关掉平滑 = 每个目标像素只取原图上一个点
    c.imageSmoothingEnabled = false;
    rects.forEach((r, i) => c.drawImage(bitmap, r.x, r.y, r.width, r.height, 0, i * n, n, n));
    return c.getImageData(0, 0, n, rows).data;
  };
  source.pixels = (r, step = 1, stepY = step) => {
    const w = Math.ceil(r.width / step);
    const h = Math.ceil(r.height / stepY);
    // 用完就扔：反复用一块大的，几兆一直占着
    const c = context2d(createCanvas(w, h), { willReadFrequently: readBack });
    if (!c) return new Uint32Array(w * h).fill(0xffffffff);
    c.fillStyle = '#fff';
    c.fillRect(0, 0, w, h);
    c.imageSmoothingEnabled = false;
    c.drawImage(bitmap, r.x, r.y, r.width, r.height, 0, 0, r.width / step, r.height / stepY);
    return new Uint32Array(c.getImageData(0, 0, w, h).data.buffer);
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
    pixels(r, step = 1, stepY = step) {
      const out = new Uint32Array(Math.ceil(r.width / step) * Math.ceil(r.height / stepY));
      for (let y = 0, i = 0; y < r.height; y += stepY) {
        for (let x = 0; x < r.width; x += step, i += 1) {
          const p = read(r.x + x, r.y + y);
          out[i] = p[0] | (p[1] << 8) | (p[2] << 16) | (255 << 24);
        }
      }
      return out;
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
