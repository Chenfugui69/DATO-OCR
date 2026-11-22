// 翻译记录：划词翻译、输入翻译看到的结果都在这里，按时间倒序，可搜索、收藏、复制原文 / 译文、删除、清空。
// 截图原位翻译是按块批量的，不存（见 Rust 的 storage::translate）。

import { keepPreviousData, useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowRight, Copy, Languages, Star, Trash2 } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { formatDateTime } from '@/lib/format';
import { capture, translate, translateHistory } from '@/lib/ipc';
import { useSettings } from '@/lib/settings';
import type { TranslateHistoryItem } from '@/lib/types';
import { Button, EmptyState, IconButton, SearchField, Segmented, Spinner } from '@/ui/controls';
import { ContextMenu, confirmDialog, notify } from '@/ui/overlays';

const PAGE = 40;

/** 无限滚动的查询（和识字记录一样按 offset 翻页） */
function useTranslateHistoryList(keyword: string, favoriteOnly: boolean) {
  return useInfiniteQuery({
    queryKey: ['translate-history', keyword, favoriteOnly],
    queryFn: ({ pageParam }) => translateHistory.query({ keyword, favoriteOnly, offset: pageParam, limit: PAGE }),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, p) => n + p.items.length, 0);
      return loaded < last.total ? loaded : undefined;
    },
    // 换搜索词 / 收藏筛选时先留着上一次的，免得中间闪一帧空列表
    placeholderData: keepPreviousData,
  });
}

export function TranslateHistoryPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const settings = useSettings();
  const [keyword, setKeyword] = useState('');
  const [debounced, setDebounced] = useState('');
  const [filter, setFilter] = useState<'all' | 'favorites'>('all');
  const sentinel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(keyword.trim()), 250);
    return () => window.clearTimeout(id);
  }, [keyword]);

  const query = useTranslateHistoryList(debounced, filter === 'favorites');
  const items = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const total = query.data?.pages[0]?.total ?? 0;
  // 划词面板、输入翻译在别的窗口存的：收到事件重拉
  const refresh = () => void qc.invalidateQueries({ queryKey: ['translate-history'] });
  useEvent('translate-history-changed', refresh);

  const providers = useQuery({ queryKey: ['translate-providers'], queryFn: translate.providers });
  const providerName = (id: string) => providers.data?.find((p) => p.id === id)?.name ?? id;
  const langName = (code: string) => t(`lang.${code}`, { defaultValue: code });

  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting) && query.hasNextPage && !query.isFetchingNextPage) void query.fetchNextPage();
    });
    io.observe(el);
    return () => io.disconnect();
  }, [query]);

  // 列表里只有预览，复制时取全文
  const copy = (r: TranslateHistoryItem, which: 'source' | 'result') =>
    void translateHistory
      .get(r.id)
      .then((full) => capture.writeText(which === 'source' ? full.source : full.result))
      .then(() => notify.success(t('translateHistory.copied')))
      .catch(notify.error);
  const toggleFavorite = (r: TranslateHistoryItem) => void translateHistory.favorite(r.id, !r.favorite).then(refresh).catch(notify.error);
  const remove = (r: TranslateHistoryItem) =>
    void confirmDialog({ title: t('translateHistory.deleteTitle'), confirmLabel: t('common.delete'), danger: true }).then((ok) => {
      if (ok) void translateHistory.remove([r.id]).then(refresh).catch(notify.error);
    });
  const clearAll = () =>
    void confirmDialog({ title: t('translateHistory.clearTitle'), body: t('translateHistory.clearBody'), confirmLabel: t('translateHistory.clear'), danger: true }).then((ok) => {
      if (!ok) return;
      void translateHistory
        .clear()
        .then((n) => {
          notify.success(t('translateHistory.cleared', { count: n }));
          refresh();
        })
        .catch(notify.error);
    });

  const saving = settings?.translate.saveHistory ?? true;
  const filtered = !!debounced || filter === 'favorites';

  return (
    <section className="page">
      <div className="page__head">
        <div>
          <h1 className="page__title">{t('nav.translateHistory')}</h1>
          <div className="page__sub">{t('translateHistory.count', { count: total })}</div>
        </div>
        <span className="page__spacer" />
        <Segmented
          value={filter}
          options={[
            { value: 'all', label: t('translateHistory.all') },
            { value: 'favorites', label: t('translateHistory.favorites') },
          ]}
          onChange={setFilter}
        />
        <SearchField value={keyword} onChange={setKeyword} placeholder={t('translateHistory.search')} style={{ width: 220 }} />
        <Button size="sm" variant="ghost" icon={Trash2} disabled={total === 0 || filtered} onClick={clearAll}>
          {t('translateHistory.clear')}
        </Button>
      </div>
      <div className="page__body">
        {query.isLoading ? (
          <div className="load-more">
            <Spinner size={20} />
          </div>
        ) : items.length === 0 ? (
          filtered ? (
            <EmptyState icon={Languages} title={t('translateHistory.noMatch')} />
          ) : saving ? (
            <EmptyState icon={Languages} title={t('translateHistory.empty')} description={t('translateHistory.emptyDesc')} />
          ) : (
            <EmptyState icon={Languages} title={t('translateHistory.emptyOff')} description={t('translateHistory.emptyOffDesc')} />
          )
        ) : (
          <div className="ocr-list">
            {items.map((r) => (
              <ContextMenu
                key={r.id}
                items={[
                  { label: t('translateHistory.copyResult'), icon: Copy, onSelect: () => copy(r, 'result') },
                  { label: t('translateHistory.copySource'), icon: Copy, onSelect: () => copy(r, 'source') },
                  { label: r.favorite ? t('translateHistory.unfavorite') : t('translateHistory.favorite'), icon: Star, onSelect: () => toggleFavorite(r) },
                  { separator: true },
                  { label: t('common.delete'), icon: Trash2, danger: true, onSelect: () => remove(r) },
                ]}
              >
                <div className="ocr-item trh-item">
                  <div className="ocr-item__main">
                    <div className="trh-source cn-selectable">{r.source}</div>
                    <div className="trh-result cn-selectable">{r.result}</div>
                    <div className="ocr-item__meta trh-meta">
                      <span>{formatDateTime(r.updatedAt)}</span>
                      <span>·</span>
                      <span className="trh-langs">
                        {langName(r.from)}
                        <ArrowRight size={11} strokeWidth={2} />
                        {langName(r.to)}
                      </span>
                      <span>·</span>
                      <span>{providerName(r.provider)}</span>
                      <span>·</span>
                      <span>{r.origin === 'input' ? t('translateHistory.fromInput') : t('translateHistory.fromSelection')}</span>
                      {r.truncated && (
                        <>
                          <span>·</span>
                          <span>{t('translateHistory.truncated')}</span>
                        </>
                      )}
                    </div>
                  </div>
                  <div className="trh-tools">
                    <IconButton
                      icon={Star}
                      size="sm"
                      active={r.favorite}
                      className={r.favorite ? 'trh-fav' : undefined}
                      label={r.favorite ? t('translateHistory.unfavorite') : t('translateHistory.favorite')}
                      onClick={() => toggleFavorite(r)}
                    />
                    <IconButton icon={Copy} size="sm" label={t('translateHistory.copyResult')} onClick={() => copy(r, 'result')} />
                    <IconButton icon={Trash2} size="sm" label={t('common.delete')} onClick={() => remove(r)} />
                  </div>
                </div>
              </ContextMenu>
            ))}
          </div>
        )}
        <div ref={sentinel} className="load-more">
          {query.isFetchingNextPage && <Spinner size={16} />}
        </div>
      </div>
      <style>{`
        .trh-item { cursor: default; align-items: flex-start; }
        .trh-source, .trh-result {
          display: -webkit-box; -webkit-box-orient: vertical; overflow: hidden; white-space: pre-wrap; word-break: break-word;
        }
        .trh-source { font: var(--cn-text-callout); color: var(--cn-label-secondary); -webkit-line-clamp: 2; }
        .trh-result { margin-top: 4px; font: var(--cn-text-body); color: var(--cn-label); -webkit-line-clamp: 4; }
        .trh-meta { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
        .trh-langs { display: inline-flex; align-items: center; gap: 3px; }
        .trh-tools { display: flex; gap: 2px; flex: none; opacity: 0; transition: opacity var(--cn-duration-fast); }
        .trh-item:hover .trh-tools, .trh-tools:focus-within, .trh-tools:has(.trh-fav) { opacity: 1; }
        .trh-tools .trh-fav { color: var(--cn-orange, #ff9500); }
        .trh-tools .trh-fav svg { fill: currentColor; }
      `}</style>
    </section>
  );
}
