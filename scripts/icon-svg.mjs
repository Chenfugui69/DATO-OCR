// 安装包、程序坞和 Windows 窗口共用原图形，保持与 src/ui/AppIcon.tsx 一致。
// 左边散开的点是图片里的像素，往右连成线 = 认出来的字。三行：y、几个点、线到哪儿为止
import { readFileSync } from 'node:fs';

const { dotOpacity, smallDotOpacity } = JSON.parse(readFileSync(new URL('../src-tauri/icons/variants/variants.json', import.meta.url), 'utf8'));

const ROWS = [
  [352, 1, 760],
  [512, 3, 664],
  [672, 2, 728],
];
/** Mac 图标四周要留边，底板缩到这么大才和别的软件一样大 */
const MAC_PLATE = 0.85833;
/** 黑、白两款有一圈细边，不然黑图标在深色任务栏上、白图标在白底上看不出形状。小图里要画粗些才看得见 */
const EDGE = 12;
const EDGE_SMALL = 36;

const stops = (colors) => colors.map((color, i) => `<stop offset="${i / (colors.length - 1)}" stop-color="${color}"/>`).join('');

// 任务栏的小尺寸按物理像素留出点与线的空隙。不改变其他平台和桌面图标。
// 每项是首点中心、点距、直径、行距、三行线的终点。圆点数始终沿用 ROWS。
const WINDOWS_GRID = {
  16: [3, 2.5, 1.5, 3, [13, 11.5, 12.5]],
  20: [4, 3, 2, 4, [16, 14.5, 15]],
  24: [5, 3, 2, 5, [19, 16, 18]],
  28: [5.5, 4, 2.5, 5, [22.5, 19.5, 21.5]],
  30: [6.5, 4, 2.5, 5.5, [23.5, 20.5, 22.5]],
  32: [6.5, 4.5, 2.75, 6, [25.5, 22, 24.5]],
};

export function appIconSvg(v, { mac = false, small = false, edge = true, windowPixels } = {}) {
  const grid = WINDOWS_GRID[windowPixels];
  const [left, pitch, stroke, step, ends] = grid ?? [272, 104, 76];
  const rows = grid ? ROWS.map(([, dots], i) => [windowPixels / 2 + (i - 1) * step, dots, ends[i]]) : ROWS;
  // 使用原版比例。桌面小图略放大，任务栏的小图按每个物理尺寸排布。
  const transform = grid ? `scale(${1024 / windowPixels})`
    : small && v.id !== 'classic' ? 'translate(512 512) scale(1.2) translate(-516 -512)' : 'scale(1)';
  const start = grid ? left - stroke / 2 : 232;
  const end = grid ? ends[0] + stroke / 2 : 800;
  const background = v.vertical
    ? `<linearGradient id="b" x1="0" y1="0" x2="0" y2="1">${stops(v.plate)}</linearGradient>`
    : `<radialGradient id="b" cx="0.3" cy="0.15" r="1.1">${stops(v.plate)}</radialGradient>`;
  // 小尺寸和浅蓝的亮色底上，第一列圆点需要更高的不透明度。
  const opacity = ((grid || small) && v.id !== 'classic') || v.vertical ? smallDotOpacity : dotOpacity;
  const circles = rows.map(([y, dots]) => Array.from({ length: dots }, (_, i) =>
    `<circle cx="${left + i * pitch}" cy="${y}" r="${stroke / 2}" opacity="${opacity[i]}"/>`
  ).join('')).join('');
  const lines = rows.map(([y, dots, right]) => `<path d="M ${left + dots * pitch} ${y} H ${right}"/>`).join('');
  const plate = mac ? `translate(512 512) scale(${MAC_PLATE}) translate(-512 -512)` : 'scale(1)';
  // 描在里面，不把底板撑大
  const w = grid ? Math.min(EDGE_SMALL, 1024 / windowPixels) : small ? EDGE_SMALL : EDGE;
  const border =
    edge && v.edge
      ? `<rect x="${32 + w / 2}" y="${32 + w / 2}" width="${960 - w}" height="${960 - w}" rx="${216 - w / 2}" fill="none" stroke="${v.edge.color}" stroke-opacity="${v.edge.opacity}" stroke-width="${w}"/>`
      : '';
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <!-- 由 scripts/make-icons.mjs 按 variants/variants.json 生成，不要手改 -->
  <defs>
    ${background}
    <linearGradient id="d" gradientUnits="userSpaceOnUse" x1="${start}" y1="0" x2="${end}" y2="0">${stops(v.mark)}</linearGradient>
  </defs>
  <g transform="${plate}">
    <rect x="32" y="32" width="960" height="960" rx="216" fill="url(#b)"/>${border}
    <g transform="${transform}">
      <g fill="url(#d)">${circles}</g>
      <g stroke="url(#d)" stroke-width="${stroke}" stroke-linecap="round" fill="none">${lines}</g>
    </g>
  </g>
</svg>
`;
}
