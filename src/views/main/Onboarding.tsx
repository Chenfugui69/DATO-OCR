// 首次启动引导：铺满主窗口的几步（欢迎 → 权限（仅 macOS）→ 核心快捷键 → 完成）。
// 左边是话，右边一块淡蓝底放这一步的东西（小插画、权限、快捷键）；换步时标题、按钮都不挪位置。
// 由 settings.general.onboarded 控制：全新安装是 false；升级上来的老用户后端读配置时就置 true，不打扰。
// 点"跳过"或"开始使用"都算看过；设置 → 关于里可以把它重新打开。

import './Onboarding.css';

import { useQuery } from '@tanstack/react-query';
import { Check } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { useSettingsStore } from '@/lib/settings';
import type { HotkeyAction, Permissions, Settings } from '@/lib/types';
import { AppIcon } from '@/ui/AppIcon';
import { BrandMark } from '@/ui/BrandMark';
import { Button, Kbd } from '@/ui/controls';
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

  let title: string;
  let text: string;
  let hint: string | null = null;
  let side: ReactNode;
  if (step === 'welcome') {
    title = t('onboarding.welcomeTitle');
    text = t('onboarding.welcomeBody');
    side = <WelcomeScene />;
  } else if (step === 'permissions') {
    title = t('onboarding.permissionsTitle');
    text = t('onboarding.permissionsBody');
    hint = t('onboarding.permissionsHint');
    side = (
      <div>
        {permRows.map((k) => {
          const name = k === 'screenCapture' ? 'screen' : 'accessibility';
          return (
            <div key={k} className="onboarding__perm">
              <div className="onboarding__perm-title">{t(`settings.permissions.${name}`)}</div>
              <div className="onboarding__perm-desc">{t(`settings.permissions.${name}Desc`)}</div>
              {perms.data?.[k] ? (
                <span className="onboarding__ok">
                  <Check size={16} strokeWidth={2.5} />
                  {t('settings.permissions.granted')}
                </span>
              ) : (
                <Button onClick={() => void system.requestPermission(k).catch(notify.error)}>{t('settings.permissions.grant')}</Button>
              )}
            </div>
          );
        })}
      </div>
    );
  } else if (step === 'hotkeys') {
    title = t('onboarding.hotkeysTitle');
    text = t('onboarding.hotkeysBody');
    hint = t('onboarding.hotkeysHint');
    side = (
      <div>
        {CORE_HOTKEYS.map((action) => {
          const accel = settings.hotkeys[action];
          return (
            <div key={action} className="onboarding__key">
              <span>{t(`settings.hotkeys.${action}`)}</span>
              {accel ? <Kbd keys={accel} /> : <span className="onboarding__none">{t('hotkey.none')}</span>}
            </div>
          );
        })}
      </div>
    );
  } else {
    title = t('onboarding.doneTitle');
    text = t('onboarding.doneBody');
    side = <DoneScene hotkey={settings.hotkeys.capture} />;
  }

  return (
    <div className="onboarding" role="dialog" aria-modal="true" aria-labelledby="onboarding-title">
      <TitleBar />
      <div className="onboarding__body">
        <div className="onboarding__stage">
          <div className="onboarding__main">
            <AppIcon size={52} />
            {/* 换步时重新入场 */}
            <div key={step} className="onboarding__step">
              <h2 id="onboarding-title" className="onboarding__title">
                {title}
              </h2>
              <p className="onboarding__text">{text}</p>
              {hint && <p className="onboarding__hint">{hint}</p>}
            </div>
            <div className="onboarding__actions">
              {step === 'done' ? (
                <Button variant="primary" size="lg" onClick={finish}>
                  {t('onboarding.start')}
                </Button>
              ) : (
                <Button variant="primary" size="lg" onClick={next}>
                  {t('onboarding.next')}
                </Button>
              )}
              {index > 0 && (
                <Button variant="ghost" size="lg" onClick={back}>
                  {t('onboarding.back')}
                </Button>
              )}
              {step !== 'done' && (
                <Button variant="ghost" size="lg" className="onboarding__skip" onClick={finish}>
                  {t('onboarding.skip')}
                </Button>
              )}
              <div className="onboarding__dots" aria-hidden>
                {steps.map((s, i) => (
                  <span key={s} className="onboarding__dot" data-active={i === index} />
                ))}
              </div>
            </div>
          </div>
          <div className="onboarding__side">
            <div key={step} className="onboarding__side-inner">
              {side}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

/** 欢迎页的小插画：一页东西上框出两行字，字就复制好了。只用色块画，不写字，五种语言共用 */
function WelcomeScene() {
  const { t } = useTranslation();
  return (
    <div className="ob-scene" aria-hidden>
      <div className="ob-page">
        <i className="ob-line ob-line--head" />
        <i className="ob-line" style={{ width: '88%' }} />
        <i className="ob-line" style={{ width: '64%' }} />
        <div className="ob-select">
          <i className="ob-line" />
          <i className="ob-line" style={{ width: '72%' }} />
        </div>
        <i className="ob-line" style={{ width: '94%' }} />
        <i className="ob-line" style={{ width: '46%' }} />
      </div>
      <div className="ob-toast">
        <Check size={16} strokeWidth={2.5} />
        {t('ocr.copied')}
      </div>
    </div>
  );
}

/** 最后一页：软件待在哪儿（macOS 是顶上的菜单栏，Windows 是底下的托盘，位置在样式里按平台换），按什么键叫出来 */
function DoneScene({ hotkey }: { hotkey: string }) {
  return (
    <div className="ob-scene" aria-hidden>
      <div className="ob-page ob-page--desk">
        <div className="ob-tray">
          <i />
          <i />
          <span className="ob-tray__logo">
            <BrandMark size={18} />
          </span>
          <i />
        </div>
        <div className="ob-keys">{hotkey && <Kbd keys={hotkey} />}</div>
      </div>
    </div>
  );
}
