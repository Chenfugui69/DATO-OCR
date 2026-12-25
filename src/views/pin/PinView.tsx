// 贴图窗口（规格 02 §6，参照 Snipaste）：
// 左键拖动 · 滚轮缩放（以鼠标为锚点，10%–500%）· Ctrl+滚轮调不透明度（20%–100%）·
// 双击收成小圆点 / 恢复 · 右键菜单 · Esc 或中键关闭。
//
// 图片不在这里画：它是垫在网页下面的原生图层，和窗口同一帧变，缩放时鼠标底下的点才不会晃（pin_live.rs）。
// 位置、大小、不透明度、动画都由 Rust 管，变了发 `pin-state` 过来；这里只画上面的文字层、按钮、标记，
// 缩放途中先藏起来，停下再按最后的大小摆一次。图层挂不上时（`native` 为 false）才由这里画图。
//
// 图里有字的话可以直接拖选：鼠标第一次移上来时识别一遍，在图上铺一层透明文字（位置、大小和图上的字对齐），
// 在字上按下是选字，在空白处按下仍是拖动贴图。
//
// 鼠标移上来时右下角出一个半透明的小关闭按钮；图里看起来有表格 / 公式的话，关闭按钮左边再出一个一样不显眼的提示，
// 点一下：表格原位盖在图上、像 Excel 一样改（和截图里同一套），公式原位显示、能改 LaTeX。
// 右键菜单是自己画的（单独一个小窗口，见 popmenu.rs）：图标、快捷键、深浅色和程序别处一样。

import { getCurrentWindow } from '@tauri-apps/api/window';
import clsx from 'clsx';
import { Copy, FileSpreadsheet, MousePointerClick, PenLine, Sigma, Table2, X } from 'lucide-react';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { capture, ocr, pin, popmenu, reportError, system, totp } from '@/lib/ipc';
import { isMac, modKey, shotUrl, windowLabel } from '@/lib/platform';
import type { CaptureTables, LaidCell, PinCorner, PinInfo, PinState, PinText, PopItem } from '@/lib/types';
import type { PlacedFormula } from '@/views/capture/store';
import { Spinner } from '@/ui/controls';
import '@/views/capture/capture.css';
import { latexToMathml } from '@/views/capture/formulaRender';
import { TableSheet } from '@/views/capture/TableSheet';
import { splitFormula } from '@/views/ocr/StructuredResult';
import { tableGrid, toExcelText, toHtmlTable, type Cell } from '@/views/ocr/structured';

import { PinHud } from './PinHud';
import { listenPinWheel } from './pinWheel';

const LABEL = windowLabel();
/** 提示一律出在屏幕右下角，和后端报的「已复制」「已保存」在一起。出在贴图自己的窗口里，小贴图上字只剩半截、还把图盖住 */
const notify = {
  success: (message: string) => void system.toast('success', message).catch(() => undefined),
  error: (err: unknown) => void system.toast('error', err instanceof Error ? err.message : String(err)).catch(() => undefined),
};
/** 透明文字的字号 = 框高 × 这个比例（行高留一点给上下的空白） */
const TEXT_EM = 0.86;
const TEXT_FONT = `-apple-system, 'PingFang SC', 'Segoe UI', 'Microsoft YaHei UI', sans-serif`;
const MOD = isMac ? '⌘' : 'Ctrl+';

/**
 * 当前选中的文字。各段文字是一个个绝对定位的块，浏览器拼起来时段与段之间什么都不加
 * （「第一行第二行」连成一串），这里自己拼：同一行的段之间加空格，换了行加换行。
 */
function selectedText(texts: PinText[] | null): string {
  const sel = window.getSelection();
  if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return '';
  const range = sel.getRangeAt(0);
  const spans = [...document.querySelectorAll<HTMLElement>('.pin-text span[data-i]')];
  let out = '';
  let prev: PinText | null = null;
  for (const span of spans) {
    if (!range.intersectsNode(span)) continue;
    const box = texts?.[Number(span.dataset.i)];
    const full = span.textContent ?? '';
    const start = span.contains(range.startContainer) ? range.startOffset : 0;
    const end = span.contains(range.endContainer) ? range.endOffset : full.length;
    const part = full.slice(start, end);
    if (!part) continue;
    if (prev && box) {
      // 下一段的竖直中线落在上一段的高度范围里，就算同一行
      const mid = box.y + box.height / 2;
      out += mid > prev.y && mid < prev.y + prev.height ? ' ' : '\n';
    }
    out += part;
    prev = box ?? prev;
  }
  return out.trim() || sel.toString().trim();
}

/** 每段文字横向要拉伸多少才和图上的字一样宽：按 100px 字号量一次，跟缩放无关 */
function useTextFits(texts: PinText[] | null): number[] {
  return useMemo(() => {
    if (!texts) return [];
    const ctx = document.createElement('canvas').getContext('2d');
    if (!ctx) return texts.map(() => 1);
    ctx.font = `100px ${TEXT_FONT}`;
    return texts.map((b) => {
      const natural = (ctx.measureText(b.text).width * b.height * TEXT_EM) / 100;
      return natural > 0 ? b.width / natural : 1;
    });
  }, [texts]);
}

/** 认出来的格子 + 改过的字 → 导出用的一行行单元格 */
function toRows(cells: LaidCell[], texts: string[]): Cell[][] {
  const rows: Cell[][] = [];
  cells.forEach((c, i) => (rows[c.row] ??= []).push({ text: texts[i] ?? c.text, header: c.header, rowSpan: c.rowSpan, colSpan: c.colSpan }));
  return rows.filter(Boolean);
}

type Mode = { kind: 'table'; data: CaptureTables } | { kind: 'formula'; items: PlacedFormula[] };

/** 几张表连着导出：表和表之间空一行 */
const GAP_ROW: Cell[] = [{ text: '', header: false, rowSpan: 1, colSpan: 1 }];

/** 贴图上原位显示的一个公式：铺在它那块上，公式撑满（宽九成二、高八成），点一下改它的 LaTeX */
function PinFormula({
  latex,
  initial,
  box,
  background,
  color,
  editing,
  onPick,
}: {
  latex: string;
  /** 模型给的 MathML（LaTeX 转不了时先用它） */
  initial: string;
  box: { left: number; top: number; width: number; height: number };
  background: string;
  color: string;
  editing: boolean;
  onPick: () => void;
}) {
  const fresh = useMemo(() => latexToMathml(latex), [latex]);
  const lastGood = useRef('');
  if (fresh) lastGood.current = fresh;
  const mathml = fresh ?? (lastGood.current || initial);
  const math = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState(24);
  useLayoutEffect(() => {
    const el = math.current;
    if (!el) return;
    el.style.fontSize = '24px';
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height) return;
    const next = Math.min(200, Math.max(8, 24 * Math.min((box.width * 0.92) / r.width, (box.height * 0.8) / r.height)));
    el.style.fontSize = `${next}px`;
    setSize(next);
  }, [mathml, latex, box.width, box.height]);
  return (
    <div
      className="pin-formula"
      data-editing={editing || undefined}
      style={{ ...box, background, color }}
      onMouseDown={(e) => {
        e.stopPropagation();
        onPick();
      }}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      {mathml ? (
        <div ref={math} className="cap-inplace__math" style={{ fontSize: size }} dangerouslySetInnerHTML={{ __html: mathml }} />
      ) : (
        <div ref={math} className="cap-inplace__math cap-inplace__math--latex" style={{ fontSize: size }}>
          {latex}
        </div>
      )}
    </div>
  );
}

/** 右键菜单里不透明度那一排的几档（%） */
const OPACITY_STEPS = [30, 50, 70, 100];

/**
 * 图上铺的一层透明文字，鼠标直接选。按图片像素排一次就不动了，贴图多大由外面的 `transform: scale` 管：
 * 长图有几百段字，每缩放一下都重新排一遍的话会卡。
 */
const TextLayer = memo(function TextLayer({ texts, width, height, scaleX, scaleY }: { texts: PinText[]; width: number; height: number; scaleX: number; scaleY: number }) {
  const fits = useTextFits(texts);
  return (
    <div className="pin-text" style={{ width, height, transform: `scale(${scaleX}, ${scaleY})` }} aria-hidden={false}>
      {texts.map((b, i) => (
        <span
          key={i}
          data-i={i}
          style={{ left: b.x, top: b.y, height: b.height, fontSize: b.height * TEXT_EM, lineHeight: `${b.height}px`, transform: `scaleX(${fits[i] ?? 1})` }}
          // 在字上按下是选字：别让外层把它当成拖动窗口；双击选词，不收成小圆点
          onMouseDown={(e) => e.button === 0 && e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
        >
          {b.text}
        </span>
      ))}
    </div>
  );
});

export default function PinView() {
  const { t } = useTranslation();
  const [info, setInfo] = useState<PinInfo | null>(null);
  /** 停稳时的样子。缩放途中大小一直在变，这里不跟，停下来再更新一次 */
  const [view, setView] = useState<PinState | null>(null);
  const [zooming, setZooming] = useState(false);
  /** 最近一次收到的（缩放途中也更新），菜单要用 */
  const live = useRef<PinState | null>(null);
  const [onTop, setOnTop] = useState(true);
  /** 正在拖哪个角：鼠标指针一直保持那个角的样子 */
  const [dragCorner, setDragCorner] = useState<PinCorner | null>(null);
  const [texts, setTexts] = useState<PinText[] | null>(null);
  /** 旋转 / 翻转后图变了，地址加个版本号让 img 重新取 */
  const [imageVersion, setImageVersion] = useState(0);
  const textAsked = useRef(false);
  /** 图转过几次：转之前去问的字、表格，回来时图已经不是那张了，不要 */
  const turned = useRef(0);
  const root = useRef<HTMLDivElement>(null);
  /** 收到过几次 `pin-state`。去问 `pin_info` 的路上又来了新的，问回来的那份就是旧的，不能盖掉新的 */
  const heard = useRef(0);

  const apply = useCallback((p: PinState) => {
    live.current = p;
    setZooming(p.zooming);
    if (p.zooming) return;
    setView(p);
    setDragCorner(null);
  }, []);
  useEvent('pin-state', (p) => {
    heard.current += 1;
    apply(p);
  });
  // 表格 / 公式：看起来像哪个（右下角的提示）、正在认、认出来之后的样子
  const [hint, setHint] = useState<'table' | 'formula' | null>(null);
  const [busy, setBusy] = useState(false);
  const [mode, setMode] = useState<Mode | null>(null);
  const [cellTexts, setCellTexts] = useState<string[][]>([]);
  /** 每个公式现在的 LaTeX（能改） */
  const [latexes, setLatexes] = useState<string[]>([]);
  /** 正在改哪个公式的 LaTeX */
  const [editingLatex, setEditingLatex] = useState<number | null>(null);

  // 鼠标移上来才识别字、看是不是表格 / 公式：大多数贴图只是看一眼，不必每张都跑一遍
  const loadText = useCallback(() => {
    if (textAsked.current) return;
    textAsked.current = true;
    const mine = turned.current;
    const still = () => mine === turned.current;
    pin
      .text(LABEL)
      .then((x) => still() && setTexts(x))
      .catch(() => still() && setTexts([]));
    pin
      .detectStructure(LABEL)
      .then((x) => still() && setHint(x))
      .catch(() => still() && setHint(null));
  }, []);

  const copySelectedText = useCallback(async () => {
    const text = selectedText(texts);
    if (!text) return false;
    await capture.writeText(text);
    notify.success(t('pin.textCopied'));
    return true;
  }, [t, texts]);

  useEffect(() => {
    const load = () => {
      const before = heard.current;
      return pin.info(LABEL).then((i) => {
        setInfo(i);
        if (heard.current === before) apply(i.state);
      });
    };
    // 页面还没起来贴图就被关掉了，问不到是正常的：记日志就行，别在屏幕上弹
    load().catch((err) => reportError('pin-info', err));
    // 事件的订阅要走一趟才生效，这中间贴图可能已经被缩放过了：稍后再对一次
    const again = window.setTimeout(() => void load().catch(() => undefined), 400);
    return () => window.clearTimeout(again);
  }, [apply]);

  // 滚轮：macOS 在原生层就接走了，页面收不到；Windows 由页面报上去
  const loaded = info !== null && view !== null;
  useEffect(() => {
    const el = root.current;
    if (isMac || !loaded || !el) return;
    return listenPinWheel(el, (roll) => {
      if (roll.zoom) void pin.zoomBy(LABEL, roll.zoom, roll.direct).catch(() => undefined);
      if (roll.opacity) void pin.opacityBy(LABEL, roll.opacity).catch(() => undefined);
    });
  }, [loaded]);

  const close = useCallback(() => void pin.close(LABEL).catch(notify.error), []);

  /** 按住一个角：之后跟着鼠标改大小由 Rust 一帧帧做，这里只说是哪个角 */
  const onCornerDown = useCallback((corner: PinCorner, e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    setDragCorner(corner);
    void pin.resizeStart(LABEL, corner).catch(() => setDragCorner(null));
  }, []);

  // 识别二维码 / 条码：结果再弹一个菜单，点一项复制或打开
  const scanCodes = useCallback(async () => {
    const codes = await pin.scanCodes(LABEL);
    if (!codes.length) {
      void system.toast('info', t('capture.noCode'));
      return;
    }
    const items: PopItem[] = [];
    codeActions.current = {};
    codes.forEach((c, i) => {
      if (c.otp) {
        // 两步验证：里面是密钥，后端只给名字。不能复制，只能去主窗口添加；加过了的去看它
        const { token, entries, skipped } = c.otp;
        const have = entries.every((e) => e.duplicate);
        const name = entries.length > 1 ? t('totp.codeMany', { count: entries.length }) : (entries[0]?.issuer || entries[0]?.account || '');
        if (entries.length) {
          items.push({ kind: 'item', id: `code-otp-${i}`, label: `${t(have ? 'totp.pinView' : 'totp.pinAdd')}  ${name}`, icon: 'key' });
          codeActions.current[`code-otp-${i}`] = () => void totp.openImport(have ? null : token).catch(notify.error);
        } else {
          items.push({ kind: 'item', id: `code-otp-${i}`, label: skipped[0]?.reason ?? '', icon: 'key', disabled: true });
        }
        return;
      }
      const short = c.text.length > 42 ? `${c.text.slice(0, 42)}…` : c.text;
      items.push({ kind: 'item', id: `code-copy-${i}`, label: `${t('pin.copyCode')}  ${short}`, icon: 'copy' });
      codeActions.current[`code-copy-${i}`] = () =>
        void capture
          .writeText(c.text)
          .then(() => system.toast('success', t('capture.codeCopied')))
          .catch(notify.error);
      if (/^https?:\/\/\S+$/i.test(c.text.trim())) {
        items.push({ kind: 'item', id: `code-open-${i}`, label: `${t('capture.openLink')}  ${short}`, icon: 'qr' });
        codeActions.current[`code-open-${i}`] = () => void system.openUrl(c.text.trim()).catch(notify.error);
      }
    });
    await popmenu.open(LABEL, items);
  }, [t]);
  const codeActions = useRef<Record<string, () => void>>({});

  // 旋转 / 翻转：Rust 那边改图、按新尺寸以原来的中心为准摆好窗口
  const transform = useCallback(async (op: 'rotateCw' | 'rotateCcw' | 'flipH' | 'flipV') => {
    // 识别过的字、表格的位置不对了，先收起来
    setTexts(null);
    setMode(null);
    setHint(null);
    try {
      // 摆在哪、多大由 `pin-state` 说，这里只要新图的像素尺寸
      setInfo(await pin.transform(LABEL, op));
      setImageVersion((v) => v + 1);
    } finally {
      // 转好了再重新识别：转的时候鼠标多半已经回到贴图上了，不会再"移上来"一次
      turned.current += 1;
      textAsked.current = false;
      if (root.current?.matches(':hover')) loadText();
    }
  }, [loadText]);

  // ── 表格 / 公式 ──
  const openTable = useCallback(async () => {
    setBusy(true);
    const mine = turned.current;
    try {
      const data = await pin.table(LABEL);
      if (mine !== turned.current) return;
      setCellTexts(data.tables.map((x) => x.table.cells.map((c) => c.text)));
      setMode({ kind: 'table', data });
    } catch (err) {
      void system.toast('error', err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }, []);
  /** 公式：先找出像公式的几块（表格不算），每块分别交给 AI */
  const openFormula = useCallback(async () => {
    setBusy(true);
    const mine = turned.current;
    try {
      const found = await pin.formulaRegions(LABEL);
      const results = await Promise.allSettled(found.regions.map((r) => pin.structure(LABEL, 'formula', r.rect)));
      if (mine !== turned.current) return;
      const items = found.regions.flatMap((r, i) => {
        const res = results[i]!;
        return res.status === 'fulfilled' && res.value.trim() ? [{ ...r, text: res.value }] : [];
      });
      if (!items.length) {
        const failed = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
        throw failed ? failed.reason : new Error(t('capture.structured.formulaNotFound'));
      }
      setEditingLatex(null);
      setLatexes(items.map((f) => splitFormula(f.text).latex));
      setMode({ kind: 'formula', items });
    } catch (err) {
      void system.toast('error', err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }, [t]);
  const tableRows = useCallback(
    (data: CaptureTables) => data.tables.map((x, i) => toRows(x.table.cells, cellTexts[i] ?? [])),
    [cellTexts],
  );
  const copyTable = useCallback(() => {
    if (mode?.kind !== 'table') return;
    const all = tableRows(mode.data);
    void capture
      .writeRich(all.map((rows) => toExcelText(tableGrid(rows))).join('\n\n'), all.map((rows) => toHtmlTable(rows)).join('<br>'))
      .then(() => system.toast('success', t('ocr.structured.copied')))
      .catch(notify.error);
  }, [mode, tableRows, t]);
  const exportXlsx = useCallback(() => {
    if (mode?.kind !== 'table') return;
    void ocr
      .exportXlsx(tableRows(mode.data).flatMap((rows, i) => (i ? [GAP_ROW, ...rows] : rows)))
      .then((path) => {
        if (path) void system.toast('success', t('ocr.structured.exported'));
      })
      .catch(notify.error);
  }, [mode, tableRows, t]);
  const copyFormula = useCallback(
    (what: 'latex' | 'mathml') => {
      if (mode?.kind !== 'formula') return;
      const parts = what === 'latex' ? latexes : latexes.map((l, i) => latexToMathml(l) ?? splitFormula(mode.items[i]?.text ?? '').mathml);
      const value = parts.map((x) => x.trim()).filter(Boolean).join('\n\n');
      if (!value) return;
      void capture
        .writeText(value)
        .then(() => system.toast('success', t('ocr.structured.copied')))
        .catch(notify.error);
    },
    [mode, latexes, t],
  );

  // ── 右键菜单 ──
  const menuActions = useRef<Record<string, () => void>>({});
  /** 表格的右键菜单（TableSheet 给的）：选了哪项交回给它 */
  const sheetRun = useRef<((id: string) => void) | null>(null);
  const showMenu = useCallback(async () => {
    const win = getCurrentWindow();
    const hasText = !!selectedText(texts);
    menuActions.current = {
      copyText: () => void copySelectedText().catch(notify.error),
      copy: () => void pin.copy(LABEL).catch(notify.error),
      save: () => void pin.save(LABEL).catch(notify.error),
      ocr: () => void pin.ocr(LABEL, false).catch(notify.error),
      translate: () => void pin.ocr(LABEL, true).catch(notify.error),
      qr: () => void scanCodes().catch(notify.error),
      table: () => void openTable(),
      formula: () => void openFormula(),
      edit: () => void pin.edit(LABEL).catch(notify.error),
      rotateCw: () => void transform('rotateCw').catch(notify.error),
      rotateCcw: () => void transform('rotateCcw').catch(notify.error),
      flipH: () => void transform('flipH').catch(notify.error),
      flipV: () => void transform('flipV').catch(notify.error),
      originalSize: () => void pin.zoomTo(LABEL, 1).catch(notify.error),
      ...Object.fromEntries(OPACITY_STEPS.map((v) => [`opacity${v}`, () => void pin.setOpacity(LABEL, v / 100).catch(notify.error)])),
      // 鼠标穿透：点到贴图上等于点到它下面的窗口，贴图自己就收不到鼠标了，只能从托盘菜单关（图标会变样：Mac 变蓝，Windows 角上多一个橙点）
      clickThrough: () =>
        void pin
          .setThrough(LABEL, true)
          .then(() => system.toast('info', t('pin.clickThroughHint')))
          .catch(notify.error),
      onTop: () => {
        const next = !onTop;
        setOnTop(next);
        void win.setAlwaysOnTop(next);
      },
      close,
      closeAll: () => void pin.closeAll(),
    };
    const item = (id: string, label: string, extra: Partial<Extract<PopItem, { kind: 'item' }>> = {}): PopItem => ({ kind: 'item', id, label, icon: id, ...extra });
    const sep: PopItem = { kind: 'separator' };
    const percent = Math.round((live.current?.zoom ?? 1) * 100);
    const opacity = Math.round((live.current?.opacity ?? 1) * 100);
    const items: PopItem[] = [
      ...(hasText ? [item('copyText', t('pin.copyText'))] : []),
      item('copy', t('pin.copy'), { shortcut: `${MOD}C` }),
      item('save', t('pin.saveAs'), { shortcut: `${MOD}S` }),
      sep,
      item('ocr', t('pin.ocr')),
      item('translate', t('pin.translate')),
      item('qr', t('pin.scanCode')),
      item('table', t('actions.table')),
      item('formula', t('actions.formula')),
      item('edit', t('pin.edit')),
      {
        kind: 'row',
        label: t('pin.transform'),
        items: (['rotateCcw', 'rotateCw', 'flipH', 'flipV'] as const).map((id) => ({ id, icon: id, label: t(`pin.${id}`) })),
      },
      sep,
      // 平时画面上不写比例，想知道看这里
      item('originalSize', t('pin.originalSize'), live.current?.zoom === 1 ? { disabled: true } : { shortcut: `${percent}%` }),
      {
        kind: 'row',
        label: t('pin.opacity'),
        items: OPACITY_STEPS.map((v) => ({ id: `opacity${v}`, label: `${v}%`, text: `${v}%`, on: opacity === v })),
      },
      item('clickThrough', t('pin.clickThrough')),
      item('onTop', t('pin.alwaysOnTop'), { checked: onTop }),
      sep,
      item('close', t('pin.close'), { shortcut: 'Esc' }),
      item('closeAll', t('pin.closeAll'), { danger: true }),
    ];
    await popmenu.open(LABEL, items);
  }, [t, onTop, close, copySelectedText, texts, scanCodes, transform, openTable, openFormula]);
  useEvent('popmenu-select', (id) => {
    // 一次菜单只认一次选择：先取出来再清空，迟到 / 重复的选择事件不会再把上次菜单里的动作执行一遍
    const actions = menuActions.current;
    menuActions.current = {};
    if (id.startsWith('sheet:')) sheetRun.current?.(id);
    else (actions[id] ?? codeActions.current[id])?.();
  });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        // 表格 / 公式开着：先收起它们
        if (mode) setMode(null);
        else close();
      }
      // 选了字就复制字，没选就复制整张图
      else if (modKey(e) && e.key.toLowerCase() === 'c') {
        void copySelectedText()
          .then((copied) => (copied ? undefined : pin.copy(LABEL)))
          .catch(notify.error);
      } else if (modKey(e) && e.key.toLowerCase() === 's') void pin.save(LABEL).catch(notify.error);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [close, copySelectedText, mode]);

  if (!info || !view) return null;
  // 一个图片像素是几个 CSS 像素
  const k = view.width / info.width;
  const hintIcon = hint === 'formula' ? Sigma : Table2;
  const image = `${shotUrl(info.imageId)}?v=${imageVersion}`;
  // 图由页面画的时候跟着窗口走：窗口由 Rust 一次摆好，这里不用自己算大小
  const place = view.native
    ? { left: view.x, top: view.y, width: view.width, height: view.height }
    : { left: view.x, top: view.y, right: view.x, bottom: view.y };
  // 盖在图上的表格、公式跟着贴图一起变淡
  const frame: CSSProperties & { '--pin-opacity': number } = { ...place, '--pin-opacity': view.opacity };
  return (
    <div
      ref={root}
      className="pin-root"
      data-zooming={zooming || undefined}
      data-closing={view.closing || undefined}
      data-through={view.through || undefined}
      style={dragCorner ? { cursor: dragCorner === 'nw' || dragCorner === 'se' ? 'nwse-resize' : 'nesw-resize' } : undefined}
      onMouseDown={(e) => {
        if (e.button === 1) {
          e.preventDefault();
          close();
        } else if (e.button === 0 && e.detail === 1) {
          window.getSelection()?.removeAllRanges();
          void getCurrentWindow().startDragging();
        }
      }}
      onDoubleClick={() => void pin.setCollapsed(LABEL, !view.collapsed).catch(notify.error)}
      onContextMenu={(e) => {
        e.preventDefault();
        void showMenu();
      }}
    >
      {view.collapsed ? (
        // 圆点里的图也是原生图层画的，这里只画外面那圈白边
        <div className="pin-dot" style={{ left: view.x, top: view.y, width: view.width, height: view.height }}>
          {!view.native && <img src={image} alt="" draggable={false} />}
        </div>
      ) : (
        <div className="pin-frame" data-opaque={info.opaque || undefined} style={frame} onPointerEnter={loadText}>
          {!view.native && (
            <img
              className="pin-image"
              data-opaque={info.opaque || undefined}
              src={image}
              alt=""
              draggable={false}
              // 窗口是藏着建的，图解码好了才让 Rust 显示（之后再触发也没关系，只生效一次）。
              // 不能等 requestAnimationFrame：macOS 上藏着的网页不跑动画帧，回调永远不来，每次都要等满超时 1.5 秒
              onLoad={(e) => void e.currentTarget.decode().catch(() => undefined).then(() => pin.ready(LABEL))}
              onError={() => void pin.ready(LABEL)}
              style={{ opacity: view.opacity, imageRendering: k * window.devicePixelRatio >= 2 ? 'pixelated' : 'auto' }}
            />
          )}
          {!mode && texts && texts.length > 0 && <TextLayer texts={texts} width={info.width} height={info.height} scaleX={k} scaleY={view.height / info.height} />}
          {mode && (
            <div className="pin-over">
              {mode.kind === 'table'
                ? mode.data.tables.map((table, i) => (
                    <TableSheet
                      key={i}
                      data={table}
                      s={1 / k}
                      texts={cellTexts[i] ?? []}
                      onTexts={(next) => setCellTexts((prev) => prev.map((v, j) => (j === i ? next : v)))}
                      style={{ left: table.rect.x * k, top: table.rect.y * k, width: table.rect.width * k, height: table.rect.height * k }}
                      menuHost={(items, run) => {
                        sheetRun.current = run;
                        void popmenu.open(LABEL, items);
                      }}
                    />
                  ))
                : mode.items.map((f, i) => (
                    <PinFormula
                      key={i}
                      latex={latexes[i] ?? ''}
                      initial={splitFormula(f.text).mathml}
                      box={{ left: f.rect.x * k, top: f.rect.y * k, width: f.rect.width * k, height: f.rect.height * k }}
                      background={f.background}
                      color={f.color}
                      editing={editingLatex === i}
                      onPick={() => setEditingLatex(i)}
                    />
                  ))}
            </div>
          )}
          {mode?.kind === 'formula' && editingLatex !== null && (
            <textarea
              key={editingLatex}
              className="pin-formula__latex cn-selectable"
              value={latexes[editingLatex] ?? ''}
              spellCheck={false}
              autoFocus
              data-invalid={(!latexToMathml(latexes[editingLatex] ?? '') && !!latexes[editingLatex]?.trim()) || undefined}
              onChange={(e) => {
                const v = e.currentTarget.value;
                setLatexes((prev) => prev.map((x, j) => (j === editingLatex ? v : x)));
              }}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (e.key === 'Escape') setEditingLatex(null);
              }}
              onMouseDown={(e) => e.stopPropagation()}
            />
          )}
          {(['nw', 'ne', 'sw', 'se'] as const).map((c) => (
            <span
              key={c}
              className={`pin-corner pin-corner--${c}`}
              onPointerDown={(e) => onCornerDown(c, e)}
              onPointerUp={() => setDragCorner(null)}
              onPointerCancel={() => setDragCorner(null)}
              onMouseDown={(e) => e.stopPropagation()}
              onDoubleClick={(e) => e.stopPropagation()}
            />
          ))}
          {/* 鼠标移上来才出现：右下角关闭，左边是表格 / 公式的提示（开着时换成它们的几个操作） */}
          <div className="pin-actions" onMouseDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
            {mode?.kind === 'table' && (
              <>
                <PinButton icon={Copy} label={t('pin.copyTable')} onClick={copyTable} />
                <PinButton icon={FileSpreadsheet} label={t('pin.exportXlsx')} onClick={exportXlsx} />
                <PinButton icon={Table2} label={t('pin.exitTable')} on onClick={() => setMode(null)} />
              </>
            )}
            {mode?.kind === 'formula' && (
              <>
                <PinButton text="TeX" label={t('pin.copyLatex')} onClick={() => copyFormula('latex')} />
                <PinButton text="ML" label={t('pin.copyMathml')} onClick={() => copyFormula('mathml')} />
                <PinButton icon={PenLine} label={t('pin.editLatex')} on={editingLatex !== null} onClick={() => setEditingLatex((v) => (v === null ? 0 : null))} />
                <PinButton icon={Sigma} label={t('pin.exitFormula')} on onClick={() => setMode(null)} />
              </>
            )}
            {!mode && busy && (
              <span className="pin-btn" aria-label={t('pin.recognizing')}>
                <Spinner size={11} />
              </span>
            )}
            {!mode && !busy && hint && (
              <PinButton
                icon={hintIcon}
                label={hint === 'formula' ? t('pin.hintFormula') : t('pin.hintTable')}
                onClick={() => void (hint === 'formula' ? openFormula() : openTable())}
              />
            )}
            <PinButton icon={X} label={t('pin.close')} onClick={close} />
          </div>
        </div>
      )}
      {/* 穿透中的标记：不跟着贴图变透明，一直看得清；贴图太窄就只留图标 */}
      {view.through && !view.collapsed && (
        <div className="pin-through" style={{ left: view.x + 6, top: view.y + 6, maxWidth: Math.max(28, view.width - 12) }} title={t('pin.throughBadge')}>
          <MousePointerClick size={12} strokeWidth={1.8} />
          {view.width >= 140 && <span>{t('pin.throughBadge')}</span>}
        </div>
      )}
      <PinHud margin={info.margin} />
      <style>{`
        html[data-view='pin'], html[data-view='pin'] body { background: transparent !important; }
        /* 不做出现动画：贴图要原地、原样接替截图选区，一缩一放就成了"跳一下" */
        .pin-root { position: fixed; inset: 0; }
        .pin-through { position: absolute; z-index: 7; display: flex; align-items: center; gap: 5px; height: 22px; padding: 0 8px; border-radius: 11px; background: var(--cn-accent-solid); color: #fff; font: 500 12px/1 var(--cn-font-sans); white-space: nowrap; overflow: hidden; box-shadow: 0 2px 8px rgba(0,0,0,0.25); pointer-events: none; animation: pin-through-in 220ms var(--cn-ease-out); }
        .pin-through span { overflow: hidden; text-overflow: ellipsis; }
        @keyframes pin-through-in { from { opacity: 0; transform: translateY(-3px); } }
        .pin-root[data-closing] { opacity: 0; transition: opacity 120ms; }
        .pin-frame { position: absolute; line-height: 0; }
        .pin-image { position: absolute; inset: 0; display: block; width: 100%; height: 100%; transition: opacity 160ms; }
        /* 阴影要整个落在四周留的 12px 里，再大就会在窗口边上被齐齐切断。透明的图不画方框 */
        .pin-image[data-opaque] { box-shadow: 0 2px 9px rgba(0,0,0,0.28), 0 0 0 0.5px rgba(0,0,0,0.25); }
        /* 缩放途中只留读数：网页比窗口晚一两帧，上面的东西跟不上，露着会晃。停下来再淡入 */
        /* 文字层是透明的，淡不淡看不出来；长图的文字层有几千像素高，做过渡要给它单开一大块画布，所以不做 */
        .pin-frame > :not(.pin-corner, .pin-image, .pin-text) { transition: opacity 120ms; }
        .pin-root[data-zooming] .pin-frame > :not(.pin-corner, .pin-image) { opacity: 0; transition: none; pointer-events: none; }
        .pin-over { position: absolute; inset: 0; opacity: var(--pin-opacity, 1); pointer-events: none; }
        .pin-over > * { pointer-events: auto; }
        .pin-corner { position: absolute; z-index: 3; width: 14px; height: 14px; }
        .pin-corner--nw { left: -4px; top: -4px; cursor: nwse-resize; }
        .pin-corner--se { right: -4px; bottom: -4px; cursor: nwse-resize; }
        .pin-corner--ne { right: -4px; top: -4px; cursor: nesw-resize; }
        .pin-corner--sw { left: -4px; bottom: -4px; cursor: nesw-resize; }
        .pin-text { position: absolute; left: 0; top: 0; transform-origin: 0 0; pointer-events: none; line-height: 1; }
        .pin-text span { position: absolute; white-space: pre; transform-origin: 0 0; color: transparent; font-family: ${TEXT_FONT}; cursor: text; pointer-events: auto; user-select: text; -webkit-user-select: text; }
        .pin-text span::selection { background: color-mix(in srgb, var(--cn-accent) 32%, transparent); color: transparent; }
        .pin-root:not([data-zooming], [data-through]) .pin-frame[data-opaque]:hover { box-shadow: 0 0 0 1px var(--cn-accent); }
        /* 读数：浮在任意图片上，深浅主题用同一套；实一点的深底，不描边、不用毛玻璃（窗口是透明的，玻璃只会发灰） */
        .pin-hud { position: absolute; z-index: 8; height: 24px; padding: 0 10px; border-radius: 12px; background: rgba(16,17,20,0.72); color: #fff; font: 600 12px/24px var(--cn-font-sans); font-variant-numeric: tabular-nums; white-space: nowrap; pointer-events: none; opacity: 0; transition: opacity 160ms ease-in; }
        .pin-hud[data-on] { opacity: 1; transition: opacity 80ms ease-out; }
        [data-reduced-motion='true'] .pin-hud { transition: none; }
        .pin-dot { position: absolute; border-radius: 50%; overflow: hidden; box-shadow: 0 2px 8px rgba(0,0,0,0.35), 0 0 0 2px #fff; }
        .pin-dot img { width: 100%; height: 100%; object-fit: cover; }
        /* 右下角的小按钮：半透明、不显眼，鼠标在贴图上才出现。间距 8 是给可点范围留的，见 .pin-btn::after */
        .pin-actions { position: absolute; right: 5px; bottom: 5px; z-index: 6; display: flex; gap: 8px; line-height: 1; opacity: 0; pointer-events: none; transition: opacity 140ms var(--cn-ease-out); }
        /* 穿透之后收不到"鼠标移走了"，悬停的样子会一直留着：按钮收起来 */
        .pin-root:not([data-zooming], [data-through]) .pin-frame:hover .pin-actions { opacity: 1; pointer-events: auto; }
        .pin-btn { position: relative; display: inline-grid; place-items: center; min-width: 20px; height: 20px; padding: 0 4px; border: 0; border-radius: 10px; background: rgba(0,0,0,0.38); color: rgba(255,255,255,0.88); font: 600 12px/1 var(--cn-font-sans); cursor: pointer; opacity: 0.72; transition: opacity 120ms, background 120ms; }
        /* 看着是 20，点得到的是 28：左、上多放，右、下少放，不然会盖住右下角拖着改大小的那个角。
           左右加起来正好是按钮的间距，相邻两个不会互相盖住 */
        .pin-btn::after { content: ''; position: absolute; inset: -6px -2px -2px -6px; }
        .pin-btn:hover { opacity: 1; background: rgba(0,0,0,0.62); }
        .pin-btn[data-on] { opacity: 1; background: var(--cn-accent-solid); }
        .pin-formula { position: absolute; display: grid; place-items: center; overflow: hidden; line-height: normal; }
        .pin-formula__latex { position: absolute; left: 4px; right: 4px; bottom: 4px; height: 34px; padding: 4px 6px; border: 0; border-radius: 6px; resize: none; outline: none; font: 12px/1.4 'Cascadia Mono', Consolas, ui-monospace, monospace; color: var(--cn-label); background: var(--cn-bg-elevated); box-shadow: 0 0 0 1.5px var(--cn-accent); }
        .pin-formula__latex[data-invalid] { color: var(--cn-red); }
      `}</style>
    </div>
  );
}

function PinButton({ icon: I, text, label, on, onClick }: { icon?: typeof X; text?: string; label: string; on?: boolean; onClick: () => void }) {
  return (
    <button type="button" className={clsx('pin-btn')} data-on={on || undefined} title={label} aria-label={label} onClick={onClick}>
      {I ? <I size={12} strokeWidth={2.2} /> : text}
    </button>
  );
}
