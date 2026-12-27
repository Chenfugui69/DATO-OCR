// node scripts/make-taskbar-icons.mjs
// Windows 运行窗口与固定项有底板和描边，通知区域仅保留透明的点线图形。
// 桌面、安装包和 Mac 程序坞仍使用 make-icons.mjs 的图标。
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { appIconSvg } from './icon-svg.mjs';

const root = resolve(import.meta.dirname, '..');
const icons = join(root, 'src-tauri/icons');
const dest = join(icons, 'taskbar');
const work = join(root, 'src-tauri/target/taskbar-icons');
const cli = join(root, 'node_modules/@tauri-apps/cli/tauri.js');
const { variants } = JSON.parse(readFileSync(join(icons, 'variants/variants.json'), 'utf8'));
const template = readFileSync(join(icons, 'tray.svg'), 'utf8');
const traySizes = [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 80, 96, 128, 256];
// 24px 的任务栏按钮在 125% 和 175% 缩放下对应 30px 和 42px。
const windowSizes = [...traySizes, 30, 42].sort((a, b) => a - b);
mkdirSync(dest, { recursive: true });
mkdirSync(work, { recursive: true });

// 复用原标志、圆角和配色。保留黑白款的原始描边，其他款只补一圈细内边。
function render(v, kind, sizes) {
  const input = join(work, `${v.id}-${kind}.svg`);
  if (kind === 'window') {
    const plate = v.edge ? v : { ...v, edge: { color: '#FFFFFF', opacity: 0.2 } };
    // 每张小图直接取对应的像素网格，禁止从其他帧缩放后再写入 ICO。
    for (const size of sizes.filter((n) => n <= 32)) {
      const file = join(work, `${v.id}-window-${size}.svg`);
      renderSizes(file, appIconSvg(plate, { windowPixels: size }), [size]);
    }
    renderSizes(input, appIconSvg(plate), sizes.filter((n) => n > 32));
    return;
  }
  // 透明托盘只用渐变点线。浅色任务栏用加深的同色系，深色任务栏给纸白单独补亮。
  const [start, end] = kind === 'dark' ? (v.trayDark ?? v.mark) : v.trayLight;
  const gradient = `<defs><linearGradient id="m" gradientUnits="userSpaceOnUse" x1="232" y1="0" x2="800" y2="0"><stop offset="0" stop-color="${start}"/><stop offset="1" stop-color="${end}"/></linearGradient></defs>`;
  const svg = template.replace('<g ', `${gradient}<g `).replaceAll(/fill="#000" opacity="[^"]+"/g, 'fill="url(#m)"').replaceAll('stroke="#000"', 'stroke="url(#m)"');
  renderSizes(input, svg, sizes);
}

function renderSizes(input, svg, sizes) {
  writeFileSync(input, svg);
  execFileSync(process.execPath, [cli, 'icon', input, '-o', work, '-p', sizes.join(',')], { stdio: 'pipe' });
}

// 按物理尺寸直接渲染，避免 125% 和 175% 缩放下的小圆点被系统重采样。
for (const v of variants) {
  for (const kind of ['window', 'light', 'dark']) {
    const sizes = kind === 'window' ? windowSizes : traySizes;
    render(v, kind, sizes);
    const header = Buffer.alloc(6 + 16 * sizes.length);
    header.writeUInt16LE(1, 2);
    header.writeUInt16LE(sizes.length, 4);
    let offset = header.length;
    const frames = sizes.map((size, i) => {
      const png = readFileSync(join(work, `${size}x${size}.png`));
      const at = 6 + 16 * i;
      header[at] = header[at + 1] = size % 256;
      header.writeUInt16LE(1, at + 4);
      header.writeUInt16LE(32, at + 6);
      header.writeUInt32LE(png.length, at + 8);
      header.writeUInt32LE(offset, at + 12);
      offset += png.length;
      return png;
    });
    writeFileSync(join(dest, `${v.id}-${kind}.ico`), Buffer.concat([header, ...frames]));
  }
}
