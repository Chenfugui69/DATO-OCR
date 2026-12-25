// 输入框底排的模型胶囊：平时只写模型名（调过思考深度的话后面跟一个字），点开是按服务商分组的模型、
// 思考深度和「管理模型」。
//
// 列表用 role="listbox"：划词面板按 Esc 会收起整个面板，它认这个角色，开着时先只收弹层（lib/hooks.ts 的 useEscape）。

import * as Popover from '@radix-ui/react-popover';
import clsx from 'clsx';
import { Check, ChevronDown, SlidersHorizontal } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { isImeEnter } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import { THINKING_LEVELS, type AiProvider, type ThinkingLevel } from '@/lib/types';
import { Icon, SearchField, Segmented } from '@/ui/controls';
import { notify } from '@/ui/overlays';

export interface ModelOption {
  /** `服务商id/模型名` */
  value: string;
  /** 给人看的模型名 */
  name: string;
  provider: string;
}

/** 模型名里聚合服务加的 `厂商/` 前缀不写：胶囊窄，前缀把真正的名字挤没了 */
const bareModel = (model: string): string => model.split('/').pop() || model;

/** 回答里记的 `服务商 · 模型名` → 只要模型名 */
export const modelName = (label?: string | null): string => {
  if (!label) return '';
  const at = label.lastIndexOf(' · ');
  if (at < 0) return bareModel(label);
  const model = label.slice(at + 3);
  // Antigravity 的「跟它里面选的一样」没有名字可写，写服务商
  return model === 'default' ? label.slice(0, at) : bareModel(model);
};

export function modelOptions(providers: AiProvider[] = []): ModelOption[] {
  return providers
    .filter((p) => p.enabled)
    .flatMap((p) => p.models.map((m) => ({ value: `${p.id}/${m}`, name: modelName(`${p.name} · ${m}`), provider: p.name })));
}

/** 超过这么多个才给搜索框 */
const SEARCH_FROM = 8;

export function ModelPicker({
  options,
  value,
  thinking,
  open,
  onOpenChange,
  onChange,
}: {
  options: ModelOption[];
  value: string;
  thinking: ThinkingLevel;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation();
  const [keyword, setKeyword] = useState('');
  const [at, setAt] = useState(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const current = options.find((o) => o.value === value);
  const groups = new Set(options.map((o) => o.provider)).size;
  const searchable = options.length > SEARCH_FROM;

  const shown = useMemo(() => {
    const words = keyword.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return options.filter((o) => words.every((k) => `${o.provider} ${o.name} ${o.value}`.toLowerCase().includes(k)));
  }, [options, keyword]);

  useEffect(() => {
    if (!open) return;
    setKeyword('');
    setAt(Math.max(0, options.findIndex((o) => o.value === value)));
    // 只在打开那一下对准现在用的那个
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);
  useEffect(() => {
    if (open) list.current?.querySelector('[data-on]')?.scrollIntoView({ block: 'nearest' });
  }, [open, at, keyword]);

  const pick = (o: ModelOption | undefined) => {
    if (!o) return;
    onChange(o.value);
    onOpenChange(false);
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    // 思考深度那一排、「管理模型」自己认回车
    if ((e.target as Element).closest('.ai-models__more')) return;
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (step && shown.length > 0) {
      e.preventDefault();
      setAt((i) => (i + step + shown.length) % shown.length);
    } else if (e.key === 'Enter' && !isImeEnter(e)) {
      e.preventDefault();
      pick(shown[at]);
    }
  };

  const setLevel = (level: ThinkingLevel) =>
    void useSettingsStore
      .getState()
      .update((d) => void (d.ai.thinking = level))
      .catch(notify.error);

  let last = '';
  return (
    <Popover.Root open={open} onOpenChange={onOpenChange}>
      <Popover.Trigger asChild>
        <button ref={trigger} type="button" className="ai-model" aria-label={`${t('ai.chooseModel')} · ${current?.name ?? ''}`}>
          <span className="ai-model__name">{current?.name ?? t('ai.chooseModel')}</span>
          {thinking !== 'auto' && <span className="ai-model__level">· {t(`ai.thinkingLevels.${thinking}`)}</span>}
          <Icon icon={ChevronDown} size={14} className="ai-model__chev" />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          className="cn-popover ai-models"
          side="top"
          align="start"
          sideOffset={8}
          collisionPadding={8}
          // 划词面板的窗口比面板大（顶上有预留、四周有透明边），弹层只能放在面板里面，放到外面会被裁掉
          collisionBoundary={trigger.current?.closest('.pop-shell') ?? undefined}
          onKeyDown={onKeyDown}
          onOpenAutoFocus={(e) => {
            if (searchable) return;
            e.preventDefault();
            list.current?.focus();
          }}
        >
          {searchable && (
            <SearchField
              value={keyword}
              placeholder={t('ai.searchModel')}
              onChange={(v) => {
                setKeyword(v);
                setAt(0);
              }}
            />
          )}
          <div
            ref={list}
            className="ai-models__list"
            role="listbox"
            aria-label={t('ai.chooseModel')}
            aria-activedescendant={shown[at] ? `ai-model-${at}` : undefined}
            tabIndex={-1}
          >
            {shown.length === 0 && <div className="ai-models__none">{t('ai.noModelMatch')}</div>}
            {shown.map((o, i) => {
              const head = groups > 1 && o.provider !== last ? o.provider : null;
              last = o.provider;
              return (
                <div key={o.value} role="presentation">
                  {head && <div className="ai-models__group">{head}</div>}
                  <div
                    id={`ai-model-${i}`}
                    role="option"
                    aria-selected={o.value === value}
                    data-on={i === at || undefined}
                    className={clsx('ai-models__item', o.value === value && 'is-picked')}
                    title={o.value.slice(o.value.indexOf('/') + 1)}
                    onPointerMove={() => i !== at && setAt(i)}
                    onClick={() => pick(o)}
                  >
                    <span>{o.name}</span>
                    {o.value === value && <Icon icon={Check} size={16} strokeWidth={2} />}
                  </div>
                </div>
              );
            })}
          </div>
          <div className="ai-models__more">
            <div className="ai-models__label">{t('ai.thinking')}</div>
            <Segmented value={thinking} options={THINKING_LEVELS.map((l) => ({ value: l, label: t(`ai.thinkingLevels.${l}`) }))} onChange={setLevel} />
            <p className="ai-models__desc">{t('ai.thinkingDesc')}</p>
            <button
              type="button"
              className="ai-models__manage"
              onClick={() => {
                onOpenChange(false);
                void system.showMain('settings:ai');
              }}
            >
              <Icon icon={SlidersHorizontal} size={16} />
              {t('ai.manageModels')}
            </button>
          </div>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
