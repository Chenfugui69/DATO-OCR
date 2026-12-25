// 对话里的图：能带几张、读进来时缩到多大、长图会分几段。
//
// 缩放和分段的规则和 Rust 那边（src-tauri/src/ai/images.rs 的 fit、segments）是同一套，要改一起改。
// 这里先缩一遍是为了少传：一张原图编成 base64 过一次 IPC 要好几十兆。

import { assetUrl, shotUrl, thumbUrl } from '@/lib/platform';
import type { ChatImage } from '@/lib/types';

/** 只发图没打字时，以前的版本把「（见附图）」当成用户打的字存了下来（各种界面语言的写法），显示时当没有 */
const SEE_IMAGE = new Set(['（见附图）', '（見附圖）', '(see the attached image)', '（添付画像を参照）', '(첨부 이미지 참고)']);
export const isSeeImage = (text: string): boolean => SEE_IMAGE.has(text.trim());

/** 一次提问最多带几张图 */
export const MAX_IMAGES = 8;

const LONG_RATIO = 3;
const SIDE = 2048;
const LONG_SHORT = 1400;
const SEG_MAX = 2000;
const OVERLAP = 80;
const MAX_SEGS = 8;
const LONG_MAX = MAX_SEGS * SEG_MAX - (MAX_SEGS - 1) * OVERLAP;

/** 是不是长图（长截图、横着的长条） */
export function isLong(w?: number, h?: number): boolean {
  return !!w && !!h && Math.max(w, h) > Math.min(w, h) * LONG_RATIO;
}

/** 读进来时缩到多大：普通图认长边，长图认短边（按长边缩的话宽度只剩一两百像素，字全糊了） */
export function fit(w: number, h: number): [number, number] {
  const long = Math.max(w, h, 1);
  const short = Math.max(Math.min(w, h), 1);
  const s = isLong(w, h) ? Math.min(LONG_SHORT / short, LONG_MAX / long) : SIDE / long;
  return s >= 1 ? [w, h] : [Math.max(1, Math.round(w * s)), Math.max(1, Math.round(h * s))];
}

/** 发给模型时会切成几段（给的是缩好之后的大小）；不切是 1 */
export function segmentCount(w?: number, h?: number): number {
  if (!w || !h) return 1;
  const long = Math.max(w, h);
  if (!isLong(w, h) || long <= SEG_MAX) return 1;
  const seg = Math.max(Math.min(SEG_MAX, Math.floor(Math.min(w, h) * 1.6)), Math.ceil((long + (MAX_SEGS - 1) * OVERLAP) / MAX_SEGS));
  return Math.max(2, Math.ceil((long - OVERLAP) / (seg - OVERLAP)));
}

export function imageUrl(img: ChatImage): string | undefined {
  return img.kind === 'store' ? shotUrl(img.id) : assetUrl(img.path);
}

/** 小方块预览的地址。磁盘上的图没有小图可取，用原图（存历史时已经缩过，不大） */
export function previewUrl(img: ChatImage, side: number): string | undefined {
  return img.kind === 'store' ? thumbUrl(img.id, side) : assetUrl(img.path);
}

const isImage = (f: File) => f.type.startsWith('image/');

/** 拖进来、粘贴的一堆文件里的图 */
export const pickImages = (files: Iterable<File>): File[] => [...files].filter(isImage);

/**
 * 粘贴时要收的图。从表格、文档软件里复制时，剪贴板上常常同时有文字和一张同样内容的图，这时用户要的是文字，
 * 返回空，让文字照常粘贴。从访达 / 资源管理器复制图片文件时，附带的文字就是文件名，那是图；
 * 在 Safari 里复制一张网页上的图，附带的文字是它的网址，也是图（表格里正好填着网址的那一格不算）。
 */
export function pastedImages(data: DataTransfer): File[] {
  const images = pickImages(data.files);
  if (images.length === 0) return [];
  const lines = data
    .getData('text/plain')
    .split(/\r\n|\r|\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  const names = new Set([...data.files].map((f) => f.name));
  const isFileName = (line: string) => names.has(line) || names.has(line.split(/[\\/]/).pop() ?? '');
  const onlyUrl = lines.length === 1 && /^(https?|file|blob|data):\S+$/i.test(lines[0]!) && !/<table/i.test(data.getData('text/html'));
  return onlyUrl || lines.every(isFileName) ? images : [];
}

const readAsDataUrl = (blob: Blob) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error ?? new Error('read failed'));
    reader.readAsDataURL(blob);
  });

/** 小图、带透明的用 PNG；再大就用 JPEG（照片编成 PNG 动辄十几兆） */
const PNG_PIXELS = 4_000_000;
/** PNG 原文件不超过这么大就原样送过去，不重编一遍 */
const RAW_BYTES = 12_000_000;

/** 把一个图片文件变成 data URL：让浏览器解码（webp、heic 这些后端不认的也行），太大的缩小。解不开时抛错。 */
export async function readImage(file: Blob): Promise<string> {
  const bitmap = await createImageBitmap(file);
  try {
    const [w, h] = fit(bitmap.width, bitmap.height);
    const png = file.type === 'image/png';
    if (png && w === bitmap.width && h === bitmap.height && file.size <= RAW_BYTES) return await readAsDataUrl(file);
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('canvas');
    const keep = file.type !== 'image/jpeg' && w * h <= PNG_PIXELS;
    if (!keep) {
      // JPEG 没有透明：不垫白的话透明处会变成黑的
      ctx.fillStyle = '#fff';
      ctx.fillRect(0, 0, w, h);
    }
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(bitmap, 0, 0, w, h);
    // toBlob 在后台编码，不像 toDataURL 那样把界面卡住
    const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, keep ? 'image/png' : 'image/jpeg', 0.92));
    // 画布的内存要等垃圾回收，先缩成 0 让它马上还掉
    canvas.width = canvas.height = 0;
    if (!blob) throw new Error('encode failed');
    return await readAsDataUrl(blob);
  } finally {
    bitmap.close();
  }
}
