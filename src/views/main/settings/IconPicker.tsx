// 软件图标的配色：一排图标，点了马上换（程序坞 / 窗口、任务栏、托盘）。

import { useRef } from 'react';
import { useTranslation } from 'react-i18next';

import type { AppIconId } from '@/lib/types';
import { AppIcon, DEFAULT_ICON, ICON_VARIANTS, iconVariant, type IconVariant } from '@/ui/AppIcon';

export function IconPicker({ value, onChange }: { value: AppIconId; onChange: (id: AppIconId) => void }) {
  const { t } = useTranslation();
  const list = useRef<HTMLDivElement>(null);
  const current = iconVariant(value);
  // 选了默认那款就存 default：以后换默认图标时，没特意挑过的人自动跟着换
  const pick = (id: IconVariant) => id !== current && onChange(id === DEFAULT_ICON ? 'default' : id);
  /** 一组单选只占一个 Tab 位，左右（上下）键换着选 */
  const step = (by: number) => {
    const at = (ICON_VARIANTS.indexOf(current) + by + ICON_VARIANTS.length) % ICON_VARIANTS.length;
    pick(ICON_VARIANTS[at]!);
    list.current?.querySelectorAll<HTMLElement>('[role=radio]')[at]?.focus();
  };
  return (
    <div
      ref={list}
      className="icon-picker"
      data-item
      role="radiogroup"
      aria-label={t('settings.appearance.appIcon')}
      onKeyDown={(e) => {
        const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
        if (!by) return;
        e.preventDefault();
        step(by);
      }}
    >
      {ICON_VARIANTS.map((id) => (
        <button key={id} type="button" role="radio" aria-checked={id === current} tabIndex={id === current ? 0 : -1} className="icon-picker__item" onClick={() => pick(id)}>
          <span className="icon-picker__icon">
            <AppIcon size={56} variant={id} />
          </span>
          <span className="icon-picker__name">{t(`settings.appearance.icons.${id}`)}</span>
        </button>
      ))}
    </div>
  );
}
