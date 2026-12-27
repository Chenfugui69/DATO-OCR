// 剪贴板卡片（规格 05 §3.2）。
// - 底部卡片条：顶上一条按类型着色的标题栏（类型 + 时间，右边一个大号来源应用图标），中间内容铺满，
//   底下居中一行细节（字数 / 尺寸 / 来源）；按住 Ctrl 时细节换成勾选快捷键
// - 竖版小面板（row）：内容 + 底部一行来源和时间

import clsx from 'clsx';
import { Check, Eye, File, Globe, Image, KeyRound, Languages, Link2, MonitorSmartphone, Palette, Pin, ScanText, Sparkles, Star, Type } from 'lucide-react';
import { type QueryClient, useQuery } from '@tanstack/react-query';
import { memo, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { readableOn, relativeTime } from '@/lib/format';
import { clipboard } from '@/lib/ipc';
import { assetUrl, isMac, modKey, shortcutLabel } from '@/lib/platform';
import { Tooltip } from '@/ui/overlays';
import type { ClipItem } from '@/lib/types';

import { highlightCode, looksLikeCode } from './codeText';
import { ConcealedBody, RevealButton } from './Concealed';
import { DeviceIcon, isDeviceKind } from './DeviceIcon';
import { isFilePicture, needsFilePicture, pictureCaption } from './filePicture';
import { useFilePicture } from './FileThumbnail';
import { OtpBody } from './OtpBody';
import { tableOf } from './tablePreview';

/** GIF 图标：圆角框里写着 GIF，和 lucide 图标一样按 currentColor 描线 */
function GifIcon({ className, strokeWidth = 1.6 }: { className?: string; strokeWidth?: number }) {
  return (
    <svg className={className} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={strokeWidth} strokeLinecap="round" strokeLinejoin="round">
      <rect x="2.5" y="5" width="19" height="14" rx="3" />
      <path d="M10 10.2a2.2 2.2 0 1 0 0 3.6V12H8.8" />
      <path d="M12.6 9.8v4.4" />
      <path d="M17.6 9.8h-2.4v4.4M15.2 12h2" />
    </svg>
  );
}

/**
 * GIF 预览：平时是静止的第一帧（画在 canvas 上），鼠标放上去才放动图，移开就停。
 * 预览用的是数据目录里那份副本（原文件多半在面板读不到的地方），早先的记录现在补一份
 */
function GifPreview({ rel, playing, layout, onBroken }: { rel: string; playing: boolean; layout: 'card' | 'row'; onBroken: () => void }) {
  const broken = useRef(onBroken);
  broken.current = onBroken;
  const canvas = useRef<HTMLCanvasElement>(null);
  const src = assetUrl(rel);
  // 画面出来之前就画好第一帧（useLayoutEffect）：预加载过（preloadCard）的直接画，不然卡片先空着出来一帧
  useLayoutEffect(() => {
    if (!src) return;
    const draw = (img: HTMLImageElement) => {
      const c = canvas.current;
      if (!c || !img.naturalWidth) return;
      // 卡片就两百来像素宽，第一帧缩小了画，省内存
      const scale = Math.min(1, 480 / img.naturalWidth);
      c.width = Math.max(1, Math.round(img.naturalWidth * scale));
      c.height = Math.max(1, Math.round(img.naturalHeight * scale));
      c.getContext('2d')?.drawImage(img, 0, 0, c.width, c.height);
    };
    const hit = decoded.get(src);
    if (hit) {
      draw(hit);
      return;
    }
    const img = new window.Image();
    img.onload = () => draw(img);
    img.onerror = () => broken.current();
    img.src = src;
    return () => {
      img.onload = null;
      img.onerror = null;
    };
  }, [src]);
  return (
    <div className="clip-card__image clip-card__gif">
      <canvas ref={canvas} style={{ visibility: playing ? 'hidden' : undefined }} />
      {playing && <img src={src} alt="" draggable={false} />}
      {layout === 'card' && !playing && <span className="clip-card__gif-badge">GIF</span>}
    </div>
  );
}

function domainOf(url: string): string {
  try {
    return new URL(url.trim()).hostname.replace(/^www\./, '');
  } catch {
    return url;
  }
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

/** 第一段像个标题（不长、后面还有内容、末尾不是句号逗号这类标点）才整段加粗，像 Paste；
 *  一上来就是整句话的不加粗。段落之间留一点空，不挤成一坨 */
function TextBody({ text, layout }: { text: string; layout: 'card' | 'row' }) {
  if (layout === 'row') return <div className="clip-card__text">{text}</div>;
  const paras = text
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .filter((p) => p.trim() !== '')
    .slice(0, 40);
  const first = paras[0]?.trim() ?? '';
  const titled = paras.length > 1 && first.length <= 90 && !/[。．.!！?？;；,，、…]$/.test(first);
  return (
    <div className="clip-card__text clip-card__text--paras">
      {paras.map((p, i) => (
        <p key={i} className={i === 0 && titled ? 'clip-card__lead' : undefined}>
          {p}
        </p>
      ))}
    </div>
  );
}

/** 文件路径去掉用户目录那一截（/Users/xx/、C:\Users\xx\），像 Paste 那样显示 Documents/website/backup.zip */
function shortPath(path: string): string {
  return path.replace(/^\/Users\/[^/]+\//, '').replace(/^[A-Za-z]:\\Users\\[^\\]+\\/, '');
}

const fileIconQuery = (path: string) => ({
  queryKey: ['clip-file-icon', path],
  queryFn: () => clipboard.fileIcon(path),
  staleTime: Infinity,
});

/** 文件卡片的大图标：系统给这个文件的图标（同类文件后端只取一次）；取不到用线条图标 */
function FileArt({ path }: { path: string }) {
  const icon = useQuery(fileIconQuery(path));
  if (icon.data) return <img className="clip-card__fileicon" src={assetUrl(icon.data)} alt="" draggable={false} />;
  return <File className="clip-card__fileicon clip-card__fileicon--line" strokeWidth={1.2} />;
}

/** 卡片上悬停出来的快捷操作 */
/** 复制的表格：第一行当表头 */
function TableBody({ rows }: { rows: string[][] }) {
  return (
    <div className="clip-card__table">
      <table>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}>
              {r.map((c, j) =>
                i === 0 ? (
                  <th key={j}>{c}</th>
                ) : (
                  <td key={j} className={/^[-+(]?[\d,.%()]+$/.test(c) ? 'is-num' : undefined}>
                    {c}
                  </td>
                ),
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export type CardAction = 'preview' | 'translate' | 'ocr' | 'ai';

/** 这类卡片有哪些快捷操作：图片能识字，文字能翻译，都能问 AI、放大预览（验证码、文件、颜色没有） */
function actionsFor(item: ClipItem): CardAction[] {
  if (isFilePicture(item)) return ['preview'];
  switch (item.type) {
    case 'image':
      return ['ocr', 'ai', 'preview'];
    case 'text':
    case 'link':
      return ['translate', 'ai', 'preview'];
    default:
      return [];
  }
}
const ACTION_ICON = { preview: Eye, translate: Languages, ocr: ScanText, ai: Sparkles } as const;

/** 没有来源应用图标时，标题栏右边用类型图标顶上 */
const TYPE_ICON = { text: Type, image: Image, link: Link2, files: File, color: Palette, otp: KeyRound } as const;


/** 卡片条里图片区的大小（卡片 232×232 去掉 48 的标题栏，见 PanelView 的 CARD_W、panel.css 的 .panel__cell） */
const IMAGE_AREA = { width: 232, height: 184 };
/** 尺寸文字占底部多高（离底 11、高 18）：图片下边离卡片底不到这么多，字就压在图上 */
const LABEL_ZONE = 30;

/**
 * 图片在卡片里怎么摆（照 Paste）：比例和图片区差不多的（整张缩进去也能占满八成以上）铺满、裁掉一点边；
 * 差得多的（宽截图、竖长图）整张缩放到放得下的最大，不裁。尺寸文字压在图片上时才加深色胶囊，落在格子上就是灰字
 */
/** Mac 上标题栏图标用后端按显示大小预先缩好的一份（`…-card.png`，见 `clipboard::ensure_card_icon`）：
 *  WebKit 把 256 的原图缩到 154 会发虚 */
function cardIconPath(icon: string): string {
  return isMac && icon.endsWith('-hd.png') ? icon.replace(/-hd\.png$/, '-card.png') : icon;
}

/** 解码好的图（按地址）。GIF 卡片的第一帧要画到 canvas 上，有现成的就不用等加载回调 */
const decoded = new Map<string, HTMLImageElement>();

function decodeImage(src: string | null | undefined): Promise<void> {
  if (!src) return Promise.resolve();
  if (decoded.has(src)) return Promise.resolve();
  const img = new window.Image();
  img.src = src;
  return img
    .decode()
    .then(() => {
      decoded.set(src, img);
      // 只留最近的一些，别一直攒着
      if (decoded.size > 300) decoded.delete(decoded.keys().next().value!);
    })
    .catch(() => undefined);
}

/** 卡片上要显示的图（预览图、文件图标、标题栏的应用图标）先加载、解码好：换上去的那一帧就都有，不会先空一下 */
export async function preloadCard(item: ClipItem, qc: QueryClient): Promise<void> {
  const jobs: Promise<void>[] = [];
  if (item.sourceIcon) jobs.push(decodeImage(assetUrl(cardIconPath(item.sourceIcon))));
  if (item.type === 'image') jobs.push(decodeImage(assetUrl(item.thumbPath ?? item.filePath)));
  else if (isFilePicture(item)) jobs.push(decodeImage(assetUrl(item.thumbPath)));
  else if (item.type === 'files' && item.files[0]) {
    jobs.push(
      qc
        .fetchQuery(fileIconQuery(item.files[0]))
        .then((rel) => decodeImage(assetUrl(rel ?? null)))
        .catch(() => undefined),
    );
  }
  await Promise.all(jobs);
}

export function imageFit(width: number | null | undefined, height: number | null | undefined): { cover: boolean; underLabel: boolean } {
  if (!width || !height) return { cover: false, underLabel: true };
  const area = IMAGE_AREA.width / IMAGE_AREA.height;
  const ratio = width / height;
  const cover = Math.min(ratio / area, area / ratio) >= 0.8;
  if (cover) return { cover, underLabel: true };
  // 整张放进去：比图片区宽的左右顶满、上下居中；窄的上下顶满
  const shownH = ratio >= area ? IMAGE_AREA.width / ratio : IMAGE_AREA.height;
  return { cover, underLabel: (IMAGE_AREA.height - shownH) / 2 < LABEL_ZONE };
}

export const ClipCard = memo(function ClipCard({
  item: stored,
  tint,
  board,
  selected,
  flashing,
  suggested,
  onAction,
  index,
  layout,
  onClick,
  onActivate,
  onDoubleClick,
  onContextMenu,
  pickMode,
  picked,
  pickIndex,
  onPick,
  dragging,
  onDragPointerDown,
  onHover,
}: {
  /** 多选模式（按着 Ctrl，或者已经勾了几张）：卡片角上出勾选框 */
  pickMode?: boolean;
  picked?: boolean;
  pickIndex?: number;
  onPick?: () => void;
  /** 正被拖着（拖出去粘贴）：卡片淡一点 */
  dragging?: boolean;
  /** 按下卡片：可能要开始拖（见 cardGestures 的 useCardDrag） */
  onDragPointerDown?: (e: React.PointerEvent<HTMLDivElement>) => void;
  /** 鼠标进 / 出卡片（按住 Shift 的悬浮预览用） */
  onHover?: (inside: boolean) => void;
  item: ClipItem;
  /** 来源应用图标的主色：标题栏用它，没有就按类型配色 */
  tint?: string;
  /** 正在看某个分组：标题栏统一用分组的颜色，标题是卡片的名字（备注），不放应用图标（像 Paste 的图钉板） */
  board?: { color: string; name: string };
  selected: boolean;
  /** 粘贴前闪一下 */
  flashing?: boolean;
  /** 智能推荐挑中的：暖色描边 + 角上一个 ✨ */
  suggested?: boolean;
  /** 卡片上的快捷操作（卡片条里才有） */
  onAction?: (action: CardAction, item: ClipItem) => void;
  index: number;
  layout: 'card' | 'row';
  /** 按下左键：选中 */
  onClick: () => void;
  /** 单击（松开）就粘贴的模式下传进来 */
  onActivate?: () => void;
  onDoubleClick?: () => void;
  onContextMenu: (e: React.MouseEvent) => void;
}) {
  const { t } = useTranslation();
  // 图片文件：真有预览可看才按图片画，还没有、出不了的照文件画（访达图标加路径）。刚补好的不等列表刷新
  const picture = useFilePicture(stored, isFilePicture(stored) || needsFilePicture(stored));
  const item = stored.type !== 'files' || picture.rel === stored.thumbPath ? stored : { ...stored, thumbPath: picture.rel };
  const text = item.preview ?? '';
  const filePicture = isFilePicture(item);
  const caption = item.type === 'files' ? pictureCaption(item, t('clip.type.image')) : null;
  /** 微信给的一串乱码文件名，换成「JPG」「图片」这样能看懂的；正常的名字不动 */
  const nickname = caption && caption.label !== caption.name ? caption.label : null;
  const gif = filePicture && /\.gif$/i.test(item.thumbPath!);
  const [hover, setHover] = useState(false);
  /** 隐藏内容：按住眼睛按钮的这一会儿显示原文 */
  const [revealed, setRevealed] = useState(false);
  let body: React.ReactNode;
  let detail: string | null = null;
  let colorStyle: React.CSSProperties | undefined;

  // 卡片条里图片铺满标题栏以下（像 Paste），尺寸在底部居中
  const fullBleed = layout === 'card' && (item.type === 'image' || filePicture);
  const fit = fullBleed ? imageFit(item.width, item.height) : null;
  const code = item.type === 'text' && looksLikeCode(text, item.sourceApp);

  switch (item.type) {
    case 'image':
      body = (
        <div className="clip-card__image">
          <img src={assetUrl(item.thumbPath ?? item.filePath)} alt="" loading="lazy" decoding="async" draggable={false} />
        </div>
      );
      if (item.width && item.height) detail = `${item.width} × ${item.height}`;
      break;
    case 'color': {
      const c = text.trim();
      colorStyle = { background: c, color: readableOn(c) === 'black' ? 'rgba(0,0,0,0.85)' : 'rgba(255,255,255,0.95)' };
      body = <div className="clip-card__color cn-mono">{c}</div>;
      break;
    }
    case 'link':
      body =
        layout === 'card' ? (
          <div className="clip-card__weblink">
            <div className="clip-card__linkart">
              <Globe size={34} strokeWidth={1.3} />
            </div>
            <div className="clip-card__linkmeta">
              <div className="clip-card__domain">{domainOf(text)}</div>
              <div className="clip-card__url cn-truncate">{text.trim()}</div>
            </div>
          </div>
        ) : (
          <div className="clip-card__link">
            <Globe size={18} strokeWidth={1.5} />
            <div className="clip-card__domain">{domainOf(text)}</div>
            <div className="clip-card__url">{text}</div>
          </div>
        );
      break;
    case 'otp':
      body = <OtpBody item={item} variant={layout} />;
      break;
    case 'files':
      if (gif) {
        body = <GifPreview key={item.thumbPath} rel={item.thumbPath!} playing={hover} layout={layout} onBroken={picture.onBroken} />;
        if (item.width && item.height) detail = `${item.width} × ${item.height}`;
        break;
      }
      if (filePicture) {
        body = (
          <div className="clip-card__image">
            <img src={assetUrl(item.thumbPath)} alt="" loading="lazy" decoding="async" draggable={false} onError={picture.onBroken} />
          </div>
        );
        detail = caption?.label ?? null;
        break;
      }
      if (layout === 'card') {
        body = (
          <div className="clip-card__fileart">
            <FileArt path={item.files[0] ?? text} />
            {item.files.length > 1 && <span className="clip-card__filecount">+{item.files.length - 1}</span>}
          </div>
        );
        detail = item.files.length > 1 ? t('clip.moreFilesNamed', { name: fileName(item.files[0] ?? ''), total: item.files.length, more: item.files.length - 1 }) : (nickname ?? shortPath(item.files[0] ?? text));
        break;
      }
      body = (
        <div className="clip-card__files">
          <File size={18} strokeWidth={1.5} />
          <div className="clip-card__fname">{nickname ?? fileName(item.files[0] ?? text)}</div>
          {item.files.length > 1 && <div className="clip-card__more">{t('clip.moreFiles', { count: item.files.length - 1 })}</div>}
        </div>
      );
      break;
    default: {
      // 复制的表格（制表符分隔的几行）画成小表格
      const table = code ? null : tableOf(text, (item.charCount ?? 0) > text.length);
      body = code ? (
        <pre className="clip-card__code cn-mono">{highlightCode(text)}</pre>
      ) : table ? (
        <TableBody rows={table} />
      ) : (
        <TextBody text={text} layout={layout} />
      );
      if (item.charCount != null) detail = t('clip.chars', { count: item.charCount });
    }
  }

  // 隐藏内容（密码管理器复制的）：没按住眼睛时内容一律换成圆点，字数、尺寸也不露
  const masked = item.concealed && !revealed;
  if (masked) {
    body = <ConcealedBody variant={layout} />;
    detail = null;
    colorStyle = undefined;
  }

  const app = (
    <>
      {item.sourceIcon ? <img className="clip-card__app" src={assetUrl(item.sourceIcon)} alt="" draggable={false} /> : <span className="clip-card__app clip-card__app--blank" />}
      <span className="clip-card__appname cn-truncate">{item.sourceApp ?? t('clip.unknownApp')}</span>
    </>
  );
  const marks = (item.pinned || item.favorite) && (
    <span className="clip-card__marks">
      {item.pinned && <Pin size={11} strokeWidth={2} />}
      {item.favorite && <Star size={11} strokeWidth={2} fill="currentColor" />}
    </span>
  );
  const time = <span className="clip-card__time">{relativeTime(item.lastUsedAt)}</span>;
  const appName = item.sourceApp ?? t('clip.unknownApp');
  // 底栏右边的设备图标；同步来的悬停时带上那台设备的名字（这时 sourceApp 就是设备名）。
  // 卡片条里只给别的设备同步来的显示（本机的每张都挂一个，底栏就不再是安安静静的一行字了，参照 Paste）
  const device = isDeviceKind(item.deviceKind) && (layout !== 'card' || item.remote) && (
    <span className="clip-card__device">
      <DeviceIcon
        kind={item.deviceKind}
        size={layout === 'card' ? 15 : 13}
        title={item.remote ? `${appName} · ${t(`clip.device.${item.deviceKind}`)}` : undefined}
      />
    </span>
  );
  // 从别的设备同步来的：右上角是设备图标，底栏的来源是那台设备的名字
  const TypeIcon = item.remote ? MonitorSmartphone : gif ? GifIcon : filePicture ? Image : (TYPE_ICON[item.type] ?? Type);
  const headTint = board?.color ?? tint;
  const typeLabel = item.concealed ? t('clip.concealed') : gif ? t('clip.gif') : filePicture ? t('clip.type.image') : t(`clip.type.${item.type}`);
  // 片段的标题栏写片段的标题；分组里写卡片的名字（备注）
  const headTitle = item.snippet ? item.snippetTitle || typeLabel : board ? item.note || typeLabel : typeLabel;

  return (
    <div
      className={clsx(
        'clip-card',
        `clip-card--${layout}`,
        `clip-card--${gif ? 'gif' : item.type}`,
        selected && 'clip-card--selected',
        flashing && 'clip-card--flash',
        suggested && 'clip-card--suggested',
        !masked && fullBleed && 'clip-card--bleed',
        !masked && fit?.cover && 'clip-card--fill',
        !masked && fit?.underLabel && 'clip-card--onimage',
        item.concealed && 'clip-card--concealed',
        !masked && code && 'clip-card--code',
        pickMode && 'clip-card--pickmode',
        picked && 'clip-card--picked',
        dragging && 'clip-card--dragging',
        // 文字、代码一直排到卡片底，字数浮在渐隐的最后几行上（Paste 的做法），不单独占一条底栏
        layout === 'card' && item.type === 'text' && !masked && 'clip-card--flow',
      )}
      style={headTint && (item.type !== 'color' || masked) ? ({ ...colorStyle, '--clip-tint': headTint } as React.CSSProperties) : colorStyle}
      data-clip-id={item.id}
      onMouseEnter={() => {
        if (gif) setHover(true);
        onHover?.(true);
      }}
      onMouseLeave={() => {
        if (gif) setHover(false);
        onHover?.(false);
      }}
      // 按着 Ctrl / ⌘ 的点击是多选（列表那层处理），不当选中、粘贴
      onMouseDown={(e) => e.button === 0 && !modKey(e) && onClick()}
      onClick={(e) => !modKey(e) && onActivate?.()}
      onDoubleClick={(e) => !modKey(e) && onDoubleClick?.()}
      onContextMenu={onContextMenu}
      // 拖出面板松手 = 粘贴到那儿；拖到分组标签上 = 归进分组（见 cardGestures）
      onPointerDown={onDragPointerDown}
    >
      {pickMode && (
        <button
          type="button"
          className="clip-card__pick"
          role="checkbox"
          aria-checked={!!picked}
          aria-label={t('clip.pick')}
          aria-keyshortcuts={index < 9 ? (isMac ? `Meta+${index + 1} Control+${index + 1}` : `Control+${index + 1}`) : undefined}
          onMouseDown={(e) => e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            onPick?.();
          }}
        >
          {picked && (pickIndex ? <span className="clip-order-number">{pickIndex}</span> : <Check size={12} strokeWidth={3} />)}
        </button>
      )}
      {layout === 'card' ? (
        <>
          <div className={clsx('clip-card__head', board && 'clip-card__head--board')}>
            <div className="clip-card__title">
              <span className="clip-card__type cn-truncate">
                {headTitle}
                {marks}
              </span>
              {!board && time}
            </div>
            {board ? null : item.sourceIcon ? (
              <img
                className="clip-card__appicon"
                src={assetUrl(cardIconPath(item.sourceIcon))}
                alt=""
                title={appName}
                draggable={false}
                onError={(e) => {
                  // 还没生成按显示大小缩好的那份：退回原图
                  const full = item.sourceIcon ? assetUrl(item.sourceIcon) : undefined;
                  if (full && e.currentTarget.src !== full) e.currentTarget.src = full;
                }}
              />
            ) : (
              <span className="clip-card__typetile" title={item.remote ? appName : undefined}>
                <TypeIcon width={19} height={19} strokeWidth={2} />
              </span>
            )}
          </div>
          <div className="clip-card__body" title={caption?.name}>{body}</div>
          {item.concealed && <RevealButton className="clip-card__reveal" onReveal={setRevealed} />}
          {/* 快捷操作：标题栏底边正中，悬停才出来（不盖在图片、文字上）。隐藏内容不给（翻译、问 AI 会把密码发出去） */}
          {onAction && !item.concealed && actionsFor(item).length > 0 && (
            // 按钮自己处理点击：不能冒到卡片上变成"选中 / 粘贴"
            <div className="clip-card__actions" onMouseDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
              {actionsFor(item).map((a) => {
                const Icon = ACTION_ICON[a];
                // 悬停时在按钮正上方出提示（系统 title 要停很久、还出在鼠标底下挡着卡片）
                return (
                  <Tooltip key={a} content={t(`clip.action.${a}`)} side="top">
                    <button
                      type="button"
                      className="clip-card__action"
                      aria-label={t(`clip.action.${a}`)}
                      onClick={(e) => {
                        e.stopPropagation();
                        onAction(a, item);
                      }}
                    >
                      <Icon size={14} strokeWidth={2} />
                    </button>
                  </Tooltip>
                );
              })}
            </div>
          )}
          {suggested && (
            <span className="clip-card__suggested" aria-label={t('clip.smart.badge')}>
              <Sparkles size={11} strokeWidth={2.4} />
              {t('clip.smart.badge')}
            </span>
          )}
          {/* 图片卡片的底栏浮在图片上：尺寸在底部居中（压在图上时是深色胶囊） */}
          <div className="clip-card__foot">
            {(!fullBleed || detail) && <span className="clip-card__detail cn-truncate cn-numeric">{detail ?? appName}</span>}
            {index < 9 && (
              <span className="clip-card__index" aria-hidden="true">
                {shortcutLabel(`Ctrl+${index + 1}`)} · {t(picked ? 'clip.numberUnpick' : 'clip.numberPick')}
              </span>
            )}
            {device}
          </div>
        </>
      ) : (
        <>
          <div className="clip-card__body" title={caption?.name}>{body}</div>
          {item.concealed && <RevealButton className="clip-card__reveal" onReveal={setRevealed} />}
          <div className="clip-card__foot">
            {app}
            {marks}
            {time}
            {device}
          </div>
        </>
      )}
    </div>
  );
});
