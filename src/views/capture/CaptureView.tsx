// 截图遮罩（规格 02）。逐条对齐微信截图的手感。
//
// 这个窗口是透明的：冻结的屏幕画面在它正下方的原生底图窗口里，这里只画压暗层、选区、
// 标注、放大镜和工具条。选区是**真镂空**，洞里看到的就是原始像素。

import clsx from 'clsx';
import './capture.css';
import '@/views/annotate/annotate.css';

import { Columns2, Copy, Eye, Languages, Lock, Move, X } from 'lucide-react';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';

import i18n from '@/i18n';
import { broadcast, on } from '@/lib/events';
import { glassOf } from './toolbarGlass';
import { formatColor, readableOn } from '@/lib/format';
import { CONTENT_INTERVAL, useElementSize, useThrottled } from '@/lib/hooks';
import { capture, gif, redact as redactIpc, reportError, system, translate } from '@/lib/ipc';
import { useSettings, useSettingsStore } from '@/lib/settings';
import { accelLabel, isMac, shotUrl, windowLabel } from '@/lib/platform';
import { createStepper, wheelPx } from '@/lib/wheel';
import { DEFAULT_GROUPS, MID_ACTIONS, TAIL_ACTIONS, type CaptureIntent, type CaptureTable, type CaptureTables, type CollageSettings, type FinishAction, type HandleStyle, type RegionRect, type FrameStyle, type SessionInfo, type TailAction } from '@/lib/types';
import { notify, Tooltip } from '@/ui/overlays';
import { AnnotationEngine, toolOf } from '@/views/annotate/engine';
import { BRUSH_RANGE, PEN_RANGE, watermarkOf, type Tool } from '@/views/annotate/model';
import { bmpSource, type PixelSource } from '@/views/annotate/pixels';
import { canPick, handleCursor, SelectionOverlay, toolCursor } from '@/views/annotate/SelectionOverlay';
import { TextEditor, useEngineVersion } from '@/views/annotate/TextEditor';
import { ACTION_ICONS, GroupBar, SubToolbar, TOOL_KEYS, Toolbar, useGroupAnchor, useToolAnchor, type ActionIcon, type ActionId, type ToolbarGroup } from '@/views/annotate/Toolbar';
import { buildLabels, lineColors, TRANSLATION_GROUP } from '@/views/annotate/translateLayer';
import { blockDuringRedact, cancelRedact, runRedact, useChatRedact, useRedactBusy } from '@/views/annotate/autoRedact';
import { useRedactProfile } from '@/views/annotate/redactProfiles';
import type { ChatLayout } from '@/views/annotate/chatRedact';

import {
  HANDLES,
  HANDLE_CURSORS,
  area,
  besideSizeHint,
  bottom,
  clampMove,
  clampRect,
  contains,
  dockToolbar,
  fromPoints,
  handlePoint,
  hitHandle,
  intersect,
  overToast,
  placeSizeHint,
  placeToolbar,
  resizeByHandle,
  resizeWithRatio,
  right,
  snapEdges,
  snapLines,
  snapMove,
  stretch,
  type Handle,
  type Point,
  type Rect,
  type SnapLines,
} from './geometry';
import { CodeBadges, CodeResults } from './CodeResults';
import { recordGlitch } from './glitch';
import { candidatesAt, ElementCache, rectKey, tableMagnet, thresholds, withTable, type ElementLevel, type UiElement } from './elements';
import { aiTableLayout, FormulasInPlace, mergeAiTable, TablesInPlace } from './InPlaceResult';
import { activate, activeFrame, addFrame, doneAction, frameAt, inFrames, MAX_FRAMES, MIN_FRAME, pushStep, readAreas, removeFrame, startMulti, thinOutline, undoesFrames, unionOf, withActive, type MultiFrames } from './multiFrames';
import { CollageBar, MultiMask } from './CollageUI';
import { cameraForRecord, recordKey, rightClickAction } from './recordGuard';
import { EffectsPreview, LiveCapturable, LiveDrawRegion } from './RecordPreview';
import { CameraFrame, Countdown, KeyHud, MoveHandle, PrepEdges, RecordHints, RecordToolbar, recordWrites, resetRegions, sendGlyphs, setRegion } from './RecordUI';
import { rememberSelection, SelectionPanel } from './SelectionPanel';
import { switchedProvider } from './switchedProvider';
import { saveTemplate } from '@/views/annotate/templates';
import { GifUI } from './GifUI';
import { LongshotUI } from './LongshotUI';
import { Magnifier } from './Magnifier';
import { get, glassAt, initialOverlay, set, useOverlay, type CaptureStructured, type LoadingLine } from './store';
import { TranslationText } from './TranslationText';

const MONITOR_ID = Number(windowLabel().replace('capture-', ''));
const DRAG_THRESHOLD_CSS = 4;

// ───────────────────────── 会话级（非 React）状态 ─────────────────────────

const engine = new AnnotationEngine();
let pixels: PixelSource | null = null;
let bitmap: ImageBitmap | null = null;
let windowsLocal: { handle: number; rect: Rect }[] = [];
const childCache = new Map<number, Rect[]>();
let childTimer: number | undefined;
/** 录制中开截图时，录制那次的会话信息（截完录制界面回来要用） */
let recordingSession: SessionInfo | null = null;
/** 这次算候选框时吸到的整张表（`rectKey`），没有就是空串 */
let magnetKey = '';
let childPending: number | null = null;
/**
 * 界面元素（macOS 辅助功能，像 Snow Shot）：鼠标下面那个窗口里的元素由里到外的框（表格单元格 → 整张表 → … → 窗口）。
 * `level` = 用户用滚轮往外挑了几层；鼠标挪到别的元素上就回到最里面那层。
 */
const elementCache = new ElementCache();
let elementLevel = 0;
/** 当前最里层候选的框（换了就把层级回到最里面） */
let elementInner = '';
let elementSeq = 0;
let elementTimer: number | undefined;
let elementLast = 0;
/** 上次去问时鼠标所在的最里层元素：鼠标还在它里面就不用再问 */
let elementAsked: { handle: number; rect: Rect | null; at: number } | null = null;
/** 正在问、本地又只找得到比刚才大得多的框时，先停在刚才那个框上（最多这么久），不往外跳 */
let elementHoldUntil = 0;
/** 滚轮切元素层级、调粗细：触控板一次滑动会来一串小的滚动事件，按滚过的量算，一格一档 */
const wheelStep = createStepper();
/** 问元素的最短间隔（毫秒）：每次都是十几次跨进程往返，鼠标快速划过时没必要每一下都问 */
const ELEMENT_INTERVAL = 40;
const ELEMENT_HOLD = 140;

/** lasso：按着 Option / Alt 拖 = 自由画选区（`points` 是一路画下来的轨迹） */
let press: { at: Point; hover: Rect | null; lasso: boolean; points: Point[] } | null = null;
/** `started`：拼图时按下先只是选中那个框，真的拖开了才算挪（才记一步撤销） */
let drag: { kind: 'move' | 'resize'; handle?: Handle; at: Point; orig: Rect; shape?: Point[] | null; started?: boolean } | null = null;
/** 拼图时手里拿着画图工具、按在了空处的哪一点：拖开了松手就提示一句（见 dropToolHint） */
let strayPress: Point | null = null;
/** 这次拼图已经提示过了 */
let strayTold = false;
/** 鼠标在工具条、面板这些上面（拼图时底下的窗口不高亮，点的不是它们） */
let overUi = false;

/** 一串点的外接矩形 */
function boundsOf(points: Point[]): Rect {
  const xs = points.map((q) => q.x);
  const ys = points.map((q) => q.y);
  const x = Math.floor(Math.min(...xs));
  const y = Math.floor(Math.min(...ys));
  return { x, y, width: Math.max(1, Math.ceil(Math.max(...xs)) - x), height: Math.max(1, Math.ceil(Math.max(...ys)) - y) };
}
let lines: SnapLines = { xs: [], ys: [] };
/** 拼图时边还会吸到别的框上（几块对得齐，拼出来才好看）：开始拖的时候算一次。`all` 连窗口一起，`frames` 只有别的框 */
let frameLines: { all: SnapLines; frames: SnapLines } | null = null;
const activeLines = () => frameLines?.all ?? lines;
let activeElsewhere: number | null = null;
/** 正在打字时按了右键：已经在按下时提交了文字，紧跟着的 contextmenu 不能再当"退出截图" */
let swallowMenu = false;

const scale = () => get().session?.monitor.scaleFactor ?? window.devicePixelRatio;

function sameRect(a: Rect | null, b: Rect | null): boolean {
  if (a === b) return true;
  return !!a && !!b && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

function screenRect(): Rect {
  const m = get().session?.monitor;
  return { x: 0, y: 0, width: m?.bounds.width ?? 1, height: m?.bounds.height ?? 1 };
}

function toPx(e: { clientX: number; clientY: number }): Point {
  const s = scale();
  const scr = screenRect();
  return {
    x: Math.max(0, Math.min(scr.width - 1, Math.floor(e.clientX * s))),
    y: Math.max(0, Math.min(scr.height - 1, Math.floor(e.clientY * s))),
  };
}

function snapThreshold(e: { altKey: boolean }): number {
  // 按住 Alt 临时禁用吸附（规格 02 §3.5.10）
  return e.altKey ? 0 : (get().session?.settings.snapThreshold ?? 8);
}

// ───────────────────────── 窗口检测 ─────────────────────────

function scheduleChildren(handle: number) {
  if (childPending === handle || childCache.has(handle)) return;
  window.clearTimeout(childTimer);
  childPending = handle;
  // 子控件懒枚举：鼠标在某窗口上停 80ms 才查它的子控件（规格 02 §7）
  childTimer = window.setTimeout(() => {
    const origin = get().session?.monitor.bounds;
    capture
      .windowChildren(handle)
      .then((rects) => {
        if (!origin) return;
        const local = rects
          .map((r) => intersect({ x: r.x - origin.x, y: r.y - origin.y, width: r.width, height: r.height }, screenRect()))
          .filter((r): r is Rect => r !== null);
        childCache.set(handle, local);
        childPending = null;
        refreshHover();
      })
      .catch((err) => {
        childCache.set(handle, []);
        childPending = null;
        reportError('capture-window-children', err);
      });
  }, 80);
}

/**
 * 鼠标底下要高亮的区域。截图识字 / 翻译不自动框窗口（返回 null）：整屏均匀压暗，等用户自己拖 ——
 * 识字要的是一小段文字，自动框出来的整个窗口几乎从来不是想要的范围。
 */
function hoverAt(p: Point, query = false): Rect | null {
  return isTextIntent(get().session?.intent) ? null : detect(p, query);
}

/** 鼠标现在要不要找底下能框的窗口 / 元素：检测态；拼图时没拿工具、鼠标又在空处（单击就加进来）也要 */
function picking(): boolean {
  const { phase, multi, tool, cursor } = get();
  if (phase === 'detect') return true;
  if (!multi || phase !== 'editing' || tool || !cursor || overUi || drag || engine.transforming) return false;
  return !frameAt(multi, cursor, 7 * scale());
}

/** `hoverAt` 加上拼图的规矩：整块屏不算（在桌面空处点一下，不能把全屏加进来），已经框过的也不算 */
function pickAt(p: Point, query = false): Rect | null {
  const rect = hoverAt(p, query);
  const { multi } = get();
  if (!multi || !rect) return rect;
  return area(rect) >= area(screenRect()) || multi.frames.some((f) => !f.shape && sameRect(f.rect, rect)) ? null : rect;
}

/** 鼠标下面可选的元素框（比窗口小的），由小到大 */
function elementCandidates(hit: { handle: number; rect: Rect }, p: Point): Rect[] {
  const s = get().session;
  const level: ElementLevel = s?.settings.elementLevel === 'block' ? 'block' : 'element';
  const scale = s?.monitor.scaleFactor ?? 1;
  const opts = { ...thresholds(level, scale), maxArea: area(hit.rect) * 0.97 };
  const items = elementCache.items(hit.handle);
  const cands = candidatesAt(items, p, opts);
  // 表格边上、表格外面不远：框整张表（见 tableMagnet）
  const table = tableMagnet(items, p, cands, { margin: 18 * scale, band: 5 * scale, minSide: opts.minSide });
  magnetKey = table ? rectKey(table) : '';
  return withTable(table, cands);
}

/** 节流着去问鼠标下面的界面元素；鼠标还在上次问到的最里层元素里面（而且问过没多久）就不用再问 */
function scheduleElements(hit: { handle: number; rect: Rect }, p: Point) {
  // 鼠标还在上次问到的最里层元素里、而且那是个小元素（一格、一个按钮）：里面不会再有别的，不用再问。
  // 最里层是个大块（整个列表、整页）时照样问 —— 比如刚开始问到的是网页还没建好树时的整块
  const asked = elementAsked;
  const small = asked?.rect && area(asked.rect) < area(hit.rect) * 0.2;
  if (asked && small && asked.handle === hit.handle && asked.rect && contains(asked.rect, p) && performance.now() - asked.at < 1500) return;
  window.clearTimeout(elementTimer);
  const wait = ELEMENT_INTERVAL - (performance.now() - elementLast);
  const run = () => {
    elementLast = performance.now();
    const cursor = get().cursor;
    if (cursor && picking()) void queryElements(hit.handle, cursor);
  };
  elementHoldUntil = performance.now() + Math.max(0, wait) + ELEMENT_HOLD;
  if (wait <= 0) run();
  else elementTimer = window.setTimeout(run, wait);
}

async function queryElements(handle: number, p: Point) {
  const id = ++elementSeq;
  const origin = get().session?.monitor.bounds;
  if (!origin) return;
  const toLocal = (list: { rect: Rect; role: string }[]) =>
    list
      .map((e) => ({ role: e.role, rect: intersect({ x: e.rect.x - origin.x, y: e.rect.y - origin.y, width: e.rect.width, height: e.rect.height }, screenRect()) }))
      .filter((e): e is UiElement => e.rect !== null);
  const gx = origin.x + Math.round(p.x);
  const gy = origin.y + Math.round(p.y);
  try {
    const chain = toLocal(await capture.elementsAt(handle, gx, gy));
    elementCache.add(handle, chain);
    elementAsked = { handle, rect: chain.find((e) => e.rect.width >= 8 && e.rect.height >= 8)?.rect ?? null, at: performance.now() };
    if (id === elementSeq) {
      // 结果回来时鼠标已经挪走了（问的是刚才那个点）：先别放开"停在原框上"，接着问现在这个点
      const now = get().cursor;
      const moved = !!now && Math.hypot(now.x - p.x, now.y - p.y) > 2;
      elementHoldUntil = moved ? performance.now() + ELEMENT_HOLD : 0;
      refreshHover();
      if (moved && now && picking()) {
        elementLast = performance.now();
        void queryElements(handle, now);
      }
    }
    // 附近的元素（同一行的其他格、其他行……）后台取回来存着；同一块地方只取一次
    const anchor = chain[1]?.rect ?? chain[0]?.rect;
    if (anchor && elementCache.claimNear(handle, anchor)) {
      const near = toLocal(await capture.elementsNear(handle, gx, gy));
      elementCache.add(handle, near);
      refreshHover();
    }
  } catch (err) {
    reportError('capture-elements', err);
  }
}

/** 缓存变了：按鼠标现在的位置重挑预选框 */
function refreshHover() {
  const { cursor } = get();
  if (cursor && picking()) set({ hover: pickAt(cursor) });
}

/** 检测态里滚轮：在鼠标下面的元素层级之间切换（往上滚 = 外面一层，往下滚 = 里面一层） */
function stepElementLevel(dir: 1 | -1) {
  const { cursor, session } = get();
  if (!cursor || !session?.settings.detectChildWindows) return;
  const hit = windowsLocal.find((w) => contains(w.rect, cursor));
  if (!hit) return;
  // 比窗口小的那些元素，再加上窗口本身（最外面一层）
  const levels = elementCandidates(hit, cursor).length + 1;
  const next = Math.max(0, Math.min(levels - 1, elementLevel + dir));
  if (next === elementLevel) return;
  elementLevel = next;
  set({ hover: pickAt(cursor) });
}

/** 命中判定：按 Z 序从上到下取第一个包含鼠标的窗口；再细分到鼠标下面的界面元素 / 子控件。
 *  `query`：鼠标真的动了（不是别的原因重算），可以去问新的界面元素 */
function detect(p: Point, query = false): Rect {
  const s = get().session;
  const screen = screenRect();
  if (!s?.settings.detectWindows) return screen;
  const hit = windowsLocal.find((w) => contains(w.rect, p));
  if (!hit) return screen;
  // 界面元素（macOS 的辅助功能、Windows 的 UI Automation）；Windows 上问不到元素的窗口（没有 UI Automation 的
  // 老程序）退回按子窗口框
  const cands = s.settings.detectChildWindows ? elementCandidates(hit, p) : [];
  if (s.settings.detectChildWindows && query) scheduleElements(hit, p);
  if (s.settings.detectChildWindows && (isMac || cands.length > 0)) {
    // 换到另一个元素上了：层级回到最里面
    const inner = cands[0] ? rectKey(cands[0]) : '';
    if (inner !== elementInner) {
      elementInner = inner;
      elementLevel = 0;
    }
    const pick = cands[Math.min(elementLevel, cands.length)] ?? hit.rect;
    const prev = get().hover;
    // 吸到整张表的不算：那是鼠标挪到表格边上 / 外面特意要的
    if (elementLevel === 0 && prev && rectKey(pick) !== magnetKey && area(pick) > area(prev) * 2.5 && contains(hit.rect, { x: prev.x, y: prev.y })) {
      // 正在问新位置、本地只找得到比刚才大得多的框（多半是整张表、整页）：先停在刚才的框上，别闪一下外框
      if (performance.now() < elementHoldUntil) return prev;
      // 刚出了一个小框、还贴着它的边（格子之间的缝、表头和第一行之间那几像素）：也先不跳到大框
      const gap = Math.max(prev.x - p.x, p.x - (prev.x + prev.width), prev.y - p.y, p.y - (prev.y + prev.height), 0);
      if (gap <= 8 * (s.monitor.scaleFactor || 1)) return prev;
    }
    return pick;
  }
  if (s.settings.detectChildWindows) {
    const children = childCache.get(hit.handle);
    if (children) {
      const best = children.filter((c) => contains(c, p) && area(c) >= 400 && area(c) < area(hit.rect)).sort((a, b) => area(a) - area(b))[0];
      if (best) return best;
    } else {
      scheduleChildren(hit.handle);
    }
  }
  return hit.rect;
}

// ───────────────────────── 会话生命周期 ─────────────────────────

async function startSession() {
  let info;
  try {
    info = await capture.sessionInfo(MONITOR_ID);
  } catch (err) {
    reportError('capture-overlay', err);
    return;
  }
  if (!info) return;
  if (get().session?.sessionId === info.sessionId) return;
  // 录制中又开了一次截图：录制的会话记下来，截完（gif-state 回来时）放回去
  const phase0 = get().phase;
  if (phase0 === 'gif' || phase0 === 'gif-other') recordingSession = get().session;
  const oldGlass = get().glass;
  if (oldGlass) URL.revokeObjectURL(oldGlass);

  cancelRedact(true);
  engine.reset();
  // 水印每次截图都从关着开始（工具的其他选项照旧记着）
  const opts = get().options;
  if (opts.watermark.enabled) set({ options: { ...opts, watermark: { ...opts.watermark, enabled: false } } });
  pixels = null;
  bitmap?.close();
  bitmap = null;
  engine.scale = info.monitor.scaleFactor;
  engine.setBackdrop({ pixels: null, bitmap: null });
  childCache.clear();
  elementCache.clear();
  elementLevel = 0;
  elementInner = '';
  elementAsked = null;
  elementSeq++;
  activeElsewhere = null;
  press = null;
  drag = null;
  frameLines = null;
  overUi = false;
  const origin = info.monitor.bounds;
  const screen = { x: 0, y: 0, width: origin.width, height: origin.height };
  const toLocal = (r: { x: number; y: number; width: number; height: number }) =>
    intersect({ x: r.x - origin.x, y: r.y - origin.y, width: r.width, height: r.height }, screen);
  windowsLocal = info.windows
    .map((w) => ({ handle: w.handle, rect: toLocal(w.bounds) }))
    .filter((w): w is { handle: number; rect: Rect } => w.rect !== null);
  // 子控件用 Rust 在遮罩出现前拍的快照：浏览器被遮住后会把网页内容区藏起来，事后再查就查不到了
  if (info.settings.detectChildWindows) {
    for (const w of info.windows) {
      childCache.set(
        w.handle,
        w.children.map(toLocal).filter((r): r is Rect => r !== null),
      );
    }
  }
  lines = snapLines(
    windowsLocal.map((w) => w.rect),
    screen,
  );

  const cursor = info.cursor ? { x: info.cursor[0], y: info.cursor[1] } : null;
  // 先把状态同步提交到 DOM，再通知 Rust 上屏 —— 否则可能先亮一帧上次会话的残留画面
  flushSync(() => {
    set({
      ...initialOverlay(),
      session: info,
      phase: 'detect',
      cursor,
      colorFormat: info.settings.colorFormat,
    });
  });
  if (cursor) set({ hover: hoverAt(cursor, true) });

  try {
    await capture.overlayReady(info.sessionId, MONITOR_ID);
  } catch (err) {
    reportError('capture-overlay', err);
    // 会话在 Rust 侧，前端失败不收回的话之后每次热键都会被"已在截图中"挡掉
    void capture.cancel(info.sessionId);
    return;
  }
  void loadPixels(info.sessionId, info.imageUrlId);
  if (info.settings.autoScanCodes !== false && info.intent !== 'longshot') void autoScanCodes(info.sessionId);
}

/** 截图一开始就在后台把整屏的二维码 / 条码找出来（遮罩已经上屏，不耽误出图） */
async function autoScanCodes(sessionId: number) {
  try {
    const found = await capture.scanCodes(sessionId, MONITOR_ID, screenRect());
    if (get().session?.sessionId === sessionId && found.length) set({ autoCodes: found });
  } catch (err) {
    reportError('capture-auto-codes', err);
  }
}

/** 原始像素异步流入（放大镜/取色/马赛克用）。失败只降级不中断：画面已经在屏上了。 */
async function loadPixels(sessionId: number, imageId: string) {
  try {
    const res = await fetch(shotUrl(imageId));
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const buf = await res.arrayBuffer();
    if (get().session?.sessionId !== sessionId) return;
    pixels = bmpSource(buf);
    engine.setBackdrop({ pixels, bitmap: null });
    set({ pixelsReady: !!pixels });
    const bmp = await createImageBitmap(new Blob([buf], { type: 'image/bmp' }), { colorSpaceConversion: 'none', premultiplyAlpha: 'none' });
    if (get().session?.sessionId !== sessionId) {
      bmp.close();
      return;
    }
    bitmap = bmp;
    engine.setBackdrop({ pixels, bitmap });
    set({ bitmapReady: true });
    if (get().session?.settings.toolbarStyle === 'frosted') {
      const url = await glassOf(bmp, scale());
      if (get().session?.sessionId === sessionId) set({ glass: url });
      else URL.revokeObjectURL(url);
    }
  } catch (err) {
    reportError('capture-overlay-pixels', err);
  }
}

function endSession() {
  resetRegions();
  // 倒数到一半会话被收掉（截图热键、托盘菜单）：别接着数，数完会去录下一次的会话
  window.clearInterval(countdownTimer);
  // 还在识字找敏感信息：结果不要了（截图都结束了）
  cancelRedact(true);
  pendingMove = null;
  if (moveFrame) cancelAnimationFrame(moveFrame);
  moveFrame = 0;
  pixels = null;
  bitmap?.close();
  bitmap = null;
  // 录制中开的截图结束、要换回录制界面：这次的磨砂底图留给录制的工具条
  const glass = get().glass;
  const keepGlass = recordingSession ? glass : null;
  if (glass && !keepGlass) URL.revokeObjectURL(glass);
  engine.reset();
  window.clearTimeout(childTimer);
  window.clearTimeout(elementTimer);
  elementCache.clear();
  set({ ...initialOverlay(), glass: keepGlass });
}

function cancel() {
  const s = get().session;
  if (s) void capture.cancel(s.sessionId);
}

/** `shape`：自由选区的轮廓。不传 = 普通矩形选区（输入宽高、套比例、Ctrl+A 之类都会变回矩形） */
function setSelection(sel: Rect | null, phase = get().phase, shape: Point[] | null = null) {
  const st = get();
  // 拼图：改的是正在调的那个框，写回列表里
  const multi = st.multi && sel ? withActive(st.multi, sel, shape) : null;
  // 选区一动，二维码的框和结果就对不上了，收起来
  // 识别表格 / 公式的卡片也一样（正在识别的，结果回来时发现对不上就丢掉，扫光也得一起收，不然一直停在原处）
  set({
    selection: sel,
    phase,
    shape,
    multi,
    ...(st.codes || st.structured ? { codes: null, structured: null, trLoading: st.translating ? st.trLoading : null } : null),
  });
  syncClip();
}

/** 标注裁到选区里；拼图时裁到每一块里，画到它们之间空处的不会留下。自由画的轮廓也告诉引擎：打码不看圈外面是什么颜色 */
function syncClip() {
  const { multi, selection, shape } = get();
  if (multi) engine.setClip(unionOf(multi.frames), multi.frames);
  else engine.setClip(selection, selection && shape ? [{ rect: selection, shape }] : null);
}

/** 在选区里（拼图时：在任何一个框里） */
function inSelection(p: Point): boolean {
  const { multi, selection } = get();
  return multi ? inFrames(multi, p) : !!selection && contains(selection, p);
}

// ───────────────────────── 多选框拼图 ─────────────────────────
//
// 点工具条上的「拼图」（B）进来，现在的选区就是第一个框；在空处接着拖、或者单击一个窗口，就再加一个。
// `selection` / `shape` 一直是正在调的那个框，所以拖动、改大小、方向键、尺寸面板都照旧（见 multiFrames.ts）。

/** 这么久之内连着按方向键、连着改尺寸面板，只记一步撤销（毫秒） */
const NUDGE_MERGE_MS = 800;
let lastNudge = { key: '', at: -Infinity };

/** 动框之前调一次：记下现在的样子。`merge`：连着做的同一种小改动并成一步 */
function recordPick(merge = '') {
  const { multi, selection, shape, pickHistory } = get();
  const now = performance.now();
  const again = !!merge && lastNudge.key === merge && now - lastNudge.at < NUDGE_MERGE_MS && pickHistory[pickHistory.length - 1]?.marks === engine.depth;
  lastNudge = { key: merge, at: now };
  if (!again) set({ pickHistory: pushStep(pickHistory, { multi, selection, shape, marks: engine.depth }) });
}

/** 换框（加、删、换着调、撤销）之后，跟着哪个框走的东西一起换 */
const FRAME_SWITCHED = { ratio: null, sizePanel: false, codes: null, hover: null } as const;

/** 列表换了：正在调的那个就是选区 */
function showFrames(multi: MultiFrames) {
  const f = activeFrame(multi);
  set({ ...FRAME_SWITCHED, multi, selection: f.rect, shape: f.shape });
  syncClip();
}

function enterCollage() {
  const st = get();
  if (st.multi || !st.selection || st.phase !== 'editing' || st.recordPrep || st.busy || st.session?.intent === 'longshot') return;
  if (engine.text) engine.commitText();
  engine.select(null);
  // 译文、原位的表格是盖在单个选区上的，拼图时没有它们的位置（译文去掉也算一步撤销）
  engine.removeGroup(TRANSLATION_GROUP);
  recordPick();
  strayTold = false;
  set({
    ...FRAME_SWITCHED,
    multi: startMulti(st.selection, st.shape),
    tool: null,
    toolbarGroup: null,
    structured: null,
    structureHint: null,
    trLoading: null,
    showOriginal: false,
    compare: false,
    moveLabels: false,
    translatedBlocks: [],
    cursorStyle: 'default',
  });
  syncClip();
}

/** 退出拼图：只留正在调的那个框，别的框 ⌘Z 能拿回来 */
function leaveCollage() {
  if (!get().multi) return;
  if (engine.text) engine.commitText();
  engine.select(null);
  recordPick();
  set({ ...FRAME_SWITCHED, multi: null, toolbarGroup: null });
  syncClip();
}

function toggleCollage() {
  if (get().multi) leaveCollage();
  else enterCollage();
}

/** 加一个框。满了就提示，返回加没加上 */
function pickFrame(rect: Rect, shape: Point[] | null = null): boolean {
  const { multi } = get();
  if (!multi) return false;
  if (multi.frames.length >= MAX_FRAMES) {
    notify.info(i18n.t('capture.multi.tooMany', { count: MAX_FRAMES }));
    return false;
  }
  recordPick();
  showFrames(addFrame(multi, rect, shape));
  return true;
}

/** 去掉正在调的框。只剩这一个时等于取消选区重新来；画过标注就不动，取消了找不回来 */
function dropFrame() {
  const { multi } = get();
  if (!multi) return;
  const left = removeFrame(multi, multi.active);
  if (left) {
    recordPick();
    showFrames(left);
  } else if (!engine.annotations.length) clearSelection();
}

/** 退回上一步框的样子 */
function undoPick() {
  const { pickHistory } = get();
  const step = pickHistory[pickHistory.length - 1];
  if (!step) return;
  lastNudge = { key: '', at: -Infinity };
  set({ ...FRAME_SWITCHED, structured: null, phase: 'editing', multi: step.multi, selection: step.selection, shape: step.shape, pickHistory: pickHistory.slice(0, -1) });
  syncClip();
}

/** 撤销（⌘Z、工具条）：框和标注谁改得晚就先退谁 */
function undo() {
  if (undoesFrames(get().pickHistory, engine.depth, engine.canUndo)) undoPick();
  else engine.undo();
}

/** 长截图、录制、表格、公式要的是一整块矩形，拼图时做不了：说一声，不然按了快捷键没反应 */
function refuseInCollage(): boolean {
  if (!get().multi) return false;
  notify.info(i18n.t('capture.multi.refused'));
  return true;
}

/** 拼图时拿着画图工具在空处拖：多半是想再框一块，可是工具还在手里，什么也不会发生。松手时说一句，一次拼图只说一次 */
function dropToolHint() {
  const from = strayPress;
  strayPress = null;
  const { multi, tool, cursor } = get();
  if (!from || strayTold || !multi || !tool || !cursor || Math.hypot(cursor.x - from.x, cursor.y - from.y) / scale() < DRAG_THRESHOLD_CSS) return;
  strayTold = true;
  notify.info(i18n.t('capture.multi.dropTool'));
}

/** 正在画新框时按 Esc：这一下不算，回到画之前 */
function cancelNewFrame() {
  press = null;
  frameLines = null;
  if (get().phase === 'selecting') undoPick();
  else set({ phase: 'editing' });
}

/** 拖框拖到一半按 Esc：放回原处 */
function cancelFrameDrag() {
  const moved = drag?.started;
  drag = null;
  frameLines = null;
  set({ frameDragging: false });
  if (moved) undoPick();
}

/** 开始拖一个框、画一个框：边除了吸窗口，也吸别的框（`skip` = 正在拖的那个，不吸自己） */
function snapToFrames(skip: number | null) {
  const { multi } = get();
  const others = multi?.frames.filter((f) => f.id !== skip).map((f) => f.rect) ?? [];
  frameLines = { all: snapLines([...windowsLocal.map((w) => w.rect), ...others], screenRect()), frames: snapLines(others, screenRect()) };
}

/** 拼图条上改的和设置里是同一份；会话里那份是开始截图时的，只在设置还没读到时用 */
const collageLook = (): CollageSettings | undefined => useSettingsStore.getState().settings?.capture.collage ?? get().session?.settings.collage;

const isTextIntent = (intent: CaptureIntent | undefined) => intent === 'ocr' || intent === 'translate';

function enterEditing(sel: Rect, shape: Point[] | null = null) {
  setSelection(sel, 'editing', shape);
  const s = get().session;
  if (!s) return;
  void broadcast('capture-active-monitor', { sessionId: s.sessionId, monitorId: MONITOR_ID });
  // 截图识字：框好就直接出结果（设置里可关，关了就和普通截图一样先进编辑态）；
  // 截图翻译：就在选区里原位显示译文
  if (s.intent === 'translate' && s.settings.ocrInstant) void translateInPlace();
  else if (s.intent === 'ocr' && s.settings.ocrInstant) void finish('ocr');
}

function clearSelection() {
  cancelRedact(true);
  engine.reset();
  set({ selection: null, shape: null, multi: null, pickHistory: [], phase: 'detect', tool: null, hover: get().cursor ? hoverAt(get().cursor!) : null });
  const s = get().session;
  if (s) void broadcast('capture-active-monitor', { sessionId: s.sessionId, monitorId: null });
}

async function finish(action: FinishAction | 'cancel'): Promise<boolean> {
  const { session, selection, shape, busy, multi } = get();
  if (!session) return false;
  // 取消排在"忙"前面：正在出结果（识字、导出卡住）时点工具条的取消也得能退出
  if (action === 'cancel') {
    cancel();
    return true;
  }
  if (busy || blockDuringRedact()) return false;
  if (!selection) return false;
  if ((action === 'longshot' || action === 'record') && refuseInCollage()) return false;
  if (engine.text) engine.commitText();
  // 只有一个框就是普通截图
  const frames = multi && multi.frames.length > 1 ? multi.frames : null;
  // 拼图的外接矩形不是用户框出来的，不当成"上一次选区"
  if (!frames) rememberSelection(MONITOR_ID, selection);
  set({ busy: true, sizePanel: false });
  try {
    // 标注按现在的框裁一遍再导出：打码块要盖满每一块里该盖的地方
    syncClip();
    const layer = await engine.exportLayer();
    if (get().session?.sessionId !== session.sessionId) return false;
    await capture.finish(
      {
        sessionId: session.sessionId,
        monitorId: MONITOR_ID,
        rect: frames ? unionOf(frames) : selection,
        action,
        annotationAt: layer?.at ?? null,
        shape: frames ? null : (shape?.map((q): [number, number] => [q.x, q.y]) ?? null),
        ...(frames && {
          frames: frames.map((f) => ({ rect: f.rect, shape: f.shape ? thinOutline(f.shape).map((q): [number, number] => [q.x, q.y]) : null })),
          collage: collageLook(),
        }),
        camera: action === 'record' ? cameraForRecord(get().cameraState, get().cameraAsked, useSettingsStore.getState().settings?.record.camera) : undefined,
      },
      layer?.png ?? new Uint8Array(),
    );
    return true;
  } catch (err) {
    // 等剪贴板写入时用户可能已取消或重开，不要把旧会话的报错或忙碌状态带过去。
    if (action === 'copy' && get().session?.sessionId !== session.sessionId) return false;
    notify.error(err);
    reportError('capture-finish', err);
    return false;
  } finally {
    if (get().session?.sessionId === session.sessionId) set({ busy: false });
  }
}

function onAction(id: ActionId) {
  const s = get().session;
  if (!s) return;
  if (id === 'done') {
    const multi = get().multi;
    void finish(doneAction(s.intent, multi?.frames.length ?? 1));
  }
  else if (id === 'translate') void translateInPlace();
  else if (id === 'qr') void scanCodes();
  else if (id === 'table' || id === 'formula') void recognizeStructure(id);
  else if (id === 'undo') undo();
  else if (id === 'collage') toggleCollage();
  else if (id === 'record') enterRecordPrep();
  else void finish(id === 'cancel' ? 'cancel' : id === 'save' ? 'save' : id);
}

/** 已在导出或用原图识别时，也不能反过来启动打码。 */
const imageInUse = (s: ReturnType<typeof get>) => s.busy || s.translating || s.scanning || s.structured?.status === 'running';

/**
 * 自动打码（「马赛克」的二级菜单里）：识选区里的字，手机号、邮箱、身份证号这些原地盖上打码块（和框选的是同一种标注，
 * 能单独删、拖、改，整批算一步撤销）。正在识的时候再点一下取消
 */
async function autoRedact(kinds: readonly string[], chat?: () => Promise<ChatLayout>) {
  const { session, selection, multi } = get();
  if (!session || !selection || imageInUse(get())) return;
  const sel = multi ? unionOf(multi.frames) : { ...selection };
  // 拼图时一块一块识，挨着的几块一起识（见 readAreas）；字不在任何一个框里的不要，盖了也看不见
  const frames = multi?.frames.map((f) => f.rect);
  const areas = multi ? readAreas(multi.frames, 8 * scale()) : [sel];
  const added = await runRedact({
    engine,
    chat,
    fetch: async (current) => {
      const found = [];
      // 识字引擎只有一个，同时发过去也是排队
      for (const r of areas) {
        if (!current()) break;
        found.push(...(await redactIpc.captureBlocks(session.sessionId, MONITOR_ID, r)));
      }
      return frames ? found.filter((b) => frames.some((f) => intersect(f, b))) : found;
    },
    kinds,
    clip: sel,
    scale: scale(),
    mosaic: () => get().options.mosaic,
    stillValid: () => get().session?.sessionId === session.sessionId && get().selection === selection && get().multi === multi,
  });
  // 切回框选：涂抹时点不中已有的打码块，框选时每一块都能直接点选、拖、删
  const o = get().options;
  if (added && get().session?.sessionId === session.sessionId) set({ options: { ...o, mosaic: { ...o.mosaic, shape: 'rect' } } });
}

/** 点了「录制」：先进录制准备（工具条换成录制的、下面一条录制栏），点开始才录 */
function enterRecordPrep() {
  if (refuseInCollage() || blockDuringRedact()) return;
  if (engine.text) engine.commitText();
  engine.select(null);
  // 译文是照着冻结的画面盖上去的，录制时底下是活的：留着会一直浮在上面、还会录进去，录制的工具条上又没有地方去掉它。
  engine.removeGroup(TRANSLATION_GROUP);
  set({ trLoading: null, showOriginal: false, compare: false, moveLabels: false, translatedBlocks: [] });
  set({ recordPrep: true, recordQuiet: true, tool: null, toolbarGroup: null, codes: null, structured: null, sizePanel: false, recordPanel: null });
  // 截图框变成录制框：不压暗、露出真实桌面，除了录制的控制条这些以外鼠标都穿过去（底下的程序照常用）
  const s = get().session;
  if (s) void gif.prep(s.sessionId, MONITOR_ID, true).catch((err) => reportError('record-prep', err));
}

let countdownTimer: number | undefined;

/** 倒数时再点一下开始 / 按 Esc：不录了，录制框还在 */
function cancelCountdown() {
  window.clearInterval(countdownTimer);
  set({ countdown: null, recordSwitchedAt: performance.now() });
}

/** 关掉录制框（不退回截图）。同时告诉后端要关了：万一会话对不上、没关成，它一秒后自己收 */
function exitRecordPrep() {
  void gif.prepClosing().catch(() => {});
  cancel();
}

/** 录制准备里开着的弹层（录制栏的、选区尺寸的）：有就收起来，返回收了没有 */
function closePrepPanels(): boolean {
  const { recordPanel, sizePanel } = get();
  if (!recordPanel && !sizePanel) return false;
  set({ recordPanel: null, sizePanel: false });
  return true;
}

/** 录制准备里的 Esc：先收起弹层，再停掉倒数，再放下画图工具，再按一次整个关掉（不退回截图） */
function escapeRecordPrep() {
  if (closePrepPanels()) return;
  const st = get();
  if (st.countdown != null) cancelCountdown();
  else if (st.tool) set({ tool: null });
  else exitRecordPrep();
}

/** 页面自己最近一次收到 Esc 按键的时刻 */
let escKeyAt = -Infinity;
/** 归下拉列表收的那一下 Esc：列表一收就从页面上拿掉了，这个按键还会接着传到 `onKeyDown`，那边别再退一层 */
let menuEscape: KeyboardEvent | null = null;

/**
 * 录制准备里的 Esc，在捕获阶段先看一眼。录制栏的弹层会拦下自己里面的按键（输入框里打字不能当成快捷键），
 * 焦点落在弹层的开关、单选、数字框上时，下面的 `onKeyDown` 收不到 Esc，按多少次都没反应（选区尺寸的面板也一样）。
 * 下拉列表开着时留给它自己收
 */
function onPrepEscape(e: KeyboardEvent) {
  if (e.key !== 'Escape' || e.isComposing) return;
  escKeyAt = performance.now();
  const st = get();
  if (!st.recordPrep) {
    // 拼图条的取色面板开着：这一下 Esc 归它，面板收了就完了，别接着把拼图也退了
    if (st.multi && document.querySelector('.cn-color')) menuEscape = e;
    return;
  }
  // 按住不放：只算第一下，不然一层接一层地退，录制框跟着没了
  if (!e.repeat) {
    if (document.querySelector('.cn-select-menu')) {
      menuEscape = e;
      return;
    }
    if (!closePrepPanels()) return;
  }
  e.preventDefault();
  e.stopPropagation();
}

/**
 * 后端转来的 Esc（全局监听看到的）：焦点在别的程序上时页面收不到按键，靠它退。遮罩就在前台、页面自己
 * 收得到的，由按键那边处理，这里只回一声 —— 不然一下退两层。
 * 不在录制准备就不回：页面重新加载过、不认识这次准备了，回了的话后端以为有人处理，录制框再也收不掉
 */
function onForwardedEsc(seq: number, foreground: boolean) {
  if (!get().recordPrep) return;
  void gif.escAck(seq).catch(() => {});
  if ((foreground && document.hasFocus()) || performance.now() - escKeyAt < 300) return;
  escapeRecordPrep();
}

/**
 * 后端转来的开始录制快捷键：焦点在哪个程序上都能按，页面自己收不到这个键。和点开始按钮一样：开着的弹层收起来，
 * 没在倒数就开始，正在倒数就取消（停止不经过这里，后端直接停）。
 * 不在录制准备就不回，理由同上：后端等不到回应才会收掉录制框、告诉用户，不然按了没反应也没提示
 */
function onForwardedStart(seq: number) {
  const what = recordKey(get());
  if (what === 'nothing') return;
  void gif.startAck(seq).catch(() => {});
  closePrepPanels();
  if (what === 'cancelCountdown') cancelCountdown();
  else if (what === 'start') startRecording();
}

/** 开始录：设置里有倒数就先倒数（选区正中一个大数字），再开始 */
function startRecording() {
  const st = get();
  // recordGo：已经点过、正在开始（连点两下、点完又按回车）。再来一次会报"已经在录了"，
  // 失败的那次把准备时的提示、摄像头框又放出来，正好录进开头几帧
  if (!st.session || !st.recordPrep || st.recordGo || st.countdown != null) return;
  const sessionId = st.session.sessionId;
  const waitForSettings = recordWrites.beforeStart();
  const isStarting = () => get().session?.sessionId === sessionId && get().recordPrep && get().recordGo;
  const begin = async () => {
    const saved = await waitForSettings();
    // 写入时可能已取消或换了一次截图。写失败也不能拿旧的声音、时长等设置开始录。
    if (!isStarting()) return;
    const ok = saved && await finish('record');
    if (!ok && isStarting()) set({ recordGo: false });
  };
  const settings = useSettingsStore.getState().settings;
  // 播放时间用的字形先给 Rust（它画进动图时用）
  if (settings?.record.progress === 'time') sendGlyphs();
  const go = () => {
    window.clearInterval(countdownTimer);
    // 选区里准备时才有的东西（格式提示、效果预览、摄像头的位置框）先撤掉、画到屏上，再开始录：一帧也别录进去
    flushSync(() => set({ countdown: null, recordPanel: null, recordGo: true }));
    requestAnimationFrame(() => requestAnimationFrame(() => void begin()));
  };
  const n = settings?.record.countdown ?? 0;
  if (n <= 0) return go();
  set({ countdown: n, recordPanel: null, recordSwitchedAt: performance.now() });
  countdownTimer = window.setInterval(() => {
    const left = (get().countdown ?? 1) - 1;
    if (left <= 0) go();
    else set({ countdown: left });
  }, 1000);
}

/** 把现在的标注存成模板（模板工具里的"存当前标注"） */
function saveCurrentTemplate(): boolean {
  const t = saveTemplate(engine.annotations, engine.scale);
  if (!t) {
    notify.info(i18n.t('tools.templateNothing'));
    return false;
  }
  set({ options: { ...get().options, template: { selected: t.id } } });
  notify.success(i18n.t('tools.templateSaved'));
  return true;
}

/** 识别选区里的二维码 / 条码，结果显示在选区旁边的卡片里 */
async function scanCodes() {
  const { session, selection, scanning, multi } = get();
  if (!session || !selection || scanning || blockDuringRedact()) return;
  const area = multi ? unionOf(multi.frames) : selection;
  set({ scanning: true, codes: null });
  try {
    const found = await capture.scanCodes(session.sessionId, MONITOR_ID, area);
    if (get().session?.sessionId !== session.sessionId) return;
    // 扫的是没打码的原图：盖住的码不列出来。拼图扫的是外接矩形，只要框里的
    const masks = engine.maskedAreas(area);
    const codes = found.filter((c) => {
      const middle = { x: c.x + c.width / 2, y: c.y + c.height / 2 };
      return (!multi || inFrames(multi, middle)) && !masks.some((m) => contains(m, middle));
    });
    if (!codes.length) notify.info(i18n.t('capture.noCode'));
    else set({ codes });
  } catch (err) {
    notify.error(err);
  } finally {
    set({ scanning: false });
  }
}

/**
 * 选区识别成表格 / 公式，原位盖在选区上（像截图翻译）：表格默认本地识别（几百毫秒、不联网），本地没认出表格时
 * 自动换 AI 再认；公式只有 AI。认的时候选区上扫一道光（和截图翻译同一套），不弹卡片。
 * 选区里有好几样东西（几张表、表和公式）时分开认：表格只认是表的那几块，每块各自原位盖上；
 * 公式先找出像公式的几块，每块分别交给 AI（同时问，只看那一块，不会被表格带偏）。
 * 原位的表格再点「AI 重新识别」：每张表各认各的，认出的行列对得上就只换字，样式和位置不变；对不上就按原来的范围画一张表。
 * 认不出、出错只弹一条提示，选区和别的标注都不动。
 */
async function recognizeStructure(kind: 'table' | 'formula', wanted?: 'local' | 'ai') {
  const { session, selection, structured } = get();
  if (!session || !selection || structured?.status === 'running' || refuseInCollage() || blockDuringRedact()) return;
  if (engine.text) engine.commitText();
  // 和原位翻译盖在同一块地方：先把译文去掉
  if (engine.hasGroup(TRANSLATION_GROUP)) {
    engine.removeGroup(TRANSLATION_GROUP);
    set({ showOriginal: false, compare: false, moveLabels: false, translatedBlocks: [] });
  }
  // 表格默认本地识别；公式下载了本地模型也先本地认（没下载的 Rust 那边直接交给 AI）
  const how = wanted ?? 'local';
  // 原位的结果上再用 AI 认：结果留着（半透明），认完替换
  const prev = structured?.kind === kind && structured.status === 'done' ? structured : undefined;
  set({
    structured: { kind, engine: how, status: 'running', tables: prev?.tables, formulas: prev?.formulas },
    codes: null,
    sizePanel: false,
    toolbarGroup: null,
    trLoading: { rect: selection, lines: [], done: false },
  });
  const stale = () => get().session?.sessionId !== session.sessionId || get().structured?.kind !== kind || get().selection !== selection;
  const settle = (next: CaptureStructured | null) => {
    if (stale()) return;
    const loading = get().trLoading;
    set({ structured: next, trLoading: loading ? { ...loading, done: true } : null });
  };
  const message = (err: unknown) => (err instanceof Error ? err.message : String(err));
  /** 认失败了：结果收掉（或留着原来的），弹一条提示。先看是不是已经过时（收掉之后就判断不了了） */
  const fail = (err: unknown, keep: CaptureStructured | null) => {
    if (stale()) return;
    settle(keep);
    notify.error(err);
  };
  /** 选区图里的一块 → 屏幕上的范围 */
  const abs = (r: RegionRect): Rect => ({ x: selection.x + r.x, y: selection.y + r.y, width: r.width, height: r.height });
  const whole: RegionRect = { x: 0, y: 0, width: selection.width, height: selection.height };
  // 打过码的地方先抹掉再认：认出来的字会摆在上面、能复制，用 AI 认时图还会发出去
  const masks = engine.maskedAreas(selection);
  /** AI 认一张表（只看这张表的范围），套回原位（对得上就只换字，对不上就按原来的范围画一张） */
  const aiTable = async (area: RegionRect, base?: CaptureTable, colors?: { background: string; color: string }) => {
    const html = await capture.structure(session.sessionId, MONITOR_ID, abs(area), 'table', 'ai', masks);
    const table = (base && mergeAiTable(base, html)) ?? aiTableLayout(html, area, colors, base);
    if (!table) throw new Error(i18n.t('capture.structured.notFound'));
    return table;
  };
  /** 本地一张表都没认出（或还没有原位的表）：整个选区交给 AI */
  const aiWhole = async () => {
    const style = await capture.regionStyle(session.sessionId, MONITOR_ID, selection, masks);
    const table = await aiTable(whole, undefined, style);
    return { tables: [table], source: style.source };
  };
  try {
    if (kind === 'table' && how === 'local') {
      let found: CaptureTables;
      try {
        found = await capture.table(session.sessionId, MONITOR_ID, selection, masks);
      } catch (local) {
        if (stale()) return;
        // 本地没认出（没有格子线、字太乱）：换 AI 认，光接着扫
        try {
          settle({ kind, engine: 'ai', status: 'done', tables: await aiWhole() });
        } catch (ai) {
          // AI 也说图里没有表格：就说没认出表格；AI 出错了（超时、没配好）才把原因带上
          const said = message(ai);
          const none = !said || said === message(local) || /没有认出表格|no table/i.test(said);
          fail(new Error(none ? i18n.t('capture.structured.notFound') : i18n.t('capture.structured.bothFailed', { message: said })), null);
        }
        return;
      }
      settle({ kind, engine: how, status: 'done', tables: found });
    } else if (kind === 'table') {
      const base = prev?.tables;
      if (!base) {
        settle({ kind, engine: how, status: 'done', tables: await aiWhole() });
        return;
      }
      // 每张表各认各的；认不出的那张留着原来的，全都认不出才报错
      const results = await Promise.allSettled(base.tables.map((t) => aiTable(t.rect, t)));
      const failed = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
      if (failed && results.every((r) => r.status === 'rejected')) throw failed.reason;
      const tables = results.map((r, i) => (r.status === 'fulfilled' ? r.value : base.tables[i]!));
      settle({ kind, engine: how, status: 'done', tables: { tables, source: base.source } });
    } else {
      // 公式：先找出像公式的几块（再认时沿用上次的几块），每块分别交给 AI
      const found = prev?.formulas
        ? { regions: prev.formulas.items, source: prev.formulas.source }
        : await capture.formulaRegions(session.sessionId, MONITOR_ID, selection, masks);
      const results = await Promise.allSettled(found.regions.map((r) => capture.structure(session.sessionId, MONITOR_ID, abs(r.rect), 'formula', how, masks)));
      const items = found.regions.flatMap((r, i) => {
        const res = results[i]!;
        return res.status === 'fulfilled' && res.value.trim() ? [{ rect: r.rect, background: r.background, color: r.color, text: res.value }] : [];
      });
      if (!items.length) {
        const failed = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
        throw failed ? failed.reason : new Error(i18n.t('capture.structured.formulaNotFound'));
      }
      settle({ kind, engine: how, status: 'done', formulas: { items, source: found.source } });
    }
  } catch (err) {
    // 重新认失败：留着原来的结果
    fail(err, prev ?? null);
  }
}

/** 识别结果原位盖在选区上；正在认、还没有结果时只扫光（加载层），不显示别的 */
function StructuredResultLayer({ state, selection, s, viewport }: { state: CaptureStructured; selection: Rect; s: number; viewport: { width: number; height: number } }) {
  const close = () => set({ structured: null });
  const busy = state.status === 'running';
  if (state.kind === 'table' && state.tables) {
    return (
      <TablesInPlace
        data={state.tables}
        selection={selection}
        s={s}
        viewport={viewport}
        busy={busy}
        onAi={() => void recognizeStructure('table', 'ai')}
        onClose={close}
        onDone={cancel}
      />
    );
  }
  if (state.kind === 'formula' && state.formulas) {
    return (
      <FormulasInPlace
        data={state.formulas}
        selection={selection}
        s={s}
        viewport={viewport}
        busy={busy}
        onAi={() => void recognizeStructure('formula', 'ai')}
        onClose={close}
        onDone={cancel}
      />
    );
  }
  return null;
}

/** 译文从上往下依次显现：选区顶上的一行马上开始，最底下的一行晚这么多毫秒 */
const REVEAL_SPREAD = 360;
const revealDelay = (y: number, sel: Rect) => Math.round(Math.min(1, Math.max(0, (y - sel.y) / Math.max(1, sel.height))) * REVEAL_SPREAD);

/** 截图原位翻译：识别选区里的字、翻译，在原位置铺底色写上译文（变成可撤销、可导出的标注）。
 *  等待时：先整块选区上一道光扫过；识别完，要翻的每一行换成和原图同色的占位条，光从条上扫过；
 *  翻完：占位条从上往下化开，译文一行行由虚到实浮上来（TranslateLoading + engine.revealGroup）。 */
async function translateInPlace() {
  const { session, selection, translating, multi } = get();
  if (!session || !selection || translating || blockDuringRedact()) return;
  // 拼图没有"原来的位置"可以盖：拼好的整张拿去识字窗口里翻（打过码的地方已经盖在图上了）
  if (multi) return void (await finish('translate'));
  if (engine.text) engine.commitText();
  // 和原位的表格 / 公式盖在同一块地方：先去掉
  set({ translating: true, structured: null, trLoading: { rect: selection, lines: [], done: false } });
  // 等译文的时候截图结束了、进了拼图、点了录制：都不要了
  const moot = () => {
    const now = get();
    return now.session?.sessionId !== session.sessionId || !!now.multi || now.recordPrep || now.phase !== 'editing';
  };
  try {
    const wanted = useSettingsStore.getState().settings?.translate.regionProvider;
    // 打过码的地方不识、不送去翻译：不然号码会跟着译文重新写出来，位置一变，盖在上面的码也遮不住
    const request = { sessionId: session.sessionId, monitorId: MONITOR_ID, rect: selection, masks: engine.maskedAreas(selection) };
    const r = await capture.translateRegion(request, (rows) => {
      if (moot() || !get().translating) return;
      const lines = rows.map(([x, y, width, height]): LoadingLine => {
        const c = pixels ? lineColors(pixels, { x, y, width, height }) : null;
        return { x, y, width, height, bg: c?.bg ?? null, fg: c?.fg ?? null, light: c?.light ?? true };
      });
      set({ trLoading: { rect: selection, lines, done: false } });
    });
    if (moot()) return;
    engine.removeGroup(TRANSLATION_GROUP);
    engine.addAll(buildLabels(r.blocks, pixels, scale(), selection));
    // 默认锁着：鼠标在译文上是选字，打开"移动"才能拖
    engine.setGroupLocked(TRANSLATION_GROUP, true);
    engine.revealGroup(TRANSLATION_GROUP, (rc) => revealDelay(rc.y, selection));
    // 原图对照默认开着，用户在翻译条上关掉过就按记住的来
    const compare = useSettingsStore.getState().settings?.translate.regionCompare !== false;
    set({ showOriginal: false, compare, moveLabels: false, translatedBlocks: r.blocks, translatedText: r.blocks.map((b) => b.text).join('\n') });
    if (switchedProvider(wanted, r.provider, [])) void saySwitched(wanted, r.provider);
  } catch (err) {
    if (!moot()) notify.error(err);
  } finally {
    // 同一次更新里转入收尾：分两步的话加载层会先消失一帧再出现，所有动画从头再放一遍
    const cur = get().trLoading;
    set({ translating: false, trLoading: cur ? { ...cur, done: true } : null });
  }
}

/** 指定的翻译源没翻出来、后端换了别的：提示一句换成了谁。名字问不到就用编号，这句不能省 */
async function saySwitched(wanted: string | undefined, used: string) {
  const by = switchedProvider(wanted, used, await translate.providers().catch(() => []));
  if (!by) return;
  notify.info(by.wanted ? i18n.t('capture.providerSwitched', { wanted: by.wanted, used: by.used }) : i18n.t('capture.providerReplaced', { used: by.used }));
}

/** 把鼠标下的颜色贴到屏幕上（一张小卡片，能看 HEX / RGB / HSL、复制），截图随之结束 */
function pinColor() {
  const { cursor, session } = get();
  if (!cursor || !pixels || !session) return;
  const c = pixels.get(cursor.x, cursor.y);
  if (!c) return;
  void capture.pinColor(session.sessionId, MONITOR_ID, Math.round(cursor.x), Math.round(cursor.y), [c[0], c[1], c[2]]).catch(notify.error);
}

function copyColor() {
  const { cursor, colorFormat } = get();
  if (!cursor || !pixels) return;
  const c = pixels.get(cursor.x, cursor.y);
  if (!c) return;
  const text = formatColor(c, colorFormat);
  capture
    .writeText(text)
    .then(() => notify.success(text))
    .catch(notify.error);
}

// ───────────────────────── 指针 ─────────────────────────

/** 遮罩在屏幕上、却没有截图会话（不该出现的状态）：让后端把它收起来，别挡着用户 */
function strayOverlay() {
  void capture.strayOverlay().catch(() => undefined);
}

function onPointerDown(e: React.PointerEvent) {
  // 录制栏的弹层开着：点别处先收起它
  if (get().recordPanel) set({ recordPanel: null });
  flushMove();
  const st = get();
  if (!st.session) return strayOverlay();
  if (st.busy) return;
  // 拼图条的取色面板开着：这一下只是收起它（它自己会收），不能顺手画出一个框
  if (st.multi && document.querySelector('.cn-color')) return;
  // 选区面板、按钮组的二级条开着时点别处：先收起（它们自己的点击不会冒泡到这里）
  if (st.sizePanel || st.toolbarGroup) set({ sizePanel: false, toolbarGroup: null });
  if (e.button === 2) {
    // 录制框里选着画图工具（这时整块屏都收鼠标）：右键放下工具，鼠标又能穿过去操作底下的程序
    if ((st.recordPrep || st.phase === 'gif') && st.tool) {
      set({ tool: null });
      swallowMenu = true;
      return;
    }
    // 打字时右键和左键一样：提交文字，不退出截图（防止打完字误触右键全没了）
    if (engine.text) {
      engine.commitText();
      swallowMenu = true;
    }
    return;
  }
  if (e.button !== 0) return;
  const p = toPx(e);
  // 拖选区、改大小、画标注时别让网页顺手开始选字：原位翻译后选区上叠着一层能选的透明译文
  // （TranslationText），macOS 的网页内核会把这一下拖动当成拖选文字，一路选过去，整片铺满选中色。
  // 直接按在译文 / 原位表格上才是要选字，照常放行
  const target = e.target instanceof Element ? e.target : null;
  if (!target?.closest('.cap-trtext__line, .cap-inplace, input, textarea, [contenteditable="true"]')) {
    e.preventDefault();
    window.getSelection()?.removeAllRanges();
  }

  if (st.phase === 'passive' && activeElsewhere !== null) {
    // 另一块屏上已经有选区了：把焦点还给它，键盘操作才有效
    // 不用 setFocus()：它会激活整个应用，主窗口也跟着跑到最前面
    void system.takeFocus(`capture-${activeElsewhere}`);
    return;
  }
  (e.target as Element).setPointerCapture?.(e.pointerId);

  // 录制中选着演示工具：哪里都能画（出了录制框的部分画淡一点，录不进去）；没选工具时遮罩是穿透的，收不到点击
  if (st.phase === 'gif' && st.tool && st.tool !== 'text' && st.selection) {
    engine.select(null);
    engine.begin(st.tool, p, st.options);
    return;
  }

  if (st.phase === 'detect') {
    press = { at: p, hover: st.hover, lasso: e.altKey, points: [p] };
    set({ phase: 'pressing' });
    return;
  }
  if (st.phase !== 'editing' || !st.selection) return;

  if (engine.text) {
    // 点别处 = 提交正在输入的文字（不要顺手又开一个新的输入框）
    engine.commitText();
    return;
  }
  const sel = st.selection;
  const handleRadius = 7 * scale();
  // 先看是不是点在已画好的标注上：拖控制点改大小、拖本体挪位置
  const ah = engine.hitHandle(p, handleRadius);
  if (ah) {
    engine.beginTransform(p, ah);
    return;
  }
  if (canPick(st.tool, st.options) && inSelection(p)) {
    // 单击已有标注（包括文字）= 选中，可拖动、拖控制点缩放；双击文字才进入编辑
    const hit = engine.hit(p, 4 * scale());
    if (hit) {
      engine.select(hit.id);
      engine.beginTransform(p, 'move');
      return;
    }
  }
  const hadPicked = !!engine.selected;
  engine.select(null);
  if (st.tool) {
    // 录制框外面也能画（画淡一点，录不进去）；截图时只在选区里画
    if (!inSelection(p) && !st.recordPrep) {
      if (st.multi) strayPress = p;
      return;
    }
    if (st.tool === 'text') engine.startText(p, st.options);
    else engine.begin(st.tool, p, st.options);
    return;
  }
  if (st.multi) {
    const hit = frameAt(st.multi, p, handleRadius);
    if (!hit) {
      // 空处：拖就是再框一块，单击是把高亮的窗口加进来。原来选着标注的话，单击只是放开它
      press = { at: p, hover: hadPicked ? null : st.hover, lasso: e.altKey, points: [p] };
      snapToFrames(null);
      set({ phase: 'pressing' });
      return;
    }
    if (hit.frame.id !== st.multi.active) showFrames(activate(st.multi, hit.frame.id));
    drag = hit.handle ? { kind: 'resize', handle: hit.handle, at: p, orig: hit.frame.rect } : { kind: 'move', at: p, orig: hit.frame.rect, shape: hit.frame.shape };
    return;
  }
  const h = hitHandle(sel, p, handleRadius);
  // 自由选区只能整体挪，不能拖边改大小（轮廓是画出来的，拉伸没有意义）
  if (h && !st.shape) drag = { kind: 'resize', handle: h, at: p, orig: sel };
  // 录制准备：录制框只能用右下角的把手挪，框里随便按鼠标不会把框拖走
  else if (contains(sel, p) && !st.recordPrep) drag = { kind: 'move', at: p, orig: sel, shape: st.shape };
}

/** 遮罩鼠标穿透、露出真实桌面的那几个状态（长截图、GIF 录制） */
const isLive = (phase: string) => phase === 'longshot' || phase === 'longshot-other' || phase === 'gif' || phase === 'gif-other';

/** 处理鼠标移动要用到的那几个字段（合并时只留最后一个事件的） */
interface MoveInput {
  clientX: number;
  clientY: number;
  shiftKey: boolean;
  altKey: boolean;
}

let pendingMove: MoveInput | null = null;
let moveFrame = 0;

/**
 * 鼠标移动合并到每帧处理一次。高回报率鼠标一秒能来 500–1000 个移动事件，每个都重算选区、重画整个
 * 遮罩的话，低配机的主线程跟不上，拖起来一顿一顿的。画笔 / 手绘马赛克要每一个点（不然线条变成折线），不合并。
 */
function onPointerMove(e: React.PointerEvent) {
  overUi = e.target !== e.currentTarget;
  const input = { clientX: e.clientX, clientY: e.clientY, shiftKey: e.shiftKey, altKey: e.altKey };
  // 录制准备时遮罩会变回穿透，松开那一下可能收不到：没按着键却还在拖，就是早就松开了
  if (drag && e.buttons === 0 && get().recordPrep) return onPointerUp();
  const phase = get().phase;
  if ((phase === 'editing' || phase === 'gif') && engine.drawing) {
    flushMove();
    handleMove(input);
    return;
  }
  pendingMove = input;
  if (!moveFrame) moveFrame = requestAnimationFrame(flushMove);
}

/** 把还没处理的那次移动立刻处理掉（按下、松开前调用，保证用的是最新位置）。 */
function flushMove() {
  if (moveFrame) {
    cancelAnimationFrame(moveFrame);
    moveFrame = 0;
  }
  const m = pendingMove;
  pendingMove = null;
  if (m) handleMove(m);
}

function handleMove(e: MoveInput) {
  const st = get();
  // 录制中用演示工具画
  if (st.phase === 'gif' && engine.drawing) {
    engine.update(toPx(e), e.shiftKey);
    return;
  }
  if (!st.session || st.phase === 'idle' || isLive(st.phase)) return;
  const p = toPx(e);
  set({ cursor: p });

  switch (st.phase) {
    case 'detect': {
      // 没开窗口识别、或者鼠标下面没有窗口时，hoverAt 每次都新造一个整屏的框：内容没变就别再 set，
      // 不然整个截图界面每帧都要重新渲染一遍
      const hover = hoverAt(p, true);
      if (!sameRect(hover, st.hover)) set({ hover });
      return;
    }
    case 'pressing': {
      if (!press) return;
      const moved = Math.hypot(p.x - press.at.x, p.y - press.at.y) / scale();
      if (moved < DRAG_THRESHOLD_CSS) return;
      // 拼图：先把新框加进去、换成正在调的，下面改的才是它，不是上一个框
      if (st.multi && !pickFrame(fromPoints(press.at, p))) {
        press = null;
        set({ phase: 'editing' });
        return;
      }
      if (press.lasso) {
        press.points.push(p);
        setSelection(boundsOf(press.points), 'selecting', [...press.points]);
      } else setSelection(fromPoints(press.at, p), 'selecting');
      return;
    }
    case 'selecting': {
      if (!press) return;
      if (press.lasso) {
        // 自由画：点太密没用，隔一两个像素记一个
        const last = press.points[press.points.length - 1]!;
        if (Math.hypot(p.x - last.x, p.y - last.y) >= 2 * scale()) press.points.push(p);
        setSelection(clampRect(boundsOf(press.points), screenRect()), 'selecting', [...press.points]);
        return;
      }
      let raw = fromPoints(press.at, p);
      const moving = { l: p.x <= press.at.x, r: p.x > press.at.x, t: p.y <= press.at.y, b: p.y > press.at.y };
      // 拼图：起笔的那两条边也吸到别的框上，连着框一排时顶边、底边才对得齐
      if (frameLines) raw = snapEdges(raw, { l: !moving.l, r: !moving.r, t: !moving.t, b: !moving.b }, frameLines.frames, snapThreshold(e));
      const sel = snapEdges(raw, moving, activeLines(), snapThreshold(e));
      setSelection(clampRect(sel, screenRect()));
      return;
    }
    case 'editing': {
      if (engine.drawing) {
        engine.update(p, e.shiftKey);
        return;
      }
      if (engine.transforming) {
        engine.updateTransform(p, e.shiftKey);
        return;
      }
      // 拼图：按下先是选中这个框，拖开一点才算挪，免得点一下就歪一两个像素
      if (drag && st.multi && !drag.started) {
        if (Math.hypot(p.x - drag.at.x, p.y - drag.at.y) / scale() < DRAG_THRESHOLD_CSS) return;
        drag.started = true;
        // 从这里开始跟手，不会先跳一下
        if (drag.kind === 'move') drag.at = p;
        recordPick();
        snapToFrames(st.multi.active);
        set({ frameDragging: true, sizePanel: false });
      }
      if (drag?.kind === 'move') {
        const moved = { ...drag.orig, x: drag.orig.x + p.x - drag.at.x, y: drag.orig.y + p.y - drag.at.y };
        const next = clampMove(snapMove(moved, activeLines(), snapThreshold(e)), screenRect());
        // 自由选区：轮廓跟着外接矩形一起平移
        const dx = next.x - drag.orig.x;
        const dy = next.y - drag.orig.y;
        setSelection(next, undefined, drag.shape?.map((q) => ({ x: q.x + dx, y: q.y + dy })) ?? null);
        return;
      }
      if (drag?.kind === 'resize' && drag.handle) {
        // 锁了宽高比：按比例缩放，不吸附（吸附会把比例拉歪）
        const ratio = get().ratio;
        if (ratio) {
          setSelection(clampRect(resizeWithRatio(drag.orig, drag.handle, p, ratio), screenRect()));
          return;
        }
        const raw = resizeByHandle(drag.orig, drag.handle, p);
        const o = drag.orig;
        // 只吸附真正在动的那几条边（拖过对边翻转后，动的边可能换了一侧）
        const sel = snapEdges(
          raw,
          { l: raw.x !== o.x, r: right(raw) !== right(o), t: raw.y !== o.y, b: bottom(raw) !== bottom(o) },
          activeLines(),
          snapThreshold(e),
        );
        setSelection(clampRect(sel, screenRect()));
        return;
      }
      // 悬停时更新光标形状。'tool' = 用当前工具自己的指针（画笔是跟粗细一样大的圆圈）
      const sel = st.selection;
      let cursor = 'default';
      const ah = engine.hitHandle(p, 7 * scale());
      if (ah) cursor = handleCursor(ah);
      else if (inSelection(p) && canPick(st.tool, st.options) && engine.hit(p, 4 * scale())) cursor = 'move';
      else if (st.tool) cursor = inSelection(p) ? 'tool' : 'default';
      else if (st.multi) {
        const hit = frameAt(st.multi, p, 7 * scale());
        // 空处是十字：接着拖就是下一块
        cursor = overUi ? 'default' : hit ? (hit.handle ? HANDLE_CURSORS[hit.handle] : 'move') : 'crosshair';
      } else if (sel) {
        const h = hitHandle(sel, p, 7 * scale());
        cursor = h ? HANDLE_CURSORS[h] : contains(sel, p) && !st.recordPrep ? 'move' : 'default';
      }
      if (cursor !== st.cursorStyle) set({ cursorStyle: cursor });
      if (st.multi) {
        const hover = !ah && picking() ? pickAt(p, true) : null;
        if (!sameRect(hover, st.hover)) set({ hover });
      }
      return;
    }
    default:
      return;
  }
}

/** 按着的时候被系统取消了：录制时当成松开，不然框一直跟着鼠标走 */
function onPointerCancel() {
  if (get().recordPrep || get().phase === 'gif') onPointerUp();
}

function onPointerUp() {
  flushMove();
  dropToolHint();
  const st = get();
  if (st.phase === 'pressing') {
    // 单击（移动 < 4px）= 采纳当前高亮区域。截图识字没有高亮区域，单击不算数，接着等用户拖
    const target = press?.hover ?? (st.multi || isTextIntent(st.session?.intent) ? null : screenRect());
    press = null;
    frameLines = null;
    if (st.multi) {
      set({ phase: 'editing' });
      if (target && pickFrame(target)) set({ cursorStyle: 'move' });
    } else if (target) enterEditing(target);
    else set({ phase: 'detect' });
    return;
  }
  if (st.phase === 'selecting' && st.selection) {
    const lasso = press?.lasso ? press.points : null;
    press = null;
    frameLines = null;
    if (st.multi) {
      // 太小的是手抖，不留。不走 enterEditing：识字、翻译发起的截图在那里会马上出结果
      const min = MIN_FRAME * scale();
      if ((lasso && lasso.length < 3) || st.selection.width < min || st.selection.height < min) undoPick();
      else setSelection(st.selection, 'editing', lasso);
      return;
    }
    // 自由画的轮廓太小（几乎没拖）就当没画，回到等待框选
    if (lasso && (lasso.length < 3 || st.selection.width < 8 || st.selection.height < 8)) {
      setSelection(null, 'detect');
      return;
    }
    enterEditing(st.selection, lasso);
    return;
  }
  if (engine.drawing) engine.end();
  if (engine.transforming) engine.endTransform();
  drag = null;
  frameLines = null;
  if (st.frameDragging) set({ frameDragging: false });
}

/** 画笔 / 手绘马赛克时滚轮调粗细，指针的圆圈跟着变 */
function onWheel(e: React.WheelEvent) {
  const st = get();
  const pick = picking();
  if (!pick && (st.phase !== 'editing' || !st.tool)) return;
  const moved = wheelStep(wheelPx(e).y);
  if (!moved) return;
  const dir = moved < 0 ? 1 : -1;
  if (pick) {
    stepElementLevel(dir);
    return;
  }
  const o = st.options;
  const clamp = (v: number, [lo, hi]: [number, number]) => Math.max(lo, Math.min(hi, v));
  if (st.tool === 'pen') set({ options: { ...o, pen: { ...o.pen, lineWidth: clamp(o.pen.lineWidth + dir, PEN_RANGE) } } });
  else if (st.tool === 'mosaic' && o.mosaic.shape === 'brush') {
    set({ options: { ...o, mosaic: { ...o.mosaic, brushSize: clamp(o.mosaic.brushSize + dir * 4, BRUSH_RANGE) } } });
  }
}

function onDoubleClick(e: React.MouseEvent) {
  const st = get();
  if (st.phase !== 'editing' || !st.selection || !st.session || st.recordPrep) return;
  // 双击文字 = 改字
  const hit = engine.hit(toPx(e), 4 * scale());
  if (hit?.kind === 'text') {
    engine.editText(hit.id);
    return;
  }
  // 拼图时要用回车或「完成」：轮着点几个框很容易点成双击，一下就完成了
  if (!st.tool && !hit && !st.multi && contains(st.selection, toPx(e))) void finish(doneAction(st.session.intent, 1));
}

function onContextMenu(e: React.MouseEvent) {
  e.preventDefault();
  const st = get();
  if (!st.session) return;
  if (swallowMenu) {
    swallowMenu = false;
    return;
  }
  // 在输入框里点右键：什么都不做，接着打字
  if ((e.target as Element).closest?.('.an-text-input')) return;
  if (engine.text) {
    engine.commitText();
    return;
  }
  // 默认右键什么都不做；设置里可改成"直接退出"（微信）或"先取消选区、再右键才退出"（Snipaste）。
  // 录制中、录制准备里另算（见 recordGuard.ts）
  const action = rightClickAction(st.session.settings.rightClick, { live: isLive(st.phase), recordPrep: st.recordPrep, selected: !!st.selection, collage: !!st.multi });
  if (action === 'closeRecord') exitRecordPrep();
  else if (action === 'leaveCollage') {
    // 正画着、正拖着时按到右键：和 Esc 一样只取消这一下。这时退出拼图的话，左键还按着，
    // 松手会按普通截图把画到一半的框当成选区（翻译的截图还会马上翻起来）
    if (st.phase === 'pressing' || st.phase === 'selecting') cancelNewFrame();
    else if (drag) cancelFrameDrag();
    else leaveCollage();
  } else if (action === 'clearSelection') clearSelection();
  else if (action === 'exit') cancel();
}

// ───────────────────────── 键盘 ─────────────────────────

function nudge(dx: number, dy: number, resize: boolean) {
  const { selection: sel, shape, multi } = get();
  if (!sel) return;
  if (multi) recordPick('nudge');
  if (resize) {
    setSelection(clampRect({ ...sel, width: Math.max(1, sel.width + dx), height: Math.max(1, sel.height + dy) }, screenRect()));
    return;
  }
  const next = clampMove({ ...sel, x: sel.x + dx, y: sel.y + dy }, screenRect());
  // 自由画的轮廓跟着平移，不能挪一下就变回矩形
  setSelection(next, undefined, shape?.map((q) => ({ x: q.x + next.x - sel.x, y: q.y + next.y - sel.y })) ?? null);
}

function onKeyDown(e: KeyboardEvent) {
  const st = get();
  if (!st.session) return strayOverlay();
  // 画面被挡住这类偶发问题：当场记录下来（见 glitch.ts）
  if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === 'KeyD' && !e.repeat) {
    e.preventDefault();
    void recordGlitch(MONITOR_ID);
    return;
  }
  if (st.phase === 'idle' || isLive(st.phase)) return;
  if (engine.text) return; // 文字输入框自己处理
  // 输入框里打字（选区面板、水印文字）：字母不能当成工具快捷键，回车也不是完成截图
  if ((e.target as Element | null)?.closest?.('input, textarea, [contenteditable="true"], .cap-panel')) return;
  // 角度标注画了一条边、在等第二条：Esc 只放弃这一笔
  if (e.key === 'Escape' && engine.waitingSecondClick) {
    e.preventDefault();
    engine.cancelDraft();
    return;
  }
  const key = e.key;
  const ctrl = e.ctrlKey || e.metaKey;

  if (key === 'Escape') {
    e.preventDefault();
    if (st.recordPrep) {
      if (e !== menuEscape) escapeRecordPrep();
      return;
    }
    if (e === menuEscape) return;
    // 拼图时正画着、正拖着：只取消这一下
    if (st.multi && (st.phase === 'pressing' || st.phase === 'selecting')) return cancelNewFrame();
    if (st.multi && drag) return cancelFrameDrag();
    if (st.multi && engine.draft) return engine.cancelDraft();
    // 先收起二维码结果 / 选区面板，再取消选中的标注，再按一次才退出截图。拼图时中间多两层：放下工具、退出拼图
    if (st.codes || st.sizePanel || st.structured || st.toolbarGroup) set({ codes: null, sizePanel: false, structured: null, toolbarGroup: null });
    else if (engine.selected) engine.select(null);
    else if (st.multi && st.tool) set({ tool: null });
    else if (st.multi) leaveCollage();
    else cancel();
    return;
  }
  if (st.recordPrep) {
    // 录制准备里：回车 / ⌘G 开始录，别的键（画图工具的快捷键）都不管
    if (key === 'Enter' || (ctrl && key.toLowerCase() === 'g')) {
      e.preventDefault();
      startRecording();
    }
    return;
  }
  if (key === 'Enter') {
    e.preventDefault();
    // 拼图时新框才画到一半：等松手
    if (st.multi && st.phase !== 'editing') return;
    if (st.phase === 'detect' && st.hover) enterEditing(st.hover);
    if (get().selection) onAction('done');
    return;
  }
  if ((key === 'Delete' || key === 'Backspace') && st.phase === 'editing' && (engine.selected || st.multi)) {
    e.preventDefault();
    if (engine.selected) engine.deleteSelected();
    else if (!drag) dropFrame();
    return;
  }
  if (ctrl && key.toLowerCase() === 'a') {
    e.preventDefault();
    if (st.multi) return;
    enterEditing(screenRect());
    return;
  }
  if ((st.phase === 'detect' || st.phase === 'selecting' || st.phase === 'pressing') && key.toLowerCase() === 'c' && !ctrl) {
    e.preventDefault();
    if (e.shiftKey) {
      const order = ['hex', 'rgb', 'hsl'] as const;
      set({ colorFormat: order[(order.indexOf(st.colorFormat) + 1) % order.length]! });
    } else copyColor();
    return;
  }
  if ((st.phase === 'detect' || st.phase === 'selecting' || st.phase === 'pressing') && key.toLowerCase() === 'p' && !ctrl) {
    e.preventDefault();
    pinColor();
    return;
  }
  if (st.phase !== 'editing') return;

  if (ctrl && key.toLowerCase() === 'z') {
    e.preventDefault();
    if (!drag) undo();
    return;
  }
  // 选中的标注调图层：⌘] 上移、⌘[ 下移，加 Shift 直接到最上 / 最下
  if (ctrl && engine.selected && (e.code === 'BracketRight' || e.code === 'BracketLeft')) {
    e.preventDefault();
    const up = e.code === 'BracketRight';
    engine.reorderSelected(e.shiftKey ? (up ? 'top' : 'bottom') : up ? 'up' : 'down');
    return;
  }
  if (ctrl && key.toLowerCase() === 's') return void (e.preventDefault(), finish('save'));
  if (ctrl && key.toLowerCase() === 'p') return void (e.preventDefault(), finish('pin'));
  if (ctrl && key.toLowerCase() === 'g') return void (e.preventDefault(), enterRecordPrep());
  if (ctrl && key.toLowerCase() === 't') return void (e.preventDefault(), translateInPlace());
  if (ctrl && key.toLowerCase() === 'c') {
    e.preventDefault();
    // 在译文 / 原文上选了字：复制选中的字，不是完成截图
    const picked = selectedTranslationText();
    if (picked) {
      void capture
        .writeText(picked)
        .then(() => notify.success(i18n.t('capture.textCopied')))
        .catch(notify.error);
      return;
    }
    return void finish('copy');
  }

  const arrows: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
  const dir = arrows[key];
  if (dir) {
    e.preventDefault();
    const step = e.shiftKey ? 10 : 1;
    nudge(dir[0] * step, dir[1] * step, ctrl);
    return;
  }
  if (!ctrl && !e.altKey && key.toLowerCase() === 'b') {
    e.preventDefault();
    // 手里正拖着东西（框、标注）时不理，松手再说
    if (!e.repeat && !drag && !engine.drawing && !engine.transforming) toggleCollage();
    return;
  }
  if (!ctrl && !e.altKey) {
    const tool = (Object.keys(TOOL_KEYS) as Tool[]).find((t) => TOOL_KEYS[t] === key.toUpperCase());
    if (tool) {
      e.preventDefault();
      if (tool === 'mosaic' && !st.pixelsReady) return;
      engine.select(null);
      set({ tool: st.tool === tool ? null : tool, cursorStyle: 'tool' });
    }
  }
}

// ───────────────────────── 渲染 ─────────────────────────

// 拖选区时这里每一帧都在变，所以遮罩和选区框都拆成小块、只靠 transform 摆位：
//
// - 压暗遮罩：洞的上下左右各一块纯色，都是一小块独立合成层用 scale 拉到位，拖动时一个像素都
//   不用重画。最早是一整块全屏元素配 clip-path 挖洞，每动一下全屏（4K 屏就是 800 多万像素）重画一遍。
//   四块直接给宽高也不行：WebKit 里图层一变大小就整块重新光栅化。
// - 选区框：四条细边（圆角时再加四个角）。一个带 outline / border 的元素范围就是整个选区，
//   每动一下要把选区那么大的一块重新光栅化 —— 实测是拖动时最大的一项开销，选区越大越卡。
//
// Chromium（Windows）扛得住原来的写法；WebKit（macOS）在 4K / 5K、高刷新率的屏上会掉帧。
// 坐标都是物理像素换算过来的，正好落在设备像素上，四块拼缝处不会有亮线。

/** 压暗遮罩。`hole` 是不压暗的那块（选区或悬停高亮的窗口），本屏局部物理坐标。 */
function Mask({
  hole,
  s,
  radius,
  opacity,
  viewport,
}: {
  hole: Rect | null;
  s: number;
  radius: number;
  opacity: number;
  viewport: { width: number; height: number };
}) {
  // 完全不压暗（截图识字默认如此）就没什么可画的
  if (opacity <= 0) return null;
  const color = `rgba(0,0,0,${opacity})`;
  const { width: w, height: h } = viewport;
  const piece = (key: string, x: number, y: number, pw: number, ph: number) => (
    <div key={key} className="cap-mask" style={{ background: color, transform: `translate(${x}px, ${y}px) ${stretch(pw, ph)}` }} />
  );
  if (!hole) return piece('all', 0, 0, w, h);
  const x1 = hole.x / s;
  const y1 = hole.y / s;
  const x2 = right(hole) / s;
  const y2 = bottom(hole) / s;
  // 圆角框配圆角洞，不然四个角会露出一小块没压暗的直角
  const r = Math.min(radius, (x2 - x1) / 2, (y2 - y1) / 2);
  const corner = (key: string, x: number, y: number, at: string) => (
    <div
      key={key}
      className="cap-mask-corner"
      style={{
        width: r,
        height: r,
        transform: `translate(${x}px, ${y}px)`,
        background: `radial-gradient(circle at ${at}, transparent ${r - 0.5}px, ${color} ${r + 0.5}px)`,
      }}
    />
  );
  return (
    <>
      {piece('t', 0, 0, w, y1)}
      {piece('b', 0, y2, w, h - y2)}
      {piece('l', 0, y1, x1, y2 - y1)}
      {piece('r', x2, y1, w - x2, y2 - y1)}
      {r > 0 && (
        <>
          {corner('tl', x1, y1, '100% 100%')}
          {corner('tr', x2 - r, y1, '0 100%')}
          {corner('br', x2 - r, y2 - r, '0 0')}
          {corner('bl', x1, y2 - r, '100% 0')}
        </>
      )}
    </>
  );
}

/**
 * 自由选区：外接矩形里、轮廓外面的部分也压暗（矩形外面已经由 Mask 压暗了），再沿轮廓描一圈框色。
 * 用 SVG 画：矩形加轮廓按奇偶规则填充，正好填的是"矩形减轮廓"。在整块屏的坐标里画，不按矩形摆位置：
 * 摆在半个像素上时浏览器会把它挪到整像素，和 Mask 之间露出一条线。
 */
function ShapeOutline({ shape, rect, s, opacity }: { shape: Point[]; rect: Rect; s: number; opacity: number }) {
  const pts = shape.map((q) => `${(q.x / s).toFixed(1)},${(q.y / s).toFixed(1)}`).join(' L');
  const x = rect.x / s;
  const y = rect.y / s;
  return (
    <svg className="cap-shape">
      {opacity > 0 && <path d={`M${x},${y} H${x + rect.width / s} V${y + rect.height / s} H${x} Z M${pts} Z`} fill={`rgba(0,0,0,${opacity})`} fillRule="evenodd" />}
      <path d={`M${pts} Z`} className="cap-shape__line" />
    </svg>
  );
}

/** 框外面那圈暗边的宽度（CSS 像素）。2x 屏上正好一个物理像素 */
const HALO = 0.5;
/** 拼图里没在调的框、单击会加进来的窗口：细一档的线，一眼看得出现在调的是哪个 */
const THIN_FRAME = 1.5;

/**
 * 选区框 / 悬停高亮框。`inside`：框画在矩形内侧（悬停高亮）；否则画在外侧，不遮住选区边缘的真实像素。
 * 颜色、线型来自 .cap-root 上的 --cap-frame-* 变量，这里只管几何。
 *
 * 每条边、每个角都是两层：下面一条略宽的半透明暗边，上面才是线 —— 白框压在白色内容上也看得清。
 * 实线的边和压暗遮罩一样，是一小块合成层用 scale 拉到位，拖动时不重画；角块大小固定，只挪位置。
 * 只有虚线 / 点线没法拉伸，那几条边用真实尺寸的 border 画，每帧要重画细细的一条。
 *
 * 试过又放弃的写法（WebKit 上都慢，量过）：
 * - 一个带 outline 的元素：范围是整个选区，每帧重新光栅化这么大一块
 * - 每小块各带一个 filter: drop-shadow 当暗边：八个滤镜的开销和上面那种差不多
 * - 真实尺寸的小块各自 will-change：每帧给八个尺寸在变的图层重新分配缓冲，反而更慢
 */
function FrameBox({
  rect,
  s,
  width,
  radius,
  solid,
  corners,
  inside,
}: {
  rect: Rect;
  s: number;
  width: number;
  radius: number;
  solid: boolean;
  /** 只画四个角（截图识字默认的样子）：每个角是一段圆弧带两条短臂，四条边不画 */
  corners?: boolean;
  inside?: boolean;
}) {
  const x = rect.x / s;
  const y = rect.y / s;
  const w = rect.width / s;
  const h = rect.height / s;
  const t = width;
  // 框的外沿
  const ox = inside ? x : x - t;
  const oy = inside ? y : y - t;
  const ow = inside ? w : w + 2 * t;
  const oh = inside ? h : h + 2 * t;
  const r = Math.min(radius, w / 2, h / 2);
  // 外沿的圆角半径；直角框没有角块，横边一直画到外角，竖边夹在两条横边之间
  const ro = r > 0 ? (inside ? r : r + t) : 0;
  const len = (v: number) => Math.max(0, v);
  // 四角样式：角块 = 圆弧 + 两条短臂，边长 L。选区很小时收短，四个角不碰到一起
  const arm = ro > 0 ? Math.max(10, Math.min(28, ro * 0.9)) : 16;
  const L = Math.max(t, Math.min(ro + arm, ow / 2 - 3, oh / 2 - 3));

  /** 四角样式的一圈：只有四个角块。暗边比线四周各多出 g。 */
  const bracketRing = (kind: 'halo' | 'line', g: number) => {
    const size = L + 2 * g;
    const corner = (name: string, px: number, py: number) => (
      <span
        key={name}
        className={`cap-corner cap-corner--bracket cap-corner--${name} cap-corner--${kind}`}
        style={{ width: size, height: size, transform: `translate(${px}px, ${py}px)` }}
      />
    );
    return (
      <div className="cap-ring" style={{ '--cap-edge': `${t + g}px`, '--cap-corner-r': `${Math.min(ro > 0 ? ro + g : 0, size)}px` } as React.CSSProperties}>
        {corner('tl', ox - g, oy - g)}
        {corner('tr', ox + ow - L - g, oy - g)}
        {corner('br', ox + ow - L - g, oy + oh - L - g)}
        {corner('bl', ox - g, oy + oh - L - g)}
      </div>
    );
  };
  if (corners) {
    return (
      <>
        {bracketRing('halo', HALO)}
        {bracketRing('line', 0)}
      </>
    );
  }

  /** 一圈框的八块。`g` / `gi`：比线本身向外 / 向里多出多少（暗边才多出来，线本身是 0）。 */
  const ring = (kind: 'halo' | 'line', g: number, gi: number) => {
    const tt = t + g + gi;
    const rr = ro > 0 ? ro + g : 0;
    // 直角时横边要盖住外角，所以两头各多出 g；圆角时横边只到角块为止
    const hx = ro > 0 ? ox + ro : ox - g;
    const hLen = len(ro > 0 ? ow - 2 * ro : ow + 2 * g);
    const vy = ro > 0 ? oy + ro : oy + t + gi;
    const vLen = len(ro > 0 ? oh - 2 * ro : oh - 2 * (t + gi));
    const filled = kind === 'halo' || solid;
    const edge = (key: string, dir: 'h' | 'v', px: number, py: number, length: number) =>
      filled ? (
        <span
          key={key}
          className={`cap-edge cap-edge--fill cap-edge--${kind}`}
          style={{ transform: `translate(${px}px, ${py}px) ${dir === 'h' ? stretch(length, tt) : stretch(tt, length)}` }}
        />
      ) : (
        <span
          key={key}
          className={`cap-edge cap-edge--${dir}`}
          style={{ [dir === 'h' ? 'width' : 'height']: length, transform: `translate(${px}px, ${py}px)` }}
        />
      );
    const corner = (name: string, px: number, py: number) => (
      <span key={name} className={`cap-corner cap-corner--${name} cap-corner--${kind}`} style={{ width: rr, height: rr, transform: `translate(${px}px, ${py}px)` }} />
    );
    return (
      <div className="cap-ring" style={{ '--cap-edge': `${tt}px` } as React.CSSProperties}>
        {edge('t', 'h', hx, oy - g, hLen)}
        {edge('b', 'h', hx, oy + oh - t - gi, hLen)}
        {edge('l', 'v', ox - g, vy, vLen)}
        {edge('r', 'v', ox + ow - t - gi, vy, vLen)}
        {rr > 0 && [corner('tl', ox - g, oy - g), corner('tr', ox + ow - ro, oy - g), corner('br', ox + ow - ro, oy + oh - ro), corner('bl', ox - g, oy + oh - ro)]}
      </div>
    );
  };
  return (
    <>
      {/* 画在选区外侧的框，暗边只往外多出一圈：选区贴着屏幕边时线在屏幕外，里边要是也有暗边，就只剩一条黑线 */}
      {ring('halo', HALO, inside ? HALO : 0)}
      {ring('line', 0, 0)}
    </>
  );
}

/** 拼图里没在调的框：范围没变就不重画，拖别的框时这些一动不动 */
const StillFrame = memo(FrameBox);

/** 框的颜色和工具条的底差不多（识字、翻译的框默认是白的，浅色工具条也是白的）：完成按钮再用它，就看不出那是个按钮了 */
function lostOnBar(color: string): boolean {
  const hex = /^#([0-9a-f]{6})/i.exec(color)?.[1];
  if (!hex) return false;
  const rgb = [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16));
  return document.documentElement.dataset.theme === 'dark' ? Math.max(...rgb) < 72 : Math.min(...rgb) > 216;
}

/** 选区框样式 → CSS 变量（选区框、悬停框、拖柄共用）。 */
function frameVars(f: FrameStyle | undefined): React.CSSProperties {
  const style = f ?? { color: 'accent', width: 3, style: 'solid', radius: 0, handles: 'bar' };
  const accentDone = style.color === 'accent' || lostOnBar(style.color);
  return {
    '--cap-frame-color': style.color === 'accent' ? 'var(--cn-accent)' : style.color,
    // 完成按钮用框的颜色当底色。框是主题色时换成主色的实底：深色主题的主题色是给文字、图标用的亮蓝，压白勾看不清
    '--cap-done-color': accentDone ? 'var(--cn-accent-solid)' : style.color,
    // 上面的勾按底色深浅选黑或白
    '--cap-frame-fg': accentDone || readableOn(style.color) === 'white' ? '#fff' : 'rgba(0,0,0,0.85)',
    '--cap-frame-width': `${style.width}px`,
    // 四角样式的角块也是实线画的
    '--cap-frame-style': style.style === 'corners' ? 'solid' : style.style,
    '--cap-frame-radius': `${style.radius}px`,
  } as React.CSSProperties;
}

function SizeHint({
  rect,
  s,
  viewport,
  interactive,
  onRemove,
}: {
  rect: Rect;
  s: number;
  viewport: { width: number; height: number };
  /** 编辑态：点它打开选区面板 */
  interactive?: boolean;
  /** 拼图里有好几个框时：后面多一个叉，去掉这一个 */
  onRemove?: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const size = useElementSize(ref, { width: 90, height: 22 });
  const panel = useOverlay((x) => x.sizePanel);
  const ratio = useOverlay((x) => x.ratio);
  const session = useOverlay((x) => x.session);
  // 位置每帧跟着选区走；数字隔一会儿才换（每换一次都要重画文字）
  const text = useThrottled(`${rect.width} × ${rect.height}`, CONTENT_INTERVAL);
  const pos = placeSizeHint({ x: rect.x / s, y: rect.y / s, width: rect.width / s, height: rect.height / s }, size, viewport);
  // 面板放在标签下面；离屏幕底边太近就放上面
  const below = pos.y + 140 < viewport.height;
  return (
    <div
      ref={ref}
      className={clsx('cap-size cn-numeric', interactive && 'cap-size--interactive')}
      style={{ transform: `translate(${pos.x}px, ${pos.y}px)` }}
      onPointerDown={interactive ? (e) => e.stopPropagation() : undefined}
      onClick={interactive ? () => set({ sizePanel: !get().sizePanel }) : undefined}
      title={interactive ? i18n.t('capture.panel.open') : undefined}
    >
      {ratio !== null && interactive && <Lock size={9} strokeWidth={2} className="cap-size__lock" aria-hidden />}
      {text}
      {onRemove && (
        <button
          type="button"
          className="cap-size__x"
          title={i18n.t('capture.multi.remove')}
          aria-label={i18n.t('capture.multi.remove')}
          onClick={(e) => {
            e.stopPropagation();
            onRemove();
          }}
        >
          <X size={12} strokeWidth={2} />
        </button>
      )}
      {interactive && panel && session && (
        <div className={clsx('cap-panel-anchor', !below && 'cap-panel-anchor--above')}>
          <SelectionPanel
            selection={rect}
            bounds={screenRect()}
            monitor={MONITOR_ID}
            ratio={ratio}
            onChange={(r) => {
              if (get().multi) recordPick('panel');
              setSelection(r);
            }}
            onRatio={(r) => set({ ratio: r })}
          />
        </div>
      )}
    </div>
  );
}

/**
 * 选区框上的拖柄。`kind`：bar = 四条边中间是小圆条 | halfBar = 半圆条，只露出框线外面的一半（四个角的圆点也只露出框外的部分），
 * 不挡选区里的内容（录屏时常用）| dot = 四条边中间也是小圆点
 */
function Handles({ rect, s, radius, kind: style }: { rect: Rect; s: number; radius: number; kind: HandleStyle }) {
  // 圆角框的四个角点沿 45° 收到圆弧上，不悬在框外
  const inset = Math.min(radius, rect.width / s / 2, rect.height / s / 2) * (1 - Math.SQRT1_2);
  return (
    <>
      {HANDLES.map((h) => {
        const p = handlePoint(rect, h);
        const dx = h.includes('w') ? inset : h.includes('e') ? -inset : 0;
        const dy = h.includes('n') ? inset : h.includes('s') ? -inset : 0;
        const corner = h.length === 2;
        // 框线是 outline，画在选区外面一圈；拖柄要落在线的正中，往外挪半个线宽
        const sx = h.includes('w') ? -1 : h.includes('e') ? 1 : 0;
        const sy = h.includes('n') ? -1 : h.includes('s') ? 1 : 0;
        // 设置里选了小圆点：四条边中间也画成和角上一样的圆点
        const kind = corner || style === 'dot' ? 'corner' : sy !== 0 ? 'h' : 'v';
        return (
          <span
            key={h}
            className={clsx(`cap-handle cap-handle--${kind}`, style === 'halfBar' && 'cap-handle--half')}
            data-h={h}
            style={
              {
                left: p.x / s + (corner ? dx : 0),
                top: p.y / s + (corner ? dy : 0),
                cursor: HANDLE_CURSORS[h],
                '--sx': sx,
                '--sy': sy,
              } as React.CSSProperties
            }
          />
        );
      })}
    </>
  );
}

/** 按住"原文"超过这么久算按住看（松开回到译文），短于这个算点一下切换 */
const HOLD_MS = 280;
let originalPress: { at: number; was: boolean } | null = null;

/** 原位翻译后浮在选区右上角的小条（左上角是尺寸提示）：译文 / 原文切换、复制译文、去掉译文 */
function TranslationBar({ css, viewport }: { css: { x: number; y: number; width: number }; viewport: { width: number } }) {
  const { t } = useTranslation();
  useEngineVersion(engine);
  const showOriginal = useOverlay((x) => x.showOriginal);
  const moveLabels = useOverlay((x) => x.moveLabels);
  const compare = useOverlay((x) => x.compare);
  const text = useOverlay((x) => x.translatedText);
  const ref = useRef<HTMLDivElement>(null);
  const shown = engine.hasGroup(TRANSLATION_GROUP);
  // 有译文了条才出现：那时要重新量，不然一直按默认宽度摆，选区靠右时后两个按钮伸到屏幕外面
  const size = useElementSize(ref, { width: 260, height: 34 }, [shown]);
  if (!shown) return null;
  const setOriginal = (v: boolean) => {
    if (get().showOriginal === v) return;
    engine.setGroupHidden(TRANSLATION_GROUP, v);
    set({ showOriginal: v });
  };
  // "原文"：按住看原文、松开回到按下前的样子；轻点一下（不到 HOLD_MS）就切换
  const originalDown = (e: React.PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    originalPress = { at: performance.now(), was: get().showOriginal };
    setOriginal(true);
  };
  const originalUp = () => {
    const press = originalPress;
    originalPress = null;
    if (!press) return;
    const held = performance.now() - press.at >= HOLD_MS;
    // 按住松开：回到按下前；轻点：原来看着原文就切回译文，原来看着译文就留在原文
    setOriginal(held ? press.was : !press.was);
  };
  return (
    <div
      ref={ref}
      className="cap-trbar cn-glass"
      // left / top 定位，入场的 scale 才是以条自己为中心（见 InPlaceResult 的 StructuredBar）
      style={{ left: besideSizeHint(css, size.width, viewport.width), top: Math.max(0, css.y - size.height - 6) }}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <button type="button" className={showOriginal ? '' : 'is-on'} onClick={() => setOriginal(false)}>
        <Languages size={14} strokeWidth={1.75} />
        {t('capture.translated')}
      </button>
      <Tooltip content={t('capture.originalTip')} side="top">
        <button
          type="button"
          className={showOriginal ? 'is-on' : ''}
          onPointerDown={originalDown}
          onPointerUp={originalUp}
          onPointerCancel={originalUp}
          // 键盘（回车 / 空格）没有按下松开：直接切换
          onClick={(e) => e.detail === 0 && setOriginal(!get().showOriginal)}
        >
          <Eye size={14} strokeWidth={1.75} />
          {t('capture.original')}
        </button>
      </Tooltip>
      {/* 默认鼠标在字上是选字；打开这个才能拖动译文挪位置（看原文时没有可挪的） */}
      <Tooltip content={t('capture.moveLabels')} side="top">
        <button
          type="button"
          className={moveLabels && !showOriginal ? 'is-on' : ''}
          aria-label={t('capture.moveLabels')}
          aria-pressed={moveLabels}
          disabled={showOriginal}
          onClick={() => {
            engine.setGroupLocked(TRANSLATION_GROUP, moveLabels);
            set({ moveLabels: !moveLabels });
          }}
        >
          <Move size={14} strokeWidth={1.75} />
        </button>
      </Tooltip>
      <Tooltip content={t('capture.compareTip')} side="top">
        <button
          type="button"
          className={compare ? 'is-on' : ''}
          aria-label={t('capture.compareTip')}
          aria-pressed={compare}
          onClick={() => {
            set({ compare: !compare });
            // 记住：下次翻译按这次的开关来
            void useSettingsStore
              .getState()
              .update((d) => void (d.translate.regionCompare = !compare))
              .catch(() => {});
          }}
        >
          <Columns2 size={14} strokeWidth={1.75} />
        </button>
      </Tooltip>
      <span className="cap-trbar__sep" />
      <Tooltip content={t('capture.copyTranslation')} side="top">
        <button
          type="button"
          aria-label={t('capture.copyTranslation')}
          onClick={() =>
            void capture
              .writeText(text)
              .then(() => notify.success(t('capture.translationCopied')))
              .catch(notify.error)
          }
        >
          <Copy size={14} strokeWidth={1.75} />
        </button>
      </Tooltip>
      <Tooltip content={t('capture.removeTranslation')} side="top">
        <button
          type="button"
          aria-label={t('capture.removeTranslation')}
          onClick={() => {
            engine.removeGroup(TRANSLATION_GROUP);
            set({ showOriginal: false, compare: false, moveLabels: false, translatedBlocks: [] });
          }}
        >
          <X size={14} strokeWidth={1.75} />
        </button>
      </Tooltip>
    </div>
  );
}

/**
 * 原位翻译后的对照图：选区里的原图（冻结画面里截出来的）并排摆在选区旁边，哪边地方大放哪边，
 * 放不下就等比缩小。只是看的，不挡鼠标、不进导出的图
 */
const COMPARE_GAP = 12;
const COMPARE_EDGE = 8;

function OriginalCompare({ rect, s, viewport }: { rect: Rect; s: number; viewport: { width: number; height: number } }) {
  const compare = useOverlay((x) => x.compare);
  const bitmapReady = useOverlay((x) => x.bitmapReady);
  const ref = useRef<HTMLCanvasElement>(null);
  const version = useEngineVersion(engine);
  const on = compare && bitmapReady && engine.hasGroup(TRANSLATION_GROUP);
  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext('2d');
    if (!on || !canvas || !ctx || !bitmap) return;
    canvas.width = Math.max(1, Math.round(rect.width));
    canvas.height = Math.max(1, Math.round(rect.height));
    ctx.drawImage(bitmap, rect.x, rect.y, rect.width, rect.height, 0, 0, canvas.width, canvas.height);
    // 打过码的地方在对照图上也盖住：旁边摆着没打码的原图，打了等于没打。打码块加了、挪了、撤销了都跟着变（version）
    ctx.save();
    ctx.translate(-rect.x, -rect.y);
    engine.drawMasks(ctx, { x: rect.x, y: rect.y, width: rect.width, height: rect.height });
    ctx.restore();
  }, [on, rect.x, rect.y, rect.width, rect.height, version]);
  if (!on) return null;
  const css = { x: rect.x / s, y: rect.y / s, width: rect.width / s, height: rect.height / s };
  const right = viewport.width - (css.x + css.width) - COMPARE_GAP - COMPARE_EDGE;
  const left = css.x - COMPARE_GAP - COMPARE_EDGE;
  const onRight = right >= left;
  const room = Math.max(right, left);
  // 两边都几乎没地方（选区差不多占满屏）：缩成选区一半大，压在选区上面的角落里
  const tight = room < Math.min(160, css.width * 0.35);
  const scale = Math.min(1, (tight ? css.width * 0.5 : room) / css.width, (viewport.height - COMPARE_EDGE * 2) / css.height);
  const w = css.width * scale;
  const h = css.height * scale;
  const x = tight
    ? onRight
      ? css.x + css.width - w - COMPARE_EDGE
      : css.x + COMPARE_EDGE
    : onRight
      ? css.x + css.width + COMPARE_GAP
      : css.x - COMPARE_GAP - w;
  const y = Math.min(viewport.height - COMPARE_EDGE - h, Math.max(COMPARE_EDGE, tight ? css.y + css.height - h - COMPARE_EDGE : css.y));
  return <canvas ref={ref} className="cap-compare" style={{ left: x, top: y, width: w, height: h }} />;
}

/** 原位翻译后叠在选区上的可选文字（见 TranslationText）。翻译中、打开了"移动"时不显示 */
function TranslationTextLayer({ s }: { s: number }) {
  useEngineVersion(engine);
  const showOriginal = useOverlay((x) => x.showOriginal);
  const moveLabels = useOverlay((x) => x.moveLabels);
  const translating = useOverlay((x) => x.translating);
  const blocks = useOverlay((x) => x.translatedBlocks);
  if (translating || !engine.hasGroup(TRANSLATION_GROUP) || (moveLabels && !showOriginal)) return null;
  return <TranslationText engine={engine} blocks={blocks} showOriginal={showOriginal} s={s} />;
}

/** 翻译中的加载动画，翻完后再留一会儿做收尾（占位条化开，和画布上译文的显现对齐） */
const LOADING_OUTRO_MS = REVEAL_SPREAD + 640;

function TranslateLoading({ s }: { s: number }) {
  const { t } = useTranslation();
  const loading = useOverlay((x) => x.trLoading);
  useEffect(() => {
    if (!loading?.done) return;
    const timer = window.setTimeout(() => get().trLoading === loading && set({ trLoading: null }), LOADING_OUTRO_MS);
    return () => window.clearTimeout(timer);
  }, [loading]);
  if (!loading) return null;
  const outro = loading.done;
  const sel = loading.rect;
  const sx = sel.x / s;
  const sw = sel.width / s;
  // 扫过去的那道光的宽度：选区宽的一半，太窄的选区也至少这么宽
  const band = Math.max(140, sw * 0.5);
  return (
    <div
      className={clsx('cap-ld', outro && 'cap-ld--out', loading.lines.length > 0 && 'cap-ld--lines')}
      style={{ '--sx': `${sx}px`, '--sw': `${sw}px`, '--band': `${band}px` } as React.CSSProperties}
      role="status"
      aria-label={t('capture.translating')}
    >
      <div className="cap-ld__veil" style={{ left: sx, top: sel.y / s, width: sw, height: sel.height / s, '--bx': `${sx}px` } as React.CSSProperties} />
      {loading.lines.map((l, i) => {
        const x = l.x / s;
        const h = l.height / s;
        // 底色块比字框大一圈才盖得住字的边缘；占位条比字矮一点、两头圆
        const grow = Math.max(2, h * 0.14);
        const bar = Math.max(5, Math.min(h * 0.62, 22));
        return (
          <div
            key={i}
            className="cap-ld__line"
            style={
              {
                left: x - grow,
                top: l.y / s - grow,
                width: l.width / s + grow * 2,
                height: h + grow * 2,
                background: l.bg ?? undefined,
                '--bx': `${x}px`,
                '--d': `${revealDelay(l.y, sel)}ms`,
                '--bar': `${bar}px`,
                '--tone': l.bg && l.fg ? `color-mix(in srgb, ${l.fg} 14%, ${l.bg})` : 'rgba(128, 128, 128, 0.28)',
                '--sheen': l.light || !l.bg || !l.fg ? 'rgba(255, 255, 255, 0.78)' : `color-mix(in srgb, ${l.fg} 30%, ${l.bg})`,
              } as React.CSSProperties
            }
          >
            <span className="cap-ld__bar" />
          </div>
        );
      })}
    </div>
  );
}

/** 当前在译文 / 原文上选中的字（没选、选的不是这层里的字返回空） */
function selectedTranslationText(): string {
  const sel = window.getSelection();
  const text = sel?.toString().trim() ?? '';
  if (!text || !sel?.anchorNode) return '';
  const el = sel.anchorNode instanceof Element ? sel.anchorNode : sel.anchorNode.parentElement;
  return el?.closest('.cap-trtext') ? text : '';
}

/** 自动识别出来的码上的小图标。打码盖住的不出（和「识别二维码」一样）：盖住了又冒出一个能点开的图标，像是没盖住 */
function AutoCodeBadges({ s, viewport }: { s: number; viewport: { width: number; height: number } }) {
  const version = useEngineVersion(engine);
  const autoCodes = useOverlay((x) => x.autoCodes);
  const codes = useMemo(() => {
    const masks = engine.maskedAreas(screenRect());
    return masks.length ? autoCodes.filter((c) => !masks.some((m) => contains(m, { x: c.x + c.width / 2, y: c.y + c.height / 2 }))) : autoCodes;
    // version：打码块加了、挪了、撤销了
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoCodes, version]);
  return codes.length > 0 ? <CodeBadges codes={codes} s={s} viewport={viewport} onDone={cancel} /> : null;
}

/** 表格相关的界面元素角色（macOS 辅助功能、Windows UI Automation）：选区框住的正好是表格时直接认为有表格 */
const TABLE_ROLES = new Set(['AXTable', 'AXGrid', 'AXOutline', 'Table', 'DataGrid']);

/**
 * 「识别」组的提示：选区里有自动识别出来的二维码 → 组按钮换成二维码图标；看起来是表格 / 公式 → 换成表格 / 公式图标，
 * 点一下直接识别（右键才展开整个组）。两样都有时二维码优先（码小、一眼就能用上）。
 */
function useRecognizeHints(rect: Rect): { icon?: ActionIcon; hints: string[]; direct?: 'table' | 'formula' } {
  const autoCodes = useOverlay((x) => x.autoCodes);
  const hint = useOverlay((x) => x.structureHint);
  const multi = useOverlay((x) => x.multi);
  return useMemo(() => {
    const qr = autoCodes.some((c) => {
      const middle = { x: c.x + c.width / 2, y: c.y + c.height / 2 };
      return multi ? inFrames(multi, middle) : contains(rect, middle);
    });
    const hints = [...(qr ? ['qr'] : []), ...(hint ? [hint] : [])];
    return { icon: qr ? ACTION_ICONS.qr : hint ? ACTION_ICONS[hint] : undefined, hints, direct: qr ? undefined : (hint ?? undefined) };
  }, [autoCodes, hint, rect, multi]);
}

/** 选区停下来之后看看里面是表格还是公式：先看框住的界面元素是不是表格，再让后端看（格子线、分数线、数学符号） */
function useStructureDetection() {
  const selection = useOverlay((x) => x.selection);
  const phase = useOverlay((x) => x.phase);
  const session = useOverlay((x) => x.session);
  // 拼图时不认表格、公式
  const collage = useOverlay((x) => !!x.multi);
  useEffect(() => {
    if (phase !== 'editing' || !selection || !session || collage) {
      if (get().structureHint) set({ structureHint: null });
      return;
    }
    const hit = windowsLocal.find((w) => contains(w.rect, { x: selection.x + 1, y: selection.y + 1 }));
    const ax =
      !!hit &&
      elementCache
        .items(hit.handle)
        .some((e) => TABLE_ROLES.has(e.role) && intersectArea(e.rect, selection) >= 0.6 * Math.min(area(e.rect), area(selection)));
    if (ax) {
      set({ structureHint: 'table' });
      return;
    }
    let stale = false;
    const timer = window.setTimeout(() => {
      capture
        .detectStructure(session.sessionId, MONITOR_ID, selection)
        .then((kind) => !stale && get().structureHint !== kind && set({ structureHint: kind }))
        .catch(() => {});
    }, 220);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [selection, phase, session, collage]);
}

function intersectArea(a: Rect, b: Rect): number {
  const r = intersect(a, b);
  return r ? area(r) : 0;
}

function Toolbars({
  rect,
  s,
  viewport,
  tools,
  mid,
  order,
  hidden,
  groups,
}: {
  rect: Rect;
  s: number;
  viewport: { width: number; height: number };
  /** 三组按钮各自的顺序（设置里可调）：绘制工具、识字翻译那一组、最右边那一组；可以有按钮组 */
  tools?: string[];
  mid?: string[];
  order?: TailAction[];
  /** 设置里藏起来的按钮 */
  hidden?: string[];
  /** 按钮组 */
  groups?: ToolbarGroup[];
}) {
  const { t } = useTranslation();
  const version = useEngineVersion(engine);
  const tool = useOverlay((x) => x.tool);
  const translating = useOverlay((x) => x.translating);
  const scanning = useOverlay((x) => x.scanning);
  const options = useOverlay((x) => x.options);
  const pixelsReady = useOverlay((x) => x.pixelsReady);
  const intent = useOverlay((x) => x.session?.intent ?? 'normal');
  const hasStructured = useOverlay((x) => !!x.structured);
  const multi = useOverlay((x) => x.multi);
  const collage = !!multi;
  const redacting = useRedactBusy();
  const usingImage = useOverlay(imageInUse);
  const session = useOverlay((x) => x.session);
  const profile = useRedactProfile(useSettings()?.capture ?? session?.settings, session?.sessionId);
  const chat = useChatRedact(pixelsReady ? pixels : null, profile.kinds, s, session, rect, multi);
  useEffect(() => () => cancelRedact(true), [session, rect, multi]);
  const barRef = useRef<HTMLDivElement>(null);
  const subRef = useRef<HTMLDivElement>(null);
  const bar = useElementSize(barRef, { width: 540, height: 40 });
  const picked0 = engine.selectedAnnotation;
  const hasSub = !!(tool ?? (picked0 ? toolOf(picked0) : null));
  const openGroup = useOverlay((x) => x.toolbarGroup);
  // 展开按钮组时二级条先让开，收起后是新的一条，要重新量：不然宽度一直是 0，二级条歪到按钮右边去
  const sub = useElementSize(subRef, { width: 300, height: 40 }, [hasSub, openGroup]);
  const showIntent = intent !== 'normal' && !engine.hasGroup(TRANSLATION_GROUP) && !hasStructured && !collage;
  const intentRef = useRef<HTMLDivElement>(null);
  // 去掉译文、退出拼图后它是重新出来的，也要重新量
  const intentSize = useElementSize(intentRef, { width: 170, height: 26 }, [showIntent]);
  const groupRef = useRef<HTMLDivElement>(null);
  const groupSize = useElementSize(groupRef, { width: 240, height: 40 }, [openGroup]);
  const recognize = useRecognizeHints(rect);
  // 拼图时画新框、拖框：工具条（固定在屏幕底下）和它上面那条先让开。只是看不见、点不到，不卸掉，不然拖到的位置就丢了
  const away = useOverlay((x) => !!x.multi && (x.phase === 'selecting' || x.frameDragging));
  const canUndoPick = useOverlay((x) => x.pickHistory.length > 0);
  const look = useSettings()?.capture.collage ?? get().session?.settings.collage;
  const clickable = useOverlay((x) => !isTextIntent(x.session?.intent) && x.session?.settings.detectWindows !== false);
  const collageRef = useRef<HTMLDivElement>(null);
  const collageSize = useElementSize(collageRef, { width: 520, height: 40 }, [collage, hasSub, openGroup]);

  const css = { x: rect.x / s, y: rect.y / s, width: rect.width / s, height: rect.height / s };
  // 用户拖过工具条：就停在拖到的地方（不再跟着选区走），换一次截图才回到自动摆放
  const sessionId = useOverlay((x) => x.session?.sessionId ?? 0);
  const [moved, setMoved] = useState<{ x: number; y: number; session: number } | null>(null);
  const docked = dockToolbar(bar, viewport);
  const auto = collage ? { ...docked, inside: false } : placeToolbar(css, bar, viewport);
  const pos =
    moved && moved.session === sessionId
      ? {
          x: Math.max(0, Math.min(moved.x, viewport.width - bar.width)),
          y: Math.max(0, Math.min(moved.y, viewport.height - bar.height)),
          inside: false,
        }
      : auto;
  // 工具条只在内容变了时重画（见下面的 useMemo），拖动的回调读的是最新位置，不能闭包住某一次的 pos
  const live = useRef({ pos, sessionId });
  live.current = { pos, sessionId };
  const dragBar = useRef((e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const { pos: p0, sessionId: sid } = live.current;
    const from = { x: e.clientX, y: e.clientY, bx: p0.x, by: p0.y };
    const move = (ev: PointerEvent) => setMoved({ x: from.bx + ev.clientX - from.x, y: from.by + ev.clientY - from.y, session: sid });
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      document.documentElement.removeAttribute('data-bar-drag');
    };
    document.documentElement.setAttribute('data-bar-drag', '');
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }).current;
  // 二级条放在工具条外侧。拼图时工具条在屏幕底下，都往上放（拖到顶上去了才往下）
  const above = collage ? pos.y >= 48 : !pos.inside && pos.y < css.y;

  let subY = above ? pos.y - 4 - sub.height : pos.y + bar.height + 4;
  if (subY + sub.height > viewport.height || subY < 0) subY = above ? pos.y + bar.height + 4 : pos.y - 4 - sub.height;
  // 按钮组展开的二级条：和工具的二级条一样放在工具条外侧，对准组按钮
  const group = openGroup ? groups?.find((g) => g.id === openGroup) : undefined;
  const groupAnchor = useGroupAnchor(barRef, group?.id ?? null);
  let groupY = above ? pos.y - 4 - groupSize.height : pos.y + bar.height + 4;
  if (groupY + groupSize.height > viewport.height || groupY < 0) groupY = above ? pos.y + bar.height + 4 : pos.y - 4 - groupSize.height;
  const groupX = Math.max(4, Math.min(pos.x + (groupAnchor ?? bar.width / 2) - groupSize.width / 2, viewport.width - groupSize.width - 4));

  const collageX = Math.max(4, Math.min(pos.x + bar.width / 2 - collageSize.width / 2, viewport.width - collageSize.width - 4));
  const collageY = above ? pos.y - 4 - collageSize.height : pos.y + bar.height + 4;

  // 选中了已有标注：二级工具条显示它的样式，改了直接作用到它身上
  const picked = engine.selectedAnnotation;
  const pickedTool = picked ? toolOf(picked) : null;
  const subTool = pickedTool ?? tool;
  // 二级条的中心对准对应的工具按钮，贴到屏幕边时再往里收
  const anchor = useToolAnchor(barRef, subTool);
  const subX = Math.max(4, Math.min(pos.x + (anchor ?? bar.width / 2) - sub.width / 2, viewport.width - sub.width - 4));
  const subOptions = picked && pickedTool ? engine.optionsOf(picked, options) : options;

  // 拖选区框、调大小时工具条只是跟着换位置，里面几十个按钮一个都没变。位置直接写到元素上（下面的副作用），
  // 工具条本身只在内容真的变了（换工具、撤销栈、按钮顺序、能不能点）时才重画 —— 165Hz 的屏上每帧只有 6ms，
  // 每动一下都把整条工具条重画一遍是拖动时最大的一笔开销。
  const barClass = clsx(pos.inside && 'cap-toolbar--inside');
  const canUndo = engine.canUndo || canUndoPick;
  const pickTool = (next: Tool | null) => {
    if (engine.text) engine.commitText();
    engine.select(null);
    set({ tool: next, cursorStyle: 'tool', toolbarGroup: null });
  };
  const groupIcons = recognize.icon ? { recognize: recognize.icon } : undefined;
  const groupHints = recognize.hints.length ? { recognize: true } : undefined;
  const groupDirect = recognize.direct
    ? { recognize: { action: recognize.direct, label: t('capture.structured.directTip', { name: t(`actions.${recognize.direct}`) }) } }
    : undefined;
  // 长截图、录制、表格、公式要一整块矩形，拼图时用不了
  const disabledActions = { translate: translating, qr: scanning, table: collage, formula: collage, longshot: collage, record: collage };
  // 截图时按识字、长截图的全局快捷键就是对这个选区做（见 capture-hotkey），提示上写用户现在设的键
  const ocrKey = useSettings()?.hotkeys.ocr ?? '';
  const longshotKey = useSettings()?.hotkeys.longshot ?? '';
  const hotkeys = { ocr: accelLabel(ocrKey), longshot: accelLabel(longshotKey) };
  const toolbar = useMemo(
    () => (
      <Toolbar
        ref={barRef}
        className={barClass}
        tool={tool}
        onTool={pickTool}
        groups={groups}
        openGroup={openGroup}
        onGroup={(id) => set({ toolbarGroup: id })}
        groupIcons={groupIcons}
        groupHints={groupHints}
        groupDirect={groupDirect}
        canUndo={canUndo}
        onUndo={undo}
        tools={tools}
        hidden={hidden}
        actions={[mid?.length ? mid : MID_ACTIONS, order?.length ? order : TAIL_ACTIONS]}
        onAction={onAction}
        disabledTools={{ mosaic: !pixelsReady }}
        disabledActions={disabledActions}
        activeAction={collage ? 'collage' : null}
        redacting={redacting}
        chatHint={chat.hint}
        hotkeys={hotkeys}
        maxWidth={viewport.width}
        onDragStart={dragBar}
      />
    ),
    // version：撤销栈、选中的标注变了工具条上的状态可能跟着变
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [barClass, tool, canUndo, tools, mid, order, groups, openGroup, recognize.icon, recognize.hints.length, recognize.direct, pixelsReady, translating, scanning, redacting, chat.hint, ocrKey, longshotKey, collage, version, viewport.width],
  );
  // 进出拼图时工具条要挪到屏幕底下 / 挪回选区旁边：滑过去，看得出它去了哪。别的时候跟着选区走，不能有过渡
  const wasCollage = useRef(collage);
  useLayoutEffect(() => {
    const el = barRef.current;
    if (!el || wasCollage.current === collage) return;
    wasCollage.current = collage;
    el.dataset.glide = '';
    const timer = window.setTimeout(() => delete el.dataset.glide, 260);
    return () => {
      window.clearTimeout(timer);
      delete el.dataset.glide;
    };
  }, [collage]);
  // 位置：重画之后、上屏之前写上去（重画不会动这个内联样式，但第一次出现时要有）
  useLayoutEffect(() => {
    const el = barRef.current;
    if (!el) return;
    el.style.transform = `translate(${pos.x}px, ${pos.y}px)`;
    // 磨砂玻璃的底图按工具条在屏幕上的位置对齐（capture.css 的 --gx / --gy）
    el.style.setProperty('--gx', `${pos.x}px`);
    el.style.setProperty('--gy', `${pos.y}px`);
  });
  return (
    <div className="cap-bars" data-docked={collage || undefined} data-low={(!collage && overToast(pos.y, bar.height, viewport.height)) || undefined} data-away={away || undefined}>
      {toolbar}
      {group && (
        <GroupBar
          ref={groupRef}
          style={{ transform: `translate(${groupX}px, ${groupY}px)`, ...glassAt(groupX, groupY) }}
          group={group}
          tool={tool}
          hidden={hidden}
          hints={chat.hint ? [...recognize.hints, 'mosaic'] : recognize.hints}
          disabledActions={disabledActions}
          activeAction={collage ? 'collage' : null}
          redacting={redacting}
          disabledTools={{ mosaic: !pixelsReady }}
          onTool={pickTool}
          onAction={onAction}
          onClose={() => set({ toolbarGroup: null })}
        />
      )}
      {subTool && !group && (
        <SubToolbar
          ref={subRef}
          className={sub.height > 56 ? 'an-subtoolbar--wrapped' : undefined}
          style={{ transform: `translate(${subX}px, ${subY}px)`, maxWidth: viewport.width - 8, ...glassAt(subX, subY) }}
          tool={subTool}
          options={subOptions}
          onChange={(o) => {
            // 选着一块框选的打码时点「涂抹」：是要接着涂，不是改这一块
            if (pickedTool === 'mosaic' && o.mosaic.shape === 'brush') pickTool('mosaic');
            else if (picked && pickedTool) engine.applyOptions(o);
            set({ options: o });
          }}
          redact={{ ...profile, hint: chat.hint, busy: redacting, disabled: (!pixelsReady || usingImage) && !redacting, onRun: () => void autoRedact(profile.kinds, chat.read) }}
          onSaveTemplate={saveCurrentTemplate}
        />
      )}
      {multi && look && !subTool && !group && (
        <CollageBar
          ref={collageRef}
          style={{ transform: `translate(${collageX}px, ${collageY}px)`, ...glassAt(collageX, collageY) }}
          frames={multi.frames}
          s={s}
          look={look}
          clickable={clickable}
          onLook={(patch) =>
            void useSettingsStore
              .getState()
              .update((d) => void Object.assign(d.capture.collage, patch))
              .catch(notify.error)
          }
        />
      )}
      <TranslationBar css={css} viewport={viewport} />
      <OriginalCompare rect={rect} s={s} viewport={viewport} />
      <TranslateLoading s={s} />
      {showIntent && (
        // 选区左上角是尺寸提示，这条提示靠右上角放；选区太窄就排在尺寸提示右边，不压在它上面
        <div
          ref={intentRef}
          className="cap-intent cn-glass-thin"
          style={{
            transform: `translate(${besideSizeHint(css, intentSize.width, viewport.width)}px, ${Math.max(0, css.y - 6 - intentSize.height)}px)`,
          }}
        >
          {t(`capture.intent.${intent}`)}
        </div>
      )}
    </div>
  );
}

export default function CaptureView() {
  const committed = useRef<HTMLCanvasElement>(null);
  const drafting = useRef<HTMLCanvasElement>(null);
  const session = useOverlay((x) => x.session);
  const phase = useOverlay((x) => x.phase);
  const selection = useOverlay((x) => x.selection);
  const codes = useOverlay((x) => x.codes);
  const structured = useOverlay((x) => x.structured);
  const recordPrep = useOverlay((x) => x.recordPrep);
  const recordQuiet = useOverlay((x) => x.recordQuiet);
  const recordGo = useOverlay((x) => x.recordGo);
  const glass = useOverlay((x) => x.glass);
  const shape = useOverlay((x) => x.shape);
  const multi = useOverlay((x) => x.multi);
  const collageSettings = useSettings()?.capture.collage;
  useStructureDetection();
  const hover = useOverlay((x) => x.hover);
  const cursorStyle = useOverlay((x) => x.cursorStyle);
  const tool = useOverlay((x) => x.tool);
  const options = useOverlay((x) => x.options);
  // 水印跟着选项走（开关、文字、字号…），画在标注层上一起导出
  useEffect(() => {
    engine.setWatermark(session ? watermarkOf(options.watermark, engine.scale) : null);
  }, [options.watermark, session]);
  // 选着打码的「模糊」：趁还没开始拖，先把选区里的算好
  const frost = !!session && tool === 'mosaic' && options.mosaic.mode === 'frost';
  useEffect(() => engine.expectFrost(frost), [frost]);
  const [windowSize, setViewport] = useState({ width: window.innerWidth, height: window.innerHeight });
  // 不截图时 macOS 上遮罩窗口缩成 1×1 点省内存，铺回整屏后的 resize 事件可能比第一帧晚到，
  // 会话期间按这块屏本身的大小排版
  const viewport = useMemo(
    () =>
      session
        ? { width: session.monitor.bounds.width / session.monitor.scaleFactor, height: session.monitor.bounds.height / session.monitor.scaleFactor }
        : windowSize,
    [session, windowSize],
  );

  useEffect(() => {
    engine.attach(committed.current, drafting.current);
  }, [session?.sessionId]);
  // 录制框外面不压暗：画出框的那截标注照样画、但淡一些，看得出不会录进去
  const ghost = recordPrep || phase === 'gif';
  useEffect(() => engine.setGhostOutside(ghost), [ghost]);

  useEffect(() => {
    const unsubs: Promise<() => void>[] = [
      on('capture-session-start', () => void startSession()),
      on('capture-session-end', endSession),
      on('capture-active-monitor', (p) => {
        if (p.sessionId !== get().session?.sessionId || p.monitorId === MONITOR_ID) return;
        activeElsewhere = p.monitorId;
        const phase = get().phase;
        if (p.monitorId !== null && (phase === 'detect' || phase === 'pressing')) set({ phase: 'passive', hover: null });
        if (p.monitorId === null && phase === 'passive') set({ phase: 'detect' });
      }),
      on('longshot-state', (p) => {
        if (!p.active) return;
        if (p.monitorId === MONITOR_ID) {
          set({ phase: 'longshot', selection: p.rect, multi: null, tool: null, longshot: null });
          engine.reset();
        } else set({ phase: 'longshot-other' });
      }),
      on('longshot-progress', (p) => set({ longshot: p })),
      on('gif-state', (p) => {
        if (!p.active) {
          // 录制中开的截图和录制前后脚结束：截图那次的会话已经收掉了，准备要用的是录制的
          if (p.prep && !get().session && recordingSession) set({ session: recordingSession });
          recordingSession = null;
          // 录完回到录制准备：录制框留着（Rust 已经把遮罩换回准备时的穿透），接着录 / 打开文件夹 / Esc 关掉
          if (p.prep && get().session) {
            if (p.monitorId === MONITOR_ID) {
              set({ phase: 'editing', selection: p.rect, gif: null, recordPrep: true, recordQuiet: true, recordGo: false, countdown: null, recordPanel: null, recordSwitchedAt: performance.now() });
            } else set({ phase: 'passive', recordQuiet: true });
          }
          return;
        }
        // 录制中开的截图结束了：截图那次的会话已经收掉，换回录制的
        if (!get().session && recordingSession) set({ session: recordingSession });
        recordingSession = null;
        if (p.monitorId === MONITOR_ID) {
          // 准备时画的演示标注、选着的演示工具都留着（录进去）。
          // 不压暗要重新记上：录制中开的截图把它清掉了，截完回来选区外面会一直黑着。
          // 摄像头框已经撤了：点了开始之后检测才回来的，别留着"摆位置"，录完回来它会拦住那一块的鼠标
          set({
            phase: 'gif',
            selection: p.rect,
            gif: null,
            recordPrep: false,
            recordQuiet: true,
            recordGo: false,
            countdown: null,
            recordPanel: null,
            cameraPlacing: false,
            recordSwitchedAt: performance.now(),
          });
        } else set({ phase: 'gif-other' });
      }),
      on('gif-progress', (p) => set({ gif: p })),
      // 录制准备：别的屏也不压暗（鼠标穿透 Rust 那边已经设好了）
      on('record-prep', (p) => {
        if (p.monitorId !== MONITOR_ID) set({ recordQuiet: p.active });
      }),
      on('record-prep-esc', (p) => onForwardedEsc(p.seq, p.foreground)),
      on('record-prep-start', (p) => onForwardedStart(p.seq)),
      on('record-camera', (ok) => {
        if (!ok) set({ cameraState: 'off' });
      }),
      on('capture-hotkey', (intent) => {
        // 录制中按热键由 Rust 直接开一次截图，不会转过来；转来的是换界面那一瞬间的，这里不理，更不能停掉录制
        if (get().phase === 'gif') return;
        // 遮罩打开时按 F2/F3：对当前选区直接长截图/识字（全局热键先被系统截走了，由 Rust 转发过来）。拼图时长截图做不了，finish 里会说
        if (intent !== 'normal' && get().phase === 'editing') void finish(intent);
      }),
    ];
    // 页面加载晚于热键时补上会话
    void startSession();
    const onResize = () => setViewport({ width: window.innerWidth, height: window.innerHeight });
    window.addEventListener('keydown', onPrepEscape, true);
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('resize', onResize);
    return () => {
      for (const u of unsubs) void u.then((fn) => fn());
      window.removeEventListener('keydown', onPrepEscape, true);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('resize', onResize);
    };
  }, []);

  const s = session?.monitor.scaleFactor ?? window.devicePixelRatio;
  const opacity =
    phase === 'longshot'
      ? 0.6
      : phase === 'gif'
        ? 0.35
      : isTextIntent(session?.intent)
        ? (session?.settings.ocrMaskOpacity ?? 0.2)
        : (session?.settings.maskOpacity ?? 0.4);
  const hole =
    phase === 'detect' || phase === 'pressing'
      ? hover
      : phase === 'selecting' || phase === 'editing' || phase === 'longshot' || phase === 'gif'
        ? selection
        : null;
  // 录制准备（这块屏或别的屏）：不压暗，录制只是框住一块，不打扰别的操作
  const showMask = phase !== 'longshot-other' && phase !== 'gif-other' && !recordQuiet;
  const frame = isTextIntent(session?.intent) ? session?.settings.ocrFrame : session?.settings.frame;
  const radius = phase === 'longshot' || phase === 'gif' ? 0 : (frame?.radius ?? 0);
  const frameWidth = frame?.width ?? 3;
  const frameSolid = (frame?.style ?? 'solid') === 'solid';
  const frameCorners = frame?.style === 'corners';
  const cfg = session?.settings;
  // 拼图时按下、画新框也还在编辑态里：工具条、标注这些不能卸掉
  const editing = phase === 'editing' || (!!multi && (phase === 'pressing' || phase === 'selecting'));
  // 圆角只是框的样子，几个框挨着、叠着时四个角没法都补上，拼图时一律直角
  const corner = multi ? 0 : radius;
  const look = collageSettings ?? cfg?.collage;
  const pw = session?.monitor.bounds.width ?? 1;
  const ph = session?.monitor.bounds.height ?? 1;

  return (
    <div
      className="cap-root"
      // 自动化测试读预选框用（几何，物理像素）
      data-hover={(phase === 'detect' || phase === 'pressing') && hover ? `${hover.x},${hover.y},${hover.width},${hover.height}` : undefined}
      data-phase={phase}
      // 工具条样式：扁平（默认）/ 半透明 / 磨砂玻璃（底图生成好了才有 data-glass-ready）
      data-toolbar-style={cfg?.toolbarStyle ?? 'flat'}
      data-glass-ready={glass ? '' : undefined}
      style={{
        // 只有框选时是十字；编辑时按工具：画笔、手绘马赛克是圆圈，文字是 I 形，挪动标注是四向箭头
        cursor: phase === 'editing' ? (cursorStyle === 'tool' ? toolCursor(tool, options) : cursorStyle) : phase === 'passive' ? 'default' : 'crosshair',
        ...frameVars(frame),
        ...(glass ? ({ '--cap-glass': `url(${glass})`, '--cap-vw': `${viewport.width}px`, '--cap-vh': `${viewport.height}px` } as React.CSSProperties) : null),
      }}
      onWheel={onWheel}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onDoubleClick={onDoubleClick}
      onContextMenu={onContextMenu}
    >
      {showMask &&
        (multi ? (
          <MultiMask frames={multi.frames} s={s} opacity={opacity} viewport={viewport} look={multi.frames.length > 1 && look ? look : null} />
        ) : (
          <Mask hole={hole} s={s} radius={radius} opacity={opacity} viewport={viewport} />
        ))}
      <canvas ref={committed} className="cap-canvas" width={pw} height={ph} />
      <canvas ref={drafting} className="cap-canvas" width={pw} height={ph} />

      {!multi && (phase === 'detect' || phase === 'pressing') && hover && (
        <>
          <FrameBox rect={hover} s={s} width={frameWidth + 0.5} radius={radius} solid={frameSolid} corners={frameCorners} inside />
          <SizeHint rect={hover} s={s} viewport={viewport} />
        </>
      )}
      {/* 拼图时单击会加进来的那个窗口：只描一圈细虚线，不提亮 —— 亮着的才是已经框住的 */}
      {multi && hover && (phase === 'editing' || phase === 'pressing') && (
        <div className="cap-candidate">
          <FrameBox rect={hover} s={s} width={2} radius={0} solid={false} inside />
        </div>
      )}
      {multi && multi.frames.length > 1 && (
        <div className="cap-others" style={{ '--cap-frame-width': `${THIN_FRAME}px` } as React.CSSProperties}>
          {multi.frames.map((f) =>
            f.id === multi.active ? null : f.shape ? (
              <ShapeOutline key={f.id} shape={f.shape} rect={f.rect} s={s} opacity={0} />
            ) : (
              <StillFrame key={f.id} rect={f.rect} s={s} width={THIN_FRAME} radius={0} solid />
            ),
          )}
        </div>
      )}
      {(phase === 'selecting' || editing) && selection && (
        <>
          {shape ? (
            // 拼图时轮廓外面由 MultiMask 压暗，这里只描线
            <ShapeOutline shape={shape} rect={selection} s={s} opacity={multi ? 0 : opacity} />
          ) : (
            <FrameBox rect={selection} s={s} width={frameWidth} radius={corner} solid={frameSolid} corners={frameCorners} />
          )}
          {/* 拖柄从开始拖选区就跟着显示，不是松手才冒出来。四角样式的框本身就是四个角，不再叠拖柄 */}
          {!frameCorners && !engine.drawing && !shape && (
            <Handles rect={selection} s={s} radius={corner} kind={recordPrep ? (cfg?.recordHandles ?? 'halfBar') : (frame?.handles ?? 'bar')} />
          )}
          <SizeHint
            rect={selection}
            s={s}
            viewport={viewport}
            interactive={phase === 'editing'}
            onRemove={phase === 'editing' && multi && multi.frames.length > 1 ? dropFrame : undefined}
          />
        </>
      )}
      {editing && selection && (
        <>
          <TranslationTextLayer s={s} />
          {/* 排在工具条前面：码正好在工具条底下时，小图标不能盖住按钮。录制准备时画面是活的、鼠标穿过去，图标点不到，不出 */}
          {!recordPrep && !codes && !multi && !tool && <AutoCodeBadges s={s} viewport={viewport} />}
          <div className="cap-text-layer">
            <SelectionOverlay engine={engine} displayScale={s} />
            <TextEditor engine={engine} displayScale={s} />
          </div>
          {recordPrep ? (
            <>
              {!recordGo && <EffectsPreview rect={selection} s={s} />}
              <KeyHud rect={selection} s={s} />
              <PrepEdges rect={selection} s={s} viewport={viewport} />
              <LiveDrawRegion s={s} viewport={viewport} report={(id, r) => setRegion(id, r, s)} />
              <RecordToolbar
                rect={selection}
                s={s}
                viewport={viewport}
                live={false}
                engine={engine}
                onStart={startRecording}
                onCancelCountdown={cancelCountdown}
                onExit={exitRecordPrep}
              />
              <MoveHandle rect={selection} s={s} viewport={viewport} />
              {!recordGo && <RecordHints rect={selection} s={s} viewport={viewport} />}
              {!recordGo && <CameraFrame rect={selection} s={s} />}
              <Countdown rect={selection} s={s} />
            </>
          ) : (
            <Toolbars
              rect={selection}
              s={s}
              viewport={viewport}
              tools={cfg?.toolbarTools}
              hidden={[
                ...(cfg?.toolbarHidden ?? []),
                ...(session?.recording ? ['record', 'longshot'] : []),
                // 长截图的热键发起的截图只框一块去滚，没有拼图的事
                ...(session?.intent === 'longshot' ? ['collage'] : []),
                // 没设置上传接口：上传按钮不放出来（点了也只能提示去设置）
                ...(cfg?.upload?.endpoint?.trim() ? [] : ['upload']),
              ]}
              mid={cfg?.toolbarActions}
              order={cfg?.toolbarOrder}
              groups={cfg?.toolbarGroups ?? DEFAULT_GROUPS}
            />
          )}
        </>
      )}
      {phase === 'detect' && <AutoCodeBadges s={s} viewport={viewport} />}
      {phase === 'editing' && selection && codes && (
        <CodeResults codes={codes} selection={multi ? unionOf(multi.frames) : selection} s={s} viewport={viewport} onClose={() => set({ codes: null })} onDone={cancel} />
      )}
      {phase === 'editing' && selection && structured && <StructuredResultLayer state={structured} selection={selection} s={s} viewport={viewport} />}
      {phase === 'longshot' && selection && <LongshotUI rect={selection} s={s} viewport={viewport} />}
      {phase === 'gif' && selection && (
        <>
          <GifUI rect={selection} s={s} />
          <RecordToolbar rect={selection} s={s} viewport={viewport} live engine={engine} onStart={() => {}} onCancelCountdown={() => {}} onExit={() => void gif.cancel()} />
          <MoveHandle rect={selection} s={s} viewport={viewport} />
          <KeyHud rect={selection} s={s} />
          <LiveDrawRegion s={s} viewport={viewport} report={(id, r) => setRegion(id, r, s)} />
          <LiveCapturable engine={engine} />
        </>
      )}
      <MagnifierLayer viewport={viewport} />
    </div>
  );
}

/**
 * 放大镜单独订阅鼠标位置：鼠标每动一下只重渲染它自己，不带着整个遮罩一起。
 */
function MagnifierLayer({ viewport }: { viewport: { width: number; height: number } }) {
  const session = useOverlay((x) => x.session);
  const phase = useOverlay((x) => x.phase);
  const cursor = useOverlay((x) => x.cursor);
  const pixelsReady = useOverlay((x) => x.pixelsReady);
  const colorFormat = useOverlay((x) => x.colorFormat);
  const shown = phase === 'detect' || phase === 'pressing' || phase === 'selecting';
  if (!shown || !cursor || !pixelsReady || !pixels || !session || session.settings.showMagnifier === false) return null;
  return (
    <Magnifier
      pixels={pixels}
      cursor={cursor}
      origin={{ x: session.monitor.bounds.x, y: session.monitor.bounds.y }}
      scale={session.monitor.scaleFactor}
      viewport={viewport}
      format={colorFormat}
      levelHint={phase === 'detect' && hasElementLevels(cursor)}
    />
  );
}

/** 鼠标下面除了窗口还有可选的界面元素（滚轮能切层级） */
function hasElementLevels(p: Point): boolean {
  const hit = windowsLocal.find((w) => contains(w.rect, p));
  return !!hit && elementCandidates(hit, p).length > 0;
}
