// 设置 → 翻译里的翻译源列表：内置的（免费的网页接口、要自己填密钥的官方接口）和用户自己添加的。
//
// - 和 AI 服务同一种行：按住左边的把手上下拖调整顺序（排在最前面的可用源是默认源），把手上按 ↑ ↓ 也行；点开在弹窗里设置。
// - 弹窗里填密钥、应用 ID、区域……移开焦点就存。密钥存在后端加密的密钥表里，页面上读不回来，只看得到打码后的样子。
// - 列表只问「填没填」，不解密、不碰钥匙串；填的是什么（打码后的密钥、应用 ID）点开弹窗才问。
// - 标题右边的"添加"加一个内置里没有的：AI 模型（OpenAI 兼容接口）、DeepLX、或者自己描述的任意 HTTP 接口。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ChevronDown, Pencil, Plus, Power, PowerOff, Radar, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { translate } from '@/lib/ipc';
import { isImeEnter } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import type { CustomTranslator, ProviderField, ProviderInfo, Settings } from '@/lib/types';
import { Button, Switch, TextField } from '@/ui/controls';
import { confirmDialog, DropdownMenu, notify } from '@/ui/overlays';
import { ProviderLogo } from '@/views/translate/ProviderLogo';

import { Field, Grip, ServiceList, ServiceRow, useRowFocus, useRowSort } from './serviceParts';
import { Group, SettingsDialog, type SetSettings, type SettingsPageProps } from './settingsParts';

type Probe = { state: 'testing' } | { state: 'ok'; ms: number } | { state: 'fail'; error: string };
type Kind = CustomTranslator['kind'];
const KINDS: Kind[] = ['ai', 'deeplx', 'http'];

const newCustom = (kind: Kind, name: string): CustomTranslator => ({
  id: `custom-${Math.random().toString(36).slice(2, 10)}`,
  name,
  kind,
  url: kind === 'ai' ? 'https://api.openai.com/v1' : '',
  model: '',
  prompt: '',
  headers: '',
  body: kind === 'http' ? '{"text": "{text}", "source": "{from}", "target": "{to}"}' : '',
  path: kind === 'http' ? 'data.text' : '',
});

export function TranslateProvidersGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const tr = settings.translate;
  const infos = useQuery({ queryKey: ['translate-providers'], queryFn: translate.providers });
  const info = (id: string): ProviderInfo | undefined => infos.data?.find((p) => p.id === id);
  const refresh = () => void qc.invalidateQueries({ queryKey: ['translate-providers'] });
  const change = (mutate: (d: Settings) => void) => {
    set(mutate);
    // 设置存好要一小会儿，翻译面板和这里都按后端给的列表显示
    window.setTimeout(refresh, 300);
  };

  const [probes, setProbes] = useState<Record<string, Probe | undefined>>({});
  const forget = (id: string) => setProbes((p) => (p[id] ? { ...p, [id]: undefined } : p));
  const probe = async (id: string) => {
    setProbes((p) => ({ ...p, [id]: { state: 'testing' } }));
    const started = performance.now();
    try {
      await translate.text({ text: 'Hello, world.', from: 'en', to: 'zh', provider: id, fresh: true });
      setProbes((p) => ({ ...p, [id]: { state: 'ok', ms: Math.round(performance.now() - started) } }));
    } catch (err) {
      setProbes((p) => ({ ...p, [id]: { state: 'fail', error: err instanceof Error ? err.message : String(err) } }));
    }
  };

  const ids = tr.providers.map((p) => p.id);
  const sort = useRowSort(ids, (next) =>
    change((d) => {
      const byId = new Map(d.translate.providers.map((p) => [p.id, p]));
      d.translate.providers = next.flatMap((id) => byId.get(id) ?? []);
    }),
  );
  const defaultId = tr.providers.find((p) => p.enabled && (info(p.id)?.configured ?? true))?.id;

  /** 打开着的那个；`fresh` 是刚添加的 */
  const [open, setOpen] = useState<{ id: string; fresh?: CustomTranslator } | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const landing = useRowFocus(ids, addButton);
  const toggle = (id: string, on: boolean) =>
    change((d) => {
      const target = d.translate.providers.find((x) => x.id === id);
      if (target) target.enabled = on;
    });
  const drop = (id: string) =>
    change((d) => {
      d.translate.custom = d.translate.custom.filter((x) => x.id !== id);
      d.translate.providers = d.translate.providers.filter((x) => x.id !== id);
    });
  const remove = async (c: CustomTranslator) => {
    if (!(await confirmDialog({ title: t('settings.translate.removeTitle', { name: c.name }), confirmLabel: t('common.delete'), danger: true }))) return;
    // 先删密钥再删这一条：反过来的话，密钥没删成就再也找不到它了
    try {
      await translate.setField(c.id, 'key', null);
    } catch (err) {
      return notify.error(err);
    }
    landing.leave(c.id);
    setOpen(null);
    drop(c.id);
  };
  // 从菜单里加的：等菜单收好再开弹窗，不然菜单收起时会把焦点从弹窗里抢回来
  const picked = useRef<Kind | null>(null);
  const addPicked = () => {
    const c = newCustom(picked.current!, t(`settings.translate.kind.${picked.current!}`));
    picked.current = null;
    change((d) => {
      d.translate.custom.push(c);
      d.translate.providers.push({ id: c.id, enabled: true });
    });
    setOpen({ id: c.id, fresh: c });
  };

  const rows = tr.providers.map((entry) => {
    const meta = info(entry.id);
    const custom = tr.custom.find((c) => c.id === entry.id);
    return {
      ...entry,
      meta,
      custom,
      // 名字还没查回来时先空着，不闪一下 youdao、bing 这种代号
      name: custom?.name ?? meta?.name ?? (infos.isPending ? '' : entry.id),
      desc: custom ? t(`settings.translate.kindDesc.${custom.kind}`) : t(`settings.translate.${entry.id}Desc`, { defaultValue: '' }),
    };
  });
  const opened = open && rows.find((r) => r.id === open.id);

  return (
    <Group
      id="translate-providers"
      title={t('settings.page.providers')}
      hint={t('settings.translate.orderNote')}
      search={t('settings.translate.addCustom')}
      action={
        <DropdownMenu
          items={KINDS.map((kind) => ({ label: t(`settings.translate.kind.${kind}`), onSelect: () => void (picked.current = kind) }))}
          onCloseAutoFocus={(e) => {
            if (!picked.current) return;
            e.preventDefault();
            addPicked();
          }}
        >
          <Button ref={addButton} size="sm" icon={Plus} title={t('settings.translate.addCustomDesc')}>
            {t('settings.translate.add')}
            <ChevronDown size={12} strokeWidth={2} />
          </Button>
        </DropdownMenu>
      }
    >
      <ServiceList ids={ids} listRef={sort.listRef}>
        {rows.map((r) => {
          const p = probes[r.id];
          const ready = r.meta?.configured ?? true;
          const state = !r.meta ? null : r.meta.free ? 'free' : ready ? 'ready' : r.custom ? 'noSetup' : r.enabled ? 'noKey' : 'needKey';
          return (
            <ServiceRow
              key={r.id}
              id={r.id}
              name={r.name}
              grip={<Grip id={r.id} sort={sort} />}
              logo={<ProviderLogo id={r.id} name={r.custom?.name} size={26} />}
              badge={r.id === defaultId ? t('settings.translate.default') : undefined}
              state={
                p?.state === 'ok' ? (
                  t('settings.translate.probeOk', { ms: p.ms })
                ) : p?.state === 'fail' ? (
                  <span className="set-row__error">{r.meta?.free ? p.error : t('settings.translate.probeFail')}</span>
                ) : p ? (
                  // 从右键菜单里检测的，弹窗没开，在这里说一声
                  t('settings.ai.state.agyChecking')
                ) : (
                  state && t(`settings.translate.state.${state}`)
                )
              }
              tip={p?.state === 'fail' ? p.error : undefined}
              todo={!p && r.enabled && !ready}
              enabled={r.enabled}
              search={r.desc}
              onToggle={(on) => toggle(r.id, on)}
              onOpen={() => setOpen({ id: r.id })}
              onRemove={r.custom && (() => void remove(r.custom!))}
              menu={[
                { label: t('settings.ai.edit'), icon: Pencil, onSelect: () => setOpen({ id: r.id }) },
                { label: t('settings.translate.probe'), icon: Radar, disabled: !ready, onSelect: () => void probe(r.id) },
                { label: t(r.enabled ? 'settings.ai.disable' : 'settings.ai.enable'), icon: r.enabled ? PowerOff : Power, onSelect: () => toggle(r.id, !r.enabled) },
                ...(r.custom ? [{ separator: true }, { label: t('common.delete'), icon: Trash2, danger: true, onSelect: () => void remove(r.custom!) }] : []),
              ]}
            />
          );
        })}
      </ServiceList>

      {opened && (
        <ProviderDialog
          key={opened.id}
          id={opened.id}
          name={opened.name}
          desc={opened.desc}
          enabled={opened.enabled}
          fields={opened.custom ? (opened.meta?.fields ?? [CUSTOM_KEY]).map((f) => ({ ...f, label: t('settings.ai.apiKey') })) : (opened.meta?.fields ?? [])}
          custom={opened.custom}
          settings={settings}
          set={change}
          probe={probes[opened.id]}
          onProbe={() => probe(opened.id)}
          onEdited={() => {
            // 换了密钥、地址：上次的检测结果不算数了
            forget(opened.id);
            refresh();
          }}
          onToggle={(on) => toggle(opened.id, on)}
          onRemove={opened.custom && (() => void remove(opened.custom!))}
          onClose={(edited) => {
            const now = useSettingsStore.getState().settings?.translate.custom.find((c) => c.id === opened.id);
            // 刚加的什么都没填就关掉：不留一条空的
            if (open.fresh && !edited && now && JSON.stringify(now) === JSON.stringify(open.fresh)) drop(opened.id);
            setOpen(null);
          }}
          returnTo={() => landing.back(opened.id)}
        />
      )}
    </Group>
  );
}

/** 自己加的翻译都只有「密钥」一项。刚加的要等设置存好后端才给，先按这个画：晚一步冒出来，弹窗会跳一下 */
const CUSTOM_KEY: ProviderField = { key: 'key', label: '', secret: true, required: false, hint: '', set: false };

/** 一个翻译源的弹窗：自己加的先填名字、地址这些（存在设置里），再是密钥一类的（存进密钥表），最后检测 */
function ProviderDialog({
  id,
  name,
  desc,
  enabled,
  fields,
  custom,
  settings,
  set,
  probe,
  onProbe,
  onEdited,
  onToggle,
  onRemove,
  onClose,
  returnTo,
}: {
  id: string;
  name: string;
  desc: string;
  enabled: boolean;
  fields: ProviderField[];
  custom?: CustomTranslator;
  settings: Settings;
  set: SetSettings;
  probe?: Probe;
  onProbe: () => Promise<void>;
  onEdited: () => void;
  onToggle: (on: boolean) => void;
  onRemove?: () => void;
  /** `edited`：存过密钥一类的 */
  onClose: (edited: boolean) => void;
  returnTo: () => HTMLElement | null | undefined;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const box = useRef<HTMLDivElement>(null);
  // 填过的几项现在是什么：要解密，可能碰钥匙串，所以打开弹窗、而且填过时才查
  const valuesKey = ['translate-field-values', id];
  const values = useQuery({ queryKey: valuesKey, queryFn: () => translate.fieldValues(id), enabled: fields.some((f) => f.set) });
  /** 正在写的密钥，写成了是 true：检测、删除、关弹窗都要等它。null = 没有在写的 */
  const saving = useRef<Promise<boolean> | null>(null);
  const edited = useRef(false);
  const [waiting, setWaiting] = useState(false);
  const store = (key: string, value: string | null) => {
    edited.current = true;
    // 一个写完再写下一个：同一格连着改两次不会旧的盖掉新的，等的时候也一起等到
    const before = saving.current;
    const job = Promise.resolve(before).then(() => translate.setField(id, key, value));
    const mark = job.then(
      () => before ?? true,
      () => false,
    );
    saving.current = mark;
    void mark.then(() => {
      if (saving.current === mark) saving.current = null;
    });
    return job.then(() => {
      void qc.invalidateQueries({ queryKey: valuesKey });
      onEdited();
    });
  };
  /** 最后一格没存上（钥匙串没给授权）：先拦一次，原因写在那一格下面。再关就让他关 */
  const [closing, setClosing] = useState(false);
  const warned = useRef(false);
  const closed = useRef(false);
  const close = async () => {
    if (saving.current && !closing && !warned.current) {
      setClosing(true);
      const ok = await saving.current;
      if (closed.current) return;
      setClosing(false);
      if (!ok) {
        warned.current = true;
        return;
      }
    }
    closed.current = true;
    onClose(edited.current);
  };
  const updateCustom = (patch: Partial<CustomTranslator>) => {
    onEdited();
    set((d) => {
      const c = d.translate.custom.find((x) => x.id === id);
      if (c) Object.assign(c, patch);
    });
  };
  const run = async () => {
    // 正在填的那一格先存下来，等都写完了再测，不然用的还是旧的
    if (document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
    setWaiting(true);
    await saving.current;
    await useSettingsStore
      .getState()
      .update(() => undefined)
      .catch(notify.error);
    setWaiting(false);
    await onProbe();
  };
  /** 回车：还有没填的必填项就去下一格，都填了就检测 */
  const onEnter = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== 'Enter' || isImeEnter(e)) return;
    const next = [...(box.current?.querySelectorAll<HTMLInputElement>('input[data-need]') ?? [])].find((el) => el !== e.currentTarget && !el.value);
    if (next) next.focus();
    else void run();
  };
  const text = (value: string, onSave: (v: string) => void, opts: { label: string; note?: string; placeholder?: string; need?: boolean; multiline?: boolean }) => (
    <TextRow key={opts.label} {...opts} value={value} onSave={onSave} onEnter={onEnter} />
  );
  const tr = settings.translate;
  return (
    <SettingsDialog
      open
      onClose={() => void close()}
      busy={closing}
      title={name}
      icon={<ProviderLogo id={id} name={custom?.name} size={28} />}
      extra={<Switch checked={enabled} label={t('settings.ai.enable')} onChange={onToggle} />}
      returnTo={returnTo}
      footer={
        onRemove && (
          <Button className="set-danger" onClick={() => void Promise.resolve(saving.current).then(onRemove)}>
            {t('settings.translate.removeCustom')}
          </Button>
        )
      }
    >
      <div ref={box}>
        {desc && <p className="svc-intro">{desc}</p>}
        {custom && (
          <>
            {text(custom.name, (v) => v && updateCustom({ name: v }), { label: t('settings.translate.customName') })}
            {text(custom.url, (v) => updateCustom({ url: v }), {
              label: t(custom.kind === 'ai' ? 'settings.translate.baseUrl' : 'settings.translate.customUrl'),
              note: t(`settings.translate.urlDesc.${custom.kind}`),
              placeholder: custom.kind === 'deeplx' ? 'https://example.com/translate' : 'https://',
              need: true,
            })}
            {custom.kind === 'ai' && text(custom.model, (v) => updateCustom({ model: v }), { label: t('settings.translate.model'), placeholder: 'gpt-4o-mini', need: true })}
          </>
        )}
        {id === 'openai' && (
          <>
            {text(tr.customBaseUrl, (v) => (onEdited(), set((d) => void (d.translate.customBaseUrl = v))), { label: t('settings.translate.baseUrl'), note: t('settings.translate.baseUrlDesc') })}
            {text(tr.customModel, (v) => (onEdited(), set((d) => void (d.translate.customModel = v))), { label: t('settings.translate.model') })}
          </>
        )}
        {fields.map((f) => (
          <SecretRow
            key={f.key}
            field={f}
            value={f.set ? values.data?.[f.key] : undefined}
            unreadable={f.set && values.isSuccess && !values.isFetching && values.data[f.key] === undefined}
            onEnter={onEnter}
            save={(value) => store(f.key, value)}
          />
        ))}
        {custom?.kind === 'ai' && text(custom.prompt, (v) => updateCustom({ prompt: v }), { label: t('settings.translate.customPrompt'), note: t('settings.translate.customPromptDesc'), multiline: true })}
        {custom?.kind === 'http' && (
          <>
            {text(custom.headers, (v) => updateCustom({ headers: v }), {
              label: t('settings.translate.customHeaders'),
              note: t('settings.translate.customHeadersDesc'),
              placeholder: 'Authorization: Bearer {key}',
              multiline: true,
            })}
            {text(custom.body, (v) => updateCustom({ body: v }), { label: t('settings.translate.customBody'), note: t('settings.translate.customBodyDesc'), multiline: true })}
            {text(custom.path, (v) => updateCustom({ path: v }), { label: t('settings.translate.customPath'), note: t('settings.translate.customPathDesc'), placeholder: 'data.translations.0.text' })}
          </>
        )}
        <Field label={t('settings.translate.tryIt')} error={probe?.state === 'fail' ? probe.error : null}>
          <Button icon={Radar} loading={waiting || probe?.state === 'testing'} onClick={() => void run()}>
            {t('settings.translate.probe')}
          </Button>
          {probe?.state === 'ok' && <span className="set-row__ok">{t('settings.translate.probeOk', { ms: probe.ms })}</span>}
        </Field>
      </div>
    </SettingsDialog>
  );
}

/** 一项要存进密钥表的（密钥、应用 ID……）：移开焦点就存；存过的密钥显示成打码的占位字。没存上时框里的字留着 */
function SecretRow({
  field,
  value,
  unreadable,
  save,
  onEnter,
}: {
  field: ProviderField;
  /** 填的是什么（密钥是打码后的）。没填过、还在解密、解不开都是 undefined */
  value: string | undefined;
  /** 填过，但解不开（钥匙串没给授权、换了电脑） */
  unreadable: boolean;
  save: (value: string | null) => Promise<void>;
  onEnter: (e: KeyboardEvent<HTMLInputElement>) => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const known = value ?? '';
  // 应用 ID、区域这些是原样写在框里的，解密出来比框晚。框里还是上次放的那个才换：等的时候（可能停在钥匙串
  // 授权框上）用户已经打了字的不动它。不靠换 key 重建输入框，那样会丢光标
  const box = useRef<HTMLInputElement>(null);
  const placed = useRef(known);
  useEffect(() => {
    if (field.secret || !box.current) return;
    if (box.current.value === placed.current) box.current.value = known;
    placed.current = known;
  }, [known, field.secret]);
  const store = (value: string | null, input?: HTMLInputElement) => {
    setError(null);
    save(value).then(
      () => {
        // 存的时候又接着打了字的，留着
        if (input && field.secret && input.value.trim() === value) input.value = '';
      },
      (err: unknown) => setError(err instanceof Error ? err.message : String(err)),
    );
  };
  return (
    <Field label={field.label} note={field.required ? undefined : t('settings.translate.optional')} error={error ?? (unreadable ? t('settings.ai.keyUnreadable') : null)}>
      <TextField
        ref={box}
        type={field.secret ? 'password' : 'text'}
        autoComplete="new-password"
        defaultValue={field.secret ? '' : known}
        // 填过、还在解密的先空着：写「粘贴密钥」会让人以为没存
        placeholder={field.set && !unreadable ? (field.secret ? known : '') : field.hint || (field.secret ? t('settings.ai.keyPlaceholder') : '')}
        aria-label={field.label}
        data-need={(field.required && (!field.set || unreadable)) || undefined}
        onKeyDown={onEnter}
        onBlur={(e) => {
          const v = e.target.value.trim();
          if (field.secret ? v : v !== known) store(v || null, e.target);
        }}
      />
      {field.set && <Button onClick={() => store(null)}>{t('settings.translate.clear')}</Button>}
    </Field>
  );
}

/** 一行文字的设置项（自定义翻译的名字、地址、模型……存在设置里） */
function TextRow({
  label,
  note,
  value,
  placeholder,
  need,
  multiline,
  onSave,
  onEnter,
}: {
  label: string;
  note?: string;
  value: string;
  placeholder?: string;
  need?: boolean;
  multiline?: boolean;
  onSave: (v: string) => void;
  onEnter: (e: KeyboardEvent<HTMLInputElement>) => void;
}) {
  return (
    <Field label={label} note={note}>
      {multiline ? (
        <textarea
          key={value}
          className="cn-textarea svc-code"
          spellCheck={false}
          defaultValue={value}
          placeholder={placeholder}
          aria-label={label}
          rows={3}
          onBlur={(e) => e.target.value !== value && onSave(e.target.value)}
        />
      ) : (
        <TextField
          key={value}
          defaultValue={value}
          placeholder={placeholder}
          aria-label={label}
          data-need={need || undefined}
          onKeyDown={onEnter}
          onBlur={(e) => e.target.value.trim() !== value && onSave(e.target.value.trim())}
        />
      )}
    </Field>
  );
}
