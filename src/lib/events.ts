// Rust → 前端事件（名称与 src-tauri/src/events.rs 一致）。

import { emit, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { useEffect, useRef } from 'react';

import type {
  AiContext,
  ClipChanged,
  EditorDoc,
  GifProgress,
  GifStateEvent,
  LongshotAuto,
  LongshotLive,
  LongshotProgress,
  LongshotStateEvent,
  OcrJob,
  OcrBatchDrag,
  OcrBatchProgress,
  PaddleDownload,
  PopItem,
  Settings,
  ToastPayload,
  UpdateStatus,
  VisualCapabilities,
} from './types';

export interface EventMap {
  'settings-changed': Settings;
  'visuals-changed': VisualCapabilities;
  'capture-session-start': { sessionId: number };
  'capture-session-end': null;
  'capture-hotkey': 'normal' | 'ocr' | 'longshot' | 'translate';
  /** 遮罩之间互相通知：哪块屏上已经有选区了（null = 没有） */
  'capture-active-monitor': { sessionId: number; monitorId: number | null };
  'longshot-state': LongshotStateEvent;
  'longshot-progress': LongshotProgress;
  /** 逐帧：视口伸出长图多少（还没并入的部分） */
  'longshot-live': LongshotLive;
  /** 长截图自动滚动开了 / 停了 */
  'longshot-auto': LongshotAuto;
  'gif-state': GifStateEvent;
  'gif-progress': GifProgress;
  /** 录制时按下了一个键（按键显示用）：⌘C、⏎…… */
  'record-key': string;
  /** 本程序要截图了：开着毛玻璃的面板换成实心底（true）/ 换回来（false），见 `useGlassSnapshot` */
  'glass-snapshot': boolean;
  /** 录制准备开始 / 结束：所有遮罩都不压暗、鼠标穿透（monitorId 是录制框所在的屏） */
  'record-prep': { active: boolean; monitorId: number };
  /** 录制准备时的鼠标（遮罩穿透了收不到）：位置（本屏局部物理坐标，不在这块屏上是 null）、按着的键、这一拍滚了多少 */
  'record-prep-pointer': { at: [number, number] | null; buttons: number; scroll: number };
  /** 自己画的右键菜单：要显示的菜单项（菜单窗口收）/ 选了哪一项（要菜单的窗口收） */
  'popmenu-items': { owner: string; items: PopItem[] };
  'popmenu-select': string;
  /** 输入翻译那条输入框弹出来了（拿焦点、选中上次的字） */
  'spotlight-show': null;
  /** 自己画的菜单没选就关了（点别处、Esc） */
  'popmenu-closed': null;
  /** 贴图的鼠标穿透被（托盘菜单）取消了 */
  'pin-click-through': boolean;
  'clipboard-changed': ClipChanged;
  'clipboard-panel-show': { style: 'bottom' | 'vertical'; reserve: number };
  /** 剪贴板暂停 / 恢复记录了、顺序粘贴的队列变了 */
  'clipboard-status': import('./types').ClipStatus;
  /** 大预览窗口要显示哪一条 */
  'clip-preview': number;
  /** 按住 Shift 的悬浮预览看哪一条（null = 收起） */
  'clip-peek': number | null;
  /** 拖卡片时的影子：拖着的那几条（空 = 收起），grab 是鼠标按在卡片上的位置 */
  'clip-ghost': { items: import('./types').ClipItem[]; grab: [number, number] };
  /** 拖卡片时鼠标下面是不是输入框 */
  'clip-ghost-target': boolean;
  /** 拖卡片时松开了鼠标（Rust 盯着鼠标键发的：面板让开后鼠标穿透，macOS 上页面收不到松开） */
  'clip-ghost-released': boolean;
  /** 拖卡片时鼠标出了开始拖的那个窗口 */
  'clip-ghost-left': null;
  /** 系统原生拖拽卡片开始了（macOS）：拖动图像截好了 */
  'clip-native-drag-begin': null;
  /** 系统原生拖拽卡片结束（macOS）：有没有程序收下、松手时在不在面板里 */
  'clip-native-drag-end': { accepted: boolean; inside: boolean; x: number; y: number };
  /** 多端同步的状态变了，重新拉一次 */
  'sync-changed': null;
  'update-status': UpdateStatus;
  'library-changed': null;
  'ocr-job': OcrJob;
  'ocr-engine-download': PaddleDownload;
  /** 本地公式识别模型的下载进度 */
  'ocr-latex-download': PaddleDownload;
  'ocr-history-changed': null;
  /** 批量识字的进度 */
  'ocr-batch': OcrBatchProgress;
  /** 往主窗口拖文件：进来 / 离开 / 松手，带能识别的文件个数 */
  'ocr-batch-drag': OcrBatchDrag;
  toast: ToastPayload;
  navigate: string;
  'translate-request': { text: string; reserve?: number; preview?: boolean; input?: boolean };
  /** 在翻译面板外面按了鼠标；按在面板窗口上时是按下的点（相对窗口，CSS 像素），页面自己看是不是按在面板上 */
  'translate-outside': [number, number] | null;
  'translate-preview-closed': null;
  /** 翻译记录变了（存了一条、删了、清了） */
  'translate-history-changed': null;
  /** 术语表变了 */
  'glossary-changed': null;
  'selection-button-show': { generation: number; dark: boolean | null; backdrop: string | null };
  'ai-context': AiContext;
  /** AI 对话历史变了（存了一轮、改名、删除、清理） */
  'ai-history-changed': null;
  'editor-open': EditorDoc;
  /** 剪辑窗口：又录完一段要剪（这段的 id） */
  'record-edit': number;
}

export type EventName = keyof EventMap;

/**
 * 订阅事件，只收两种：广播的（后端 `emit`、页面 `broadcast`）和点名发给本窗口的（后端 `emit_to(本窗口标签, …)`）。
 * 不用全局的 `listen`：它的目标是 Any，tauri 投递时 Any 的监听器不看目标（`event/listener.rs` 的
 * `match_any_or_filter`），发给别的窗口的 `emit_to` 也会收到——几张贴图同时开着时，一张的右键菜单
 * 选了哪项，别的贴图也跟着执行。挂在本窗口上之后，广播的照样收得到（广播不带过滤条件，所有监听器都算）。
 */
export function on<K extends EventName>(name: K, handler: (payload: EventMap[K]) => void): Promise<UnlistenFn> {
  return getCurrentWebviewWindow().listen<EventMap[K]>(name, (e) => handler(e.payload));
}

export function broadcast<K extends EventName>(name: K, payload: EventMap[K]): Promise<void> {
  return emit(name, payload);
}

/** 订阅一个事件，组件卸载时自动退订。handler 可以随渲染变化，不会重复订阅。 */
export function useEvent<K extends EventName>(name: K, handler: (payload: EventMap[K]) => void): void {
  const ref = useRef(handler);
  ref.current = handler;
  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    on(name, (p) => ref.current(p))
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [name]);
}
