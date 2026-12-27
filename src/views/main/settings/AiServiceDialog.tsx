// 设置 → AI → 点开一个服务：名称、格式、地址、密钥、挑模型。和页面上一样改了就存，没有「取消」。
//
// 新加一个服务走的也是这里：光标停在密钥框，粘上按回车就去检测，光标落到模型列表，↑ ↓ 和空格勾选，完成。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Copy, Radar, RefreshCw } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { ai, capture, system } from '@/lib/ipc';
import { isImeEnter, isMac } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import type { AiProvider } from '@/lib/types';
import { Button, Segmented, Switch, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { AiLogo } from '@/views/translate/ProviderLogo';

import { brandOf } from '../aiPresets';
import { clearGoneModels, isOffline, isStockName, isUntouched, nameFromUrl, uniqueName } from '../aiProviderState';
import { isLocalAiUrl, normalizeAiBaseUrl } from '../aiUrl';
import { Field } from '../serviceParts';
import { SettingsDialog, type SetSettings } from '../settingsParts';
import { ManualModel, ModelList } from './ModelList';

const messageOf = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** 现在存着的这个服务。事件里刚改完、还没重新渲染时，手上的 props 是旧的 */
const savedProvider = (id: string) => useSettingsStore.getState().settings?.ai.providers.find((x) => x.id === id);

/**
 * 密钥框：移开、按回车就存，存进后端加密的密钥表，页面上读不回来，只看得到打码后的样子。
 * macOS 第一次存要去钥匙串取主密钥，系统可能弹框等用户点：没存上时框里的字留着，不用重新粘一遍。
 */
function useKeyField(id: string, stored: boolean, onSaved: () => void) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const [value, setValue] = useState('');
  const [error, setError] = useState<string | null>(null);
  const typed = useRef('');
  const saving = useRef<{ text: string; done: Promise<boolean> } | null>(null);
  /** 上次没存进去的那份：移开时不再自动重试，不然钥匙串会一遍一遍地问。回车、点检测才再试 */
  const refused = useRef<string | null>(null);
  const has = useRef(stored);
  useEffect(() => void (has.current = stored), [stored]);

  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ['ai-key-ids'] });
    void qc.invalidateQueries({ queryKey: ['ai-keys'] });
  };
  const type = (next: string) => {
    typed.current = next;
    setValue(next);
    setError(null);
  };
  /** 框里的密钥存好没有。没东西要存、存好了都是 true */
  const save = (again = false): Promise<boolean> => {
    const text = typed.current.trim();
    const busy = saving.current;
    if (busy) {
      // 上一把还在存（钥匙串在等用户点），框里又换了一把：等它完了接着存新的，不然检测拿旧的去试，新的也没存
      return busy.done.then((ok) => (typed.current.trim() && typed.current.trim() !== busy.text ? save(again) : ok));
    }
    if (!text) return Promise.resolve(true);
    if (text === refused.current && !again) return Promise.resolve(false);
    const done = ai.setKey(id, text).then(
      () => {
        saving.current = null;
        refused.current = null;
        has.current = true;
        // 存的时候又接着打了字的，留着等下一次
        if (typed.current.trim() === text) type('');
        refresh();
        onSaved();
        return true;
      },
      (err) => {
        saving.current = null;
        refused.current = text;
        // 弹窗已经关了，写在框下面没人看得到
        if (gone.current) notify.error(t('settings.ai.keyLost'));
        else setError(t('settings.ai.keyFailed', { reason: messageOf(err) }));
        return false;
      },
    );
    saving.current = { text, done };
    return done;
  };
  const clear = () =>
    ai.setKey(id, null).then(() => {
      has.current = false;
      refresh();
    }, notify.error);
  // 弹窗已经没了还没存完的（开着时从别处跳到别的页面，或者没等钥匙串就关了）：没存的在这里存，存不上的用提示条说一声
  const gone = useRef(false);
  useEffect(() => {
    gone.current = false;
    return () => {
      gone.current = true;
      const text = typed.current.trim();
      if (!saving.current && text && text !== refused.current) void ai.setKey(id, text).catch(notify.error);
    };
  }, [id]);
  return { value, error, type, save, clear, pending: () => !!typed.current.trim() || !!saving.current, has };
}

export function AiServiceDialog({
  provider: p,
  others,
  fresh,
  defaultModel,
  hasKey,
  set,
  onClose,
  onRemove,
  returnTo,
}: {
  provider: AiProvider;
  /** 别的服务的名字：自动起名时不重复 */
  others: string[];
  /** 刚加进来的服务：什么都没填就关掉的话，悄悄拿掉这一条 */
  fresh?: boolean;
  /** 默认模型在这个服务里的话，是哪个 */
  defaultModel?: string;
  hasKey: boolean;
  set: SetSettings;
  onClose: () => void;
  onRemove: () => void;
  returnTo: () => HTMLElement | null | undefined;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const agy = p.kind === 'antigravity';
  /** 打开时是什么样：关掉时对一下，看填没填过东西 */
  const start = useRef(p);
  const local = !agy && isLocalAiUrl(p.baseUrl);
  const brand = brandOf(p);
  const edit = (mutate: (x: AiProvider) => void) =>
    set((d) => {
      const x = d.ai.providers.find((y) => y.id === p.id);
      if (x) mutate(x);
    });
  const urlInput = useRef<HTMLInputElement>(null);
  const keyInput = useRef<HTMLInputElement>(null);
  const detectButton = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);

  // 打码后的样子要解密，可能碰钥匙串：打开弹窗、而且存过时才查
  const keys = useQuery({ queryKey: ['ai-keys'], queryFn: ai.keys, enabled: hasKey });
  const masked = hasKey ? keys.data?.[p.id] : undefined;
  const unreadable = hasKey && keys.isSuccess && !keys.isFetching && !masked;
  const foundKey = ['ai-found', p.id];
  const forgetFound = () => void qc.resetQueries({ queryKey: foundKey });
  const key = useKeyField(p.id, hasKey, () => {
    // 换了密钥：上次「密钥无效」那句不算数了。检测出来的列表留着，同一家的模型不会变
    if (qc.getQueryState(foundKey)?.status === 'error') forgetFound();
  });

  // ── 模型 ──
  // 检测结果按服务记着：关了弹窗、切走分类再回来都还在，几百个模型的服务不用每次重新拉。
  // 检测到一半换到另一个服务，结果也只会落在它自己名下
  const found = useQuery({ queryKey: foundKey, queryFn: () => ai.models(p.id), enabled: false, staleTime: Infinity, gcTime: Infinity, retry: false });
  const [preparing, setPreparing] = useState(false);
  const detecting = preparing || found.isFetching;
  /** 排在前面的：打开时、检测完时选着的。勾上去掉时不重排，不然点一下那一行就跑到别处去了 */
  const [top, setTop] = useState(p.models);
  const models = useMemo(() => {
    const seen = new Set(top);
    return [...top, ...[...(found.data ?? []), ...p.models].filter((m) => !seen.has(m) && seen.add(m))];
  }, [top, found.data, p.models]);

  const detect = async () => {
    // 正在填的那一格先存下来：检测要用新填的地址和密钥，不是上一次的
    if (document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
    if (!agy && !savedProvider(p.id)?.baseUrl) return urlInput.current?.focus();
    setPreparing(true);
    try {
      if (!(await key.save(true))) return keyInput.current?.focus();
      // 失焦时存的设置还在排队，等它写完
      await useSettingsStore.getState().update(() => undefined);
    } catch (err) {
      return notify.error(err);
    } finally {
      setPreparing(false);
    }
    const result = await found.refetch();
    setTop(savedProvider(p.id)?.models ?? []);
    // 只用键盘的人接着就能勾模型；这时候已经去填别的格子了就不抢
    window.setTimeout(() => {
      const at = document.activeElement;
      if (at && at !== detectButton.current && at.matches('input, textarea, [role="listbox"]')) return;
      (result.data?.length ? list.current : detectButton.current)?.focus();
    });
  };
  const toggle = (model: string, on: boolean) =>
    edit((x) => {
      x.models = x.models.filter((m) => m !== model);
      if (on) x.models.push(model);
    });
  const [manual, setManual] = useState('');
  const addManual = () => {
    const name = manual.trim();
    if (!name) return;
    setManual('');
    toggle(name, true);
    if (!models.includes(name)) setTop((now) => [...now, name]);
  };

  // ── 地址 ──
  const saveUrl = (input: HTMLInputElement) => {
    // 少填了版本号、整个接口地址贴进来之类的，补齐 / 去掉多的，框里也换成补好的
    const url = normalizeAiBaseUrl(input.value, p.kind === 'anthropic' ? 'anthropic' : 'openai');
    input.value = url;
    if (url === p.baseUrl) return;
    forgetFound();
    edit((x) => {
      x.baseUrl = url;
      // 名字没改过的自定义服务：用域名当名字，列表里才分得清
      const named = nameFromUrl(url);
      if (named && isStockName(x.name, t('settings.ai.customProvider'))) x.name = uniqueName(named, others);
    });
  };

  // ── 关掉 ──（SettingsDialog 已经让正在填的那一格失焦、存下来了）
  const [closing, setClosing] = useState(false);
  /** 密钥没存上：先拦一次，把原因给用户看。再关就让他关，不能困在弹窗里 */
  const warned = useRef(false);
  const closed = useRef(false);
  const close = async () => {
    addManual();
    if (key.pending() && !closing && !warned.current) {
      setClosing(true);
      const ok = await key.save();
      // 等的时候用户又关了一次，已经关掉了
      if (closed.current) return;
      setClosing(false);
      if (!ok) {
        warned.current = true;
        keyInput.current?.focus();
        return;
      }
    }
    closed.current = true;
    const now = savedProvider(p.id);
    // 检测成功过的（本机的 Ollama 不用填就能检测）也算动过：留着，列表里会写「还没选模型」
    if (now && fresh && !key.pending() && !found.data && isUntouched(now, start.current, key.has.current)) {
      set((d) => void (d.ai.providers = d.ai.providers.filter((x) => x.id !== p.id)));
    } else {
      set((d) => clearGoneModels(d, p.id));
    }
    onClose();
  };
  const remove = async () => {
    // 刚粘的密钥还在存的话等它存完：先删后存会留下一条再也看不见的密钥
    if (key.pending()) await key.save();
    onRemove();
  };

  const initialFocus = agy || (local && fresh) ? detectButton : !fresh ? undefined : p.baseUrl ? keyInput : urlInput;
  return (
    <SettingsDialog
      open
      onClose={() => void close()}
      busy={closing}
      title={p.name}
      icon={<AiLogo brand={brand} id={p.id} name={p.name} size={28} />}
      extra={<Switch checked={p.enabled} label={t('settings.ai.enable')} onChange={(v) => edit((x) => void (x.enabled = v))} />}
      initialFocus={initialFocus}
      returnTo={returnTo}
      footer={
        <Button className="set-danger" onClick={() => void remove()}>
          {t('settings.ai.removeProvider')}
        </Button>
      }
    >
      {agy ? (
        <AntigravityStatusRows />
      ) : (
        <>
          <Field label={t('settings.ai.name')}>
            <TextField
              key={p.name}
              defaultValue={p.name}
              aria-label={t('settings.ai.name')}
              onBlur={(e) => {
                const name = e.target.value.trim();
                if (!name) e.target.value = p.name;
                else if (name !== p.name) edit((x) => void (x.name = name));
              }}
            />
          </Field>
          <Field label={t('settings.ai.kind')}>
            <Segmented
              value={p.kind}
              options={[
                { value: 'openai', label: t('settings.ai.kindOpenai') },
                { value: 'anthropic', label: 'Anthropic' },
              ]}
              onChange={(v) => {
                if (v === p.kind) return;
                forgetFound();
                edit((x) => {
                  x.kind = v;
                  // 两种格式的地址填法不一样（要不要带 /v1），按新的重新补齐
                  x.baseUrl = normalizeAiBaseUrl(x.baseUrl, v === 'anthropic' ? 'anthropic' : 'openai');
                });
              }}
            />
          </Field>
          {/* 预设填好的地址不用教怎么填 */}
          <Field label={t('settings.ai.baseUrl')} note={brand ? undefined : p.kind === 'anthropic' ? t('settings.ai.baseUrlAnthropic') : t('settings.ai.baseUrlOpenai')}>
            <TextField
              ref={urlInput}
              key={p.baseUrl}
              defaultValue={p.baseUrl}
              inputMode="url"
              placeholder={p.kind === 'anthropic' ? 'https://' : 'https://…/v1'}
              aria-label={t('settings.ai.baseUrl')}
              onBlur={(e) => saveUrl(e.target)}
              onKeyDown={(e) => {
                if (e.key !== 'Enter' || isImeEnter(e)) return;
                // 填好地址接着填密钥；本机的不用密钥，直接检测
                if (isLocalAiUrl(e.currentTarget.value)) void detect();
                else keyInput.current?.focus();
              }}
            />
          </Field>
          <Field
            label={t('settings.ai.apiKey')}
            note={local && !hasKey ? t('settings.ai.keyLocal') : undefined}
            error={key.error ?? (unreadable && !key.value ? t('settings.ai.keyUnreadable') : null)}
          >
            <TextField
              ref={keyInput}
              type="password"
              autoComplete="new-password"
              value={key.value}
              // 存过、还在解密的先空着：写「粘贴密钥」会让人以为没存
              placeholder={masked ? t('settings.ai.keyReplace', { masked }) : hasKey && keys.isFetching ? '' : t('settings.ai.keyPlaceholder')}
              aria-label={t('settings.ai.apiKey')}
              onChange={(e) => {
                warned.current = false;
                key.type(e.target.value);
              }}
              onBlur={() => void key.save()}
              onKeyDown={(e) => e.key === 'Enter' && !isImeEnter(e) && void detect()}
            />
            {hasKey && !key.value && <Button onClick={() => void key.clear()}>{t('settings.translate.clear')}</Button>}
          </Field>
        </>
      )}

      <section className="svc-models">
        <div className="svc-models__head">
          <h3 className="svc-models__title">{t('settings.ai.models')}</h3>
          {p.models.length > 0 && <span className="svc-models__count">{t('settings.ai.picked', { count: p.models.length })}</span>}
          <Button ref={detectButton} icon={Radar} loading={detecting} onClick={() => void detect()}>
            {t('settings.ai.detect')}
          </Button>
        </div>
        <DetectResult error={found.error} count={found.data?.length} busy={detecting} />
        <ModelList
          listRef={list}
          models={models}
          selected={p.models}
          defaultModel={defaultModel}
          label={agy ? (m) => (m === 'default' ? t('settings.ai.agy.sameModel') : m) : undefined}
          empty={t(local || agy || hasKey ? 'settings.ai.detectLocal' : 'settings.ai.detectFirst')}
          onToggle={toggle}
        />
        <ManualModel value={manual} onChange={setManual} onAdd={addManual} />
      </section>
    </SettingsDialog>
  );
}

/** 检测完的一句话：找到几个，或者为什么不行（后端给的原因）。不弹提示条，就写在按钮下面 */
function DetectResult({ error, count, busy }: { error: Error | null; count?: number; busy: boolean }) {
  const { t } = useTranslation();
  let line: ReactNode = null;
  if (error) line = <span className="set-row__error">{messageOf(error)}</span>;
  else if (count === 0) line = <span className="set-row__desc">{t('settings.ai.noModelsFound')}</span>;
  else if (count) line = <span className="set-row__ok">{t('settings.ai.detectOk', { count })}</span>;
  return (
    <div className="svc-models__result" aria-live="polite">
      {!busy && line}
    </div>
  );
}

const AGY_INSTALL = isMac ? 'curl -fsSL https://antigravity.google/cli/install.sh | bash' : 'irm https://antigravity.google/cli/install.ps1 | iex';
const AGY_DOCS = 'https://antigravity.google/docs/cli/';
const AGY_TERMS = 'https://antigravity.google/terms';

/** 本机的 Antigravity CLI 装了没有、登录了没有。列表那一行和弹窗里共用 */
export const useAntigravityStatus = (enabled: boolean) => useQuery({ queryKey: ['antigravity-status'], queryFn: ai.antigravityStatus, staleTime: 30_000, enabled });

/** Antigravity 没有地址和密钥，换成状态：没装给安装命令，没登录给登录命令（命令让用户自己在终端里跑），好了显示版本 */
function AntigravityStatusRows() {
  const { t } = useTranslation();
  const status = useAntigravityStatus(true);
  // 没查成时不拿上一次的结果说事
  const s = status.error ? undefined : status.data;
  const command = !s ? null : !s.installed ? AGY_INSTALL : s.loggedIn ? null : 'agy login';
  const link = (href: string, label: string) => (
    <a
      className="ai-guide__link"
      href={href}
      onClick={(e) => {
        e.preventDefault();
        void system.openUrl(href).catch(notify.error);
      }}
    >
      {label}
    </a>
  );
  return (
    <div className="svc-agy">
      <div className="svc-agy__head">
        {status.error ? (
          // 没查成就说没查成：离线时点「重新检查」也还是查不了，一直写着「正在检查」会让人干等
          <span className={isOffline(status.error) ? undefined : 'set-row__error'}>
            {isOffline(status.error) ? t('settings.ai.agy.offline') : messageOf(status.error)}
          </span>
        ) : s?.installed && s.loggedIn ? (
          <span className="set-row__ok">{t('settings.ai.agy.ready', { version: s.version ?? '' })}</span>
        ) : (
          <span>{!s ? t('settings.ai.agy.checking') : s.installed ? t('settings.ai.agy.signedOut') : t('settings.ai.agy.missing')}</span>
        )}
        <Button icon={RefreshCw} loading={status.isFetching} onClick={() => void status.refetch()}>
          {t('settings.ai.agy.recheck')}
        </Button>
      </div>
      {command && (
        <div className="mcp-snippet">
          <pre className="cn-mono cn-selectable">{command}</pre>
          <Button
            size="sm"
            icon={Copy}
            onClick={() =>
              void capture
                .writeText(command)
                .then(() => notify.success(t('settings.ai.agy.copied')))
                .catch(notify.error)
            }
          >
            {t('common.copy')}
          </Button>
        </div>
      )}
      <p className="set-row__desc">{t('settings.ai.agy.privacy')}</p>
      <p className="svc-agy__links">
        {link(AGY_DOCS, t('settings.ai.agy.docs'))}
        {link(AGY_TERMS, t('settings.ai.agy.terms'))}
      </p>
    </div>
  );
}
