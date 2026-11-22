// 独立 AI 窗口左边的历史侧栏：按最后聊的时间倒序列出存下来的对话（独立窗口、划词面板、识字窗口里聊的都在），
// 能搜（标题 + 正文）、点开接着聊、改名、删除、清空。划词面板和识字窗口太挤，不放这个列表。

import clsx from 'clsx';
import { History, MessageSquare, PanelLeftClose, Pencil, ScanText, TextSelect, Trash2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { dayGroup, relativeTime } from '@/lib/format';
import { ai } from '@/lib/ipc';
import { useSettings } from '@/lib/settings';
import type { AiChatSource, AiChatSummary } from '@/lib/types';
import { Button, IconButton, SearchField } from '@/ui/controls';
import { confirmDialog, notify, promptDialog } from '@/ui/overlays';

/** 一次取多少段 */
const PAGE = 60;
/** 搜索框停手多久再查（毫秒） */
const SEARCH_DELAY = 200;

const SOURCE_ICON: Record<AiChatSource, typeof MessageSquare> = {
  window: MessageSquare,
  selection: TextSelect,
  ocr: ScanText,
};

export function AiHistory({
  activeId,
  onOpen,
  onDeleted,
  onClose,
}: {
  /** 正在聊的那一段（高亮） */
  activeId: string | null;
  onOpen: (id: string) => void;
  /** 删掉了几段（清空时是全部 = null）：正在聊的那段被删了，窗口要开新对话 */
  onDeleted: (ids: string[] | null) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const settings = useSettings();
  const [keyword, setKeyword] = useState('');
  const [items, setItems] = useState<AiChatSummary[]>([]);
  const [total, setTotal] = useState(0);
  const [loaded, setLoaded] = useState(false);
  /** 最近一次查询的序号：搜索框打字快时，早发的查询晚回来不能盖掉新结果 */
  const seq = useRef(0);
  const shown = useRef(PAGE);

  const load = useCallback(
    (limit: number) => {
      const my = ++seq.current;
      ai.historyList({ keyword: keyword.trim() || null, offset: 0, limit })
        .then((page) => {
          if (my !== seq.current) return;
          setItems(page.items);
          setTotal(page.total);
          setLoaded(true);
        })
        .catch(notify.error);
    },
    [keyword],
  );

  useEffect(() => {
    shown.current = PAGE;
    const timer = window.setTimeout(() => load(PAGE), keyword ? SEARCH_DELAY : 0);
    return () => window.clearTimeout(timer);
  }, [load, keyword]);

  // 别的窗口（划词面板、识字窗口）存了一轮、设置里按天数清理了：列表跟着刷新，保持已经展开的条数
  useEvent('ai-history-changed', () => load(shown.current));

  const loadMore = () => {
    shown.current += PAGE;
    load(shown.current);
  };

  const rename = async (item: AiChatSummary) => {
    const title = await promptDialog({ title: t('ai.history.renameTitle'), initial: item.title });
    if (title === null || !title.trim() || title.trim() === item.title) return;
    await ai.historyRename(item.id, title.trim()).catch(notify.error);
  };

  const remove = async (item: AiChatSummary) => {
    const ok = await confirmDialog({
      title: t('ai.history.deleteTitle'),
      body: t('ai.history.deleteBody'),
      confirmLabel: t('ai.history.delete'),
      danger: true,
    });
    if (!ok) return;
    try {
      await ai.historyDelete([item.id]);
      onDeleted([item.id]);
    } catch (err) {
      notify.error(err);
    }
  };

  const clearAll = async () => {
    const ok = await confirmDialog({
      title: t('ai.history.clearTitle'),
      body: t('ai.history.clearBody'),
      confirmLabel: t('ai.history.clear'),
      danger: true,
    });
    if (!ok) return;
    try {
      await ai.historyClear();
      onDeleted(null);
      notify.success(t('ai.history.cleared'));
    } catch (err) {
      notify.error(err);
    }
  };

  // 按天分组（今天 / 昨天 / 本周 / 几月）：只在组变了的那一条前面放组名
  let lastGroup = '';
  const saving = settings?.ai.saveHistory ?? true;

  return (
    <aside className="ai-hist" aria-label={t('ai.history.title')}>
      <div className="ai-hist__head">
        <History size={14} strokeWidth={1.9} />
        <span className="ai-hist__title">{t('ai.history.title')}</span>
        <span style={{ flex: 1 }} />
        <IconButton icon={PanelLeftClose} size="sm" label={t('ai.history.collapse')} onClick={onClose} />
      </div>
      <div className="ai-hist__search">
        <SearchField value={keyword} onChange={setKeyword} placeholder={t('ai.history.search')} />
      </div>
      {!saving && <div className="ai-hist__off">{t('ai.history.off')}</div>}
      <div className="ai-hist__list">
        {loaded && items.length === 0 && (
          <div className="ai-hist__empty">
            <b>{keyword.trim() ? t('ai.history.noMatch') : t('ai.history.empty')}</b>
            {!keyword.trim() && <span>{t('ai.history.emptyDesc')}</span>}
          </div>
        )}
        {items.map((item) => {
          const group = dayGroup(item.updatedAt);
          const head = group !== lastGroup ? group : null;
          lastGroup = group;
          const SourceIcon = SOURCE_ICON[item.source] ?? MessageSquare;
          return (
            <div key={item.id}>
              {head && <div className="ai-hist__group">{head}</div>}
              <div
                role="button"
                tabIndex={0}
                className={clsx('ai-hist__item', item.id === activeId && 'is-active')}
                title={item.preview || item.title}
                onClick={() => onOpen(item.id)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    onOpen(item.id);
                  }
                }}
              >
                <span className="ai-hist__item-title">{item.title || t('ai.history.untitled')}</span>
                <span className="ai-hist__item-meta">
                  <SourceIcon size={11} strokeWidth={1.9} aria-label={t(`ai.history.source.${item.source}`)} />
                  <span>{t(`ai.history.source.${item.source}`)}</span>
                  <span>·</span>
                  <span>{relativeTime(item.updatedAt)}</span>
                </span>
                <span className="ai-hist__item-acts" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                  <IconButton icon={Pencil} size="sm" label={t('ai.history.rename')} onClick={() => void rename(item)} />
                  <IconButton icon={Trash2} size="sm" label={t('ai.history.delete')} onClick={() => void remove(item)} />
                </span>
              </div>
            </div>
          );
        })}
        {items.length < total && (
          <div className="ai-hist__more">
            <Button size="sm" variant="ghost" onClick={loadMore}>
              {t('ai.history.loadMore')}
            </Button>
          </div>
        )}
      </div>
      {total > 0 && !keyword.trim() && (
        <div className="ai-hist__foot">
          <Button size="sm" variant="ghost" icon={Trash2} onClick={() => void clearAll()}>
            {t('ai.history.clear')}
          </Button>
        </div>
      )}
    </aside>
  );
}
