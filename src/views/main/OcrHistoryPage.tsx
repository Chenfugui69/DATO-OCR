// 识字记录：所有识字结果都在这里，可搜索、重新打开、删除。

import { Copy, ScanText, Trash2 } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { dayLabel, formatDateTime, ocrEngineLabel } from '@/lib/format';
import { ocr } from '@/lib/ipc';
import { assetUrl, modKey } from '@/lib/platform';
import { useOcrHistory } from '@/lib/queries';
import { EmptyState, Spinner } from '@/ui/controls';
import { ContextMenu, confirmDialog, notify } from '@/ui/overlays';
import { pickOrder } from '@/views/clipboard-panel/pickOrder';
import { useCardDrag, useKeyHeld, useMultiPick } from '@/views/clipboard-panel/cardGestures';
import { ghostItem, PickBar, PickCheck, usePickKeys } from '@/views/clipboard-panel/PickBar';

import { OcrBatchButton, OcrBatchDropOverlay, OcrBatchPanel, useOcrBatch } from './OcrBatch';
import { PageSearch } from './PageSearch';
import { BarTitle, PageTitle } from './PageTitle';
import { useHeadEdge, useTopOnChange } from './useHeadEdge';

export function OcrHistoryPage() {
  const { t } = useTranslation();
  // 批量识字（选文件 / 拖进窗口），见 OcrBatch.tsx
  const batch = useOcrBatch();
  const [keyword, setKeyword] = useState('');
  const [debounced, setDebounced] = useState('');
  const sentinel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(keyword.trim()), 250);
    return () => window.clearTimeout(id);
  }, [keyword]);

  const query = useOcrHistory(debounced);
  const items = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const total = query.data?.pages[0]?.total ?? 0;

  const head = { title: t('nav.ocr'), count: total > 0 && t('ocrHistory.count', { count: total }) };

  // 顶栏盖在列表上面，滚起来之后底下垫一条玻璃（见 useHeadEdge）
  const pageRef = useRef<HTMLElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  useHeadEdge(pageRef, barRef, bodyRef);
  useTopOnChange(bodyRef, debounced, query.isPlaceholderData);

  // 多选（按住 Ctrl 点选 / 框选）、复制、拖出窗口粘贴，和剪贴板一样（见 cardGestures）
  const { picked, toggle: togglePick, clear: clearPicks } = useMultiPick(bodyRef, true);
  const pickHeld = useKeyHeld('Pick');
  const pickMode = pickHeld || picked.size > 0;
  useEffect(() => clearPicks(), [debounced, clearPicks]);
  const pickRanks = useMemo(() => pickOrder(picked, items), [picked, items]);
  const pickedInOrder = () => [...pickRanks.keys()];
  const copyPicked = () => {
    const ids = pickedInOrder();
    if (ids.length)
      void ocr
        .copyMany(ids)
        .then(() => notify.success(t('clip.copiedMany', { count: ids.length })))
        .catch(notify.error);
  };
  usePickKeys(picked.size, copyPicked, clearPicks);
  const { dragging, onPointerDown } = useCardDrag({
    idsFor: (id) => (picked.has(id) ? pickedInOrder() : [id]),
    itemsFor: (ids) =>
      ids.flatMap((id) => {
        const r = items.find((x) => x.id === id);
        return r ? [ghostItem({ id: r.id, type: 'text', preview: r.preview, charCount: r.charCount, lastUsedAt: r.createdAt })] : [];
      }),
    onDropOutside: (ids) => void ocr.dropPaste(ids).catch(notify.error),
  });
  const draggingIds = new Set(dragging ?? []);

  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting) && query.hasNextPage && !query.isFetchingNextPage) void query.fetchNextPage();
    });
    io.observe(el);
    return () => io.disconnect();
  }, [query]);

  return (
    <section ref={pageRef} className="page page--under">
      <OcrBatchDropOverlay batch={batch} />
      <div ref={barRef} className="lib-bar edge-glass" data-tauri-drag-region>
        {picked.size > 0 ? <PickBar count={picked.size} onCopy={copyPicked} onClear={clearPicks} /> : <BarTitle {...head} />}
        <span className="page__spacer" data-tauri-drag-region />
        <PageSearch value={keyword} onChange={setKeyword} placeholder={t('ocrHistory.search')} />
        <OcrBatchButton batch={batch} />
      </div>
      <div ref={bodyRef} className="page__body page__body--pickable">
        <PageTitle {...head} />
        <OcrBatchPanel batch={batch} />
        {query.isLoading ? (
          <div className="load-more">
            <Spinner size={20} />
          </div>
        ) : items.length === 0 ? (
          <EmptyState icon={ScanText} title={debounced ? t('ocrHistory.noMatch') : t('ocrHistory.empty')} description={debounced ? undefined : t('ocrHistory.emptyDesc')} />
        ) : (
          <div className="ocr-list">
            {items.map((r) => (
              <ContextMenu
                key={r.id}
                items={[
                  { label: t('ocrHistory.open'), icon: ScanText, onSelect: () => void ocr.openRecord(r.id).catch(notify.error) },
                  {
                    label: t('ocrHistory.copy'),
                    icon: Copy,
                    // 列表里只有前 240 个字，复制要到后端取全文
                    onSelect: () =>
                      void ocr
                        .copyMany([r.id])
                        .then(() => notify.success(t('ocr.copied')))
                        .catch(notify.error),
                  },
                  { separator: true },
                  {
                    label: t('common.delete'),
                    icon: Trash2,
                    danger: true,
                    onSelect: () =>
                      void confirmDialog({ title: t('ocrHistory.deleteTitle'), confirmLabel: t('common.delete'), danger: true }).then((ok) => {
                        if (ok) void ocr.deleteRecord(r.id).catch(notify.error);
                      }),
                  },
                ]}
              >
                <div
                  className="ocr-item"
                  data-clip-id={r.id}
                  data-picked={picked.has(r.id)}
                  data-dragging={draggingIds.has(r.id)}
                  // 用 Tab 也走得到，回车、空格打开（里面的勾选框自己收着的按键不算）
                  role="button"
                  tabIndex={0}
                  onKeyDown={(e) => {
                    if ((e.key !== 'Enter' && e.key !== ' ') || e.target !== e.currentTarget) return;
                    e.preventDefault();
                    void ocr.openRecord(r.id).catch(notify.error);
                  }}
                  onClick={(e) => !modKey(e) && void ocr.openRecord(r.id).catch(notify.error)}
                  onPointerDown={(e) => onPointerDown(e, r.id)}
                >
                  {pickMode && <PickCheck checked={picked.has(r.id)} index={pickRanks.get(r.id)} onToggle={() => togglePick(r.id)} />}
                  <div className="ocr-item__thumb">{r.imagePath && <img src={assetUrl(r.imagePath)} alt="" loading="lazy" decoding="async" />}</div>
                  <div className="ocr-item__main">
                    <div className="ocr-item__text">{r.preview || t('ocr.nothing')}</div>
                    <div className="ocr-item__meta cn-numeric" title={formatDateTime(r.createdAt)}>
                      {dayLabel(r.createdAt)} {formatDateTime(r.createdAt).slice(11)} · {ocrEngineLabel(r.engine)} · {t('ocrHistory.chars', { count: r.charCount })}
                    </div>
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
    </section>
  );
}
