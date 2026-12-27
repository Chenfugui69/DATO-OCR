// Tauri build 会按 mainBinaryName 改名，tauri dev 则直接用 cargo run。
// 在同一目录启动开发版，保留资源相对路径、应用参数及 Cargo 的进程生命周期。
import { spawnSync } from 'node:child_process';
import { copyFileSync, readFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';

const [binary, ...args] = process.argv.slice(2);
let executable = resolve(binary);
if (basename(executable).toLowerCase() === 'chenocr.exe') {
  const config = new URL('../src-tauri/tauri.windows.conf.json', import.meta.url);
  const { mainBinaryName } = JSON.parse(readFileSync(config, 'utf8'));
  executable = join(dirname(executable), `${mainBinaryName}.exe`);
  copyFileSync(binary, executable);
}
const child = spawnSync(executable, args, { stdio: 'inherit' });
if (child.error) throw child.error;
process.exitCode = child.status ?? 1;
