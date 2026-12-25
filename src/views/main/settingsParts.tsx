// 设置页的公共部件（多端同步页也用分组和行）。
//
// 每组一块浅灰底，组里没有描边、没有分隔线；行高 44，短的两项并一行（Grid）。
// 说明分两种：desc 一直显示，只给「现在的状态、出错的原因、路径、不看会出事的后果」，最多一行；
// 别的长说明都给 hint，收进标题后面的「?」里。搜索时 hint 直接写出来，搜得到、也看得出为什么命中。

import * as RadixDialog from '@radix-ui/react-dialog';
import * as Popover from '@radix-ui/react-popover';
import clsx from 'clsx';
import { ChevronDown, CircleHelp } from 'lucide-react';
import { createContext, useContext, useEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import type { Settings } from '@/lib/types';
import { Button, Slider } from '@/ui/controls';
import { ScrollArea } from '@/ui/ScrollArea';

import type { Section } from './settings/sections';

export type SetSettings = (mutate: (d: Settings) => void) => void;
/** 每个分类页拿到的东西 */
export interface SettingsPageProps {
  settings: Settings;
  set: SetSettings;
}

/** 这一页是哪个分类。不在设置里（多端同步页）是 null */
export const SettingsSectionContext = createContext<Section | null>(null);
/** 正在搜索：所有分类都画出来，说明直接写出来，折叠的都展开 */
export const SettingsSearchingContext = createContext(false);
/** 跳到设置里的另一组（组名见 settings/sections.ts） */
export const SettingsJumpContext = createContext<(id: string) => void>(() => undefined);

/**
 * 一组设置。`action` 放在标题右边（恢复默认、添加）；`hint` 是标题后面的「?」；`note` 写在灰底下面，只给不看会出事的话。
 * 整个分类只有一组时不写 title。`bare`：里面的东西自己有底色（多端同步的加入申请那种一条一块），不再垫灰底。
 * `search` 是标题里没有、但也该搜得到的字。
 */
export function Group({
  id,
  title,
  hint,
  action,
  note,
  search,
  bare,
  children,
}: {
  id: string;
  title?: string;
  hint?: ReactNode;
  action?: ReactNode;
  note?: ReactNode;
  search?: string;
  bare?: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const section = useContext(SettingsSectionContext);
  const searching = useContext(SettingsSearchingContext);
  const sectionName = section ? t(`settings.section.${section}`) : '';
  // 搜索时各个分类排在一起，标题带上分类名才看得出是哪一类下面的
  const shown = searching && title !== sectionName ? [sectionName, title].filter(Boolean).join(' · ') : title;
  return (
    <section
      className="set-group"
      id={`set-${id}`}
      data-section={section ?? undefined}
      data-title={title}
      data-search={[sectionName, title, search].filter(Boolean).join(' ')}
    >
      {(shown || action) && (
        <div className="set-group__head">
          {shown && <h2 className="set-group__title">{shown}</h2>}
          {hint && !searching && <Hint>{hint}</Hint>}
          {action && <div className="set-group__action">{action}</div>}
        </div>
      )}
      <div className={clsx('set-rows', bare && 'set-rows--bare')}>{children}</div>
      {/* 搜索时「?」里的话写在灰底下面，和行一样对上了才留 */}
      {hint && searching && (
        <p className="set-note" data-item>
          {hint}
        </p>
      )}
      {note && <p className="set-note">{note}</p>}
    </section>
  );
}

interface LabelProps {
  title: ReactNode;
  desc?: ReactNode;
  hint?: ReactNode;
}

/** 标题的最后一个词：西文是最后一个单词，中日韩是最后两个字 */
const LAST_WORD = /(?:[!-\u024f]+|.{1,2})$/su;

function RowLabel({ title, desc, hint }: LabelProps) {
  const searching = useContext(SettingsSearchingContext);
  const folded = hint && !searching;
  // 「?」和最后一个词粘在一起：标题正好占满一行时，带着那个词一起折下去，不会剩它自己占一行
  const tail = folded && typeof title === 'string' ? (LAST_WORD.exec(title)?.[0] ?? '') : '';
  return (
    <div className="set-row__label">
      <div className="set-row__title">
        {typeof title === 'string' && tail ? title.slice(0, -tail.length) : title}
        {folded && (
          <span className="set-row__tail">
            {tail}
            <Hint>{hint}</Hint>
          </span>
        )}
      </div>
      {desc && <div className="set-row__desc">{desc}</div>}
      {hint && searching && <div className="set-row__desc">{hint}</div>}
    </div>
  );
}

/** 一行：左边标题，右边控件。`search` 是这一行管着、但标题和说明里没写出来的字（合并的行、收进弹窗的东西） */
export function Row({ title, desc, hint, search, children }: LabelProps & { search?: string; children?: ReactNode }) {
  return (
    <div className="set-row" data-search={search}>
      <RowLabel title={title} desc={desc} hint={hint} />
      {children && <div className="set-row__control">{children}</div>}
    </div>
  );
}

/** 竖着排的一行：标题（右边可以带控件），下面一大块内容 */
export function Block({ title, desc, hint, search, control, children }: LabelProps & { search?: string; control?: ReactNode; children: ReactNode }) {
  return (
    <div className="set-row set-row--stack" data-search={search}>
      {control ? (
        <div className="set-row__top">
          <RowLabel title={title} desc={desc} hint={hint} />
          <div className="set-row__control">{control}</div>
        </div>
      ) : (
        <RowLabel title={title} desc={desc} hint={hint} />
      )}
      {children}
    </div>
  );
}

/** 大标题下面的一句话（这一页怎么用）。搜索时各个分类连着排，不写 */
export function PageIntro({ children }: { children: ReactNode }) {
  const searching = useContext(SettingsSearchingContext);
  return searching ? null : <p className="settings__sub">{children}</p>;
}

/** 页尾的一行小字。搜索时也不写 */
export function PageNote({ children }: { children: ReactNode }) {
  const searching = useContext(SettingsSearchingContext);
  return searching ? null : <p className="set-note set-note--page">{children}</p>;
}

/** 两栏：放开关、滑块这种短的行。窄到放不下两栏时自动变成一栏 */
export function Grid({ children }: { children: ReactNode }) {
  return <div className="set-grid">{children}</div>;
}

/** 收起来的一段，平时用不到的放这里。搜索时自动展开 */
export function More({ label, children }: { label: string; children: ReactNode }) {
  const searching = useContext(SettingsSearchingContext);
  const [open, setOpen] = useState(false);
  return (
    <div className="set-more">
      {!searching && (
        <button type="button" className="set-more__head" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          {label}
          <Chevron open={open} />
        </button>
      )}
      {(open || searching) && children}
    </div>
  );
}

/** 展开 / 收起的小箭头 */
export function Chevron({ open }: { open: boolean }) {
  return <ChevronDown className="set-chevron" size={14} strokeWidth={2} data-open={open || undefined} aria-hidden />;
}

/** 指针移开后过这么久才收：够从「?」挪到说明上去，说明里的字可以慢慢看 */
const HINT_LEAVE_MS = 140;

/**
 * 标题后面的「?」：停一下、点一下、键盘走到上面按回车都能看，Esc 或点别处收起。
 * 点开的不会因为指针移走就收。不抢焦点：按着 Tab 往下走时位置不丢。
 */
export function Hint({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const pinned = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const later = (next: boolean, ms: number) => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setOpen(next), ms);
  };
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const change = (next: boolean) => {
    window.clearTimeout(timer.current);
    pinned.current = next;
    setOpen(next);
  };
  const leave = () => {
    if (!pinned.current) later(false, HINT_LEAVE_MS);
  };
  return (
    <Popover.Root open={open} onOpenChange={change}>
      <Popover.Trigger asChild>
        <button
          type="button"
          className="set-hint"
          // 说明只有字时直接当名字：读屏不用打开就能念出来
          aria-label={typeof children === 'string' ? children : t('settings.page.hint')}
          onPointerEnter={(e) => e.pointerType === 'mouse' && !open && later(true, 250)}
          onPointerLeave={leave}
          onClick={(e) => {
            // 悬停已经打开了：这一下是把它留住，不是关掉
            if (open && !pinned.current) {
              e.preventDefault();
              change(true);
            }
          }}
        >
          <CircleHelp size={14} strokeWidth={2} aria-hidden />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          className="cn-popover set-hint__pop"
          // 从「?」往右展开：右边多半是空的，不去盖左边那一列标题
          align="start"
          alignOffset={-16}
          sideOffset={6}
          collisionPadding={12}
          onOpenAutoFocus={(e) => e.preventDefault()}
          onCloseAutoFocus={(e) => e.preventDefault()}
          onPointerEnter={() => window.clearTimeout(timer.current)}
          onPointerLeave={leave}
        >
          {children}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}

/**
 * 数值加滑块。拖着时只改界面上的数，松手才存：每动一格都存的话，整份设置要写一次盘、再广播给所有窗口。
 * 要边拖边看效果的（翻译面板的预览、按钮样式）传 `live`。
 */
export function ValueSlider({
  value,
  min,
  max,
  step,
  format = String,
  live,
  label,
  onChange,
}: {
  value: number;
  min: number;
  max: number;
  step?: number;
  format?: (v: number) => string;
  live?: boolean;
  label?: string;
  onChange: (v: number) => void;
}) {
  const [draft, setDraft] = useState<number | null>(null);
  // 存好了、或者别处改了：以设置里的为准
  useEffect(() => setDraft(null), [value]);
  const shown = draft ?? value;
  return (
    <>
      <span className="set-row__value cn-numeric">{format(shown)}</span>
      <Slider
        value={shown}
        min={min}
        max={max}
        step={step}
        label={label}
        onChange={(v) => (live ? onChange(v) : setDraft(v))}
        onCommit={(v) => {
          setDraft(null);
          if (!live && v !== value) onChange(v);
        }}
      />
    </>
  );
}

/** 一排能点选好几个的小标签 */
export function Chips<T extends string>({
  options,
  value,
  onChange,
  disabled,
  label,
}: {
  options: { value: T; label: string; title?: string }[];
  value: readonly string[];
  onChange: (next: T[]) => void;
  disabled?: boolean;
  label?: string;
}) {
  return (
    <div className="set-chips" role="group" aria-label={label}>
      {options.map((o) => {
        const on = value.includes(o.value);
        return (
          <button
            key={o.value}
            type="button"
            className="set-chip"
            aria-pressed={on}
            data-on={on || undefined}
            title={o.title}
            disabled={disabled}
            // 按 options 的顺序存，不按点的先后
            onClick={() => onChange(options.map((x) => x.value).filter((v) => (v === o.value ? !on : value.includes(v))))}
          >
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/**
 * 设置里的弹窗：要填的东西多（图床、AI 服务、翻译源、快捷提问）时放这里，不摊在页面上。
 * 头尾固定，中间滚动。没有「取消」：里面的东西和页面上一样，改了就存。
 * 输入框是失焦才存的，所以不管怎么关（完成、Esc、点外面）都先让它失焦，最后一格才不会丢。
 */
export function SettingsDialog({
  open,
  onClose,
  title,
  icon,
  extra,
  footer,
  initialFocus,
  returnTo,
  busy,
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  icon?: ReactNode;
  /** 标题右边（启用开关这种） */
  extra?: ReactNode;
  /** 底下一行的左边（删除、测试） */
  footer?: ReactNode;
  /** 打开时光标放在哪（新加服务时的密钥框）。不给就停在弹窗上，不替用户选一格 */
  initialFocus?: RefObject<HTMLElement | null>;
  /** 关掉后焦点放哪。不给就还给打开它的那个按钮；从菜单里打开的、关掉后那一行换了的要自己给 */
  returnTo?: () => HTMLElement | null | undefined;
  /** 正在等最后一格存完（密钥要等系统的钥匙串）：「完成」上转圈 */
  busy?: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const content = useRef<HTMLDivElement>(null);
  /** 从哪个按钮打开的：关掉后焦点还给它，用键盘的人接着往下走 */
  const opener = useRef<Element | null>(null);
  /**
   * 正要去的那一格。填完一格点下一格（或按 Tab）时，前一格一失焦就存，存完那一格会重建、旁边的提醒会消失；
   * Radix 看到弹窗里有东西被拿掉、而焦点这一刻正好谁都不在，就把焦点收到弹窗上，接着打的字全丢。这里再送回去。
   * 拿掉几样它就收几次，都在同一轮里，所以过了这一轮才忘掉；用户自己点弹窗的空白处不受影响
   */
  const heading = useRef<Element | null>(null);
  const close = () => {
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    onClose();
  };
  return (
    <RadixDialog.Root open={open} onOpenChange={(o) => !o && close()}>
      <RadixDialog.Portal>
        <RadixDialog.Overlay className="cn-dialog-overlay" />
        <RadixDialog.Content
          ref={content}
          className="cn-dialog set-dialog"
          aria-describedby={undefined}
          onBlur={(e) => {
            if (!e.relatedTarget || e.relatedTarget === content.current) return;
            heading.current = e.relatedTarget;
            window.setTimeout(() => (heading.current = null));
          }}
          onFocus={(e) => {
            const to = heading.current;
            if (e.target === content.current && to instanceof HTMLElement && e.target.contains(to)) to.focus();
          }}
          onEscapeKeyDown={(e) => {
            // 输入法里按 Esc 是取消拼音；搜索框里有字时先清掉字。都不关弹窗
            const at = document.activeElement;
            const typed = at instanceof HTMLInputElement && at.closest('.cn-field--search') ? at.value : '';
            if (e.isComposing || e.keyCode === 229 || typed) e.preventDefault();
          }}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            opener.current = document.activeElement;
            (initialFocus?.current ?? content.current)?.focus();
          }}
          onCloseAutoFocus={(e) => {
            e.preventDefault();
            const to = returnTo ? returnTo() : opener.current;
            if (to instanceof HTMLElement && to.isConnected) to.focus();
          }}
        >
          <header className="set-dialog__head">
            {icon}
            <RadixDialog.Title className="set-dialog__title">{title}</RadixDialog.Title>
            {extra}
          </header>
          <ScrollArea edges="both" watch className="set-dialog__body">
            {/* 从搜索结果里点开的：弹窗里还是平时的样子，说明收在「?」里 */}
            <SettingsSearchingContext.Provider value={false}>{children}</SettingsSearchingContext.Provider>
          </ScrollArea>
          <footer className="set-dialog__foot">
            {footer}
            <span className="page__spacer" />
            <Button variant="primary" loading={busy} onClick={close}>
              {t('settings.page.done')}
            </Button>
          </footer>
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
}
