// 两步验证：一行一个，默认盖着，点一下就复制，点眼睛才显示。
//
// 键盘：Tab 只在列表里停一行，↑ ↓ 换行，回车复制，空格显示 / 盖住，F2 改名，Delete 删除，⌥↑ ⌥↓ 换位置。
// 页面上没有密钥；验证码也只有点开的那几条（见 TotpCode.tsx）。

import './totp.css';

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ArrowDown, ArrowUp, ChevronDown, Copy, Ellipsis, Eye, EyeOff, Image as ImageIcon, KeyRound, Keyboard, PencilLine, Plus, RotateCcw, ScanQrCode, Trash2, Upload } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { totp } from '@/lib/ipc';
import type { OtpFailed, OtpFound, OtpScan, TotpAccount, TotpCode, TotpList } from '@/lib/types';
import { Button, EmptyState, IconButton, Spinner } from '@/ui/controls';
import { ContextMenu, DropdownMenu, Tooltip, confirmDialog, notify, type MenuItemSpec } from '@/ui/overlays';

import { PageSearch } from './PageSearch';
import { Digits, Ring, ringProps, useRings, useTotpCodes } from './TotpCode';
import { EditDialog, FailedDialog, ImportDialog, ManualDialog, useBackupDialogs } from './TotpDialogs';
import { ImagesHint, useTotpImages, useWhy } from './TotpImages';
import { daysLeft, initialOf, matches, moved, nameOf, reasonsOf } from './totpText';
import { BarTitle, PageTitle } from './PageTitle';
import { useHeadEdge } from './useHeadEdge';

const EMPTY: TotpList = { items: [], trash: [], refused: false, backup: 'ok' };

const TOTP_KEY = ['totp'];

/** `scan` 的 `failed`：从图片里认的才有，没认出来的几张 */
type Open = { kind: 'scan'; scan: OtpScan; failed?: OtpFailed[] } | { kind: 'failed'; failed: OtpFailed[] } | { kind: 'manual' } | { kind: 'edit'; account: TotpAccount };

/** `request`：从截图、贴图里点了「添加」跳过来的（扫到的那份的编号）。每次都是新对象，连着两次也认得出 */
export function TotpPage({ request }: { request: { token: string } | null }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  // 每次进来都重新拉：不在这一页时，从设置里恢复备份、截图里添加，那条事件没人接
  const query = useQuery({ queryKey: TOTP_KEY, queryFn: () => totp.list(), refetchOnMount: 'always' });
  const refresh = () => void qc.invalidateQueries({ queryKey: TOTP_KEY });
  /** 钥匙串没给密钥时点的「重试」：要让后端马上再问一次，不能只是重拉 */
  const [retrying, setRetrying] = useState(false);
  const retry = () => {
    setRetrying(true);
    void totp
      .list(true)
      .then((list) => qc.setQueryData<TotpList>(TOTP_KEY, list), notify.error)
      .finally(() => setRetrying(false));
  };
  useEvent('totp-changed', refresh);
  const { items, trash, refused, backup } = query.data ?? EMPTY;
  const [keyword, setKeyword] = useState('');
  const shown = useMemo(() => (keyword.trim() ? items.filter((a) => matches(a, keyword.trim())) : items), [items, keyword]);
  const [open, setOpen] = useState<Open>();
  const [scanning, setScanning] = useState(false);
  const backups = useBackupDialogs();

  const pageRef = useRef<HTMLElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  useHeadEdge(pageRef, barRef, bodyRef);
  useRings(bodyRef);

  // 点开看的那几条。删掉的、锁上的不再问
  const [revealed, setRevealed] = useState<number[]>([]);
  const codes = useTotpCodes(items.filter((a) => a.kind === 'totp' && !a.locked && revealed.includes(a.id)).map((a) => a.id));
  /** 按次数的：点「下一个」拿到的那一个，留到离开这一页 */
  const [once, setOnce] = useState<Record<number, TotpCode>>({});

  useEffect(() => {
    if (!request) return;
    totp.draft(request.token).then((scan) => setOpen({ kind: 'scan', scan }), notify.error);
  }, [request]);

  const scanScreen = () => {
    if (scanning) return;
    setScanning(true);
    totp
      .scanScreen()
      .then((scan) => (scan ? setOpen({ kind: 'scan', scan }) : notify.info(t('totp.scanNone'))), notify.error)
      .finally(() => setScanning(false));
  };

  // 从图片里认：拖进来、选图片、粘贴。确认框开着时又拖来的并进同一份；开着别的弹窗时不收
  const why = useWhy();
  const scan = open?.kind === 'scan' ? open : undefined;
  const found = ({ scan: got, failed }: OtpFound) => {
    if (got) {
      setOpen({ kind: 'scan', scan: got, failed });
      return;
    }
    const reasons = reasonsOf(failed);
    // 都是一个原因就说一句；确认框开着时也只说一句，不能把它换掉
    if (reasons.length > 1 && !scan) setOpen({ kind: 'failed', failed });
    else notify.info(why(reasons[0] ?? 'noCode'));
  };
  const images = useTotpImages({ token: scan?.scan.token ?? null, blocked: scanning || (!!open && !scan) || !!backups.dialog, onFound: found });

  const toggle = (id: number) => setRevealed((ids) => (ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id]));
  const copy = (id: number) => void totp.copy(id).then(() => notify.success(t('totp.copied')), notify.error);
  const next = (id: number) => void totp.next(id).then((code) => setOnce((all) => ({ ...all, [id]: code })), notify.error);
  const move = (id: number, step: number) => {
    const from = items.findIndex((a) => a.id === id);
    const to = from + step;
    if (from < 0 || to < 0 || to >= items.length) return;
    const list = moved(items, from, to);
    // 先在页面上换好再存：等后端回来再动，连着按时会一顿一顿
    qc.setQueryData<TotpList>(TOTP_KEY, (d) => d && { ...d, items: list });
    void totp.reorder(list.map((a) => a.id)).catch((err: unknown) => {
      notify.error(err);
      refresh();
    });
  };
  const remove = async (a: TotpAccount) => {
    const name = nameOf(a) || t('totp.unnamed');
    if (!(await confirmDialog({ title: t('totp.deleteTitle', { name }), body: t('totp.deleteBody', { name }), confirmLabel: t('common.delete'), danger: true }))) return;
    await totp.remove(a.id).catch(notify.error);
  };

  const head = { title: t('nav.totp'), count: items.length > 0 && t('totp.count', { count: items.length }) };
  const addMenu: MenuItemSpec[] = [
    { label: t('totp.scan'), icon: ScanQrCode, onSelect: scanScreen },
    { label: t('totp.pickImages'), icon: ImageIcon, onSelect: images.pick },
    { label: t('totp.manual'), icon: Keyboard, onSelect: () => setOpen({ kind: 'manual' }) },
    { separator: true },
    { label: t('totp.restore'), icon: RotateCcw, onSelect: backups.restoreBackup },
    { label: t('totp.export'), icon: Upload, disabled: !items.some((a) => !a.locked), onSelect: backups.exportBackup },
  ];
  const addLater = useAfterMenu(addMenu);
  const locked = items.filter((a) => a.locked).length;
  const rows = {
    revealed,
    codes,
    once,
    movable: !keyword.trim(),
    total: items.length,
    toggle,
    copy,
    next,
    move,
    remove: (a: TotpAccount) => void remove(a),
    edit: (account: TotpAccount) => setOpen({ kind: 'edit', account }),
  };

  return (
    <section ref={pageRef} className="page page--under">
      {!scan && <ImagesHint hint={images.hint} />}
      <div ref={barRef} className="lib-bar edge-glass totp-bar" data-tauri-drag-region>
        <BarTitle {...head} />
        <span className="page__spacer" data-tauri-drag-region />
        {items.length > 0 && (
          <>
            <PageSearch value={keyword} onChange={setKeyword} placeholder={t('totp.search')} />
            <DropdownMenu items={addLater.items} onCloseAutoFocus={addLater.run}>
              <Button variant="primary" icon={Plus} loading={scanning}>
                {t('totp.add')}
              </Button>
            </DropdownMenu>
          </>
        )}
      </div>
      <div ref={bodyRef} className="page__body totp">
        <PageTitle {...head} />
        {locked > 0 && (
          <div className="totp-alert" role="alert">
            <p>{refused ? t('totp.refused') : locked === items.length ? t('totp.lockedAll') : t('totp.lockedSome', { count: locked })}</p>
            {refused ? (
              <Button size="sm" loading={retrying} onClick={retry}>
                {t('common.retry')}
              </Button>
            ) : (
              <Button size="sm" onClick={backups.restoreBackup}>
                {t('totp.restore')}
              </Button>
            )}
          </div>
        )}
        {query.isLoading ? (
          <div className="load-more">
            <Spinner size={20} />
          </div>
        ) : query.isError ? (
          <EmptyState icon={KeyRound} title={query.error.message} action={<Button onClick={refresh}>{t('common.retry')}</Button>} />
        ) : items.length === 0 ? (
          <EmptyState
            icon={KeyRound}
            title={t('totp.empty')}
            description={t('totp.emptyDesc')}
            action={
              <div className="svc-empty__actions totp-empty__actions">
                <Button variant="primary" loading={scanning} onClick={scanScreen}>
                  {t('totp.scan')}
                </Button>
                <span>
                  <Button variant="ghost" onClick={images.pick}>
                    {t('totp.pickImages')}
                  </Button>
                  <Button variant="ghost" onClick={() => setOpen({ kind: 'manual' })}>
                    {t('totp.manual')}
                  </Button>
                  <Button variant="ghost" onClick={backups.restoreBackup}>
                    {t('totp.restore')}
                  </Button>
                </span>
              </div>
            }
          />
        ) : shown.length === 0 ? (
          <EmptyState icon={KeyRound} title={t('totp.noMatch')} />
        ) : (
          <List items={shown} {...rows} />
        )}
        {backup !== 'ok' && locked < items.length && !keyword.trim() && (
          <p className="totp-remind">
            <span>{t(backup === 'none' ? 'totp.backupNone' : 'totp.backupStale')}</span>
            <button type="button" onClick={backups.exportBackup}>
              {t('totp.export')}
            </button>
          </p>
        )}
        {trash.length > 0 && !keyword.trim() && <Trash items={trash} />}
      </div>
      {scan && (
        <ImportDialog
          key={scan.scan.token}
          {...scan}
          cover={<ImagesHint hint={images.hint} />}
          onClose={() => setOpen(undefined)}
          onScan={() => (setOpen(undefined), scanScreen())}
          onPick={images.pick}
        />
      )}
      {open?.kind === 'failed' && <FailedDialog failed={open.failed} onClose={() => setOpen(undefined)} onPick={images.pick} />}
      {open?.kind === 'manual' && <ManualDialog onClose={() => setOpen(undefined)} />}
      {open?.kind === 'edit' && <EditDialog key={open.account.id} account={open.account} onClose={() => setOpen(undefined)} />}
      {backups.dialog}
    </section>
  );
}

/**
 * 菜单里选的那一项，等菜单收好、焦点回到按钮上之后再做。直接做的话，菜单收起时会把焦点从刚打开的弹窗里抢回来
 */
function useAfterMenu(items: MenuItemSpec[]): { items: MenuItemSpec[]; run: () => void } {
  const picked = useRef<(() => void) | undefined>(undefined);
  return {
    items: items.map((item) => (item.onSelect ? { ...item, onSelect: () => void (picked.current = item.onSelect) } : item)),
    run: () =>
      void setTimeout(() => {
        const go = picked.current;
        picked.current = undefined;
        go?.();
      }),
  };
}

// ───────────────────────── 列表 ─────────────────────────

interface RowActions {
  revealed: number[];
  codes: ReadonlyMap<number, TotpCode>;
  once: Record<number, TotpCode>;
  /** 搜着的时候看不到全部，不能换位置 */
  movable: boolean;
  total: number;
  toggle: (id: number) => void;
  copy: (id: number) => void;
  next: (id: number) => void;
  move: (id: number, step: number) => void;
  remove: (a: TotpAccount) => void;
  edit: (a: TotpAccount) => void;
}

function List({ items, ...actions }: { items: TotpAccount[] } & RowActions) {
  /** Tab 停在哪一行 */
  const [at, setAt] = useState<number | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const stop = items.some((a) => a.id === at) ? at : items[0]!.id;
  const focusRow = (id: number | undefined) => id !== undefined && root.current?.querySelector<HTMLElement>(`[data-totp="${id}"] .totp-row__main`)?.focus();
  // 删掉一行之后焦点不能掉到页面最前面：给挨着的那一行
  const order = useRef(items);
  useEffect(() => {
    const before = order.current;
    order.current = items;
    const gone = before.findIndex((a) => a.id === at);
    if (gone < 0 || items.some((a) => a.id === at) || document.activeElement !== document.body) return;
    focusRow((items[gone] ?? items[items.length - 1])?.id);
  }, [items, at]);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const row = (e.target as HTMLElement).closest<HTMLElement>('[data-totp]');
    const i = items.findIndex((a) => String(a.id) === row?.dataset.totp);
    const a = items[i];
    if (!a || !(e.target as HTMLElement).matches('.totp-row__main')) return;
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (step && e.altKey) {
      if (actions.movable) actions.move(a.id, step);
    } else if (step) focusRow(items[i + step]?.id);
    else if (e.key === 'Home') focusRow(items[0]?.id);
    else if (e.key === 'End') focusRow(items[items.length - 1]?.id);
    else if (e.key === ' ' && a.kind === 'totp' && !a.locked) actions.toggle(a.id);
    else if (e.key === 'F2') actions.edit(a);
    else if (e.key === 'Delete' || e.key === 'Backspace') actions.remove(a);
    else return;
    e.preventDefault();
  };
  return (
    <div
      ref={root}
      className="totp-list"
      onKeyDown={onKeyDown}
      // 空格在按钮上是松开才算点：上面已经当「显示」用了，别再复制一次
      onKeyUp={(e) => e.key === ' ' && (e.target as HTMLElement).matches('.totp-row__main') && e.preventDefault()}
      onFocus={(e) => setAt(Number((e.target as HTMLElement).closest<HTMLElement>('[data-totp]')?.dataset.totp) || null)}
    >
      {items.map((a, i) => (
        <Row key={a.id} account={a} index={i} stop={a.id === stop} {...actions} />
      ))}
    </div>
  );
}

function Row({ account: a, index, stop, revealed, codes, once, movable, total, toggle, copy, next, move, remove, edit }: { account: TotpAccount; index: number; stop: boolean } & RowActions) {
  const { t } = useTranslation();
  const main = useRef<HTMLButtonElement>(null);
  const name = nameOf(a) || t('totp.unnamed');
  const timed = a.kind === 'totp';
  const on = timed && revealed.includes(a.id);
  const code = timed ? (on ? codes.get(a.id) : undefined) : once[a.id];
  /** 点这一行、按回车做什么：按次数的还没要过就先要一个，别的都是复制 */
  const act = a.locked ? () => edit(a) : timed || code ? () => copy(a.id) : () => next(a.id);
  const menu: MenuItemSpec[] = [
    ...(a.locked
      ? []
      : [
          ...(timed || code ? [{ label: t('totp.copyCode'), icon: Copy, shortcut: 'Enter', onSelect: () => copy(a.id) }] : []),
          timed
            ? { label: t(on ? 'totp.hide' : 'totp.show'), icon: on ? EyeOff : Eye, shortcut: t('totp.space'), onSelect: () => toggle(a.id) }
            : { label: t('totp.next'), icon: RotateCcw, onSelect: () => next(a.id) },
        ]),
    { label: t('totp.edit'), icon: PencilLine, shortcut: 'F2', onSelect: () => edit(a) },
    { separator: true },
    { label: t('totp.moveUp'), icon: ArrowUp, shortcut: 'Alt+↑', disabled: !movable || index === 0, onSelect: () => move(a.id, -1) },
    { label: t('totp.moveDown'), icon: ArrowDown, shortcut: 'Alt+↓', disabled: !movable || index === total - 1, onSelect: () => move(a.id, 1) },
    { separator: true },
    { label: t('common.delete'), icon: Trash2, danger: true, onSelect: () => remove(a) },
  ];
  const later = useAfterMenu(menu);
  const tab = stop ? 0 : -1;
  return (
    <ContextMenu
      items={later.items}
      onClosed={() => {
        main.current?.focus();
        later.run();
      }}
    >
      <div className="totp-row" data-totp={a.id} data-locked={a.locked || undefined} {...(timed && !a.locked ? ringProps(a.period) : {})}>
        <span className="totp-row__logo" aria-hidden>
          {initialOf(nameOf(a))}
        </span>
        {/* 整行都点得到（::after 铺满），右边的按钮浮在上面 */}
        <button
          ref={main}
          type="button"
          className="totp-row__main"
          tabIndex={tab}
          title={a.locked ? undefined : t(timed || code ? 'totp.copyHint' : 'totp.next')}
          onClick={() => {
            // macOS 的 WebKit 点按钮不给焦点：不自己给的话，点过一行之后按 ↑ ↓ 没有反应
            main.current?.focus();
            act();
          }}
        >
          <span className="totp-row__name cn-truncate">{name}</span>
          {a.issuer && a.account && <span className="totp-row__account cn-truncate">{a.account}</span>}
        </button>
        <span className="totp-row__tools">
          {!a.locked && timed && <IconButton icon={on ? EyeOff : Eye} label={t(on ? 'totp.hide' : 'totp.show')} tabIndex={tab} onClick={() => toggle(a.id)} />}
          <DropdownMenu items={later.items} onCloseAutoFocus={later.run}>
            <IconButton icon={Ellipsis} label={t('common.more')} tabIndex={tab} />
          </DropdownMenu>
        </span>
        {a.locked ? (
          <span className="totp-row__locked">{t('totp.locked')}</span>
        ) : timed ? (
          <>
            <Digits code={code?.code} digits={a.digits} />
            <Ring />
          </>
        ) : (
          <>
            {code && <Digits code={code.code} digits={a.digits} />}
            <Tooltip content={t('totp.nextNote')}>
              <Button size="sm" className="totp-row__next" tabIndex={tab} onClick={() => next(a.id)}>
                {t('totp.next')}
              </Button>
            </Tooltip>
          </>
        )}
      </div>
    </ContextMenu>
  );
}

// ───────────────────────── 最近删除 ─────────────────────────

function Trash({ items }: { items: TotpAccount[] }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const purge = async (a: TotpAccount) => {
    const name = nameOf(a) || t('totp.unnamed');
    if (await confirmDialog({ title: t('totp.purgeTitle', { name }), body: t('totp.purgeBody'), confirmLabel: t('totp.purge'), danger: true })) await totp.purge(a.id).catch(notify.error);
  };
  return (
    <section className="totp-trash">
      <button type="button" className="set-more__head" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        {t('totp.trash')}
        <span className="cn-numeric">{items.length}</span>
        <ChevronDown className="set-chevron" size={14} strokeWidth={2} data-open={open || undefined} aria-hidden />
      </button>
      {open &&
        items.map((a) => (
          <div key={a.id} className="totp-trash__row">
            <span className="totp-trash__name cn-truncate">
              {nameOf(a) || t('totp.unnamed')}
              {a.issuer && a.account && <span>{a.account}</span>}
            </span>
            <span className="totp-trash__days cn-numeric">{t('totp.daysLeft', { count: daysLeft(a.deletedAt ?? Date.now()) })}</span>
            <Button size="sm" onClick={() => void totp.restore(a.id).catch(notify.error)}>
              {t('totp.putBack')}
            </Button>
            <Button size="sm" className="totp-trash__purge" onClick={() => void purge(a)}>
              {t('totp.purge')}
            </Button>
          </div>
        ))}
    </section>
  );
}
