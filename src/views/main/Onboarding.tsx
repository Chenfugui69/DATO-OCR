// 首次启动引导：盖在主窗口上的几步卡片（欢迎 → 权限（仅 macOS）→ 核心快捷键 → 完成）。
// 由 settings.general.onboarded 控制：全新安装是 false；升级上来的老用户后端读配置时就置 true，不打扰。
// 点"跳过"或"开始使用"都算看过；设置 → 关于里可以把它重新打开。

import './Onboarding.css';

import { useQuery } from '@tanstack/react-query';
import { Check, Keyboard, ShieldCheck } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { accelLabel } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import type { HotkeyAction, Permissions, Settings } from '@/lib/types';
import { BrandMark } from '@/ui/BrandMark';
import { Button } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

type Step = 'welcome' | 'permissions' | 'hotkeys' | 'done';

/** 引导里列出来的核心快捷键（全部的在设置 → 快捷键里） */
const CORE_HOTKEYS: HotkeyAction[] = ['capture', 'ocr', 'longshot', 'clipboard', 'translate'];

export function Onboarding({ settings }: { settings: Settings }) {
  const { t } = useTranslation();
  const update = useSettingsStore((s) => s.update);
  const [step, setStep] = useState<Step>('welcome');
  // macOS 的屏幕录制 / 辅助功能；别的平台两项都是 null，整步不出现。
  // 用户去系统设置里打开开关、切回来时窗口重新获得焦点，顺带重查一次
  const perms = useQuery({ queryKey: ['permissions'], queryFn: system.permissions, refetchOnWindowFocus: true });
  const permRows = (['screenCapture', 'accessibility'] as (keyof Permissions)[]).filter((k) => perms.data?.[k] != null);

  const steps: Step[] = permRows.length > 0 ? ['welcome', 'permissions', 'hotkeys', 'done'] : ['welcome', 'hotkeys', 'done'];
  // 权限查询比引导晚回来时，steps 会多出一步；当前步骤按名字找，不受影响
  const index = Math.max(0, steps.indexOf(step));
  const next = () => setStep(steps[Math.min(index + 1, steps.length - 1)] ?? 'done');
  const back = () => setStep(steps[Math.max(index - 1, 0)] ?? 'welcome');
  const finish = () => {
    update((d) => void (d.general.onboarded = true)).catch(notify.error);
  };

  return (
    <div className="onboarding" role="dialog" aria-modal="true" aria-labelledby="onboarding-title">
      <TitleBar />
      <div className="onboarding__body">
        <div className="onboarding__card">
          <div className="onboarding__dots" aria-hidden>
            {steps.map((s, i) => (
              <span key={s} className="onboarding__dot" data-active={i === index} />
            ))}
          </div>

          {step === 'welcome' && (
            <div className="onboarding__step">
              <span className="onboarding__logo">
                <BrandMark size={44} />
              </span>
              <h2 id="onboarding-title" className="onboarding__title">
                {t('onboarding.welcomeTitle')}
              </h2>
              <p className="onboarding__text">{t('onboarding.welcomeBody')}</p>
            </div>
          )}

          {step === 'permissions' && (
            <div className="onboarding__step">
              <span className="onboarding__icon" style={{ '--tile': '#007aff' } as React.CSSProperties}>
                <ShieldCheck size={24} strokeWidth={2} />
              </span>
              <h2 id="onboarding-title" className="onboarding__title">
                {t('onboarding.permissionsTitle')}
              </h2>
              <p className="onboarding__text">{t('onboarding.permissionsBody')}</p>
              <div className="onboarding__list">
                {permRows.map((k) => {
                  const name = k === 'screenCapture' ? 'screen' : 'accessibility';
                  return (
                    <div key={k} className="onboarding__row">
                      <div className="onboarding__row-text">
                        <div className="onboarding__row-title">{t(`settings.permissions.${name}`)}</div>
                        <div className="onboarding__row-desc">{t(`settings.permissions.${name}Desc`)}</div>
                      </div>
                      {perms.data?.[k] ? (
                        <span className="onboarding__ok">
                          <Check size={14} strokeWidth={2} />
                          {t('settings.permissions.granted')}
                        </span>
                      ) : (
                        <Button size="sm" onClick={() => void system.requestPermission(k).catch(notify.error)}>
                          {t('settings.permissions.grant')}
                        </Button>
                      )}
                    </div>
                  );
                })}
              </div>
              <p className="onboarding__hint">{t('onboarding.permissionsHint')}</p>
            </div>
          )}

          {step === 'hotkeys' && (
            <div className="onboarding__step">
              <span className="onboarding__icon" style={{ '--tile': '#636366' } as React.CSSProperties}>
                <Keyboard size={24} strokeWidth={2} />
              </span>
              <h2 id="onboarding-title" className="onboarding__title">
                {t('onboarding.hotkeysTitle')}
              </h2>
              <p className="onboarding__text">{t('onboarding.hotkeysBody')}</p>
              <div className="onboarding__list">
                {CORE_HOTKEYS.map((action) => {
                  const accel = settings.hotkeys[action];
                  return (
                    <div key={action} className="onboarding__row">
                      <div className="onboarding__row-title">{t(`settings.hotkeys.${action}`)}</div>
                      {accel ? <kbd className="onboarding__kbd">{accelLabel(accel)}</kbd> : <span className="onboarding__row-desc">{t('hotkey.none')}</span>}
                    </div>
                  );
                })}
              </div>
              <p className="onboarding__hint">{t('onboarding.hotkeysHint')}</p>
            </div>
          )}

          {step === 'done' && (
            <div className="onboarding__step">
              <span className="onboarding__icon" style={{ '--tile': '#34c759' } as React.CSSProperties}>
                <Check size={24} strokeWidth={2.5} />
              </span>
              <h2 id="onboarding-title" className="onboarding__title">
                {t('onboarding.doneTitle')}
              </h2>
              <p className="onboarding__text">{t('onboarding.doneBody')}</p>
            </div>
          )}

          <div className="onboarding__actions">
            {step !== 'done' && (
              <Button variant="ghost" onClick={finish}>
                {t('onboarding.skip')}
              </Button>
            )}
            <span className="onboarding__spacer" />
            {index > 0 && <Button onClick={back}>{t('onboarding.back')}</Button>}
            {step === 'done' ? (
              <Button variant="primary" onClick={finish}>
                {t('onboarding.start')}
              </Button>
            ) : (
              <Button variant="primary" onClick={next}>
                {t('onboarding.next')}
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
