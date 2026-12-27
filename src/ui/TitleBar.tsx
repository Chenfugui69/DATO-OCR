// 自绘标题栏（规格 06 §4.6）。
// Windows 上用 Windows 自己的窗口按钮样式（右上角 46 宽、关闭悬停变红）——
// 不在 Windows 上放 macOS 的红黄绿灯，那是画虎不成。这是唯一允许平台差异化的地方。
// macOS 上窗口按钮是系统画的红黄绿灯（叠在页面左上角），这里只留出拖动区域，不画按钮。

import { getCurrentWindow } from '@tauri-apps/api/window';
import { useEffect, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { isMac } from '@/lib/platform';

function MinimizeGlyph() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden>
      <path d="M0.5 5h9" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

function MaximizeGlyph({ restored }: { restored: boolean }) {
  return restored ? (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden fill="none" stroke="currentColor" strokeWidth="1">
      <rect x="0.5" y="2.5" width="7" height="7" rx="1" />
      <path d="M2.5 2.5V1.5a1 1 0 0 1 1-1h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-1" />
    </svg>
  ) : (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden fill="none" stroke="currentColor" strokeWidth="1">
      <rect x="0.5" y="0.5" width="9" height="9" rx="1" />
    </svg>
  );
}

function CloseGlyph() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden>
      <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

export function TitleBar({
  leading,
  title,
  detail,
  extra,
  maximizable = true,
  onClose,
}: {
  /** 标题左边的按钮（macOS 上在红黄绿灯右边） */
  leading?: ReactNode;
  /** 这个窗口是做什么的。子窗口的标题栏统一写 DATO OCR，这句只在鼠标停住时提示；主窗口照着写 */
  title?: ReactNode;
  /** 标题右边的灰色小字：图片尺寸、对话的名字。放不下就省略 */
  detail?: ReactNode;
  extra?: ReactNode;
  maximizable?: boolean;
  onClose?: () => void;
}) {
  const { t } = useTranslation();
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    let disposed = false;
    const sync = () => {
      win.isMaximized().then((v) => !disposed && setMaximized(v)).catch(() => undefined);
    };
    sync();
    win
      .onResized(sync)
      .then((fn) => {
        // 注册还没回来组件就卸载了：回来时立刻注销，不然这个监听就一直留着
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const win = getCurrentWindow();
  // 两个平台一样：子窗口统一写软件名。系统层面的窗口标题（调度中心、任务栏里看到的）另有一份，各写各的功能，好分清是哪一个
  const brand = win.label !== 'main';
  return (
    <header className="cn-titlebar" data-tauri-drag-region>
      {leading && <div className="cn-titlebar__leading">{leading}</div>}
      {brand ? (
        <div className="cn-wordmark" data-tauri-drag-region title={typeof title === 'string' ? title : undefined}>
          DATO OCR
        </div>
      ) : title ? (
        <div className="cn-titlebar__title" data-tauri-drag-region>
          {title}
        </div>
      ) : null}
      {detail && (
        <div className="cn-titlebar__detail" data-tauri-drag-region title={typeof detail === 'string' ? detail : undefined}>
          {detail}
        </div>
      )}
      <div className="cn-titlebar__spacer" data-tauri-drag-region />
      {extra && <div className="cn-titlebar__extra">{extra}</div>}
      {!isMac && (
        <div className="cn-caption">
          <button type="button" aria-label={t('window.minimize')} onClick={() => void win.minimize()}>
            <MinimizeGlyph />
          </button>
          {maximizable && (
            <button
              type="button"
              aria-label={maximized ? t('window.restore') : t('window.maximize')}
              onClick={() => void win.toggleMaximize()}
            >
              <MaximizeGlyph restored={maximized} />
            </button>
          )}
          <button
            type="button"
            className="cn-caption__close"
            aria-label={t('window.close')}
            onClick={() => (onClose ? onClose() : void win.close())}
          >
            <CloseGlyph />
          </button>
        </div>
      )}
    </header>
  );
}
