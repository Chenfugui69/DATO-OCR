// 设置 → 翻译里的"翻译记录"和"术语表"两组。
//
// 术语表存在数据库里（不在设置文件、不参与设置同步），这里直接调命令增删改；改完后端发 glossary-changed，
// 列表重拉。翻译缓存的键里带着用到的术语的指纹，改了术语不会命中旧结果，不用手动清缓存。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { FileInput, Pencil, Plus, Trash2 } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { glossary } from '@/lib/ipc';
import type { GlossaryEntry, GlossaryInput } from '@/lib/types';
import { Button, IconButton, SearchField, Select, Switch, TextField } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';
import { LANGS } from '@/views/translate/TranslateBox';

import { Group, Row, type SettingsPageProps } from './settingsParts';

/** 保留天数能选的几档；0 = 永久 */
const KEEP_DAYS = [7, 30, 90, 180, 365, 0];

/** 「不保存」和保留几天并成一个下拉：选不保存只关掉保存，记着原来的天数，重新选天数时再打开 */
const OFF = 'off';

export function TranslateHistoryGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const tr = settings.translate;
  const days = tr.historyDays ?? 90;
  // 手改配置写了别的天数：补进去，不然下拉框显示不出当前值
  const choices = KEEP_DAYS.includes(days) ? KEEP_DAYS : [...KEEP_DAYS.slice(0, -1), days, 0].sort((a, b) => (a === 0 ? 1 : b === 0 ? -1 : a - b));
  return (
    <Group id="translate-history" title={t('translateHistory.settingsTitle')}>
      <Row
        title={t('translateHistory.save')}
        hint={
          <>
            {t('translateHistory.saveDesc')}
            <br />
            {t('translateHistory.keepDesc')}
          </>
        }
        search={t('translateHistory.keep')}
      >
        <Select
          value={(tr.saveHistory ?? true) ? String(days) : OFF}
          options={[
            { value: OFF, label: t('settings.page.dontSave') },
            ...choices.map((n) => ({ value: String(n), label: n === 0 ? t('translateHistory.forever') : t('translateHistory.days', { count: n }) })),
          ]}
          onChange={(v) =>
            set((d) => {
              d.translate.saveHistory = v !== OFF;
              if (v !== OFF) d.translate.historyDays = Number(v);
            })
          }
        />
      </Row>
    </Group>
  );
}

const EMPTY: GlossaryInput = { id: null, source: '', target: '', lang: '', caseSensitive: false, enabled: true };

export function GlossaryGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const list = useQuery({ queryKey: ['glossary'], queryFn: glossary.list });
  const refresh = () => void qc.invalidateQueries({ queryKey: ['glossary'] });
  useEvent('glossary-changed', refresh);
  const [keyword, setKeyword] = useState('');
  /** 正在编辑 / 新加的那一条（null = 没有） */
  const [draft, setDraft] = useState<GlossaryInput | null>(null);
  const [importing, setImporting] = useState(false);
  const enabled = settings.translate.glossaryEnabled ?? true;

  const langOptions = [{ value: '', label: t('glossary.anyLang') }, ...LANGS.map((l) => ({ value: l, label: t(`lang.${l}`) }))];
  const langName = (l: string) => (l ? t(`lang.${l}`, { defaultValue: l }) : t('glossary.anyLang'));

  const shown = useMemo(() => {
    const all = list.data ?? [];
    const k = keyword.trim().toLowerCase();
    if (!k) return all;
    return all.filter((e) => e.source.toLowerCase().includes(k) || e.target.toLowerCase().includes(k));
  }, [list.data, keyword]);

  const save = (entry: GlossaryInput) =>
    glossary
      .save(entry)
      .then(() => {
        setDraft(null);
        refresh();
      })
      .catch(notify.error);
  const toggle = (e: GlossaryEntry, on: boolean) => void glossary.save({ ...e, enabled: on }).then(refresh).catch(notify.error);
  const remove = (e: GlossaryEntry) =>
    void confirmDialog({ title: t('glossary.deleteTitle', { source: e.source }), confirmLabel: t('common.delete'), danger: true }).then((ok) => {
      if (ok) void glossary.remove([e.id]).then(refresh).catch(notify.error);
    });

  // Select 不收空值：「所有语言」用一个占位值
  const ANY = '__any__';

  return (
    <Group id="glossary" title={t('glossary.title')} hint={t('glossary.note')}>
      <Row title={t('glossary.enabled')} hint={t('glossary.enabledDesc')}>
        <Switch checked={enabled} onChange={(v) => set((d) => void (d.translate.glossaryEnabled = v))} />
      </Row>
      <div className="set-row gl-bar">
        <SearchField value={keyword} onChange={setKeyword} placeholder={t('glossary.search')} style={{ width: 200 }} />
        <span className="gl-count cn-numeric">{t('glossary.count', { count: list.data?.length ?? 0 })}</span>
        <span className="page__spacer" />
        <Button size="sm" icon={FileInput} onClick={() => setImporting((v) => !v)}>
          {t('glossary.importOpen')}
        </Button>
        <Button size="sm" icon={Plus} onClick={() => setDraft({ ...EMPTY })}>
          {t('glossary.add')}
        </Button>
      </div>
      {importing && <ImportPanel langOptions={langOptions} any={ANY} onDone={() => {
            setImporting(false);
            refresh();
          }} />}
      {draft && !draft.id && <DraftRow draft={draft} setDraft={setDraft} langOptions={langOptions} any={ANY} onSave={save} />}
      {shown.length === 0 && !draft && <div className="set-row gl-empty">{t('glossary.empty')}</div>}
      {shown.map((e) =>
        draft?.id === e.id ? (
          <DraftRow key={e.id} draft={draft} setDraft={setDraft} langOptions={langOptions} any={ANY} onSave={save} />
        ) : (
          <div key={e.id} className="set-row gl-item" data-off={!e.enabled || undefined}>
            <Switch checked={e.enabled} label={t('glossary.on')} onChange={(on) => toggle(e, on)} />
            <span className="gl-item__source cn-selectable">{e.source}</span>
            <span className="gl-item__arrow">→</span>
            <span className="gl-item__target cn-selectable" data-keep={!e.target || undefined}>
              {e.target || t('glossary.targetPlaceholder')}
            </span>
            <span className="gl-tag">{langName(e.lang)}</span>
            {e.caseSensitive && (
              <span className="gl-tag" title={t('glossary.caseSensitive')}>
                {t('glossary.caseShort')}
              </span>
            )}
            <IconButton icon={Pencil} size="sm" label={t('glossary.edit')} onClick={() => setDraft({ ...e })} />
            <IconButton icon={Trash2} size="sm" label={t('common.delete')} onClick={() => remove(e)} />
          </div>
        ),
      )}
      <style>{`
        .gl-bar { gap: 8px; justify-content: flex-start; }
        .gl-count { font: var(--cn-text-callout); color: var(--cn-label-secondary); }
        .gl-empty { justify-content: center; color: var(--cn-label-secondary); font: var(--cn-text-callout); }
        .gl-item { gap: 8px; justify-content: flex-start; }
        .gl-item[data-off] .gl-item__source, .gl-item[data-off] .gl-item__target { opacity: 0.45; }
        .gl-item__source { font: var(--cn-text-body); font-weight: 500; overflow-wrap: anywhere; min-width: 0; }
        .gl-item__arrow { color: var(--cn-label-tertiary); flex: none; }
        .gl-item__target { flex: 1; min-width: 0; font: var(--cn-text-body); overflow-wrap: anywhere; }
        .gl-item__target[data-keep] { color: var(--cn-label-secondary); font-style: italic; }
        .gl-tag {
          flex: none; height: 22px; padding: 0 9px; display: inline-grid; place-items: center; border-radius: 999px;
          font: var(--cn-text-caption); color: var(--cn-label-secondary); background: var(--cn-control);
        }
        .gl-edit { gap: 8px; justify-content: flex-start; flex-wrap: wrap; }
        /* 两个输入框分剩下的宽，正好排成一行；真放不下时两个按钮一起换行，不会剩「保存」自己掉到左边 */
        .gl-edit .cn-field { flex: 1 1 120px; width: auto; min-width: 0; }
        .gl-edit__actions { flex: none; margin-left: auto; display: flex; gap: 8px; }
        .gl-import { flex-direction: column; flex-wrap: nowrap; align-items: stretch; gap: 8px; }
        .gl-import .set-row__label { flex: none; }
        .gl-import .set-textarea { width: 100%; min-height: 110px; box-sizing: border-box; }
        .gl-import__opts { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
      `}</style>
    </Group>
  );
}

/** 新加 / 编辑一条的那一行 */
function DraftRow({
  draft,
  setDraft,
  langOptions,
  any,
  onSave,
}: {
  draft: GlossaryInput;
  setDraft: (d: GlossaryInput | null) => void;
  langOptions: { value: string; label: string }[];
  any: string;
  onSave: (d: GlossaryInput) => Promise<void>;
}) {
  const { t } = useTranslation();
  const submit = () => {
    if (draft.source.trim()) void onSave(draft);
  };
  return (
    <div className="set-row gl-edit">
      <TextField
        autoFocus
        value={draft.source}
        placeholder={t('glossary.source')}
        onChange={(e) => setDraft({ ...draft, source: e.target.value })}
        onKeyDown={(e) => e.key === 'Enter' && !e.nativeEvent.isComposing && submit()}
      />
      <span className="gl-item__arrow">→</span>
      <TextField
        value={draft.target}
        placeholder={t('glossary.targetPlaceholder')}
        onChange={(e) => setDraft({ ...draft, target: e.target.value })}
        onKeyDown={(e) => e.key === 'Enter' && !e.nativeEvent.isComposing && submit()}
      />
      <Select
        value={draft.lang || any}
        width={110}
        options={langOptions.map((o) => ({ ...o, value: o.value || any }))}
        onChange={(v) => setDraft({ ...draft, lang: v === any ? '' : v })}
      />
      <button type="button" className="set-chip" data-on={draft.caseSensitive || undefined} title={t('glossary.caseSensitive')} onClick={() => setDraft({ ...draft, caseSensitive: !draft.caseSensitive })}>
        {t('glossary.caseShort')}
      </button>
      <span className="gl-edit__actions">
        <Button size="sm" onClick={() => setDraft(null)}>
          {t('glossary.cancel')}
        </Button>
        <Button size="sm" variant="primary" disabled={!draft.source.trim()} onClick={submit}>
          {t('glossary.save')}
        </Button>
      </span>
    </div>
  );
}

/** 批量导入：粘贴多行 `原词=译法` */
function ImportPanel({ langOptions, any, onDone }: { langOptions: { value: string; label: string }[]; any: string; onDone: () => void }) {
  const { t } = useTranslation();
  const [text, setText] = useState('');
  const [lang, setLang] = useState('');
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [busy, setBusy] = useState(false);
  const run = () => {
    setBusy(true);
    glossary
      .import(text, lang, caseSensitive)
      .then((r) => {
        notify.success(t('glossary.imported', { added: r.added, updated: r.updated, skipped: r.skipped }));
        setText('');
        onDone();
      })
      .catch(notify.error)
      .finally(() => setBusy(false));
  };
  return (
    <div className="set-row gl-import">
      <div className="set-row__label">
        <div className="set-row__title">{t('glossary.importTitle')}</div>
        <div className="set-row__desc">{t('glossary.importDesc')}</div>
      </div>
      <textarea className="set-textarea" spellCheck={false} value={text} placeholder={t('glossary.importPlaceholder')} onChange={(e) => setText(e.target.value)} />
      <div className="gl-import__opts">
        <span className="set-row__desc">{t('glossary.lang')}</span>
        <Select value={lang || any} width={110} options={langOptions.map((o) => ({ ...o, value: o.value || any }))} onChange={(v) => setLang(v === any ? '' : v)} />
        <button type="button" className="set-chip" data-on={caseSensitive || undefined} onClick={() => setCaseSensitive((v) => !v)}>
          {t('glossary.caseSensitive')}
        </button>
        <span className="page__spacer" />
        <Button size="sm" variant="primary" loading={busy} disabled={!text.trim()} onClick={run}>
          {t('glossary.importButton')}
        </Button>
      </div>
    </div>
  );
}
