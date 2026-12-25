// 服务弹窗里的模型：从检测出来的列表里勾选，没列出来的手动填。
//
// 聚合服务一次能返回几百个，所以列表自己滚、超过 8 个给搜索框，屏幕外的行不排版（content-visibility）。
// 整个列表是一个 Tab 位：↑ ↓ 移动，空格勾选。

import clsx from 'clsx';
import { Check } from 'lucide-react';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import { isImeEnter } from '@/lib/platform';
import { Button, Icon, SearchField, TextField } from '@/ui/controls';

/** 超过这么多个才给搜索框 */
const SEARCH_FROM = 8;

export function ModelList({
  listRef,
  models,
  selected,
  defaultModel,
  label = (m) => m,
  empty,
  onToggle,
}: {
  listRef: RefObject<HTMLDivElement>;
  /** 按显示的顺序 */
  models: string[];
  selected: string[];
  defaultModel?: string;
  label?: (model: string) => string;
  /** 一个都没有时写什么 */
  empty: string;
  onToggle: (model: string, on: boolean) => void;
}) {
  const { t } = useTranslation();
  const [keyword, setKeyword] = useState('');
  const [at, setAt] = useState(0);
  const shown = useMemo(() => {
    const words = keyword.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return words.length ? models.filter((m) => words.every((w) => m.toLowerCase().includes(w))) : models;
  }, [models, keyword]);
  const current = Math.min(at, shown.length - 1);
  // 只在键盘挪的时候滚：鼠标点一下、换了列表都不该跳
  const follow = useRef(false);
  useEffect(() => {
    if (!follow.current) return;
    follow.current = false;
    listRef.current?.querySelector('[data-at]')?.scrollIntoView({ block: 'nearest' });
  }, [current, listRef]);
  useEffect(() => setAt(0), [keyword, models.length]);

  const flip = (m: string | undefined) => m !== undefined && onToggle(m, !selected.includes(m));
  // 给每一行的是同一个函数：勾一个只重画那一行，几百行的列表不跟着重画
  const latest = useRef(flip);
  useLayoutEffect(() => void (latest.current = flip));
  const pick = useCallback((m: string, i: number) => {
    setAt(i);
    latest.current(m);
  }, []);
  const onKeyDown = (e: KeyboardEvent) => {
    const to = { ArrowDown: current + 1, ArrowUp: current - 1, PageDown: current + 6, PageUp: current - 6, Home: 0, End: shown.length - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      follow.current = true;
      setAt(Math.max(0, Math.min(shown.length - 1, to)));
    } else if (e.key === ' ') {
      e.preventDefault();
      flip(shown[current]);
    }
  };

  return (
    <>
      {models.length > SEARCH_FROM && (
        <SearchField
          value={keyword}
          placeholder={t('ai.searchModel')}
          aria-label={t('ai.searchModel')}
          onChange={setKeyword}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown' && shown.length) {
              e.preventDefault();
              listRef.current?.focus();
            } else if (e.key === 'Escape' && keyword) {
              // 先清搜索词，再按一下才关弹窗（SettingsDialog 看到搜索框里有字，这一下不关）
              setKeyword('');
            }
          }}
        />
      )}
      {models.length === 0 ? (
        <div className="svc-models__empty">{empty}</div>
      ) : (
        <div
          ref={listRef}
          className="svc-models__list"
          role="listbox"
          aria-multiselectable
          aria-label={t('settings.ai.models')}
          aria-activedescendant={shown[current] === undefined ? undefined : `svc-model-${current}`}
          tabIndex={0}
          onKeyDown={onKeyDown}
        >
          {shown.length === 0 && <div className="svc-models__none">{t('ai.noModelMatch')}</div>}
          {shown.map((m, i) => {
            const on = selected.includes(m);
            return (
              <ModelRow
                key={m}
                index={i}
                model={m}
                label={label(m)}
                on={on}
                active={i === current}
                badge={on && m === defaultModel ? t('settings.translate.default') : undefined}
                onPick={pick}
              />
            );
          })}
        </div>
      )}
    </>
  );
}

const ModelRow = memo(function ModelRow({
  index,
  model,
  label,
  on,
  active,
  badge,
  onPick,
}: {
  index: number;
  model: string;
  label: string;
  on: boolean;
  /** 键盘停在这一行 */
  active: boolean;
  badge?: string;
  onPick: (model: string, index: number) => void;
}) {
  return (
    <div
      id={`svc-model-${index}`}
      role="option"
      aria-selected={on}
      data-at={active || undefined}
      className={clsx('svc-model', on && 'is-on')}
      title={model}
      onClick={() => onPick(model, index)}
    >
      <span className="svc-model__box">{on && <Icon icon={Check} size={12} strokeWidth={3} />}</span>
      <span className="svc-model__name">{label}</span>
      {badge && <span className="svc__badge">{badge}</span>}
    </div>
  );
});

/** 最下面：列表里没有的，输入名字加进来。没点「添加」就关弹窗的，由外面在关的时候加上 */
export function ManualModel({ value, onChange, onAdd }: { value: string; onChange: (v: string) => void; onAdd: () => void }) {
  const { t } = useTranslation();
  return (
    <div className="svc-models__add">
      <TextField
        value={value}
        placeholder={t('settings.ai.manualModel')}
        aria-label={t('settings.ai.manualModel')}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => e.key === 'Enter' && !isImeEnter(e) && onAdd()}
      />
      <Button disabled={!value.trim()} onClick={onAdd}>
        {t('settings.ai.add')}
      </Button>
    </div>
  );
}
