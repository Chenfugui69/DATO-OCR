// 设置 → 文字识别：识别、识字框、可下载的引擎。

import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { ocr } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import { useSettings } from '@/lib/settings';
import type { EngineStatus, PaddleDownload } from '@/lib/types';
import { Button, Segmented, Select, Switch } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { FrameStyleRows } from '../FrameStyleRows';
import { Grid, Group, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { useAppInfo } from './queries';

export function OcrPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const info = useAppInfo();
  const engines = info.data?.ocr;
  const c = settings.capture;
  const unavailable = ` (${t('settings.ocr.unavailable')})`;
  // Windows 上没有 RapidOCR 是装坏了，要直接写出来；macOS 本来就不带它，那段话只是介绍
  const rapidMissing = engines?.rapid === false;
  // 默认引擎两个平台存的都是 rapid（设置能导到另一个平台上去，不能按平台改着存）。macOS 没有它，实际用的是
  // 系统自带的，照实显示；写成「RapidOCR（不可用）」像是坏了
  const rapidListed = !isMac || !!engines?.rapid;
  const engine = settings.ocr.engine === 'rapid' && !rapidListed ? 'system' : settings.ocr.engine;
  return (
    <>
      <Group id="ocr" title={t('settings.page.recognize')}>
        <Row
          title={t('settings.ocr.engine')}
          desc={rapidMissing && !isMac ? t('settings.ocr.rapidMissing') : undefined}
          hint={t(rapidMissing && isMac ? 'settings.ocr.rapidMissing' : 'settings.ocr.note')}
        >
          <Select
            value={engine}
            options={[
              ...(rapidListed ? [{ value: 'rapid' as const, label: `RapidOCR${rapidMissing ? unavailable : ''}` }] : []),
              ...(engines?.paddle || settings.ocr.engine === 'paddle' ? [{ value: 'paddle' as const, label: 'PaddleOCR' }] : []),
              { value: 'system', label: `${t('settings.ocr.system')}${engines?.system === false ? unavailable : ''}` },
            ]}
            onChange={(v) => set((d) => void (d.ocr.engine = v))}
          />
        </Row>
        <Grid>
          <Row title={t('settings.ocr.autoCopy')} hint={t('settings.ocr.autoCopyDesc')}>
            <Switch checked={settings.ocr.autoCopy} onChange={(v) => set((d) => void (d.ocr.autoCopy = v))} />
          </Row>
          <Row title={t('settings.ocr.instant')} hint={t('settings.ocr.instantDesc')}>
            <Switch checked={c.ocrInstant} onChange={(v) => set((d) => void (d.capture.ocrInstant = v))} />
          </Row>
          <Row title={t('settings.ocr.keepBreaks')}>
            <Switch checked={settings.ocr.keepLineBreaks} onChange={(v) => set((d) => void (d.ocr.keepLineBreaks = v))} />
          </Row>
          <Row title={t('settings.capture.maskOpacity')} hint={t('settings.ocr.maskOpacityDesc')} search={t('settings.ocr.maskOpacity')}>
            <ValueSlider
              value={Math.round(c.ocrMaskOpacity * 100)}
              min={0}
              max={80}
              format={(v) => (v > 0 ? `${v}%` : t('settings.capture.noDim'))}
              onChange={(v) => set((d) => void (d.capture.ocrMaskOpacity = v / 100))}
            />
          </Row>
        </Grid>
        <Row title={t('settings.capture.inplaceOriginal')} hint={t('settings.capture.inplaceOriginalDesc')}>
          <Segmented
            value={c.inplaceOriginal}
            options={(['side', 'toggle'] as const).map((v) => ({ value: v, label: t(`settings.capture.inplaceOriginalOpt.${v}`) }))}
            onChange={(v) => set((d) => void (d.capture.inplaceOriginal = v))}
          />
        </Row>
        <Row title={t('settings.ocr.idle')} hint={t('settings.ocr.idleDesc')}>
          <Select
            value={String(settings.ocr.idleTimeoutMinutes)}
            options={[
              { value: '1', label: t('settings.ocr.minutes', { count: 1 }) },
              { value: '5', label: t('settings.ocr.minutes', { count: 5 }) },
              { value: '15', label: t('settings.ocr.minutes', { count: 15 }) },
              { value: '0', label: t('settings.ocr.never') },
            ]}
            onChange={(v) => set((d) => void (d.ocr.idleTimeoutMinutes = Number(v)))}
          />
        </Row>
      </Group>

      <Group id="ocr-frame" title={t('settings.frame.ocrName')}>
        <FrameStyleRows name={t('settings.frame.ocrName')} value={c.ocrFrame} onChange={(v) => set((d) => void (d.capture.ocrFrame = v))} />
      </Group>

      <Group id="ocr-engines" title={t('settings.page.engines')}>
        <PaddleRow status={engines} />
        <LatexRow status={engines} />
      </Group>
    </>
  );
}

const megabytes = (bytes: number | undefined) => Math.round((bytes ?? 0) / 1_000_000);

/** PaddleOCR */
function PaddleRow({ status }: { status?: EngineStatus }) {
  const { t } = useTranslation();
  const size = megabytes(status?.paddleSize);
  return (
    <EngineRow
      event="ocr-engine-download"
      title={t('settings.ocr.paddle')}
      brief={status && t('settings.page.paddleShort', { size })}
      detail={isMac ? t('settings.ocr.paddleDescMac', { size }) : t('settings.ocr.paddleDesc')}
      installedText={t('settings.ocr.paddleInstalled')}
      unsupported={status && !status.paddleSupported ? t(isMac ? 'settings.ocr.latexUnsupported' : 'settings.ocr.paddleNoAvx') : undefined}
      installed={!!status?.paddle}
      download={status?.paddleDownload}
      onInstall={ocr.paddleInstall}
      onRemove={ocr.paddleRemove}
    />
  );
}

/** 本地公式识别模型 */
function LatexRow({ status }: { status?: EngineStatus }) {
  const { t } = useTranslation();
  const size = megabytes(status?.latexSize);
  return (
    <EngineRow
      event="ocr-latex-download"
      title={t('settings.ocr.latex')}
      brief={status && t('settings.page.latexShort', { size })}
      detail={t('settings.ocr.latexDesc', { size })}
      installedText={t('settings.ocr.latexInstalled')}
      unsupported={status && !status.latexSupported ? t('settings.ocr.latexUnsupported') : undefined}
      installed={!!status?.latex}
      download={status?.latexDownload}
      onInstall={ocr.latexInstall}
      onRemove={ocr.latexRemove}
    />
  );
}

/** 一个能下载的引擎：下载（带进度）/ 已安装可删除 / 这台电脑用不了 */
function EngineRow({
  event,
  title,
  brief,
  detail,
  installedText,
  unsupported,
  installed,
  download,
  onInstall,
  onRemove,
}: {
  event: 'ocr-engine-download' | 'ocr-latex-download';
  title: string;
  /** 没装时的一句话（多大、好在哪）。状态还没查回来时没有，按钮也先不能点 */
  brief?: string;
  detail: string;
  installedText: string;
  /** 用不了的原因 */
  unsupported?: string;
  installed: boolean;
  download?: PaddleDownload | null;
  onInstall: () => Promise<unknown>;
  onRemove: () => Promise<unknown>;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  // 切到别的分类再回来时这里是空的，先用后端记着的进度，下一个事件来了再换
  const [live, setLive] = useState<PaddleDownload | null>(null);
  useEvent(event, (p) => {
    setLive(p);
    if (!p.stage) void qc.invalidateQueries({ queryKey: ['app-info'] });
  });
  const offline = useSettings()?.general.offlineMode;
  const now = live ?? download;
  const busy = !!now?.stage;
  // 状态还没查回来：先占一行的位置，不然说明出来时这一行变高
  let desc: React.ReactNode = brief ?? '\u00a0';
  if (unsupported) desc = unsupported;
  else if (now?.stage === 'downloading') desc = t('settings.ocr.paddleDownloading', { percent: Math.round((now.progress ?? 0) * 100) });
  else if (now?.stage === 'extracting') desc = t('settings.ocr.paddleExtracting');
  else if (offline && !installed) desc = brief ? `${brief} · ${t('settings.ocr.downloadOffline')}` : t('settings.ocr.downloadOffline');
  else if (now?.error) desc = <span className="set-row__error">{t('settings.ocr.paddleFailed', { error: now.error })}</span>;
  else if (installed) desc = installedText;
  return (
    <Row title={title} desc={desc} hint={detail}>
      {installed && !busy ? (
        <Button
          size="sm"
          onClick={() =>
            void onRemove()
              .then(() => qc.invalidateQueries({ queryKey: ['app-info'] }))
              .catch(notify.error)
          }
        >
          {t('settings.ocr.remove')}
        </Button>
      ) : (
        <Button size="sm" loading={busy} disabled={!brief || !!unsupported || !!offline || busy} onClick={() => void onInstall().catch(notify.error)}>
          {t('settings.ocr.download')}
        </Button>
      )}
    </Row>
  );
}
