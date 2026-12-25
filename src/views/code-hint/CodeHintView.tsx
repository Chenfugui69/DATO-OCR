// 输入框旁边的验证码小条：光标进到要填验证码的输入框时，后端（code_hint/）在旁边弹出它，点一下就填进去。
//
// 这个窗口永远不是焦点窗口（光标得留在用户的输入框里），所以：
// - :hover 不灵，鼠标在哪一块上由后端盯着、发 `code-hint-hover` 过来；
// - Windows 上点击在后端就被拦下了，发 `code-hint-press` 过来；macOS 上页面自己收得到点击。
// 两条路都落到 `act`：每个点得到的东西标着 `data-area`，值就是要做的事。
//
// 窗口一开始就按最大的样子开好，展开列表只是里面长高，窗口不动，不会抖。
// 验证码平时不在页面里，点了眼睛才去要那一个，十秒后盖上就丢掉。

import { ArrowLeft, Eye, EyeOff, KeyRound, MessageSquareText, X } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { codeHint } from '@/lib/ipc';
import type { CodeHint, CodeHintItem } from '@/lib/types';
import { CodeStar } from '@/ui/CodeStar';
import { ENDING_SECS, halves, initialOf } from '@/views/main/totpText';

import './codeHint.css';

/** 点开看，过这么久自己盖上 */
const SHOW_MS = 10_000;
/** 刚出来、刚换了一步的这一会儿点了不算：用户可能正要点它底下的东西；
 *  从列表里挑的时候手快点了两下，第二下会正好落在确认那一步的「填」上，网址还没看就填出去了 */
const ARM_MS = 350;
/** 收起动画多长，和 codeHint.css 一致 */
const LEAVE_MS = 130;
/** 展开、收回列表时长高的过程 */
const GROW_MS = 180;

/** 没对上网站时一步步走：先问要不要挑一个 → 列出来 → 确认 */
type Step = { at: 'start' } | { at: 'pick'; list: CodeHintItem[] } | { at: 'confirm'; list: CodeHintItem[]; item: CodeHintItem };

type Codes = Record<string, { code: string; until: number }>;

export default function CodeHintView() {
  const { t } = useTranslation();
  const [hint, setHint] = useState<CodeHint | null>(null);
  const [phase, setPhase] = useState<'measuring' | 'open' | 'leaving'>('measuring');
  const [grow, setGrow] = useState<'down' | 'up'>('down');
  const [step, setStep] = useState<Step>({ at: 'start' });
  const [codes, setCodes] = useState<Codes>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [waiting, setWaiting] = useState(false);
  const [over, setOver] = useState<string | null>(null);
  const panel = useRef<HTMLDivElement>(null);
  const token = useRef(0);
  const openedAt = useRef(0);
  const height = useRef(0);
  const growing = useRef<Animation | null>(null);

  const show = useCallback((next: CodeHint | null) => {
    if (!next || next.token === token.current) return;
    // 已经亮着、又来了新的内容（新的短信到了）也重新出场一次：多了一行，位置也会跟着挪
    token.current = next.token;
    // 还不知道从哪头长：先按贴着上边量，后端是按这个换算的
    setGrow('down');
    setStep({ at: 'start' });
    setCodes({});
    setBusy(null);
    setWaiting(false);
    setOver(null);
    setPhase('measuring');
    setHint(next);
  }, []);

  useEffect(() => void codeHint.current().then(show, () => undefined), [show]);
  useEvent('code-hint-show', show);
  useEvent('code-hint-hide', (p) => {
    if (p.token !== token.current) return;
    setPhase('leaving');
    window.setTimeout(() => {
      if (p.token !== token.current) return;
      token.current = 0;
      height.current = 0;
      setHint(null);
      // 收起之后页面里不留验证码
      setCodes({});
    }, LEAVE_MS);
  });
  useEvent('code-hint-waiting', (p) => p.token === token.current && setWaiting(true));

  const areas = () => [...(panel.current?.querySelectorAll<HTMLElement>('[data-area]') ?? [])];

  // 量好大小报给后端：第一次由它摆好位置、显示窗口；之后展开、收回列表时只更新点得到的地方
  useLayoutEffect(() => {
    const el = panel.current;
    if (!hint || !el) return;
    const mine = hint.token;
    // 上一步还没长完就又点了下一步：从现在的高度接着走，但要停下来再量，不然报给后端的是半高
    const midway = growing.current?.playState === 'running' ? el.offsetHeight : 0;
    growing.current?.cancel();
    const box = el.getBoundingClientRect();
    const rects = areas().map((a): [number, number, number, number] => {
      const r = a.getBoundingClientRect();
      return [r.left, r.top, r.width, r.height];
    });
    const from = midway || height.current;
    height.current = box.height;
    openedAt.current = performance.now();
    if (from && Math.abs(from - box.height) > 1 && document.documentElement.dataset.reducedMotion !== 'true') {
      growing.current = el.animate([{ height: `${from}px` }, { height: `${box.height}px` }], { duration: GROW_MS, easing: 'cubic-bezier(0.32, 0.72, 0, 1)' });
    }
    codeHint.place(mine, { width: box.width, height: box.height, areas: rects }).then(
      (p) => {
        if (token.current !== mine) return;
        setGrow(p.grow);
        setPhase((now) => {
          if (now === 'measuring') openedAt.current = performance.now();
          return now === 'measuring' ? 'open' : now;
        });
      },
      () => undefined,
    );
  }, [hint, step]);

  const cover = (id: string) => {
    setCodes(({ [id]: _, ...rest }) => {
      if (!Object.keys(rest).length) void codeHint.cover(token.current).catch(() => undefined);
      return rest;
    });
  };
  const reveal = useCallback(async (id: string) => {
    const mine = token.current;
    const got = await codeHint.reveal(mine, id).catch(() => null);
    if (got && token.current === mine) setCodes((c) => ({ ...c, [id]: { code: got.code, until: got.untilMs ?? Infinity } }));
  }, []);

  // 设置里选了不盖：一出来就要
  const bare = hint?.kind === 'choices' && !hint.mask;
  useEffect(() => {
    if (bare && phase === 'open') hint.items.forEach((i) => void reveal(i.id));
  }, [bare, phase, hint, reveal]);

  // 露着的：换了新码跟着换；十秒后盖上（不盖的那种一直露着）
  const shownIds = Object.keys(codes).join(',');
  useEffect(() => {
    if (!shownIds) return;
    const timers = shownIds.split(',').map((id) => {
      const left = (codes[id]?.until ?? 0) - Date.now();
      return left < 86_400_000 ? window.setTimeout(() => void reveal(id), Math.max(0, left) + 30) : 0;
    });
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, [shownIds, codes, reveal]);
  useEffect(() => {
    if (!shownIds || bare) return;
    const timers = shownIds.split(',').map((id) => window.setTimeout(() => cover(id), SHOW_MS));
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, [shownIds, bare]);

  const act = (what: string) => {
    if (!hint || phase !== 'open' || busy || performance.now() - openedAt.current < ARM_MS) return;
    const [verb, ...rest] = what.split(' ');
    const id = rest.join(' ');
    const mine = hint.token;
    const fill = (remember: boolean) => {
      setBusy(id);
      codeHint.fill(mine, id, remember).catch(() => setBusy(null));
    };
    switch (verb) {
      case 'fill':
        return fill(false);
      case 'remember':
        return fill(true);
      case 'eye':
        return codes[id] ? cover(id) : void reveal(id);
      case 'close':
        return void codeHint.close(mine).catch(() => undefined);
      case 'pick':
        return void codeHint.expand(mine).then((list) => token.current === mine && setStep({ at: 'pick', list }), () => undefined);
      case 'choose':
        return step.at === 'pick' ? setStep((s) => (s.at === 'pick' ? { ...s, at: 'confirm', item: s.list.find((i) => i.id === id) ?? s.list[0]! } : s)) : undefined;
      case 'back':
        return setStep((s) => (s.at === 'confirm' ? { at: 'pick', list: s.list } : { at: 'start' }));
    }
  };
  useEvent('code-hint-press', (p) => {
    const what = p.token === token.current && p.area != null ? areas()[p.area]?.dataset.area : undefined;
    if (what) act(what);
  });
  useEvent('code-hint-hover', (p) => {
    if (p.token === token.current) setOver(p.area == null ? null : (areas()[p.area]?.dataset.area ?? null));
  });

  if (!hint) return null;

  /** 点得到的一块。`on` = 鼠标在上面 */
  const area = (what: string) => ({ type: 'button' as const, 'data-area': what, 'data-on': over === what || undefined, onClick: () => act(what) });
  const close = (
    <button {...area('close')} className="ch-icon ch-close" title={t('common.close')} aria-label={t('common.close')}>
      <X size={15} strokeWidth={2} />
    </button>
  );
  // 只有一个、而且网站核对过的（两步验证）才收成一条；短信里的说不清是给谁的，网站一直写在顶上让用户看见。
  // 网址太长、一行里剩不下几个字的也写到顶上去
  const only = hint.items.length === 1 ? hint.items[0] : undefined;
  const compact = only?.periodSecs != null && hint.place.length <= 22 - (only.digits - 6) * 3;
  const row = (item: CodeHintItem) => (
    <CodeRow
      key={item.id}
      item={item}
      // 顶上没写网站的（只有一个两步验证），写在这一行里
      place={compact ? hint.place : null}
      code={codes[item.id]?.code}
      canCover={hint.mask}
      busy={busy === item.id}
      waiting={busy === item.id && waiting}
      main={area(`fill ${item.id}`)}
      eye={area(`eye ${item.id}`)}
    />
  );

  let body: ReactNode;
  if (hint.kind === 'bound') {
    body = (
      <div className="ch-line">
        <Badge received />
        <p className="ch-say">{t('codeHint.bound', { site: hint.bound, place: hint.place })}</p>
        {close}
      </div>
    );
  } else if (hint.kind === 'unmatched') {
    body = <Unmatched hint={hint} step={step} area={area} close={close} busy={busy !== null} waiting={waiting} />;
  } else if (compact) {
    body = (
      <div className="ch-line">
        {row(hint.items[0]!)}
        {close}
      </div>
    );
  } else {
    body = (
      <>
        <header className="ch-head">
          <FillTo className="ch-head__text" place={hint.place} />
          {close}
        </header>
        {hint.items.map(row)}
      </>
    );
  }

  return (
    <div
      ref={panel}
      className="ch"
      data-phase={phase}
      data-grow={grow}
      data-busy={busy !== null || undefined}
      role="dialog"
      aria-label={t('codeHint.label')}
      style={{ left: hint.margin, [grow === 'down' ? 'top' : 'bottom']: hint.margin }}
    >
      {body}
    </div>
  );
}

type AreaProps = { type: 'button'; 'data-area': string; 'data-on': true | undefined; onClick: () => void };

function CodeRow({
  item,
  place,
  code,
  canCover,
  busy,
  waiting,
  main,
  eye,
}: {
  item: CodeHintItem;
  place: string | null;
  code?: string;
  canCover: boolean;
  busy: boolean;
  waiting: boolean;
  main: AreaProps;
  eye: AreaProps;
}) {
  const { t } = useTranslation();
  const received = item.periodSecs === null;
  const root = useRing(item);
  const name = item.title || t(received ? 'codeHint.received' : 'totp.unnamed');
  const minutes = Math.floor((Date.now() - (item.atMs ?? 0)) / 60_000);
  const sub = !received ? item.subtitle : minutes < 1 ? t('codeHint.justNow') : t('codeHint.minutesAgo', { count: minutes });
  // 要点下去的那一刻，看到的总是「填到哪个网站」
  const to = place !== null && (main['data-on'] || busy || !sub);
  return (
    <div ref={root} className="ch-row" data-on={main['data-on'] || eye['data-on']} data-busy={busy || undefined}>
      <button {...main} className="ch-main" aria-label={t('codeHint.fillAria', { name })}>
        <Badge received={received} name={name} />
        <span className="ch-text">
          <b>{name}</b>
          {waiting ? <small>{t('codeHint.waiting')}</small> : to ? <FillTo className="ch-to" place={place} /> : sub && <small>{sub}</small>}
        </span>
        <Code code={code} digits={item.digits} />
        <Ring />
      </button>
      {canCover && (
        <button {...eye} className="ch-icon" title={t(code ? 'totp.hide' : 'totp.show')} aria-label={t(code ? 'totp.hide' : 'totp.show')}>
          {code ? <EyeOff size={16} strokeWidth={1.75} /> : <Eye size={16} strokeWidth={1.75} />}
        </button>
      )}
    </div>
  );
}

function Unmatched({
  hint,
  step,
  area,
  close,
  busy,
  waiting,
}: {
  hint: CodeHint;
  step: Step;
  area: (what: string) => AreaProps;
  close: ReactNode;
  busy: boolean;
  waiting: boolean;
}) {
  const { t } = useTranslation();
  const place = hint.place;
  if (step.at === 'start') {
    return (
      <div className="ch-line">
        {/* 话多的时候把地方让给字 */}
        {!hint.framed && <Badge />}
        <p className="ch-say">
          {t('codeHint.unmatched', { place })}
          {hint.framed && <small>{t('codeHint.framed', { top: hint.framed })}</small>}
        </p>
        <button {...area('pick')} className="ch-btn">
          {t('codeHint.pick')}
        </button>
        {close}
      </div>
    );
  }
  const back = (
    <button {...area('back')} className="ch-icon" title={t('codeHint.back')} aria-label={t('codeHint.back')}>
      <ArrowLeft size={16} strokeWidth={1.75} />
    </button>
  );
  if (step.at === 'pick') {
    return (
      <>
        <header className="ch-head">
          <FillTo className="ch-head__text" place={place} />
          {close}
        </header>
        {step.list.map((item) => (
          <div key={item.id} className="ch-row" data-on={area(`choose ${item.id}`)['data-on']}>
            <button {...area(`choose ${item.id}`)} className="ch-main">
              <Badge name={item.title || t('totp.unnamed')} />
              <span className="ch-text">
                <b>{item.title || t('totp.unnamed')}</b>
                {(item.subtitle || item.usual) && <small>{item.subtitle || item.usual}</small>}
              </span>
            </button>
          </div>
        ))}
      </>
    );
  }
  const { item } = step;
  const name = item.title || t('totp.unnamed');
  return (
    <>
      <header className="ch-head ch-head--back">
        {back}
        <span className="ch-head__text">{t('codeHint.confirmTitle')}</span>
        {close}
      </header>
      <div className="ch-confirm">
        <p>{t('codeHint.confirm', { place, name })}</p>
        {/* 平时用在别的网站：多半是钓鱼，说清楚，主按钮给「不填」 */}
        {item.usual && <p className="ch-warn">{t('codeHint.usual', { name, usual: item.usual, place })}</p>}
        <div className="ch-actions" data-stack={item.usual ? true : undefined}>
          {item.usual && (
            <button {...area('back')} className="ch-btn ch-btn--main">
              {t('codeHint.dont')}
            </button>
          )}
          <button {...area(`fill ${item.id}`)} className="ch-btn">
            {busy && waiting ? t('codeHint.waiting') : t('codeHint.once')}
          </button>
          <button {...area(`remember ${item.id}`)} className={item.usual ? 'ch-btn' : 'ch-btn ch-btn--main'}>
            {t('codeHint.remember')}
          </button>
        </div>
      </div>
    </>
  );
}

/** 「填到 某某网站」。放不下时省掉网址的前半截：真正说明是谁家的是最后那一段（login.github.com.evil.com） */
function FillTo({ place, className }: { place: string; className: string }) {
  const { t } = useTranslation();
  const [before, after] = t('codeHint.fillTo', { place: '\n' }).split('\n');
  const host = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const el = host.current;
    el?.toggleAttribute('data-cut', (el.firstElementChild as HTMLElement).offsetWidth > el.clientWidth + 1);
  });
  return (
    <small className={`ch-fill ${className}`}>
      {before}
      <span ref={host} className="ch-host">
        <span>{place}</span>
      </span>
      {after}
    </small>
  );
}

function Badge({ name, received }: { name?: string; received?: boolean }) {
  return (
    <span className="ch-badge" aria-hidden>
      {received ? <MessageSquareText size={15} strokeWidth={1.75} /> : name ? initialOf(name) : <KeyRound size={15} strokeWidth={1.75} />}
    </span>
  );
}

/** 盖着是一排星号，点开是数字。两样一格对一格，来回切左右都不挪 */
function Code({ code, digits }: { code?: string; digits: number }) {
  const { t } = useTranslation();
  const letters = code != null && /\D/.test(code);
  return (
    <span className="ch-code" data-letters={letters || undefined} style={{ '--n': digits } as CSSProperties} role="text" aria-label={code ?? t('totp.covered')}>
      {halves(code ?? '*'.repeat(digits)).map((half, i) => (
        <span key={i}>{[...half].map((c, at) => <i key={at}>{code ? c : <CodeStar />}</i>)}</span>
      ))}
    </span>
  );
}

function Ring() {
  return (
    <svg className="ch-ring" viewBox="0 0 18 18" aria-hidden>
      <circle cx="9" cy="9" r="7" />
      <circle cx="9" cy="9" r="7" />
    </svg>
  );
}

/** 还剩多久：两步验证按整点一轮一轮走，收到的从收到那一刻走到过期。直接改样式，不重新渲染 */
function useRing(item: CodeHintItem) {
  const root = useRef<HTMLDivElement>(null);
  const { periodSecs, atMs, untilMs } = item;
  useLayoutEffect(() => {
    const tick = () => {
      const el = root.current;
      if (!el) return;
      const now = Date.now();
      const span = periodSecs ? periodSecs * 1000 : (untilMs ?? 0) - (atMs ?? 0);
      const left = periodSecs ? span - (now % span) : Math.max(0, (untilMs ?? 0) - now);
      el.style.setProperty('--left', (span > 0 ? Math.min(1, left / span) : 0).toFixed(4));
      el.toggleAttribute('data-ending', periodSecs !== null && left <= ENDING_SECS * 1000);
    };
    tick();
    const timer = window.setInterval(tick, 250);
    return () => window.clearInterval(timer);
  }, [periodSecs, atMs, untilMs]);
  return root;
}
