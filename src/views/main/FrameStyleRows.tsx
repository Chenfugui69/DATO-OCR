// 设置页：截图选区框样式（颜色 / 粗细 / 线型 / 圆角），普通截图和截图识字各一份。
// 平时只有一行「样式」和一小块预览，点「调整」才展开：调一次就很少再动，摊开来要占六行。

import { useContext, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { accentHex } from '@/lib/theme';
import type { FrameStyle, HandleStyle } from '@/lib/types';
import { ColorPicker } from '@/ui/ColorPicker';
import { Button, Segmented } from '@/ui/controls';

import { Chevron, Row, SettingsSearchingContext, ValueSlider } from './settingsParts';

const PRESETS = ['accent', '#FFFFFF', '#FF3B30', '#FF9500', '#FFCC00', '#34C759', '#00C7BE', '#AF52DE', '#FF2D55', '#1C1C1E'];

const cssColor = (c: string) => (c === 'accent' ? 'var(--cn-accent)' : c);

export function FrameStyleRows({
  name,
  value,
  onChange,
  record,
}: {
  /** 这是哪个框（选区框、识字框）：标题里不重复写，搜「选区框颜色」时要认得 */
  name: string;
  value: FrameStyle;
  onChange: (next: FrameStyle) => void;
  /** 录屏时的拖柄（和截图的分开设）：给了就在拖柄那行下面多一行 */
  record?: { value: HandleStyle; onChange: (next: HandleStyle) => void };
}) {
  const { t } = useTranslation();
  const searching = useContext(SettingsSearchingContext);
  const [open, setOpen] = useState(false);
  const patch = (p: Partial<FrameStyle>) => onChange({ ...value, ...p });
  const custom = value.color !== 'accent' && !PRESETS.includes(value.color.toUpperCase());
  const handleOptions: { value: HandleStyle; label: string }[] = [
    { value: 'bar', label: t('settings.frame.handleBar') },
    { value: 'halfBar', label: t('settings.frame.handleHalfBar') },
    { value: 'dot', label: t('settings.frame.handleDot') },
  ];
  return (
    <>
      <Row title={t('settings.page.style')}>
        <FramePreview value={value} />
        <Button size="sm" aria-expanded={open || searching} onClick={() => setOpen((v) => !v)}>
          {t('settings.page.adjust')}
          <Chevron open={open || searching} />
        </Button>
      </Row>
      {(open || searching) && (
        <div className="set-sub">
          <Row title={t('settings.page.frame.color')} search={t('settings.frame.color', { name })}>
            <div className="frame-swatches">
              {PRESETS.map((c) => (
                <button
                  key={c}
                  type="button"
                  className="frame-swatch"
                  data-active={value.color.toUpperCase() === c.toUpperCase() || undefined}
                  title={c === 'accent' ? t('settings.frame.accent') : c}
                  style={{ background: cssColor(c) }}
                  onClick={() => patch({ color: c })}
                />
              ))}
              <ColorPicker value={value.color === 'accent' ? accentHex() : value.color} onChange={(c) => patch({ color: c })} onCommit={(c) => patch({ color: c })}>
                <button
                  type="button"
                  className="frame-swatch frame-swatch--custom"
                  data-active={custom || undefined}
                  title={t('settings.frame.custom')}
                  style={custom ? { background: value.color } : undefined}
                />
              </ColorPicker>
            </div>
          </Row>
          <Row title={t('settings.page.frame.width')} search={t('settings.frame.width', { name })}>
            <ValueSlider live value={value.width} min={1} max={6} step={0.5} format={(v) => `${v}px`} onChange={(v) => patch({ width: v })} />
          </Row>
          <Row title={t('settings.page.frame.line')} search={t('settings.frame.style', { name })}>
            <Segmented
              value={value.style}
              options={[
                { value: 'solid', label: t('settings.frame.solid') },
                { value: 'dashed', label: t('settings.frame.dashed') },
                { value: 'dotted', label: t('settings.frame.dotted') },
                { value: 'corners', label: t('settings.frame.corners') },
              ]}
              onChange={(v) => patch({ style: v })}
            />
          </Row>
          <Row title={t('settings.page.frame.radius')} search={t('settings.frame.radius', { name })}>
            <ValueSlider live value={value.radius} min={0} max={24} format={(v) => `${v}px`} onChange={(v) => patch({ radius: v })} />
          </Row>
          <Row title={t('settings.page.frame.handles')} search={t('settings.frame.handles', { name })} hint={t('settings.frame.handlesDesc')}>
            <Segmented value={value.handles ?? 'bar'} options={handleOptions} onChange={(v) => patch({ handles: v })} />
          </Row>
          {record && (
            <Row title={t('settings.frame.recordHandles')} hint={t('settings.frame.recordHandlesDesc')}>
              <Segmented value={record.value} options={handleOptions} onChange={record.onChange} />
            </Row>
          )}
        </div>
      )}
    </>
  );
}

function FramePreview({ value }: { value: FrameStyle }) {
  if (value.style === 'corners') {
    // 四角样式：四个角各一小段，圆角按比例缩到预览里
    return (
      <span className="frame-preview frame-preview--corners" aria-hidden style={{ color: cssColor(value.color), '--w': `${value.width}px`, '--r': `${Math.round(value.radius / 3)}px` } as React.CSSProperties}>
        <i />
        <i />
        <i />
        <i />
      </span>
    );
  }
  return <span className="frame-preview" aria-hidden style={{ border: `${value.width}px ${value.style} ${cssColor(value.color)}`, borderRadius: value.radius }} />;
}
