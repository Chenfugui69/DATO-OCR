// 设置 → 外观。

import { useTranslation } from 'react-i18next';

import { currentVisuals } from '@/lib/theme';
import { Segmented } from '@/ui/controls';

import { Group, Row, type SettingsPageProps } from '../settingsParts';
import { IconPicker } from './IconPicker';

export function AppearancePage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const visuals = currentVisuals();
  // 系统那边关掉了：这里怎么选都没有效果，要直接写出来
  const glassOff = visuals && !visuals.transparencyEnabled ? t('settings.appearance.transparencyOff') : visuals?.powerSaver ? t('settings.appearance.powerSaver') : undefined;
  return (
    <>
      <Group id="appearance">
        <Row title={t('settings.appearance.theme')}>
          <Segmented
            value={settings.appearance.theme}
            options={[
              { value: 'system', label: t('settings.appearance.system') },
              { value: 'light', label: t('settings.appearance.light') },
              { value: 'dark', label: t('settings.appearance.dark') },
            ]}
            onChange={(v) => set((d) => void (d.appearance.theme = v))}
          />
        </Row>
        <Row title={t('settings.appearance.glass')} desc={glassOff} hint={t('settings.appearance.glassDesc')}>
          <Segmented
            value={settings.appearance.glassEffect}
            options={[
              { value: 'auto', label: t('settings.appearance.auto') },
              { value: 'on', label: t('settings.appearance.on') },
              { value: 'off', label: t('settings.appearance.off') },
            ]}
            onChange={(v) => set((d) => void (d.appearance.glassEffect = v))}
          />
        </Row>
      </Group>
      <Group id="app-icon" title={t('settings.appearance.appIcon')} hint={t('settings.appearance.appIconDesc')}>
        <IconPicker value={settings.appearance.appIcon} onChange={(id) => set((d) => void (d.appearance.appIcon = id))} />
      </Group>
    </>
  );
}
