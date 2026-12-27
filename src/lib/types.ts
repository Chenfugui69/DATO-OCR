// 与 Rust 侧序列化结构一一对应（serde rename_all = camelCase）。

export interface PhysicalRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface MonitorInfo {
  id: number;
  name: string;
  bounds: PhysicalRect;
  workArea: PhysicalRect;
  scaleFactor: number;
  isPrimary: boolean;
}

export interface WindowInfo {
  handle: number;
  bounds: PhysicalRect;
  zOrder: number;
  title: string;
  appName: string;
  processId: number;
  /** 子控件矩形：截图开始时（遮罩出现之前）快照的 */
  children: PhysicalRect[];
}

// ───────────────────────── 设置 ─────────────────────────

export interface Settings {
  version: number;
  general: {
    language: string;
    autoStart: boolean;
    closeToTray: boolean;
    offlineMode: boolean;
    /** 看过（或跳过了）首次启动引导；false 时主窗口盖一层引导 */
    onboarded: boolean;
    /** 普通鼠标滚轮的平滑滚动（只有 macOS 用；触控板不受影响） */
    smoothScroll: boolean;
    /** 平滑滚动的速度（百分比，50–200） */
    scrollSpeed: number;
  };
  appearance: {
    theme: 'system' | 'light' | 'dark';
    glassEffect: 'auto' | 'on' | 'off';
    /** 软件图标的配色 */
    appIcon: AppIconId;
  };
  hotkeys: {
    capture: string;
    longshot: string;
    ocr: string;
    clipboard: string;
    translate: string;
    instant: string;
    ai: string;
    pinClipboard: string;
    inputTranslate: string;
    /** 顺序粘贴：粘贴队列里的下一条（默认不设） */
    pasteNext: string;
    /** 开始 / 停止录制：录制框在屏幕上时才占用，平时不注册 */
    record: string;
  };
  capture: CaptureSettings;
  longshot: {
    scrollDebounceMs: number;
    maxHeight: number;
    detectFixedHeader: boolean;
    /** 进入长截图后自动往下滚（默认关；关着时提示条上的按钮仍可临时开） */
    autoScroll: boolean;
    autoScrollSpeed: LongshotAutoSpeed;
  };
  ocr: {
    engine: 'rapid' | 'paddle' | 'system';
    idleTimeoutMinutes: number;
    keepLineBreaks: boolean;
    /** 识别完自动复制到剪贴板 */
    autoCopy: boolean;
  };
  translate: {
    targetLanguage: string;
    /** 全部翻译源及顺序，排第一的可用源是默认源 */
    providers: { id: ProviderId; enabled: boolean }[];
    /** 用户自己添加的翻译（内置里没有的） */
    custom: CustomTranslator[];
    showAllProviders: boolean;
    /** 截图原位翻译用的翻译源：auto = 按顺序 */
    regionProvider: string;
    /** 截图原位翻译后在选区旁边并排显示原图对照（默认开，翻译条上关掉后记住） */
    regionCompare: boolean;
    customBaseUrl: string;
    customModel: string;
    popup: PopupStyle;
    speech: { rate: number; pitch: number; voices: Record<string, string> };
    /** 保存翻译记录（划词翻译、输入翻译） */
    saveHistory: boolean;
    /** 翻译记录保留天数，0 = 永久；收藏的不清 */
    historyDays: number;
    /** 翻译时套用术语表 */
    glossaryEnabled: boolean;
    selection: {
      showButton: boolean;
      buttonPosition: 'bottomRight' | 'topRight' | 'bottomLeft' | 'topLeft';
      buttonFollow: 'cursor' | 'text';
      /** 划词按钮的样子 */
      buttonStyle: 'liquid' | 'frosted' | 'solid' | 'dot' | 'custom';
      /** 自定义玻璃（样式选"自定义"时用） */
      glass: GlassTuning;
      /** 纯色圆点的配色（样式选"纯色"时用） */
      solid: SolidDot;
      /** 小圆点的颜色和白边（样式选"小圆点"时用） */
      plainDot: PlainDot;
      /** 选中系统语言的文字时不弹按钮 */
      skipSystemLanguage: boolean;
      /** 选中这些语言的文字时不弹按钮 */
      skipLanguages: string[];
      /** 划词按钮圆点的直径（逻辑像素） */
      buttonSize: number;
      modifier: 'none' | 'alt' | 'ctrl';
    };
  };
  network: {
    proxyMode: 'system' | 'none' | 'custom';
    proxyUrl: string;
  };
  ai: AiSettings;
  clipboard: {
    enabled: boolean;
    panelStyle: 'bottom' | 'vertical';
    /** 面板毛玻璃 */
    panelBlur: boolean;
    /** 底部样式贴边：直角、紧贴屏幕底部 */
    panelDocked: boolean;
    /** 底部样式盖在程序坞上面、贴着屏幕最底下（macOS） */
    panelOverDock: boolean;
    /** 面板弹出 / 收起的动画 */
    panelAnimation: boolean;
    /** 按住 Shift 的悬浮预览多大 */
    peekSize: 'small' | 'medium' | 'large';
    /** 卡片条滚轮的手感：smooth = 带惯性的新手感，classic = 原来那种 */
    scrollFeel: 'smooth' | 'classic';
    /** 面板里点一下就粘贴（默认双击粘贴） */
    singleClickPaste: boolean;
    pasteFilesIndividually: boolean;
    maxTextMb: number;
    maxImageMb: number;
    /** 密码管理器标了"别记录"的内容：record = 照常记，protect = 记下但打码、不同步、不给 AI、搜不到、到时自动删，skip = 不记 */
    privacyMode: 'record' | 'protect' | 'skip';
    /** 隐藏内容留多久（分钟），0 = 不自动删 */
    privacyExpireMins: number;
    useBlacklist: boolean;
    blacklist: string[];
    retentionDays: number;
    retentionMaxItems: number;
    /** 读「信息」里 iPhone 转发来的短信，认出验证码自动复制（macOS） */
    smsCodes: boolean;
    /** 剪贴板里的验证码打码显示（鼠标放到眼睛图标上才显示） */
    otpMask: boolean;
    /** 验证码在剪贴板历史里留多久（秒），0 = 不删 */
    otpExpireSecs: number;
    /** 邮箱验证码：用 IMAP 连邮箱读新邮件里的验证码（密码不在这里，另存在加密的密钥表里） */
    mailCodes: MailCodeSettings;
    /** 智能推荐交给 AI 模型挑（关掉 = 只在本机按词打分） */
    smartAi: boolean;
    /** 智能推荐用的模型（"服务商 id/模型"），空 = 跟 AI 对话的默认模型 */
    smartModel: string;
    /** 智能推荐水珠的颜色：warm | ocean | pearl | mint | violet */
    orbColor: string;
  };
  sync: SyncSettings;
  /** 给 AI 工具用的 MCP 服务 */
  mcp: { enabled: boolean; port: number; allowWrite: boolean };
  record: RecordSettings;
  codes: CodeSettings;
  update: {
    /** 自动检查更新（启动后一次，之后每 6 小时） */
    autoCheck: boolean;
    /** 发现新版本后在后台静默下载好（默认关）；只下载，绝不自动重启 */
    autoDownload: boolean;
    /** cn = 国内（Gitee），global = 国外（GitHub） */
    channel: 'cn' | 'global';
    /** 点了"不显示更新提示"的版本 */
    skippedVersion: string;
  };
  storage: {
    /** 自动清理多少天以前的：0 = 不自动清理 */
    autoCleanDays: number;
    autoCleanTargets: StorageTarget[];
    /** 存储总量上限（GB）：0 = 不限。超过时自动删最旧的、没被用户留下的，删到上限的九成以下 */
    maxTotalGb?: number;
  };
}

/** 软件图标的几款配色（和 settings.rs 的 APP_ICONS 一致）。default = 跟着安装包里的默认图标走 */
export const APP_ICONS = ['default', 'blue', 'black', 'white', 'classic', 'orange', 'pink', 'gray', 'wine'] as const;
export type AppIconId = (typeof APP_ICONS)[number];

/** 验证码：输入框旁边提示的小条。打码、自动删这些老设置还在 `clipboard` 里 */
export interface CodeSettings {
  /** 总开关；关了照旧进剪贴板，只是不弹小条 */
  hintEnabled: boolean;
  /** 提示短信里的验证码（iPhone 转发来的、手机发来的、别的电脑同步来的短信）。macOS 26 起默认关：系统自己会弹 */
  hintSms: boolean;
  /** 提示邮件里的验证码（自己连着邮箱读到的、别的电脑同步来的邮件） */
  hintMail: boolean;
  /** 提示两步验证的验证码 */
  hintTotp: boolean;
  /** 先用星号盖住，点眼睛才显示 */
  hintMask: boolean;
  /** 鼠标停在输入框上（没点进去）也提示 */
  hintHover: boolean;
  /** 不提示的网站 / 程序，都是小写，新加的在最后（后端最多留 200 个，超了丢最早的） */
  blockedSites: string[];
}

/** 设置 → 存储里能清理的几类 */
export type StorageTarget = 'clipboard' | 'screenshots' | 'ocr' | 'ai' | 'logs';
export interface StorageUsage {
  key: StorageTarget;
  bytes: number;
  /** 记录条数（日志是文件数） */
  count: number;
}
export interface CleanResult {
  removed: number;
  freedBytes: number;
}

export interface UpdateChanges {
  added: string[];
  fixed: string[];
  improved: string[];
}

export interface UpdateInfo {
  version: string;
  date: string | null;
  changes: UpdateChanges;
  changesEn: UpdateChanges | null;
  notes: string | null;
  size: number | null;
}

export interface UpdateStatus {
  current: string;
  checking: boolean;
  lastCheck: number | null;
  error: string | null;
  available: UpdateInfo | null;
  phase: UpdatePhase;
  /** 0–1；不知道总大小时是 null */
  progress: number | null;
  /** 下载、换成新版本时出的错（上面的 error 只管检查） */
  downloadError: string | null;
  /** 这次下载是用户点的，不是自动更新起的 */
  byUser: boolean;
  /** 有值 = 这份程序不能自己换新，只能去下载页 */
  manualReason: string | null;
  /** 侧栏那一行显示不显示。只由后端算，页面不自己判断 */
  sidebar: boolean;
}

/** 更新走到哪一步了。ready = 下好了，等用户点「重启更新」；applying = 点了，正在换 */
export type UpdatePhase = 'idle' | 'available' | 'downloading' | 'failed' | 'ready' | 'applying';

/** 点了「重启更新」被挡住：busy = 等做完再点；unsaved = 会丢东西，点头才继续（一行一条） */
export interface UpdateBlocked {
  kind: 'busy' | 'unsaved';
  what: string;
}

/** 多端同步（规格 09）。密码不在这里（在 Rust 那边加密保存）。 */
export interface SyncSettings {
  /** 空 = 计算机名 */
  deviceName: string;
  lanEnabled: boolean;
  lanPort: number;
  webEnabled: boolean;
  webdavEnabled: boolean;
  webdavUrl: string;
  webdavUser: string;
  webdavFolder: string;
  webdavInterval: number;
  sendImages: boolean;
  maxImageMb: number;
  autoWrite: boolean;
}

export interface SyncPeer {
  deviceId: string;
  name: string;
  platform: string;
  kind: 'desktop' | 'web';
  role: 'member' | 'host';
  address: string | null;
  code: string | null;
  lastSeen: number | null;
  createdAt: number;
  online: boolean;
}

export interface SyncPairRequest {
  id: string;
  name: string;
  platform: string;
  kind: 'desktop' | 'web';
  /** 电脑之间配对的 4 位核对数字 */
  sas: string | null;
  address: string;
}

export interface SyncStatus {
  deviceId: string;
  deviceName: string;
  defaultName: string;
  platform: string;
  code: string;
  lanMode: 'off' | 'host' | 'member';
  lanError: string | null;
  port: number | null;
  urls: string[];
  members: SyncPeer[];
  host: SyncPeer | null;
  hostStatus: { online: boolean; address: string | null; error: string | null } | null;
  pending: SyncPairRequest[];
  join: { phase: '' | 'idle' | 'searching' | 'waiting' | 'done' | 'error'; sas: string | null; hostName: string | null; error: string | null };
  webdav: { configured: boolean; running: boolean; lastSync: number | null; error: string | null };
}

export interface DavDevice {
  deviceId: string;
  name: string;
  platform: string;
  lastSeen: number;
}

export interface PopupStyle {
  /** 宽、高都是面板本身的，不含窗口四周留给阴影的边 */
  width: number;
  /** 最高多高，译文短时会矮一些；0 = 自动 */
  height: number;
  fontSize: number;
  opacity: number;
  radius: number;
  showSource: boolean;
  /** 问 AI 时对话区怎么出来 */
  aiLayout: 'drawer' | 'side';
  /** 抽屉里的对话最高多高，再长就在里面滚 */
  drawerHeight: number;
  /** 毛玻璃 */
  blur: boolean;
}

/** 截图工具条最右边那一组里的按钮 */
/** upload：上传到图床并复制链接（没设置上传接口时不显示） */
export type TailAction = 'undo' | 'save' | 'upload' | 'pin' | 'cancel' | 'done';
export const TAIL_ACTIONS: TailAction[] = ['undo', 'save', 'upload', 'pin', 'cancel', 'done'];
/** 中间那一组（自动打码不在这儿，在「马赛克」的二级菜单里） */
export type MidAction = 'ocr' | 'translate' | 'qr' | 'table' | 'formula' | 'ai' | 'longshot' | 'collage' | 'gif' | 'video';
/** 中间那一组新装时的顺序（二维码、表格、公式在「识别」组里）。和 settings.rs 的 DEFAULT_ACTIONS 一致，要改一起改 */
export const MID_ACTIONS: string[] = ['ocr', 'translate', 'group:recognize', 'ai', 'longshot', 'collage', 'record'];
/** 新装和恢复默认时使用，同步 settings.rs 的 DEFAULT_TOOLS、default_groups。 */
export const DEFAULT_TOOLS = ['rect', 'ellipse', 'arrow', 'pen', 'group:markers', 'mosaic', 'text', 'eraser'];
export const DEFAULT_GROUPS = [
  { id: 'recognize', name: '', items: ['qr', 'table', 'formula'] },
  { id: 'markers', name: '', items: ['highlight', 'counter', 'measure', 'watermark', 'template'] },
];
/** 绘制工具 */
export type ToolId = 'rect' | 'ellipse' | 'arrow' | 'pen' | 'highlight' | 'counter' | 'mosaic' | 'text' | 'measure' | 'watermark' | 'template' | 'eraser';
export const TOOL_ORDER: ToolId[] = ['rect', 'ellipse', 'arrow', 'pen', 'highlight', 'counter', 'mosaic', 'text', 'measure', 'watermark', 'template', 'eraser'];

export interface FrameStyle {
  /** 'accent' = 跟随主题色，否则 #RRGGBB */
  color: string;
  width: number;
  /** corners = 只画四个角 */
  style: 'solid' | 'dashed' | 'dotted' | 'corners';
  radius: number;
  /** 四条边中间的拖柄：bar = 小圆条，halfBar = 半圆条（只露出框外的一半），dot = 小圆点（四个角一直是圆点） */
  handles: HandleStyle;
}

export type HandleStyle = 'bar' | 'halfBar' | 'dot';

/** 多选框拼图：框和框之间空出来的地方怎么填。只有一个框时都不起作用 */
export interface CollageSettings {
  fill: 'transparent' | 'color';
  /** 底色 #RRGGBB（fill = color 时用） */
  color: string;
  /** 四周多留一圈（逻辑像素，0–64），颜色和空处一样 */
  padding: number;
}

/** 多选框拼图里的一块（本屏局部物理坐标），随 `capture_finish` 传给后端。shape：自由画的轮廓，矩形的为 null */
export interface CollageFrame {
  rect: PhysicalRect;
  shape: [number, number][] | null;
}

export type RedactLevel = 'low' | 'medium' | 'high';

export interface CaptureSettings {
  maskOpacity: number;
  ocrMaskOpacity: number;
  ocrInstant: boolean;
  instantAction: 'select' | 'copy' | 'save';
  instantCursor: boolean;
  /** Windows：截图开始那一下用 WGC 抓（画面更准，多占内存） */
  accurateGrab: boolean;
  gifFps: number;
  gifCursor: boolean;
  frame: FrameStyle;
  ocrFrame: FrameStyle;
  showMagnifier: boolean;
  colorFormat: 'hex' | 'rgb' | 'hsl';
  detectWindows: boolean;
  detectChildWindows: boolean;
  /** 窗口里的元素框到多细：block = 只框大块 | element = 连单元格、按钮都框 */
  elementLevel: 'block' | 'element';
  /** 截图时自动识别画面里的二维码 / 条码 */
  autoScanCodes: boolean;
  /** 识别出的表格 / 公式盖在原处之后原图怎么看：side = 摆在选区左边 | toggle = 小条上点按钮切换 */
  /** 录屏（录制准备）时选区框的拖柄，和截图的分开设 */
  recordHandles: HandleStyle;
  inplaceOriginal: 'side' | 'toggle';
  snapThreshold: number;
  rightClick: 'none' | 'exit' | 'cancelSelection';
  /** 截图工具条三组按钮各自的顺序：绘制工具、识字翻译那一组、最右边那一组 */
  toolbarTools: string[];
  /** 工具条上隐藏的按钮（设置里点图标切换） */
  toolbarHidden?: string[];
  /** 可以有按钮组（`group:组名`） */
  toolbarActions: string[];
  toolbarOrder: TailAction[];
  /** 按钮组：几个按钮合成工具条上的一个，点一下弹出二级工具条 */
  toolbarGroups?: { id: string; name: string; items: string[] }[];
  /** 截图工具条的样子：glass = 半透明玻璃条 | frosted = 磨砂玻璃 | flat = 扁平（不透明、不模糊） */
  toolbarStyle: 'glass' | 'frosted' | 'flat';
  finishAction: 'copy' | 'copyAndSave';
  saveToLibrary: boolean;
  saveDirectory: string | null;
  fileNameTemplate: string;
  imageFormat: 'png' | 'jpg';
  jpgQuality: number;
  /** 各档可以独立选择目标。档位改变识别范围，遮挡方式仍由马赛克工具决定。 */
  redactLevel: RedactLevel;
  redactProfiles: Record<RedactLevel, string[]>;
  /** 多选框拼图 */
  collage: CollageSettings;
  /** 截图上传（自定义 HTTP 图床）；令牌不在这里，在密钥表里 */
  upload: UploadSettings;
}

export interface VisualCapabilities {
  glass: boolean;
  backdrop: 'mica' | 'none';
  /** macOS 浮动面板的背板是液态玻璃（否则是经典毛玻璃） */
  liquidGlass: boolean;
  darkMode: boolean;
  reducedMotion: boolean;
  transparencyEnabled: boolean;
  powerSaver: boolean;
}

export type HotkeyAction = 'capture' | 'longshot' | 'ocr' | 'clipboard' | 'translate' | 'instant' | 'ai' | 'pinClipboard' | 'inputTranslate' | 'pasteNext' | 'record';

export interface HotkeyStatus {
  action: HotkeyAction;
  accelerator: string;
  ok: boolean;
  error: string | null;
}

export interface SecretsStatus {
  deepl: string | null;
  openai: string | null;
}

export interface EngineStatus {
  rapid: boolean;
  rapidRunning: boolean;
  system: boolean;
  /** PaddleOCR：这台电脑能不能用、下载了没有、要下多少字节 */
  paddleSupported: boolean;
  paddle: boolean;
  paddleSize: number;
  paddleDownload: PaddleDownload;
  /** 本地公式识别：这台电脑能不能用、下载了没有、要下多少字节、下载进度 */
  latexSupported: boolean;
  latex: boolean;
  latexSize: number;
  latexDownload: PaddleDownload;
}

/** PaddleOCR 引擎下载进度 */
export interface PaddleDownload {
  stage: 'downloading' | 'extracting' | null;
  progress: number | null;
  error: string | null;
}

export interface Permissions {
  /** 屏幕录制：没有就截不到别的程序的窗口 */
  screenCapture: boolean | null;
  /** 辅助功能：模拟粘贴 / 复制、全局拦截按键 */
  accessibility: boolean | null;
  /** 完全磁盘访问：读「信息」里的短信（短信验证码） */
  fullDiskAccess: boolean | null;
}

export interface AppInfo {
  version: string;
  dataDir: string;
  saveDir: string;
  ocr: EngineStatus;
  dataBytes: number;
  /** 默认的数据位置（和 dataDir 不一样 = 用户改过） */
  defaultDataDir: string;
  /** 上次启动搬数据位置失败的原因 */
  relocateError: string | null;
}

// ───────────────────────── 截图 ─────────────────────────

export type CaptureIntent = 'normal' | 'ocr' | 'longshot' | 'translate';
export type FinishAction = 'copy' | 'arrange' | 'save' | 'pin' | 'ocr' | 'translate' | 'longshot' | 'ai' | 'gif' | 'video' | 'record' | 'upload';

export interface SessionInfo {
  sessionId: number;
  intent: CaptureIntent;
  monitor: MonitorInfo;
  imageUrlId: string;
  windows: WindowInfo[];
  cursor: [number, number] | null;
  hasFocus: boolean;
  /** 录制中开的截图（录 DATO 自己的操作）：工具条上不放录制、长截图 */
  recording: boolean;
  settings: CaptureSettings;
}

/** GIF 录制开始 / 结束（rect 是本屏局部物理坐标） */
export interface GifStateEvent {
  active: boolean;
  monitorId: number;
  rect: PhysicalRect;
  /** 录完回到录制准备（active = false 时）：录制框留在 rect */
  prep: boolean;
}

export interface GifProgress {
  elapsedMs: number;
  maxMs: number;
  frames: number;
}

export interface LongshotStateEvent {
  active: boolean;
  monitorId: number;
  rect: PhysicalRect;
}

export type LongshotStatus = 'first' | 'added' | 'revisited' | 'bottom' | 'failed' | 'toolong' | 'undone';

export interface LongshotProgress {
  frames: number;
  width: number;
  height: number;
  status: LongshotStatus;
  failures: number;
  previewVersion: number;
  seam: number | null;
  /** 最近一次拼在最前面（往上滚） */
  up: boolean;
  /** 固定头部、尾部在预览图里的高度（预览像素） */
  header: number;
  footer: number;
}

/** 逐帧报的视口伸出量（预览像素），基于 previewVersion 那版预览图 */
export interface LongshotLive {
  previewVersion: number;
  liveVersion: number;
  up: number;
  down: number;
}

export type LongshotAutoSpeed = 'slow' | 'medium' | 'fast';

/** 长截图自动滚动停下的原因 */
export type LongshotAutoReason = 'user' | 'bottom' | 'noeffect' | 'lost' | 'full' | 'permission' | 'error';

/** 长截图自动滚动开了 / 停了 */
export interface LongshotAuto {
  running: boolean;
  /** 开了但还要等这么久才滚第一步（毫秒） */
  delayMs: number;
  reason: LongshotAutoReason | null;
}

/** 识别出来的一个二维码 / 条码，位置按物理像素 */
export interface ScannedCode {
  kind: string;
  /** 码里的字。两步验证的这里是空的：原文里就是密钥，后端不给页面 */
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** 是两步验证的二维码：名字在这里，加的时候交 token */
  otp?: OtpScan;
}

/** 二维码里的两步验证（后端 `totp::OtpView`）。密钥留在后端，十分钟内拿 `token` 去加 */
export interface OtpScan {
  token: string;
  entries: OtpEntry[];
  /** 认得出、但加不进来的，和为什么 */
  skipped: { name: string; reason: string }[];
  /** 谷歌验证器导出的分了好几张：[第几张, 共几张]。这里面有好几张时没有，看 `missing` */
  batch?: [number, number];
  /** 分了好几张的，这里面少了第几张（从 1 数）、一共几张。不缺就没有 */
  missing?: { pages: number[]; total: number }[];
}
/** 从图片里认的结果（后端 `totp::images::Found`） */
export interface OtpFound {
  /** 认到的；一个都没有是 null */
  scan: OtpScan | null;
  failed: OtpFailed[];
}
/** 没认出来的一张和原因。粘贴的图没有名字，是空的 */
export interface OtpFailed {
  name: string;
  why: 'notImage' | 'tooBig' | 'unreadable' | 'heic' | 'noCode' | 'otherCode' | 'tooMany';
}
/** 往主窗口拖文件：一共几个、看着像图片的几个（路径留在后端）。拖的不是文件时 `files` 是 0 */
export interface TotpDrag {
  kind: 'enter' | 'leave' | 'drop';
  files: number;
  images: number;
}
export interface OtpEntry {
  issuer: string;
  account: string;
  kind: TotpKind;
  digits: number;
  period: number;
  /** 已经加过了 */
  duplicate: boolean;
  /** 猜它用在哪些网站 */
  hosts: string[];
}

/** 按时间变 / 按一次变一次 */
export type TotpKind = 'totp' | 'hotp';

/** 两步验证的一条（后端 `totp::Brief`），不含密钥和验证码 */
export interface TotpAccount {
  id: number;
  issuer: string;
  account: string;
  kind: TotpKind;
  digits: number;
  period: number;
  hosts: string[];
  apps: string[];
  /** 这台电脑打不开它的密钥 */
  locked: boolean;
  lastUsedAt: number | null;
  deletedAt: number | null;
}
export interface TotpList {
  items: TotpAccount[];
  /** 「最近删除」，留 30 天 */
  trash: TotpAccount[];
  /** 有打不开的，而且是系统这会儿不肯给密钥（钥匙串弹框里点了拒绝），还能再试 */
  refused: boolean;
  /** 导出过备份文件没有；`stale` = 导出之后又加了新的 */
  backup: 'none' | 'stale' | 'ok';
}
/** 用户点了「显示」的那一条的当前验证码。`validUntilMs` 是到哪一刻换下一个，按次数的没有 */
export interface TotpCode {
  id: number;
  code: string;
  validUntilMs: number | null;
}
export interface TotpAddResult {
  ids: number[];
  added: number;
  existing: number;
}
/** 输入框旁边的验证码小条要显示什么（后端 `code_hint::View`）。只有名字，没有验证码 */
export interface CodeHint {
  /** 第几次弹出的，之后每个命令都要带上 */
  token: number;
  /** 小条四周给阴影留的边 */
  margin: number;
  /** 现在是哪个网站 / 程序 */
  place: string;
  isApp: boolean;
  /** 输入框嵌在谁家的网页里（和 `place` 不是一家时才有） */
  framed: string | null;
  /** 列出对得上的 / 收到的码是给别的网站的 / 没给这里存过 */
  kind: 'choices' | 'bound' | 'unmatched';
  items: CodeHintItem[];
  bound: string | null;
  /** 先用星号盖住 */
  mask: boolean;
}
export interface CodeHintItem {
  /** `t:3` 两步验证，`r:5` 收到的 */
  id: string;
  title: string;
  subtitle: string;
  digits: number;
  /** 两步验证：多久换一个。收到的是 null */
  periodSecs: number | null;
  /** 收到的：什么时候收到、到什么时候 */
  atMs: number | null;
  untilMs: number | null;
  /** 从「选一个…」里挑的：它平时用在哪个网站（和现在这个不是一家） */
  usual: string | null;
}

/** 手动输入的一条 */
export interface TotpManual {
  issuer: string;
  account: string;
  secret: string;
  kind: TotpKind;
  algorithm: 'SHA1' | 'SHA256' | 'SHA512';
  digits: number;
  period: number;
  counter: number;
  hosts: string[];
}

/** 贴图里识别出来的一段文字，外接框按图片物理像素 */
export interface PinText {
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 贴图的四个角（拖它等比缩放） */
export type PinCorner = 'nw' | 'ne' | 'sw' | 'se';

/** 贴图现在的样子。位置、大小、动画都由 Rust 管（pin_live.rs），页面照着摆上面的文字层和按钮 */
export interface PinState {
  /** 原始大小的几倍 */
  zoom: number;
  opacity: number;
  /** 鼠标穿透中 */
  through: boolean;
  /** 收成小圆点了 */
  collapsed: boolean;
  /** 正在缩放：这时大小一直在变，上面的东西先藏起来 */
  zooming: boolean;
  /** 正在淡出，马上就关 */
  closing: boolean;
  /** 图片由原生图层画着；false = 页面自己画 */
  native: boolean;
  /** 图片（收起时是小圆点）在窗口里的位置和大小，CSS 像素 */
  x: number;
  y: number;
  width: number;
  height: number;
  /** 这次变化要不要亮一下读数 */
  hud: 'zoom' | 'opacity' | null;
  /** 读数放在窗口里的哪，CSS 像素；null = 图的左上角 */
  hudAt: [number, number] | null;
}

export interface PinInfo {
  imageId: string;
  /** 图片物理像素 */
  width: number;
  height: number;
  /** 图里没有透明的地方 */
  opaque: boolean;
  margin: number;
  state: PinState;
}

export interface EditorDoc {
  id: string;
  imageId: string;
  width: number;
  height: number;
  screenshotId: number | null;
  /** 图自己是按几倍截的（和窗口在哪块屏上无关）；手机截图、别处来的图说不清，是 null */
  scale: number | null;
  collage?: EditorCollage;
  previousId?: string | null;
}

export interface EditorCollage {
  pieces: { imageId: string; rect: PhysicalRect }[];
  fill: [number, number, number, number];
  /** 这里已是物理像素，移动到不同缩放的屏幕也不再乘倍率 */
  padding: number;
}

export type EditorAction = 'copy' | 'save' | 'pin' | 'ocr' | 'translate' | 'ai' | 'upload' | 'annotate' | 'collage' | 'cancelCollage';

// ───────────────────────── 剪贴板 ─────────────────────────

export type ClipType = 'text' | 'link' | 'color' | 'image' | 'files' | 'otp';

export interface ClipItem {
  id: number;
  type: ClipType;
  preview: string | null;
  hasHtml: boolean;
  filePath: string | null;
  thumbPath: string | null;
  files: string[];
  charCount: number | null;
  sizeBytes: number | null;
  width: number | null;
  height: number | null;
  sourceApp: string | null;
  sourceIcon: string | null;
  truncated: boolean;
  /** 从别的设备同步来的 */
  remote: boolean;
  pinned: boolean;
  favorite: boolean;
  note: string | null;
  groupId: number | null;
  createdAt: number;
  lastUsedAt: number;
  /** 验证码（type = otp）所在的短信原文 */
  originText: string | null;
  /** 来自哪种设备：iphone | ipad | android | mac | macbook | pc | laptop | apple（通用剪贴板） */
  deviceKind: string | null;
  /** 隐藏内容（密码管理器复制的）：打码显示，按住眼睛才显示 */
  concealed: boolean;
  /** 常用片段（不在历史里） */
  snippet: boolean;
  /** 片段的标题 */
  snippetTitle: string | null;
}

export interface ClipDetail extends ClipItem {
  contentText: string | null;
  contentHtml: string | null;
  contentRtf: string | null;
  sourceAppPath: string | null;
}

export interface ClipQuery {
  keyword?: string;
  kinds?: ClipType[];
  pinnedOnly?: boolean;
  favoriteOnly?: boolean;
  groupId?: number | null;
  /** 只要从这个应用复制来的 */
  app?: string | null;
  /** 最后使用时间在 [since, until) 里（毫秒） */
  since?: number | null;
  until?: number | null;
  cursor?: string | null;
  limit: number;
  /** 只要常用片段（按用户排的顺序，不分页） */
  snippets?: boolean;
  /** 隐藏内容也要（`clipboard.query` 默认带上；后台调用方默认不要） */
  includeConcealed?: boolean;
}

export interface ClipPage {
  items: ClipItem[];
  nextCursor: string | null;
}

export interface ClipStats {
  total: number;
  pinned: number;
  favorite: number;
  /** 常用片段有几条（不算在 total 里） */
  snippets: number;
}

/** 剪贴板的临时状态：暂停记录、顺序粘贴的队列（事件 clipboard-status） */
export interface ClipStatus {
  paused: boolean;
  /** 暂停到什么时候（毫秒）；一直暂停到恢复是 null */
  pausedUntil: number | null;
  /** 顺序粘贴的队列里还剩几条 */
  queue: number;
}

/** 历史里出现过的来源应用（筛选面板"应用"一节） */
export interface ClipSourceApp {
  name: string;
  icon: string | null;
  count: number;
}

export interface ClipGroup {
  id: number;
  name: string;
  color: string | null;
  count: number;
}

// ───────────────────────── 截图库 ─────────────────────────

export interface Shot {
  id: number;
  filePath: string;
  thumbPath: string | null;
  width: number;
  height: number;
  sizeBytes: number;
  kind: 'normal' | 'longshot' | 'gif';
  sourceApp: string | null;
  ocrText: string | null;
  hasAnnotations: boolean;
  favorite: boolean;
  note: string | null;
  createdAt: number;
}

export interface ShotQuery {
  keyword?: string;
  favoriteOnly?: boolean;
  kind?: string | null;
  cursor?: string | null;
  limit: number;
}

export interface ShotPage {
  items: Shot[];
  nextCursor: string | null;
  total: number;
}

// ───────────────────────── 识字 / 翻译 ─────────────────────────

export interface OcrBlock {
  text: string;
  box: [[number, number], [number, number], [number, number], [number, number]];
  score: number;
}

export interface BoxRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface OcrLine {
  text: string;
  bbox: BoxRect;
  blockIndices: number[];
}

export interface OcrParagraph {
  text: string;
  lines: OcrLine[];
  bbox: BoxRect;
  blockIndices: number[];
}

export interface OcrResult {
  blocks: OcrBlock[];
  paragraphs: OcrParagraph[];
  plainText: string;
  rawText: string;
  engine: string;
  elapsedMs: number;
}

export interface OcrJob {
  id: string;
  status: 'running' | 'done' | 'error';
  imagePath: string;
  width: number;
  height: number;
  translate: boolean;
  recordId: number | null;
  result: OcrResult | null;
  error: string | null;
  /** 识别完已经自动复制到剪贴板 */
  copied: boolean;
}

export interface OcrRecordSummary {
  id: number;
  imagePath: string | null;
  width: number | null;
  height: number | null;
  engine: string;
  preview: string;
  charCount: number;
  elapsedMs: number | null;
  createdAt: number;
}

export interface OcrPage {
  items: OcrRecordSummary[];
  total: number;
}

/** 批量识字没识别成功的一项（第几页 / 共几页，从 1 起；图片、整个文件打不开时为空） */
export interface OcrBatchError {
  file: string;
  page: number | null;
  pages: number | null;
  message: string;
}

/** 批量识字的进度（对应 `ocr::batch::BatchProgress`） */
export interface OcrBatchProgress {
  id: string;
  status: 'preparing' | 'running' | 'done' | 'cancelled';
  cancelling: boolean;
  fileCount: number;
  /** 正在处理第几个文件（从 1 起，还没开始是 0） */
  fileIndex: number;
  currentFile: string | null;
  currentPage: number | null;
  currentPages: number | null;
  /** 一共几项（图片一张算一项、PDF 一页算一项）、处理了几项 */
  total: number;
  done: number;
  succeeded: number;
  failed: number;
  chars: number;
  errors: OcrBatchError[];
  notices: string[];
  exportable: boolean;
}

/** 往主窗口拖文件（只给能识别的文件个数，路径留在后端） */
export interface OcrBatchDrag {
  kind: 'enter' | 'leave' | 'drop';
  count: number;
}

export interface TranslateRequest {
  text: string;
  from?: string | null;
  to?: string | null;
  provider?: string | null;
  /** 不读缓存（设置里的「检测」） */
  fresh?: boolean;
  /** 用户点了重试：刚失败、正歇着的源也马上再试 */
  retry?: boolean;
  /** 多源卡片的自动请求。已被服务明确拒绝时暂缓，手动重试不受影响 */
  parallel?: boolean;
}

export interface TranslateResult {
  text: string;
  from: string;
  to: string;
  provider: string;
  cached: boolean;
}

// ───────────────────────── AI 对话 ─────────────────────────

export interface AiProvider {
  id: string;
  name: string;
  /** antigravity = 本机的 Antigravity CLI，不用填地址和密钥 */
  kind: 'openai' | 'anthropic' | 'antigravity';
  baseUrl: string;
  /** 用户从"检测模型"结果里挑出来要用的 */
  models: string[];
  enabled: boolean;
}

/** 本机的 Antigravity CLI（`agy`）装了没有、登录了没有 */
export interface AntigravityStatus {
  installed: boolean;
  version: string | null;
  loggedIn: boolean;
}

export interface QuickPrompt {
  id: string;
  label: string;
  /** {text} 换成上下文文字 */
  prompt: string;
}

export interface AiSettings {
  providers: AiProvider[];
  /** 服务商id/模型名 */
  defaultModel: string;
  /** 识别表格 / 公式（AI 看图）用的模型，`服务商id/模型名`；空 = 跟默认模型一样 */
  visionModel: string;
  systemPrompt: string;
  temperature: number;
  maxTokens: number;
  thinking: ThinkingLevel;
  quickPrompts: QuickPrompt[];
  /** 对话自动存进历史；关掉只是不再存，已有的不删 */
  saveHistory: boolean;
  /** 历史对话留多少天（按最后聊的时间），0 = 一直留着 */
  historyDays: number;
  panel: {
    fontSize: number;
    /** 划词面板侧边模式的大小；独立窗口没记过大小时也用它 */
    width: number;
    height: number;
    /** 独立窗口被用户拖成多大，0 = 还没记过 */
    windowWidth: number;
    windowHeight: number;
    layout: 'bubble' | 'plain';
  };
}

/** 思考深度：auto = 不指定，用模型自己的默认 */
export type ThinkingLevel = 'auto' | 'low' | 'medium' | 'high' | 'max';
export const THINKING_LEVELS: ThinkingLevel[] = ['auto', 'low', 'medium', 'high', 'max'];

/** w / h 用来先占好位置（图加载出来时列表不跳）、判断是不是长图；旧历史里没有 */
export type ChatImage = { w?: number; h?: number } & ({ kind: 'store'; id: string } | { kind: 'file'; path: string });

/** 跟着第一条提问一起带上的文字：选中的文字、识字结果、剪贴板里的一条 */
export interface ChatQuote {
  text: string;
  source?: AiContext['source'];
}

/** 输入框里打了一半、还没发出去的：字和加的图 */
export interface ChatDraft {
  input: string;
  images: ChatImage[];
}

export interface ChatMessage {
  role: 'user' | 'assistant';
  content: string;
  images?: ChatImage[];
}

export interface ChatRequest {
  id: string;
  model?: string | null;
  messages: ChatMessage[];
  thinking?: ThinkingLevel;
}

export type ChatEvent =
  | { type: 'start'; model: string }
  | { type: 'delta'; text: string }
  | { type: 'reasoning'; text: string }
  | { type: 'notice'; message: string }
  | { type: 'done' }
  /** message 是一句人话；detail 是服务给的原文（`401 Unauthorized: …`），没有就不带 */
  | { type: 'error'; code: ChatErrorCode; message: string; detail?: string };

/**
 * 对话失败的原因，决定报错下面给什么按钮。offline = 开着离线模式；network = 连不上或超时；
 * setup = 还没发出去就不行，要去设置里处理（没有可用的模型、读不到密钥、本机的 Antigravity 没装或没登录）
 */
export type ChatErrorCode = 'auth' | 'not_found' | 'rate' | 'service' | 'network' | 'offline' | 'setup' | 'other';

export interface AiContext {
  text?: string | null;
  images: ChatImage[];
  source: 'selection' | 'ocr' | 'capture' | 'free';
  /** 已有的对话（挪到独立窗口时带过去） */
  history?: ChatTurn[];
  /** 带过来的对话在历史里是哪一段（接着存进同一段） */
  chatId?: string | null;
  /** 还没发出去的草稿（从划词面板挪到独立窗口时带过去） */
  draft?: ChatDraft | null;
  seq: number;
  /** 打开时窗口已经在屏幕上：只带了图的话，接着放进还没发出去的那份草稿 */
  append?: boolean;
}

/** 对话里的一条（AiChat 内部格式，跨窗口原样传递）。 */
export interface ChatTurn {
  id: string;
  role: 'user' | 'assistant';
  content: string;
  sent?: string;
  images?: ChatImage[];
  /** 这一问带着的文字（只有第一条提问会有） */
  quote?: ChatQuote;
  template?: string;
  model?: string;
  /** 模型的思考过程（服务给了才有） */
  reasoning?: string;
  /** 回答之外的一句提示 */
  notice?: string;
  /** 没答成：一句人话 */
  error?: string;
  errorCode?: ChatErrorCode;
  /** 服务给的原文，点「详情」才看 */
  errorDetail?: string;
  streaming?: boolean;
  /** 这一条是什么时候说的（毫秒），存历史用 */
  at?: number;
}

/** 对话在哪里聊的：独立窗口 / 划词面板 / 识字窗口 */
export type AiChatSource = 'window' | 'selection' | 'ocr';

/** 历史里存的一条消息（和 ChatTurn 对得上，图片都已是数据目录下的文件） */
export interface AiChatMessage {
  role: 'user' | 'assistant';
  content: string;
  sent?: string | null;
  reasoning?: string | null;
  images: ChatImage[];
  model?: string | null;
  error?: string | null;
  template?: string | null;
  at?: number | null;
}

export interface AiChatSummary {
  id: string;
  title: string;
  /** `服务商id/模型名` */
  model?: string | null;
  source: AiChatSource;
  messageCount: number;
  /** 最后一条的开头几个字 */
  preview: string;
  createdAt: number;
  updatedAt: number;
}

export interface AiChatDetail extends AiChatSummary {
  context?: { text?: string | null; images?: ChatImage[]; source?: AiContext['source'] } | null;
  messages: AiChatMessage[];
}

export interface AiChatPage {
  items: AiChatSummary[];
  total: number;
}

export interface SaveAiChat {
  id: string;
  model?: string | null;
  source: AiChatSource;
  context?: AiChatDetail['context'];
  messages: AiChatMessage[];
}

/** 翻译源的标识：内置的是固定的几个名字，用户自己添加的以 custom- 开头 */
export type ProviderId = string;

/** 用户自己添加的翻译。密钥不在这里（加密存在后端） */
export interface CustomTranslator {
  id: string;
  name: string;
  /** ai = OpenAI 兼容的模型接口 | deeplx = DeepLX 这类自建接口 | http = 自己描述的任意 HTTP 接口 */
  kind: 'ai' | 'deeplx' | 'http';
  url: string;
  model: string;
  prompt: string;
  headers: string;
  body: string;
  path: string;
}

/** 翻译源要用户填的一项（密钥、应用 ID、区域……） */
export interface ProviderField {
  key: string;
  label: string;
  secret: boolean;
  required: boolean;
  hint: string;
  /** 填过没有。填的是什么要另外问（translate.fieldValues） */
  set: boolean;
}

export interface ProviderInfo {
  id: ProviderId;
  name: string;
  free: boolean;
  /** 用户自己添加的；kind 是它的类型 */
  custom: boolean;
  kind: CustomTranslator['kind'] | null;
  /** 自填源要把必填的几项填了才算可用 */
  configured: boolean;
  enabled: boolean;
  /** 要用户填的几项和现在填没填 */
  fields: ProviderField[];
}

export interface ToastPayload {
  kind: 'success' | 'error' | 'info';
  message: string;
  /** 提示条上的按钮（后端 `wm::ToastAction`） */
  action?: ToastAction;
}

export type ToastAction =
  | 'openPermissions'
  | 'openTranslateSettings'
  | 'openOcrSettings'
  | 'openStorageSettings'
  | 'openSync'
  | 'openUpdate'
  | 'openLogs'
  | 'retryOcr'
  | 'blockCodeHintSite';

export interface ClipChanged {
  id: number;
  isNew: boolean;
}

/** 截图原位翻译的结果（坐标是本屏局部物理像素） */
export interface RegionTranslation {
  /** bold：原文是粗体（标题、表头），译文也用粗体 */
  blocks: { x: number; y: number; width: number; height: number; lineHeight: number; source: string; text: string; bold: boolean; fontSize: number }[];
  provider: string;
  from: string;
  to: string;
}

/** MCP 服务的状态（设置 → AI 工具） */
export interface McpStatus {
  running: boolean;
  url: string;
  token: string;
  error: string | null;
  /** 命令行桥接要用的程序路径 */
  command: string;
}

/** 剪贴板智能推荐的结果 */
export interface SmartSuggestion {
  /** 推荐的条目，最可能的在前；可能是空的 */
  items: ClipItem[];
  /** 模型给的一句理由（本机打分没有） */
  reason: string | null;
  /** 是 AI 模型挑的（false = 本机按词打分） */
  byAi: boolean;
  /** 看的是哪个应用 */
  app: string | null;
}

/** 邮箱验证码连哪个邮箱 */
export interface MailCodeSettings {
  enabled: boolean;
  /** qq | 163 | gmail | icloud | proton | custom */
  provider: string;
  address: string;
  /** 服务器地址，只有 custom 用 */
  host: string;
  /** 端口，custom 和 proton 用；0 = 默认 */
  port: number;
  /** tls | starttls，只有 custom 用 */
  security: string;
}

/** 邮箱验证码的连接状态 */
export type MailCodesStatus = (
  | { state: 'off' | 'incomplete' | 'offline' | 'connecting' | 'connected' }
  | { state: 'error'; message: string }
) & {
  /** 存没存密码（密码本身读不回来） */
  hasPassword: boolean;
};

/** 划词按钮的自定义玻璃：都是 0 ~ 100，默认值就是"液态玻璃"的样子 */
/** "小圆点"样式：颜色 #RRGGBB（空 = 强调色），白边开关 */
export interface PlainDot {
  color: string;
  border: boolean;
  /** 点的直径：8 / 10 / 12 / 14 */
  size: number;
}

/** 纯色划词圆点的配色：颜色 #RRGGBB，空 = 跟着深浅色主题 */
export interface SolidDot {
  background: string;
  icon: string;
  border: string;
  /** 边框粗细（0 ~ 4） */
  borderWidth: number;
  /** 阴影浓淡（0 ~ 100） */
  shadow: number;
}

export interface GlassTuning {
  dispersion: number;
  blur: number;
  refraction: number;
  magnify: number;
  veil: number;
  tint: number;
  highlight: number;
}

/** 截图界面里原位显示的表格的一格（坐标是选区图的像素） */
export interface LaidCell {
  row: number;
  col: number;
  rowSpan: number;
  colSpan: number;
  header: boolean;
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** 字所在的范围 [x, y, 宽, 高]；空格子没有 */
  textBox: [number, number, number, number] | null;
  /** textBox 是按字的墨迹量的（不是的话是识字框，比字大一圈） */
  byInk?: boolean;
  /** 笔画宽 ÷ 字号：粗体的按它选半粗还是全粗 */
  stroke?: number | null;
  /** 换过字的格子（AI 重新认过）：原图里那段字（墨迹框量的是它） */
  inkText?: string;
  /** 斜体 */
  italic?: boolean;
  /** 等宽字体（代码、终端里的表） */
  mono?: boolean;
  lines: number;
  /** 字号（像素）：按墨迹高换算 */
  fontPx: number;
  /** 墨迹中心比行框中心低多少（字号的倍数） */
  centerShift: number;
  color: string;
  background: string;
  bold: boolean;
  align: 'left' | 'center' | 'right';
}

/** 一块在选区图里的范围（物理像素） */
export interface RegionRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 原位识别出来的一张表。格子的坐标都是这张表所在那块（`rect`）里的物理像素 */
export interface CaptureTable {
  table: { width: number; height: number; rows: number; cols: number; cells: LaidCell[] };
  /** 字抹掉的底图（图片仓库里的编号，用 shotUrl 取，和 `rect` 一样大）；自己画的表没有底图 */
  background: string;
  /** 这张表在选区图里的范围 */
  rect: RegionRect;
  /** 自己画的表（AI 认出的行列和原位的格子对不上时）：铺在哪、线用什么颜色 */
  plain?: { x: number; y: number; width: number; height: number; line: string };
}

/** 选区里认出来的几张表（几张表、表和公式在一起时分开认），加上选区原图（摆在旁边对照） */
export interface CaptureTables {
  tables: CaptureTable[];
  source: string;
}

/** 选区里像公式的几块（表格不算）：范围、底色、字色，加上选区原图 */
export interface FormulaRegions {
  regions: { rect: RegionRect; background: string; color: string }[];
  source: string;
}

/** 选区的底色、字色和原图（原位显示公式用） */
export interface RegionStyle {
  background: string;
  color: string;
  source: string;
}

/** 录制视频（MP4）和 GIF 的设置；GIF 的帧率、录不录鼠标在 capture 里 */
export interface RecordSettings {
  resolution: 'original' | '1080p' | '720p';
  /** 视频画质 10–100，决定码率 */
  quality: number;
  codec: 'h264' | 'hevc';
  /** 系统声音、麦克风各存一条音轨 */
  separateAudioTracks: boolean;
  gifResolution: 'original' | '1080p' | '720p' | '480p';
  gifLoop: boolean;
  fps: 15 | 24 | 30 | 60;
  systemAudio: boolean;
  microphone: boolean;
  camera: boolean;
  cameraPosition: 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right';
  cameraSize: 'small' | 'medium' | 'large';
  maxSeconds: number;
  editBeforeSave: boolean;
  /** 录成什么（录制栏最左边选） */
  format: RecordFormat;
  /** 鼠标轨迹 / 点击涟漪的颜色 #rrggbb；空 = 不画 */
  trailColor: string;
  clickColor: string;
  mouseHighlight: boolean;
  mouseButtons: boolean;
  mouseScroll: boolean;
  /** 录制时把按下的键显示在画面角落 */
  keystrokes: boolean;
  /** 动图底下画进度条 / 播放时间 */
  progress: 'off' | 'bar' | 'time';
  /** 点开始后倒数几秒 */
  countdown: number;
  /** 摄像头画面左上角在选区里的位置（占选区宽高的比例）；null = 左下角 */
  cameraAt: [number, number] | null;
  cameraShape: 'circle' | 'square' | 'rounded';
  /** 摄像头画面大小（逻辑像素） */
  cameraPx: number;
  effects: RecordEffects;
  autoHideToolbar: boolean;
  notifyDone: boolean;
}

export type RecordFormat = 'mp4' | 'gif' | 'apng';

/** 录制效果的细节（录制栏「效果设置」） */
export interface RecordEffects {
  trailMs: number;
  keyboardPx: number;
  keyboardBg: string;
  keyboardFg: string;
  highlightRadius: number;
  highlightColor: string;
  progressColor: string;
}

export type MediaKind = 'microphone' | 'camera';
export type MediaAccess = 'granted' | 'denied' | 'notDetermined' | 'unsupported';
/** 摄像头现在能不能用：出得来画面 / 没有摄像头 / 没有权限 / 有设备但没有画面（被占用、镜头盖着） */
export type CameraProbe = 'ready' | 'noDevice' | 'denied' | 'noPicture';

/** 录完待剪辑的一段（GIF 或视频） */
export interface RecordEditInfo {
  id: number;
  format: RecordFormat;
  durationMs: number;
  width: number;
  height: number;
  /** 临时文件路径（视频用 asset 协议播放） */
  path: string;
  thumbs: { ms: number; url: string }[];
}

/** 自己画的右键菜单的一项（见 popmenu.rs）：图标是 lucide 图标的名字 */
export type PopItem =
  | { kind: 'item'; id: string; label: string; icon?: string; shortcut?: string; checked?: boolean; disabled?: boolean; danger?: boolean; submenu?: PopItem[] }
  | { kind: 'separator' }
  /** 一排小按钮（旋转、翻转这种一组小操作）：有 `text` 的显示文字（比如 50%），否则显示图标；`on` 是当前选中的那个 */
  | { kind: 'row'; label: string; items: { id: string; icon?: string; label: string; text?: string; on?: boolean }[] };

// ───────────────────────── 截图上传 / 自动打码 ─────────────────────────

export interface UploadKeyValue {
  key: string;
  value: string;
}

/** 设置 → 截图 → 上传：通用的 POST multipart 上传 */
export interface UploadSettings {
  /** 接口地址；空 = 没设置 */
  endpoint: string;
  /** 文件放在哪个表单字段里，默认 file */
  fileField: string;
  /** 额外的表单字段（值里可以写 {token}） */
  form: UploadKeyValue[];
  /** 请求头（值里可以写 {token}） */
  headers: UploadKeyValue[];
  /** 链接在返回 JSON 里的点号路径（data.url）；空 = 返回的整段文字就是链接 */
  urlPath: string;
}

/** 识字出来的一块字和外接框（自动打码用） */
export interface OcrTextBlock {
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** 和 text 的下标一一对应，只有字母、数字有（一段连着的共用一个框）。引擎不给时没有这一项 */
  chars?: ({ x: number; y: number; width: number; height: number } | null)[];
}

// ───────────────────────── 翻译记录 / 术语表 ─────────────────────────

/** 一条翻译记录。列表里的 source / result 是前 400 字的预览，`translateHistory.get` 拿全文 */
export interface TranslateHistoryItem {
  id: number;
  source: string;
  result: string;
  sourceChars: number;
  resultChars: number;
  from: string;
  to: string;
  provider: string;
  origin: 'selection' | 'input';
  /** 原文太长，只存了前两万字 */
  truncated: boolean;
  favorite: boolean;
  createdAt: number;
  updatedAt: number;
}

export interface TranslateHistoryPage {
  items: TranslateHistoryItem[];
  total: number;
}

export interface NewTranslateHistory {
  source: string;
  result: string;
  from: string;
  to: string;
  provider: string;
  origin: 'selection' | 'input';
}

/** 术语表的一条：原词 → 固定译法。lang 空 = 翻成什么语言都用；target 空 = 保持原词不翻 */
export interface GlossaryEntry {
  id: number;
  source: string;
  target: string;
  lang: string;
  caseSensitive: boolean;
  enabled: boolean;
  updatedAt: number;
}

export interface GlossaryInput {
  id?: number | null;
  source: string;
  target: string;
  lang: string;
  caseSensitive: boolean;
  enabled: boolean;
}

export interface GlossaryImportResult {
  added: number;
  updated: number;
  skipped: number;
}
