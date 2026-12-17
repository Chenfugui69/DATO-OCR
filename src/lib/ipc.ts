// 所有 Rust command 的类型安全封装。组件里禁止直接调 invoke（规格 01 §3）。

import { Channel, invoke } from '@tauri-apps/api/core';

import type { AiContext, AntigravityStatus, AppInfo, CaptureIntent, CaptureTables, ChatEvent, ChatRequest, ClipDetail, ClipGroup, ClipPage, ClipQuery, ClipSourceApp, ClipStats, ClipStatus, DavDevice, EditorAction, EditorDoc, EngineStatus, FinishAction, FormulaRegions, HotkeyStatus, MailCodeSettings, MailCodesStatus, McpStatus, MediaAccess, MediaKind, RecordEditInfo, OcrJob, RegionStyle, SmartSuggestion, OcrPage, Permissions, PhysicalRect, PinInfo, PinText, RegionRect, ScannedCode, ProviderInfo, RegionTranslation, SecretsStatus, SessionInfo, Settings, ShotPage, SyncStatus, UpdateStatus, ShotQuery, TranslateRequest, TranslateResult, VisualCapabilities,
  PopItem,
  ClipItem,
  CleanResult,
  StorageTarget,
  StorageUsage,
  ToastAction,
} from './types';
import type { AiChatDetail, AiChatPage, SaveAiChat } from './types';
import type { GlossaryEntry, GlossaryImportResult, GlossaryInput, NewTranslateHistory, TranslateHistoryItem, TranslateHistoryPage } from './types';
import type { OcrBatchProgress } from './types';

/** Rust 侧 AppError 的结构化形态。 */
export class AppError extends Error {
  constructor(
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

function normalize(err: unknown): AppError {
  if (err instanceof AppError) return err;
  if (err && typeof err === 'object' && 'message' in err) {
    const e = err as { code?: string; message: string };
    return new AppError(e.code ?? 'error', e.message);
  }
  return new AppError('error', String(err));
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (err) {
    throw normalize(err);
  }
}

/** 二进制请求：元数据走 x-meta 头（纯 ASCII JSON），正文是原始字节。 */
async function callRaw<T>(cmd: string, meta: unknown, body: Uint8Array): Promise<T> {
  try {
    return await invoke<T>(cmd, body, { headers: { 'x-meta': JSON.stringify(meta) } });
  } catch (err) {
    throw normalize(err);
  }
}

/** 前端异常写进 Rust 日志（隐藏窗口里的异常界面上看不见）。永不抛出。 */
export function reportError(scope: string, error: unknown): void {
  const message = error instanceof Error ? `${error.message}\n${error.stack ?? ''}` : String(error);
  invoke('report_error', { scope, message }).catch(() => undefined);
}

// ───────────────────────── 截图 ─────────────────────────

export const capture = {
  start: (intent: CaptureIntent) => call<void>('capture_start', { intent }),
  sessionInfo: (monitorId: number) => call<SessionInfo | null>('capture_session_info', { monitorId }),
  overlayReady: (sessionId: number, monitorId: number) =>
    call<void>('capture_overlay_ready', { sessionId, monitorId }),
  windowChildren: (handle: number) => call<PhysicalRect[]>('capture_window_children', { handle }),
  finish: (
    meta: {
      sessionId: number;
      monitorId: number;
      rect: PhysicalRect;
      action: FinishAction;
      annotationAt: [number, number] | null;
      /** 自由选区的轮廓（本屏局部物理坐标），普通矩形选区为 null */
      shape?: [number, number][] | null;
    },
    annotationPng: Uint8Array,
  ) => callRaw<void>('capture_finish', meta, annotationPng),
  cancel: (sessionId: number) => call<void>('capture_cancel', { sessionId }),
  /** 截图工具条底下垫 / 撤掉系统的毛玻璃。rect：工具条在窗口里的位置（物理像素 x, y, 宽, 高），null = 撤掉 */
  /** 截图原位翻译：识别选区文字、整批翻译，返回每段的位置和译文。
   *  onLines：识别完、开始翻译前收到要翻的每一行的位置（物理像素 x, y, 宽, 高） */
  translateRegion: (request: { sessionId: number; monitorId: number; rect: PhysicalRect }, onLines?: (lines: [number, number, number, number][]) => void) => {
    const channel = new Channel<[number, number, number, number][]>();
    if (onLines) channel.onmessage = onLines;
    return call<RegionTranslation>('capture_translate', { request, onLines: channel });
  },
  writeText: (text: string) => call<void>('clipboard_write_text', { text }),
  readText: () => call<string>('clipboard_read_text'),
  /** 同时写纯文本和 HTML（表格粘贴到 Excel / Word 时保留合并单元格） */
  writeRich: (text: string, html: string) => call<void>('clipboard_write_rich', { text, html }),
  /** 识别选区里的二维码 / 条码 */
  scanCodes: (sessionId: number, monitorId: number, rect: PhysicalRect) => call<ScannedCode[]>('capture_scan_codes', { sessionId, monitorId, rect }),
  /** 这个遮罩收到了点击 / 按键，可页面上没有截图会话：没在截图的话后端把它收起来 */
  strayOverlay: () => call<void>('capture_overlay_stray'),
  /** 鼠标（屏幕物理坐标）下面的界面元素，由里到外（macOS 辅助功能） */
  elementsAt: (handle: number, x: number, y: number) => call<{ rect: PhysicalRect; role: string }[]>('capture_elements_at', { handle, x, y }),
  /** 鼠标附近的界面元素（同一行的其他格、其他行……），先存着 */
  elementsNear: (handle: number, x: number, y: number) => call<{ rect: PhysicalRect; role: string }[]>('capture_elements_near', { handle, x, y }),
  /** 鼠标下的颜色贴到屏幕上（本屏局部物理坐标），截图随之结束 */
  pinColor: (sessionId: number, monitorId: number, x: number, y: number, rgb: [number, number, number]) =>
    call<void>('capture_pin_color', { sessionId, monitorId, x, y, rgb }),
  /** 选区识别成表格 / 公式（AI） */
  structure: (sessionId: number, monitorId: number, rect: PhysicalRect, kind: 'table' | 'formula', engine: 'local' | 'ai' = 'local') =>
    call<string>('capture_structure', { sessionId, monitorId, rect, kind, engine }),
  /** 选区里看起来有没有表格（格子线） */
  detectStructure: (sessionId: number, monitorId: number, rect: PhysicalRect) =>
    call<'table' | 'formula' | null>('capture_detect_structure', { sessionId, monitorId, rect }),
  /** 本地认出选区里的每张表，原位显示用：每格的位置、样式，字抹掉的底图和原图 */
  table: (sessionId: number, monitorId: number, rect: PhysicalRect) => call<CaptureTables>('capture_table', { sessionId, monitorId, rect }),
  /** 选区里像公式的几块（表格不算），每块分别交给 AI */
  formulaRegions: (sessionId: number, monitorId: number, rect: PhysicalRect) => call<FormulaRegions>('capture_formula_regions', { sessionId, monitorId, rect }),
  /** 选区的底色、字色和原图（原位显示公式用） */
  /** 记录现场（画面被挡住这类偶发问题）：真实画面、冻结的画面和页面状态存进日志文件夹，返回文件名开头 */
  recordGlitch: (sessionId: number, monitorId: number, page: string) => call<string>('capture_record_glitch', { sessionId, monitorId, page }),
  regionStyle: (sessionId: number, monitorId: number, rect: PhysicalRect) => call<RegionStyle>('capture_region_style', { sessionId, monitorId, rect }),
};

export const gif = {
  /** 录制准备、录制中能点的区域（本屏局部物理坐标），别处鼠标穿透 */
  setRegions: (regions: PhysicalRect[]) => call<void>('gif_set_regions', { regions }),
  /** 进 / 出录制准备：不压暗、露出真实桌面、遮罩只在控制条这些地方收鼠标 */
  prep: (sessionId: number, monitorId: number, on: boolean) => call<void>('capture_record_prep', { sessionId, monitorId, on }),
  /** 录制中遮罩能不能被录进去（选区里有演示标注、按键显示时要能） */
  setCapturable: (on: boolean) => call<void>('gif_set_capturable', { on }),
  finish: () => call<void>('gif_finish'),
  cancel: () => call<void>('gif_cancel'),
  /** 录制中拖了把手：录制区域挪到 rect（本屏局部物理坐标） */
  moveTo: (rect: PhysicalRect) => call<void>('gif_move_to', { rect }),
  /** 播放时间用的字形（页面画好传过去） */
  glyphs: (png: string, chars: string, xs: number[], widths: number[]) => call<void>('record_glyphs', { png, chars, xs, widths }),
};

export const record = {
  /** 待剪辑的那段录制 */
  editInfo: () => call<RecordEditInfo>('record_edit_info'),
  /** 按剪辑保存（导出要一会儿） */
  editSave: (id: number, startMs: number, endMs: number, speed: number) => call<void>('record_edit_save', { id, startMs, endMs, speed }),
  editDiscard: (id: number) => call<void>('record_edit_discard', { id }),
  /** 麦克风 / 摄像头的授权状态 */
  mediaAccess: (kind: MediaKind) => call<MediaAccess>('media_access', { kind }),
  /** 还没问过就弹系统授权框，等用户点完 */
  mediaRequest: (kind: MediaKind) => call<MediaAccess>('media_request', { kind }),
};

export const longshot = {
  setRegions: (regions: PhysicalRect[]) => call<void>('longshot_set_regions', { regions }),
  finish: () => call<void>('longshot_finish'),
  abort: () => call<void>('longshot_abort'),
  undo: () => call<void>('longshot_undo'),
  /** 自动滚动：开始（true）/ 暂停（false） */
  autoScroll: (on: boolean) => call<void>('longshot_auto_scroll', { on }),
};

export const pin = {
  info: (label: string) => call<PinInfo>('pin_info', { label }),
  /** 图画好了，可以显示窗口了 */
  ready: (label: string) => call<void>('pin_ready', { label }),
  close: (label: string) => call<void>('pin_close', { label }),
  setBounds: (x: number, y: number, width: number, height: number) => call<void>('pin_set_bounds', { x, y, width, height }),
  /** 贴图里的文字和位置（第一次要时才识别） */
  text: (label: string) => call<PinText[]>('pin_text', { label }),
  scanCodes: (label: string) => call<ScannedCode[]>('pin_scan_codes', { label }),
  /** 旋转 / 翻转，返回新的尺寸 */
  transform: (label: string, op: 'rotateCw' | 'rotateCcw' | 'flipH' | 'flipV') => call<PinInfo>('pin_transform', { label, op }),
  edit: (label: string) => call<void>('pin_edit', { label }),
  closeAll: () => call<void>('pin_close_all'),
  copy: (label: string) => call<void>('pin_copy', { label }),
  save: (label: string) => call<void>('pin_save', { label }),
  ocr: (label: string, translate: boolean) => call<void>('pin_ocr', { label, translate }),
  /** 贴图看起来是表格还是公式（右下角的小提示） */
  detectStructure: (label: string) => call<'table' | 'formula' | null>('pin_detect_structure', { label }),
  /** 贴图里的每张表：认出来、量好每格（原位盖在图上像 Excel 一样改） */
  table: (label: string) => call<CaptureTables>('pin_table', { label }),
  /** 贴图里像公式的几块（表格不算） */
  formulaRegions: (label: string) => call<FormulaRegions>('pin_formula_regions', { label }),
  /** AI 认表格 / 公式；给了 `rect` 只认图里那一块 */
  structure: (label: string, kind: 'table' | 'formula', rect?: RegionRect, engine: 'local' | 'ai' = 'local') =>
    call<string>('pin_structure', { label, kind, rect: rect ?? null, engine }),
  regionStyle: (label: string) => call<RegionStyle>('pin_region_style', { label }),
};

/** 自己画的右键菜单（贴图用）：单独一个小窗口，菜单项交过去，选了哪项发 `popmenu-select` 回来 */
export const popmenu = {
  open: (owner: string, items: PopItem[]) => call<void>('popmenu_open', { owner, items }),
  items: () => call<{ owner: string; items: PopItem[] } | null>('popmenu_items'),
  place: (width: number, height: number, margin: number) => call<void>('popmenu_place', { width, height, margin }),
  pick: (id: string) => call<void>('popmenu_pick', { id }),
  close: () => call<void>('popmenu_close'),
};

export const editor = {
  current: () => call<EditorDoc | null>('editor_current'),
  finish: (meta: { docId: string; action: EditorAction; annotationAt: [number, number] | null }, png: Uint8Array) =>
    callRaw<void>('editor_finish', meta, png),
  close: () => call<void>('editor_close'),
  openShot: (id: number) => call<void>('editor_open_shot', { id }),
};

// ───────────────────────── 剪贴板 ─────────────────────────

export const clipboard = {
  /** 把一条图片记录贴到屏幕上 */
  pinImage: (id: number) => call<void>('clipboard_pin_image', { id }),
  /** GIF 卡片预览：数据目录里那份副本的相对路径（早先的记录现在补一份） */
  gifPreview: (id: number) => call<string | null>('clipboard_gif_preview', { id }),
  /** 来源应用图标的主色：{图标路径: '#rrggbb'}，算不出的没有 */
  iconColors: (icons: string[]) => call<Record<string, string>>('clipboard_icon_colors', { icons }),
  /** 文件卡片的大图标（系统给这个文件的图标），取不到是 null */
  fileIcon: (path: string) => call<string | null>('clipboard_file_icon', { path }),
  /** 智能推荐：根据打开面板前在用的窗口挑出接下来最可能要粘贴的几条 */
  /** `ai = false`：本机打分（快）；`ai = true`：用刚才那份上下文让 AI 模型挑（慢一些） */
  smartSuggest: (ai: boolean) => call<SmartSuggestion>('clipboard_smart_suggest', { ai }),
  /** 邮箱验证码：连没连上、存没存密码 */
  mailCodesStatus: () => call<MailCodesStatus>('mail_codes_status'),
  /** 存邮箱密码（授权码）；null = 清掉 */
  mailCodesSetPassword: (password: string | null) => call<void>('mail_codes_set_password', { password }),
  /** 用页面上填的账号连一次；password 为 null 用已存的 */
  mailCodesTest: (settings: MailCodeSettings, password: string | null) => call<void>('mail_codes_test', { settings, password }),
  /** 在大预览窗口里看一条图片（铺满当前屏，能缩放拖动） */
  previewOpen: (id: number) => call<void>('clipboard_preview_open', { id }),
  previewCurrent: () => call<number | null>('clipboard_preview_current'),
  previewClose: () => call<void>('clipboard_preview_close'),
  /** 按住 Shift 的悬浮预览：card 是卡片在面板页面里的位置（CSS 像素） */
  peekShow: (id: number, card: { x: number; y: number; width: number; height: number }) => call<void>('clipboard_peek_show', { id, card }),
  peekHide: () => call<void>('clipboard_peek_hide'),
  peekCurrent: () => call<number | null>('clipboard_peek_current'),
  /** 拖卡片时的影子：开始跟着鼠标（grab 是鼠标按在卡片上的位置，CSS 像素）/ 收起 / 先建好窗口 */
  ghostStart: (items: ClipItem[], grab: { x: number; y: number }) => call<void>('clipboard_ghost_start', { items, grabX: grab.x, grabY: grab.y }),
  ghostEnd: () => call<void>('clipboard_ghost_end'),
  /** 系统原生拖拽（只有 macOS）：cards = 每条的卡片位置 [x, y, w, h]（没画出来的 null），grabbed = 手上那张的下标，grab = 鼠标按在它上面的点 */
  nativeDrag: (ids: number[], cards: ([number, number, number, number] | null)[], grabbed: number, grab: [number, number]) =>
    call<void>('clipboard_native_drag', { ids, cards, grabbed, grab }),
  ghostPrepare: () => call<void>('clipboard_ghost_prepare'),
  /** 多选复制：几条合成一份写进剪贴板 */
  copyMany: (ids: number[]) => call<void>('clipboard_copy_many', { ids }),
  /** 卡片拖出面板松手：粘贴到松手的位置（面板收起，在那儿点一下再粘贴） */
  dropPaste: (ids: number[]) => call<void>('clipboard_drop_paste', { ids }),
  // 界面上的列表要看到隐藏内容（打码显示）：后端默认不给（MCP、智能推荐那些后台调用方拿不到），这里显式要
  query: (query: ClipQuery) => call<ClipPage>('clipboard_query', { query: { includeConcealed: true, ...query } }),
  /** 暂停记录、顺序粘贴队列的现状（之后听 clipboard-status） */
  status: () => call<ClipStatus>('clipboard_status'),
  /** 暂停记录剪贴板：minutes 为 null = 一直暂停到恢复（重启就恢复记录） */
  pause: (minutes: number | null) => call<void>('clipboard_pause', { minutes }),
  resume: () => call<void>('clipboard_resume'),
  /** 顺序粘贴：按顺序排进队列（替换没粘完的），之后每按一次"粘贴队列里的下一条"粘一条 */
  queueSet: (ids: number[]) => call<number>('clipboard_queue_set', { ids }),
  queueClear: () => call<void>('clipboard_queue_clear'),
  /** 常用片段：新建 / 修改（标题空着就取内容第一行）/ 历史里的一条存为片段 / 排序 */
  snippetCreate: (title: string, text: string) => call<number>('clipboard_snippet_create', { title, text }),
  snippetUpdate: (id: number, title: string, text: string) => call<void>('clipboard_snippet_update', { id, title, text }),
  snippetSave: (id: number) => call<number>('clipboard_snippet_save', { id }),
  snippetReorder: (ids: number[]) => call<void>('clipboard_snippet_reorder', { ids }),
  get: (id: number) => call<ClipDetail>('clipboard_get', { id }),
  stats: () => call<ClipStats>('clipboard_stats'),
  paste: (id: number, plain = false) => call<void>('clipboard_paste', { id, plain }),
  copy: (id: number, plain = false) => call<void>('clipboard_copy', { id, plain }),
  remove: (ids: number[]) => call<void>('clipboard_delete', { ids }),
  setPinned: (id: number, value: boolean) => call<void>('clipboard_set_pinned', { id, value }),
  setFavorite: (id: number, value: boolean) => call<void>('clipboard_set_favorite', { id, value }),
  setNote: (id: number, note: string | null) => call<void>('clipboard_set_note', { id, note }),
  setGroup: (ids: number[], groupId: number | null) => call<void>('clipboard_set_group', { ids, groupId }),
  groups: () => call<ClipGroup[]>('clipboard_groups'),
  sourceApps: () => call<ClipSourceApp[]>('clipboard_source_apps'),
  createGroup: (name: string, color?: string) => call<number>('clipboard_create_group', { name, color: color ?? null }),
  setGroupColor: (id: number, color: string | null) => call<void>('clipboard_set_group_color', { id, color }),
  renameGroup: (id: number, name: string) => call<void>('clipboard_rename_group', { id, name }),
  deleteGroup: (id: number) => call<void>('clipboard_delete_group', { id }),
  clear: (scope: 'unpinned' | 'everything') => call<number>('clipboard_clear', { scope }),
  hidePanel: () => call<void>('clipboard_panel_hide'),
  open: (id: number) => call<void>('clipboard_open', { id }),
};

// ───────────────────────── 多端同步 ─────────────────────────

export const sync = {
  status: () => call<SyncStatus>('sync_status'),
  approve: (id: string, approve: boolean) => call<void>('sync_approve', { id, approve }),
  removePeer: (deviceId: string) => call<void>('sync_remove_peer', { deviceId }),
  join: (code: string, address?: string) => call<void>('sync_join', { code, address: address || null }),
  cancelJoin: () => call<void>('sync_cancel_join'),
  leave: () => call<void>('sync_leave'),
  regenerateCode: () => call<string>('sync_regenerate_code'),
  qr: (text: string) => call<string>('sync_qr', { text }),
  webdavConnect: (a: { url: string; user: string; password: string; folder: string; syncPassword: string }) =>
    call<void>('sync_webdav_connect', a),
  webdavDisconnect: () => call<void>('sync_webdav_disconnect'),
  webdavNow: () => call<void>('sync_webdav_now'),
  webdavDevices: () => call<DavDevice[]>('sync_webdav_devices'),
};

// ───────────────────────── 检查更新 ─────────────────────────

export const update = {
  status: () => call<UpdateStatus>('update_status'),
  check: () => call<UpdateStatus>('update_check'),
  install: () => call<void>('update_install'),
  skip: (version: string) => call<void>('update_skip', { version }),
};

// ───────────────────────── 截图库 / 识字 ─────────────────────────

export const library = {
  query: (query: ShotQuery) => call<ShotPage>('library_query', { query }),
  remove: (ids: number[]) => call<void>('library_delete', { ids }),
  setFavorite: (id: number, value: boolean) => call<void>('library_set_favorite', { id, value }),
  setNote: (id: number, note: string | null) => call<void>('library_set_note', { id, note }),
  copy: (id: number) => call<void>('library_copy', { id }),
  /** 多选复制：一张按图片，好几张按文件 */
  copyMany: (ids: number[]) => call<void>('library_copy_many', { ids }),
  /** 拖出窗口松手：粘贴到松手的位置 */
  dropPaste: (ids: number[]) => call<void>('library_drop_paste', { ids }),
  pin: (id: number) => call<void>('library_pin', { id }),
  saveAs: (id: number) => call<void>('library_save_as', { id }),
  reveal: (id: number) => call<void>('library_reveal', { id }),
  ocr: (id: number, translate = false) => call<void>('library_ocr', { id, translate }),
};

export const ocr = {
  /** 用 AI 把识字的图识别成表格（HTML）/ 公式（LaTeX + MathML） */
  structure: (jobId: string, kind: 'table' | 'formula' | 'text', engine: 'local' | 'ai' = 'local') => call<string>('ocr_structure', { jobId, kind, engine }),
  /** 表格导出成 .xlsx（先问存哪），返回存好的路径；取消返回 null */
  exportXlsx: (rows: { text: string; header: boolean; rowSpan: number; colSpan: number }[][]) => call<string | null>('ocr_export_xlsx', { rows }),
  currentJob: () => call<OcrJob | null>('ocr_current_job'),
  rerun: (jobId: string, engine: string | null, upscale: boolean) =>
    call<void>('ocr_rerun', { jobId, engine, upscale }),
  saveText: (recordId: number, text: string) => call<void>('ocr_save_text', { recordId, text }),
  status: () => call<EngineStatus>('ocr_status'),
  /** 下载安装 PaddleOCR 引擎，进度看 `ocr-engine-download` 事件 */
  paddleInstall: () => call<void>('ocr_paddle_install'),
  paddleRemove: () => call<void>('ocr_paddle_remove'),
  /** 本地公式识别模型：下载（进度走 `ocr-latex-download`）/ 删掉 */
  latexInstall: () => call<void>('ocr_latex_install'),
  latexRemove: () => call<void>('ocr_latex_remove'),
  history: (query: { keyword?: string; offset: number; limit: number }) => call<OcrPage>('ocr_history', { query }),
  openRecord: (id: number) => call<void>('ocr_open_record', { id }),
  deleteRecord: (id: number) => call<void>('ocr_delete_record', { id }),
  /** 多选复制：全文按顺序拼起来 */
  copyMany: (ids: number[]) => call<void>('ocr_copy_many', { ids }),
  /** 拖出窗口松手：粘贴到松手的位置 */
  dropPaste: (ids: number[]) => call<void>('ocr_drop_paste', { ids }),
  fromClip: (id: number, translate = false) => call<void>('ocr_from_clip', { id, translate }),
};

/** 批量识字：后端弹文件对话框、排队一个个识别，进度走 `ocr-batch` 事件 */
export const ocrBatch = {
  /** 弹原生对话框多选图片 / PDF 并开始；取消了对话框返回 null */
  pick: () => call<OcrBatchProgress | null>('ocr_batch_pick'),
  /** 用刚拖进主窗口的文件开始（路径在后端，见 `ocr-batch-drag` 事件） */
  startDropped: () => call<OcrBatchProgress>('ocr_batch_start_dropped'),
  status: () => call<OcrBatchProgress | null>('ocr_batch_status'),
  cancel: () => call<void>('ocr_batch_cancel'),
  /** 关掉已经结束的那一批 */
  dismiss: () => call<void>('ocr_batch_dismiss'),
  /** 导出成一份 .txt / .md（先问存哪），返回存好的路径；取消返回 null */
  exportAs: (format: 'txt' | 'md') => call<string | null>('ocr_batch_export', { format }),
};

export const translate = {
  text: (request: TranslateRequest) => call<TranslateResult>('translate_text', { request }),
  providers: () => call<ProviderInfo[]>('translate_providers'),
  /** 存 / 清掉某个翻译源要填的一项（密钥、应用 ID、区域……）；value 为 null = 清掉 */
  setField: (provider: string, field: string, value: string | null) => call<void>('translate_set_field', { provider, field, value }),
  detect: (text: string) => call<string>('translate_detect', { text }),
  popupText: () => call<string | null>('translate_popup_text'),
  /** 面板这会儿是不是输入翻译 */
  popupInput: () => call<boolean>('translate_popup_input'),
  /** 划词圆点的页面自己收到了点击（后端监听没认出来时） */
  buttonPressed: () => call<void>('selection_button_pressed'),
  /** 系统的语言（zh、en、ja……） */
  systemLanguage: () => call<string>('system_language'),
  /** 划词面板上方预留了多高（逻辑像素） */
  popupReserve: () => call<number>('translate_popup_reserve'),
  /** 设置页调面板外观时的预览：在主窗口旁边亮出真的面板 / 收起 */
  popupPreview: (show: boolean) => call<void>('translate_popup_preview', { show }),
};

/** 翻译记录（划词翻译、输入翻译看到的结果）。设置里关了"保存翻译记录"时 save 什么都不存、返回 null */
export const translateHistory = {
  save: (record: NewTranslateHistory) => call<number | null>('translate_history_save', { record }),
  query: (query: { keyword?: string; favoriteOnly?: boolean; offset: number; limit: number }) => call<TranslateHistoryPage>('translate_history_query', { query }),
  /** 一条的全文（列表里只有预览） */
  get: (id: number) => call<TranslateHistoryItem>('translate_history_get', { id }),
  favorite: (id: number, favorite: boolean) => call<void>('translate_history_favorite', { id, favorite }),
  remove: (ids: number[]) => call<number>('translate_history_delete', { ids }),
  /** 清空（收藏的留着） */
  clear: () => call<number>('translate_history_clear'),
};

/** 术语表：原词 → 固定译法，翻译时对所有翻译源生效 */
export const glossary = {
  list: () => call<GlossaryEntry[]>('glossary_list'),
  save: (entry: GlossaryInput) => call<number>('glossary_save', { entry }),
  remove: (ids: number[]) => call<number>('glossary_delete', { ids }),
  /** 粘贴的多行 `原词=译法` 批量导入 */
  import: (text: string, lang: string, caseSensitive: boolean) => call<GlossaryImportResult>('glossary_import', { text, lang, caseSensitive }),
};

// ───────────────────────── 系统 ─────────────────────────

export const ai = {
  /** 用户自己加进对话的图片（PNG / JPEG 的 data URL）放进内存图库，返回图库 id */
  attachImage: (data: string) => call<string>('ai_attach_image', { data }),
  /** 不要了的图从内存图库里放掉 */
  releaseImages: (ids: string[]) => call<void>('ai_release_images', { ids }),
  models: (providerId: string) => call<string[]>('ai_models', { providerId }),
  antigravityStatus: () => call<AntigravityStatus>('ai_antigravity_status'),
  /** 开始一次回答；onEvent 收到一段段的回答，直到 done / error */
  chat: (request: ChatRequest, onEvent: (e: ChatEvent) => void) => {
    const channel = new Channel<ChatEvent>();
    channel.onmessage = onEvent;
    return call<void>('ai_chat', { request, onEvent: channel });
  },
  cancel: (id: string) => call<void>('ai_cancel', { id }),
  keys: () => call<Record<string, string>>('ai_keys'),
  setKey: (providerId: string, key: string | null) => call<void>('ai_set_key', { providerId, key }),
  open: (context: Omit<AiContext, 'seq'>) => call<void>('ai_open', { context: { ...context, seq: 0 } }),
  context: () => call<AiContext | null>('ai_context'),
  /** 对话历史：存一段（整段，每答完一轮一次；设置里关了保存时返回 false）、列表 / 搜索、取一段、改名、删、清空 */
  historySave: (chat: SaveAiChat) => call<boolean>('ai_history_save', { chat }),
  historyList: (query: { keyword?: string | null; offset?: number; limit?: number }) => call<AiChatPage>('ai_history_list', { query }),
  historyGet: (id: string) => call<AiChatDetail>('ai_history_get', { id }),
  historyRename: (id: string, title: string) => call<void>('ai_history_rename', { id, title }),
  historyDelete: (ids: string[]) => call<void>('ai_history_delete', { ids }),
  historyClear: () => call<void>('ai_history_clear'),
};

export const system = {
  /** 让某个浮层（截图遮罩、划词面板）拿键盘焦点，不激活整个应用（页面的 setFocus() 会把主窗口也带到最前面） */
  takeFocus: (label: string) => call<void>('window_take_focus', { label }),
  /** 调用方窗口是不是前台窗口 */
  /** 窗口的位置和所在屏的可用区域（逻辑像素）；null = 直接读 window.screenX / screen.avail* */
  placement: () =>
    call<{ x: number; y: number; width: number; height: number; workX: number; workY: number; workWidth: number; workHeight: number } | null>('window_placement'),
  /** 鼠标已经按在窗口边上：跟着鼠标改大小。false = 改用 Tauri 的 startResizeDragging */
  startResize: (direction: string, minWidth: number, minHeight: number, topInset: number) =>
    call<boolean>('window_start_resize', { direction, minWidth, minHeight, topInset }),
  isForeground: () => call<boolean>('window_is_foreground'),
  settings: () => call<Settings>('settings_get'),
  setSettings: (settings: Settings) => call<Settings>('settings_set', { settings }),
  resetSettings: () => call<Settings>('settings_reset'),
  /** 导出设置（后端弹保存对话框）：返回存好的路径，取消了返回 null */
  exportSettings: () => call<string | null>('settings_export'),
  /** 导入设置（后端弹打开对话框、解析校验后应用）：返回应用后的设置，取消了返回 null */
  importSettings: () => call<Settings | null>('settings_import'),
  visuals: () => call<VisualCapabilities>('visuals_get'),
  hotkeys: () => call<HotkeyStatus[]>('hotkeys_status'),
  suspendHotkeys: () => call<void>('hotkeys_suspend'),
  resumeHotkeys: () => call<HotkeyStatus[]>('hotkeys_resume'),
  validateHotkey: (accelerator: string) => call<void>('hotkey_validate', { accelerator }),
  secrets: () => call<SecretsStatus>('secrets_status'),
  setSecret: (key: 'deepl' | 'openai', value: string | null) => call<void>('secret_set', { key, value }),
  dataDir: () => call<string>('data_dir'),
  appInfo: () => call<AppInfo>('app_info'),
  storageUsage: () => call<StorageUsage[]>('storage_usage'),
  /** 换数据位置（dir 为 null = 搬回默认位置）：返回新位置，随后应用会重启、在启动时搬数据 */
  changeDataDir: (dir: string | null) => call<string>('data_dir_change', { dir }),
  /** olderThanDays 不传 = 不论新旧全清（置顶、收藏、有备注、已分组的不删） */
  storageClean: (targets: StorageTarget[], olderThanDays?: number) => call<CleanResult>('storage_clean', { targets, olderThanDays }),
  openFolder: (which: 'data' | 'logs' | 'save') => call<void>('open_data_folder', { which }),
  openUrl: (url: string) => call<void>('open_url', { url }),
  pickDirectory: () => call<string | null>('pick_directory'),
  showMain: (page?: string) => call<void>('show_main', { page: page ?? null }),
  mcpStatus: () => call<McpStatus>('mcp_status'),
  mcpRegenerateToken: () => call<McpStatus>('mcp_regenerate_token'),
  quit: () => call<void>('quit_app'),
  hideToast: () => call<void>('toast_hide'),
  /** 提示条上的按钮：只传动作枚举，做什么由后端决定 */
  runToastAction: (action: ToastAction) => call<void>('toast_action_run', { action }),
  /** 带按钮的提示条占的那块（逻辑像素 [x, y, 宽, 高]，相对窗口；null = 没有了），鼠标移进来时窗口才不穿透 */
  toastHitArea: (rect: [number, number, number, number] | null) => call<void>('toast_hit_area', { rect }),
  /** 右下角的 toast（截图遮罩关掉之后还要提示一句时用） */
  toast: (kind: 'success' | 'info' | 'error', message: string) => call<void>('toast_show', { kind, message }),
  /** 朗读（macOS 系统语音）；平台没做时报 "unsupported" */
  speak: (text: string, lang: string) => call<void>('speak', { text, lang }),
  speakStop: () => call<void>('speak_stop'),
  speakStatus: () => call<boolean>('speak_status'),
  /** 系统里装好的朗读声音（macOS）；别的平台为空 */
  speakVoices: () => call<{ id: string; name: string; lang: string; quality: number }[]>('speak_voices'),
  /** 要用户手动授予的系统权限（macOS）；别的平台两项都是 null */
  permissions: () => call<Permissions>('permissions_status'),
  /** 弹系统的授权引导并打开对应的系统设置页 */
  requestPermission: (which: keyof Permissions) => call<void>('permission_request', { which }),
  /** 这个平台的默认热键 */
  defaultHotkeys: () => call<Settings['hotkeys']>('hotkeys_defaults'),
  /** 当前窗口一次同时改位置和大小（逻辑像素） */
  /** 改窗口位置大小；`backdrop` 给了的话毛玻璃背板同时改成只铺窗口里的这一块（逻辑像素） */
  setBounds: (x: number, y: number, width: number, height: number, backdrop?: { x: number; y: number; width: number; height: number }) =>
    call<void>('window_set_bounds', { x, y, width, height, backdrop: backdrop ?? null }),
  /** 窗口只保留一块（逻辑像素）：外面不显示、点击穿透；null = 整个窗口 */
  setRegion: (rect: { x: number; y: number; width: number; height: number } | null) => call<void>('window_set_region', { rect }),
  /** 毛玻璃背板只铺窗口里的一块、`ms` 毫秒动画过去；`rect` 为 null = 铺满窗口 */
  backdrop: (rect: { x: number; y: number; width: number; height: number } | null, ms = 0) => call<void>('window_backdrop', { rect, ms }),
  /** 毛玻璃背板整体淡入（略放大）/ 淡出（略缩小，停在透明）：面板出场、收起时和页面动画一起走 */
  backdropFade: (visible: boolean, ms: number) => call<void>('window_backdrop_fade', { visible, ms }),
  /** 截图前换好实心底、画完了一帧（见 `useGlassSnapshot`） */
  glassSnapshotReady: () => call<void>('window_glass_snapshot_ready'),
};

// ───────────────────────── 自动打码 / 截图上传 ─────────────────────────

export const redact = {
  /** 截图选区里的文字和位置（本屏局部物理坐标） */
  captureBlocks: (sessionId: number, monitorId: number, rect: PhysicalRect) =>
    call<import('./types').OcrTextBlock[]>('capture_text_blocks', { sessionId, monitorId, rect }),
  /** 编辑窗口里那张图的文字和位置（图片像素坐标，认的是不带标注的原图） */
  editorBlocks: (docId: string) => call<import('./types').OcrTextBlock[]>('editor_text_blocks', { docId }),
};

export const upload = {
  /** 上传令牌存了没有：存了给打码后的样子，没存是 null */
  tokenStatus: () => call<string | null>('upload_token_status'),
  /** 存 / 清掉上传令牌（进密钥表） */
  setToken: (value: string | null) => call<void>('upload_token_set', { value }),
  /** 按已保存的设置传一张小图，返回链接（也复制到了剪贴板） */
  test: () => call<string>('upload_test'),
  /** 截图库里的一张传到图床，返回链接（也复制到了剪贴板） */
  shot: (id: number) => call<string>('library_upload', { id }),
};
