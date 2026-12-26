// 输入翻译（窗口见 Rust 的 translate::spotlight）：像 macOS 的聚焦搜索，屏幕中间偏上一条大输入框，
// 打字停一下（或按回车）下面就出各个源的译文。窗口高度跟着内容走：页面量好自己多高，告诉窗口改大小，
// 顶边不动、往下长。Esc 或点别处收起；下次打开时上次的字还在、整段选中，直接打字就替换掉。

import '@/views/ocr/ocr.css';
import './float.css';

import { getCurrentWindow, LogicalSize } from '@tauri-apps/api/window';
import { Languages } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { translate } from '@/lib/ipc';
import { isImeEnter } from '@/lib/platform';
import { useEscape } from '@/lib/hooks';

import { TranslateBox } from './TranslateBox';
import { useTranslateHistory } from './useTranslateHistory';
import { windowFit, type WindowFit } from './windowFit';

/** 四周给阴影留的透明边（CSS 像素），和 Rust 那边窗口宽度里算的一致 */
const PAD = 24;
/** 窗口宽度（逻辑像素），和 Rust 的 spotlight::WIDTH 一致 */
const WIDTH = 720;
/** 译文字号：这里没有设置，按划词面板默认的 */
const FONT = 15;
/** 打字停多久才翻译 */
const DEBOUNCE_MS = 450;

export default function SpotlightView() {
  const { t } = useTranslation();
  const [text, setText] = useState('');
  const [query, setQuery] = useState('');
  const input = useRef<HTMLInputElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const sizer = useRef<WindowFit | null>(null);

  const focusInput = useCallback(() => {
    const el = input.current;
    if (!el) return;
    el.focus();
    el.select();
  }, []);
  useEffect(focusInput, [focusInput]);
  useEvent('spotlight-show', () => {
    // Rust 每次显示前都把窗口改回一条输入框高，面板还是上次那么高：马上调回去，不然译文被切掉
    sizer.current?.refit();
    // 窗口刚显示：等一帧再拿焦点（不然偶尔落空）
    requestAnimationFrame(focusInput);
  });

  // 打字停一下再翻
  useEffect(() => {
    const id = window.setTimeout(() => setQuery(text.trim()), DEBOUNCE_MS);
    return () => window.clearTimeout(id);
  }, [text]);

  // 翻译记录：边打边译，只存停下来的那次（停顿较久、复制了结果、收起时）
  const history = useTranslateHistory('input', true);
  const { flush: flushHistory } = history;
  const hide = useCallback(() => {
    flushHistory();
    void translate.spotlightHide().catch(() => undefined);
  }, [flushHistory]);
  useEscape(hide);
  useEffect(() => {
    const unlisten = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (!focused) hide();
    });
    return () => void unlisten.then((fn) => fn());
  }, [hide]);
  // 鼠标按在外面了（Rust 报的）：窗口没拿到过键盘焦点时等不到上面的失焦
  useEvent('spotlight-outside', hide);

  // 窗口高度跟着面板：量好面板多高，加上四周的阴影边
  useLayoutEffect(() => {
    const el = panel.current;
    if (!el) return;
    const size = windowFit(
      () => Math.ceil(el.getBoundingClientRect().height) + PAD * 2,
      (h) =>
        void getCurrentWindow()
          .setSize(new LogicalSize(WIDTH, h))
          .catch(() => undefined),
    );
    sizer.current = size;
    size.fit();
    const ro = new ResizeObserver(size.fit);
    ro.observe(el);
    return () => {
      ro.disconnect();
      sizer.current = null;
    };
  }, []);

  // 译文区最多多高（超出在里面滚）：屏幕可用高度的六成
  const maxResults = Math.max(240, Math.round(window.screen.availHeight * 0.6) - 72 - PAD * 2);

  return (
    <div
      className="sp-root"
      style={{ padding: PAD }}
      onPointerDown={(e) => {
        // 按在四周留给阴影的那圈里：看着已经是外面了
        if (!panel.current?.contains(e.target as Node)) hide();
      }}
    >
      <div ref={panel} className="sp-panel" data-has-results={query ? '' : undefined}>
        <div className="sp-bar" data-tauri-drag-region>
          <Languages className="sp-bar__icon" size={22} strokeWidth={1.75} />
          <input
            ref={input}
            className="sp-input"
            value={text}
            placeholder={t('translate.spotlightPlaceholder')}
            spellCheck={false}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              // 回车：不等了，马上翻
              if (e.key === 'Enter' && !isImeEnter(e)) setQuery(text.trim());
            }}
          />
          <kbd className="sp-kbd">Esc</kbd>
        </div>
        {query && (
          <div className="sp-results tr-float" style={{ maxHeight: maxResults }}>
            {/* 上面已经等过停手了（回车是说"马上翻"），里面不再等一遍 */}
            <TranslateBox text={query} compact fontSize={FONT} wait={0} onResult={history.onResult} />
          </div>
        )}
      </div>
      <style>{`
        html[data-view='spotlight'], html[data-view='spotlight'] body { background: transparent !important; overflow: hidden; }
        .sp-root { position: fixed; left: 0; top: 0; width: 100%; }
        /* 阴影要整个落在四周 24 的透明边里（下方 6 + 18 = 24），超出去的会被窗口的边齐齐切断 */
        .sp-panel {
          display: flex; flex-direction: column; overflow: hidden;
          border-radius: var(--cn-radius-dialog); background: var(--cn-bg-elevated);
          box-shadow: 0 0 0 0.5px var(--cn-edge), 0 6px 18px rgba(16,17,20,0.18);
          animation: sp-in 160ms cubic-bezier(0.2, 0.9, 0.3, 1.1);
        }
        [data-theme='dark'] .sp-panel { box-shadow: 0 0 0 0.5px var(--cn-edge), 0 6px 18px rgba(0,0,0,0.4); }
        @keyframes sp-in { from { opacity: 0; transform: scale(0.98) translateY(-4px); } }
        /* 两头和下面译文的左边、小按钮的右边对齐（24） */
        .sp-bar { display: flex; align-items: center; gap: 14px; height: 68px; padding: 0 24px; flex: none; }
        .sp-bar__icon { color: var(--cn-label-secondary); flex: none; }
        .sp-input {
          flex: 1; min-width: 0; height: 100%; border: 0; outline: 0; background: transparent;
          font: 400 22px/1.2 var(--cn-font-sans); color: var(--cn-label); caret-color: var(--cn-accent);
        }
        .sp-input::placeholder { color: var(--cn-label-tertiary); }
        .sp-kbd {
          flex: none; height: 24px; padding: 0 8px; display: inline-grid; place-items: center; border-radius: 7px;
          font: 500 12px/1 var(--cn-font-sans); color: var(--cn-label-secondary); background: var(--fl-control);
        }
        /* 输入框和译文之间不画线，靠留白分开 */
        .sp-results { display: flex; flex-direction: column; min-height: 0; animation: sp-results-in 200ms var(--cn-ease-out); }
        @keyframes sp-results-in { from { opacity: 0; } }
        .sp-results .tr-box { height: auto; flex: 1 1 auto; min-height: 0; padding: 0 12px 12px; gap: 12px; }
        /* 多个源：上下的留白放在滚动区里面，在这段留白里淡出。放在外面的话，译文长到要滚时会在语言那一行底下、
           离面板底边 12 的地方被齐齐切断。滚动条放进右边的留白、位置一直留着，和划词面板一样（见 TranslatePopup 里的说明） */
        .sp-results .tr-box:has(.tr-box__cards) { padding-bottom: 0; gap: 4px; }
        .sp-results .tr-box__cards {
          flex: 1 1 auto; min-height: 0; margin-right: -10px; padding: 8px 0 12px; overflow-x: hidden; overflow-y: scroll; scrollbar-gutter: stable;
          -webkit-mask-image: linear-gradient(to bottom, transparent, #000 8px, #000 calc(100% - 12px), transparent);
                  mask-image: linear-gradient(to bottom, transparent, #000 8px, #000 calc(100% - 12px), transparent);
        }
      `}</style>
    </div>
  );
}
