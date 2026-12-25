// 设置 → 截图：完成后、框选、选区框、工具条、瞬间截屏、打码、拼图、上传。

import { useQueryClient } from '@tanstack/react-query';
import { FolderOpen } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { accelLabel, isMac } from '@/lib/platform';
import { Button, Segmented, Select, Switch, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { REDACT_KINDS, redactKindsOf } from '@/views/annotate/redact';

import { CollageRows } from '../CollageRows';
import { FrameStyleRows } from '../FrameStyleRows';
import { Block, Chips, Grid, Group, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { ToolbarOrder } from '../ToolbarOrder';
import { useAppInfo } from './queries';
import { UploadGroup } from './UploadGroup';

/** 屏幕压暗的程度怎么写（设置里存的是 0–1，滑块按百分比） */
const dimText = (v: number, none: string) => (v > 0 ? `${v}%` : none);

export function CapturePage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const info = useAppInfo();
  const c = settings.capture;
  const pickSaveDir = async () => {
    const dir = await system.pickDirectory();
    if (!dir) return;
    set((d) => void (d.capture.saveDirectory = dir));
    void qc.invalidateQueries({ queryKey: ['app-info'] });
  };
  return (
    <>
      <Group id="capture" title={t('settings.page.saving')}>
        <Row title={t('settings.capture.finishAction')}>
          <Select
            value={c.finishAction}
            options={[
              { value: 'copy', label: t('settings.capture.finishCopy') },
              { value: 'copyAndSave', label: t('settings.capture.finishCopySave') },
            ]}
            onChange={(v) => set((d) => void (d.capture.finishAction = v))}
          />
        </Row>
        <Row title={t('settings.capture.saveToLibrary')} hint={t('settings.capture.saveToLibraryDesc')}>
          <Switch checked={c.saveToLibrary} onChange={(v) => set((d) => void (d.capture.saveToLibrary = v))} />
        </Row>
        <Row title={t('settings.capture.saveDir')} desc={<span className="cn-selectable">{info.data?.saveDir}</span>}>
          <Button size="sm" icon={FolderOpen} onClick={() => void system.openFolder('save').catch(notify.error)}>
            {t('common.open')}
          </Button>
          <Button size="sm" onClick={() => void pickSaveDir().catch(notify.error)}>
            {t('common.change')}
          </Button>
        </Row>
        <Row title={t('settings.capture.fileName')} hint={t('settings.capture.fileNameDesc')}>
          <TextField
            defaultValue={c.fileNameTemplate}
            style={{ width: 280 }}
            onBlur={(e) => e.target.value.trim() && set((d) => void (d.capture.fileNameTemplate = e.target.value.trim()))}
          />
        </Row>
        <Row title={t('settings.capture.format')} search={t('settings.capture.jpgQuality')}>
          {/* 质量只有 JPG 有，和格式放在一行里 */}
          {c.imageFormat === 'jpg' && (
            <ValueSlider
              value={c.jpgQuality}
              min={60}
              max={100}
              label={t('settings.capture.jpgQuality')}
              format={(v) => t('settings.page.quality', { value: v })}
              onChange={(v) => set((d) => void (d.capture.jpgQuality = v))}
            />
          )}
          <Segmented
            value={c.imageFormat}
            options={[
              { value: 'png', label: 'PNG' },
              { value: 'jpg', label: 'JPG' },
            ]}
            onChange={(v) => set((d) => void (d.capture.imageFormat = v))}
          />
        </Row>
      </Group>

      <Group id="capture-select" title={t('settings.page.selecting')}>
        <Row title={t('settings.capture.detectLevel')} hint={t('settings.capture.detectLevelDesc')}>
          <Segmented
            // 以前还有一档"区块"（只框大块）：和"元素"用的是同一批框、只是丢掉小的，剩下的常是看不见的包装层，
            // 反而框错；元素档本来就能滚轮切外层 / 内层，所以去掉了
            value={!c.detectWindows ? 'off' : !c.detectChildWindows ? 'window' : 'element'}
            options={(['off', 'window', 'element'] as const).map((v) => ({ value: v, label: t(`settings.capture.detectLevelOpt.${v}`) }))}
            onChange={(v) =>
              set((d) => {
                d.capture.detectWindows = v !== 'off';
                d.capture.detectChildWindows = v === 'element';
                d.capture.elementLevel = 'element';
              })
            }
          />
        </Row>
        <Row title={t('settings.capture.rightClick')}>
          <Select
            value={c.rightClick}
            options={[
              { value: 'none', label: t('settings.capture.rightClickNone') },
              { value: 'exit', label: t('settings.capture.rightClickExit') },
              { value: 'cancelSelection', label: t('settings.capture.rightClickCancel') },
            ]}
            onChange={(v) => set((d) => void (d.capture.rightClick = v))}
          />
        </Row>
        <Row title={t('settings.capture.colorFormat')} hint={t('settings.capture.colorFormatDesc')}>
          <Segmented
            value={c.colorFormat}
            options={[
              { value: 'hex', label: 'HEX' },
              { value: 'rgb', label: 'RGB' },
              { value: 'hsl', label: 'HSL' },
            ]}
            onChange={(v) => set((d) => void (d.capture.colorFormat = v))}
          />
        </Row>
        <Grid>
          <Row title={t('settings.capture.maskOpacity')} hint={t('settings.capture.maskOpacityDesc')}>
            <ValueSlider
              value={Math.round(c.maskOpacity * 100)}
              min={0}
              max={80}
              format={(v) => dimText(v, t('settings.capture.noDim'))}
              onChange={(v) => set((d) => void (d.capture.maskOpacity = v / 100))}
            />
          </Row>
          <Row title={t('settings.capture.snap')} hint={t('settings.capture.snapDesc')}>
            <ValueSlider value={c.snapThreshold} min={0} max={24} format={(v) => `${v}px`} onChange={(v) => set((d) => void (d.capture.snapThreshold = v))} />
          </Row>
          <Row title={t('settings.capture.magnifier')}>
            <Switch checked={c.showMagnifier} onChange={(v) => set((d) => void (d.capture.showMagnifier = v))} />
          </Row>
          <Row title={t('settings.capture.autoScanCodes')} hint={t('settings.capture.autoScanCodesDesc')}>
            <Switch checked={c.autoScanCodes} onChange={(v) => set((d) => void (d.capture.autoScanCodes = v))} />
          </Row>
        </Grid>
      </Group>

      <Group id="capture-frame" title={t('settings.frame.captureName')}>
        <FrameStyleRows
          name={t('settings.frame.captureName')}
          value={c.frame}
          onChange={(v) => set((d) => void (d.capture.frame = v))}
          record={{ value: c.recordHandles ?? 'halfBar', onChange: (v) => set((d) => void (d.capture.recordHandles = v)) }}
        />
      </Group>

      <Group id="capture-toolbar" title={t('settings.page.toolbar')}>
        <Block
          title={t('settings.page.buttonOrder')}
          desc={t('settings.page.toolbarOrderShort')}
          hint={t('settings.capture.toolbarOrderDesc')}
          search={t('settings.capture.toolbarOrder')}
        >
          <ToolbarOrder value={c} onChange={(v) => set((d) => void Object.assign(d.capture, v))} />
        </Block>
        <Row title={t('settings.page.style')} hint={t('settings.capture.toolbarStyleDesc')} search={t('settings.capture.toolbarStyle')}>
          <Segmented
            value={c.toolbarStyle === 'frosted' || c.toolbarStyle === 'glass' ? c.toolbarStyle : 'flat'}
            options={[
              { value: 'glass', label: t('settings.capture.toolbarStyleOpt.glass') },
              { value: 'frosted', label: t('settings.capture.toolbarStyleOpt.frosted') },
              { value: 'flat', label: t('settings.capture.toolbarStyleOpt.flat') },
            ]}
            onChange={(v) => set((d) => void (d.capture.toolbarStyle = v))}
          />
        </Row>
      </Group>

      <Group id="capture-instant" title={t('settings.hotkeys.instant')}>
        <Row
          title={t('settings.page.instantAfter')}
          hint={t('settings.capture.instantActionDesc', { hotkey: accelLabel(settings.hotkeys.instant) })}
          search={t('settings.capture.instantAction')}
        >
          <Select
            value={c.instantAction}
            options={[
              { value: 'select', label: t('settings.capture.instantSelect') },
              { value: 'copy', label: t('settings.capture.instantCopy') },
              { value: 'save', label: t('settings.capture.instantSave') },
            ]}
            onChange={(v) => set((d) => void (d.capture.instantAction = v))}
          />
        </Row>
        <Row title={t('settings.page.withCursor')} hint={t('settings.capture.instantCursorDesc')} search={t('settings.capture.instantCursor')}>
          <Switch checked={c.instantCursor} onChange={(v) => set((d) => void (d.capture.instantCursor = v))} />
        </Row>
        {!isMac && (
          <Row title={t('settings.capture.accurateGrab')} hint={t('settings.capture.accurateGrabDesc')}>
            <Switch checked={c.accurateGrab} onChange={(v) => set((d) => void (d.capture.accurateGrab = v))} />
          </Row>
        )}
      </Group>

      <Group id="capture-redact" title={t('settings.page.redact')}>
        <Block title={t('settings.page.redactKinds')} hint={t('settings.redact.note')} search={`${t('settings.redact.title')} ${REDACT_KINDS.map((k) => t(`settings.redact.kind.${k}`)).join(' ')}`}>
          <Chips
            label={t('settings.page.redactKinds')}
            options={REDACT_KINDS.map((k) => ({ value: k, label: t(`settings.redact.kind.${k}`), title: t(`settings.redact.example.${k}`) }))}
            value={redactKindsOf(c.redactKinds)}
            onChange={(kinds) => set((d) => void (d.capture.redactKinds = kinds))}
          />
        </Block>
      </Group>

      <Group id="capture-merge" title={t('settings.page.collage')}>
        <CollageRows value={c.collage} onChange={(patch) => set((d) => void Object.assign(d.capture.collage, patch))} />
      </Group>

      <UploadGroup settings={settings} set={set} />
    </>
  );
}
