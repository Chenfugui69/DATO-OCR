/**
 * DATO OCR 的标志，单色，跟着文字颜色（currentColor）画：左边散开的点是图片里的像素，往右连成线 = 认出来的字。
 * 只有图形，底由外面的容器给。要带底板、带配色的软件图标用 AppIcon。
 */

/** 三行：y、几个点、线画到哪儿。和应用图标（scripts/make-icons.mjs）是同一个图形 */
export const MARK_ROWS: readonly [y: number, dots: number, end: number][] = [
  [352, 1, 760],
  [512, 3, 664],
  [672, 2, 728],
];

export function BrandMark({ size }: { size: number }) {
  return (
    <svg width={size} height={size} viewBox="192 192 640 640" fill="currentColor" aria-hidden>
      {MARK_ROWS.map(([y, dots, end]) => (
        <g key={y}>
          {Array.from({ length: dots }, (_, i) => (
            <circle key={i} cx={272 + i * 104} cy={y} r={38} opacity={0.38 + 0.2 * i} />
          ))}
          <path d={`M ${272 + dots * 104} ${y} H ${end}`} stroke="currentColor" strokeWidth={76} strokeLinecap="round" fill="none" />
        </g>
      ))}
    </svg>
  );
}
