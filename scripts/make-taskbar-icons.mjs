// node scripts/make-taskbar-icons.mjs
// Windows 任务栏 / 托盘共用透明标志。直接复用菜单栏图形，保留桌面和安装包的完整图标。
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');
const icons = join(root, 'src-tauri/icons');
const dest = join(icons, 'taskbar');
const work = join(root, 'src-tauri/target/taskbar-icons');
const cli = join(root, 'node_modules/@tauri-apps/cli/tauri.js');
const { variants } = JSON.parse(readFileSync(join(icons, 'variants/variants.json'), 'utf8'));
const template = readFileSync(join(icons, 'tray.svg'), 'utf8');
const sizes = [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 80, 96, 128, 256];
mkdirSync(dest, { recursive: true });
mkdirSync(work, { recursive: true });

// 深色任务栏上用原来的亮色点线。浅色任务栏上用品牌主色，降低过亮颜色的明度。
function colors(v, dark) {
  if (dark) {
    if (v.id === 'white') return ['#70BCFF', '#FFFFFF'];
    if (v.id === 'yellow') return [v.dots[0], v.plate[0]];
    return [v.dots[1], v.line];
  }
  if (v.id === 'white') return [v.dots[0], v.line];
  if (v.id === 'yellow') return ['#B16B00', '#8F5600'];
  if (v.id === 'orange') return ['#CF5500', '#B74000'];
  if (v.id === 'pink') return ['#DE215C', '#C41552'];
  return [v.plate[1], v.plate.at(-1)];
}

// 用 Tauri 直接按实际尺寸渲染，避免 125% 和 175% 缩放下的小圆点被系统重采样。
for (const v of variants) {
  for (const theme of ['light', 'dark']) {
    const [dots, line] = colors(v, theme === 'dark');
    const svg = template.replaceAll(/fill="#000" opacity="[^"]+"/g, `fill="${dots}"`).replaceAll('stroke="#000"', `stroke="${line}"`);
    const input = join(work, 'mark.svg');
    writeFileSync(input, svg);
    execFileSync(process.execPath, [cli, 'icon', input, '-o', work, '-p', sizes.join(',')], { stdio: 'pipe' });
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
    writeFileSync(join(dest, `${v.id}-${theme}.ico`), Buffer.concat([header, ...frames]));
  }
}
