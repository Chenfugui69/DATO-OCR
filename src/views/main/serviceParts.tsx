// AI 服务、翻译源、快捷提问共用的列表：一行一个，点开在弹窗里设置（SettingsDialog），加到十个也只是十行。
//
// 键盘：Tab 只在列表里停一行（和它的开关），↑ ↓ 换行，回车打开，Delete 删除；鼠标点整行都能打开，右键有菜单。
// 能排序的列表按住左边的把手拖：被拖的那行跟着指针走，别的行让开，松手才真正换顺序。

import clsx from 'clsx';
import { ChevronRight, GripVertical } from 'lucide-react';
import { createContext, useContext, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { Icon, Switch } from '@/ui/controls';
import { ContextMenu, type MenuItemSpec } from '@/ui/overlays';

import { Hint, SettingsSearchingContext } from './settingsParts';

const rowButton = (id: string): HTMLElement | null => document.querySelector(`[data-svc="${CSS.escape(id)}"] .svc__main`);

/**
 * 弹窗关掉、删掉一行之后焦点放哪：那一行还在就是它，没了就去挨着的那一行，一行都没有去「添加」。
 * 不管的话焦点会掉到页面最前面，用键盘的人得从头 Tab 一遍。
 */
export function useRowFocus(ids: string[], fallback: RefObject<HTMLElement>) {
  const neighbour = useRef('');
  const due = useRef(false);
  const back = (id: string) => rowButton(id) ?? rowButton(neighbour.current) ?? fallback.current;
  /** 要删掉这一行了：记下它的邻居，等列表少了这一行再把焦点放过去 */
  const leave = (id: string) => {
    const at = ids.indexOf(id);
    neighbour.current = ids[at + 1] ?? ids[at - 1] ?? '';
    due.current = true;
  };
  useEffect(() => {
    if (!due.current) return;
    due.current = false;
    (rowButton(neighbour.current) ?? fallback.current)?.focus();
  }, [ids.length, fallback]);
  return { back, leave };
}

/** Tab 停在哪一行。null = 不管（搜索时有的行藏着，停在藏着的行上就进不来了） */
const StopContext = createContext<string | null>(null);

/** 一组这样的行。`ids` 按显示的顺序；`listRef` 给拖动排序用 */
export function ServiceList({ ids, listRef, children }: { ids: string[]; listRef?: RefObject<HTMLDivElement>; children: ReactNode }) {
  const searching = useContext(SettingsSearchingContext);
  const [at, setAt] = useState<string | null>(null);
  const stop = at && ids.includes(at) ? at : (ids[0] ?? null);
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (!step || !target.matches('.svc__main')) return;
    e.preventDefault();
    const rows = [...e.currentTarget.querySelectorAll<HTMLElement>('.svc:not(.set-miss) .svc__main')];
    rows[rows.indexOf(target) + step]?.focus();
  };
  return (
    <div
      ref={listRef}
      className="svc-list"
      onKeyDown={onKeyDown}
      onFocus={(e) => setAt((e.target as HTMLElement).closest<HTMLElement>('[data-svc]')?.dataset.svc ?? null)}
    >
      <StopContext.Provider value={searching ? null : stop}>{children}</StopContext.Provider>
    </div>
  );
}

export interface ServiceRowProps {
  id: string;
  name: string;
  logo?: ReactNode;
  /** 排序的把手 */
  grip?: ReactNode;
  /** 名字后面的「默认」 */
  badge?: string;
  /** 名字右边的一句灰字，占满剩下的宽度（快捷提问的内容） */
  text?: string;
  /** 右边写现在的状态；`todo` 是还差一步没配好，用主色 */
  state?: ReactNode;
  /** 鼠标停在这一行上时的提示：出错的原因长，右边那句放不下会被截断 */
  tip?: string;
  todo?: boolean;
  enabled?: boolean;
  onToggle?: (v: boolean) => void;
  onOpen: () => void;
  onRemove?: () => void;
  /** 右键菜单 */
  menu: MenuItemSpec[];
  /** 名字里没写出来、但也该搜得到的字 */
  search?: string;
}

export function ServiceRow({ id, name, logo, grip, badge, text, state, tip, todo, enabled = true, onToggle, onOpen, onRemove, menu, search }: ServiceRowProps) {
  const stop = useContext(StopContext);
  const tabIndex = stop === null || stop === id ? 0 : -1;
  const main = useRef<HTMLButtonElement>(null);
  // 菜单里选的那一项等菜单收好、焦点回到这一行之后再做：直接做的话，菜单收起时会把焦点从刚打开的弹窗里抢回来
  const picked = useRef<(() => void) | undefined>(undefined);
  const items = menu.map((item) => (item.onSelect ? { ...item, onSelect: () => void (picked.current = item.onSelect) } : item));
  return (
    <ContextMenu
      items={items}
      onClosed={() => {
        main.current?.focus();
        const run = picked.current;
        picked.current = undefined;
        run?.();
      }}
    >
      <div className={clsx('svc', !enabled && 'is-off')} data-svc={id} data-search={search}>
        {grip}
        {logo && <span className="svc__logo">{logo}</span>}
        {/* 整行都点得到（::after 铺满），开关和把手浮在上面：开关不能套在按钮里 */}
        <button
          ref={main}
          type="button"
          className="svc__main"
          title={tip}
          tabIndex={tabIndex}
          onClick={onOpen}
          onKeyDown={(e) => {
            if (onRemove && (e.key === 'Delete' || e.key === 'Backspace')) {
              e.preventDefault();
              onRemove();
            }
          }}
        >
          {name}
        </button>
        {badge && <span className="svc__badge">{badge}</span>}
        {text !== undefined && <span className="svc__text">{text}</span>}
        <span className="svc__state" data-todo={todo || undefined}>
          {state}
        </span>
        {onToggle && <Switch checked={enabled} label={name} tabIndex={tabIndex} onChange={onToggle} />}
        <Icon icon={ChevronRight} size={16} className="svc__open" />
      </div>
    </ContextMenu>
  );
}

/** 列表行左边的把手。搜索时有的行藏着，排不了序，不显示 */
export function Grip({ id, sort }: { id: string; sort: ReturnType<typeof useRowSort> }) {
  const { t } = useTranslation();
  const stop = useContext(StopContext);
  if (useContext(SettingsSearchingContext)) return null;
  return (
    <button
      type="button"
      className="svc__grip"
      tabIndex={stop === null || stop === id ? 0 : -1}
      title={t('settings.translate.dragSort')}
      aria-label={t('settings.translate.dragSort')}
      onPointerDown={(e) => sort.drag(e, id)}
      onKeyDown={(e) => {
        if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
        e.preventDefault();
        sort.move(id, e.key === 'ArrowUp' ? -1 : 1, e.currentTarget);
      }}
    >
      <GripVertical size={14} strokeWidth={2} />
    </button>
  );
}

/** 松手后滑到位要多久，和 main.css 里 .svc 的过渡一致 */
const SETTLE_MS = 160;
const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));

/**
 * 按住把手拖动排序。拖着时只改每行的 transform，不进 React：松手、滑到位之后才把新顺序交出去。
 * 靠的是每行一样高（.svc 固定 48，名字长了省略不折行）。
 */
export function useRowSort(ids: string[], onSort: (ids: string[]) => void) {
  const listRef = useRef<HTMLDivElement>(null);
  const moved = (from: number, to: number) => {
    const next = [...ids];
    next.splice(to, 0, ...next.splice(from, 1));
    return next;
  };

  /** 把手上按 ↑ ↓ */
  const move = (id: string, step: number, grip: HTMLElement) => {
    const from = ids.indexOf(id);
    const to = from + step;
    if (from < 0 || to < 0 || to >= ids.length) return;
    flushSync(() => onSort(moved(from, to)));
    // 这一行换了位置，浏览器会让它失去焦点：接着按还得有反应
    grip.focus();
  };

  const drag = (e: PointerEvent<HTMLElement>, id: string) => {
    const list = listRef.current;
    const from = ids.indexOf(id);
    if (e.button !== 0 || !list || from < 0 || list.dataset.sorting !== undefined) return;
    e.preventDefault();
    const grip = e.currentTarget;
    grip.setPointerCapture(e.pointerId);
    const rows = [...list.querySelectorAll<HTMLElement>('.svc')];
    const row = rows[from]!;
    const height = row.offsetHeight;
    // 拖到一半滚了页面，也要跟着指针走
    const scroller = list.closest('.settings-main');
    const startY = e.clientY + (scroller?.scrollTop ?? 0);
    let to = from;
    list.dataset.sorting = '';
    row.dataset.dragging = '';
    const onMove = (ev: globalThis.PointerEvent) => {
      const y = ev.clientY + (scroller?.scrollTop ?? 0);
      const dy = clamp(y - startY, -from * height, (rows.length - 1 - from) * height);
      row.style.transform = `translateY(${dy}px)`;
      to = from + Math.round(dy / height);
      rows.forEach((other, i) => {
        if (i === from) return;
        const shift = i > from && i <= to ? -height : i < from && i >= to ? height : 0;
        other.style.transform = shift ? `translateY(${shift}px)` : '';
      });
    };
    const finish = (ev: globalThis.PointerEvent) => {
      grip.removeEventListener('pointermove', onMove);
      grip.removeEventListener('pointerup', finish);
      grip.removeEventListener('pointercancel', finish);
      if (ev.type === 'pointercancel') {
        to = from;
        for (const r of rows) if (r !== row) r.style.transform = '';
      }
      row.dataset.dragging = 'settle';
      row.style.transform = `translateY(${(to - from) * height}px)`;
      window.setTimeout(() => {
        // 先关掉过渡、换好顺序，再把位移清掉，同一帧里做完，看不出接缝
        delete list.dataset.sorting;
        if (to !== from && list.isConnected) flushSync(() => onSort(moved(from, to)));
        for (const r of rows) r.style.transform = '';
        delete row.dataset.dragging;
      }, SETTLE_MS);
    };
    grip.addEventListener('pointermove', onMove);
    grip.addEventListener('pointerup', finish);
    grip.addEventListener('pointercancel', finish);
  };
  return { listRef, drag, move };
}

/** 弹窗里要填的一项：左边名字（长的说明收进「?」），右边输入框占满，下面一行小字（出错时换成红字） */
export function Field({ label, hint, note, error, children }: { label: string; hint?: ReactNode; note?: ReactNode; error?: ReactNode; children: ReactNode }) {
  return (
    <div className="svc-field">
      <div className="svc-field__label">
        {label}
        {hint && <Hint>{hint}</Hint>}
      </div>
      <div className="svc-field__body">
        <div className="svc-field__control">{children}</div>
        {(error || note) && <div className={error ? 'set-row__error' : 'set-row__desc'}>{error || note}</div>}
      </div>
    </div>
  );
}
