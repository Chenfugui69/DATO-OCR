// 对话那一列：一问一答排下来，正在回答时平滑地跟到底部。
//
// 回答是一段段来的，每六十毫秒刷一次：只有正在写的那一条会重新渲染，别的靠 memo 挡住（按 turn 是不是同一个对象比）。
// 所以给每一条的回调（actions）是一份不变的对象，里面的函数自己去取最新的对话。

import clsx from 'clsx';
import { Check, ChevronRight, CircleAlert, Copy, RotateCw } from 'lucide-react';
import { forwardRef, memo, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { capture, system } from '@/lib/ipc';
import { isSafeLink } from '@/lib/markdown';
import type { ChatErrorCode, ChatTurn } from '@/lib/types';
import { Button, Icon, IconButton } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { ImageTile, quoteItem, QuoteTile, SentImage, type OpenLight } from './Attachments';
import type { LightItem } from './Lightbox';
import { modelName } from './ModelPicker';
import { breathing, StreamText } from './StreamText';

export interface RowActions {
  open: OpenLight;
  /** 重新回答最后一问（没答成时的「重试」也是它） */
  regenerate: () => void;
  /** 打开模型列表 */
  switchModel: () => void;
}

/** 等第一个字超过这么久，说一声在等谁：光一颗点在闪，看不出是在想还是卡住了 */
const SLOW_MS = 8000;

function Waiting({ model }: { model: string }) {
  const { t } = useTranslation();
  const [slow, setSlow] = useState(false);
  const [phase] = useState(breathing);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), SLOW_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return (
    <div className="ai-wait">
      <i className="ai-dot" style={{ animationDelay: phase }} />
      {slow && <span>{t('ai.stillWaiting', { model })}</span>}
    </div>
  );
}

/** 回答上方可折叠的思考过程。默认收着：还在想的时候只有这一行字在流光，想看内容自己点开。 */
function Thought({ text, active }: { text: string; active: boolean }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = body.current;
    if (el && active) el.scrollTop = el.scrollHeight;
  }, [text, active, open]);
  return (
    <div className={clsx('ai-think', open && 'is-open', active && 'is-active')}>
      <button type="button" className="ai-think__head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span>{active ? t('ai.thinkingNow') : t('ai.thought')}</span>
        <Icon icon={ChevronRight} size={14} className="ai-think__chev" />
      </button>
      {open && (
        <div ref={body} className="ai-think__body cn-selectable">
          {text}
        </div>
      )}
    </div>
  );
}

/** 以前的历史里，报错是一整句话存的：`一句人话 · 401 Unauthorized: 原文`。拆开，状态码里还认得出是哪一类 */
function splitError(turn: Pick<ChatTurn, 'error' | 'errorCode' | 'errorDetail'>): { code: ChatErrorCode; title: string; status: string; detail: string } {
  let title = turn.error ?? '';
  let detail = turn.errorDetail ?? '';
  if (!detail) {
    const at = title.indexOf(' · ');
    if (at > 0) [title, detail] = [title.slice(0, at), title.slice(at + 3)];
  }
  const status = /^(\d{3})\b/.exec(detail)?.[1] ?? '';
  const guess: ChatErrorCode = !status ? 'other' : status === '401' || status === '403' ? 'auth' : status === '404' ? 'not_found' : status === '429' ? 'rate' : 'service';
  return { code: turn.errorCode ?? guess, title, status, detail };
}

/** 报错下面除了「重试」还给什么：密钥、地址、没配好这些要去设置里改；限流、服务出错换个模型最快 */
const TO_SETTINGS: ChatErrorCode[] = ['auth', 'not_found', 'setup', 'network'];
const TO_MODELS: ChatErrorCode[] = ['rate', 'service'];

function Failure({ turn, last, actions }: { turn: ChatTurn; last: boolean; actions: RowActions }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const { code, title, status, detail } = splitError(turn);
  // 详情只有一个状态码的不用点开看，旁边已经写着了
  const more = detail.length > status.length;
  const who = [modelName(turn.model), status].filter(Boolean).join(' · ');
  return (
    <div className="ai-fail">
      <Icon icon={CircleAlert} size={16} strokeWidth={2} className="ai-fail__icon" />
      <div className="ai-fail__main">
        <div className="ai-fail__title cn-selectable">{title}</div>
        {(who || more) && (
          <div className="ai-fail__who">
            {who && <span className="cn-selectable">{who}</span>}
            {more && (
              <button type="button" className={clsx('ai-fail__more', open && 'is-open')} aria-expanded={open} onClick={() => setOpen(!open)}>
                {t('ai.errorDetail')}
                <Icon icon={ChevronRight} size={12} strokeWidth={2.25} />
              </button>
            )}
          </div>
        )}
        {open && <div className="ai-fail__detail cn-selectable">{detail}</div>}
        {last && (
          <div className="ai-fail__acts">
            <Button size="sm" onClick={actions.regenerate}>
              {t('ai.retry')}
            </Button>
            {TO_SETTINGS.includes(code) && (
              <Button size="sm" onClick={() => void system.showMain('settings:ai')}>
                {t('ai.checkSettings')}
              </Button>
            )}
            {code === 'offline' && (
              <Button size="sm" onClick={() => void system.showMain('settings:network')}>
                {t('ai.openSettings')}
              </Button>
            )}
            {TO_MODELS.includes(code) && (
              <Button size="sm" onClick={actions.switchModel}>
                {t('ai.switchModel')}
              </Button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function CopyButton({ text }: { text: string }) {
  const { t } = useTranslation();
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const timer = window.setTimeout(() => setDone(false), 1400);
    return () => window.clearTimeout(timer);
  }, [done]);
  return (
    <IconButton
      icon={done ? Check : Copy}
      size="sm"
      label={done ? t('ai.copied') : t('ai.copy')}
      active={done}
      onClick={() =>
        void capture
          .writeText(text)
          .then(() => setDone(true))
          .catch(notify.error)
      }
    />
  );
}

/** 单独一张图最大多大：[宽, 高]，窄的那两处小一号 */
const ONE_IMAGE: Record<'window' | 'panel', [number, number]> = { window: [240, 200], panel: [160, 140] };

function Question({ turn, variant, hideQuote, actions }: { turn: ChatTurn; variant: 'window' | 'panel'; hideQuote?: boolean; actions: RowActions }) {
  const { t } = useTranslation();
  const images = turn.images ?? [];
  const items: LightItem[] = images.map((image) => ({ kind: 'image', image }));
  const label = (i: number) => t('ai.viewImage', { index: i + 1, total: images.length });
  return (
    <>
      {images.length === 1 && <SentImage image={images[0]!} label={label(0)} max={ONE_IMAGE[variant]} onOpen={(from) => actions.open(items, 0, from)} />}
      {images.length > 1 && (
        <div className="ai-msg__images">
          {images.map((image, i) => (
            <ImageTile key={i} image={image} label={label(i)} onOpen={(from) => actions.open(items, i, from)} />
          ))}
        </div>
      )}
      {turn.quote && !hideQuote && <QuoteTile quote={turn.quote} onOpen={(from) => actions.open([quoteItem(turn.quote!)], 0, from)} />}
      {/* 只发了图、没打字：图自己就说明白了，不再写一句「见附图」 */}
      {turn.content && <div className="ai-msg__body cn-selectable">{turn.content}</div>}
    </>
  );
}

const MessageRow = memo(function MessageRow({
  turn,
  last,
  variant,
  hideQuote,
  actions,
}: {
  turn: ChatTurn;
  last: boolean;
  variant: 'window' | 'panel';
  hideQuote?: boolean;
  actions: RowActions;
}) {
  const { t } = useTranslation();
  if (turn.role === 'user') {
    return (
      <div className="ai-msg ai-msg--user">
        <Question turn={turn} variant={variant} hideQuote={hideQuote} actions={actions} />
      </div>
    );
  }
  const model = modelName(turn.model);
  return (
    <div className={clsx('ai-msg ai-msg--assistant', last && 'is-last')}>
      {turn.reasoning && <Thought text={turn.reasoning} active={!!turn.streaming && !turn.content} />}
      {turn.content ? (
        <StreamText className="ai-msg__body cn-selectable" content={turn.content} streaming={!!turn.streaming} />
      ) : (
        turn.streaming && !turn.reasoning && <Waiting model={model} />
      )}
      {turn.notice && <div className="ai-msg__notice">{turn.notice}</div>}
      {turn.error && <Failure turn={turn} last={last} actions={actions} />}
      {/* 报错的已经有「重试」了，不再排一行重新生成；答到一半断掉的留着复制 */}
      {!turn.streaming && (turn.content || !turn.error) && (
        <div className="ai-msg__foot">
          {turn.content && <CopyButton text={turn.content} />}
          {last && !turn.error && <IconButton icon={RotateCw} size="sm" label={t('ai.regenerate')} onClick={actions.regenerate} />}
          <span className="ai-msg__model" title={turn.model}>
            {model}
          </span>
        </div>
      )}
    </div>
  );
});

export interface MessageListHandle {
  /** 回到底部并接着跟（发出一句新的提问时） */
  toBottom: () => void;
}

/** 离底部这么近就算在底部（像素） */
const NEAR = 40;

export const MessageList = forwardRef<
  MessageListHandle,
  {
    turns: ChatTurn[];
    /** 换了一段对话：直接到底，不滑过去 */
    sessionKey: string | number;
    variant: 'window' | 'panel';
    /** 聊的是哪段文字已经写在顶上那一行了，提问上面不再重复 */
    hideQuote?: boolean;
    actions: RowActions;
  }
>(function MessageList({ turns, sessionKey, variant, hideQuote, actions }, ref) {
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLDivElement>(null);
  const streaming = turns.some((m) => m.streaming);

  /** 要不要跟着到底：用户自己往上翻了就不跟，翻回底部再接着跟 */
  const stick = useRef(true);
  /** 用户最后一次动滚动条 / 滚轮 / 触控板 / 键盘的时刻：区分"用户在翻"和"我们自己在跟到底" */
  const userAt = useRef(0);
  /** 最后一次往上滚的时刻：刚开始往上翻、还没离开底部这一小段时，不能又被粘回去 */
  const upAt = useRef(0);
  /** 到这个时刻之前，内容变高了也跟：刚答完（操作按钮那一行才出来）、刚打开一段（图还在加载） */
  const settleUntil = useRef(0);
  const live = useRef(streaming);
  live.current = streaming;
  const raf = useRef(0);

  /** 上下两头的渐隐：停在头 / 尾时不要 */
  const edges = () => {
    const el = list.current;
    if (!el || !box.current) return;
    box.current.toggleAttribute('data-more-above', el.scrollTop > 2);
    box.current.toggleAttribute('data-more-below', el.scrollHeight - el.clientHeight - el.scrollTop > 2);
  };
  /** 每帧往底部靠一截，内容一行行长出来时是平滑地往上推，不是一顿一顿的 */
  const follow = () => {
    if (raf.current) return;
    const step = () => {
      raf.current = 0;
      const el = list.current;
      if (!el || !stick.current) return;
      const gap = el.scrollHeight - el.clientHeight - el.scrollTop;
      if (gap <= 0.5) return;
      const was = el.scrollTop;
      el.scrollTop = was + Math.max(1, gap * 0.22);
      // 滚不动了（缩放比例下 scrollTop 会取整）：停，不空转
      if (el.scrollTop !== was) raf.current = requestAnimationFrame(step);
    };
    raf.current = requestAnimationFrame(step);
  };
  const jump = () => {
    const el = list.current;
    if (el) el.scrollTop = el.scrollHeight;
  };

  useImperativeHandle(ref, () => ({
    toBottom: () => {
      stick.current = true;
      settleUntil.current = performance.now() + 600;
      follow();
    },
  }));

  useLayoutEffect(() => {
    stick.current = true;
    settleUntil.current = performance.now() + 1500;
    jump();
    edges();
  }, [sessionKey]);
  useEffect(() => {
    if (!streaming) settleUntil.current = Math.max(settleUntil.current, performance.now() + 700);
  }, [streaming]);

  // 盯着内容和框的大小，变了才动：不用每帧去量一次滚动高度。
  // 回调里不直接滚，放到下一帧：在这里改滚动位置会再触发一次观察，浏览器会报循环
  useEffect(() => {
    const [el, content] = [list.current, inner.current];
    if (!el || !content) return;
    let frame = 0;
    const seen = new ResizeObserver((entries) => {
      const framed = entries.some((e) => e.target === el);
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        edges();
        if (!stick.current) return;
        // 输入框长高、窗口变矮：底下那几行别被挡住
        if (framed) jump();
        else if (live.current || performance.now() < settleUntil.current) follow();
      });
    });
    seen.observe(el);
    seen.observe(content);
    return () => {
      seen.disconnect();
      cancelAnimationFrame(frame);
      cancelAnimationFrame(raf.current);
      raf.current = 0;
    };
  }, []);

  const touched = () => (userAt.current = performance.now());
  return (
    <div ref={box} className="ai-list">
      <div
        ref={list}
        className="ai-list__scroll"
        onWheel={(e) => {
          touched();
          // 往上滚：马上停止跟随，不等滚动事件
          if (e.deltaY < 0) {
            stick.current = false;
            upAt.current = performance.now();
          }
        }}
        onPointerDown={touched}
        onTouchMove={touched}
        onKeyDown={touched}
        onScroll={(e) => {
          const el = e.currentTarget;
          // 回到底部：恢复跟随。离开底部只有是用户自己翻的才算（跟随时页面本来就落后底部一截）
          if (el.scrollHeight - el.scrollTop - el.clientHeight < NEAR) {
            if (performance.now() - upAt.current > 200) stick.current = true;
          } else if (performance.now() - userAt.current < 800) stick.current = false;
          edges();
        }}
        onClick={(e) => {
          // 回答里的链接用系统浏览器打开，不在窗口里跳走；不是 http(s) / mailto 的一律拦下不开
          const a = (e.target as Element).closest('a, area') as HTMLAnchorElement | HTMLAreaElement | null;
          if (!a) return;
          e.preventDefault();
          if (a.href && isSafeLink(a.href)) void system.openUrl(a.href);
        }}
      >
        <div ref={inner} className="ai-list__inner">
          {turns.map((m, i) => (
            <MessageRow key={m.id} turn={m} last={i === turns.length - 1} variant={variant} hideQuote={hideQuote} actions={actions} />
          ))}
        </div>
      </div>
    </div>
  );
});
