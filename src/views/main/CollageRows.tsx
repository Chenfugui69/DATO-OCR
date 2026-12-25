// 设置页：多选框拼图的空白处怎么填、四周留多少。和截图时工具条上面那条拼图条改的是同一份（CollageUI.tsx 的 CollageBar）。

import { useContext } from 'react';
import { useTranslation } from 'react-i18next';

import type { CollageSettings } from '@/lib/types';
import { ColorPicker } from '@/ui/ColorPicker';
import { Segmented } from '@/ui/controls';
import { COLLAGE_COLORS } from '@/views/capture/multiFrames';

import { Row, SettingsSearchingContext, ValueSlider } from './settingsParts';

export function CollageRows({ value, onChange }: { value: CollageSettings; onChange: (patch: Partial<CollageSettings>) => void }) {
  const { t } = useTranslation();
  const searching = useContext(SettingsSearchingContext);
  const color = value.color.toUpperCase();
  const custom = !COLLAGE_COLORS.includes(color);
  return (
    <>
      <Row title={t('settings.capture.collageFill')} hint={t('settings.capture.collageFillDesc')} search={t('actions.collage')}>
        <Segmented
          value={value.fill}
          options={[
            { value: 'transparent', label: t('settings.capture.collageFillOpt.transparent') },
            { value: 'color', label: t('settings.capture.collageFillOpt.color') },
          ]}
          onChange={(fill) => onChange({ fill })}
        />
      </Row>
      {(value.fill === 'color' || searching) && (
        <Row title={t('settings.capture.collageColor')}>
          <div className="frame-swatches">
            {COLLAGE_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                className="frame-swatch"
                data-active={color === c || undefined}
                title={c}
                aria-label={c}
                style={{ background: c }}
                onClick={() => onChange({ fill: 'color', color: c })}
              />
            ))}
            <ColorPicker value={value.color} onChange={(c) => onChange({ fill: 'color', color: c })} onCommit={(c) => onChange({ fill: 'color', color: c })}>
              <button
                type="button"
                className="frame-swatch frame-swatch--custom"
                data-active={custom || undefined}
                title={t('settings.frame.custom')}
                aria-label={t('settings.frame.custom')}
                style={custom ? { background: value.color } : undefined}
              />
            </ColorPicker>
          </div>
        </Row>
      )}
      <Row title={t('settings.capture.collagePadding')} hint={t('settings.capture.collagePaddingDesc')}>
        <ValueSlider value={value.padding} min={0} max={64} format={(v) => `${v}px`} onChange={(padding) => onChange({ padding })} />
      </Row>
    </>
  );
}
