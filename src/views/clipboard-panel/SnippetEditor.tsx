// 新建 / 编辑常用片段：标题 + 内容。
// 剪贴板面板里就地盖在面板上（面板窗口很矮，顶上那截还被裁掉了，居中弹的对话框会被切掉一半）；
// 主窗口里是普通的对话框。Ctrl/⌘+Enter 保存，Esc 取消。

import * as RadixDialog from '@radix-ui/react-dialog';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { clipboard } from '@/lib/ipc';
import { modKey } from '@/lib/platform';
import { Button, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import './extras.css';

export interface SnippetDraft {
  /** 改哪条；没有 = 新建 */
  id?: number;
  title: string;
  text: string;
}

/** `buttons`：主窗口的对话框里按钮和别的对话框一样高，面板矮，用小号 */
function SnippetForm({ draft, onDone, buttons = 'sm' }: { draft: SnippetDraft; onDone: (saved: boolean) => void; buttons?: 'sm' | 'md' }) {
  const { t } = useTranslation();
  const [title, setTitle] = useState(draft.title);
  const [text, setText] = useState(draft.text);
  const [busy, setBusy] = useState(false);
  const textRef = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    // 新建时先填内容（标题可以不填，默认取第一行）；改的时候也落在内容上
    window.setTimeout(() => textRef.current?.focus(), 0);
  }, []);
  const save = () => {
    if (!text.trim()) {
      notify.info(t('clip.snippet.emptyContent'));
      return;
    }
    setBusy(true);
    const job = draft.id === undefined ? clipboard.snippetCreate(title, text) : clipboard.snippetUpdate(draft.id, title, text);
    job
      .then(() => onDone(true))
      .catch(notify.error)
      .finally(() => setBusy(false));
  };
  return (
    <form
      className="snippet-form"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
      onKeyDown={(e) => {
        // 面板的快捷键（方向键、数字粘贴…）不归这里：输入框里按的键都在这儿收住
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          onDone(false);
        } else if (e.key === 'Enter' && modKey(e.nativeEvent)) {
          e.preventDefault();
          save();
        }
      }}
    >
      <div className="snippet-form__head">{draft.id === undefined ? t('clip.snippet.new') : t('clip.snippet.edit')}</div>
      <TextField value={title} placeholder={t('clip.snippet.titlePlaceholder')} aria-label={t('clip.snippet.title')} onChange={(e) => setTitle(e.target.value)} />
      <textarea
        ref={textRef}
        className="cn-textarea snippet-form__text"
        value={text}
        placeholder={t('clip.snippet.contentPlaceholder')}
        aria-label={t('clip.snippet.content')}
        onChange={(e) => setText(e.target.value)}
      />
      <div className="snippet-form__actions">
        <Button size={buttons} type="button" onClick={() => onDone(false)}>
          {t('common.cancel')}
        </Button>
        <Button size={buttons} variant="primary" type="submit" disabled={busy}>
          {t('clip.snippet.save')}
        </Button>
      </div>
    </form>
  );
}

/** 剪贴板面板里：盖在面板上的一层（和面板里的预览一样） */
export function SnippetSheet({ draft, onDone }: { draft: SnippetDraft; onDone: (saved: boolean) => void }) {
  return (
    <div className="panel__preview" onClick={() => onDone(false)}>
      <div className="panel__preview-box snippet-sheet" onClick={(e) => e.stopPropagation()}>
        <SnippetForm draft={draft} onDone={onDone} />
      </div>
    </div>
  );
}

/** 主窗口里：普通对话框 */
export function SnippetDialog({ draft, onDone }: { draft: SnippetDraft | null; onDone: (saved: boolean) => void }) {
  const { t } = useTranslation();
  return (
    <RadixDialog.Root open={!!draft} onOpenChange={(open) => !open && onDone(false)}>
      <RadixDialog.Portal>
        <RadixDialog.Overlay className="cn-dialog-overlay" />
        <RadixDialog.Content className="cn-dialog snippet-dialog" aria-describedby={undefined} onOpenAutoFocus={(e) => e.preventDefault()}>
          <RadixDialog.Title className="snippet-dialog__a11y">{t(draft?.id === undefined ? 'clip.snippet.new' : 'clip.snippet.edit')}</RadixDialog.Title>
          {draft && <SnippetForm key={draft.id ?? 'new'} draft={draft} onDone={onDone} buttons="md" />}
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
}
