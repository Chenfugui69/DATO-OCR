// AI 对话组件：划词面板、识字窗口、独立 AI 窗口共用。这里只管状态（在问什么、答到哪、存没存）和拼装，
// 画面分在几个文件里：输入框 Composer、带的东西 Attachments、对话那一列 Messages、模型 ModelPicker、看大图 Lightbox。
//
// - 带进来的内容（选中的文字 / 识字结果 / 截图）和用户自己加的图是同一份草稿，都显示在输入框里，附在提问上一起发出去；
//   快捷提问里的 {text} 换成上文文字。
// - 回答是流式的，随时可以停。
// - 每答完一轮（出错 / 停下的也算）整段存进对话历史（设置里能关），独立 AI 窗口的历史侧栏里翻看、接着聊。

import './ai.css';

import { Sparkles, SquarePen } from 'lucide-react';
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MutableRefObject,
  type ReactNode,
  type RefObject,
} from 'react';
import { useTranslation } from 'react-i18next';

import i18n from '@/i18n';
import { ai, AppError, system } from '@/lib/ipc';
import { useSettings } from '@/lib/settings';
import type {
  AiChatDetail,
  AiChatMessage,
  AiChatSource,
  AiContext,
  ChatDraft,
  ChatErrorCode,
  ChatEvent,
  ChatImage,
  ChatMessage,
  ChatQuote,
  ChatTurn,
  QuickPrompt,
} from '@/lib/types';
import { Button, EmptyState, IconButton } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { quoteItem, QuoteTile, type DraftImage } from './Attachments';
import { Composer, type SendState } from './Composer';
import { isSeeImage, MAX_IMAGES, pastedImages, pickImages, readImage } from './images';
import { Lightbox, type LightState } from './Lightbox';
import { MessageList, type MessageListHandle, type RowActions } from './Messages';
import { modelOptions, ModelPicker } from './ModelPicker';
import { EASE_SHEET, still } from './motion';

export { imageUrl } from './images';

export interface ChatContext {
  text?: string | null;
  images: ChatImage[];
  /** 上下文从哪来，决定标签怎么写：选中的文字 / 识字结果 */
  source?: AiContext['source'];
}

/** 宿主窗口能对对话做的事 */
export interface AiChatHandle {
  /** 开新对话；还没发出去的草稿留着 */
  newChat: () => void;
  /** 把图放进还没发出去的草稿 */
  addImages: (images: ChatImage[]) => void;
  focus: () => void;
  /** 正在回答的停下来；没在回答返回 false */
  stop: () => boolean;
  /** 这段对话在历史里被删掉了：接下来换走它时别再存回去 */
  forget: () => void;
  /** 刚加进来、还在读的图读完了（读不动的最多等几秒） */
  imagesReady: () => Promise<void>;
  /**
   * 没发出去的草稿抄一份走（空的是 null）。里面的图从此归拿走的那边管，这边清空、卸载时不放。
   * `quote`：带进来的那段文字还在不在输入框里（用户可以把它去掉）
   */
  takeDraft: () => { draft: ChatDraft | null; quote: boolean };
  /** hasDraft：输入框里有东西；ownDraft：是用户自己打的字、加的图（不只是带进来的那段文字） */
  status: () => { busy: boolean; turnCount: number; hasDraft: boolean; ownDraft: boolean; lastAt: number };
  /** 全摊开要多高 */
  need: () => ChatNeed;
  /** 一句话说这是哪段对话：第一条提问的开头，还没聊就是打了一半的字 */
  label: () => string;
}

export interface ChatStatus {
  busy: boolean;
  /** 这段对话叫什么：第一条提问的开头；还没聊是空的 */
  title: string;
  turnCount: number;
  /** 输入框里有用户自己打的字、加的图，还没发 */
  ownDraft: boolean;
}

export interface ChatNeed {
  height: number;
  stage: 'empty' | 'chat';
}

type Turn = ChatTurn;

interface Draft {
  images: DraftImage[];
  quote: ChatQuote | null;
}

/** 一次进行中的回答 */
interface Run {
  id: string;
  /** 往哪一条里写 */
  reply: string;
  /** 收到了还没刷到界面上的 */
  text: string;
  reasoning: string;
  timer: number;
  /** 被停下的时刻；0 = 没停 */
  stoppedAt: number;
}

const newId = () => Math.random().toString(36).slice(2, 10);

/** 流式回答攒这么久（毫秒）才往界面上刷一次：每个 delta 都刷的话，长回答每来几个字就要整段重做 Markdown + 净化 + 切段 */
const FLUSH_MS = 60;
/** 停下之后这么久以内到的还收：后端停下前攒着的最后一段会再送来一次 */
const TAIL_MS = 400;
/** 标题从第一条提问里取多少个字 */
const TITLE_CHARS = 40;
/** 挪去别的窗口之前，等正在读的图最多等这么久（毫秒） */
const IMAGES_WAIT = 3000;

/** 已经连同对话、草稿交给别处的图（独立 AI 窗口、收起的抽屉）：归那边管，这边清空对话时不能放掉 */
const handedOff = new Set<string>();

/** 每段对话（交给外面的那份 turns 数组）在历史里的 id：挪去独立窗口时带过去，那边接着存进同一段 */
const chatOf = new WeakMap<ChatTurn[], string>();
/** 已经挪去独立窗口的对话：这边不再往历史里存它（不然两边各存各的，互相覆盖） */
const handedOffChats = new Set<string>();

/** 对话要挪去别的窗口接着聊时调用：里面用户加的图从此归新窗口释放，这边也不再存这段对话 */
export function handOffChatImages(turns: ChatTurn[]) {
  for (const m of turns) for (const img of m.images ?? []) if (img.kind === 'store') handedOff.add(img.id);
  const id = chatOf.get(turns);
  if (id) handedOffChats.add(id);
}

/** 这段对话（`onTurnsChange` 给出去的那份）在历史里的 id；还没问过就是 undefined */
export function chatIdOf(turns: ChatTurn[]): string | undefined {
  return chatOf.get(turns);
}

/** 历史里存的一条 → 对话组件里的一条 */
export function turnsFromHistory(detail: AiChatDetail): ChatTurn[] {
  const text = detail.context?.text?.trim() ? detail.context.text : null;
  const first = detail.messages.findIndex((m) => m.role === 'user');
  return detail.messages.map((m, i) => ({
    id: newId(),
    role: m.role,
    content: m.images.length > 0 && isSeeImage(m.content) ? '' : m.content,
    sent: m.sent ?? (isSeeImage(m.content) ? m.content : undefined),
    images: m.images,
    quote: i === first && text ? { text, source: detail.context?.source } : undefined,
    template: m.template ?? undefined,
    model: m.model ?? undefined,
    reasoning: m.reasoning ?? undefined,
    error: m.error ?? undefined,
    at: m.at ?? undefined,
    streaming: false,
  }));
}

/** 对话组件里的一条 → 存进历史的一条 */
function toHistory(m: ChatTurn): AiChatMessage {
  return {
    role: m.role,
    content: m.content,
    sent: m.sent ?? null,
    reasoning: m.reasoning || null,
    images: m.images ?? [],
    model: m.model ?? null,
    // 库里只有一栏：人话和原文接在一起存，读出来再拆（Messages 的 splitError）
    error: m.error ? (m.errorDetail ? `${m.error} · ${m.errorDetail}` : m.error) : null,
    template: m.template ?? null,
    at: m.at ?? null,
  };
}

/** 对话全摊开要多高：顶上那一行、每条消息、输入框各自的高加起来。消息那一块按里面内容的高算，不是现在露出来的高；开场上下的空各留 12 */
function tallOf(root: HTMLElement | null): number {
  let h = 0;
  for (const el of root?.children ?? []) {
    if (!(el instanceof HTMLElement) || el.classList.contains('ai-light')) continue;
    if (el.classList.contains('ai__space')) {
      h += 12;
      continue;
    }
    const s = getComputedStyle(el);
    h += (el.querySelector<HTMLElement>(':scope > .ai-list__scroll > .ai-list__inner') ?? el).offsetHeight + parseFloat(s.marginTop) + parseFloat(s.marginBottom);
  }
  return Math.ceil(h);
}

const storeIds = (images: ChatImage[]) => images.flatMap((i) => (i.kind === 'store' ? [i.id] : []));
const turnImages = (turns: ChatTurn[]) => turns.flatMap((m) => m.images ?? []);
const draftImages = (draft: Draft) => draft.images.flatMap((i) => (i.image ? [i.image] : []));
const toDraft = (image: ChatImage, order: number): DraftImage => ({ key: newId(), state: 'ready', image, order });

/**
 * 不要了的图从后端内存图库里放掉（只有对话自己的图会真的被放，别处的 id 后端不认）。
 * 发出去的图后面每一轮还要随历史重发，所以只在对话清空 / 换上下文 / 组件卸载时放；`keep` 里的是接下来还要用的。
 */
function releaseImages(images: ChatImage[], keep: ChatImage[] = []) {
  const kept = new Set(storeIds(keep));
  const ids = [...new Set(storeIds(images))].filter((id) => !handedOff.has(id) && !kept.has(id));
  if (ids.length > 0) void ai.releaseImages(ids).catch(() => undefined);
}

/** 把上文和提问拼成发给模型的一条消息。快捷提问的模板里 {text} 换成上文（没有就指向图片，再没有就是打的字） */
function compose(question: string, quote: ChatQuote | null, hasImages: boolean, template?: string): string {
  const text = quote?.text.trim();
  if (template) {
    const about = text || (hasImages ? i18n.t('ai.seeImage') : '');
    const filled = template.split('{text}').join(about || question);
    // 有上文或图时，已经打的字是补充要求，接在后面
    const asked = about && question ? `${filled}\n\n${question}` : filled;
    // 用户自己写的模板里没有 {text}：上文照样要带上
    return text && !template.includes('{text}') ? compose(asked, quote, hasImages) : asked;
  }
  if (!text) return question || (hasImages ? i18n.t('ai.seeImage') : '');
  return `${i18n.t('ai.contextIntro')}\n\n<context>\n${text}\n</context>\n\n${question || (hasImages ? i18n.t('ai.seeImage') : '')}`;
}

const shorten = (content: string): string => {
  const text = content.replace(/\s+/g, ' ').trim();
  if (!text || isSeeImage(text)) return i18n.t('ai.imageChat');
  const chars = [...text];
  return chars.length > TITLE_CHARS ? `${chars.slice(0, TITLE_CHARS).join('')}…` : text;
};
const titleOf = (turns: ChatTurn[]): string => {
  const first = turns.find((m) => m.role === 'user');
  return first ? shorten(first.content) : '';
};

/** 状态 + 一份随时是最新的引用：回答是一段段回来的，回调里要拿到这一刻的对话，不是发问那时候的 */
function useLive<T extends object | string>(init: () => T): [T, MutableRefObject<T>, (next: T | ((prev: T) => T)) => void] {
  const [value, setValue] = useState(init);
  const ref = useRef(value);
  const set = useCallback((next: T | ((prev: T) => T)) => {
    ref.current = typeof next === 'function' ? (next as (prev: T) => T)(ref.current) : next;
    setValue(ref.current);
  }, []);
  return [value, ref, set];
}

/** 开场时草稿里先放什么：带过来的草稿里的图在前，新带进来的在后。接着旧对话聊的不放上文：第一条提问里已经带着了 */
function openingDraft(context: ChatContext | null, turns?: ChatTurn[], left?: ChatDraft | null): Draft {
  const fresh = turns?.length ? null : context;
  return {
    images: [...(left?.images ?? []), ...(fresh?.images ?? [])].slice(0, MAX_IMAGES).map(toDraft),
    quote: fresh?.text?.trim() ? { text: fresh.text, source: fresh.source } : null,
  };
}

export interface AiChatProps {
  context: ChatContext | null;
  /** 变了就开新对话（换了上下文） */
  resetKey: string | number;
  /** 窄的版式：划词面板、识字窗口那一列。不给就是独立窗口的大版式 */
  compact?: boolean;
  /**
   * 高度跟着内容走（划词面板的抽屉）：没有大标题，快捷提问和右上角的按钮排在一行
   */
  fit?: boolean;
  /** 这会儿露不露面。划词面板里几段对话一直挂着、只露出一段：藏起来时要把看大图、选模型的那一层也关掉，它们不在这段对话里面，会留在别的内容上面 */
  active?: boolean;
  /** 外面的高度跟着内容走时给：内容、输入框变高变矮了叫一声，要多高问 `need()`，长不长由外面定 */
  onNeed?: () => void;
  /** 顶栏右侧附加按钮（比如划词面板里的"返回翻译"），只有窄的版式有顶栏 */
  toolbar?: ReactNode;
  /** 图片拖到哪一块上都收。不给就是对话自己那一块；划词面板没聊时对话只有矮矮一条，拖到上面的译文上也要接得住 */
  dropArea?: RefObject<HTMLElement>;
  /** 接着已有的对话聊（从划词面板挪到独立窗口时） */
  initialTurns?: ChatTurn[];
  /** 别处打了一半、还没发出去的：放进输入框接着写。跟着 resetKey 一起换 */
  initialDraft?: ChatDraft | null;
  onTurnsChange?: (turns: ChatTurn[]) => void;
  /** 打开就直接问这句（划词面板底部输入框里打的字）；id 变了才算新的一问 */
  ask?: { id: number; text: string } | null;
  /** 存进历史时记的来源；不给就按用法猜（识字窗口的上下文是 ocr，划词面板是紧凑的） */
  origin?: AiChatSource;
  /** 接着的是历史里哪一段（从历史打开、从划词面板挪过来）；跟着 resetKey 一起换 */
  chatId?: string | null;
  /** 接着旧对话时用它当时的模型（`服务商id/模型名`），跟着 resetKey 一起换 */
  initialModel?: string | null;
  /** 正在聊的这段在历史里的 id 变了（开了新对话 / 第一次提问） */
  onChatId?: (id: string | null) => void;
  onStatus?: (status: ChatStatus) => void;
}

export const AiChat = forwardRef<AiChatHandle, AiChatProps>(function AiChat(
  { context: initial, resetKey, compact = false, fit = false, active = true, onNeed, toolbar, dropArea, initialTurns, initialDraft, onTurnsChange, ask: pendingAsk, origin, chatId: initialChatId, initialModel, onChatId, onStatus },
  handle,
) {
  const { t } = useTranslation();
  const settings = useSettings();
  const cfg = settings?.ai;
  const variant = compact ? 'panel' : 'window';
  const source: AiChatSource = origin ?? (initial?.source === 'ocr' ? 'ocr' : compact ? 'selection' : 'window');

  const [turns, turnsRef, setTurns] = useLive<Turn[]>(() => (initialTurns ?? []).map((m) => ({ ...m, streaming: false })));
  const [draft, draftRef, setDraft] = useLive<Draft>(() => openingDraft(initial, initialTurns, initialDraft));
  const [input, inputNow, setInput] = useLive<string>(() => initialDraft?.input ?? '');
  const [model, setModel] = useState('');
  const [picking, setPicking] = useState(false);
  const [light, setLight] = useState<LightState | null>(null);
  const [dropping, setDropping] = useState(false);
  /** 图还没读完就按了发送：记下要发什么，读完自动发 */
  const [waiting, setWaiting] = useState<{ quick?: QuickPrompt } | null>(null);

  const rootRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const listRef = useRef<MessageListHandle>(null);

  /** 正在进行的那次回答；停下后先挪到 tail，收完最后一段尾巴才算完 */
  const running = useRef<Run | null>(null);
  const tail = useRef<Run | null>(null);
  /** 最后一次聊是什么时候（独立窗口用它判断再按快捷键要不要开新的） */
  const lastAt = useRef(0);
  /** 正在存的那次：图要等它存完才能放，不然存进历史的对话里没有图 */
  const saving = useRef<Promise<unknown>>(Promise.resolve());
  /** 用户自己把上文去掉了：后面上文再变也不塞回来 */
  const quoteDropped = useRef(false);

  /** 这段对话在历史里的 id：第一次提问时才定（空对话不存），开新对话清掉 */
  const chatIdRef = useRef<string | null>(initialChatId ?? null);
  const hooks = useRef({ onChatId, onStatus });
  hooks.current = { onChatId, onStatus };
  const setChatId = (id: string | null) => {
    chatIdRef.current = id;
    hooks.current.onChatId?.(id);
  };

  const models = useMemo(() => modelOptions(cfg?.providers), [cfg?.providers]);
  const has = (v?: string | null) => !!v && models.some((m) => m.value === v);
  const activeModel = has(model) ? model : has(cfg?.defaultModel) ? cfg!.defaultModel : (models[0]?.value ?? '');
  const thinking = cfg?.thinking ?? 'auto';
  /** 回调里要用的最新设置 */
  const now = useRef({ activeModel, thinking, models, save: true, source });
  now.current = { activeModel, thinking, models, save: cfg?.saveHistory !== false, source };

  const focus = () => inputRef.current?.focus({ preventScroll: true });

  // ───────────── 存历史、收尾 ─────────────

  /** 整段存进历史（设置里关了、已经挪去别的窗口的不存）。出错的也存：不然换个对话，那句提问就找不回来了 */
  const persist = (list: Turn[]) => {
    const id = chatIdRef.current;
    if (!id || handedOffChats.has(id) || !now.current.save) return;
    const messages = list.filter((m) => !m.streaming && !(m.role === 'assistant' && !m.content && !m.reasoning && !m.error));
    if (!messages.some((m) => m.role === 'assistant')) return;
    const quote = messages.find((m) => m.quote)?.quote;
    const chat = {
      id,
      model: now.current.activeModel || null,
      source: now.current.source,
      context: quote ? { text: quote.text, images: [], source: quote.source } : null,
      messages: messages.map(toHistory),
    };
    // 一次存完再存下一次：带图的那次要先编码、写文件，慢；同时存的话，少一轮的那份可能后写进去，把全的盖掉
    saving.current = saving.current.then(() => ai.historySave(chat).catch((err) => console.warn('保存 AI 对话历史失败', err)));
  };

  const patch = (id: string, fn: (m: Turn) => Turn) => setTurns((all) => (all.some((m) => m.id === id) ? all.map((m) => (m.id === id ? fn(m) : m)) : all));

  /** 把攒着的正文、思考过程刷到界面上 */
  const flush = (run: Run) => {
    window.clearTimeout(run.timer);
    run.timer = 0;
    if (!run.text && !run.reasoning) return;
    const { text, reasoning } = run;
    run.text = run.reasoning = '';
    patch(run.reply, (m) => ({ ...m, content: m.content + text, reasoning: reasoning ? (m.reasoning ?? '') + reasoning : m.reasoning }));
  };

  /** 离开现在这段对话之前：正在回答的停下，已经出来的那半截存好，再把不用的图放掉 */
  const retire = (keep: ChatImage[] = []) => {
    // 刚点了停止、还在等最后一段尾巴的也算：不在这里存，等着存的那个定时器看到换了对话就不管了
    const run = running.current ?? tail.current;
    if (run) {
      if (!run.stoppedAt) void ai.cancel(run.id).catch(() => undefined);
      flush(run);
      patch(run.reply, (m) => ({ ...m, streaming: false }));
      persist(turnsRef.current);
    }
    running.current = null;
    tail.current = null;
    const images = [...turnImages(turnsRef.current), ...draftImages(draftRef.current)];
    void saving.current.finally(() => releaseImages(images, keep));
  };
  const retireRef = useRef(retire);
  retireRef.current = retire;

  useEffect(() => {
    const next = (initialTurns ?? []).map((m) => ({ ...m, streaming: false }));
    const incoming = [...(initialDraft?.images ?? []), ...(initial?.images ?? [])];
    retireRef.current([...turnImages(next), ...incoming]);
    // 别处交过来的图从此归这边管
    for (const id of storeIds(initialDraft?.images ?? [])) handedOff.delete(id);
    setTurns(next);
    const opening = openingDraft(initial, initialTurns, initialDraft);
    setDraft(opening);
    if (incoming.length > MAX_IMAGES) {
      notify.info(t('ai.maxImages', { count: MAX_IMAGES }));
      releaseImages(incoming, draftImages(opening));
    }
    setInput(initialDraft?.input ?? '');
    setWaiting(null);
    setLight(null);
    setPicking(false);
    quoteDropped.current = false;
    lastAt.current = next.length > 0 ? Date.now() : 0;
    setChatId(initialChatId ?? null);
    if (initialModel) setModel(initialModel);
    // 不让浏览器为了露出输入框去滚动外层（划词面板的抽屉还在滑进来的路上，一滚整块内容就跳）
    const timer = window.setTimeout(() => {
      focus();
      // 带着写了一半的字进来：光标放在后面，接着写
      const end = inputNow.current.length;
      if (end > 0) inputRef.current?.setSelectionRange(end, end);
    }, 50);
    return () => window.clearTimeout(timer);
    // initial 跟着 resetKey 一起变，只认 resetKey
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [resetKey]);

  useLayoutEffect(() => {
    if (active) return;
    setLight(null);
    setPicking(false);
  }, [active]);

  // 上文在外面改了（识字结果改了错字、划词原文改了），还没发出去就跟着换
  const quoteText = initial?.text;
  useEffect(() => {
    if (turnsRef.current.length > 0 || quoteDropped.current || !quoteText?.trim()) return;
    setDraft((d) => (d.quote?.text === quoteText ? d : { ...d, quote: { text: quoteText, source: initial?.source } }));
    // 只看文字变没变
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [quoteText]);

  // 卸载（关面板、切布局）：还在回答的停掉，免得后端一直往没人听的通道里推；用户加的图放掉。
  // 晚一拍再做：开发模式下 React 会先卸一次再装回来，当场放的话带进来的图就没了
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      window.setTimeout(() => {
        if (!mounted.current) retireRef.current();
      }, 0);
    };
  }, []);

  useEffect(() => {
    // 先记下这份对话是历史里的哪一段，外面拿到它去挪窗口时才查得到
    if (chatIdRef.current) chatOf.set(turns, chatIdRef.current);
    onTurnsChange?.(turns);
  }, [turns, onTurnsChange]);

  const busy = turns.some((m) => m.streaming);
  const title = titleOf(turns);
  const ownDraft = !!input.trim() || draft.images.length > 0;
  useEffect(() => {
    hooks.current.onStatus?.({ busy, title, turnCount: turns.length, ownDraft });
  }, [busy, title, turns.length, ownDraft]);

  // ───────────── 提问 ─────────────

  /** 发出第一句：输入框从窗口中间滑到底部。记下它原来在哪，排好新位置之后从原来那里滑过去 */
  const flipFrom = useRef<number | null>(null);
  const stage = turns.length === 0 ? 'empty' : 'chat';
  useLayoutEffect(() => {
    const was = flipFrom.current;
    flipFrom.current = null;
    const el = boxRef.current;
    if (was === null || !el || stage !== 'chat' || still()) return;
    const dy = was - el.getBoundingClientRect().top;
    // 只动 transform：不能重新挂载、不能动布局，不然焦点会丢，正在打的拼音也会断
    el.animate([{ transform: `translateY(${dy}px)` }, { transform: 'none' }], { duration: 320, easing: EASE_SHEET });
  }, [stage]);

  /** 发一问出去。`user` 是最后一条，`before` 是它前面聊过的；重新生成、重试也走这里，用的还是那条提问自己的图和文字 */
  const run = (user: Turn, before: Turn[]) => {
    if (running.current) return;
    // 第一次提问才给这段对话定 id（空对话不进历史）；挪走了的对话这边再问就算新的一段
    if (!chatIdRef.current || handedOffChats.has(chatIdRef.current)) setChatId(crypto.randomUUID());
    const picked = now.current.models.find((m) => m.value === now.current.activeModel);
    const reply: Turn = { id: newId(), at: Date.now(), role: 'assistant', content: '', model: picked ? `${picked.provider} · ${picked.name}` : undefined, streaming: true };
    if (before.length === 0 && turnsRef.current.length === 0 && !fit) flipFrom.current = boxRef.current?.getBoundingClientRect().top ?? null;
    const next = [...before, user];
    setTurns([...next, reply]);
    listRef.current?.toBottom();
    lastAt.current = Date.now();
    const me: Run = { id: newId(), reply: reply.id, text: '', reasoning: '', timer: 0, stoppedAt: 0 };
    running.current = me;
    const messages: ChatMessage[] = next
      // 没答成的、停下时一个字都没有的不发：空的回答有的服务不收
      .filter((m) => !m.error && (m.role === 'user' || m.content.trim()))
      .map((m) => ({ role: m.role, content: m.sent ?? m.content, images: m.images ?? [] }));

    const finish = (fn: (m: Turn) => Turn) => {
      flush(me);
      patch(me.reply, (m) => fn({ ...m, streaming: false }));
      if (running.current === me) running.current = null;
      lastAt.current = Date.now();
      persist(turnsRef.current);
    };
    const fail = (code: ChatErrorCode, message: string, detail?: string) =>
      finish((m) => ({ ...m, error: message, errorCode: code, errorDetail: detail }));
    /** 换了对话、又问了一句之后才到的，不能写进现在这段里 */
    const mine = () => running.current === me || (tail.current === me && performance.now() - me.stoppedAt < TAIL_MS);

    ai.chat({ id: me.id, model: now.current.activeModel || null, messages, thinking: now.current.thinking }, (e: ChatEvent) => {
      if (!mine()) return;
      switch (e.type) {
        case 'start':
          patch(me.reply, (m) => ({ ...m, model: e.model }));
          break;
        // 正文和思考过程先攒着，每 FLUSH_MS 一起刷一次；结束 / 出错前先把攒着的刷完
        case 'delta':
        case 'reasoning':
          if (e.type === 'delta') me.text += e.text;
          else me.reasoning += e.text;
          if (!me.timer) me.timer = window.setTimeout(() => flush(me), FLUSH_MS);
          break;
        case 'notice':
          patch(me.reply, (m) => ({ ...m, notice: e.message }));
          break;
        case 'done':
          if (running.current === me) finish((m) => m);
          break;
        case 'error':
          if (running.current === me) fail(e.code, e.message, e.detail);
      }
    }).catch((err: unknown) => {
      if (running.current !== me) return;
      const code = err instanceof AppError ? err.code : 'other';
      const known: ChatErrorCode[] = ['auth', 'not_found', 'rate', 'service', 'network', 'offline', 'setup'];
      fail(known.find((c) => c === code) ?? 'other', err instanceof Error ? err.message : String(err));
    });
  };
  const runRef = useRef(run);
  runRef.current = run;

  /** 把草稿发出去；`quick` 是点的快捷提问 */
  const submit = (quick?: QuickPrompt) => {
    if (running.current) return;
    const { images, quote } = draftRef.current;
    const typed = inputNow.current.trim();
    const ready = images.filter((i) => i.state === 'ready' && i.image).map((i) => i.image!);
    const reading = images.some((i) => i.state === 'loading');
    if (reading) {
      setWaiting({ quick });
      return;
    }
    // 不管这次发没发成都不再等：等着的那张被去掉、没东西可发时还留着的话，下次一加图就会自己发出去
    setWaiting(null);
    if (!typed && !quick && ready.length === 0) return;
    const first = turnsRef.current.length === 0;
    const user: Turn = {
      id: newId(),
      at: Date.now(),
      role: 'user',
      content: quick ? (typed ? t('ai.quickWith', { label: quick.label, text: typed }) : quick.label) : typed,
      sent: compose(typed, first ? quote : null, ready.length > 0, quick?.prompt),
      images: ready,
      quote: first && quote ? quote : undefined,
      template: quick?.prompt,
    };
    const before = turnsRef.current;
    runRef.current(user, before);
    setInput('');
    setDraft({ images: [], quote: null });
  };
  const submitRef = useRef(submit);
  submitRef.current = submit;

  // 图都读完了：把等着的那句发出去
  useEffect(() => {
    if (waiting && !draft.images.some((i) => i.state === 'loading')) submitRef.current(waiting.quick);
  }, [waiting, draft.images]);

  // 外面递进来的提问：在"开新对话"那个副作用之后执行（声明顺序靠后），不会被它清掉
  useEffect(() => {
    if (!pendingAsk?.text) return;
    setInput(pendingAsk.text);
    submitRef.current();
    // 只认 id：同一句话问两遍也算两问
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingAsk?.id]);

  const stop = (): boolean => {
    const run = running.current;
    if (!run) return false;
    void ai.cancel(run.id).catch(() => undefined);
    run.stoppedAt = performance.now();
    running.current = null;
    tail.current = run;
    flush(run);
    patch(run.reply, (m) => ({ ...m, streaming: false, notice: m.content || m.reasoning ? m.notice : t('ai.stopped') }));
    // 后端停下前攒着的最后一段还会再送来一次，稍等一下再存
    window.setTimeout(() => {
      if (tail.current !== run) return;
      tail.current = null;
      flush(run);
      persist(turnsRef.current);
    }, TAIL_MS);
    return true;
  };

  const newChat = () => {
    // 开着的大图是上一段里的；等图读完再发的那句也是要在上一段里问的
    setLight(null);
    setWaiting(null);
    if (turnsRef.current.length > 0) {
      retireRef.current(draftImages(draftRef.current));
      setTurns([]);
      setChatId(null);
      lastAt.current = 0;
      quoteDropped.current = false;
      // 划词面板、识字窗口里聊的就是那段文字：新对话也带着它
      if (compact && initial?.text?.trim()) setDraft((d) => ({ ...d, quote: d.quote ?? { text: initial.text!, source: initial.source } }));
    }
    focus();
  };

  const actions = useRef<RowActions>({
    open: (items, index, from) => setLight({ items, index, from }),
    regenerate: () => {
      const all = turnsRef.current;
      const at = all.map((m) => m.role).lastIndexOf('user');
      if (at >= 0) runRef.current(all[at]!, all.slice(0, at));
    },
    switchModel: () => setPicking(true),
  });

  // ───────────── 加图 ─────────────

  /** 一张张读：几张大图一起解码会一下子占几百兆内存 */
  const reading = useRef<Promise<unknown>>(Promise.resolve());

  const addFiles = (files: File[]) => {
    if (files.length === 0) return;
    const picked = pickImages(files);
    if (picked.length === 0) {
      notify.info(t('ai.onlyImages'));
      return;
    }
    const room = MAX_IMAGES - draftRef.current.images.length;
    if (picked.length > room) notify.info(t('ai.maxImages', { count: MAX_IMAGES }));
    for (const [order, file] of picked.slice(0, Math.max(0, room)).entries()) {
      const key = newId();
      setDraft((d) => ({ ...d, images: [...d.images, { key, state: 'loading', order }] }));
      const waitingFor = () => draftRef.current.images.some((i) => i.key === key);
      reading.current = reading.current.then(async () => {
        // 还没轮到就被去掉了
        if (!waitingFor()) return;
        try {
          const url = await readImage(file).catch(() => Promise.reject(new Error(t('ai.imageUnsupported'))));
          const at = await ai.attachImage(url);
          const image: ChatImage = { kind: 'store', ...at };
          if (waitingFor()) setDraft((d) => ({ ...d, images: d.images.map((i) => (i.key === key ? { ...i, state: 'ready', image } : i)) }));
          // 读的时候被去掉了、换了对话：刚放进图库的这张没人要了
          else releaseImages([image]);
        } catch (err) {
          setDraft((d) => ({ ...d, images: d.images.filter((i) => i.key !== key) }));
          // 有一张没读成：不把缺图的提问发出去
          setWaiting(null);
          notify.error(err);
        }
      });
    }
    focus();
  };

  /** 接着截的图放进现在这份草稿 */
  const addImages = (images: ChatImage[]) => {
    const room = Math.max(0, MAX_IMAGES - draftRef.current.images.length);
    if (images.length > room) {
      notify.info(t('ai.maxImages', { count: MAX_IMAGES }));
      releaseImages(images.slice(room));
    }
    setDraft((d) => ({ ...d, images: [...d.images, ...images.slice(0, room).map(toDraft)] }));
    focus();
  };

  const remove = (key: string) => {
    if (key === 'quote') {
      quoteDropped.current = true;
      setDraft((d) => ({ ...d, quote: null }));
      return;
    }
    const gone = draftRef.current.images.find((i) => i.key === key);
    setDraft((d) => ({ ...d, images: d.images.filter((i) => i.key !== key) }));
    if (gone?.image) releaseImages([gone.image]);
  };

  useImperativeHandle(handle, () => ({
    newChat,
    addImages,
    focus,
    stop,
    forget: () => void (chatIdRef.current = null),
    imagesReady: async () => {
      if (!draftRef.current.images.some((i) => i.state === 'loading')) return;
      await Promise.race([reading.current, new Promise((r) => window.setTimeout(r, IMAGES_WAIT))]).catch(() => undefined);
    },
    takeDraft: () => {
      const images = draftRef.current.images.flatMap((i) => (i.state === 'ready' && i.image ? [i.image] : []));
      for (const id of storeIds(images)) handedOff.add(id);
      const text = inputNow.current;
      return { draft: text.trim() || images.length > 0 ? { input: text, images } : null, quote: !!draftRef.current.quote };
    },
    status: () => ({
      busy: !!running.current,
      turnCount: turnsRef.current.length,
      hasDraft: !!inputNow.current.trim() || draftRef.current.images.length > 0 || !!draftRef.current.quote,
      ownDraft: !!inputNow.current.trim() || draftRef.current.images.length > 0,
      lastAt: lastAt.current,
    }),
    need: () => ({ height: tallOf(rootRef.current), stage: turnsRef.current.length > 0 ? 'chat' : 'empty' }),
    label: () => titleOf(turnsRef.current) || shorten(inputNow.current),
  }));

  // 独立窗口：焦点不在输入框里时粘贴图片也收
  const addRef = useRef(addFiles);
  addRef.current = addFiles;
  useEffect(() => {
    if (compact) return;
    const onPaste = (e: ClipboardEvent) => {
      const el = e.target as Element | null;
      if (e.defaultPrevented || el?.closest?.('input, textarea, [contenteditable]') || !e.clipboardData) return;
      const pasted = pastedImages(e.clipboardData);
      if (pasted.length === 0) return;
      e.preventDefault();
      addRef.current(pasted);
    };
    window.addEventListener('paste', onPaste);
    return () => window.removeEventListener('paste', onPaste);
  }, [compact]);

  // 拖图片进来：整块对话区都接，不用对准输入框。拖到里面的子元素上会先报"离开"再报"进入"，数着层数才知道是不是真的走了
  const depth = useRef(0);
  type Dragged = { dataTransfer: DataTransfer | null; preventDefault: () => void };
  const dragging = (e: Dragged) => !!e.dataTransfer?.types.includes('Files');
  const drag = {
    onDragEnter: (e: Dragged) => {
      if (!dragging(e)) return;
      e.preventDefault();
      depth.current += 1;
      setDropping(true);
    },
    onDragOver: (e: Dragged) => {
      if (!dragging(e)) return;
      e.preventDefault();
      e.dataTransfer!.dropEffect = 'copy';
    },
    onDragLeave: (e: Dragged) => {
      if (!dragging(e)) return;
      depth.current = Math.max(0, depth.current - 1);
      if (depth.current === 0) setDropping(false);
    },
    onDrop: (e: Dragged) => {
      depth.current = 0;
      setDropping(false);
      if (!dragging(e)) return;
      e.preventDefault();
      addFiles([...e.dataTransfer!.files]);
    },
  };
  const dragNow = useRef(drag);
  dragNow.current = drag;
  useEffect(() => {
    const area = dropArea?.current;
    if (!area) return;
    // 同一块地方可能叠着几段对话，只有露出来的那段收
    const on = (what: keyof typeof drag) => (e: DragEvent) => {
      if (rootRef.current?.offsetWidth) dragNow.current[what](e);
    };
    const all = [
      ['dragenter', on('onDragEnter')],
      ['dragover', on('onDragOver')],
      ['dragleave', on('onDragLeave')],
      ['drop', on('onDrop')],
    ] as const;
    for (const [name, fn] of all) area.addEventListener(name, fn);
    return () => {
      for (const [name, fn] of all) area.removeEventListener(name, fn);
    };
  }, [dropArea]);

  // ───────────── 画面 ─────────────

  const font = cfg?.panel.fontSize ?? 14;
  const style = {
    '--ai-font': `${font}px`,
    // 取整：行高带小数的话，输入框的高、光标圆点的位置都落在半个像素上，字会发虚
    '--ai-line': `${Math.round(font * 1.55)}px`,
  } as CSSProperties;

  /** 快捷提问：带了东西、或者打了字才有得问。除了抽屉，这一行一直占着位置，打字时下面不跳 */
  const askable = !!draft.quote || draft.images.length > 0 || !!input.trim();
  const prompts = cfg?.quickPrompts ?? [];
  const quick = stage === 'empty' && prompts.length > 0 && (askable || !fit) && (
    <div className="ai-quick" data-off={!askable || undefined} aria-hidden={!askable || undefined}>
      {prompts.map((q) => (
        <button key={q.id} type="button" tabIndex={askable ? undefined : -1} onClick={() => submit(q)}>
          {q.label}
        </button>
      ))}
    </div>
  );

  const noModel = !!cfg && models.length === 0;
  /** 窄的版式里，聊的是哪段文字写在顶上那一行的左边，往下翻也看得到；提问上面就不再重复 */
  const topic = compact ? turns.find((m) => m.quote)?.quote : undefined;
  const bar = compact && (fit || toolbar || turns.length > 0) && (
    <div className="ai__bar">
      {fit && !noModel && quick}
      {topic && <QuoteTile quote={topic} onOpen={(from) => actions.current.open([quoteItem(topic)], 0, from)} />}
      <span className="ai__bar-gap" />
      {turns.length > 0 && <IconButton icon={SquarePen} size="sm" label={t('ai.newChat')} title={t('ai.newChat')} onClick={newChat} />}
      {toolbar}
    </div>
  );

  // 内容、输入框变高变矮了告诉外面一声。藏着的（display: none）量出来是 0，不报
  const need = useRef(onNeed);
  need.current = onNeed;
  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!need.current || !root) return;
    const seen = new ResizeObserver(() => root.offsetWidth > 0 && need.current?.());
    for (const el of root.querySelectorAll('.ai__bar, .ai-box, .ai-list__inner, .cn-empty')) seen.observe(el);
    return () => seen.disconnect();
  }, [fit, stage, noModel]);

  if (noModel) {
    return (
      <div ref={rootRef} className="ai ai--none" data-variant={variant} data-fit={fit || undefined} style={style}>
        {bar}
        <EmptyState
          icon={Sparkles}
          title={t('ai.noModel')}
          description={t('ai.noModelDesc')}
          action={
            <Button variant="primary" onClick={() => void system.showMain('settings:ai')}>
              {t('ai.openSettings')}
            </Button>
          }
        />
      </div>
    );
  }

  const { images, quote } = draft;
  const heading = quote
    ? t('ai.titleText')
    : images.length > 1
      ? t('ai.titleImages', { count: images.length })
      : images.length === 1
        ? t('ai.titleImage')
        : t('ai.titleEmpty');
  const placeholder =
    stage === 'chat' ? t('ai.phFollow') : quote ? t('ai.phText') : images.length > 1 ? t('ai.phImages') : images.length === 1 ? t('ai.phImage') : t('ai.phEmpty');
  const send: SendState = busy ? 'busy' : waiting ? 'wait' : input.trim() || images.some((i) => i.state !== 'gone') ? 'ready' : 'idle';

  // 下面几块的先后位置固定：输入框一直是第三个，从开场变成对话时 React 认得它是同一个，不会重新挂载
  return (
    <div ref={rootRef} className="ai" data-variant={variant} data-stage={stage} data-fit={fit || undefined} data-layout={cfg?.panel.layout ?? 'bubble'} style={style} {...(dropArea ? undefined : drag)}>
      {bar}
      {stage === 'chat' ? (
        <MessageList ref={listRef} turns={turns} sessionKey={resetKey} variant={variant} hideQuote={!!topic} actions={actions.current} />
      ) : fit ? null : (
        <>
          <div className="ai__space ai__space--top" />
          <h1 key={heading} className="ai__title">
            {heading}
          </h1>
        </>
      )}
      <Composer
        ref={boxRef}
        inputRef={inputRef}
        text={input}
        placeholder={placeholder}
        rows={stage === 'empty' && !compact ? 2 : 1}
        images={images}
        quote={quote}
        send={send}
        dropping={dropping}
        picker={<ModelPicker options={models} value={activeModel} thinking={thinking} open={picking} onOpenChange={setPicking} onChange={setModel} />}
        onText={setInput}
        onSend={() => submit()}
        onStop={() => void stop()}
        onFiles={addFiles}
        onRemove={remove}
        onGone={(key) => setDraft((d) => ({ ...d, images: d.images.map((i) => (i.key === key ? { ...i, state: 'gone' } : i)) }))}
        onOpen={actions.current.open}
      />
      {stage === 'empty' && !fit && (
        <>
          {quick}
          <div className="ai__space ai__space--bottom" />
        </>
      )}
      {light && <Lightbox state={light} onClose={() => setLight(null)} />}
    </div>
  );
});
