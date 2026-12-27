// 独立的 AI 对话窗口：托盘 / 热键打开（空白对话），截图工具条"问 AI"打开（带截图），
// 划词面板里点"在窗口中打开"（带选中的文字和聊过的内容）。关闭 = 隐藏，对话还在。
// 左边可以拉出历史侧栏：存下来的对话（这里、划词面板、识字窗口里聊的）点开就能接着聊。

import { getCurrentWindow } from '@tauri-apps/api/window';
import clsx from 'clsx';
import { PanelLeft, SquarePen } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { ai } from '@/lib/ipc';
import { modKey } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import type { AiContext, ChatDraft, ChatTurn } from '@/lib/types';
import { TitleBar } from '@/ui/TitleBar';
import { IconButton } from '@/ui/controls';
import { notify, Tooltip } from '@/ui/overlays';

import { AiChat, turnsFromHistory, type AiChatHandle, type ChatContext, type ChatStatus } from './AiChat';
import { AiHistory } from './AiHistory';
import { isSeeImage } from './images';
import { still } from './motion';

/** 对话组件当前接的是哪一段：key 变了对话组件就换上这里的内容重新开始 */
interface Session {
  key: string;
  context: ChatContext | null;
  /** 还没发出去的，接着放在输入框里 */
  draft?: ChatDraft | null;
  turns?: ChatTurn[];
  chatId?: string | null;
  model?: string | null;
}

/** 窗口比这窄时历史侧栏浮在对话上面（并排放的话对话区只剩一条） */
const NARROW = 720;
const isNarrow = () => window.innerWidth < NARROW;
const OPEN_KEY = 'ai-history-open';
/** 什么都没带地打开（快捷键、托盘）：这么久以内聊过的，回到那一段；更久的开新的 */
const RESUME_MS = 10 * 60_000;
/** 拖完窗口停手多久再记大小（毫秒）。存一次会通知所有窗口，不能每帧都存 */
const SIZE_DELAY = 800;
/** 浮着的历史滑出去用多久，和 ai.css 里 ai-hist-out 一致 */
const HIST_OUT_MS = 180;

function readOpen(): boolean {
  try {
    return localStorage.getItem(OPEN_KEY) === '1';
  } catch {
    return false;
  }
}

/** 记下用户把窗口拖成了多大，下次按它开。最大化、全屏时的大小不算 */
async function saveSize() {
  const win = getCurrentWindow();
  if ((await win.isMaximized()) || (await win.isFullscreen())) return;
  const [w, h] = [Math.round(window.innerWidth), Math.round(window.innerHeight)];
  const panel = useSettingsStore.getState().settings?.ai.panel;
  if (!panel || (w === panel.windowWidth && h === panel.windowHeight)) return;
  // 还没拖过、就是刚建出来的大小
  if (!panel.windowWidth && w === panel.width && h === panel.height) return;
  await useSettingsStore.getState().update((d) => {
    d.ai.panel.windowWidth = w;
    d.ai.panel.windowHeight = h;
  });
}

export default function AiView() {
  const { t } = useTranslation();
  const chat = useRef<AiChatHandle>(null);
  const [session, setSession] = useState<Session>({ key: 'init', context: null });
  const [status, setStatus] = useState<ChatStatus>({ busy: false, title: '', turnCount: 0, ownDraft: false });
  const seen = useRef(0);
  const counter = useRef(0);
  /** 正在聊的这段在历史里的 id（侧栏里高亮它；它被删了要开新对话） */
  const [activeId, setActiveId] = useState<string | null>(null);
  /** 历史里存的标题（用户可能改过名），只认正在聊的那一段 */
  const [saved, setSaved] = useState<{ id: string; title: string } | null>(null);
  // 侧栏开没开只记宽窗口里的：浮着的那种是翻一下就收的，不能一打开窗口就盖住对话
  const [histOpen, setHistOpen] = useState(() => !isNarrow() && readOpen());
  const [histLeaving, setHistLeaving] = useState(false);
  /** 滑出去之后把它拿掉的定时器：还没滑完又打开了，要撤掉 */
  const histTimer = useRef(0);
  const [narrow, setNarrow] = useState(isNarrow);

  const adopt = useCallback((next: AiContext | null) => {
    // 旧的比新的晚到（页面刚加载好，先自己取了一次最新的）：不能倒回去
    if (!next || next.seq <= seen.current) return;
    seen.current = next.seq;
    const now = chat.current?.status();
    const bare = !next.history?.length && !next.draft;
    let draft = next.draft;
    if (bare && !next.text?.trim()) {
      if (next.images.length === 0) {
        // 只是把窗口叫出来：正在回答、写了一半、刚聊过的都留着，要全新的按 ⌘N
        if (now && (now.busy || now.hasDraft || (now.turnCount > 0 && Date.now() - now.lastAt < RESUME_MS))) {
          chat.current?.focus();
          return;
        }
      } else if (now?.turnCount === 0 && (next.append || now.ownDraft)) {
        // 连着截几张图问 AI：都放进同一个输入框。窗口关掉再打开也一样，只要里面有打了一半的字、加了还没发的图
        chat.current?.addImages(next.images);
        return;
      } else if (now?.ownDraft) {
        // 聊过的那段底下还有写了一半的：截图开的是新对话，那半句跟着过去，不丢
        draft = chat.current?.takeDraft().draft;
      }
    }
    setSession({
      key: `c${next.seq}`,
      context: { text: next.text, images: next.images, source: next.source },
      draft,
      turns: next.history,
      chatId: next.chatId ?? null,
    });
  }, []);
  useEvent('ai-context', adopt);
  useEffect(() => {
    ai.context().then(adopt).catch(() => undefined);
  }, [adopt]);

  const toggleHistory = useCallback(
    (open: boolean) => {
      try {
        if (!narrow) localStorage.setItem(OPEN_KEY, open ? '1' : '0');
      } catch {
        // 存不了只是下次打开不记得侧栏开没开
      }
      window.clearTimeout(histTimer.current);
      // 浮着的滑出去再拿掉；并排的直接收起，对话那边马上铺满
      if (open || !narrow || still()) {
        setHistLeaving(false);
        setHistOpen(open);
        return;
      }
      setHistLeaving(true);
      histTimer.current = window.setTimeout(() => {
        setHistOpen(false);
        setHistLeaving(false);
      }, HIST_OUT_MS);
    },
    [narrow],
  );

  const keys = useRef({ histOpen, narrow, toggleHistory });
  keys.current = { histOpen: histOpen && !histLeaving, narrow, toggleHistory };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const { histOpen: open, toggleHistory: toggle } = keys.current;
      const key = e.key.toLowerCase();
      if (modKey(e) && !e.altKey) {
        if (key === 'w' && !e.shiftKey) {
          e.preventDefault();
          void getCurrentWindow().close();
        } else if (key === 'n' && !e.shiftKey) {
          // 赶在网页自己的「新开窗口」前面拦下（WebView2）
          e.preventDefault();
          chat.current?.newChat();
        } else if (key === 'h' && e.shiftKey) {
          e.preventDefault();
          toggle(!open);
        }
      }
    };
    /** Esc 依次：关大图、关弹层（它们自己先拦下了）→ 收浮着的历史 → 停止回答 */
    const onEsc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      const { histOpen: open, narrow: floating, toggleHistory: toggle } = keys.current;
      if (open && floating) toggle(false);
      else chat.current?.stop();
    };
    let sizeTimer = 0;
    let was = isNarrow();
    const onResize = () => {
      const is = isNarrow();
      if (is !== was) {
        was = is;
        setNarrow(is);
        // 拖窄了：收起来，不变成一块浮层盖住正在看的对话；拖宽了照原来的样子放回去
        window.clearTimeout(histTimer.current);
        setHistLeaving(false);
        setHistOpen(!is && readOpen());
      }
      window.clearTimeout(sizeTimer);
      sizeTimer = window.setTimeout(() => void saveSize().catch(() => undefined), SIZE_DELAY);
    };
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('keydown', onEsc);
    window.addEventListener('resize', onResize);
    return () => {
      window.clearTimeout(sizeTimer);
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('keydown', onEsc);
      window.removeEventListener('resize', onResize);
    };
  }, []);

  const openChat = (id: string) => {
    // 就是正在聊的这段：不重新载入（正在回答的话会被打断）
    if (id === activeId) {
      if (narrow) toggleHistory(false);
      chat.current?.focus();
      return;
    }
    ai.historyGet(id)
      .then((d) => {
        counter.current += 1;
        setSaved({ id: d.id, title: d.title });
        setSession({
          key: `h${counter.current}`,
          context: null,
          turns: turnsFromHistory(d),
          chatId: d.id,
          model: d.model,
        });
        // 窄窗口里侧栏盖着对话：点开一段就收起来
        if (narrow) toggleHistory(false);
      })
      .catch(notify.error);
  };

  const onDeleted = (ids: string[] | null) => {
    // 正在聊的这段被删了：换成一段空白的新对话（接着聊的话它又会被存回来）
    if (activeId && (ids === null || ids.includes(activeId))) {
      // 正在回答的话，换对话时会把半截回答存下来，刚删的就又回来了
      chat.current?.forget();
      counter.current += 1;
      setSession({ key: `n${counter.current}`, context: null });
    }
  };

  const talking = status.turnCount > 0;
  // 旧历史里只发了图的那种，标题存成了「（见附图）」，不照着写
  const named = saved && saved.id === activeId && !isSeeImage(saved.title) ? saved.title : '';
  const title = talking ? named || status.title : undefined;
  const beside = histOpen && !narrow;
  const historyButton = (open: boolean) => (
    <Tooltip content={t(open ? 'ai.history.collapse' : 'ai.history.title')} shortcut="Ctrl+Shift+H">
      <IconButton icon={PanelLeft} label={t(open ? 'ai.history.collapse' : 'ai.history.title')} aria-expanded={open} onClick={() => toggleHistory(!open)} />
    </Tooltip>
  );

  return (
    <div className={clsx('ai-win', beside && 'has-hist', narrow && 'is-narrow')}>
      {/* 侧栏从窗口顶一直到底（和主窗口的侧边栏一样），标题栏只在对话那一边。
          开关侧栏的按钮在两边都是同一个位置：点开、点收，鼠标不用挪 */}
      {histOpen && (
        <AiHistory
          activeId={activeId}
          leaving={histLeaving}
          toggle={historyButton(true)}
          onOpen={openChat}
          onDeleted={onDeleted}
          onRenamed={(id, name) => id === activeId && setSaved({ id, title: name })}
        />
      )}
      {histOpen && narrow && <div className={clsx('ai-hist__scrim', histLeaving && 'is-leaving')} onClick={() => toggleHistory(false)} />}
      <div className="ai-win__main">
        <TitleBar
          leading={beside ? undefined : historyButton(false)}
          detail={title}
          extra={
            talking && (
              <Tooltip content={t('ai.newChat')} shortcut="Ctrl+N">
                <IconButton icon={SquarePen} label={t('ai.newChat')} onClick={() => chat.current?.newChat()} />
              </Tooltip>
            )
          }
        />
        <div className="ai-win__chat">
          <AiChat
            ref={chat}
            origin="window"
            context={session.context}
            resetKey={session.key}
            initialTurns={session.turns}
            initialDraft={session.draft}
            chatId={session.chatId}
            initialModel={session.model}
            onChatId={setActiveId}
            onStatus={setStatus}
          />
        </div>
      </div>
    </div>
  );
}
