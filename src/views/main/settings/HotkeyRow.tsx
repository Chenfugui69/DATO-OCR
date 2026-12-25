// 设置里的一个全局快捷键：点一下改，Backspace 清空；没注册上的标红、写出原因。
// 快捷键页列着全部；录制页也放了开始 / 停止录制那个，两处改的是同一个设置。

import { useTranslation } from 'react-i18next';

import type { HotkeyAction, HotkeyStatus } from '@/lib/types';
import { HotkeyInput } from '@/ui/HotkeyInput';

import { Row, type SettingsPageProps } from '../settingsParts';

export function HotkeyRow({ action, all, settings, set }: SettingsPageProps & { action: HotkeyAction; all: HotkeyStatus[] | undefined }) {
  const { t } = useTranslation();
  const status = all?.find((h) => h.action === action);
  const error = status && !status.ok ? status.error : null;
  // 录制框没出来时按这个键没反应，不写一句会以为坏了
  const note = action === 'record' ? t('settings.hotkeys.recordDesc') : undefined;
  return (
    <Row title={t(`settings.hotkeys.${action}`)} desc={error ? <span className="set-row__error">{error}</span> : note}>
      <HotkeyInput value={settings.hotkeys[action]} error={!!error} onChange={(v) => set((d) => void (d.hotkeys[action] = v))} />
    </Row>
  );
}
