// 所有窗口共用这个入口，按窗口标签决定渲染哪个视图（各视图懒加载）。

import '@/styles/base.css';
import '@/ui/ui.css';

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { Component, StrictMode, useEffect, type ComponentType, type ErrorInfo, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';

import { setLanguage } from '@/i18n';
import { reportError } from '@/lib/ipc';
import { isMac, loadDataDir, modKey, windowLabel } from '@/lib/platform';
import { initSettingsSync, useSettingsStore } from '@/lib/settings';
import { initTheme } from '@/lib/theme';
import { DialogHost, Toaster, TooltipProvider } from '@/ui/overlays';

type ViewModule = { default: ComponentType };

const views: [match: (label: string) => boolean, name: string, load: () => Promise<ViewModule>][] = [
  [(l) => l.startsWith('capture-'), 'capture', () => import('@/views/capture/CaptureView')],
  [(l) => l.startsWith('pin-color-'), 'color-pin', () => import('@/views/color-pin/ColorPinView')],
  [(l) => l.startsWith('pin-'), 'pin', () => import('@/views/pin/PinView')],
  [(l) => l === 'clipboard', 'clipboard', () => import('@/views/clipboard-panel/PanelView')],
  [(l) => l === 'preview', 'preview', () => import('@/views/clipboard-panel/PreviewView')],
  [(l) => l === 'clip-peek', 'clip-peek', () => import('@/views/clipboard-panel/PeekView')],
  [(l) => l === 'clip-ghost', 'clip-ghost', () => import('@/views/clipboard-panel/GhostView')],
  [(l) => l === 'toast', 'toast', () => import('@/views/toast/ToastView')],
  [(l) => l === 'popmenu', 'popmenu', () => import('@/views/popmenu/PopMenuView')],
  [(l) => l === 'spotlight', 'spotlight', () => import('@/views/translate/SpotlightView')],
  [(l) => l === 'ocr', 'ocr', () => import('@/views/ocr/OcrView')],
  [(l) => l === 'editor', 'editor', () => import('@/views/editor/EditorView')],
  [(l) => l === 'recedit', 'recedit', () => import('@/views/record-edit/RecordEditView')],
  [(l) => l === 'translate', 'translate', () => import('@/views/translate/TranslatePopup')],
  [(l) => l === 'selbtn', 'selbtn', () => import('@/views/translate/SelectionButton')],
  [(l) => l === 'ai', 'ai', () => import('@/views/ai/AiView')],
  [() => true, 'main', () => import('@/views/main/MainView')],
];

class ErrorBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  componentDidCatch(error: Error, info: ErrorInfo) {
    reportError('render', `${error.message}\n${info.componentStack ?? ''}`);
  }
  render() {
    if (this.state.error) {
      return (
        <div style={{ padding: 24, font: 'var(--cn-text-body)', color: 'var(--cn-label)' }}>
          {this.state.error.message}
        </div>
      );
    }
    return this.props.children;
  }
}

/**
 * 页面渲染完了告诉后端：窗口是用到才建的（lifecycle.rs），后端等到这一下才显示窗口、发事件，
 * 不然页面还没开始听，事件就丢了。放在视图后面：它的 effect 在视图的 effect（订阅事件）之后跑；
 * 订阅本身要走一趟 IPC，再稍等一下。
 */
// 后端每隔几秒问一下"在吗"，页面卡死（死循环）时回不了，后端就结束网页进程重新加载（web_watch.rs）
(window as unknown as { __datoPing: (seq: number) => void }).__datoPing = () => void invoke('web_pong').catch(() => undefined);

function ReadySignal() {
  useEffect(() => {
    const timer = window.setTimeout(() => void invoke('window_ready').catch(() => undefined), 30);
    return () => window.clearTimeout(timer);
  }, []);
  return null;
}

/** 桌面应用里屏蔽浏览器默认行为：刷新、打印、查找、右键菜单。 */
function lockBrowserDefaults() {
  window.addEventListener(
    'keydown',
    (e) => {
      const k = e.key.toLowerCase();
      if (k === 'f5' || (modKey(e) && ['r', 'p', 'f', 'g', 'j', 'u', 'o', 's'].includes(k) && !e.altKey)) {
        // 视图自己处理这些组合键（Ctrl+S 保存、Ctrl+P 贴图…），这里只拦浏览器默认动作
        e.preventDefault();
      }
    },
    true,
  );
  window.addEventListener('contextmenu', (e) => {
    const t = e.target as HTMLElement | null;
    const editable = t?.closest('input, textarea, [contenteditable="true"]');
    if (!editable) e.preventDefault();
  });
  window.addEventListener('unhandledrejection', (e) => reportError('promise', e.reason));
  window.addEventListener('error', (e) => reportError('window', e.error ?? e.message));
}

async function boot() {
  const label = windowLabel();
  const [, name, load] = views.find(([match]) => match(label)) ?? views[views.length - 1]!;
  document.documentElement.dataset.view = name;
  // 样式里少数几处要分平台（标题栏给系统的红黄绿灯让位）
  document.documentElement.dataset.platform = isMac ? 'mac' : 'win';
  lockBrowserDefaults();
  initSettingsSync();

  const [mod, settings] = await Promise.all([
    load(),
    useSettingsStore.getState().load().catch(() => null),
    initTheme(),
    loadDataDir().catch(() => ''),
  ]);
  if (settings) setLanguage(settings.general.language);
  // 只在界面语言真的变了才切：设置里任何一项变化都会触发这里，语言是「跟随系统」时每次切都要问一趟后台
  useSettingsStore.subscribe((s, prev) => {
    const language = s.settings?.general.language;
    if (language && language !== prev.settings?.general.language) setLanguage(language);
  });

  const View = mod.default;
  const queryClient = new QueryClient({
    defaultOptions: { queries: { staleTime: 5_000, refetchOnWindowFocus: false, retry: 1 } },
  });
  const container = document.getElementById('root');
  if (!container) throw new Error('missing #root');

  const tree = (
    <ErrorBoundary>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          <View />
          <ReadySignal />
          <DialogHost />
          <Toaster />
        </TooltipProvider>
      </QueryClientProvider>
    </ErrorBoundary>
  );
  // 截图遮罩不套 StrictMode：它会把 effect 跑两遍，热键到上屏的预算里容不下
  createRoot(container).render(name === 'capture' ? tree : <StrictMode>{tree}</StrictMode>);
}

boot().catch((err) => reportError('boot', err));
