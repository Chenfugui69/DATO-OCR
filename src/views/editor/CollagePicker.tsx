import './collagePicker.css';

import * as Dialog from '@radix-ui/react-dialog';
import { Images, Star, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { formatDateTime } from '@/lib/format';
import { assetUrl } from '@/lib/platform';
import { useShots } from '@/lib/queries';
import type { Shot, ShotPage } from '@/lib/types';
import { Button, EmptyState, Icon, SearchField, Segmented, Spinner } from '@/ui/controls';

const MAX_ADDED = 9;
type Filter = 'all' | 'favorite' | 'longshot';

interface Props {
  excludeId: number | null;
  busy: boolean;
  onClose: () => void;
  onConfirm: (ids: number[]) => void;
}

// 只拼静态图。当前编辑中的图（含未保存标注）由编辑器提供，不能再从图库读取一次。
export function collageCandidates(pages: ShotPage[], excludeId: number | null) {
  const unique = new Map<number, Shot>();
  for (const { items } of pages) {
    for (const shot of items) {
      if (shot.id !== excludeId && (shot.kind === 'normal' || shot.kind === 'longshot')) unique.set(shot.id, shot);
    }
  }
  return [...unique.values()];
}

// 保留选择时的缩略图，换搜索词或翻页后仍能看见、移除之前选中的图。
export function toggleCollagePick(picked: Shot[], shot: Shot): Shot[] {
  if (picked.some((s) => s.id === shot.id)) return picked.filter((s) => s.id !== shot.id);
  return picked.length < MAX_ADDED ? [...picked, shot] : picked;
}

function Thumbnail({ shot }: { shot: Shot }) {
  const [fallback, setFallback] = useState(false);
  return (
    <img
      src={assetUrl(fallback ? shot.filePath : (shot.thumbPath ?? shot.filePath))}
      onError={() => setFallback(true)}
      alt=""
      loading="lazy"
      decoding="async"
      draggable={false}
    />
  );
}

export function CollagePicker({ excludeId, busy, onClose, onConfirm }: Props) {
  const { t } = useTranslation();
  const opener = useRef<HTMLElement | null>(null);
  const search = useRef<HTMLInputElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const [keyword, setKeyword] = useState('');
  const [debounced, setDebounced] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [picked, setPicked] = useState<Shot[]>([]);
  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(keyword.trim()), 200);
    return () => window.clearTimeout(id);
  }, [keyword]);

  const query = useShots({
    keyword: debounced || undefined,
    favoriteOnly: filter === 'favorite',
    kind: filter === 'longshot' ? filter : null,
  });
  useEvent('library-changed', () => void query.refetch());
  const shots = useMemo(() => collageCandidates(query.data?.pages ?? [], excludeId), [query.data, excludeId]);
  const pending = keyword.trim() !== debounced || query.isPlaceholderData || query.isPending;
  // 一整页都可能是动图。继续按游标查询，直到有能选的截图或确实到底了。
  const { fetchNextPage, hasNextPage, isFetching, isError } = query;
  const skipPage = !pending && !shots.length && hasNextPage && !isError;
  useEffect(() => {
    if (skipPage && !isFetching) void fetchNextPage();
  }, [skipPage, isFetching, fetchNextPage]);
  const toggle = (shot: Shot) => setPicked((prev) => toggleCollagePick(prev, shot));
  useEffect(() => {
    const el = strip.current;
    if (el && !el.contains(document.activeElement)) el.scrollLeft = el.scrollWidth;
  }, [picked]);

  return (
    <Dialog.Root open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="cn-dialog-overlay" />
        <Dialog.Content
          className="cn-dialog ed-picker"
          onOpenAutoFocus={(e) => {
            opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
            e.preventDefault();
            search.current?.focus();
          }}
          onCloseAutoFocus={(e) => {
            if (!opener.current?.isConnected) return;
            e.preventDefault();
            opener.current.focus({ preventScroll: true });
          }}
          onEscapeKeyDown={(e) => { if (busy || e.isComposing) e.preventDefault(); }}
          onKeyDown={(e) => e.stopPropagation()}
          onKeyUp={(e) => e.stopPropagation()}
        >
          <header>
            <Dialog.Title className="cn-dialog__title">{t('editor.pickerTitle')}</Dialog.Title>
            <Dialog.Description className="ed-picker__hint">{t('editor.pickerHint', { max: MAX_ADDED })}</Dialog.Description>
          </header>
          <div className="ed-picker__tools">
            <Segmented<Filter>
              options={(['all', 'favorite', 'longshot'] as const).map((value) => ({ value, label: t(`library.filter.${value}`) }))}
              value={filter}
              onChange={setFilter}
            />
            <SearchField ref={search} value={keyword} onChange={setKeyword} placeholder={t('library.search')} aria-label={t('library.search')} />
          </div>
          <div className="ed-picker__results" key={`${filter}:${debounced}`} aria-busy={pending || isFetching}>
            {pending || skipPage ? (
              <div className="ed-picker__loading"><Spinner size={20} /></div>
            ) : (
              <>
                {shots.length > 0 ? (
                  <div className="ed-picker__grid">
                    {shots.map((shot) => {
                      const index = picked.findIndex((s) => s.id === shot.id);
                      const time = formatDateTime(shot.createdAt);
                      const size = `${shot.width} × ${shot.height}`;
                      return (
                        <button
                          key={shot.id}
                          type="button"
                          className="ed-picker__card"
                          aria-pressed={index >= 0}
                          title={`${time} · ${size}`}
                          disabled={busy || (picked.length >= MAX_ADDED && index < 0)}
                          onClick={() => toggle(shot)}
                        >
                          <span className="ed-picker__thumb">
                            <Thumbnail shot={shot} />
                            {index >= 0 && <b className="ed-picker__order cn-numeric">{index + 2}</b>}
                            {shot.favorite && <Icon icon={Star} size={14} />}
                          </span>
                          <span className="ed-picker__meta cn-numeric"><time>{time.slice(5)}</time><span>{size}</span></span>
                        </button>
                      );
                    })}
                  </div>
                ) : !isError && (
                  <EmptyState
                    icon={Images}
                    title={debounced || filter !== 'all' ? t('library.noMatch') : t('editor.pickerEmpty')}
                    description={debounced ? t('library.noMatchDesc') : undefined}
                  />
                )}
                {isError ? (
                  <div className="ed-picker__retry" role="alert">
                    {t('editor.pickerError')}
                    <Button size="sm" loading={isFetching} onClick={() => void (query.isFetchNextPageError ? fetchNextPage() : query.refetch())}>
                      {t('common.retry')}
                    </Button>
                  </div>
                ) : hasNextPage && (
                  <Button className="ed-picker__more" variant="ghost" loading={isFetching} onClick={() => void fetchNextPage()}>
                    {t('editor.pickerMore')}
                  </Button>
                )}
              </>
            )}
          </div>
          <footer className="ed-picker__footer">
            <span className="ed-picker__count cn-numeric" role="status">{picked.length + 1} / {MAX_ADDED + 1}</span>
            <div ref={strip} className="ed-picker__strip">
              {picked.map((shot, i) => (
                <button
                  key={shot.id}
                  type="button"
                  disabled={busy}
                  aria-label={t('editor.pickerRemove', { n: i + 2 })}
                  title={t('editor.pickerRemove', { n: i + 2 })}
                  onClick={() => toggle(shot)}
                >
                  <Thumbnail shot={shot} />
                  <b className="ed-picker__order cn-numeric">{i + 2}</b>
                  <Icon icon={X} size={12} />
                </button>
              ))}
            </div>
            <Button variant="ghost" disabled={busy} onClick={onClose}>{t('common.cancel')}</Button>
            <Button variant="primary" loading={busy} disabled={!picked.length} onClick={() => onConfirm(picked.map((s) => s.id))}>
              {t('editor.layout')}
            </Button>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
