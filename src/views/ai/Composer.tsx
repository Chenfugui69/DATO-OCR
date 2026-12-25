// 输入框。独立窗口、划词面板、识字窗口用的是同一个，从上到下三段：
//
//   图片小块（有才有）
//   文字；带着选中的文字时，它的小标签写在第一行字的前面
//   加号 · 模型 ……………… 发送
//
// 加号、模型、发送在同一排、同一条中线上；以前窄的那两处把文字和按钮挤在一行，行高对不上，看着高低不齐。

import { ArrowUp, Plus } from 'lucide-react';
import { forwardRef, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import { isImeEnter, isMac } from '@/lib/platform';
import type { ChatQuote } from '@/lib/types';
import { Icon, Spinner } from '@/ui/controls';
import { Tooltip } from '@/ui/overlays';

import { DraftTiles, quoteItem, QuoteTile, type DraftImage, type OpenLight } from './Attachments';
import { MAX_IMAGES, pastedImages } from './images';

/** 发送键的几种样子：没东西可发 / 能发 / 图还没读完，读完就发 / 正在回答，点了停止 */
export type SendState = 'idle' | 'ready' | 'wait' | 'busy';

/** 发送、换行的键怎么写：macOS 用符号，Windows 用键名 */
const SEND_KEYS = isMac ? { send: '↵', line: '⇧↵' } : { send: 'Enter', line: 'Shift+Enter' };

export interface ComposerProps {
  inputRef: RefObject<HTMLTextAreaElement>;
  text: string;
  placeholder: string;
  /** 空着的时候留几行高 */
  rows: number;
  images: DraftImage[];
  quote: ChatQuote | null;
  send: SendState;
  /** 正拖着文件在上面 */
  dropping: boolean;
  /** 模型胶囊 */
  picker: ReactNode;
  onText: (text: string) => void;
  onSend: () => void;
  onStop: () => void;
  onFiles: (files: File[]) => void;
  onRemove: (key: string) => void;
  onGone: (key: string) => void;
  onOpen: OpenLight;
}

export const Composer = forwardRef<HTMLDivElement, ComposerProps>(function Composer(
  { inputRef, text, placeholder, rows, images, quote, send, dropping, picker, onText, onSend, onStop, onFiles, onRemove, onGone, onOpen },
  ref,
) {
  const { t } = useTranslation();
  const file = useRef<HTMLInputElement>(null);
  /** 输入框空着时按退格：先圈出最后一块，再按一下才去掉，免得手快误删 */
  const [armed, setArmed] = useState<string | null>(null);
  const hasTiles = images.length > 0 || !!quote;
  /** 小标签在第一行占了多宽：第一行的字从它后面写起，第二行起照样从最左边 */
  const chip = useRef<HTMLSpanElement>(null);
  const [indent, setIndent] = useState(0);
  useLayoutEffect(() => {
    const el = chip.current;
    if (!el) {
      setIndent(0);
      return;
    }
    const measure = () => el.offsetWidth > 0 && setIndent(el.offsetWidth + 8);
    measure();
    // 框变窄了，标签跟着缩
    const seen = new ResizeObserver(measure);
    seen.observe(el);
    return () => seen.disconnect();
  }, [quote]);

  // 高度跟着字走。程序填字、发出去清空也走这里，不是只在打字时算
  const grow = useCallback(() => {
    const el = inputRef.current;
    if (!el) return;
    const top = el.scrollTop;
    el.style.height = '0';
    el.style.height = `${el.scrollHeight}px`;
    el.scrollTop = top;
  }, [inputRef]);
  useLayoutEffect(grow, [grow, text, rows, placeholder, indent]);
  // 框变宽变窄，折行跟着变
  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    let width = el.clientWidth;
    const seen = new ResizeObserver(() => {
      if (el.clientWidth === width) return;
      width = el.clientWidth;
      requestAnimationFrame(grow);
    });
    seen.observe(el);
    return () => seen.disconnect();
  }, [grow, inputRef]);

  useEffect(() => setArmed(null), [images, quote, text]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey && !isImeEnter(e)) {
      e.preventDefault();
      onSend();
      return;
    }
    if (e.key === 'Backspace' && !text && hasTiles && !e.repeat && !isImeEnter(e)) {
      e.preventDefault();
      const target = images.at(-1)?.key ?? 'quote';
      if (armed === target) onRemove(target);
      else setArmed(target);
      return;
    }
    if (armed && !['Shift', 'Meta', 'Control', 'Alt'].includes(e.key)) setArmed(null);
  };

  const dropQuote = () => {
    onRemove('quote');
    inputRef.current?.focus({ preventScroll: true });
  };

  const hint = send === 'busy' ? t('ai.stop') : send === 'wait' ? t('ai.readingImages') : t('ai.sendHint', SEND_KEYS);
  return (
    <div ref={ref} className="ai-box" data-drop={dropping || undefined}>
      <input
        ref={file}
        type="file"
        accept="image/*"
        multiple
        hidden
        onChange={(e) => {
          onFiles([...(e.target.files ?? [])]);
          e.target.value = '';
        }}
      />
      {images.length > 0 && (
        <DraftTiles
          images={images}
          armed={armed}
          onOpen={onOpen}
          onRemove={onRemove}
          onGone={onGone}
          onLeave={() => inputRef.current?.focus({ preventScroll: true })}
        />
      )}
      <div className="ai-box__line">
        {quote && (
          <span
            ref={chip}
            className="ai-box__quote"
            onKeyDown={(e) => {
              if (e.key !== 'Backspace' && e.key !== 'Delete') return;
              e.preventDefault();
              dropQuote();
            }}
          >
            <QuoteTile quote={quote} armed={armed === 'quote'} onOpen={(from) => onOpen([quoteItem(quote)], 0, from)} onRemove={dropQuote} />
          </span>
        )}
        <textarea
          ref={inputRef}
          className="ai-box__text"
          style={{ '--rows': rows, textIndent: indent || undefined } as React.CSSProperties}
          value={text}
          rows={1}
          placeholder={dropping ? t('ai.dropHint') : placeholder}
          onChange={(e) => onText(e.target.value)}
          onKeyDown={onKeyDown}
          onBlur={() => setArmed(null)}
          // 写得很长、里面滚起来了：标签跟着第一行一起走，不压在后面的字上
          onScroll={(e) => {
            if (chip.current) chip.current.style.translate = `0 ${-e.currentTarget.scrollTop}px`;
          }}
          onPaste={(e) => {
            const pasted = pastedImages(e.clipboardData);
            if (pasted.length === 0) return;
            e.preventDefault();
            onFiles(pasted);
          }}
        />
      </div>
      <div className="ai-box__foot">
        <Tooltip content={t('ai.addImage')} side="top">
          <button
            type="button"
            className="ai-box__plus"
            aria-label={t('ai.addImage')}
            onClick={() => file.current?.click()}
            disabled={images.length >= MAX_IMAGES}
          >
            <Icon icon={Plus} size={18} strokeWidth={2} />
          </button>
        </Tooltip>
        {picker}
        <span className="ai-box__gap" />
        <Tooltip content={hint} side="top">
          {/* 一直是同一个按钮，只换样子：从灰变蓝、从箭头变方块才能过渡。
              没东西可发时不用 disabled：那样悬停不出提示，也不知道回车能发 */}
          <button
            type="button"
            className="ai-send"
            data-state={send}
            aria-label={send === 'busy' ? t('ai.stop') : t('ai.send')}
            aria-disabled={send === 'idle' || undefined}
            aria-busy={send === 'wait' || undefined}
            onClick={() => (send === 'busy' ? onStop() : onSend())}
          >
            {send === 'busy' ? <span className="ai-send__stop" /> : send === 'wait' ? <Spinner size={16} /> : <Icon icon={ArrowUp} size={16} strokeWidth={2.25} />}
          </button>
        </Tooltip>
      </div>
    </div>
  );
});
