// 浮层类组件：Tooltip / 菜单 / 对话框 / 窗口内 toast。

import * as RadixContext from '@radix-ui/react-context-menu';
import * as RadixDialog from '@radix-ui/react-dialog';
import * as RadixDropdown from '@radix-ui/react-dropdown-menu';
import * as RadixTooltip from '@radix-ui/react-tooltip';
import clsx from 'clsx';
import { Check, CheckCircle2, Info, XCircle, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { create } from 'zustand';

import { shortcutLabel } from '@/lib/platform';
import { toastStay } from '@/lib/toast';

import { Button, Icon, TextField } from './controls';
import { legacyLook } from './legacyLook';

// ───────────────────────── Tooltip ─────────────────────────

export function TooltipProvider({ children }: { children: ReactNode }) {
  return (
    <RadixTooltip.Provider delayDuration={400} skipDelayDuration={200}>
      {children}
    </RadixTooltip.Provider>
  );
}

export function Tooltip({
  content,
  shortcut,
  side = 'bottom',
  children,
}: {
  content: ReactNode;
  shortcut?: string;
  side?: 'top' | 'bottom' | 'left' | 'right';
  children: ReactNode;
}) {
  return (
    <RadixTooltip.Root>
      <RadixTooltip.Trigger asChild>{children}</RadixTooltip.Trigger>
      <RadixTooltip.Portal>
        <RadixTooltip.Content className="cn-tooltip" side={side} sideOffset={6} collisionPadding={8}>
          {content}
          {shortcut && <span className="cn-tooltip__kbd">{shortcutLabel(shortcut)}</span>}
        </RadixTooltip.Content>
      </RadixTooltip.Portal>
    </RadixTooltip.Root>
  );
}

// ───────────────────────── 菜单 ─────────────────────────

export interface MenuItemSpec {
  label?: string;
  icon?: LucideIcon;
  shortcut?: string;
  danger?: boolean;
  disabled?: boolean;
  checked?: boolean;
  /** 单选列表（筛选这种）：照样显示图标，选中的那项文字变强调色、末尾一个勾 */
  selected?: boolean;
  /** 不是线性图标的（各家服务的标志）：放在 icon 的位置 */
  leading?: ReactNode;
  onSelect?: () => void;
  separator?: boolean;
  submenu?: MenuItemSpec[];
}

type Primitive = typeof RadixContext | typeof RadixDropdown;

const menuIcon = legacyLook ? 14 : 16;

function renderItems(P: Primitive, items: MenuItemSpec[]): ReactNode {
  return items.map((item, i) => {
    if (item.separator) return <P.Separator key={i} className="cn-menu__sep" />;
    if (item.submenu) {
      return (
        <P.Sub key={i}>
          <P.SubTrigger className="cn-menu__item">
            {item.icon && <Icon icon={item.icon} size={menuIcon} />}
            {item.label}
            <span className="cn-menu__shortcut">›</span>
          </P.SubTrigger>
          <P.Portal>
            <P.SubContent className="cn-menu" sideOffset={4}>
              {renderItems(P, item.submenu)}
            </P.SubContent>
          </P.Portal>
        </P.Sub>
      );
    }
    return (
      <P.Item
        key={i}
        className={clsx('cn-menu__item', item.danger && 'cn-menu__item--danger', item.selected && 'cn-menu__item--selected')}
        disabled={item.disabled}
        onSelect={item.onSelect}
      >
        {item.selected !== undefined ? (
          <>
            {item.icon && <Icon icon={item.icon} size={menuIcon} />}
            <span className="cn-menu__text">{item.label}</span>
            {item.selected && <Icon icon={Check} size={14} className="cn-menu__tick" />}
          </>
        ) : item.checked !== undefined ? (
          <span className="cn-menu__check">{item.checked ? '✓' : ''}</span>
        ) : (
          item.leading ?? (item.icon && <Icon icon={item.icon} size={menuIcon} />)
        )}
        {item.selected === undefined && item.label}
        {item.shortcut && <span className="cn-menu__shortcut">{shortcutLabel(item.shortcut)}</span>}
      </P.Item>
    );
  });
}

export function ContextMenu({
  items,
  children,
  onOpenChange,
  onClosed,
}: {
  items: MenuItemSpec[];
  children: ReactNode;
  onOpenChange?: (open: boolean) => void;
  /** 菜单收起后焦点交给调用方放（默认还给触发的元素） */
  onClosed?: () => void;
}) {
  return (
    <RadixContext.Root onOpenChange={onOpenChange}>
      <RadixContext.Trigger asChild>{children}</RadixContext.Trigger>
      <RadixContext.Portal>
        <RadixContext.Content
          className="cn-menu"
          collisionPadding={8}
          onCloseAutoFocus={
            onClosed
              ? (e) => {
                  e.preventDefault();
                  onClosed();
                }
              : undefined
          }
        >
          {renderItems(RadixContext, items)}
        </RadixContext.Content>
      </RadixContext.Portal>
    </RadixContext.Root>
  );
}

export function DropdownMenu({
  items,
  children,
  align = 'end',
  className,
  onCloseAutoFocus,
}: {
  items: MenuItemSpec[];
  children: ReactNode;
  align?: 'start' | 'center' | 'end';
  className?: string;
  /** 收起后焦点放哪（默认还给触发的按钮）；调 preventDefault() 自己放 */
  onCloseAutoFocus?: (e: Event) => void;
}) {
  return (
    <RadixDropdown.Root>
      <RadixDropdown.Trigger asChild>{children}</RadixDropdown.Trigger>
      <RadixDropdown.Portal>
        <RadixDropdown.Content className={clsx('cn-menu', className)} align={align} sideOffset={4} collisionPadding={8} onCloseAutoFocus={onCloseAutoFocus}>
          {renderItems(RadixDropdown, items)}
        </RadixDropdown.Content>
      </RadixDropdown.Portal>
    </RadixDropdown.Root>
  );
}

// ───────────────────────── 对话框 ─────────────────────────

interface DialogRequest {
  kind: 'confirm' | 'prompt';
  title: string;
  body?: string;
  confirmLabel?: string;
  danger?: boolean;
  initial?: string;
  placeholder?: string;
  resolve: (value: string | boolean | null) => void;
}

const useDialogStore = create<{ request: DialogRequest | null }>(() => ({ request: null }));
/** 弹出来之前焦点在哪：收起后还回去，不然用键盘的人按了取消，焦点就掉到页面最前面 */
let opener: Element | null = null;

export function confirmDialog(opts: { title: string; body?: string; confirmLabel?: string; danger?: boolean }): Promise<boolean> {
  opener = document.activeElement;
  return new Promise((resolve) => {
    useDialogStore.setState({
      request: { kind: 'confirm', ...opts, resolve: (v) => resolve(v === true) },
    });
  });
}

export function promptDialog(opts: { title: string; initial?: string; placeholder?: string; confirmLabel?: string }): Promise<string | null> {
  opener = document.activeElement;
  return new Promise((resolve) => {
    useDialogStore.setState({
      request: { kind: 'prompt', ...opts, resolve: (v) => resolve(typeof v === 'string' ? v : null) },
    });
  });
}

export function DialogHost() {
  const { t } = useTranslation();
  const request = useDialogStore((s) => s.request);
  const [text, setText] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (request?.kind === 'prompt') setText(request.initial ?? '');
  }, [request]);

  const close = (value: string | boolean | null) => {
    request?.resolve(value);
    useDialogStore.setState({ request: null });
  };

  return (
    <RadixDialog.Root open={!!request} onOpenChange={(open) => !open && close(null)}>
      <RadixDialog.Portal>
        <RadixDialog.Overlay className="cn-dialog-overlay" />
        <RadixDialog.Content
          className="cn-dialog"
          onOpenAutoFocus={(e) => {
            if (request?.kind === 'prompt') {
              e.preventDefault();
              setTimeout(() => inputRef.current?.select(), 0);
            }
          }}
          onCloseAutoFocus={(e) => {
            // 剪贴板面板自己管焦点，照旧
            if (legacyLook || !(opener instanceof HTMLElement) || !opener.isConnected) return;
            e.preventDefault();
            opener.focus();
          }}
        >
          <RadixDialog.Title className="cn-dialog__title">{request?.title}</RadixDialog.Title>
          {request?.body && <RadixDialog.Description className="cn-dialog__body">{request.body}</RadixDialog.Description>}
          {request?.kind === 'prompt' && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                close(text);
              }}
              className="cn-dialog__form"
            >
              <TextField ref={inputRef} value={text} placeholder={request.placeholder} onChange={(e) => setText(e.target.value)} />
            </form>
          )}
          <div className="cn-dialog__actions">
            <Button onClick={() => close(null)}>{t('common.cancel')}</Button>
            <Button
              variant={request?.danger ? 'danger' : 'primary'}
              onClick={() => close(request?.kind === 'prompt' ? text : true)}
            >
              {request?.confirmLabel ?? t('common.ok')}
            </Button>
          </div>
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
}

// ───────────────────────── 窗口内 toast ─────────────────────────

interface ToastItem {
  id: number;
  kind: 'success' | 'error' | 'info';
  message: string;
  leaving?: boolean;
}

const useToastStore = create<{ toasts: ToastItem[] }>(() => ({ toasts: [] }));
let toastSeq = 0;

function push(kind: ToastItem['kind'], message: string) {
  const id = ++toastSeq;
  useToastStore.setState((s) => ({ toasts: [...s.toasts.slice(-2), { id, kind, message }] }));
  const stay = toastStay(kind, message);
  setTimeout(() => {
    useToastStore.setState((s) => ({ toasts: s.toasts.map((t) => (t.id === id ? { ...t, leaving: true } : t)) }));
    setTimeout(() => useToastStore.setState((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })), 170);
  }, stay);
}

export const notify = {
  success: (m: string) => push('success', m),
  error: (m: unknown) => push('error', m instanceof Error ? m.message : String(m)),
  info: (m: string) => push('info', m),
};

const toastIcons = { success: CheckCircle2, error: XCircle, info: Info };

export function Toaster() {
  const toasts = useToastStore((s) => s.toasts);
  return (
    <div className="cn-toaster" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className={clsx('cn-toast', legacyLook && 'cn-glass', `cn-toast--${t.kind}`)} data-leaving={t.leaving || undefined}>
          <Icon icon={toastIcons[t.kind]} size={16} />
          <span>{t.message}</span>
        </div>
      ))}
    </div>
  );
}
