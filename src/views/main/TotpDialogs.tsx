// 两步验证的几个弹窗：扫到之后确认、图片没认出来、手动输入、改名、导出备份、从备份恢复。
//
// 和设置里的弹窗不同，这里都是「填好了按一下才算数」，所以有「取消」；按回车等于按主按钮。

import './totp.css';

import * as RadixDialog from '@radix-ui/react-dialog';
import clsx from 'clsx';
import { Check, ChevronDown, Copy, Eye, EyeOff, X } from 'lucide-react';
import { useImperativeHandle, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import { totp } from '@/lib/ipc';
import { isImeEnter } from '@/lib/platform';
import type { OtpEntry, OtpFailed, OtpScan, TotpAccount, TotpAddResult, TotpCode, TotpKind, TotpManual } from '@/lib/types';
import { Button, Icon, IconButton, Segmented, Select, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { ScrollArea } from '@/ui/ScrollArea';

import { Field } from './serviceParts';
import { Digits, Ring, ringProps, useRings, useTotpCodes } from './TotpCode';
import { FailedList } from './TotpImages';
import { nameOf, pagesText, siteOf } from './totpText';

/** 弹窗的架子：头尾固定、中间滚，回车提交，关掉后焦点回到原处 */
function Dialog({
  title,
  onClose,
  onSubmit,
  footer,
  initialFocus,
  cover,
  children,
}: {
  title: string;
  onClose: () => void;
  onSubmit?: () => void;
  footer: ReactNode;
  initialFocus?: RefObject<HTMLElement | null>;
  /** 盖住整个弹窗的提示（拖着图片悬在上面、正在认） */
  cover?: ReactNode;
  children: ReactNode;
}) {
  const content = useRef<HTMLDivElement>(null);
  const opener = useRef<Element | null>(null);
  return (
    <RadixDialog.Root open onOpenChange={(open) => !open && onClose()}>
      <RadixDialog.Portal>
        <RadixDialog.Overlay className="cn-dialog-overlay" />
        <RadixDialog.Content
          ref={content}
          className="cn-dialog set-dialog totp-dialog"
          aria-describedby={undefined}
          // 填了一半，手一滑点到外面就全没了：只能按取消、Esc 关
          onInteractOutside={(e) => e.preventDefault()}
          onEscapeKeyDown={(e) => {
            // 输入法里按 Esc 是取消拼音，不关弹窗
            if (e.isComposing || e.keyCode === 229) e.preventDefault();
          }}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            opener.current = document.activeElement;
            (initialFocus?.current ?? content.current)?.focus();
          }}
          onCloseAutoFocus={(e) => {
            e.preventDefault();
            const to = opener.current;
            if (to instanceof HTMLElement && to.isConnected) to.focus();
          }}
        >
          <form
            className="totp-dialog__form"
            onSubmit={(e) => {
              e.preventDefault();
              onSubmit?.();
            }}
            onKeyDown={(e) => {
              // 拼音上屏的那下回车不是提交
              if (e.key === 'Enter' && isImeEnter(e)) e.preventDefault();
            }}
          >
            <header className="set-dialog__head">
              <RadixDialog.Title className="set-dialog__title">{title}</RadixDialog.Title>
            </header>
            <ScrollArea edges="both" watch className="set-dialog__body">
              {children}
            </ScrollArea>
            <footer className="set-dialog__foot totp-dialog__foot">{footer}</footer>
          </form>
          {cover}
        </RadixDialog.Content>
      </RadixDialog.Portal>
    </RadixDialog.Root>
  );
}

// ───────────────────────── 要填的几样 ─────────────────────────

/** 服务、账号、用在哪些网站 */
interface Names {
  issuer: string;
  account: string;
  hosts: string[];
}

function NameFields({ value, onChange, sitesRef, first }: { value: Names; onChange: (v: Names) => void; sitesRef: RefObject<SitesHandle>; first?: RefObject<HTMLInputElement> }) {
  const { t } = useTranslation();
  return (
    <>
      <Field label={t('totp.service')}>
        <TextField ref={first} aria-label={t('totp.service')} value={value.issuer} placeholder={t('totp.servicePlaceholder')} onChange={(e) => onChange({ ...value, issuer: e.target.value })} />
      </Field>
      <Field label={t('totp.account')}>
        <TextField aria-label={t('totp.account')} value={value.account} placeholder={t('totp.accountPlaceholder')} onChange={(e) => onChange({ ...value, account: e.target.value })} />
      </Field>
      <SitesField handle={sitesRef} value={value.hosts} onChange={(hosts) => onChange({ ...value, hosts })} />
    </>
  );
}

/** 提交前问一句：输入框里打了、还没按回车的那个网站也算上。不像网站的返回 null（框里已经写了哪里不对） */
interface SitesHandle {
  flush: () => string[] | null;
}

function SitesField({ value, onChange, handle }: { value: string[]; onChange: (v: string[]) => void; handle: RefObject<SitesHandle> }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState('');
  const [bad, setBad] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  /** 把打好的那个放进去，返回放进去之后的全部 */
  const take = (): string[] | null => {
    if (!draft.trim()) return value;
    const site = siteOf(draft);
    if (!site) {
      setBad(true);
      return null;
    }
    const next = value.includes(site) ? value : [...value, site];
    setDraft('');
    onChange(next);
    return next;
  };
  useImperativeHandle(handle, () => ({ flush: take }));
  const onKeyDown = (e: KeyboardEvent) => {
    if ((e.key === 'Enter' || e.key === ',' || e.key === ' ') && draft.trim() && !isImeEnter(e)) {
      e.preventDefault();
      take();
    } else if (e.key === 'Backspace' && !draft && value.length) {
      onChange(value.slice(0, -1));
    }
  };
  return (
    <Field label={t('totp.sites')} error={bad ? t('totp.siteBad') : undefined} note={t('totp.sitesNote')}>
      <div className="cn-field totp-sites" onMouseDown={(e) => e.target === e.currentTarget && (e.preventDefault(), input.current?.focus())}>
        {value.map((site) => (
          <span key={site} className="totp-site">
            <span className="cn-truncate">{site}</span>
            <button
              type="button"
              aria-label={t('totp.siteRemove', { site })}
              onClick={() => {
                onChange(value.filter((s) => s !== site));
                input.current?.focus();
              }}
            >
              <X size={12} strokeWidth={2.25} />
            </button>
          </span>
        ))}
        <input
          ref={input}
          aria-label={t('totp.sites')}
          aria-invalid={bad || undefined}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="none"
          value={draft}
          placeholder={value.length ? '' : 'github.com'}
          onChange={(e) => {
            setDraft(e.target.value);
            setBad(false);
          }}
          onKeyDown={onKeyDown}
          onBlur={take}
        />
      </div>
    </Field>
  );
}

/** 密码、密钥：平时盖着，点眼睛看打对没有 */
function SecretField({ inputRef, value, onChange, placeholder, label }: { inputRef?: RefObject<HTMLInputElement>; value: string; onChange: (v: string) => void; placeholder?: string; label: string }) {
  const { t } = useTranslation();
  const [shown, setShown] = useState(false);
  return (
    <div className="totp-secret">
      <TextField
        ref={inputRef}
        type={shown ? 'text' : 'password'}
        // 这不是网站的登录密码，别让系统来问要不要记住、要不要填一个
        autoComplete="new-password"
        autoCapitalize="none"
        aria-label={label}
        value={value}
        placeholder={placeholder}
        onChange={(e) => onChange(e.target.value)}
      />
      <IconButton icon={shown ? EyeOff : Eye} size="sm" label={t(shown ? 'totp.hide' : 'totp.show')} onClick={() => setShown((v) => !v)} />
    </div>
  );
}

// ───────────────────────── 加好了 ─────────────────────────

/** 一条的验证码长什么样 */
type Shape = Pick<OtpEntry, 'kind' | 'digits' | 'period'>;

/** 加完一个之后：网站正等着填第一个验证码，直接大字显示，不用再去列表里找 */
function FirstCode({ id, kind, digits, period }: { id: number } & Shape) {
  const { t } = useTranslation();
  const root = useRef<HTMLDivElement>(null);
  useRings(root);
  const timed = useTotpCodes(kind === 'totp' ? [id] : []).get(id);
  const [once, setOnce] = useState<TotpCode>();
  const code = timed ?? once;
  const next = () => void totp.next(id).then(setOnce, notify.error);
  return (
    <div className="totp-first" ref={root}>
      <div className="totp-first__code" {...(kind === 'totp' ? ringProps(period) : {})}>
        <Digits code={code?.code} digits={digits} />
        {kind === 'totp' && <Ring size={22} />}
      </div>
      <p className="totp-first__hint">{t('totp.fillBack')}</p>
      {kind === 'hotp' && (
        <Button size="sm" onClick={next}>
          {t('totp.next')}
        </Button>
      )}
      {code && (
        <Button size="sm" icon={Copy} onClick={() => void totp.copy(id).then(() => notify.success(t('totp.copied')), notify.error)}>
          {t('common.copy')}
        </Button>
      )}
    </div>
  );
}

/** 导出的那几张还没加全：说一句还差哪张，和接着拿下一张的按钮 */
interface Next {
  text: string;
  label: string;
  run: () => void;
}

/** 加完之后的那一页。`one`：只加了一个，直接把它的验证码显示出来 */
function DoneDialog({ done, one, next, cover, onClose }: { done: TotpAddResult; one?: Shape; next?: Next; cover?: ReactNode; onClose: () => void }) {
  const { t } = useTranslation();
  const finish = useRef<HTMLButtonElement>(null);
  return (
    <Dialog
      title={done.added > 1 ? t('totp.addedMany', { count: done.added }) : t(done.added ? 'totp.added' : 'totp.have')}
      onClose={onClose}
      onSubmit={onClose}
      initialFocus={finish}
      cover={cover}
      footer={
        <>
          <span className="page__spacer" />
          {next && <Button onClick={next.run}>{next.label}</Button>}
          <Button ref={finish} variant="primary" type="submit">
            {t('settings.page.done')}
          </Button>
        </>
      }
    >
      {one && done.ids[0] !== undefined ? (
        <>
          <FirstCode id={done.ids[0]} {...one} />
          {next && <p className="totp-note">{next.text}</p>}
        </>
      ) : (
        <p className={clsx('svc-intro', next && 'totp-lacking')}>{next?.text ?? t('totp.addedNote')}</p>
      )}
    </Dialog>
  );
}

// ───────────────────────── 扫到之后确认 ─────────────────────────

/** `failed` 有值：是从图片里认的（没认出来的几张在里面），差的那张接着选图片；没有就是扫的屏幕 */
export function ImportDialog({ scan, failed, cover, onClose, onScan, onPick }: { scan: OtpScan; failed?: OtpFailed[]; cover?: ReactNode; onClose: () => void; onScan: () => void; onPick: () => void }) {
  const { t } = useTranslation();
  const { entries, skipped, batch, missing = [] } = scan;
  const single = entries.length === 1 ? entries[0] : undefined;
  const [names, setNames] = useState<Names>({ issuer: single?.issuer ?? '', account: single?.account ?? '', hosts: single?.hosts ?? [] });
  const [picked, setPicked] = useState(() => entries.map((e) => !e.duplicate));
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<TotpAddResult>();
  const sites = useRef<SitesHandle>(null);
  const primary = useRef<HTMLButtonElement>(null);
  const count = picked.filter(Boolean).length;
  const nothing = entries.every((e) => e.duplicate);

  // 扫屏幕是一张接一张来的，说「这是第几张，接着扫下一张」；图片可以一次给好几张，说少了哪张
  const oneByOne = !failed && batch;
  const lacking = missing.map((m) => t('totp.missing', { total: m.total, pages: pagesText(m.pages, t('totp.listSeparator')) })).join('\n');
  const next: Next | undefined = oneByOne
    ? oneByOne[0] < oneByOne[1]
      ? { text: t('totp.batchNext', { index: oneByOne[0] + 1, total: oneByOne[1] }), label: t('totp.scanNext'), run: onScan }
      : undefined
    : lacking
      ? { text: lacking, label: t(failed ? 'totp.pickImages' : 'totp.scanNext'), run: failed ? onPick : onScan }
      : undefined;

  // 取消了：扫到的密钥马上从内存里丢掉，不等它过期
  const cancel = () => {
    void totp.forget(scan.token).catch(() => undefined);
    onClose();
  };
  const submit = async () => {
    if (busy) return;
    if (nothing) {
      cancel();
      return;
    }
    const hosts = single ? sites.current?.flush() : [];
    if (!hosts || !count) return;
    const picks = entries.flatMap((e, index) =>
      picked[index] ? [single ? { index, issuer: names.issuer, account: names.account, hosts } : { index, issuer: e.issuer, account: e.account, hosts: e.hosts }] : [],
    );
    setBusy(true);
    await totp.add(scan.token, picks).then(setDone, notify.error);
    setBusy(false);
  };

  if (done) return <DoneDialog done={done} one={single} next={next} cover={cover} onClose={onClose} />;
  return (
    <Dialog
      title={t('totp.addTitle')}
      onClose={cancel}
      onSubmit={() => void submit()}
      initialFocus={primary}
      cover={cover}
      footer={
        <>
          <span className="page__spacer" />
          {!nothing && <Button onClick={cancel}>{t('common.cancel')}</Button>}
          <Button ref={primary} variant="primary" type="submit" loading={busy} disabled={!nothing && !count}>
            {nothing ? t('settings.page.done') : single || !count ? t('totp.add') : t('totp.addCount', { count })}
          </Button>
        </>
      }
    >
      {oneByOne ? <p className="svc-intro">{t('totp.batch', { index: oneByOne[0], total: oneByOne[1] })}</p> : lacking && <p className="svc-intro totp-lacking">{lacking}</p>}
      {/* 放在最上面：账号一多，写在底下要滚下去才看得到 */}
      {!!failed?.length && (
        <div className="totp-skipped totp-failed">
          <div className="totp-skipped__title">{t('totp.failed')}</div>
          <FailedList failed={failed} />
        </div>
      )}
      {single && (single.duplicate ? <p className="svc-intro">{t('totp.already', { name: nameOf(single) || t('totp.unnamed') })}</p> : <NameFields value={names} onChange={setNames} sitesRef={sites} />)}
      {entries.length > 1 && (
        <div className="totp-picks">
          {entries.map((e, i) => (
            <button
              key={i}
              type="button"
              role="checkbox"
              aria-checked={picked[i]}
              disabled={e.duplicate}
              className={clsx('totp-pick', picked[i] && 'is-on')}
              onClick={() => setPicked((all) => all.map((on, at) => (at === i ? !on : on)))}
            >
              <span className="svc-model__box">{picked[i] && <Icon icon={Check} size={12} strokeWidth={3} />}</span>
              <span className="totp-pick__name cn-truncate">{nameOf(e) || t('totp.unnamed')}</span>
              {e.issuer && <span className="totp-pick__account cn-truncate">{e.account}</span>}
              {e.duplicate && <span className="totp-pick__state">{t('totp.have')}</span>}
            </button>
          ))}
        </div>
      )}
      {skipped.length > 0 && (
        <div className="totp-skipped">
          {entries.length > 0 && <div className="totp-skipped__title">{t('totp.skipped')}</div>}
          {skipped.map((s, i) => (
            <p key={i}>{s.name ? t('totp.skippedOne', { name: s.name, reason: s.reason }) : s.reason}</p>
          ))}
        </div>
      )}
      {!nothing && <p className="totp-note">{t('totp.keptHere')}</p>}
    </Dialog>
  );
}

/** 拿来的几张图一个都没认出来，原因还不一样：列出来 */
export function FailedDialog({ failed, onClose, onPick }: { failed: OtpFailed[]; onClose: () => void; onPick: () => void }) {
  const { t } = useTranslation();
  const finish = useRef<HTMLButtonElement>(null);
  return (
    <Dialog
      title={t('totp.failed')}
      onClose={onClose}
      onSubmit={onClose}
      initialFocus={finish}
      footer={
        <>
          <span className="page__spacer" />
          <Button onClick={() => (onClose(), onPick())}>{t('totp.pickImages')}</Button>
          <Button ref={finish} variant="primary" type="submit">
            {t('settings.page.done')}
          </Button>
        </>
      }
    >
      <div className="totp-skipped totp-failed">
        <FailedList failed={failed} />
      </div>
    </Dialog>
  );
}

// ───────────────────────── 手动输入 ─────────────────────────

const PERIODS = ['30', '60'];

export function ManualDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [names, setNames] = useState<Names>({ issuer: '', account: '', hosts: [] });
  const [secret, setSecret] = useState('');
  const [advanced, setAdvanced] = useState(false);
  const [kind, setKind] = useState<TotpKind>('totp');
  const [digits, setDigits] = useState('6');
  const [period, setPeriod] = useState('30');
  const [algorithm, setAlgorithm] = useState<TotpManual['algorithm']>('SHA1');
  const [counter, setCounter] = useState('0');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<TotpAddResult>();
  const sites = useRef<SitesHandle>(null);
  const first = useRef<HTMLInputElement>(null);

  const submit = async () => {
    const hosts = sites.current?.flush();
    if (busy || !hosts || !secret.trim()) return;
    setBusy(true);
    try {
      const result = await totp.addManual({
        ...names,
        hosts,
        secret,
        kind,
        algorithm,
        digits: Number(digits),
        period: Number(period),
        counter: Math.max(0, Math.round(Number(counter)) || 0),
      });
      // 存进去了，页面上不再留着它
      setSecret('');
      setDone(result);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  if (done) return <DoneDialog done={done} one={{ kind, digits: Number(digits), period: Number(period) }} onClose={onClose} />;
  return (
    <Dialog
      title={t('totp.manual')}
      onClose={onClose}
      onSubmit={() => void submit()}
      initialFocus={first}
      footer={
        <>
          <span className="page__spacer" />
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" loading={busy} disabled={!secret.trim()}>
            {t('totp.add')}
          </Button>
        </>
      }
    >
      <Field label={t('totp.secret')} error={error} note={t('totp.secretNote')}>
        <SecretField
          inputRef={first}
          label={t('totp.secret')}
          value={secret}
          placeholder={t('totp.secretPlaceholder')}
          onChange={(v) => {
            setSecret(v);
            setError('');
          }}
        />
      </Field>
      <NameFields value={names} onChange={setNames} sitesRef={sites} />
      <button type="button" className="set-more__head totp-advanced" aria-expanded={advanced} onClick={() => setAdvanced((v) => !v)}>
        {t('totp.advanced')}
        <ChevronDown className="set-chevron" size={14} strokeWidth={2} data-open={advanced || undefined} aria-hidden />
      </button>
      {advanced && (
        <>
          <Field label={t('totp.kind')}>
            <Segmented
              value={kind}
              options={[
                { value: 'totp', label: t('totp.kindTotp') },
                { value: 'hotp', label: t('totp.kindHotp') },
              ]}
              onChange={setKind}
            />
          </Field>
          <Field label={t('totp.digits')}>
            <Select value={digits} align="start" options={['6', '7', '8'].map((v) => ({ value: v, label: t('totp.digitsOf', { count: Number(v) }) }))} onChange={setDigits} />
          </Field>
          {kind === 'totp' ? (
            <Field label={t('totp.period')}>
              <Select value={period} align="start" options={PERIODS.map((v) => ({ value: v, label: t('totp.seconds', { count: Number(v) }) }))} onChange={setPeriod} />
            </Field>
          ) : (
            <Field label={t('totp.counter')} note={t('totp.counterNote')}>
              <TextField type="number" min={0} aria-label={t('totp.counter')} value={counter} onChange={(e) => setCounter(e.target.value)} />
            </Field>
          )}
          <Field label={t('totp.algorithm')}>
            <Select value={algorithm} align="start" options={(['SHA1', 'SHA256', 'SHA512'] as const).map((v) => ({ value: v, label: v }))} onChange={setAlgorithm} />
          </Field>
        </>
      )}
      <p className="totp-note">{t('totp.keptHere')}</p>
    </Dialog>
  );
}

// ───────────────────────── 改名和网站 ─────────────────────────

export function EditDialog({ account, onClose }: { account: TotpAccount; onClose: () => void }) {
  const { t } = useTranslation();
  const [names, setNames] = useState<Names>({ issuer: account.issuer, account: account.account, hosts: account.hosts });
  const [busy, setBusy] = useState(false);
  const sites = useRef<SitesHandle>(null);
  const first = useRef<HTMLInputElement>(null);
  const submit = async () => {
    const hosts = sites.current?.flush();
    if (busy || !hosts) return;
    setBusy(true);
    await totp.update(account.id, names.issuer, names.account, hosts).then(onClose, notify.error);
    setBusy(false);
  };
  return (
    <Dialog
      title={t('totp.edit')}
      onClose={onClose}
      onSubmit={() => void submit()}
      initialFocus={first}
      footer={
        <>
          <span className="page__spacer" />
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" loading={busy}>
            {t('totp.save')}
          </Button>
        </>
      }
    >
      <NameFields value={names} onChange={setNames} sitesRef={sites} first={first} />
    </Dialog>
  );
}

// ───────────────────────── 备份 ─────────────────────────

/** 和后端 `backup::MIN_PASSWORD` 一样 */
const MIN_PASSWORD = 8;

export function ExportDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');
  /** 按过一次「存到…」才开始挑毛病，刚打两个字就标红很烦 */
  const [checked, setChecked] = useState(false);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const first = useRef<HTMLInputElement>(null);
  const short = [...password].length < MIN_PASSWORD;
  const differs = password !== again;

  const submit = async () => {
    setChecked(true);
    if (busy || short || differs) return;
    setBusy(true);
    try {
      const saved = await totp.exportBackup(password);
      if (saved) {
        notify.success(saved.locked ? t('totp.exportedSome', { count: saved.count, locked: saved.locked }) : t('totp.exported', { count: saved.count }));
        onClose();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      title={t('totp.export')}
      onClose={onClose}
      onSubmit={() => void submit()}
      initialFocus={first}
      footer={
        <>
          <span className="page__spacer" />
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" loading={busy} disabled={!password || !again}>
            {t('totp.saveTo')}
          </Button>
        </>
      }
    >
      <p className="svc-intro">{t('totp.exportDesc')}</p>
      <Field label={t('totp.password')} error={error || (checked && short ? t('totp.passwordShort') : undefined)}>
        <SecretField
          inputRef={first}
          label={t('totp.password')}
          value={password}
          placeholder={t('totp.passwordShort')}
          onChange={(v) => {
            setPassword(v);
            setError('');
          }}
        />
      </Field>
      <Field label={t('totp.passwordAgain')} error={checked && !short && differs ? t('totp.passwordDiffers') : undefined}>
        <SecretField label={t('totp.passwordAgain')} value={again} onChange={setAgain} />
      </Field>
    </Dialog>
  );
}

export function RestoreDialog({ file, onClose }: { file: string; onClose: () => void }) {
  const { t } = useTranslation();
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const first = useRef<HTMLInputElement>(null);
  const submit = async () => {
    if (busy || !password) return;
    setBusy(true);
    try {
      const { added } = await totp.importBackup(password);
      notify.success(added ? t('totp.restored', { count: added }) : t('totp.restoredNone'));
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      // 多半是密码打错了：留在这儿改，不用重新挑文件
      first.current?.select();
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      title={t('totp.restore')}
      onClose={onClose}
      onSubmit={() => void submit()}
      initialFocus={first}
      footer={
        <>
          <span className="page__spacer" />
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" loading={busy} disabled={!password}>
            {t('totp.putBack')}
          </Button>
        </>
      }
    >
      <p className="svc-intro">{t('totp.restoreDesc')}</p>
      <Field label={t('totp.file')}>
        <span className="totp-file cn-truncate" title={file}>
          {file}
        </span>
      </Field>
      <Field label={t('totp.password')} error={error}>
        <SecretField
          inputRef={first}
          label={t('totp.password')}
          value={password}
          placeholder={t('totp.passwordOfFile')}
          onChange={(v) => {
            setPassword(v);
            setError('');
          }}
        />
      </Field>
    </Dialog>
  );
}

/** 导出、恢复两件事在两步验证页和设置里都有：入口各放各的，流程在这里 */
export function useBackupDialogs(): { dialog: ReactNode; exportBackup: () => void; restoreBackup: () => void } {
  const [open, setOpen] = useState<{ kind: 'export' } | { kind: 'restore'; file: string }>();
  const close = () => setOpen(undefined);
  return {
    dialog: open?.kind === 'export' ? <ExportDialog onClose={close} /> : open?.kind === 'restore' ? <RestoreDialog file={open.file} onClose={close} /> : null,
    exportBackup: () => setOpen({ kind: 'export' }),
    // 先挑文件再问密码：文件不对当场就说，不用白输一遍
    restoreBackup: () => void totp.pickBackup().then((file) => file && setOpen({ kind: 'restore', file }), notify.error),
  };
}
