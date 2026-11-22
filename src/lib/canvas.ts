// 离屏画布的小工具。OffscreenCanvas 在 macOS 的 WKWebView 16.4 之前没有（最低支持 macOS 13），
// 直接 new 会抛 ReferenceError；没有时退回到不挂进页面的 <canvas>，画法、取像素都一样。

export type AnyCanvas = OffscreenCanvas | HTMLCanvasElement;
export type AnyContext2D = OffscreenCanvasRenderingContext2D | CanvasRenderingContext2D;

/** 建一块 w×h 的离屏画布：有 OffscreenCanvas 用它，没有就用 <canvas>。每次调用时才判断（测试里会临时装一个假的） */
export function createCanvas(width: number, height: number): AnyCanvas {
  if (typeof OffscreenCanvas !== 'undefined') return new OffscreenCanvas(width, height);
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

/** 两种画布的 2D 上下文（各自的 getContext 签名不一样，联合类型上直接调 TS 不认） */
export function context2d(canvas: AnyCanvas, options?: CanvasRenderingContext2DSettings): AnyContext2D | null {
  if (typeof OffscreenCanvas !== 'undefined' && canvas instanceof OffscreenCanvas) return canvas.getContext('2d', options);
  return (canvas as HTMLCanvasElement).getContext('2d', options);
}

/** 导出成图片文件：OffscreenCanvas 用 convertToBlob，<canvas> 用 toBlob */
export function canvasToBlob(canvas: AnyCanvas, type = 'image/png', quality?: number): Promise<Blob> {
  if (typeof OffscreenCanvas !== 'undefined' && canvas instanceof OffscreenCanvas) return canvas.convertToBlob({ type, quality });
  return new Promise((resolve, reject) =>
    (canvas as HTMLCanvasElement).toBlob((blob) => (blob ? resolve(blob) : reject(new Error('canvas toBlob failed'))), type, quality),
  );
}
