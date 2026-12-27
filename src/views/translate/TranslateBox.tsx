// 翻译区（规格 04 §8.1）：原文语言 ▾ · ⇅ 交换 · 译文语言 ▾ · 译文 · 复制译文。
// 加载中用灰条占位（按译文大概几行留好高度，见 waiting.tsx），不用转圈。
//
// 两种模式（设置 → 翻译 → 同时显示多个翻译源）：
// - 多源：每个已开启的源各占一张卡片、各自并发请求，按设置里的顺序排，第一张是默认源
// - 单源：只显示一个结果，默认源失败时 Rust 侧自动降级到下一个；可手动指定源

// 语言栏、译文卡片的样式在这里面。自己引入，用它的页面就不用各自记得补
import '@/views/ocr/ocr.css';

import { useQuery } from '@tanstack/react-query';
import { ArrowDownUp, Check, ChevronRight, Copy, ExternalLink, RotateCw } from 'lucide-react';
import { forwardRef, useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { capture, system, translate } from '@/lib/ipc';
import { useSettings } from '@/lib/settings';
import type { ProviderInfo, TranslateResult } from '@/lib/types';
import { Button, IconButton, Select } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { ScrollArea } from '@/ui/ScrollArea';
import { SpeakButton } from '@/ui/SpeakButton';

import { ProviderLogo } from './ProviderLogo';
import { officialPages, openTranslationPage } from './recovery';
import { useCardFlow } from './useCardFlow';
import { guessLines, justFailed, markFailed, markWorked, Placeholder, useSlow, useTextWidth } from './waiting';

export const LANGS = ['zh', 'zh-TW', 'en', 'ja', 'ko', 'fr', 'de', 'es', 'ru', 'pt', 'it', 'ar', 'th', 'vi'];

/**
 * `source`：这个结果是哪段原文翻出来的（打字时结果可能比原文晚一拍，存翻译记录要配对）。
 * `quiet`：这个源几分钟内刚失败过，等的时候只占标题一行；
 * `before`：这次的结果（或报错）换掉的是哪段译文，原来没有就是 null；
 * `turn`：第几次请求
 */
type State = { loading: boolean; result: TranslateResult | null; error: string | null; source: string; quiet: boolean; before: string | null; turn: number };

/**
 * 看到了 / 复制了一个翻译结果（划词面板、输入翻译拿来存翻译记录）。多源时报的是排得最靠前、已经出来的那个。
 * 识字窗口里的翻译不传，不存记录
 */
export type ResultListener = (source: string, result: TranslateResult, event: 'shown' | 'copied') => void;

/** 文字还在变的地方（识字结果、正在改的原文）：停手这么久才翻 */
const TYPING_WAIT = 350;

/** 发一次翻译请求，文字或语言变了自动重翻。`wait`：等多久才发，`again`：变了就把没翻出来的再翻一次，见 TranslateBox 的同名参数 */
function useTranslate(text: string, from: string, to: string, provider: string, wait: number, again: number, parallel = false) {
  // 有字就算"在翻"：第一帧就画好占位，不然卡片先缩成一条、过一会儿又撑开
  const [state, setState] = useState<State>(() => ({ loading: !!text.trim(), result: null, error: null, source: '', quiet: justFailed(provider), before: null, turn: 0 }));
  const waitNow = useRef(wait);
  waitNow.current = wait;
  const seq = useRef(0);
  // 卡片没了（面板收起、又弹出时整块换新的），还在路上的那次就不算了：新的一来后端会把它断掉，那不是这个源没翻出来，
  // 记成失败的话新的那张卡片会只占一行
  useEffect(() => () => void seq.current++, []);
  const run = useCallback(async (manual = false) => {
    if (!text.trim()) return;
    const id = ++seq.current;
    setState((s) => ({ ...s, loading: true, error: null, quiet: justFailed(provider), turn: id }));
    try {
      // 重试不用 fresh：那样后端不把它算在这张卡片上，接着改了原文，旧的那次断不掉（失败的本来就没有缓存可读）
      const result = await translate.text({ text, from, to, provider, parallel, retry: manual });
      if (id !== seq.current) return;
      markWorked(provider);
      setState((s) => ({ ...s, loading: false, result, error: null, source: text, quiet: false, before: s.result?.text ?? null }));
    } catch (err) {
      // 又要翻新的了：这次的失败可能只是后端把它顶掉了，不算这个源的
      if (id !== seq.current) return;
      markFailed(provider);
      const error = err instanceof Error ? err.message : String(err);
      setState((s) => ({ ...s, loading: false, result: null, error, source: text, quiet: false, before: s.result?.text ?? null }));
    }
  }, [text, from, to, provider, parallel]);
  useEffect(() => {
    if (waitNow.current <= 0) {
      void run();
      return;
    }
    const id = window.setTimeout(() => void run(), waitNow.current);
    return () => window.clearTimeout(id);
  }, [run]);
  const retry = useRef<() => void>(() => undefined);
  retry.current = () => {
    if (state.error) void run(true);
  };
  useEffect(() => {
    retry.current();
  }, [again]);
  return { ...state, slow: useSlow(state.loading, state.turn), run };
}

/** 折起来的翻译源（记在本机，下次打开还是折着） */
const COLLAPSED_KEY = 'tr-collapsed';
function loadCollapsed(): Set<string> {
  try {
    return new Set(JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]') as string[]);
  } catch {
    return new Set();
  }
}
function saveCollapsed(id: string, collapsed: boolean) {
  const set = loadCollapsed();
  if (collapsed) set.add(id);
  else set.delete(id);
  try {
    localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...set]));
  } catch {
    // 存不了就只在这次有效
  }
}

function copyText(text: string, done: string) {
  capture
    .writeText(text)
    .then(() => notify.success(done))
    .catch(notify.error);
}

function RecoveryActions({ providers, retry, auto }: { providers: string[]; retry?: () => void; auto?: () => void }) {
  const { t } = useTranslation();
  const offline = useSettings()?.general.offlineMode;
  const pages = officialPages(providers, offline);
  const settings = () => void system.showMain('settings:translate').catch(notify.error);
  return (
    <>
      <div className="tr-box__error-actions" style={{ flexWrap: 'wrap' }}>
        {retry && <Button size="sm" icon={RotateCw} onClick={retry}>{t('common.retry')}</Button>}
        {offline === false && auto && <Button size="sm" onClick={auto}>{t('translate.autoProvider')}</Button>}
        <Button size="sm" onClick={settings}>{t('translate.switchProvider')}</Button>
        {pages.map(({ id, label }) => (
          <Button
            key={id}
            size="sm"
            icon={ExternalLink}
            onClick={() => void openTranslationPage(id, async () => (await system.settings()).general.offlineMode, system.openUrl).catch(notify.error)}
          >
            {t(label)}
          </Button>
        ))}
      </div>
      {!!pages.length && <small>{t('translate.pagePrivacy')}</small>}
    </>
  );
}

/** 字号和取整后的行高：行高带小数的话，第二行往后的字、卡片的边都落在半个像素上，会发虚（float.css 里用） */
const fontVars = (size: number) =>
  ({
    '--tr-font': `${size}px`,
    '--tr-line': `${Math.round(Math.max(12, size - 1) * 1.55)}px`,
    '--tr-line-big': `${Math.round((size + 2) * 1.5)}px`,
  }) as React.CSSProperties;

export function TranslateBox({
  text,
  compact = false,
  actions,
  fontSize,
  fadeEdges = false,
  wait = TYPING_WAIT,
  again = 0,
  onResult,
}: {
  text: string;
  compact?: boolean;
  /** 语言那一行右侧的按钮（划词面板放"问 AI"和关闭） */
  actions?: ReactNode;
  fontSize?: number;
  /** 译文卡片滚到边上淡出去。只有底是纯色的地方（识字窗口）能开：划词面板、输入翻译是半透明的，盖一条渐变会露馅 */
  fadeEdges?: boolean;
  /**
   * 文字变了等多久才翻（毫秒）。默认是给"正在被人改的字"用的；字已经定了的（划词、自己已经等过停手的输入翻译）给 0。
   * 以前不管哪种都等，每次划词都先白等三分之一秒，命中缓存也等
   */
  wait?: number;
  /** 又要翻同样的一段（划词面板开着时对着同一段再按一次）：数变了，没翻出来的那几个源再试一次 */
  again?: number;
  onResult?: ResultListener;
}) {
  const { t } = useTranslation();
  const settings = useSettings();
  // 各张卡片的结果（第几张 → 哪段原文、结果），挑当前原文里排得最靠前的那张报出去
  const listener = useRef(onResult);
  listener.current = onResult;
  const textRef = useRef(text);
  textRef.current = text;
  const results = useRef(new Map<number, { source: string; result: TranslateResult }>());
  const lastBest = useRef<TranslateResult | null>(null);
  const report = useCallback((index: number, source: string, result: TranslateResult) => {
    results.current.set(index, { source, result });
    if (!listener.current || source !== textRef.current) return;
    let best: [number, TranslateResult] | null = null;
    for (const [i, r] of results.current) if (r.source === source && (!best || i < best[0])) best = [i, r.result];
    if (best && best[1] !== lastBest.current) {
      lastBest.current = best[1];
      listener.current(source, best[1], 'shown');
    }
  }, []);
  const reportCopy = useCallback((source: string, result: TranslateResult) => listener.current?.(source, result, 'copied'), []);
  const [from, setFrom] = useState('auto');
  const [to, setTo] = useState('auto');
  const [detected, setDetected] = useState<{ from: string; to: string } | null>(null);
  const providers = useQuery({ queryKey: ['translate-providers'], queryFn: translate.providers });
  const active = (providers.data ?? []).filter((p) => p.enabled && p.configured);
  const multi = (settings?.translate.showAllProviders ?? true) && active.length > 1;
  // 有哪些源还没问回来（面板刚建好时）：先只画占位。这时就按"单源"画的话会先发一次请求，问回来又换成多源重发一遍
  const asking = !providers.data && !providers.isError;
  const box = useRef<HTMLDivElement>(null);
  const width = useTextWidth(box, compact ? 48 : 60);
  const list = useRef<HTMLDivElement>(null);
  useCardFlow(list, multi ? active.map((p) => p.id).join() : '');
  const font = fontSize ?? 14;

  const langOptions = LANGS.map((l) => ({ value: l, label: t(`lang.${l}`) }));
  const swap = () => {
    const src = from === 'auto' ? (detected?.from ?? 'auto') : from;
    const dst = to === 'auto' ? (detected?.to ?? 'auto') : to;
    setFrom(dst);
    setTo(src === 'auto' ? 'auto' : src);
  };

  return (
    <div ref={box} className={compact ? 'tr-box tr-box--compact' : 'tr-box'} style={fontSize ? fontVars(fontSize) : undefined}>
      {/* 这一行的空白处（控件之间的缝、两头的留白）都可以拖动面板 */}
      <div className="tr-box__langs" data-tauri-drag-region>
        <Select value={from} width={compact ? 96 : 110} options={[{ value: 'auto', label: t('lang.auto') }, ...langOptions]} onChange={setFrom} />
        <IconButton icon={ArrowDownUp} size="sm" label={t('translate.swap')} onClick={swap} />
        <Select value={to} width={compact ? 96 : 110} options={[{ value: 'auto', label: t('translate.autoTarget') }, ...langOptions]} onChange={setTo} />
        {/* 空白处可以拖动面板 */}
        <span className="tr-box__spacer" data-tauri-drag-region />
        {actions}
      </div>
      {asking ? (
        <div className="tr-box__result">
          <Placeholder lines={guessLines(text, to, font + 2, width)} />
        </div>
      ) : multi ? (
        <CardList ref={list} fade={fadeEdges}>
          {active.map((p, i) => (
            <ProviderCard
              key={p.id}
              index={i}
              text={text}
              from={from}
              to={to}
              provider={p}
              wait={wait}
              again={again}
              lines={guessLines(text, to, i === 0 ? font + 2 : font, width)}
              primary={i === 0}
              onDetected={i === 0 ? setDetected : undefined}
              onReport={report}
              onCopied={reportCopy}
            />
          ))}
        </CardList>
      ) : (
        <SingleResult
          text={text}
          from={from}
          to={to}
          providers={active}
          wait={wait}
          again={again}
          lines={guessLines(text, to, font + 2, width)}
          compact={compact}
          onDetected={setDetected}
          onReport={report}
          onCopied={reportCopy}
        />
      )}
    </div>
  );
}

const CardList = forwardRef<HTMLDivElement, { fade: boolean; children: ReactNode }>(function CardList({ fade, children }, ref) {
  if (!fade)
    return (
      <div ref={ref} className="tr-box__cards">
        {children}
      </div>
    );
  return (
    <ScrollArea ref={ref} edges="both" watch className="tr-box__cards">
      {children}
    </ScrollArea>
  );
});

function ProviderCard({
  index,
  text,
  from,
  to,
  provider,
  wait,
  again,
  lines,
  primary,
  onDetected,
  onReport,
  onCopied,
}: {
  /** 第几张：入场时一张接一张地出来 */
  index: number;
  text: string;
  from: string;
  to: string;
  provider: ProviderInfo;
  wait: number;
  again: number;
  /** 译文大概几行，等的时候先留这么高 */
  lines: number;
  primary: boolean;
  onDetected?: (d: { from: string; to: string }) => void;
  onReport: (index: number, source: string, result: TranslateResult) => void;
  onCopied: (source: string, result: TranslateResult) => void;
}) {
  const { t } = useTranslation();
  const { loading, result, error, run, source, quiet, before, slow } = useTranslate(text, from, to, provider.id, wait, again, true);
  useEffect(() => {
    if (result) onReport(index, source, result);
  }, [result, source, index, onReport]);
  const [collapsed, setCollapsed] = useState(() => loadCollapsed().has(provider.id));
  useEffect(() => {
    if (result) onDetected?.({ from: result.from, to: result.to });
  }, [result, onDetected]);
  // 没翻出来的只占标题一行，原因写在名字后面，点一下展开看全文；刚失败过、这次还在等的也只占一行。
  // 这两种都不动用户自己折没折起来的记录
  const [openError, setOpenError] = useState(false);
  /** 展开看过报错全文：折回去时里面还得是那段字，不能一折就换成别的高度 */
  const [readError, setReadError] = useState(false);
  useEffect(() => {
    setOpenError(false);
    setReadError(false);
  }, [error]);
  const waiting = loading && !result;
  const folded = error ? !openError : waiting && quiet ? true : collapsed;
  const toggle = () => {
    if (error) {
      setOpenError(!openError);
      setReadError(true);
      return;
    }
    // 刚失败过、又在等：折着不是用户折的，里面也还没有东西可看。这时点一下什么都不会动，不能悄悄记成"以后都折着"
    if (waiting && quiet) return;
    saveCollapsed(provider.id, !collapsed);
    setCollapsed(!collapsed);
  };
  // 点了复制：按钮上的图标换成对勾一小会儿（面板常常就在手边，不用等右下角的提示）
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1400);
    return () => window.clearTimeout(timer);
  }, [copied]);
  return (
    <section
      className="tr-card"
      data-primary={primary || undefined}
      data-collapsed={folded || undefined}
      data-failed={!!error || undefined}
      style={{ '--tr-i': Math.min(index, 6) } as React.CSSProperties}
    >
      <header
        className="tr-card__head"
        role="button"
        tabIndex={0}
        aria-expanded={!folded}
        title={error ?? (folded ? t('translate.expand') : t('translate.collapse'))}
        onClick={toggle}
        onKeyDown={(e) => e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ') && (e.preventDefault(), toggle())}
      >
        <ChevronRight className="tr-card__chev" size={13} strokeWidth={2} />
        <ProviderLogo id={provider.id} size={15} />
        <span className="tr-card__name">{provider.name}</span>
        {primary && <span className="tr-card__badge">{t('settings.translate.default')}</span>}
        {/* 折起来时在标题后面露一行译文；没翻出来时是一句原因；等得久了说一声还在翻 */}
        <span className="tr-card__peek">
          {error ? (
            !openError && error
          ) : slow ? (
            <span className="tr-slow" role="status">
              {t('translate.slow')}
            </span>
          ) : (
            folded && (result ? result.text : waiting && <i className="tr-wait__line" />)
          )}
        </span>
        <span className="tr-card__tools" onClick={(e) => e.stopPropagation()}>
          {error ? (
            // 没有译文可读、可复制：只留重试，地方让给那句原因
            <IconButton icon={RotateCw} size="sm" label={t('common.retry')} onClick={() => void run(true)} />
          ) : (
            <>
              <SpeakButton text={result?.text ?? ''} lang={result?.to} />
              <IconButton
                icon={copied ? Check : Copy}
                size="sm"
                className={copied ? 'tr-card__copied' : undefined}
                label={t('translate.copy')}
                // 变淡的是上一段原文的译文，新的还没来：这时点复制拿到的不是用户要的那段
                disabled={!result || loading}
                onClick={() => {
                  if (!result) return;
                  copyText(result.text, t('translate.copied'));
                  setCopied(true);
                  onCopied(source, result);
                }}
              />
            </>
          )}
        </span>
      </header>
      {/* 折叠 / 展开是把这一层的高度在 0 和内容高度之间过渡（网格的 0fr ↔ 1fr），不是直接拿掉 */}
      <div className="tr-card__fold" aria-hidden={folded || undefined}>
        <div className="tr-card__body cn-selectable">
          {error && !readError && before !== null ? (
            // 刚失败、正在折起来：里面还放着原来的东西（旧译文，或者下面的占位）。一换成那句报错，高度先掉一截再折，看着是一跳
            <div key={before} className="tr-reveal" data-stale>
              {before}
            </div>
          ) : waiting || (error && !readError) ? (
            <Placeholder lines={lines} />
          ) : error ? (
            <div className="tr-box__error">
              {error}
              {openError && <RecoveryActions providers={[provider.id]} />}
            </div>
          ) : (
            // 译文到了：换一个 key 让它重新入场（从偏下一点浮上来）。换了一段原文时旧译文先变淡，新的来了再换掉，
            // 从那么淡开始变清楚（data-swap），不从全空开始：不然每划一次字都先空一下，看着是一闪
            <div key={result?.text} className="tr-reveal" data-swap={before !== null || undefined} data-stale={loading || undefined}>
              {result?.text}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

function SingleResult({
  text,
  from,
  to,
  providers,
  wait,
  again,
  lines,
  compact,
  onDetected,
  onReport,
  onCopied,
}: {
  text: string;
  from: string;
  to: string;
  providers: ProviderInfo[];
  wait: number;
  again: number;
  lines: number;
  compact: boolean;
  onDetected: (d: { from: string; to: string }) => void;
  onReport: (index: number, source: string, result: TranslateResult) => void;
  onCopied: (source: string, result: TranslateResult) => void;
}) {
  const { t } = useTranslation();
  const [provider, setProvider] = useState('auto');
  const { loading, result, error, run, source, before, slow } = useTranslate(text, from, to, provider, wait, again);
  useEffect(() => {
    if (result) onReport(0, source, result);
  }, [result, source, onReport]);
  useEffect(() => {
    if (result) onDetected({ from: result.from, to: result.to });
  }, [result, onDetected]);
  const usedProvider = providers.find((p) => p.id === result?.provider)?.name;
  const stillWorking = slow && (
    <span className="tr-slow" role="status">
      {t('translate.slow')}
    </span>
  );
  return (
    <>
      <div className="tr-box__result cn-selectable">
        {loading && !result ? (
          <Placeholder lines={lines} />
        ) : error ? (
          <div className="tr-box__error">
            <div>{error}</div>
            <RecoveryActions
              providers={provider === 'auto' ? providers.map((p) => p.id) : [provider]}
              retry={() => void run(true)}
              auto={provider !== 'auto' && providers.length > 1 ? () => setProvider('auto') : undefined}
            />
          </div>
        ) : (
          <div key={result?.text} className="tr-reveal" data-swap={before !== null || undefined} data-stale={loading || undefined}>
            {result?.text}
          </div>
        )}
      </div>
      <div className="tr-box__foot">
        {compact ? (
          <span className="tr-box__provider">{stillWorking || (usedProvider && `${usedProvider}${result?.cached ? ` · ${t('translate.cached')}` : ''}`)}</span>
        ) : (
          <>
            <Select
              value={provider}
              width={120}
              options={[{ value: 'auto', label: t('translate.autoProvider') }, ...providers.map((p) => ({ value: p.id, label: p.name }))]}
              onChange={setProvider}
            />
            {(stillWorking || (provider === 'auto' && usedProvider)) && <span className="tr-box__provider">{stillWorking || usedProvider}</span>}
          </>
        )}
        <SpeakButton text={result?.text ?? ''} lang={result?.to} />
        <Button
          size="sm"
          icon={Copy}
          disabled={!result || loading}
          onClick={() => {
            if (!result) return;
            copyText(result.text, t('translate.copied'));
            onCopied(source, result);
          }}
        >
          {t('translate.copy')}
        </Button>
      </div>
    </>
  );
}
