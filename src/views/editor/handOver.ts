// 拼图没输出就关窗、退出、被新图顶掉时，后端替用户存一份（editor.rs 的 keep）。合并以后画的标注只在页面里，
// 后端来要，叠到拼图上一起存：不然存下来的是没标注、没打码的底图。

import { editor, type HandOver } from '@/lib/ipc';

/** 标注引擎里用得到的几样 */
interface Drawing {
  readonly text: unknown;
  readonly drawing: boolean;
  commitText: () => unknown;
  end: () => void;
  exportLayer: () => Promise<{ png: Uint8Array; at: [number, number] } | null>;
}

interface Marks {
  readonly text: { content: string } | null;
  contentBounds: () => unknown;
  subscribe: (fn: () => void) => () => void;
}

/**
 * 图上有没有画的，变了就告诉后端。画的只在页面里：网页进程没了、重新加载以后，页面自己不记得画过，后端来要时会答
 * 「没画」。和以前说过的对不上，后端就知道是丢了，不拿没打码的底图冒充。
 *
 * 刚开始看的时候没有也不说：那会盖掉重新加载之前说过的「有」。返回停下来的函数
 */
export function reportDrawn(marks: Marks, tell: (drawn: boolean) => void): () => void {
  let last = false;
  return marks.subscribe(() => {
    // 和 exportLayer 看的是同一个范围：画到图外面的导不出来，不算。还在打的字交出去之前会落到图上，算
    const now = marks.contentBounds() !== null || !!marks.text?.content.trim();
    if (now === last) return;
    last = now;
    tell(now);
  });
}

/**
 * 答后端第 `ask` 次问。`drawing`：画在这份拼图上的，页面还没换到这份上就是 null（那就是一笔没画）；
 * `redacting`：正在自动打码，码还没盖上 —— 这时交出去的是没打码的，当交不出来。
 *
 * 标注要在第一次 await 之前就画到导出的画布上：后端问完紧跟着就换图、藏窗口，这边马上会清掉
 */
export async function handOver(ask: number, drawing: Drawing | null, redacting: boolean, send = editor.handOver): Promise<void> {
  let layer: { png: Uint8Array; at: [number, number] } | null = null;
  let failed: HandOver['failed'] = redacting && drawing ? 'redacting' : null;
  if (drawing && !failed) {
    try {
      // 还在打的字、拖到一半的打码也算画好的
      if (drawing.text) drawing.commitText();
      if (drawing.drawing) drawing.end();
      layer = await drawing.exportLayer();
    } catch {
      failed = 'broken';
    }
  }
  await send({ ask, annotationAt: layer?.at ?? null, failed }, layer?.png ?? new Uint8Array());
}
