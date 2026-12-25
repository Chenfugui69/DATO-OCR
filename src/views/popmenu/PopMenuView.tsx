// 自己画的右键菜单（贴图用，见 popmenu.rs）：和程序别处一样的样子 —— 图标、快捷键、勾选、深浅色。
// 一排小操作（旋转、翻转）做成一行图标按钮，不占好几行。
// ↑↓ 选、回车确定、Esc 或点别处收起（点别处主要由 Rust 的 outside.rs 盯着，失焦是第二条路）。

import clsx from 'clsx';
import {
  AppWindow,
  ArrowDown,
  ArrowUp,
  ListOrdered,
  Pause,
  Play,
  TextQuote,
  Bot,
  Camera,
  Check,
  ClipboardList,
  Copy,
  Crop,
  History,
  ImageUp,
  KeyRound,
  ChevronDown,
  ClipboardPaste,
  ExternalLink,
  FolderInput,
  FolderOpen,
  StickyNote,
  Star,
  Tag,
  Trash2,
  Type,
  Power,
  ScrollText,
  Settings,
  Square,
  Timer,
  Eye,
  FlipHorizontal2,
  FlipVertical2,
  Languages,
  type LucideIcon,
  Maximize2,
  MousePointerClick,
  PenLine,
  Pin,
  RotateCcw,
  RotateCw,
  Save,
  ScanQrCode,
  ScanText,
  Sigma,
  Table2,
  TextSelect,
  X,
  XCircle,
} from 'lucide-react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import { useEvent } from '@/lib/events';
import { SHEET_ICONS } from '@/views/capture/sheetMenu';
import { popmenu } from '@/lib/ipc';
import { shortcutLabel } from '@/lib/platform';
import type { PopItem } from '@/lib/types';

const ICONS: Record<string, LucideIcon> = {
  copy: Copy,
  save: Save,
  ocr: ScanText,
  translate: Languages,
  qr: ScanQrCode,
  key: KeyRound,
  table: Table2,
  formula: Sigma,
  edit: PenLine,
  rotateCw: RotateCw,
  rotateCcw: RotateCcw,
  flipH: FlipHorizontal2,
  flipV: FlipVertical2,
  originalSize: Maximize2,
  opacity: Eye,
  clickThrough: MousePointerClick,
  onTop: Pin,
  close: X,
  closeAll: XCircle,
  copyText: TextSelect,
  // 贴图里表格的右键菜单
  ...SHEET_ICONS,
  // 托盘菜单（Windows，见 tray.rs 的 open_menu）
  stop: Square,
  capture: Crop,
  timer: Timer,
  instant: Camera,
  longshot: ScrollText,
  clipboard: ClipboardList,
  ai: Bot,
  pinImage: ImageUp,
  restore: History,
  window: AppWindow,
  settings: Settings,
  quit: Power,
  // 剪贴板卡片的右键菜单（见 clipboard-panel/actions.ts）
  paste: ClipboardPaste,
  pastePlain: Type,
  pinTop: Pin,
  star: Star,
  tag: Tag,
  note: StickyNote,
  folder: FolderInput,
  reveal: FolderOpen,
  link: ExternalLink,
  trash: Trash2,
  // 剪贴板：常用片段、暂停记录、顺序粘贴（卡片右键菜单、Windows 托盘菜单）
  snippet: TextQuote,
  moveUp: ArrowUp,
  moveDown: ArrowDown,
  pause: Pause,
  resume: Play,
  queue: ListOrdered,
};

/**
 * 菜单四周给阴影留的地方（CSS 像素）。要装得下下面 .pm-menu 的整个阴影（下方 6 + 18 = 24），
 * 装不下的话阴影在窗口边上被齐齐切断，菜单外面看着像套了一个方框
 */
const MARGIN = 24;

type Row = { it: PopItem; depth: number };

export default function PopMenuView() {
  const [items, setItems] = useState<PopItem[]>([]);
  const [active, setActive] = useState(-1);
  // 展开着的子菜单（"移动到分组"这种）：就地在下面展开，不另开一层
  const [open, setOpen] = useState<Set<string>>(() => new Set());
  const box = useRef<HTMLDivElement>(null);
  /** 现在画着的是第几个菜单。收起时带上：菜单开着时又弹了一个新的，旧的那次失焦迟到了也关不掉新的 */
  const seq = useRef(0);
  const close = useCallback(() => void popmenu.close(seq.current), []);

  useEffect(() => {
    void popmenu.items().then((p) => {
      if (!p) return;
      seq.current = p.seq;
      setItems(p.items);
    });
  }, []);
  useEvent('popmenu-items', (p) => {
    seq.current = p.seq;
    setItems(p.items);
    setActive(-1);
    setOpen(new Set());
  });

  // 量好大小再让 Rust 摆到鼠标那里显示（子菜单展开 / 收起后重新量）
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !items.length) return;
    const r = el.getBoundingClientRect();
    void popmenu.place(r.width + MARGIN * 2, r.height + MARGIN * 2, MARGIN);
  }, [items, open]);

  // 点别处：窗口失焦就收起
  useEffect(() => {
    const unlisten = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (!focused) close();
    });
    return () => void unlisten.then((fn) => fn());
  }, [close]);

  // 摊平成一行一行（展开的子菜单跟在它下面）
  const rows: Row[] = [];
  const walk = (list: PopItem[], depth: number) => {
    for (const it of list) {
      rows.push({ it, depth });
      if (it.kind === 'item' && it.submenu && open.has(it.id)) walk(it.submenu, depth + 1);
    }
  };
  walk(items, 0);

  const toggle = (id: string) =>
    setOpen((old) => {
      const next = new Set(old);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  const choose = (it: PopItem) => {
    if (it.kind !== 'item' || it.disabled) return;
    if (it.submenu) toggle(it.id);
    else void popmenu.pick(it.id);
  };

  const pickable = rows.map((r, i) => (r.it.kind === 'item' && !r.it.disabled ? i : -1)).filter((i) => i >= 0);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const cur = rows[active]?.it;
      if (e.key === 'Escape') close();
      else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const at = pickable.indexOf(active);
        const next = e.key === 'ArrowDown' ? pickable[(at + 1) % pickable.length] : pickable[(at - 1 + pickable.length) % pickable.length];
        if (next !== undefined) setActive(next);
      } else if (e.key === 'Enter' && cur) choose(cur);
      else if (e.key === 'ArrowRight' && cur?.kind === 'item' && cur.submenu && !open.has(cur.id)) toggle(cur.id);
      else if (e.key === 'ArrowLeft' && cur?.kind === 'item' && cur.submenu && open.has(cur.id)) toggle(cur.id);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  return (
    <div
      className="pm-root"
      style={{ padding: MARGIN }}
      onContextMenu={(e) => e.preventDefault()}
      onPointerDown={(e) => {
        // 按在四周留给阴影的那圈里：看着已经是菜单外面了
        if (!box.current?.contains(e.target as Node)) close();
      }}
    >
      <div ref={box} className="pm-menu" role="menu">
        {rows.map(({ it, depth }, i) => {
          if (it.kind === 'separator') return <div key={i} className="pm-sep" role="separator" />;
          if (it.kind === 'row') {
            return (
              <div key={i} className="pm-row" role="group" aria-label={it.label}>
                <span className="pm-row__label">{it.label}</span>
                {it.items.map((b) => {
                  const I = (b.icon && ICONS[b.icon]) || Copy;
                  return (
                    <button
                      key={b.id}
                      type="button"
                      className={clsx('pm-icon', b.text && 'pm-icon--text', b.on && 'is-on')}
                      title={b.label}
                      aria-label={b.label}
                      aria-pressed={b.on}
                      onClick={() => void popmenu.pick(b.id)}
                    >
                      {b.text ?? <I size={16} strokeWidth={1.75} />}
                    </button>
                  );
                })}
              </div>
            );
          }
          const I = it.icon ? ICONS[it.icon] : undefined;
          const expanded = !!it.submenu && open.has(it.id);
          return (
            <button
              key={it.id}
              type="button"
              role={it.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
              aria-checked={it.checked}
              aria-expanded={it.submenu ? expanded : undefined}
              className={clsx('pm-item', i === active && 'is-active', it.danger && 'pm-item--danger', depth > 0 && 'pm-item--sub', it.checked && 'is-checked')}
              disabled={it.disabled}
              onPointerEnter={() => setActive(i)}
              // 鼠标点的不拿焦点：Windows 上点开子菜单再按方向键，焦点框会留在刚点的那项上，和高亮的那项同时亮着
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => choose(it)}
            >
              {/* 有图标的：图标照画，勾上的末尾打勾；没图标的勾画在图标的位置 */}
              <span className="pm-item__icon">{I ? <I size={16} strokeWidth={1.75} /> : it.checked ? <Check size={14} strokeWidth={2} /> : null}</span>
              <span className="pm-item__label">{it.label}</span>
              {it.shortcut && <span className="pm-item__key">{shortcutLabel(it.shortcut)}</span>}
              {I && it.checked && <Check className="pm-item__tick" size={14} strokeWidth={2} />}
              {it.submenu && <ChevronDown className={clsx('pm-item__chev', expanded && 'is-open')} size={14} strokeWidth={2} />}
            </button>
          );
        })}
      </div>
      <style>{`
        html[data-view='popmenu'], html[data-view='popmenu'] body { background: transparent !important; overflow: hidden; }
        .pm-root { position: fixed; inset: 0; }
        /* 和程序里的菜单（ui.css 的 .cn-menu）一个样子，用同一套 --cn-menu-* 令牌。阴影不用那边的 --cn-shadow-float：
           它往下伸 68px，这个窗口四周只留了 MARGIN 24 */
        .pm-menu {
          display: inline-flex; flex-direction: column; min-width: 216px; padding: var(--cn-menu-pad);
          border-radius: var(--cn-menu-radius); background: var(--cn-menu-bg);
          box-shadow: 0 0 0 0.5px var(--cn-edge), 0 6px 18px rgba(16,17,20,0.18);
          font: var(--cn-text-body); color: var(--cn-label);
          /* 晚 1ms 才开始：菜单项一到就要量大小，那一刻动画还没起步，量到的是原大；不然量到的是缩小的样子，
             窗口跟着小一圈，右边和下边的阴影被切掉 */
          animation: pm-in 140ms cubic-bezier(0.2, 0.9, 0.3, 1.1) 1ms;
          transform-origin: var(--pm-origin, top left);
          user-select: none;
        }
        .pm-menu:empty { animation: none; }
        [data-theme='dark'] .pm-menu { box-shadow: 0 0 0 0.5px var(--cn-edge), 0 6px 18px rgba(0,0,0,0.4); }
        @keyframes pm-in { from { opacity: 0; transform: scale(0.96); } }
        .pm-item {
          display: flex; align-items: center; gap: var(--cn-menu-item-gap); height: var(--cn-menu-item-height); padding: 0 var(--cn-menu-item-pad);
          border: 0; border-radius: var(--cn-menu-item-radius); background: transparent; color: inherit; font: inherit; text-align: left; cursor: default;
          transition: background-color 80ms ease;
        }
        .pm-item.is-active:not(:disabled) { background: var(--cn-menu-active-bg); }
        .pm-item:active:not(:disabled) { background: var(--cn-control-hover); }
        .pm-item:disabled { opacity: 0.4; }
        /* 焦点框画在里面：上下两项紧挨着，画在外面会被下一项的底色盖掉一边 */
        .pm-item:focus-visible, .pm-icon:focus-visible { outline-offset: -2px; }
        .pm-item__icon { display: inline-grid; place-items: center; flex: none; width: 16px; color: var(--cn-label-secondary); }
        .pm-item__label { flex: 1; white-space: nowrap; }
        .pm-item__key { margin-left: 20px; font: var(--cn-text-callout); color: var(--cn-label-secondary); white-space: nowrap; }
        .pm-item--danger, .pm-item--danger .pm-item__icon { color: var(--cn-red); }
        .pm-item--danger.is-active:not(:disabled), .pm-item--danger.is-active:not(:disabled) .pm-item__icon { color: var(--cn-red-on-control); }
        /* 分组靠留白，不画线 */
        .pm-sep { height: var(--cn-menu-sep-height); flex: none; }
        .pm-item--sub { padding-left: 36px; }
        /* 勾上的：文字照常，主色只给末尾的对勾（没图标的给开头的对勾） */
        .pm-item__tick { margin-left: 14px; color: var(--cn-accent); flex: none; }
        .pm-item.is-checked .pm-item__icon:not(:has(~ .pm-item__tick)) { color: var(--cn-accent); }
        .pm-item__chev { margin-left: 14px; flex: none; color: var(--cn-label-secondary); transition: transform 160ms ease; }
        .pm-item__chev.is-open { transform: rotate(180deg); }
        /* 一行小按钮：名字和上下各项的文字对齐（10 + 16 + 10） */
        .pm-row { display: flex; align-items: center; gap: 2px; height: var(--cn-menu-item-height); padding: 0 4px 0 36px; }
        .pm-row__label { flex: 1; margin-right: 10px; white-space: nowrap; color: var(--cn-label-secondary); }
        .pm-icon {
          display: grid; place-items: center; width: 28px; height: 28px; border: 0; border-radius: var(--cn-menu-item-radius);
          background: transparent; color: var(--cn-label-secondary); cursor: default; transition: background-color 80ms ease;
        }
        .pm-icon:hover { background: var(--cn-control); color: var(--cn-label); }
        .pm-icon--text { width: auto; min-width: 36px; padding: 0 5px; font: 500 12px/1 var(--cn-font-sans); font-variant-numeric: tabular-nums; }
        .pm-icon.is-on { background: var(--cn-accent-subtle); color: var(--cn-accent-on-subtle); }
      `}</style>
    </div>
  );
}
