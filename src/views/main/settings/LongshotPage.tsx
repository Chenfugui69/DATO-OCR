// 设置 → 长截图：只有一组，不写组标题。

import { useTranslation } from 'react-i18next';

import { Segmented, Select, Switch } from '@/ui/controls';

import { Group, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';

export function LongshotPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const l = settings.longshot;
  return (
    <Group id="longshot">
      <Row title={t('settings.longshot.autoScroll')} hint={t('settings.longshot.autoScrollDesc')}>
        <Switch checked={l.autoScroll} onChange={(v) => set((d) => void (d.longshot.autoScroll = v))} />
      </Row>
      {/* 自动滚动关着时也留着：提示条上能临时开一次，用的还是这个速度 */}
      <Row title={t('settings.longshot.autoSpeed')}>
        <Segmented
          value={l.autoScrollSpeed}
          options={(['slow', 'medium', 'fast'] as const).map((v) => ({ value: v, label: t(`settings.longshot.autoSpeedOpt.${v}`) }))}
          onChange={(v) => set((d) => void (d.longshot.autoScrollSpeed = v))}
        />
      </Row>
      <Row title={t('settings.longshot.debounce')} hint={t('settings.longshot.debounceDesc')}>
        <ValueSlider value={l.scrollDebounceMs} min={100} max={400} step={20} format={(v) => `${v}ms`} onChange={(v) => set((d) => void (d.longshot.scrollDebounceMs = v))} />
      </Row>
      <Row title={t('settings.longshot.maxHeight')}>
        <Select
          value={String(l.maxHeight)}
          options={['8000', '16000', '32000'].map((v) => ({ value: v, label: `${Number(v).toLocaleString()} px` }))}
          onChange={(v) => set((d) => void (d.longshot.maxHeight = Number(v)))}
        />
      </Row>
    </Group>
  );
}
