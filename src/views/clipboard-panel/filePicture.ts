import type { ClipItem } from '@/lib/types';

type FileItem = Pick<ClipItem, 'type' | 'files' | 'concealed' | 'thumbPath'> &
  Partial<Pick<ClipItem, 'sourceApp' | 'remote'>>;

const pictureExtension = /\.(png|apng|jpe?g|jfif|bmp|gif|webp|hei[cf]|avif|tiff?)$/i;

function fromWeChat(path: string, sourceApp: FileItem['sourceApp']): boolean {
  return /^(?:wechat|weixin|微信|微信电脑版|微信 \(wechat\))(?:\.exe)?$/i.test(sourceApp?.trim() ?? '') ||
    /[\\/](?:xwechat_files|wechat files|wechat|weixin)[\\/]/i.test(path);
}

/** 预览只用应用缓存中的相对路径。原始文件路径只用于显示和文件粘贴。 */
export function isFilePicture(item: FileItem): boolean {
  return item.type === 'files' && item.files.length === 1 && !item.concealed && !!item.thumbPath;
}

/** 和后端的 can_read_file 保持一致。只对单个已知图片或微信临时文件按历史 ID 补图。 */
export function needsFilePicture(item: FileItem): boolean {
  if (item.type !== 'files' || item.concealed || item.remote || item.thumbPath || item.files.length !== 1) return false;
  const path = item.files[0]!;
  // 盘符后面还有冒号的是 Windows 的数据流。macOS 上文件名里的斜杠存成冒号（「2026/12/10 活动」），不能一起挡掉
  const drive = /^[a-z]:[\\/]/i.test(path);
  if (!(drive || /^\/(?![\\/])/.test(path)) || /[\\/]\.\.[\\/]/.test(path) || (drive && /:.*:/.test(path))) return false;
  if (pictureExtension.test(path)) return true;
  const name = path.split(/[\\/]/).pop();
  if (!name || !/^[^.]+$|\.(?:tmp|temp|dat|cache|bin|wxgf)?$/i.test(name)) return false;
  return fromWeChat(path, item.sourceApp);
}

/** 只处理单张图片的显示名。完整文件名留给悬停提示，粘贴和搜索仍用原记录。 */
export function pictureCaption(item: FileItem & Pick<ClipItem, 'width' | 'height'>, imageLabel: string) {
  if (!isFilePicture(item) && !needsFilePicture(item)) return null;
  const path = item.files[0]!;
  const name = path.split(/[\\/]/).pop()!;
  const format = pictureExtension.exec(name)?.[1]?.toUpperCase();
  // 微信图片常以长哈希、时间戳、UUID 或临时缓存名出现。普通的描述性名称照常显示。
  const stem = name.replace(/\.[^.]*$/, '').replace(/\s*\(\d+\)$/, '');
  const id = stem.replace(/_(?:thumb|hd|t)$/i, '').replace(/[-_]/g, '');
  const generated = /^[a-f\d]{16,}$/i.test(id) ||
    (fromWeChat(path, item.sourceApp) && (!format || /^(?:mmexport|wx|wechat|weixin|微信图片|img|image)[a-z0-9]{12,}$/i.test(id)));
  if (!generated) return { name, label: name };
  const size = item.width && item.height ? `${item.width} × ${item.height}` : '';
  return { name, label: [format, size].filter(Boolean).join(' · ') || imageLabel };
}
