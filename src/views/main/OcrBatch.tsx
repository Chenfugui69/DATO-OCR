// 批量识字：识字记录页顶上的按钮、进度块和拖放提示。
// 排队、识别、存记录、导出都在后端（ocr/batch.rs）；这里只显示进度、发命令。
// 文件路径不经过页面：对话框在后端弹，拖进窗口的文件由后端的窗口事件记下，页面只知道有几个。

import './ocrBatch.css';

import { Check, FileDown, Files, X } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { ocrBatch } from '@/lib/ipc';
import type { OcrBatchDrag, OcrBatchProgress } from '@/lib/types';
import { Button, Icon, IconButton } from '@/ui/controls';
import { notify } from '@/ui/overlays';

export interface OcrBatchState {
  progress: OcrBatchProgress | null;
  /** 正在往窗口里拖文件（还没松手） */
  drag: OcrBatchDrag | null;
  running: boolean;
  pick: () => void;
  cancel: () => void;
  dismiss: () => void;
  exportAs: (format: 'txt' | 'md') => void;
}

export function useOcrBatch(): OcrBatchState {
  const { t } = useTranslation();
  const [progress, setProgress] = useState<OcrBatchProgress | null>(null);
  const [drag, setDrag] = useState<OcrBatchDrag | null>(null);

  // 页面打开时接上正在跑（或刚结束还没关掉）的那一批；事件先到了就以事件为准
  useEffect(() => {
    void ocrBatch
      .status()
      .then((p) => setProgress((prev) => prev ?? p))
      .catch(() => undefined);
  }, []);
  useEvent('ocr-batch', setProgress);

  // 命令返回的是刚开始时的进度：后台线程可能已经发过更新的事件了，同一批的不覆盖
  const adopt = useCallback((p: OcrBatchProgress | null) => {
    if (p) setProgress((prev) => (prev && prev.id === p.id ? prev : p));
  }, []);

  useEvent('ocr-batch-drag', (d) => {
    if (d.kind === 'enter') {
      setDrag(d);
      return;
    }
    setDrag(null);
    if (d.kind !== 'drop') return;
    if (d.count === 0) notify.info(t('ocrBatch.dropNone'));
    else void ocrBatch.startDropped().then(adopt).catch(notify.error);
  });

  const running = progress?.status === 'preparing' || progress?.status === 'running';
  return {
    progress,
    drag,
    running,
    pick: () => void ocrBatch.pick().then(adopt).catch(notify.error),
    cancel: () => void ocrBatch.cancel().catch(notify.error),
    dismiss: () => {
      setProgress(null);
      void ocrBatch.dismiss().catch(() => undefined);
    },
    exportAs: (format) =>
      void ocrBatch
        .exportAs(format)
        .then((path) => path && notify.success(t('ocrBatch.exported', { path })))
        .catch(notify.error),
  };
}

/** 页头右边的"批量识字…"按钮：这一页唯一的主按钮，位置和截图库的"新截图"一样 */
export function OcrBatchButton({ batch }: { batch: OcrBatchState }) {
  const { t } = useTranslation();
  return (
    <Button variant="primary" icon={Files} onClick={batch.pick} disabled={batch.running} title={t('ocrBatch.hint')}>
      {t('ocrBatch.start')}
    </Button>
  );
}

/** 拖着文件进窗口时盖在列表上的提示 */
export function OcrBatchDropOverlay({ batch }: { batch: OcrBatchState }) {
  const { t } = useTranslation();
  const drag = batch.drag;
  if (!drag) return null;
  return (
    <div className="ocr-batch-drop" data-empty={drag.count === 0}>
      <Icon icon={Files} size={28} />
      <div className="ocr-batch-drop__title">{drag.count > 0 ? t('ocrBatch.dropTitle') : t('ocrBatch.dropNone')}</div>
      {drag.count > 0 && <div className="ocr-batch-drop__sub">{t('ocrBatch.dropCount', { count: drag.count })}</div>}
    </div>
  );
}

/** 进度块（列表上面一块灰底）：跑着的时候是进度条和当前文件，结束后是结果和导出按钮 */
export function OcrBatchPanel({ batch }: { batch: OcrBatchState }) {
  const { t } = useTranslation();
  const p = batch.progress;
  if (!p) return null;
  const finished = p.status === 'done' || p.status === 'cancelled';
  const pageOf = (page: number | null, pages: number | null) => (page != null && pages != null ? t('ocrBatch.page', { page, pages }) : null);

  let title: string;
  let sub: string | null = null;
  let fraction = 0;
  if (p.status === 'preparing') {
    title = t('ocrBatch.preparing', { index: p.fileIndex, count: p.fileCount });
    fraction = p.fileCount ? p.fileIndex / p.fileCount : 0;
    sub = p.currentFile;
  } else if (p.status === 'running') {
    title = t('ocrBatch.progress', { done: p.done, total: p.total });
    fraction = p.total ? p.done / p.total : 0;
    sub = p.currentFile
      ? [t('ocrBatch.file', { index: p.fileIndex, count: p.fileCount }), p.currentFile, pageOf(p.currentPage, p.currentPages)].filter(Boolean).join(' · ')
      : null;
  } else if (p.status === 'done') {
    title = t('ocrBatch.done', { ok: p.succeeded, failed: p.failed });
    sub = t('ocrBatch.chars', { count: p.chars });
  } else {
    title = t('ocrBatch.cancelled', { done: p.done, total: p.total });
    sub = p.succeeded > 0 ? t('ocrBatch.chars', { count: p.chars }) : null;
  }
  if (p.cancelling && !finished) sub = t('ocrBatch.cancelling');

  return (
    <div className="ocr-batch" data-status={p.status}>
      <div className="ocr-batch__head">
        <Icon icon={p.status === 'done' ? Check : Files} size={18} className="ocr-batch__icon" />
        <div className="ocr-batch__text">
          <div className="ocr-batch__title">{title}</div>
          {sub && <div className="ocr-batch__sub">{sub}</div>}
        </div>
        {finished ? (
          <>
            {p.exportable && (
              <>
                <Button size="sm" icon={FileDown} onClick={() => batch.exportAs('txt')}>
                  {t('ocrBatch.exportTxt')}
                </Button>
                <Button size="sm" icon={FileDown} onClick={() => batch.exportAs('md')}>
                  {t('ocrBatch.exportMd')}
                </Button>
              </>
            )}
            <IconButton icon={X} size="sm" label={t('common.close')} onClick={batch.dismiss} />
          </>
        ) : (
          <Button size="sm" onClick={batch.cancel} disabled={p.cancelling}>
            {t('common.cancel')}
          </Button>
        )}
      </div>
      {!finished && (
        <div className="ocr-batch__bar">
          <div style={{ width: `${Math.round(Math.min(1, fraction) * 100)}%` }} />
        </div>
      )}
      {p.notices.length > 0 && (
        <ul className="ocr-batch__notices">
          {p.notices.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ul>
      )}
      {p.errors.length > 0 && (
        <details className="ocr-batch__errors">
          <summary>{t('ocrBatch.failures', { count: p.failed })}</summary>
          <ul>
            {p.errors.map((e, i) => (
              <li key={i}>
                <span className="ocr-batch__err-file">{[e.file, pageOf(e.page, e.pages)].filter(Boolean).join(' · ')}</span>
                <span className="ocr-batch__err-msg">{e.message}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
