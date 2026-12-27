// 设置 → AI：服务、对话、快捷提问、对话窗口、让 AI 工具连接（MCP）。
//
// 服务一行一个，地址、密钥、模型都在点开的弹窗里（AiServiceDialog）：加到十个也只是十行，下面的对话设置不会被推走。
// 列表只问「存没存过密钥」（ai.keyIds），不解密、不碰钥匙串；打码后的样子打开弹窗才查。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { BookOpen, ChevronDown, Pencil, Plus, Power, PowerOff, Sparkles, Trash2 } from 'lucide-react';
import { useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { ai } from '@/lib/ipc';
import { THINKING_LEVELS, type AiProvider, type QuickPrompt } from '@/lib/types';
import { Button, EmptyState, Segmented, Select } from '@/ui/controls';
import { confirmDialog, DropdownMenu, notify, type MenuItemSpec } from '@/ui/overlays';
import { AiLogo } from '@/views/translate/ProviderLogo';

import { AiGuideDialog } from '../AiGuide';
import { AI_PRESETS, brandOf, presetName, type AiPreset } from '../aiPresets';
import { aiState, clearGoneModels, defaultTarget, modelLabel, uniqueName } from '../aiProviderState';
import { McpSettingsGroup } from '../McpSettings';
import { ServiceList, ServiceRow, useRowFocus } from '../serviceParts';
import { Grid, Group, More, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { AiServiceDialog, useAntigravityStatus } from './AiServiceDialog';
import { PromptDialog } from './PromptDialog';

const newId = () => crypto.randomUUID().replace(/-/g, '').slice(0, 10);

export function AiPage({ settings, set }: SettingsPageProps) {
  return (
    <>
      <ServicesGroup settings={settings} set={set} />
      <ChatGroup settings={settings} set={set} />
      <PromptsGroup settings={settings} set={set} />
      <LookGroup settings={settings} set={set} />
      <McpSettingsGroup settings={settings} set={set} />
    </>
  );
}

function ServicesGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const { providers } = settings.ai;
  const keyIds = useQuery({ queryKey: ['ai-key-ids'], queryFn: ai.keyIds, enabled: providers.length > 0 });
  const agy = useAntigravityStatus(providers.some((p) => p.enabled && p.kind === 'antigravity'));
  const target = defaultTarget(settings.ai);
  /** 打开着的服务；`fresh` 是刚加进来的 */
  const [open, setOpen] = useState<{ id: string; fresh?: boolean } | null>(null);
  const [guide, setGuide] = useState(false);
  const opened = open && providers.find((p) => p.id === open.id);
  const addButton = useRef<HTMLButtonElement>(null);
  const guideButton = useRef<HTMLButtonElement>(null);
  const landing = useRowFocus(providers.map((p) => p.id), addButton);

  // 弹窗里的那几项，从每一行都搜得到
  const inside = ['apiKey', 'baseUrl', 'kind', 'detect'].map((k) => t(`settings.ai.${k}`)).join(' ');

  const add = (preset?: AiPreset) => {
    const id = newId();
    set((d) => {
      d.ai.providers.push({
        id,
        name: uniqueName(preset ? presetName(preset) : t('settings.ai.customProvider'), d.ai.providers.map((p) => p.name)),
        kind: preset?.kind ?? 'openai',
        baseUrl: preset?.baseUrl ?? '',
        // Antigravity 不检测也能用：default = 跟它自己里面选的模型一样
        models: preset?.kind === 'antigravity' ? ['default'] : [],
        enabled: true,
      });
    });
    return { id, fresh: true };
  };
  const toggle = (id: string, on: boolean) =>
    set((d) => {
      const p = d.ai.providers.find((x) => x.id === id);
      if (p) p.enabled = on;
    });

  const remove = async (p: AiProvider) => {
    const rest = { ...settings.ai, providers: providers.filter((x) => x.id !== p.id) };
    const next = defaultTarget(rest);
    const body =
      target?.provider.id !== p.id
        ? t('settings.ai.removeBody')
        : next
          ? t('settings.ai.removeNext', { next: modelLabel(next.provider, next.model) })
          : t('settings.ai.removeLast');
    if (!(await confirmDialog({ title: t('settings.translate.removeTitle', { name: p.name }), body, confirmLabel: t('common.delete'), danger: true }))) return;
    // 先删密钥再删服务：反过来的话，密钥没删成就再也找不到它了
    try {
      await ai.setKey(p.id, null);
    } catch (err) {
      return notify.error(err);
    }
    landing.leave(p.id);
    setOpen(null);
    set((d) => {
      d.ai.providers = d.ai.providers.filter((x) => x.id !== p.id);
      clearGoneModels(d, p.id);
    });
    qc.removeQueries({ queryKey: ['ai-found', p.id] });
    void qc.invalidateQueries({ queryKey: ['ai-key-ids'] });
  };

  return (
    <Group
      id="ai"
      title={t('settings.page.aiServices')}
      hint={t('settings.ai.note')}
      search={`${t('settings.ai.addProvider')} ${t('settings.ai.guide.title')}`}
      action={
        // 一个都没有时，这两个按钮在下面那块空状态里
        providers.length > 0 && (
          <>
            <Button ref={guideButton} size="sm" icon={BookOpen} onClick={() => setGuide(true)}>
              {t('settings.ai.tutorial')}
            </Button>
            <AddMenu onAdd={add} onOpen={setOpen}>
              <Button ref={addButton} size="sm" icon={Plus} title={t('settings.ai.addProviderDesc')}>
                {t('settings.ai.addProvider')}
                <ChevronDown size={12} strokeWidth={2} />
              </Button>
            </AddMenu>
          </>
        )
      }
    >
      {providers.length === 0 ? (
        <div className="svc-empty" data-item>
          <EmptyState
            icon={Sparkles}
            title={t('settings.ai.noProviders')}
            description={t('settings.ai.noProvidersDesc')}
            action={
              <div className="svc-empty__actions">
                <AddMenu align="center" onAdd={add} onOpen={setOpen}>
                  <Button ref={addButton} variant="primary" icon={Plus} title={t('settings.ai.addProviderDesc')}>
                    {t('settings.ai.addProvider')}
                  </Button>
                </AddMenu>
                <button type="button" className="ai-guide__link" onClick={() => setGuide(true)}>
                  {t('settings.ai.guideLink')}
                </button>
              </div>
            }
          />
        </div>
      ) : (
        <ServiceList ids={providers.map((p) => p.id)}>
          {providers.map((p) => {
            const state = aiState(p, keyIds.data?.includes(p.id), agy.data, agy.error);
            return (
              <ServiceRow
                key={p.id}
                id={p.id}
                name={p.name}
                logo={<AiLogo brand={brandOf(p)} id={p.id} name={p.name} />}
                badge={target?.provider.id === p.id ? t('settings.translate.default') : undefined}
                state={state.key === 'unknown' ? null : t(`settings.ai.state.${state.key}`, { count: p.models.length })}
                todo={state.todo}
                enabled={p.enabled}
                search={[inside, ...p.models].join(' ')}
                onToggle={(on) => toggle(p.id, on)}
                onOpen={() => setOpen({ id: p.id })}
                onRemove={() => void remove(p)}
                menu={[
                  { label: t('settings.ai.edit'), icon: Pencil, onSelect: () => setOpen({ id: p.id }) },
                  { label: t(p.enabled ? 'settings.ai.disable' : 'settings.ai.enable'), icon: p.enabled ? PowerOff : Power, onSelect: () => toggle(p.id, !p.enabled) },
                  { separator: true },
                  { label: t('common.delete'), icon: Trash2, danger: true, onSelect: () => void remove(p) },
                ]}
              />
            );
          })}
        </ServiceList>
      )}

      {opened && (
        <AiServiceDialog
          key={opened.id}
          provider={opened}
          others={providers.filter((p) => p.id !== opened.id).map((p) => p.name)}
          fresh={open.fresh}
          defaultModel={target?.provider.id === opened.id ? target.model : undefined}
          hasKey={!!keyIds.data?.includes(opened.id)}
          set={set}
          onClose={() => setOpen(null)}
          onRemove={() => void remove(opened)}
          returnTo={() => landing.back(opened.id)}
        />
      )}
      {guide && (
        <AiGuideDialog
          onClose={() => setGuide(false)}
          returnTo={() => guideButton.current ?? addButton.current}
          onAdd={() => {
            setGuide(false);
            setOpen(add(AI_PRESETS.find((p) => p.brand === 'glm')));
          }}
        />
      )}
    </Group>
  );
}

/** 「添加服务」的菜单。选中后等菜单收好再开弹窗：同时开的话，菜单收起时会把焦点从弹窗里抢回来 */
function AddMenu({
  align,
  onAdd,
  onOpen,
  children,
}: {
  align?: 'start' | 'center' | 'end';
  onAdd: (preset?: AiPreset) => { id: string; fresh: boolean };
  onOpen: (added: { id: string; fresh: boolean }) => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const picked = useRef<{ preset?: AiPreset } | null>(null);
  const items: MenuItemSpec[] = [
    ...AI_PRESETS.map((preset) => ({
      label: presetName(preset),
      leading: <AiLogo brand={preset.brand} id={preset.brand} name={preset.name} size={20} />,
      onSelect: () => void (picked.current = { preset }),
    })),
    { separator: true },
    { label: t('settings.ai.customProvider'), leading: <Plus className="svc-menu__plus" size={16} strokeWidth={2} />, onSelect: () => void (picked.current = {}) },
  ];
  return (
    <DropdownMenu
      align={align}
      items={items}
      onCloseAutoFocus={(e) => {
        if (!picked.current) return;
        e.preventDefault();
        const { preset } = picked.current;
        picked.current = null;
        onOpen(onAdd(preset));
      }}
    >
      {children}
    </DropdownMenu>
  );
}

/** 历史对话保留天数的几档（0 = 永久） */
const HISTORY_DAYS = [7, 30, 90, 180, 365, 0];
/** 「不保存」和保留几天并成一个下拉：选不保存只关掉保存，天数还记着 */
const OFF = 'off';

function ChatGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const cfg = settings.ai;
  const [editing, setEditing] = useState(false);
  const models = cfg.providers.filter((p) => p.enabled).flatMap((p) => p.models.map((m) => ({ value: `${p.id}/${m}`, label: modelLabel(p, m) })));
  const target = defaultTarget(cfg);
  const none = [{ value: '', label: t('settings.ai.noModelYet') }];
  const days = cfg.historyDays ?? 90;
  // 手改配置写了别的天数：补进去，不然下拉框显示不出当前值
  const choices = HISTORY_DAYS.includes(days) ? HISTORY_DAYS : [...HISTORY_DAYS.slice(0, -1), days].sort((a, b) => a - b).concat(0);
  const daysLabel = (n: number) => (HISTORY_DAYS.includes(n) ? t(`settings.ai.historyDaysOptions.${n}`) : t('translateHistory.days', { count: n }));
  return (
    <Group id="ai-chat" title={t('settings.ai.chatTitle')}>
      <Row title={t('settings.ai.defaultModel')}>
        <Select
          value={target ? `${target.provider.id}/${target.model}` : ''}
          disabled={models.length === 0}
          width={260}
          options={models.length ? models : none}
          onChange={(v) => set((d) => void (d.ai.defaultModel = v))}
        />
      </Row>
      <Row title={t('settings.ai.visionModel')} hint={t('settings.ai.visionModelDesc')}>
        <Select
          value={models.some((m) => m.value === cfg.visionModel) ? cfg.visionModel : ''}
          disabled={models.length === 0}
          width={260}
          options={models.length ? [{ value: '', label: t('settings.ai.visionModelSame') }, ...models] : none}
          onChange={(v) => set((d) => void (d.ai.visionModel = v))}
        />
      </Row>
      <Row title={t('settings.ai.thinking')} hint={t('settings.ai.thinkingDesc')}>
        <Segmented value={cfg.thinking} options={THINKING_LEVELS.map((v) => ({ value: v, label: t(`ai.thinkingLevels.${v}`) }))} onChange={(v) => set((d) => void (d.ai.thinking = v))} />
      </Row>
      <Row title={t('settings.ai.systemPrompt')} desc={<span className="svc-line">{firstLine(cfg.systemPrompt) || t('settings.page.notSet')}</span>} hint={t('settings.ai.systemPromptDesc')}>
        <Button size="sm" onClick={() => setEditing(true)}>
          {t('settings.ai.edit')}
        </Button>
      </Row>
      <Row
        title={t('settings.ai.saveHistory')}
        hint={
          <>
            {t('settings.ai.saveHistoryDesc')}
            <br />
            {t('settings.ai.historyDaysDesc')}
          </>
        }
        search={t('settings.ai.historyDays')}
      >
        <Select
          value={(cfg.saveHistory ?? true) ? String(days) : OFF}
          options={[{ value: OFF, label: t('settings.page.dontSave') }, ...choices.map((n) => ({ value: String(n), label: daysLabel(n) }))]}
          onChange={(v) =>
            set((d) => {
              d.ai.saveHistory = v !== OFF;
              if (v !== OFF) d.ai.historyDays = Number(v);
            })
          }
        />
      </Row>
      <More label={t('settings.page.aiMore')}>
        <Row title={t('settings.ai.temperature')} hint={t('settings.ai.temperatureDesc')}>
          <ValueSlider value={Math.round(cfg.temperature * 10)} min={0} max={20} format={(v) => (v / 10).toFixed(1)} label={t('settings.ai.temperature')} onChange={(v) => set((d) => void (d.ai.temperature = v / 10))} />
        </Row>
        <Row title={t('settings.ai.maxTokens')}>
          <Select
            value={String(cfg.maxTokens)}
            options={['0', '1024', '2048', '4096', '8192', '16384'].map((v) => ({ value: v, label: v === '0' ? t('settings.ai.providerDefault') : v }))}
            onChange={(v) => set((d) => void (d.ai.maxTokens = Number(v)))}
          />
        </Row>
      </More>
      {editing && (
        <PromptDialog
          title={t('settings.ai.systemPrompt')}
          prompt={cfg.systemPrompt}
          note={t('settings.ai.systemPromptDesc')}
          onSave={({ prompt }) => set((d) => void (d.ai.systemPrompt = prompt ?? d.ai.systemPrompt))}
          onClose={() => setEditing(false)}
        />
      )}
    </Group>
  );
}

/** 内容的第一行，当列表里的预览；占位的 {text} 不算内容 */
const firstLine = (text: string) =>
  text
    .replaceAll('{text}', '')
    .split('\n')
    .map((l) => l.trim())
    .find(Boolean) ?? '';

const BLANK_PROMPT = '{text}';

function PromptsGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const prompts = settings.ai.quickPrompts;
  const [open, setOpen] = useState<{ id: string; fresh?: boolean } | null>(null);
  const opened = open && prompts.find((q) => q.id === open.id);
  const addButton = useRef<HTMLButtonElement>(null);
  const landing = useRowFocus(prompts.map((q) => q.id), addButton);

  const remove = async (q: QuickPrompt) => {
    if (!(await confirmDialog({ title: t('settings.translate.removeTitle', { name: q.label }), confirmLabel: t('common.delete'), danger: true }))) return;
    landing.leave(q.id);
    setOpen(null);
    set((d) => void (d.ai.quickPrompts = d.ai.quickPrompts.filter((x) => x.id !== q.id)));
  };

  /** 新加的什么都没改就关掉：不留一条空的 */
  const close = () => {
    if (open?.fresh) set((d) => void (d.ai.quickPrompts = d.ai.quickPrompts.filter((q) => q.id !== open.id || q.label !== t('settings.ai.newPrompt') || q.prompt !== BLANK_PROMPT)));
    setOpen(null);
  };

  return (
    <Group
      id="ai-prompts"
      title={t('settings.ai.quickTitle')}
      hint={t('settings.ai.quickNote')}
      search={t('settings.ai.addPrompt')}
      action={
        <Button
          ref={addButton}
          size="sm"
          icon={Plus}
          onClick={() => {
            const fresh: QuickPrompt = { id: newId(), label: t('settings.ai.newPrompt'), prompt: BLANK_PROMPT };
            set((d) => void d.ai.quickPrompts.push(fresh));
            setOpen({ id: fresh.id, fresh: true });
          }}
        >
          {t('settings.ai.add')}
        </Button>
      }
    >
      {prompts.length === 0 && (
        <div className="svc-none" data-item>
          {t('settings.ai.noPrompts')}
        </div>
      )}
      <ServiceList ids={prompts.map((q) => q.id)}>
        {prompts.map((q) => (
          <ServiceRow
            key={q.id}
            id={q.id}
            name={q.label}
            text={firstLine(q.prompt)}
            search={q.prompt}
            onOpen={() => setOpen({ id: q.id })}
            onRemove={() => void remove(q)}
            menu={[
              { label: t('settings.ai.edit'), icon: Pencil, onSelect: () => setOpen({ id: q.id }) },
              { separator: true },
              { label: t('settings.ai.removePrompt'), icon: Trash2, danger: true, onSelect: () => void remove(q) },
            ]}
          />
        ))}
      </ServiceList>
      {opened && (
        <PromptDialog
          key={opened.id}
          title={open.fresh ? t('settings.ai.addPrompt') : opened.label}
          label={opened.label}
          prompt={opened.prompt}
          note={t('settings.ai.promptNote')}
          isNew={open.fresh}
          onSave={(patch) =>
            set((d) => {
              const q = d.ai.quickPrompts.find((x) => x.id === opened.id);
              if (q) Object.assign(q, patch);
            })
          }
          onClose={close}
          onRemove={() => void remove(opened)}
          returnTo={() => landing.back(opened.id)}
        />
      )}
    </Group>
  );
}

function LookGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const { panel } = settings.ai;
  return (
    <Group id="ai-look" title={t('settings.ai.lookTitle')} search={t('settings.section.appearance')}>
      <Grid>
        <Row title={t('settings.ai.fontSize')}>
          <ValueSlider value={panel.fontSize} min={12} max={20} format={(v) => `${v}px`} label={t('settings.ai.fontSize')} live onChange={(v) => set((d) => void (d.ai.panel.fontSize = v))} />
        </Row>
        <Row title={t('settings.ai.layout')}>
          <Segmented
            value={panel.layout}
            options={[
              { value: 'bubble', label: t('settings.ai.bubble') },
              { value: 'plain', label: t('settings.ai.plain') },
            ]}
            onChange={(v) => set((d) => void (d.ai.panel.layout = v))}
          />
        </Row>
      </Grid>
    </Group>
  );
}
