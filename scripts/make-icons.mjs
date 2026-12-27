// 生成软件图标：各款配色的 ico、程序坞图片，和安装包用的默认图标。
//
//   node scripts/make-icons.mjs            # 在 Mac 上全部重新生成
//   node scripts/make-icons.mjs blue wine  # 只生成这几款（默认款在里面的话，安装包的图标也跟着重做）
//   node scripts/make-icons.mjs --portable-assets blue wine  # 非 Mac 需明确指定款式，macOS 26 暂用同款普通图
//
// 配色只写在 src-tauri/icons/variants/variants.json 一处，界面里的标志（src/ui/AppIcon.tsx）也读它。
// 换默认款：改 variants.json 的 default 和 src-tauri/src/brand_icon.rs 的 DEFAULT，再跑一遍这个脚本。
// 加一款：variants.json 的 variants 最后加一条，displayOrder 指定显示位置，再往后加 brand_ids.rs 的 VARIANTS、platform/macos/brand_icon.rs 的 IMAGES、
// settings.rs 和 types.ts 的 APP_ICONS、五份文案里的名字。上面这些有单测盯着，漏了会报。
//
// 只用仓库里已有的工具（Tauri CLI 能直接把 SVG 变成 ico / icns / png）。程序坞图片里 macOS 26 用的那份要请系统来画，
// 所以这个脚本只在 Mac 上能跑全，结果都入库，平时编译用不到它。

import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { appIconSvg } from './icon-svg.mjs';

const ROOT = resolve(import.meta.dirname, '..');
const ICONS = join(ROOT, 'src-tauri/icons');
const OUT = join(ICONS, 'variants');
const CLI = join(ROOT, 'node_modules/@tauri-apps/cli/tauri.js');
const { default: DEFAULT, variants } = JSON.parse(readFileSync(join(OUT, 'variants.json'), 'utf8'));

const nativeMac = process.platform === 'darwin';
const args = process.argv.slice(2);
const only = args.filter((arg) => arg !== '--portable-assets');
if (!nativeMac && (!args.includes('--portable-assets') || !only.length)) {
  console.error('非 Mac 请指定要生成的款式，例如 node scripts/make-icons.mjs --portable-assets blue wine');
  process.exit(1);
}
const unknown = only.filter((id) => !variants.some((v) => v.id === id));
if (unknown.length) {
  console.error(`没有这款：${unknown.join('、')}`);
  process.exit(1);
}

// ── 拼 ico / icns：大尺寸用平常那张，小尺寸换成图形放大的那张 ──

/** ico = 文件头 + 每张图 16 字节的目录 + 图。返回 [宽, 目录, 图] */
function readIco(file) {
  const buf = readFileSync(file);
  return Array.from({ length: buf.readUInt16LE(4) }, (_, i) => {
    const entry = Buffer.from(buf.subarray(6 + i * 16, 22 + i * 16));
    const at = entry.readUInt32LE(12);
    return { size: entry[0] || 256, entry, data: buf.subarray(at, at + entry.readUInt32LE(8)) };
  });
}
function mergeIco(normal, small, out) {
  const tiny = new Map(readIco(small).map((i) => [i.size, i]));
  const images = readIco(normal).map((i) => (i.size <= 32 ? (tiny.get(i.size) ?? i) : i));
  const head = Buffer.alloc(6);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(images.length, 4);
  let at = 6 + images.length * 16;
  for (const { entry, data } of images) {
    entry.writeUInt32LE(at, 12);
    at += data.length;
  }
  writeFileSync(out, Buffer.concat([head, ...images.map((i) => i.entry), ...images.map((i) => i.data)]));
}

/**
 * icns 里 32 像素及以下的几种：16、32、16@2x（ic11 = 32 像素）；老格式的带单独的蒙版。
 * 这几张不放进去：macOS 26 起系统要先认出图标的外形，图太小认不准，就当成没适配的老图标、外面套一圈灰底（访达列表、通知里）。
 * 不放的话系统拿大图缩，没有灰底
 */
const ICNS_SMALL = ['icp4', 'icp5', 'ic04', 'ic05', 'ic11', 'is32', 's8mk', 'il32', 'l8mk'];
function readIcns(file) {
  const buf = readFileSync(file);
  const out = [];
  for (let at = 8; at < buf.length; ) {
    const len = buf.readUInt32BE(at + 4);
    out.push([buf.toString('latin1', at, at + 4), buf.subarray(at, at + len)]);
    at += len;
  }
  return out;
}
function trimIcns(file, out) {
  const parts = readIcns(file).filter(([type]) => !ICNS_SMALL.includes(type)).map(([, data]) => data);
  const head = Buffer.alloc(8);
  head.write('icns', 'latin1');
  head.writeUInt32BE(8 + parts.reduce((n, p) => n + p.length, 0), 4);
  writeFileSync(out, Buffer.concat([head, ...parts]));
}

// ── 生成 ──

const tempRoot = realpathSync(tmpdir());
const work = mkdtempSync(join(tempRoot, 'dato-icons-'));
const tauriIcon = (input, dir, ...args) => execFileSync(process.execPath, [CLI, 'icon', input, '-o', dir, ...args], { stdio: 'pipe' });

/** 出一整套（ico、icns、各尺寸 png），返回所在文件夹 */
function render(v, name, options) {
  const dir = join(work, `${v.id}-${name}`);
  mkdirSync(dir, { recursive: true });
  const file = join(dir, 'source.svg');
  writeFileSync(file, appIconSvg(v, options));
  tauriIcon(file, dir);
  return dir;
}

/**
 * macOS 26 起系统给每个图标重新套外形，加边缘高光和阴影。运行时换上去的图没有这一道，和旁边的图标摆在一起会不一样，
 * 所以把 icns 放进一个临时 .app 里请系统画出来，存成图。每次用不同的包标识，免得拿到缓存里的旧图
 */
function systemRender(jobs) {
  const swift = join(work, 'render.swift');
  writeFileSync(
    swift,
    `import AppKit
let args = Array(CommandLine.arguments.dropFirst())
for i in stride(from: 0, to: args.count, by: 2) {
  let icon = NSWorkspace.shared.icon(forFile: args[i])
  let side = 512
  let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: side, pixelsHigh: side, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
  NSGraphicsContext.saveGraphicsState()
  NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
  NSGraphicsContext.current!.imageInterpolation = .high
  icon.draw(in: NSRect(x: 0, y: 0, width: side, height: side), from: .zero, operation: .copy, fraction: 1)
  NSGraphicsContext.restoreGraphicsState()
  try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[i + 1]))
}
`,
  );
  const args = jobs.flatMap(({ id, icns, out }) => {
    const app = join(work, `${id}.app`);
    mkdirSync(join(app, 'Contents/Resources'), { recursive: true });
    copyFileSync(icns, join(app, 'Contents/Resources/icon.icns'));
    // 得有个能执行的主程序，不然系统会在图标上盖一个「不能打开」的禁止标志
    mkdirSync(join(app, 'Contents/MacOS'));
    writeFileSync(join(app, 'Contents/MacOS/x'), '#!/bin/sh\n', { mode: 0o755 });
    writeFileSync(
      join(app, 'Contents/Info.plist'),
      `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>local.icon.${id}.t${Date.now()}</string><key>CFBundleName</key><string>${id}</string><key>CFBundleExecutable</key><string>x</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleIconFile</key><string>icon.icns</string></dict></plist>`,
    );
    return [app, out];
  });
  execFileSync('/usr/bin/xcrun', ['swift', swift, ...args], { stdio: ['ignore', 'inherit', 'inherit'] });
}

const jobs = [];
function generate(v) {
  const win = render(v, 'win');
  const small = render(v, 'small', { small: true });
  // 给系统画的那份不描边：系统自己会加亮边和阴影，描了会叠出双边，黑的那款还会丢掉系统给的玻璃质感
  const mac = render(v, 'mac', { mac: true, edge: false });
  // macOS 13–15 直接用原图，没人替它加边
  const macPlain = v.edge ? render(v, 'mac-plain', { mac: true }) : mac;
  mergeIco(join(win, 'icon.ico'), join(small, 'icon.ico'), join(OUT, `${v.id}.ico`));
  const icns = join(work, `${v.id}.icns`);
  trimIcns(join(mac, 'icon.icns'), icns);
  const plain = join(OUT, `${v.id}-mac.png`);
  const rendered = join(OUT, `${v.id}-mac26.png`);
  copyFileSync(join(macPlain, 'icon.png'), plain);
  if (nativeMac) jobs.push({ id: v.id, icns, out: rendered });
  else copyFileSync(plain, rendered);
  console.log(`✓ ${v.id}`);

  if (v.id !== DEFAULT) return;
  // 安装包、桌面快捷方式和程序坞用的那一份。android / ios 两个文件夹是早先一并生成的，没有这两个平台，不管
  writeFileSync(join(ICONS, 'icon.svg'), appIconSvg(v));
  writeFileSync(join(ICONS, 'icon-mac.svg'), appIconSvg(v, { mac: true }));
  copyFileSync(join(OUT, `${v.id}.ico`), join(ICONS, 'icon.ico'));
  copyFileSync(icns, join(ICONS, 'icon.icns'));
  for (const name of readdirSync(win)) {
    if (!name.endsWith('.png') || !existsSync(join(ICONS, name))) continue;
    const px = Number(/(\d+)x\d+/.exec(name)?.[1] ?? 512);
    copyFileSync(join(px <= 32 ? small : win, name), join(ICONS, name));
  }
  console.log(`  安装包用的图标也换成了 ${v.id}`);
}
try {
  for (const v of variants) if (!only.length || only.includes(v.id)) generate(v);
  if (nativeMac) systemRender(jobs);
  else console.log(`macOS 26 暂用同款普通图。请在 Mac 上执行 node scripts/make-icons.mjs ${only.join(' ')} 生成系统高光和阴影。`);
} finally {
  // 只清理由这次运行创建的临时目录。路径被替换或重定向时保留现场。
  if (dirname(work) === tempRoot && realpathSync(work) === work) rmSync(work, { recursive: true, force: true });
}

// 项目在 exFAT 盘上时 macOS 会给每个新文件生成 ._ 伴生文件，别留在图标目录里
if (nativeMac) {
  for (const dir of [ICONS, OUT]) {
    for (const name of readdirSync(dir)) if (name.startsWith('._')) rmSync(join(dir, name), { force: true });
  }
}
