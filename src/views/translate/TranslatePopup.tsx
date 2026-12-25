// 划词翻译面板：鼠标 / 划词按钮旁边弹出，点外面或 Esc 收起。
//
// - 顶部默认不显示原文（设置里可开），语言那一行右侧是"问 AI"和关闭；底部一条"问 AI"输入框
// - 输入翻译（热键 / 托盘）：同一个面板，顶上是输入框，打字停一下就翻；默认钉住（点外面不收，免得打的字没了）
// - 原文、译文旁边都有小喇叭，点一下朗读
// - 外观（宽高、字号、不透明度、圆角、毛玻璃）按设置；四边四角都能拖，改完记进设置
// - 窗口比面板大一圈：四周的透明边里画阴影，顶上多留一截给对话往上长。面板、窗口、点得到的范围怎么换算只写在 panel.ts，
//   展开、长高的那一趟怎么走在 useStage.ts，这里只管什么时候走、走到哪
// - 问 AI 有两种展开方式（设置里选）：
//   - 抽屉（默认）：底下那条输入框原地长成对话的输入框，左右、底边都不动。面板多高跟着内容走：没聊的时候是
//     "译文用到的高 + 输入区"，比平时矮就矮下去；聊起来往上长，到设置的高度为止，再长在里面滚。
//     聊起来以后中间有根小横条，拖它调译文和对话各占多少
//   - 侧边：面板往右长出对话区，翻译卡片压在对话区上面；中间的缝可以左右拖。高度也跟着内容走
// - 没钉住，点别处就收起，翻译、对话都一样；收起只是藏起来，什么都不丢：正在回答的接着答完、存进历史，没发的字和图留着，
//   半小时内又划同一段就回到原样，划了别的也能从"刚才的对话"回去（sessions.ts）。在选文件、截图、从别处拖文件进来时不收
// - 弹出、收起：macOS 上是整个窗口（毛玻璃连内容）一起淡入淡出，Rust 那边做；Windows 上页面和背板各做各的，
//   同一时刻、同一条曲线（见 appear / hide）。收起之后页面把内容清空再藏窗口，下次弹出的第一帧不会是上一次的译文
// - 已经开着又划了一段：不重建、不重新出场，旧译文变淡，新的来了再换掉，选好的语言留着

import '@/views/ocr/ocr.css';
import './float.css';

import { getCurrentWindow } from '@tauri-apps/api/window';
import { ArrowUp, ChevronDown, ChevronUp, ExternalLink, Pin, Sparkles, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { useGlassSnapshot } from '@/lib/glassSnapshot';
import { useEscape } from '@/lib/hooks';
import { isImeEnter, isMac } from '@/lib/platform';
import { ai, system, translate } from '@/lib/ipc';
import { useSettings, useSettingsStore } from '@/lib/settings';
import { stopSpeaking, useSpeech } from '@/lib/speech';
import type { ChatTurn } from '@/lib/types';
import { IconButton } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { SpeakButton } from '@/ui/SpeakButton';
import { AiChat, chatIdOf, handOffChatImages, type AiChatHandle } from '@/views/ai/AiChat';

import {
  boxIn,
  chatHeight,
  keepOf,
  limitAfter,
  makeRoom,
  MIN_AI_W,
  MIN_CHAT_H,
  MIN_H,
  MIN_TRANS_H,
  MIN_TRANS_W,
  MIN_W,
  onPanel,
  PAD,
  panelHeight,
  reach,
  roomAround,
  sideHeight,
  spareAt,
  tallest,
  tintOf,
  windowFor,
  type Box,
  type Fit,
  type Spare,
  type Stand,
} from './panel';
import { hasContent, KEEP_MS, previous, resumable, tidy, type Session } from './sessions';
import { TranslateBox } from './TranslateBox';
import { useListEnd } from './useListEnd';
import { ANIM_MS, EASE, frame, useStage } from './useStage';
import { useTranslateHistory } from './useTranslateHistory';

type Layout = 'drawer' | 'side';

/** 底下那条"问 AI"（高 40）连它离底边的 8：对话区从这么高长起来，收起时缩回这么高 */
const STRIP_H = 48;

/**
 * 对话那一块现在的样子。`h`：抽屉多高；`in`：输入框已经整个露出来；`rising`：正在展开 / 收起；
 * `inner`：这一路上里面按多高（侧边是多宽）排，只是慢慢露出来，不跟着一帧帧重排
 */
interface Drawer {
  h: number;
  in: boolean;
  rising: boolean;
  inner?: number;
}
const SHUT: Drawer = { h: STRIP_H, in: false, rising: false };

/** 开着对话时面板怎么摆 */
interface Plan {
  fit: Fit;
  stand: Stand;
  /** 往外长之前要先看看屏幕上还有没有地方：面板被拖着挪过了，或者窗口里留的不够 */
  look: boolean;
  /** 侧边：没开对话时面板在（放大了的）窗口的哪里，收起时缩回去 */
  home?: Box;
}

/** 几段对话：`current` 是现在这段文字的，`shown` 是正开着的 */
interface Talk {
  list: Session[];
  current: string | null;
  shown: string | null;
}

/** 面板四边、四角的拖动改大小区 */
const RESIZE_EDGES = [
  ['North', 'n'],
  ['South', 's'],
  ['West', 'w'],
  ['East', 'e'],
  ['NorthWest', 'nw'],
  ['NorthEast', 'ne'],
  ['SouthWest', 'sw'],
] as const;

/** 面板弹出 / 收起的时长（Windows，见 appear / hide） */
const APPEAR_MS = 300;
const LEAVE_MS = 140;

const winSize = () => ({ w: window.innerWidth, h: window.innerHeight });

/** 面板窗口在哪、所在屏的可用区域（逻辑像素）。 */
async function whereAmI(): Promise<{ pos: { x: number; y: number }; mx: number; my: number; mw: number; mh: number }> {
  const p = await system.placement().catch(() => null);
  if (p) return { pos: { x: p.x, y: p.y }, mx: p.workX, my: p.workY, mw: p.workWidth, mh: p.workHeight };
  const scr = window.screen as Screen & { availLeft?: number; availTop?: number };
  return { pos: { x: window.screenX, y: window.screenY }, mx: scr.availLeft ?? 0, my: scr.availTop ?? 0, mw: scr.availWidth, mh: scr.availHeight };
}

type ResizeDirection = Parameters<ReturnType<typeof getCurrentWindow>['startResizeDragging']>[0];

/**
 * 鼠标已经按在面板的边 / 角上：开始跟着鼠标改大小。给系统的是窗口的最小尺寸：面板的最小尺寸加上透明边和预留。
 * macOS 上 Tauri 自带的那个没实现，走后端自己做的。
 */
function startResize(direction: ResizeDirection, spare: Spare, minH = MIN_H): void {
  const min = windowFor({ w: MIN_W, h: minH });
  void system
    .startResize(direction, min.w, min.h + spare.top + spare.bottom, PAD + spare.top)
    .catch(() => false)
    .then((handled) => {
      if (!handled) void getCurrentWindow().startResizeDragging(direction);
    });
}

/**
 * 鼠标已经按在面板上：开始挪面板。macOS 上系统自己的拖动会被顶上的预留区卡住，走后端自己做的：
 * 透明边和预留可以伸到屏幕外面，面板本身贴得到菜单栏。
 */
function startMove(spare: Spare): void {
  void system
    .startResize('Move', 0, 0, PAD + spare.top)
    .catch(() => false)
    .then((handled) => {
      if (!handled) void getCurrentWindow().startDragging();
    });
}
/** 面板弹出后盯多久的帧（毫秒），最长的一帧写进日志 */
const WATCH_MS = 1500;
/** 第一条译文最多等这么久还算数：免费源最多 5 秒，只开着 AI 源、它又慢的不算面板慢，不记 */
const FIRST_TEXT_MAX = 8000;
/** 每帧看一眼隔了多久，到时间报最长的那一帧。返回的函数让它提前停下（不报） */
function watchFrames(ms: number, done: (longest: number) => void): () => void {
  let id = requestAnimationFrame((start) => {
    let last = start;
    let longest = 0;
    const tick = (now: number) => {
      longest = Math.max(longest, now - last);
      last = now;
      if (now - start >= ms) done(longest);
      else id = requestAnimationFrame(tick);
    };
    id = requestAnimationFrame(tick);
  });
  return () => cancelAnimationFrame(id);
}

/** 按住拖动，松手回调（用来保存）。 */
function dragHandle(e: React.PointerEvent<HTMLElement>, move: (ev: PointerEvent) => void, done: () => void) {
  e.preventDefault();
  const handle = e.currentTarget;
  handle.setPointerCapture(e.pointerId);
  handle.dataset.dragging = '';
  const up = () => {
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', up);
    window.removeEventListener('pointercancel', up);
    delete handle.dataset.dragging;
    done();
  };
  window.addEventListener('pointermove', move);
  window.addEventListener('pointerup', up);
  window.addEventListener('pointercancel', up);
}

/** 译文用到了多高：最后一张卡片（只有一个结果时是它底下那行）的底边，从面板顶上量。不受滚动、出场动画影响 */
function contentBottom(pane: HTMLElement | null): number {
  const rows = pane?.querySelectorAll<HTMLElement>('.tr-box__cards > .tr-card, .tr-box__result, .tr-box__foot');
  let el: HTMLElement | null = rows?.[rows.length - 1] ?? null;
  let y = el?.offsetHeight ?? 0;
  for (; el && el !== pane; el = el.offsetParent as HTMLElement | null) y += el.offsetTop;
  return y;
}

export default function TranslatePopup() {
  const { t } = useTranslation();
  useGlassSnapshot();
  const settings = useSettings();
  const popup = settings?.translate.popup;
  const blur = !!popup?.blur;
  const [text, setText] = useState('');
  const textRef = useRef(text);
  textRef.current = text;
  /** 第几次重新弹出：变了翻译区整个换新的（语言、滚动位置从头来）。已经开着又划一段时不变 */
  const [opening, setOpening] = useState(0);
  /** 开着时又对着同一段要了几次：没翻出来的源再试一次 */
  const [again, setAgain] = useState(0);
  /** 面板收着：什么都不画。窗口藏起来之前要先画一帧空的，不然下次弹出先闪一下上一次的内容 */
  const [gone, setGone] = useState(true);
  /** Rust 那边第几次弹出（收起时带回去，对不上就不收）；还没收到过弹出的事件是 null */
  const openSeq = useRef<number | null>(null);
  const [mode, setMode] = useState<'translate' | 'ai'>('translate');
  /** 这次展开用的布局（展开后改设置不影响已经开着的） */
  const [layout, setLayout] = useState<Layout>('drawer');
  const [question, setQuestion] = useState('');
  const questionRef = useRef(question);
  questionRef.current = question;
  /** 收起时底下那条小输入框里打了一半的字，又划同一段时放回去 */
  const unasked = useRef({ text: '', question: '', at: 0 });
  /** 原文在编辑：点原文那一栏就变成输入框，改完自动重翻 */
  const [editingSource, setEditingSource] = useState(false);
  /** 输入翻译：原文一直是输入框 */
  const [inputMode, setInputMode] = useState(false);
  const sourceRef = useRef<HTMLTextAreaElement>(null);
  /** 侧边：翻译卡片宽度（逻辑像素） */
  const [transW, setTransW] = useState(440);
  const transWRef = useRef(transW);
  transWRef.current = transW;
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const frameRef = useRef<HTMLDivElement>(null);
  const transRef = useRef<HTMLDivElement>(null);
  const chatPaneRef = useRef<HTMLDivElement>(null);
  const { stage, spare, moving, style: frameStyle } = useStage(frameRef, blur);
  const plan = useRef<Plan | null>(null);
  /** 对话那一块停下来时多高（侧边是它的内容要多高）；刚展开是 0 */
  const chatH = useRef(0);
  const [drawer, setDrawer] = useState<Drawer>(SHUT);

  /** 用户在拖面板的边：只有这时的尺寸变化才记进设置（弹出时 Rust 摆位、展开 AI 也会改大小） */
  const userResizing = useRef(false);
  /** 这次改大小已经真的动过（没动过的话一会儿就把 userResizing 放掉，免得之后点外面收不起来） */
  const resized = useRef(false);
  const resizeTimer = useRef<number | undefined>(undefined);
  const resizeGuard = useRef<number | undefined>(undefined);
  /** 开始拖的时候面板多大：只记真的改了的那一项。只拉宽了一点也把高度记下来的话，自动高度从此就没了 */
  const sizeFrom = useRef<Box>({ x: 0, y: 0, w: 0, h: 0 });
  /** 聊着的时候拖边：译文先定在这么高，多出来的都给对话 */
  const [pinH, setPinH] = useState<number | null>(null);
  /** 用户开始改大小：按住了面板边上的改大小区，或者窗口边上系统那圈边框 */
  const beginResize = useCallback(() => {
    if (!userResizing.current) sizeFrom.current = stage.box();
    userResizing.current = true;
    resized.current = false;
    window.clearTimeout(resizeGuard.current);
    resizeGuard.current = window.setTimeout(() => {
      if (resized.current) return;
      userResizing.current = false;
      setPinH(null);
      // 这会儿内容要是变高了，刚才没跟
      void refitRef.current();
    }, 1500);
  }, [stage]);
  /** 置顶（钉住）：点面板外面也不收起（Esc、关闭按钮照样关） */
  const [pinned, setPinned] = useState(false);
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  /** 用户在拖面板挪位置（按住空白处拖）：系统拖动期间会短暂拿走焦点，这时不能当成"点了外面" */
  const userMoving = useRef(false);
  const moveTimer = useRef<number | undefined>(undefined);
  /** 弹出以后被挪过：窗口里给对话留的地方可能已经伸到屏幕外面了 */
  const moved = useRef(false);

  // 设置页里的预览：点外面、失焦都不收起（用户正在主窗口里调设置），由设置页来收
  const previewRef = useRef(false);

  // ───────────── 几段对话 ─────────────

  const [talk, setTalkNow] = useState<Talk>({ list: [], current: null, shown: null });
  const talkRef = useRef(talk);
  const setTalk = useCallback((fn: (now: Talk) => Talk) => {
    const next = fn(talkRef.current);
    talkRef.current = { ...next, list: tidy(next.list, next.current, next.shown, Date.now()) };
    setTalkNow(talkRef.current);
  }, []);
  const patchTalk = useCallback(
    (key: string, part: Partial<Session>) => {
      const s = talkRef.current.list.find((x) => x.key === key);
      if (!s || (Object.keys(part) as (keyof Session)[]).every((k) => s[k] === part[k])) return;
      setTalk((now) => ({ ...now, list: now.list.map((x) => (x.key === key ? { ...x, ...part } : x)) }));
    },
    [setTalk],
  );
  const serial = useRef(0);
  const chats = useRef(new Map<string, AiChatHandle>());
  const turnsOf = useRef(new Map<string, ChatTurn[]>());
  /** 挪去独立窗口的那段：面板收起以后这边不留 */
  const givenAway = useRef<string | null>(null);
  const kept = (list: Session[]) => list.filter((s) => s.key !== givenAway.current);
  /** 写在"接着聊"后面的那句 */
  const labelOf = (s: Session) => chats.current.get(s.key)?.label() ?? s.label;
  const shown = talk.list.find((s) => s.key === talk.shown);
  /** 现在这段文字聊过的、写了一半的：底下那条变成"接着聊" */
  const ongoing = talk.list.find((s) => s.key === talk.current && hasContent(s));
  const last = ongoing || previewRef.current ? null : previous(talk.list, talk.current, Date.now());
  // 有对话留着：窗口藏起来以后后端多留一会儿再释放
  const holds = talk.list.some(hasContent);
  useEffect(() => void translate.hold(holds).catch(() => undefined), [holds]);

  // 译文往上滚了：滚到语言那一栏底下的部分渐渐淡出（和底部滑到输入框跟前时一样的做法），不画阴影。
  // 遮罩挂在 .pop__body 上，从译文列表的顶边开始淡（--top-a 是列表顶边离 .pop__body 多远）
  const bodyRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const body = bodyRef.current;
    if (!body) return;
    let scrolled = false;
    const onScroll = (e: Event) => {
      const list = e.target;
      if (!(list instanceof HTMLElement) || !list.classList.contains('tr-box__cards')) return;
      // 滚动时每一下都会来：只在"离开顶上 / 回到顶上"的那一下量位置、改属性，别的时候什么都不碰
      // （列表顶边离这里多远，滚动时是不变的）
      const now = list.scrollTop > 2;
      if (now === scrolled) return;
      scrolled = now;
      if (now) body.style.setProperty('--top-a', `${list.getBoundingClientRect().top - body.getBoundingClientRect().top}px`);
      body.toggleAttribute('data-scrolled', now);
    };
    body.addEventListener('scroll', onScroll, { capture: true, passive: true });
    return () => body.removeEventListener('scroll', onScroll, { capture: true });
    // 重新弹出时翻译区是新的一份
  }, [opening]);
  // 下面还有没露出来的，底边才渐渐淡出；都露出来了就不淡，最后一张不会发虚
  useListEnd(bodyRef, opening);

  /** 改原文：这段文字的对话还没聊的话，带的那段跟着换 */
  const editText = (next: string) => {
    setText(next);
    const now = talkRef.current.list.find((s) => s.key === talkRef.current.current);
    if (now && now.turns === 0) patchTalk(now.key, { text: next });
  };

  const adopt = useCallback((next: string, fresh: boolean, typed = '') => {
    setText(next);
    setGone(false);
    if (fresh) {
      setOpening((n) => n + 1);
      setQuestion(typed);
    } else {
      // 只换了原文：译文从头看起
      bodyRef.current?.querySelector('.tr-box__cards')?.scrollTo(0, 0);
    }
    setEditingSource(false);
    setMode('translate');
  }, []);
  /** 进入 / 退出输入翻译。进入时钉住面板、光标放进输入框 */
  const inputRef = useRef(false);
  const enterInput = useCallback((on: boolean) => {
    // 从输入翻译换成划词翻译：输入翻译时自动加的钉住拿掉
    if (inputRef.current && !on) setPinned(false);
    inputRef.current = on;
    setInputMode(on);
    if (on) {
      setEditingSource(true);
      setPinned(true);
      window.setTimeout(() => sourceRef.current?.focus(), 30);
    }
  }, []);
  // 翻译记录：划词的结果出来就存，输入翻译 / 改原文时只存停下来的那次（设置页的预览不存）
  const history = useTranslateHistory(inputMode ? 'input' : 'selection', inputMode || editingSource);
  const flushHistory = useRef(history.flush);
  flushHistory.current = history.flush;
  // 出场 / 收起（Windows）：面板是同一个窗口藏了又显示，CSS 的入场动画只在页面第一次挂上时播一遍，
  // 之后每次都是"啪"地一下出现。所以每次弹出手动播：面板从略小、透明放大淡入，毛玻璃背板（窗口底下
  // 原生的一层，页面带不动）同一时刻、同一条曲线一起走。收起时先淡出再藏窗口。
  // macOS 上是 Rust 把整个窗口淡入淡出（selection.rs 的 open_popup / conceal），毛玻璃和内容是一起的，页面不用管
  const blurRef = useRef(blur);
  blurRef.current = blur;
  const shownRef = useRef(false);
  const leaving = useRef<{ anim: Animation; timer: number } | null>(null);
  const appear = useCallback(() => {
    if (isMac) return;
    const wasLeaving = leaving.current;
    if (wasLeaving) {
      window.clearTimeout(wasLeaving.timer);
      wasLeaving.anim.cancel();
      leaving.current = null;
    }
    // 已经开着（又划了一段字）：只换内容，不再弹一次
    if (shownRef.current && !wasLeaving) return;
    shownRef.current = true;
    if (blurRef.current) void system.backdropFade(true, APPEAR_MS).catch(() => undefined);
    frameRef.current?.animate([{ opacity: 0, scale: '0.96' }, { opacity: 1, scale: '1' }], { duration: APPEAR_MS, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' });
  }, []);
  /** 页面刚加载好时自己取来的那段原文：紧跟着到的事件带的是同一段，不能当成又弹了一次、又翻一遍 */
  const takenText = useRef<string | null>(null);
  /** 从收到弹出到第一条译文上屏用了多久，报给后端写日志（只报第一条） */
  const askedAt = useRef(0);
  const stopWatch = useRef<(() => void) | null>(null);
  const measure = useCallback(() => {
    stopWatch.current?.();
    askedAt.current = performance.now();
    stopWatch.current = watchFrames(WATCH_MS, (longest) => void translate.perf('translate.longest-frame', longest).catch(() => undefined));
  }, []);
  const firstText = useCallback(() => {
    const from = askedAt.current;
    askedAt.current = 0;
    // 隔了很久的不是"弹出后的第一条"：原文没变、当时没有重新翻，这会儿是换了语言
    if (!from || performance.now() - from > FIRST_TEXT_MAX) return;
    // 结果已经进了页面，下一帧上屏
    requestAnimationFrame(() => void translate.perf('translate.first-text', performance.now() - from).catch(() => undefined));
  }, []);

  /** 面板收着的时候，留到点了的对话在这时拿掉（图放掉、历史存好），后端才好把窗口释放 */
  const expiry = useRef<number | undefined>(undefined);
  /** 上次开始收起的时刻：淡出那一小会儿里再点一下、再丢一次焦点，不用从头再收一遍 */
  const closingAt = useRef(-Infinity);
  const goneRef = useRef(gone);
  goneRef.current = gone;

  useEvent('translate-request', (p) => {
    const now = Date.now();
    const same = takenText.current === p.text;
    const unchanged = p.text === textRef.current;
    takenText.current = null;
    closingAt.current = -Infinity;
    openSeq.current = p.seq ?? null;
    previewRef.current = !!p.preview;
    moved.current = false;
    window.clearTimeout(expiry.current);
    // 收起的动画还没走完又弹出来（Windows）：窗口还没藏，但也算重新弹出
    const fresh = !same && (p.fresh !== false || !!leaving.current);
    // 正在读的是上一段：面板不重建了，按钮还在，不会自己停
    if (!unchanged && useSpeech.getState().key) stopSpeaking();
    const before = talkRef.current;
    const wasAi = modeRef.current === 'ai';
    // 面板一直开着的话，正看着的那段算刚刚还看着
    const list = fresh ? kept(before.list) : kept(before.list).map((s) => (s.key === (before.shown ?? before.current) ? { ...s, seen: now, label: labelOf(s) } : s));
    // 又划了同一段文字：回到刚才的对话。预览、输入翻译不算
    const back = p.preview || p.input ? null : resumable(list, p.text, now);
    const half = unasked.current;
    const typed = half.text.trim() === p.text.trim() && now - half.at < KEEP_MS ? half.question : '';
    unasked.current = { text: '', question: '', at: 0 };
    // 窗口是 Rust 刚按"没开对话"摆好的：正在走的那一趟作废，预留按这次的来
    stage.cancel();
    plan.current = null;
    userResizing.current = false;
    flushSync(() => {
      stage.put({ top: p.reserve ?? 0, bottom: 0 });
      setDrawer(SHUT);
      setPinH(null);
      setTalk(() => ({ list, current: back?.key ?? null, shown: null }));
      adopt(p.text, fresh, typed);
      if (!fresh && unchanged && !same) setAgain((n) => n + 1);
      // 每次重新弹出都从没钉住开始：沿用上次的话，点外面收不起来，看着像坏了
      if (fresh && !p.input) setPinned(false);
      enterInput(!!p.input);
    });
    // 直接展开，不播动画。面板本来就开着、对话又是用户自己收起来的，就不替他打开
    if (back && (fresh || wasAi)) void backToChat({ w: p.width ?? 0, h: p.height ?? 0 });
    appear();
    // 开着的时候又划了一样的字：不会重新翻，没有可量的
    if (!p.preview && (p.fresh !== false || !unchanged)) measure();
  });
  // 窗口已经淡出、马上要藏（Rust 报的）：换成空的，画上屏之后它才藏。对话不拆：正在回答的让它答完、存进历史，没发的字和图留着
  useEvent('translate-hidden', (at) => {
    if (openSeq.current !== null && at !== openSeq.current) return;
    stopWatch.current?.();
    stage.cancel();
    plan.current = null;
    const now = Date.now();
    unasked.current = { text: textRef.current, question: questionRef.current, at: now };
    flushSync(() => {
      setGone(true);
      setText('');
      setMode('translate');
      setDrawer(SHUT);
      stage.put(stage.spare());
      setTalk((was) => ({
        ...was,
        shown: null,
        list: kept(was.list).map((s) => (s.key === (was.shown ?? was.current) ? { ...s, seen: now, label: labelOf(s) } : s)),
      }));
    });
    window.clearTimeout(expiry.current);
    expiry.current = window.setTimeout(() => setTalk((was) => ({ ...was, current: null })), KEEP_MS + 1000);
  });
  // 面板第一次出现时页面可能还没加载完、错过了事件，加载好后主动取一次（提前建好等着的话这时没有要翻的，取到空）
  useEffect(() => {
    translate
      .popupText()
      .then((now) => {
        // 事件已经先到了：以它为准
        if (!now || openSeq.current !== null) return;
        takenText.current = now;
        adopt(now, true);
      })
      .catch(() => undefined);
    translate
      .popupInput()
      .then((input) => input && enterInput(true))
      .catch(() => undefined);
    translate
      .popupReserve()
      .then((top) => openSeq.current === null && stage.put({ top, bottom: 0 }))
      .catch(() => undefined);
  }, [adopt, enterInput, stage]);

  const hide = useCallback(() => {
    if (goneRef.current || performance.now() - closingAt.current < 300) return;
    closingAt.current = performance.now();
    // 收起面板时正在读的也停下（窗口只是藏起来，按钮还在，不会自己停）
    stopSpeaking();
    // 输入翻译停在半路的结果，收起时存掉
    flushHistory.current();
    // 设置页的预览：交给后端收，顺便让设置页把开关拨回去
    if (previewRef.current) {
      shownRef.current = false;
      void translate.popupPreview(false).catch(() => undefined);
      return;
    }
    // 叫不到后端也得收得起来
    const close = () => void translate.popupHide(openSeq.current).catch(() => getCurrentWindow().hide());
    const panel = frameRef.current;
    if (isMac || !panel) {
      close();
      return;
    }
    if (leaving.current) return;
    const anim = panel.animate([{ opacity: 1, scale: '1' }, { opacity: 0, scale: '0.98' }], { duration: LEAVE_MS, easing: 'cubic-bezier(0.4, 0, 1, 1)', fill: 'forwards' });
    if (blurRef.current) void system.backdropFade(false, LEAVE_MS).catch(() => undefined);
    const timer = window.setTimeout(() => {
      shownRef.current = false;
      close();
    }, LEAVE_MS + 16);
    leaving.current = { anim, timer };
  }, []);

  /** 点了加号，系统的选文件窗口开着：那边的点击、焦点都不是冲着面板来的 */
  const choosing = useRef(false);
  const chosen = useRef<number | undefined>(undefined);
  /** 那个窗口关了。它还要一小会儿才还焦点，再等等 */
  const doneChoosing = useCallback(() => {
    window.clearTimeout(chosen.current);
    chosen.current = window.setTimeout(() => (choosing.current = false), 300);
  }, []);
  /** 正在等松手 / 等后端回话的是第几次弹出 */
  const asking = useRef<number | null | undefined>(undefined);
  /**
   * 点了别处、切到别的程序：没钉住就收起，翻译、对话都一样。
   *
   * 按下的那一刻分不清是点别处还是从访达拖文件进来：开着对话时等松手，松在面板上就留着（加进去的是图）。
   * 翻译模式没有东西可拖进来，按下就收，不多等一拍。丢了焦点的还要看是不是正在截图
   */
  const leave = useCallback(
    async (why: 'press' | 'blur') => {
      const stays = () => previewRef.current || pinnedRef.current || userResizing.current || userMoving.current || choosing.current;
      const at = openSeq.current;
      if (stays() || goneRef.current || asking.current === at) return;
      const inChat = modeRef.current === 'ai';
      if (inChat || why === 'blur') {
        asking.current = at;
        const end = await translate.pressEnd(inChat).catch(() => null);
        if (asking.current === at) asking.current = undefined;
        // 丢焦点的是上一次弹出的面板：点外面收起之后马上又划了一段，不能把新的这个收了
        if (at !== openSeq.current || stays()) return;
        if (end?.capturing) return;
        if (end?.onWindow && (!end.at || onPanel(stage.box(), end.at))) {
          // 拖进来的图接住了：键盘也接过来，马上能打字
          void system.takeFocus(getCurrentWindow().label).catch(() => undefined);
          return;
        }
      }
      hide();
    },
    [hide, stage],
  );
  // 鼠标在面板外面按下了（Rust 的全局鼠标监听报的）。平时靠失焦收起，但面板有时拿不到键盘焦点、就等不到失焦；这条不依赖焦点。
  // 按在面板窗口上：在面板里面就不是外面；离面板远一些的透明边、顶上留的空白里照样算外面
  useEvent('translate-outside', (at) => {
    if (at && onPanel(stage.box(), at)) return;
    void leave('press');
  });
  useEffect(() => {
    const el = frameRef.current;
    if (!el) return;
    const onFile = (e: Event) => {
      if (!(e.target instanceof HTMLInputElement) || e.target.type !== 'file') return;
      if (e.type !== 'click') return doneChoosing();
      window.clearTimeout(chosen.current);
      choosing.current = true;
    };
    // 老一点的系统取消时不报：又在面板里按了鼠标，说明那个窗口已经关了
    const onPress = () => (choosing.current = false);
    for (const name of ['click', 'change', 'cancel']) el.addEventListener(name, onFile, true);
    el.addEventListener('pointerdown', onPress, true);
    return () => {
      window.clearTimeout(chosen.current);
      for (const name of ['click', 'change', 'cancel']) el.removeEventListener(name, onFile, true);
      el.removeEventListener('pointerdown', onPress, true);
    };
  }, [doneChoosing]);

  /** 面板在被拖着挪：过 ms 没再动就算挪完了 */
  const settle = useCallback((ms: number) => {
    window.clearTimeout(moveTimer.current);
    moveTimer.current = window.setTimeout(() => {
      userMoving.current = false;
      // 拖完把焦点要回来，之后点外面才能照常收起。不用 setFocus()：它会激活整个应用，主窗口也跟着跑到最前面
      const w = getCurrentWindow();
      void (async () => {
        if (!(await w.isFocused()) && (await w.isVisible())) await system.takeFocus(w.label);
      })();
    }, ms);
  }, []);

  /**
   * 原文那一栏：按住拖是挪面板，点一下才是改原文。语言那一行能拖的空白只有窄窄一条，
   * 面板顶上这一栏看着就像标题栏，用户会去拖它（钉住之后尤其想挪）
   */
  const dragBySource = (e: React.PointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const { clientX: x0, clientY: y0 } = e;
    const stop = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', stop);
    };
    const move = (ev: PointerEvent) => {
      if (Math.hypot(ev.clientX - x0, ev.clientY - y0) < 4) return;
      stop();
      userMoving.current = true;
      settle(1500);
      startMove(stage.spare());
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', stop);
  };

  useEscape(hide);

  /** 拖边改完大小：记进设置，下次按这个尺寸弹出。开着对话时把之后怎么长也按新的大小重算 */
  const keepSize = () => {
    const box = stage.box();
    const taller = Math.abs(box.h - sizeFrom.current.h) > 1;
    const grew = box.h > sizeFrom.current.h;
    const chatting = (talkRef.current.list.find((s) => s.key === talkRef.current.shown)?.turns ?? 0) > 0;
    const p = plan.current;
    const chat = chatPaneRef.current?.getBoundingClientRect().height ?? 0;
    const inChat = modeRef.current === 'ai' && !!p;
    if (inChat) {
      const spare = stage.spare();
      p.stand = { h: box.h, spare, room: { up: spare.top, down: spare.bottom }, first: p.stand.first };
      p.look = true;
      if (layoutRef.current === 'drawer') {
        if (taller) {
          p.fit = { ...p.fit, keep: box.h - chat, limit: chatting ? limitAfter(p.fit.limit, chat, grew) : p.fit.limit, dragged: box.h };
          if (chatting) chatH.current = chat;
        }
        setDrawer({ h: chatH.current, in: true, rising: false });
      } else if (taller) p.fit = { ...p.fit, limit: limitAfter(p.fit.limit, box.h, grew || !chatting), dragged: box.h };
      // 拖的时候没管内容变没变高
      window.setTimeout(() => void refitRef.current(), 0);
    }
    setPinH(null);
    void useSettingsStore
      .getState()
      .update((d) => {
        if (inChat && layoutRef.current === 'side') {
          d.ai.panel.width = Math.round(box.w - transWRef.current);
          if (taller && chatting) d.ai.panel.height = Math.round(limitAfter(d.ai.panel.height, box.h, grew));
          return;
        }
        d.translate.popup.width = Math.round(box.w);
        if (!taller) return;
        if (!inChat) d.translate.popup.height = Math.round(box.h);
        else if (chatting) d.translate.popup.drawerHeight = Math.round(limitAfter(d.translate.popup.drawerHeight, chat, grew));
      })
      .catch(() => undefined);
  };
  const keepSizeRef = useRef(keepSize);
  keepSizeRef.current = keepSize;

  useEffect(() => {
    const onDown = (e: PointerEvent) => {
      if (!(e.target as Element | null)?.closest?.('[data-tauri-drag-region]')) return;
      userMoving.current = true;
      settle(1500);
    };
    window.addEventListener('pointerdown', onDown, true);
    // macOS：带 data-tauri-drag-region 的空白处，Tauri 会用系统自己的拖动去挪窗口，那个会被顶上的预留区卡住
    // （面板拖到半屏高就上不去）。赶在它前面接过来，用我们自己的
    const onMouseDown = (e: MouseEvent) => {
      const target = e.target as Element | null;
      if (!isMac || e.button !== 0 || !target?.hasAttribute?.('data-tauri-drag-region')) return;
      e.stopImmediatePropagation();
      startMove(stage.spare());
    };
    window.addEventListener('mousedown', onMouseDown, true);
    const win = getCurrentWindow();
    let blurTimer: number | undefined;
    let blurAt = 0;
    // 拖边改大小时，窗口留下的那一块（预留区之外）和毛玻璃背板要跟着面板的新大小。
    // macOS 上后端改窗口的同时就把这两样一起改了（effects.rs 的 start_resize_drag），这里不用管。
    // Windows 上窗口区域真的会裁掉画面，得跟紧：一帧最多一次
    let fitting = 0;
    const fitRegion = () => {
      const spare = stage.spare();
      if (isMac || fitting || (spare.top === 0 && spare.bottom === 0)) return;
      fitting = requestAnimationFrame(() => {
        fitting = 0;
        stage.tell(stage.box());
      });
    };
    const onFocus = (focused: boolean) => {
      window.clearTimeout(blurTimer);
      if (focused) {
        // 焦点回来了：选文件的窗口关了
        if (choosing.current) doneChoosing();
        // 刚失焦又马上拿回焦点：窗口边上那圈系统改大小的边框被按住了（按下去时焦点会先丢再回来，
        // 页面收不到这次按下），当成用户在拖边改大小，改完的尺寸照样记下来
        if (performance.now() - blurAt < 300) beginResize();
        return;
      }
      blurAt = performance.now();
      // 先等一下再确认真的没焦点了，免得按住边框改大小时被收起
      const at = openSeq.current;
      blurTimer = window.setTimeout(() => {
        void (async () => {
          if ((await win.isFocused()) || at !== openSeq.current) return;
          void leave('blur');
        })();
      }, 200);
    };
    const unlisteners: Promise<() => void>[] = [
      win.onFocusChanged(({ payload }) => onFocus(payload)),
      win.onMoved(() => {
        if (!userMoving.current) return;
        moved.current = true;
        if (plan.current) plan.current.look = true;
        settle(400);
      }),
      win.onResized(() => {
        // 只管用户拖的：弹出时 Rust 摆位、展开 / 收起也会改窗口大小，那些各自设好了区域和背板；
        // 这里要是也跟着设，用的是上一次弹出留下的预留高度和还没更新的窗口高度，命令又排在
        // Rust 后面执行，正确的区域就被盖掉了 —— 面板下面被裁掉一截，或者顶上多出一块空的毛玻璃
        if (!userResizing.current || stage.moving()) return;
        fitRegion();
        resized.current = true;
        window.clearTimeout(resizeTimer.current);
        resizeTimer.current = window.setTimeout(() => {
          userResizing.current = false;
          resized.current = false;
          keepSizeRef.current();
        }, 500);
      }),
    ];
    return () => {
      window.clearTimeout(blurTimer);
      cancelAnimationFrame(fitting);
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('mousedown', onMouseDown, true);
      for (const u of unlisteners) void u.then((fn) => fn());
    };
  }, [stage, leave, beginResize, settle, doneChoosing]);

  // ───────────── 对话展开、长高、收起 ─────────────

  /** 按现在的内容，对话、面板该多高，窗口两头各剩多少。`short`：窗口里留的地方不够长到那么高 */
  const aim = (): { h: number; chat: number; spare: Spare; short: boolean } | null => {
    const p = plan.current;
    const need = chats.current.get(talkRef.current.shown ?? '')?.need();
    if (!p || !need) return null;
    const want = chatHeight(need.height, need.stage, chatH.current, p.fit.limit);
    const side = layoutRef.current === 'side';
    const tall = side ? sideHeight(p.fit, want) : panelHeight(p.fit, want);
    const h = Math.min(tall, reach(p.stand));
    // 地方不够：先少露一点译文，再让对话矮一点
    const chat = side ? want : Math.min(want, h - Math.min(p.fit.keep, MIN_TRANS_H));
    return { h, chat, spare: spareAt(p.stand, h), short: tall > h + 1 };
  };

  /** 屏幕上还有地方、窗口里却没留够：把窗口放大，面板不动。返回 false = 半路作废了 */
  const makeSpace = async (mine: number): Promise<boolean> => {
    const p = plan.current;
    const at = await whereAmI();
    if (!p || !stage.alive(mine)) return false;
    p.look = false;
    const box = stage.box();
    const spare = stage.spare();
    const r = makeRoom(tallest(p.fit) - box.h, spare, roomAround(at.pos.y + box.y, box.h, { y: at.my, h: at.mh }));
    if (r.addTop > 0 || r.addBottom > 0) {
      const win = winSize();
      // 往上扩的时候面板在窗口里的位置变了，原来的区域会裁错地方
      if (r.addTop > 0) await system.setRegion(null);
      await stage.moveWindow({ x: at.pos.x, y: at.pos.y - r.addTop }, { w: win.w, h: win.h + r.addTop + r.addBottom }, { ...box, y: box.y + r.addTop });
      if (!stage.alive(mine)) return false;
      stage.rest({ top: spare.top + r.addTop, bottom: spare.bottom + r.addBottom });
    }
    p.stand = { h: box.h, spare: stage.spare(), room: { up: r.up, down: r.down }, first: 'up' };
    return true;
  };

  /** 内容变高变矮了：面板跟着走一趟，走完再看一眼还差不差 */
  const refit = async () => {
    if (modeRef.current !== 'ai' || goneRef.current || stage.moving() || userResizing.current) return;
    const mine = stage.begin();
    try {
      for (let i = 0; i < 8; i += 1) {
        const p = plan.current;
        const box = stage.box();
        let goal = aim();
        if (!p || !goal) return;
        if (layoutRef.current === 'drawer' && (goal.short || goal.h > box.h + 1) && p.look) {
          if (!(await makeSpace(mine))) return;
          goal = aim();
          if (!goal) return;
        }
        const { h, chat, spare } = goal;
        const was = chatH.current;
        chatH.current = chat;
        const by = Math.max(Math.abs(h - box.h), layoutRef.current === 'drawer' ? Math.abs(chat - was) : 0);
        if (by < 1) return;
        // 多打了一行字这种小变化走快一点
        const ms = by > 60 ? ANIM_MS : 180;
        if (!(await stage.glide(mine, stage.box(), boxIn(winSize(), spare), { ms, along: () => setDrawer({ h: chat, in: true, rising: false }) }))) return;
        stage.rest(spare);
      }
    } finally {
      stage.end(mine);
    }
  };
  const refitRef = useRef(refit);
  refitRef.current = refit;
  // 报的时候正在量大小，当场就改的话浏览器会报循环：放到下一帧，一帧里报几次也只走一趟
  const refitSoon = useRef(0);
  const onNeed = useCallback(() => {
    if (refitSoon.current) return;
    refitSoon.current = requestAnimationFrame(() => {
      refitSoon.current = 0;
      void refitRef.current();
    });
  }, []);

  /** 打开对话。`ask`：直接问这句；`key`：打开哪一段（不给就是现在这段文字的，没有就新开一段）；`ms` 为 0 不播动画 */
  const openAi = async ({ ask, key, ms = ANIM_MS }: { ask?: string; key?: string; ms?: number } = {}) => {
    if (modeRef.current === 'ai') return;
    const mine = stage.begin();
    try {
      const next: Layout = popup?.aiLayout === 'side' ? 'side' : 'drawer';
      const now = talkRef.current;
      const found = key ?? now.list.find((s) => s.key === now.current)?.key;
      const id = found ?? `s${(serial.current += 1)}`;
      const asked = ask ? { id: Date.now(), text: ask } : null;
      // 底下那条小输入框里打了一半的字：放进对话的输入框，不丢
      const typed = !ask && !found && questionRef.current.trim() ? questionRef.current : '';
      const mount = () => {
        setLayout(next);
        setMode('ai');
        if (!key) setQuestion('');
        setPinH(null);
        setTalk((was) => ({
          current: key ? was.current : id,
          shown: id,
          list: found
            ? was.list.map((s) => (s.key === id && asked ? { ...s, ask: asked } : s))
            : [
                ...was.list,
                { key: id, text: textRef.current, seen: Date.now(), draft: typed ? { input: typed, images: [] } : null, ask: asked, busy: false, turns: 0, ownDraft: !!typed, label: '' },
              ],
        }));
      };
      const box = stage.box();
      const used = contentBottom(transRef.current);
      userResizing.current = false;
      chatH.current = 0;
      if (!(await (next === 'side' ? openSide(mine, box, used, mount, ms) : openDrawer(mine, box, used, mount, ms)))) return;
      if (found) chats.current.get(id)?.focus();
    } finally {
      stage.end(mine);
    }
    void refitRef.current();
  };

  /** 又划了同一段文字：直接回到刚才的对话。窗口是 Rust 刚改的，页面知道自己变大了要晚一两帧，等到了再算 */
  const backToChat = async (panel: { w: number; h: number }) => {
    const seq = openSeq.current;
    const top = stage.spare().top;
    const want = windowFor(panel);
    const there = () => panel.w === 0 || (Math.abs(window.innerWidth - want.w) < 3 && Math.abs(window.innerHeight - want.h - top) < 3);
    for (let i = 0; i < 12 && !there(); i += 1) await frame();
    if (seq === openSeq.current && !goneRef.current) await openAi({ ms: 0 });
  };

  const openDrawer = async (mine: number, box: Box, used: number, mount: () => void, ms: number): Promise<boolean> => {
    const spare = stage.spare();
    const p: Plan = {
      fit: { base: box.h, keep: keepOf(used, box.h), limit: popup?.drawerHeight ?? 380 },
      stand: { h: box.h, spare, room: { up: spare.top, down: 0 }, first: 'up' },
      look: true,
    };
    plan.current = p;
    // 顶上的预留是弹出时按屏幕放得下多少算的，不会伸到屏幕外面，不用先去问窗口在哪，点下去马上就开始动。挪过就不一定了
    if (moved.current && ms > 0 && !(await makeSpace(mine))) return false;
    if (tallest(p.fit) <= reach(p.stand)) p.look = false;
    if (ms === 0) flushSync(mount);
    let goal = { chat: 0, spare };
    const ok = await stage.glide(
      mine,
      stage.box(),
      () => {
        goal = aim() ?? { chat: STRIP_H, spare };
        // 里面从一开始就按最后的高度排，贴着底边，只是慢慢露出来
        flushSync(() => setDrawer({ h: STRIP_H, in: false, rising: true, inner: goal.chat }));
        return boxIn(winSize(), goal.spare);
      },
      {
        ms,
        before: ms === 0 ? undefined : mount,
        along: () => setDrawer({ h: goal.chat, in: true, rising: true, inner: goal.chat }),
      },
    );
    if (!ok) return false;
    chatH.current = goal.chat;
    stage.rest(goal.spare, () => setDrawer({ h: goal.chat, in: true, rising: false }));
    return true;
  };

  const openSide = async (mine: number, box: Box, used: number, mount: () => void, ms: number): Promise<boolean> => {
    const at = await whereAmI();
    if (!stage.alive(mine)) return false;
    const panel = settings?.ai.panel;
    const trans = Math.max(MIN_TRANS_W, Math.round(box.w));
    const w = Math.min(at.mw - 16, trans + Math.max(MIN_AI_W, panel?.width ?? 520));
    const full = Math.min(at.mh - 16, Math.max(box.h, panel?.height ?? 620));
    // 原地往右、往下长，放不下才整个往回挪。窗口一次放到最大，里面的面板先停在原来的地方
    const from = { x: at.pos.x + box.x, y: at.pos.y + box.y };
    const x = Math.max(at.mx, Math.min(from.x, at.mx + at.mw - w));
    const y = Math.max(at.my, Math.min(from.y, at.my + at.mh - full));
    const home: Box = { x: PAD + from.x - x, y: PAD + from.y - y, w: box.w, h: box.h };
    const up = from.y - y;
    const down = Math.max(0, full - box.h - up);
    plan.current = {
      fit: { base: box.h, keep: Math.ceil(used) + 8, limit: full },
      stand: { h: box.h, spare: { top: up, bottom: down }, room: { up, down }, first: 'down' },
      look: false,
      home,
    };
    await system.setRegion(null);
    await stage.moveWindow({ x: x - PAD, y: y - PAD }, windowFor({ w, h: full }), home, () => {
      mount();
      setTransW(trans);
      setDrawer({ h: 0, in: true, rising: true, inner: w - trans });
    });
    if (!stage.alive(mine)) return false;
    const goal = aim();
    if (!goal) return false;
    if (!(await stage.glide(mine, home, boxIn(winSize(), goal.spare), { ms }))) return false;
    chatH.current = goal.chat;
    stage.rest(goal.spare, () => setDrawer({ h: 0, in: true, rising: false }));
    return true;
  };

  /** 收起对话，回到翻译。对话不拆：底下那条变成"接着聊" */
  const closeAi = async () => {
    const p = plan.current;
    if (modeRef.current !== 'ai' || !p) return;
    // 正在展开、正在长高的那一趟到此为止，从这一刻的样子往回走
    const mine = stage.begin();
    userResizing.current = false;
    const done = () => {
      plan.current = null;
      chatH.current = 0;
      setMode('translate');
      setDrawer(SHUT);
      setTalk((was) => ({ ...was, shown: null, list: was.list.map((s) => (s.key === was.shown ? { ...s, seen: Date.now(), label: labelOf(s) } : s)) }));
    };
    try {
      const from = stage.box();
      if (layoutRef.current === 'drawer') {
        const tall = chatPaneRef.current?.getBoundingClientRect().height ?? STRIP_H;
        const spare = spareAt(p.stand, p.fit.base);
        const ok = await stage.glide(mine, from, boxIn(winSize(), spare), {
          before: () => setDrawer({ h: tall, in: true, rising: true, inner: tall }),
          along: () => setDrawer({ h: STRIP_H, in: false, rising: true, inner: tall }),
        });
        if (ok) stage.rest(spare, done);
        return;
      }
      const home: Box = { ...(p.home ?? from), w: transWRef.current, h: p.fit.base };
      if (!(await stage.glide(mine, from, home, { before: () => setDrawer({ h: 0, in: true, rising: true, inner: from.w - transWRef.current }) }))) return;
      const at = await whereAmI();
      if (!stage.alive(mine)) return;
      // 窗口缩回只装得下面板的大小
      await stage.moveWindow({ x: at.pos.x + home.x - PAD, y: at.pos.y + home.y - PAD }, windowFor(home), { ...home, x: PAD, y: PAD }, done);
      if (stage.alive(mine)) stage.rest({ top: 0, bottom: 0 });
    } finally {
      stage.end(mine);
    }
  };

  /** 侧边：拖翻译卡片和对话区之间的缝，窗口大小不变，两边此消彼长 */
  const dragSeam = (e: React.PointerEvent<HTMLSpanElement>) => {
    const box = stage.box();
    let to = transW;
    dragHandle(
      e,
      (ev) => {
        to = Math.round(Math.min(box.w - MIN_AI_W, Math.max(MIN_TRANS_W, ev.clientX - box.x)));
        setTransW(to);
      },
      () => {
        void useSettingsStore
          .getState()
          .update((d) => {
            d.translate.popup.width = to;
            d.ai.panel.width = Math.round(box.w - to);
          })
          .catch(() => undefined);
      },
    );
  };

  /** 抽屉：拖中间的小横条，翻译区和对话区上下此消彼长。往矮里拖，拖出来的高度也是以后对话最高多高 */
  const dragDrawer = (e: React.PointerEvent<HTMLSpanElement>) => {
    const box = stage.box();
    const start = e.clientY;
    const was = drawer.h;
    let to = was;
    // 正在答的时候面板还在往上长：拖着的这会儿先别长，不然和手抢
    userResizing.current = true;
    dragHandle(
      e,
      (ev) => {
        to = Math.round(Math.max(MIN_CHAT_H, Math.min(box.h - MIN_TRANS_H, was + start - ev.clientY)));
        setDrawer({ h: to, in: true, rising: false });
      },
      () => {
        const p = plan.current;
        userResizing.current = false;
        // 只是点了一下、没挪：什么都不改。这会儿对话可能还矮，记下来以后就再也长不高了
        if (p && to !== was) {
          const grew = to > was;
          const { h } = stage.box();
          chatH.current = to;
          p.fit = { ...p.fit, keep: h - to, limit: limitAfter(p.fit.limit, to, grew), dragged: h };
          void useSettingsStore
            .getState()
            .update((d) => void (d.translate.popup.drawerHeight = limitAfter(d.translate.popup.drawerHeight, to, grew)))
            .catch(() => undefined);
        }
        void refitRef.current();
      },
    );
  };

  const popping = useRef(false);
  const popOut = async () => {
    const id = talkRef.current.shown;
    const from = talkRef.current.list.find((s) => s.key === id);
    const chat = id ? chats.current.get(id) : undefined;
    if (popping.current || !from || !chat) return;
    popping.current = true;
    try {
      // 刚拖进来的图还在读：等它读完一起带走
      await chat.imagesReady();
      // 没发出去的字和图也跟过去；图从此归 AI 窗口管，这边清空对话时不放
      const left = chat.takeDraft();
      const turns = turnsOf.current.get(from.key) ?? [];
      handOffChatImages(turns);
      await ai.open({
        // 用户把那段文字从输入框里去掉了，就别在那边又冒出来
        text: turns.length > 0 || left.quote ? from.text : null,
        images: [],
        source: 'selection',
        // 连同已经聊过的内容一起挪过去接着聊；带上它在历史里是哪一段，那边接着存进同一段，不另起一段
        history: turns,
        chatId: chatIdOf(turns) ?? null,
        draft: left.draft,
      });
      givenAway.current = from.key;
      hide();
    } catch (err) {
      notify.error(err);
    } finally {
      popping.current = false;
    }
  };

  const popOutLabel = shown?.busy ? t('ai.popOutBusy') : t('ai.popOut');
  const toolbar = (
    <>
      <IconButton icon={ExternalLink} size="sm" label={popOutLabel} title={popOutLabel} disabled={shown?.busy} onClick={() => void popOut()} />
      {layout === 'drawer' && <IconButton icon={ChevronDown} size="sm" label={t('ai.hide')} onClick={() => void closeAi()} />}
    </>
  );

  // 提示条、弹出来的菜单都挂在页面最外面，按窗口摆：告诉它们面板的底边、两边在哪（ui.css 的 .cn-toaster）
  useEffect(() => {
    const root = document.documentElement.style;
    root.setProperty('--pop-out-x', `${PAD}px`);
    root.setProperty('--pop-out-b', `${PAD + spare.bottom}px`);
  }, [spare.bottom]);

  const opacity = popup?.opacity ?? 1;
  const style = {
    '--pop-radius': `${popup?.radius ?? 24}px`,
    '--pop-tint': String(blur ? tintOf(opacity) : opacity),
    '--pop-pad': `${PAD}px`,
  } as React.CSSProperties;

  const shellClass = ['pop-shell', mode === 'ai' ? `is-${layout}` : 'is-plain', blur ? 'is-blur' : ''].join(' ');
  const inAi = mode === 'ai';
  const chatting = (shown?.turns ?? 0) > 0;
  const clipStyle: React.CSSProperties | undefined = !inAi
    ? undefined
    : layout === 'side'
      ? { flex: 'none', width: transW }
      : pinH !== null
        ? { flex: '0 1 auto', height: pinH }
        : undefined;
  // 抽屉和外框用同一条曲线、同一时刻开始：外框往上长多少，抽屉的顶边就往上走多少，中间不会露出空隙
  const chatStyle: React.CSSProperties | undefined =
    layout === 'side'
      ? undefined
      : pinH !== null
        ? { flex: `1 1 ${MIN_CHAT_H}px`, minHeight: MIN_CHAT_H }
        : { flex: 'none', height: drawer.h, transition: moving > 0 ? `height ${moving}ms ${EASE}` : 'none' };

  const innerStyle: React.CSSProperties | undefined = !drawer.inner
    ? undefined
    : layout === 'side'
      ? { position: 'absolute', top: 0, bottom: 0, left: 0, width: drawer.inner }
      : { flex: 'none', height: drawer.inner };

  /** 按住了面板的边 */
  const startEdge = (dir: ResizeDirection) => {
    beginResize();
    const drawerOpen = inAi && layout === 'drawer';
    // 聊着的时候拖大的给对话；还没聊，多出来的给译文
    if (drawerOpen && chatting) setPinH(transRef.current?.getBoundingClientRect().height ?? null);
    startResize(dir, stage.spare(), drawerOpen ? MIN_TRANS_H + MIN_CHAT_H : MIN_H);
  };

  return (
    <div
      className="pop-root"
      data-gone={gone || undefined}
      style={style}
      // Windows：按在四周的透明边上，这一下落在我们的窗口里，别处收不到
      onPointerDown={(e) => {
        if (e.target === e.currentTarget && !onPanel(stage.box(), [e.clientX, e.clientY])) void leave('press');
      }}
    >
      <div ref={frameRef} className="pop-frame" style={frameStyle}>
        <i className="pop-shadow" aria-hidden />
        <div className={shellClass}>
          <div className="pop-clip" style={clipStyle}>
            <div ref={transRef} className={`pop-pane pop-pane--translate tr-float${!inAi && text ? ' has-ask' : ''}`} key={opening}>
              {(popup?.showSource || inputMode) && (
                <div className="pop__source-wrap">
                  {editingSource || inputMode ? (
                    <textarea
                      ref={sourceRef}
                      className={`pop__source pop__source--edit${inputMode ? ' pop__source--input' : ''}`}
                      autoFocus
                      value={text}
                      placeholder={inputMode ? t('translate.inputPlaceholder') : undefined}
                      onChange={(e) => editText(e.target.value)}
                      onBlur={() => !inputMode && setEditingSource(false)}
                      onKeyDown={(e) => {
                        // 输入翻译里 Esc 照常关面板；编辑划词原文时 Esc 只退出编辑
                        if (e.key === 'Escape' && !inputMode) {
                          e.stopPropagation();
                          setEditingSource(false);
                        }
                      }}
                    />
                  ) : (
                    <div className="pop__source" title={t('translate.editSource')} onPointerDown={dragBySource} onClick={() => setEditingSource(true)}>
                      {text}
                    </div>
                  )}
                  {text.trim() && <SpeakButton className="pop__speak" text={text} label={t('translate.speakSource')} />}
                </div>
              )}
              <div ref={bodyRef} className="pop__body">
                {inputMode && !text.trim() && <div className="pop__input-hint">{t('translate.inputHint')}</div>}
                {text && (
                  <TranslateBox
                    text={text}
                    compact
                    fontSize={popup?.fontSize}
                    // 划词的字已经定了，马上翻；正在打字、改原文时才等停手
                    wait={inputMode || editingSource ? 350 : 0}
                    again={again}
                    onResult={(source, result, event) => {
                      if (previewRef.current) return;
                      if (event === 'shown') firstText();
                      history.onResult(source, result, event);
                    }}
                    actions={
                      <span className="pop-actions">
                        <IconButton
                          icon={Pin}
                          size="sm"
                          active={pinned}
                          label={pinned ? t('translate.unpin') : t('translate.pin')}
                          onClick={() => setPinned((v) => !v)}
                        />
                        <IconButton
                          icon={Sparkles}
                          size="sm"
                          active={inAi}
                          label={inAi ? t('ai.hide') : t('ai.ask')}
                          onClick={() => void (inAi ? closeAi() : openAi())}
                        />
                        <IconButton icon={X} size="sm" label={t('common.close')} onClick={hide} />
                      </span>
                    }
                  />
                )}
              </div>
              {!inAi && text && (
                <div className="pop-ask-wrap">
                  {ongoing ? (
                    <button type="button" className="pop-ask pop-ask--resume" onClick={() => void openAi()}>
                      <Sparkles className="pop-ask__icon" size={16} strokeWidth={2} />
                      <b>{t('translate.resumeChat')}</b>
                      <span>{ongoing.label}</span>
                      <ChevronUp className="pop-ask__up" size={16} strokeWidth={2} />
                    </button>
                  ) : (
                    <label className="pop-ask">
                      <Sparkles className="pop-ask__icon" size={16} strokeWidth={2} />
                      <input
                        value={question}
                        placeholder={t('ai.askPlaceholder')}
                        onChange={(e) => setQuestion(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' && !isImeEnter(e) && question.trim()) {
                            e.preventDefault();
                            void openAi({ ask: question.trim() });
                          }
                        }}
                      />
                      {last && !question && (
                        <button type="button" className="pop-ask__last" title={last.label} onClick={() => void openAi({ key: last.key })}>
                          {t('translate.lastChat')}
                        </button>
                      )}
                      <button type="button" className="pop-ask__send" aria-label={t('ai.send')} disabled={!question.trim()} onClick={() => void openAi({ ask: question.trim() })}>
                        <ArrowUp size={16} strokeWidth={2.25} />
                      </button>
                    </label>
                  )}
                </div>
              )}
            </div>
          </div>
          {inAi && layout === 'side' && !drawer.rising && (
            <span key="seam" className="pop-seam" style={{ left: transW - 5 }} title={t('translate.resize')} onPointerDown={dragSeam} />
          )}
          {/* 对话一直挂着，不开的时候藏住：收起面板、换一段文字都不拆，正在回答的接着答 */}
          {talk.list.length > 0 && (
            <div
              key="chats"
              ref={chatPaneRef}
              className={layout === 'side' ? 'pop-pane pop-pane--ai' : 'pop-drawer'}
              hidden={!inAi}
              style={chatStyle}
              data-in={drawer.in || undefined}
              data-rise={drawer.rising || undefined}
              data-chat={chatting || undefined}
            >
              {layout === 'drawer' && chatting && (
                <span key="grab" className="pop-drawer__grab" title={t('translate.resize')} onPointerDown={dragDrawer}>
                  <i />
                </span>
              )}
              <div key="inner" className="pop-inner" style={innerStyle}>
                {talk.list.map((s) => (
                  <div key={s.key} className="pop-chat" hidden={s.key !== talk.shown}>
                    <AiChat
                      ref={(h) => void (h ? chats.current.set(s.key, h) : chats.current.delete(s.key))}
                      compact
                      active={s.key === talk.shown}
                      fit={layout === 'drawer'}
                      onNeed={onNeed}
                      dropArea={frameRef}
                      context={{ text: s.text, images: [] }}
                      resetKey={s.key}
                      initialDraft={s.draft}
                      onTurnsChange={(turns) => void turnsOf.current.set(s.key, turns)}
                      onStatus={(now) =>
                        patchTalk(s.key, { busy: now.busy, turns: now.turnCount, ownDraft: now.ownDraft, ...(now.turnCount > 0 ? { ask: null } : undefined) })
                      }
                      ask={s.ask}
                      toolbar={toolbar}
                    />
                  </div>
                ))}
              </div>
            </div>
          )}
          <span
            className="pop__grip"
            title={t('translate.resize')}
            onPointerDown={(e) => {
              e.preventDefault();
              startEdge('SouthEast');
            }}
          />
          {!drawer.rising &&
            RESIZE_EDGES.map(([dir, cls]) => (
              <span
                key={cls}
                className={`pop-edge pop-edge--${cls}`}
                onPointerDown={(e) => {
                  e.preventDefault();
                  startEdge(dir);
                }}
              />
            ))}
        </div>
      </div>
      <style>{POPUP_CSS}</style>
    </div>
  );
}

const POPUP_CSS = `
html[data-view='translate'], html[data-view='translate'] body { background: transparent !important; }
.pop-root { position: fixed; inset: 0; }

/* 外框：面板多大、在窗口的哪里都由它定（useStage.ts）。窗口四周留了透明边，阴影画在那里面 */
.pop-frame { position: absolute; display: flex; border-radius: var(--pop-radius); }
/* 阴影自己一层：一圈极细的外边线、贴边一道小影、一大片淡影。两个平台、开不开毛玻璃都是这一套，
   没有它面板和后面的浅色界面融成一片（用户说过）。和面板画在一层的话，AI 每来几个字都要跟着重画一遍大影，
   显卡多花一倍。这几个数是按透明边（PAD）算过的，再大会在窗口边上切出一条直线 */
.pop-shadow { position: absolute; inset: 0; border-radius: inherit; pointer-events: none; will-change: transform;
              box-shadow: 0 0 0 0.5px rgba(16,17,20,0.16), 0 1px 3px rgba(16,17,20,0.07), 0 10px 32px rgba(16,17,20,0.17); }
[data-theme='dark'] .pop-shadow { box-shadow: 0 0 0 0.5px rgba(0,0,0,0.6), 0 1px 3px rgba(0,0,0,0.3), 0 10px 30px rgba(0,0,0,0.45); }
html:not([data-platform='mac']) .pop-shadow { box-shadow: 0 0 0 0.5px rgba(16,17,20,0.16), 0 1px 3px rgba(16,17,20,0.07), 0 8px 24px rgba(16,17,20,0.17); }
html:not([data-platform='mac'])[data-theme='dark'] .pop-shadow { box-shadow: 0 0 0 0.5px rgba(0,0,0,0.6), 0 1px 3px rgba(0,0,0,0.3), 0 8px 24px rgba(0,0,0,0.45); }

/* 底色只在这里涂一次：翻译和抽屉是同一块面板。比白稍暗一点点，后面是白底网页时也看得出是一块浮着的东西；
   深色比页面亮一档，浮得起来。lo 只给侧边版式右边那一列。
   毛玻璃：系统模糊背板挂在窗口最底下、按同样的圆角裁好（Rust 的 set_glass），这里盖一层半透明的色调，
   盖多少见 panel.ts 的 tintOf：默认盖 94%，背后一半深一半浅时面板上下还是一个颜色，不会半截脏灰（用户截过图）。
   overflow: clip 而不是 hidden：hidden 的元素还能被滚动（聚焦藏在外面的输入框时浏览器会自动滚），一滚整块内容就跳 */
.pop-shell { position: relative; flex: 1; min-width: 0; display: flex; border-radius: var(--pop-radius); overflow: clip;
             --pop-hi-rgb: 251,251,252; --pop-lo-rgb: 244,244,246;
             --pop-hi: rgba(var(--pop-hi-rgb),var(--pop-tint)); --pop-lo: rgba(var(--pop-lo-rgb),var(--pop-tint));
             /* 侧边的缝和面板同一个圆角，叠在一起是两条一样的弧 */
             --r: var(--pop-radius); }
.pop-shell:not(.is-side) { background: var(--pop-hi); }
/* 深色：里面贴一圈很细的亮边 */
[data-theme='dark'] .pop-shell { --pop-hi-rgb: 39,39,40; --pop-lo-rgb: 32,32,33; box-shadow: inset 0 0 0 0.5px rgba(255,255,255,0.16); }
/* 收着的时候什么都不画（里面的对话还在，见 translate-hidden）：窗口藏起来之前最后画的这一帧是空的 */
.pop-root[data-gone] .pop-frame { visibility: hidden; }
/* 毛玻璃上的次要文字：背后是黑的（浅色主题）或白的（深色主题）时整块面板变成中灰，照实底算好的灰字就不到 4.5 了。
   改成半透明的正文色，跟着底下一起变深变浅，三档灰并成一档。标签这类淡蓝小块也换成不透的，理由一样 */
.pop-shell.is-blur { --cn-label-secondary: rgba(16,17,20,0.74); --cn-label-tertiary: rgba(16,17,20,0.74);
                     --cn-accent-subtle: color-mix(in srgb, var(--cn-accent) 10%, var(--cn-bg-elevated)); }
[data-theme='dark'] .pop-shell.is-blur { --cn-label-secondary: rgba(242,243,245,0.82); --cn-label-tertiary: rgba(242,243,245,0.82);
                     --cn-accent-subtle: color-mix(in srgb, var(--cn-accent) 18%, var(--cn-bg-elevated)); }
/* 本程序截图的那一刻（Windows）：系统背板藏起来、色调换成不透明，抓到的面板全是页面画的（圆角带抗锯齿），见 useGlassSnapshot */
html[data-snapshot] .pop-shell.is-blur { --pop-tint: 1 !important; }
html[data-snapshot] .pop-shell.is-blur, html[data-snapshot] .pop-shell.is-blur * { transition: none !important; }
.pop-shell.is-drawer { flex-direction: column; }

/* 翻译区外面的一层：占多大由它定。抽屉开着时它是对话剩下的那一截，侧边时是固定的宽 */
.pop-clip { flex: 1 1 0; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.pop-pane { position: relative; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.pop-pane--translate { flex: 1; z-index: 2; }
.pop__body { flex: 1; min-height: 0; }
/* 语言那一行右边的置顶、问 AI、关闭挨紧一点，窄面板里给语言下拉框多留点地方 */
.pop-actions { flex: none; display: flex; align-items: center; gap: 0; margin-right: -4px; }
/* 钉住、问 AI 开着：垫一块淡蓝，光靠图标变蓝在毛玻璃上认不出来 */
.pop-actions .cn-icon-btn[data-active='true'] { background: var(--cn-accent-subtle); color: var(--cn-accent-on-subtle); }

/* 原文：平时就是面板顶上两行次要的字，点一下变成输入框，改完自动重翻；移上去才垫一块底 */
/* 上下的留白用透明边框而不是内边距：超出两行的字会被裁在内边距的外沿，用内边距的话第三行的上半截会露在留白里 */
.pop__source { position: relative; flex: none; margin: 8px 8px 0; padding: 0 40px 0 16px; border: solid transparent; border-width: 7px 0;
               border-radius: var(--cn-radius-control); overflow: hidden; cursor: text; font: var(--cn-text-callout); color: var(--cn-label-secondary);
               display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; transition: background-color 140ms var(--cn-ease-out); }
.pop__source:hover { background: var(--fl-control); }
.pop__source--edit, .pop__source--edit:hover { display: block; width: calc(100% - 16px); max-height: 120px; min-height: 44px; padding: 7px 40px 7px 16px; border-width: 0;
               field-sizing: content; resize: none; outline: none; -webkit-line-clamp: unset; overflow: auto;
               background: var(--cn-bg-elevated); color: var(--cn-label); box-shadow: 0 0 0 3px var(--cn-accent-subtle), inset 0 0 0 1px var(--cn-accent); }
.pop__source--edit::placeholder { color: var(--cn-label-secondary); }
/* 原文外面一层：右上角放朗读按钮，和下面译文的那一列按钮对齐 */
.pop__source-wrap { position: relative; flex: none; }
.pop__speak { position: absolute; top: 10px; right: 17px; }
/* 输入翻译：输入框大一点 */
.pop__source--input, .pop__source--input:hover { min-height: 64px; max-height: 160px; margin-top: 8px; padding: 10px 40px 10px 16px; font: 400 16px/22px var(--cn-font-sans); }
.pop__source--input + .pop__speak { top: 15px; }
.pop__input-hint { padding: 14px 24px; color: var(--cn-label-secondary); font: var(--cn-text-callout); }

/* 底部"问 AI"输入框：一颗实心的胶囊浮在翻译区底部，背后不垫整条底色。
   - 它就是对话输入框收起来的样子：离面板三边都是 8，圆角、底色、发送键的大小和位置都和对话里的（ai.css 的 .ai-box）
     一样，抽屉升上来时发送键还在原地，不像换了一个输入框；
   - 胶囊自己是实的（和别处的输入框一样的控件底），里面的字不会和背后的译文叠在一起；
   - 译文滚到胶囊跟前就渐渐淡出（遮罩加在滚动区上），不会有半行字从胶囊上下露出来。
   试过又放弃的：整条渐变底色（上半截是透的，字照样叠）；整条实底色（面板是毛玻璃，底下突然一条
   不透的色带，像另外贴上去的） */
.pop-ask-wrap { position: absolute; left: 0; right: 0; bottom: 0; z-index: 3; padding: 0 8px 8px; pointer-events: none; }
/* 顶上：译文往上滚了，滚到语言那一栏底下的部分在列表顶边那 22px 里渐渐淡出（--top-c 平时是不透明，
   滚动后变透明；--top-a 是列表顶边的位置，页面滚动时量好设上）。几种模式的遮罩里都带着这一段 */
.pop__body { --top-a: 0px; --top-c: #000; }
.pop__body[data-scrolled] { --top-c: transparent; }
.pop-pane--translate .pop__body {
  -webkit-mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px));
          mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px)); }
.has-ask .pop__body:has([data-more]) {
  -webkit-mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 90px), transparent calc(100% - 50px));
          mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 90px), transparent calc(100% - 50px)); }
/* 对话抽屉开着：译文一路排到抽屉的上沿，下面还有的话在最后一小段渐渐淡出，像是滑到抽屉底下去了 */
.pop-shell.is-drawer .pop__body:has([data-more]) {
  -webkit-mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 46px), transparent 100%);
          mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 46px), transparent 100%); }
/* 6 和 panel.ts 的 keepOf 里留的一样：译文刚好放得下时不会差几像素就能滚 */
.pop-shell.is-drawer .tr-box { padding-bottom: 6px; }
.pop-shell.is-drawer .tr-box:has(.tr-box__cards) { padding-bottom: 0; }
.pop-shell.is-drawer .tr-box__cards { padding-bottom: 6px; }
/* 60 = 底下那条（40 + 离底边 8）再隔 12，和 Rust 估高度用的一样（translate/frame.rs 的 BELOW） */
.has-ask .tr-box { padding-bottom: 60px; }
.has-ask .tr-box:has(.tr-box__cards) { padding-bottom: 0; }
.has-ask .tr-box__cards { padding-bottom: 60px; }
/* 侧边：底下没有输入框，留白同样放进滚动区里、在这段留白里淡出，不然最后一张会在离底边 8px 处被齐齐切断 */
.is-side .tr-box:has(.tr-box__cards) { padding-bottom: 0; }
.is-side .tr-box__cards { padding-bottom: 8px; }
.pop-shell.is-side .pop__body:has([data-more]) {
  -webkit-mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 12px), transparent 100%);
          mask-image: linear-gradient(to bottom, #000 var(--top-a), var(--top-c) var(--top-a), #000 calc(var(--top-a) + 22px), #000 calc(100% - 12px), transparent 100%); }
/* 译文的每一块、底下的输入框、对话里的输入框：左右都离面板 8，边在同一条线上。
   字还是在离面板边 24 的那条线上（和上面语言那颗胶囊里的字对齐）：外面往外 4，里面往里 4 */
.pop-pane--translate .tr-card { padding-left: 16px; padding-right: 9px; border-radius: 16px; }
.pop-pane--translate .tr-box__result { margin: 0 -4px; padding: 12px 16px; border-radius: 16px; }
/* 多个翻译源那一列的滚动条放进右边的留白里，而且位置一直留着：以前一出滚动条卡片就被挤窄，
   左右留白不一样宽。用 overflow-y: scroll 占住这 8px（轨道是透明的，内容不够长时看不见滚动条）：
   scrollbar-gutter 在 WebKit（macOS）里对自定义样式的滚动条不起作用，没出滚动条时卡片会一直顶到右边 */
.pop-pane--translate .tr-box__cards { margin: 0 -12px 0 -4px; overflow-x: hidden; overflow-y: scroll; scrollbar-gutter: stable; }
.pop-pane--translate .tr-box__cards::-webkit-scrollbar { width: 8px; }
/* 滑块粗细、离面板边多远和对话那边的（宽 10、两边各空 3）一样 */
.pop-pane--translate .tr-box__cards::-webkit-scrollbar-thumb { border-width: 3px 3px 3px 1px; }
/* 没开毛玻璃时面板背后的画面是清清楚楚透上来的（不透明度调低的话）：译文底下要是也半透明，背后的字会和译文叠在一起。
   所以这时译文用实底（凹下去的灰叠在面板的颜色上），只有面板本身的底色跟着不透明度走 */
.pop-shell:not(.is-blur) .pop-pane--translate { --pane: rgb(var(--pop-hi-rgb)); }
.pop-shell:not(.is-blur) .pop-pane--translate :is(.tr-card, .tr-box__result) { background: linear-gradient(var(--fl-sunk), var(--fl-sunk)), var(--pane); }
.pop-shell:not(.is-blur) .pop-pane--translate .tr-card:hover { background: linear-gradient(var(--fl-sunk-hover), var(--fl-sunk-hover)), var(--pane); }
.pop-shell:not(.is-blur) .pop-pane--translate .tr-box__langs .cn-select-trigger { background: linear-gradient(var(--fl-control), var(--fl-control)), var(--pane); }
.pop-shell:not(.is-blur) .pop-pane--translate .tr-box__langs .cn-select-trigger:is(:hover, [data-state='open']) { background: linear-gradient(var(--fl-control-hover), var(--fl-control-hover)), var(--pane); }
.pop-shell:not(.is-blur) .pop__source:not(.pop__source--edit, :hover) { background: var(--pane); }
.pop-ask { flex: none; display: flex; align-items: center; gap: 8px; height: 40px; padding: 0 6px 0 12px; pointer-events: auto; cursor: text;
           border-radius: max(16px, calc(var(--pop-radius) - 8px)); background: var(--cn-control); color: var(--cn-accent);
           transition: background-color 160ms var(--cn-ease-out), box-shadow 160ms var(--cn-ease-out); }
.pop-ask__icon { flex: none; }
.pop-ask:hover { background: var(--cn-control-hover); }
/* 聚焦和对话里的输入框一样：只有一圈淡蓝的晕 */
.pop-ask:focus-within { background: var(--cn-control); box-shadow: 0 0 0 3px var(--cn-accent-subtle); }
.pop-ask input { flex: 1; min-width: 0; height: 100%; border: none; outline: none; background: transparent; color: var(--cn-label); font: var(--cn-text-body); }
.pop-ask input::placeholder { color: var(--cn-label-secondary); }
/* 没写字时发送键是灰的（和对话里的一样）：面板平时不该有一块主色抢在译文前面 */
.pop-ask__send { flex: none; display: grid; place-items: center; width: 28px; height: 28px; padding: 0; border: none; border-radius: 50%;
                 background: var(--cn-accent-solid); color: var(--cn-label-on-accent); cursor: pointer; transition: background-color 120ms, color 120ms; }
.pop-ask__send:hover:not(:disabled) { background: var(--cn-accent-solid-hover); }
.pop-ask__send:disabled { background: var(--cn-switch-off); color: var(--cn-bg-base); cursor: default; }
/* 刚才的对话：聊的是别的文字，点了回去 */
.pop-ask__last { flex: none; max-width: 46%; height: 26px; padding: 0 10px; border: none; border-radius: 13px; background: var(--cn-bg-elevated); color: var(--cn-label);
                 font: 500 12px/16px var(--cn-font-sans); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; cursor: pointer; transition: background-color 120ms; }
[data-theme='dark'] .pop-ask__last { background: var(--cn-control-hover); }
.pop-ask__last:hover { background: var(--cn-accent-subtle); color: var(--cn-accent-on-subtle); }
/* 接着聊：这段文字聊过、或者写了一半，整条都能点 */
.pop-ask--resume { width: 100%; border: none; text-align: left; font: var(--cn-text-body); cursor: pointer; }
.pop-ask--resume b { flex: none; font-weight: 500; color: var(--cn-label); }
.pop-ask--resume span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--cn-label-secondary); }
.pop-ask__up { flex: none; margin-right: 6px; color: var(--cn-label-secondary); }

/* ── 侧边：翻译卡片在上层，右边圆角外露出下层的颜色；阴影只投在右边 ── */
.is-side .pop-pane--translate {
  background:
    radial-gradient(circle at 0 100%, var(--pop-hi) calc(var(--r) - 0.6px), var(--pop-lo) var(--r)) right top / var(--r) var(--r) no-repeat,
    radial-gradient(circle at 0 0, var(--pop-hi) calc(var(--r) - 0.6px), var(--pop-lo) var(--r)) right bottom / var(--r) var(--r) no-repeat,
    linear-gradient(var(--pop-hi), var(--pop-hi)) left top / calc(100% - var(--r)) 100% no-repeat,
    linear-gradient(var(--pop-hi), var(--pop-hi)) right center / var(--r) calc(100% - 2 * var(--r)) no-repeat; }
.is-side .pop-pane--translate::after { content: ''; position: absolute; inset: 0; border-radius: 0 var(--r) var(--r) 0; pointer-events: none;
  box-shadow: 8px 0 20px -10px rgba(16,17,20,0.24); clip-path: inset(0 -40px 0 calc(100% - var(--r) - 1px)); }
.pop-pane--ai { flex: 1 1 0; z-index: 1; background: var(--pop-lo); }
.pop-inner { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
/* 几段对话叠在一处，只露出开着的那段 */
.pop-chat { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.pop-chat > .ai { flex: 1 1 0; height: auto; }
.pop-chat > .ai[data-fit]:not([data-stage='chat']) { flex: none; }
.pop-drawer[hidden], .pop-pane--ai[hidden], .pop-chat[hidden] { display: none; }

/* ── 抽屉：和译文是同一块面板，不另起一张卡。里面贴着底边排，路上装不下的从顶上裁掉 ── */
.pop-drawer { position: relative; z-index: 3; min-height: 0; display: flex; flex-direction: column; justify-content: flex-end; overflow: clip; }
/* 聊起来以后和上面的译文隔一条细线 */
.pop-drawer::before { content: ''; position: absolute; left: 16px; right: 16px; top: 0; height: 0.5px; background: var(--cn-edge); opacity: 0; transition: opacity 200ms; }
.pop-drawer[data-chat]::before { opacity: 1; }
/* 底下那条"问 AI"长成输入框：左右、底边、发送键都不动，只往上长。clip-path 只在开合那一下挂：一直挂着的话回答时显卡多花三成 */
.pop-drawer .ai-box { transition: clip-path ${ANIM_MS}ms ${EASE}, box-shadow 150ms var(--cn-ease-out); }
.pop-drawer[data-rise] .ai-box { clip-path: inset(-4px round calc(var(--ai-box-r) + 4px)); }
.pop-drawer[data-rise]:not([data-in]) .ai-box { clip-path: inset(calc(100% - 40px) 0 0 round var(--ai-box-r)); }
.pop-drawer .ai__bar { transition: opacity 180ms var(--cn-ease-out) 60ms, translate 260ms var(--cn-ease-out); }
.pop-drawer[data-rise]:not([data-in]) .ai__bar { opacity: 0; translate: 0 10px; }
.pop-drawer__grab { position: absolute; left: 0; right: 0; top: 0; height: 14px; z-index: 1; display: grid; place-items: center; cursor: row-resize; touch-action: none; }
.pop-drawer__grab i { width: 36px; height: 4px; border-radius: 2px; background: var(--cn-label-tertiary); opacity: 0.4; transition: opacity 120ms, background-color 120ms; }
.pop-drawer__grab:hover i { opacity: 0.9; }
.pop-drawer__grab[data-dragging] i { opacity: 1; background: var(--cn-accent); }
/* 对话（views/ai）在面板里的样子：底色换成面板这套灰，别的都在 ai.css 里。
   输入框、文字小块是实的：里面有次要的灰字，压在半透明的底上、背后又是花的画面时不够清楚 */
.pop-shell .ai { --ai-box-bg: var(--cn-control); --ai-tile-bg: var(--cn-bg-elevated); --ai-code: var(--fl-sunk); --ai-chip: var(--fl-control); --ai-chip-text: var(--cn-label); }
[data-theme='dark'] .pop-shell .ai { --ai-tile-bg: var(--cn-control-hover); }
/* 侧边那一块自己就是灰底：输入框反过来用白的，灰上叠灰看不清（和识字窗口右边那一列一样） */
.pop-pane--ai .ai { --ai-box-bg: var(--cn-control-on-grouped); --ai-tile-bg: var(--cn-bg-grouped); }
[data-theme='dark'] .pop-pane--ai .ai { --ai-tile-bg: var(--cn-control-hover); }
/* 侧边：右上角的按钮和左边翻译那一行的按钮在同一条线上 */
.pop-pane--ai .ai__bar { padding-top: 12px; }
/* 面板的底是半透明的，盖不了一条同色的渐变：对话滚到顶栏、输入框跟前时用遮罩淡出，停在头尾时不要 */
.pop-shell .ai-list::before, .pop-shell .ai-list::after { display: none; }
.pop-shell .ai-list { --above: #000; --below: #000; }
.pop-shell .ai-list[data-more-above] { --above: transparent; }
.pop-shell .ai-list[data-more-below] { --below: transparent; }
.pop-shell .ai-list__scroll {
  -webkit-mask-image: linear-gradient(to bottom, var(--above), #000 16px, #000 calc(100% - 16px), var(--below));
          mask-image: linear-gradient(to bottom, var(--above), #000 16px, #000 calc(100% - 16px), var(--below)); }
/* 毛玻璃上的链接：背后是黑的时蓝字对比度只有 2.3，改成正文色加一道主色下划线 */
.pop-shell.is-blur .ai-md a { color: var(--cn-label); text-decoration: underline; text-decoration-color: var(--cn-accent); text-underline-offset: 3px; }

/* 侧边的缝：平时看不见，悬停时出现一根竖胶囊 */
.pop-seam { position: absolute; top: 0; bottom: 0; width: 10px; z-index: 4; cursor: col-resize; touch-action: none; }
.pop-seam::after { content: ''; position: absolute; left: 50%; top: 50%; width: 4px; height: 40px; border-radius: 2px;
                   transform: translate(-50%, -50%); background: var(--cn-label-tertiary); opacity: 0; transition: opacity 120ms; }
.pop-seam:hover::after { opacity: 0.8; }
.pop-seam[data-dragging]::after { opacity: 1; background: var(--cn-accent); }

/* 四边四角的改大小区：贴着面板边的一圈，看不见，鼠标放上去变成双向箭头 */
.pop-edge { position: absolute; z-index: 6; touch-action: none; }
.pop-edge--n { top: 0; left: 10px; right: 10px; height: 5px; cursor: ns-resize; }
.pop-edge--s { bottom: 0; left: 10px; right: 16px; height: 5px; cursor: ns-resize; }
.pop-edge--w { left: 0; top: 10px; bottom: 10px; width: 5px; cursor: ew-resize; }
.pop-edge--e { right: 0; top: 10px; bottom: 16px; width: 5px; cursor: ew-resize; }
.pop-edge--nw { left: 0; top: 0; width: 10px; height: 10px; cursor: nwse-resize; }
.pop-edge--ne { right: 0; top: 0; width: 10px; height: 10px; cursor: nesw-resize; }
.pop-edge--sw { left: 0; bottom: 0; width: 10px; height: 10px; cursor: nesw-resize; }
/* 右下角的把手：贴着面板圆角的一小段弧。鼠标在面板上才淡淡露出来，移到角上变清楚 */
.pop__grip { position: absolute; right: 0; bottom: 0; z-index: 7; width: 14px; height: 14px; cursor: nwse-resize; }
.pop__grip::after { content: ''; position: absolute; right: 4px; bottom: 4px; --g: max(14px, calc(var(--pop-radius) - 4px)); width: var(--g); height: var(--g);
                    border: solid var(--cn-label-tertiary); border-width: 0 2px 2px 0; border-bottom-right-radius: var(--g);
                    clip-path: inset(40% 0 0 40%); opacity: 0; pointer-events: none; transition: opacity 140ms var(--cn-ease-out); }
.pop-shell:hover .pop__grip::after { opacity: 0.35; }
.pop-shell .pop__grip:hover::after { opacity: 1; }
`;
