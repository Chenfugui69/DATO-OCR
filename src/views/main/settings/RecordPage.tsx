// 设置 → 录制：录制时、动图、视频、声音和画面。

import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { ensureMedia } from '@/lib/media';
import { videoLengthOptions, videoQualityRange } from '@/lib/recordOptions';
import type { MediaKind, Settings } from '@/lib/types';
import { Segmented, Select, Switch } from '@/ui/controls';

import { Grid, Group, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { HotkeyRow } from './HotkeyRow';
import { useHotkeys, useMediaAccess } from './queries';

export function RecordPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const c = settings.capture;
  const rec = settings.record;
  const hotkeys = useHotkeys().data;
  return (
    <>
      {/* 不管录成什么都用得上的排最前：打开这一页就看得到快捷键 */}
      <Group id="record-run" title={t('settings.page.whileRecording')}>
        <HotkeyRow action="record" all={hotkeys} settings={settings} set={set} />
        <Grid>
          <Row title={t('settings.record.cursor')}>
            <Switch checked={c.gifCursor} onChange={(v) => set((d) => void (d.capture.gifCursor = v))} />
          </Row>
          <Row title={t('settings.record.editBeforeSave')} hint={t('settings.record.editBeforeSaveDesc')}>
            <Switch checked={rec.editBeforeSave} onChange={(v) => set((d) => void (d.record.editBeforeSave = v))} />
          </Row>
        </Grid>
      </Group>

      <Group id="record" title={t('settings.page.gif')} hint={t('settings.record.animationLimit')}>
        <Row title={t('settings.page.sharpness')} hint={t('settings.record.gifResolutionDesc')} search={t('settings.record.gifResolution')}>
          <Segmented
            value={rec.gifResolution}
            options={[
              { value: 'original', label: t('settings.record.original') },
              { value: '1080p', label: '1080p' },
              { value: '720p', label: '720p' },
              { value: '480p', label: '480p' },
            ]}
            onChange={(v) => set((d) => void (d.record.gifResolution = v))}
          />
        </Row>
        <Row title={t('settings.record.fps')} hint={t('settings.capture.gifFpsDesc')} search={t('settings.capture.gifFps')}>
          <Segmented
            value={String(c.gifFps)}
            options={['5', '10', '15', '20', '30'].map((v) => ({ value: v, label: v }))}
            onChange={(v) => set((d) => void (d.capture.gifFps = Number(v)))}
          />
        </Row>
        <Row title={t('settings.page.loop')} hint={t('settings.record.gifLoopDesc')} search={t('settings.record.gifLoop')}>
          <Switch checked={rec.gifLoop} onChange={(v) => set((d) => void (d.record.gifLoop = v))} />
        </Row>
      </Group>

      <Group id="record-video" title={t('settings.record.videoTitle')} hint={t('settings.record.videoNote')}>
        <Row title={t('settings.record.resolution')} hint={t('settings.record.resolutionDesc')}>
          <Segmented
            value={rec.resolution}
            options={[
              { value: 'original', label: t('settings.record.original') },
              { value: '1080p', label: '1080p' },
              { value: '720p', label: '720p' },
            ]}
            onChange={(v) => set((d) => void (d.record.resolution = v))}
          />
        </Row>
        <Row title={t('settings.record.fps')}>
          <Segmented
            value={String(rec.fps)}
            options={['15', '24', '30', '60'].map((v) => ({ value: v, label: v }))}
            onChange={(v) => set((d) => void (d.record.fps = Number(v) as Settings['record']['fps']))}
          />
        </Row>
        <Row title={t('settings.record.codec')} hint={t('settings.record.codecDesc')}>
          <Segmented
            value={rec.codec}
            options={[
              { value: 'h264', label: 'H.264' },
              { value: 'hevc', label: 'H.265' },
            ]}
            onChange={(v) => set((d) => void (d.record.codec = v))}
          />
        </Row>
        <Row title={t('settings.page.imageQuality')} hint={t('settings.record.qualityDesc')} search={t('settings.record.quality')}>
          <ValueSlider value={rec.quality} {...videoQualityRange} format={(v) => `${v}%`} onChange={(v) => set((d) => void (d.record.quality = v))} />
        </Row>
        <Row title={t('settings.record.maxSeconds')}>
          <Select
            value={String(rec.maxSeconds)}
            options={videoLengthOptions(rec.maxSeconds, (count) => t('settings.record.minutes', { count }))}
            onChange={(v) => set((d) => void (d.record.maxSeconds = Number(v)))}
          />
        </Row>
      </Group>

      <MediaGroup settings={settings} set={set} />
    </>
  );
}

function MediaGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const rec = settings.record;
  const access = useMediaAccess();
  // 打开麦克风 / 摄像头时正在检查（开关先置灰），和检查没过的原因
  const [checks, setChecks] = useState<Partial<Record<MediaKind, { busy: boolean; why?: string }>>>({});

  // 先问系统要权限（第一次会弹框），摄像头再看看真的有没有画面（和录制栏上的按钮同一套检查）。
  // 不行就不打开，提示一句，原因也留在说明里
  const toggle = async (kind: MediaKind, on: boolean) => {
    if (on) {
      setChecks((m) => ({ ...m, [kind]: { busy: true } }));
      const ok = await ensureMedia(kind, (why) => setChecks((m) => ({ ...m, [kind]: { busy: true, why } })));
      setChecks((m) => ({ ...m, [kind]: { ...m[kind], busy: false } }));
      void qc.invalidateQueries({ queryKey: ['media-access'] });
      if (!ok) return;
    }
    set((d) => void (d.record[kind] = on));
  };
  /** 一直显示的那句：正在检查、没权限、检查没过。没事时不写 */
  const trouble = (kind: MediaKind) => {
    const check = checks[kind];
    if (check?.busy && kind === 'camera') return t('record.cameraChecking');
    if (access.data?.[kind] === 'denied') return t('settings.record.deniedDesc');
    return check?.why;
  };

  return (
    <Group id="record-media" title={t('settings.page.soundAndCamera')}>
      <Row title={t('settings.record.systemAudio')} hint={t('settings.record.systemAudioDesc')}>
        <Switch checked={rec.systemAudio} onChange={(v) => set((d) => void (d.record.systemAudio = v))} />
      </Row>
      <Row title={t('settings.record.microphone')} desc={trouble('microphone')} hint={t('settings.record.microphoneDesc')}>
        <Switch checked={rec.microphone} disabled={checks.microphone?.busy} onChange={(v) => void toggle('microphone', v)} />
      </Row>
      {rec.systemAudio && rec.microphone && (
        <Row title={t('settings.record.separateTracks')} hint={t('settings.record.separateTracksDesc')}>
          <Switch checked={rec.separateAudioTracks} onChange={(v) => set((d) => void (d.record.separateAudioTracks = v))} />
        </Row>
      )}
      <Row title={t('settings.record.camera')} desc={trouble('camera')} hint={t('settings.record.cameraDesc')}>
        <Switch checked={rec.camera} disabled={checks.camera?.busy} onChange={(v) => void toggle('camera', v)} />
      </Row>
      {rec.camera && (
        <Row title={t('settings.page.cameraLook')} hint={t('settings.record.cameraPlace')} search={`${t('record.fx.cameraShape')} ${t('settings.record.cameraSize')}`}>
          <Segmented
            value={rec.cameraShape}
            options={(['circle', 'square', 'rounded'] as const).map((v) => ({ value: v, label: t(`record.fx.shape.${v}`) }))}
            onChange={(v) => set((d) => void (d.record.cameraShape = v))}
          />
          <ValueSlider value={rec.cameraPx} min={60} max={480} step={10} format={(v) => `${v}px`} label={t('settings.record.cameraSize')} onChange={(v) => set((d) => void (d.record.cameraPx = v))} />
        </Row>
      )}
    </Group>
  );
}
