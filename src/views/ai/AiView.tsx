// 独立的 AI 对话窗口：托盘 / 热键打开（空白对话），截图工具条"问 AI"打开（带截图），
// 划词面板里点"在窗口中打开"（带选中的文字和聊过的内容）。关闭 = 隐藏，对话还在。
// 左边可以拉出历史侧栏：存下来的对话（这里、划词面板、识字窗口里聊的）点开就能接着聊。

import { getCurrentWindow } from '@tauri-apps/api/window';
import clsx from 'clsx';
import { History } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { ai } from '@/lib/ipc';
import { modKey } from '@/lib/platform';
import type { AiContext, ChatTurn } from '@/lib/types';
import { TitleBar } from '@/ui/TitleBar';
import { IconButton } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { AiChat, turnsFromHistory, type ChatContext } from './AiChat';
import { AiHistory } from './AiHistory';

/** 对话组件当前接的是哪一段：key 变了对话组件就换上这里的内容重新开始 */
interface Session {
  key: string;
  context: ChatContext | null;
  turns?: ChatTurn[];
  chatId?: string | null;
  model?: string | null;
}

/** 窗口比这窄时历史侧栏浮在对话上面（并排放的话对话区只剩一条） */
const NARROW = 720;
const OPEN_KEY = 'ai-history-open';

function readOpen(): boolean {
  try {
    return localStorage.getItem(OPEN_KEY) === '1';
  } catch {
    return false;
  }
}

export default function AiView() {
  const { t } = useTranslation();
  const [session, setSession] = useState<Session>({ key: 'init', context: null });
  const seen = useRef<number | null>(null);
  const counter = useRef(0);
  /** 正在聊的这段在历史里的 id（侧栏里高亮它；它被删了要开新对话） */
  const [activeId, setActiveId] = useState<string | null>(null);
  const [histOpen, setHistOpen] = useState(readOpen);
  const [narrow, setNarrow] = useState(() => window.innerWidth < NARROW);

  const adopt = useCallback((next: AiContext | null) => {
    if (!next || seen.current === next.seq) return;
    seen.current = next.seq;
    setSession({
      key: `c${next.seq}`,
      context: { text: next.text, images: next.images, source: next.source },
      turns: next.history,
      chatId: next.chatId ?? null,
    });
  }, []);
  useEvent('ai-context', adopt);
  useEffect(() => {
    ai.context().then(adopt).catch(() => undefined);
  }, [adopt]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (modKey(e) && e.key.toLowerCase() === 'w') {
        e.preventDefault();
        void getCurrentWindow().close();
      }
    };
    const onResize = () => setNarrow(window.innerWidth < NARROW);
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', onResize);
    };
  }, []);

  const toggleHistory = (open: boolean) => {
    setHistOpen(open);
    try {
      localStorage.setItem(OPEN_KEY, open ? '1' : '0');
    } catch {
      // 存不了只是下次打开不记得侧栏开没开
    }
  };

  const openChat = (id: string) => {
    ai.historyGet(id)
      .then((d) => {
        counter.current += 1;
        setSession({
          key: `h${counter.current}`,
          context: d.context ? { text: d.context.text, images: d.context.images ?? [], source: d.context.source } : null,
          turns: turnsFromHistory(d),
          chatId: d.id,
          model: d.model,
        });
        // 窄窗口里侧栏盖着对话：点开一段就收起来
        if (narrow) setHistOpen(false);
      })
      .catch(notify.error);
  };

  const onDeleted = (ids: string[] | null) => {
    // 正在聊的这段被删了：换成一段空白的新对话（接着聊的话它又会被存回来）
    if (activeId && (ids === null || ids.includes(activeId))) {
      counter.current += 1;
      setSession({ key: `n${counter.current}`, context: null });
    }
  };

  return (
    <div style={{ height: '100%', display: 'flex', flexDirection: 'column' }}>
      <TitleBar title={t('ai.title')} />
      <div className={clsx('ai-win', histOpen && 'has-hist', narrow && 'is-narrow')}>
        {histOpen && (
          <AiHistory activeId={activeId} onOpen={openChat} onDeleted={onDeleted} onClose={() => toggleHistory(false)} />
        )}
        {histOpen && narrow && <div className="ai-hist__scrim" onClick={() => toggleHistory(false)} />}
        <div className="ai-win__chat">
          <AiChat
            origin="window"
            context={session.context}
            resetKey={session.key}
            initialTurns={session.turns}
            chatId={session.chatId}
            initialModel={session.model}
            onChatId={setActiveId}
            toolbar={
              !histOpen || narrow ? (
                <IconButton icon={History} size="sm" label={t('ai.history.title')} active={histOpen} onClick={() => toggleHistory(!histOpen)} />
              ) : undefined
            }
          />
        </div>
      </div>
    </div>
  );
}
