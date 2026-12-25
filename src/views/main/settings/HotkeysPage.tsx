// 设置 → 快捷键：截图、文字、剪贴板三组。

import { RotateCcw } from 'lucide-react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import type { HotkeyAction } from '@/lib/types';
import { Button } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { Group, PageIntro, type SettingsPageProps } from '../settingsParts';
import { HotkeyRow } from './HotkeyRow';
import { useHotkeys } from './queries';

const CAPTURE: HotkeyAction[] = ['capture', 'instant', 'longshot', 'ocr', 'record', 'pinClipboard'];
const TEXT: HotkeyAction[] = ['translate', 'inputTranslate', 'ai'];
const CLIPBOARD: HotkeyAction[] = ['clipboard', 'pasteNext'];

export function HotkeysPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const all = useHotkeys().data;
  const reset = () =>
    // 默认热键每个平台一套，由 Rust 那边给。默认没设的那几个不动：用户自己设的没有「默认」可以恢复
    system
      .defaultHotkeys()
      .then((defaults) =>
        set((d) => {
          const { ai, pinClipboard, inputTranslate, pasteNext } = d.hotkeys;
          d.hotkeys = { ...d.hotkeys, ...defaults, ai, pinClipboard, inputTranslate, pasteNext };
        }),
      )
      .catch(notify.error);

  const group = (id: string, title: string, actions: HotkeyAction[], action?: ReactNode) => (
    <Group id={id} title={title} action={action} search={action ? t('settings.hotkeys.reset') : undefined}>
      {actions.map((a) => (
        <HotkeyRow key={a} action={a} all={all} settings={settings} set={set} />
      ))}
    </Group>
  );
  return (
    <>
      <PageIntro>{t('settings.hotkeys.note')}</PageIntro>
      {group(
        'hotkeys',
        t('settings.section.capture'),
        CAPTURE,
        <Button size="sm" icon={RotateCcw} onClick={() => void reset()}>
          {t('settings.hotkeys.resetButton')}
        </Button>,
      )}
      {group('hotkeys-text', t('settings.page.text'), TEXT)}
      {group('hotkeys-clipboard', t('settings.section.clipboard'), CLIPBOARD)}
    </>
  );
}
