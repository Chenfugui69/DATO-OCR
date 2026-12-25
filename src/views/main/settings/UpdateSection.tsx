// 设置 → 更新和关于。有新版本时最上面一块写更新了什么、能下载、能重启；侧栏那一行只负责提示（UpdateRow）。

import { ExternalLink } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import { isChineseUi } from '@/i18n';
import { formatBytes, relativeTime } from '@/lib/format';
import { system, update as updater } from '@/lib/ipc';
import type { UpdateInfo, UpdateStatus } from '@/lib/types';
import { AppIcon } from '@/ui/AppIcon';
import { Button, Select, Switch } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { Group, Row, type SettingsPageProps } from '../settingsParts';
import { downloadUpdate, restartToUpdate, useUpdate } from '../useUpdate';
import { useAppInfo } from './queries';

const HOME = 'https://github.com/Chenfugui69/DATO-OCR';
const openUrl = (url: string) => void system.openUrl(url).catch(notify.error);

export function UpdateSection({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const info = useAppInfo();
  const { status, fresh } = useUpdate();
  const checkNow = () =>
    updater
      .check()
      .then((s) => {
        if (!s.available && !s.error) notify.success(t('update.upToDate'));
      })
      .catch(notify.error);
  // 检查的结果：出错了写原因，有新版本写版本号，都没有写上次什么时候查的
  const result = status?.error ? (
    <span className="set-row__error">{status.error}</span>
  ) : settings.general.offlineMode ? (
    t('update.offline')
  ) : status?.available ? (
    t('update.found', { version: status.available.version })
  ) : status?.lastCheck ? (
    t('update.latest', { time: relativeTime(status.lastCheck) })
  ) : (
    t('update.never')
  );
  const auto = settings.update.autoCheck;
  return (
    <>
      {status?.available && (
        <Group id="update-new" search={`${t('update.title', { version: status.available.version })} ${t('update.skip')}`}>
          <Release status={status} info={status.available} skipped={!fresh} />
        </Group>
      )}
      <Group id="update" title={t('settings.page.update')}>
        <Row title={t('update.current', { version: status?.current ?? info.data?.version ?? '' })} desc={result}>
          <Button size="sm" loading={status?.checking} onClick={() => void checkNow()}>
            {t('update.check')}
          </Button>
        </Row>
        <Row title={t('update.auto')} hint={t('update.autoDesc')}>
          <Switch label={t('update.auto')} checked={auto} onChange={(v) => set((d) => void (d.update.autoCheck = v))} />
        </Row>
        <Row title={t('update.autoDownload')} desc={t(auto ? 'update.autoDownloadDesc' : 'update.autoDownloadOff')} hint={t('update.autoDownloadHint')}>
          <Switch
            label={t('update.autoDownload')}
            checked={auto && settings.update.autoDownload}
            disabled={!auto}
            onChange={(v) => set((d) => void (d.update.autoDownload = v))}
          />
        </Row>
        <Row title={t('update.channel')} hint={t('update.channelDesc')}>
          <Select
            value={settings.update.channel}
            options={[
              { value: 'cn', label: t('update.channelCn') },
              { value: 'global', label: t('update.channelGlobal') },
            ]}
            onChange={(v) => set((d) => void (d.update.channel = v))}
          />
        </Row>
      </Group>

      <Group id="about" title={t('settings.section.about')} hint={t('settings.about.privacy')}>
        <div className="about" data-item>
          <AppIcon size={48} />
          <div>
            <div className="about__name">DATO OCR</div>
            <div className="set-row__desc">
              {t('settings.about.version', { version: info.data?.version ?? '' })} · {t('settings.about.tagline')}
            </div>
          </div>
        </div>
        <Row title={t('update.github')} hint={t('update.githubDesc')}>
          <Button size="sm" icon={ExternalLink} onClick={() => openUrl(HOME)}>
            {t('update.githubOpen')}
          </Button>
        </Row>
        {/* 把"看过引导"清掉，主窗口（MainView）就会把引导重新盖上来 */}
        <Row title={t('settings.about.onboarding')} hint={t('settings.about.onboardingDesc')}>
          <Button size="sm" onClick={() => set((d) => void (d.general.onboarded = false))}>
            {t('settings.about.onboardingButton')}
          </Button>
        </Row>
        <Row title={t('settings.about.credits')} desc="Tauri · React · xcap · RapidOCR · SQLite · Lucide · Radix UI" />
        <Row title={t('settings.about.quit')}>
          <Button size="sm" onClick={() => void system.quit()}>
            {t('settings.about.quitButton')}
          </Button>
        </Row>
      </Group>
    </>
  );
}

/** 新版本那一块：版本号、日期大小、一个跟着进度变的按钮，下面是更新了什么 */
function Release({ status, info, skipped }: { status: UpdateStatus; info: UpdateInfo; skipped: boolean }) {
  const { t } = useTranslation();
  const { phase, progress, manualReason, downloadError } = status;
  const changes = (!isChineseUi() && info.changesEn) || info.changes;
  const sections = [
    { title: t('update.added'), items: changes.added },
    { title: t('update.improved'), items: changes.improved },
    { title: t('update.fixed'), items: changes.fixed },
  ].filter((s) => s.items.length);
  const meta = [info.date ? t('update.date', { date: info.date.slice(0, 10) }) : null, info.size ? formatBytes(info.size) : null].filter(Boolean);
  const percent = progress == null ? null : Math.floor(progress * 100);
  const skip = () =>
    updater
      .skip(info.version)
      .then(() => notify.success(t('update.skipped')))
      .catch(notify.error);

  // 按钮下面那句话：出错了写原因，下好了说点了会怎样，自己换不了的说为什么
  const note = manualReason ?? downloadError ?? (phase === 'ready' ? t('update.readyNote') : phase === 'applying' ? t('update.applyingNote') : null);
  return (
    <div className="release" data-item>
      <div className="release__head">
        <div className="release__label">
          <div className="release__title cn-numeric">{t('update.title', { version: info.version })}</div>
          {!!meta.length && <div className="set-row__desc cn-numeric">{meta.join(' · ')}</div>}
        </div>
        {manualReason ? (
          <Button variant="primary" icon={ExternalLink} onClick={() => openUrl(`${HOME}/releases/latest`)}>
            {t('update.openDownloads')}
          </Button>
        ) : phase === 'downloading' ? (
          <Button onClick={() => void updater.cancel().catch(notify.error)}>{t('update.cancelDownload')}</Button>
        ) : phase === 'ready' || phase === 'applying' ? (
          <Button variant="primary" loading={phase === 'applying'} onClick={() => void restartToUpdate()}>
            {t(phase === 'applying' ? 'update.rowApplying' : 'update.rowReady')}
          </Button>
        ) : (
          <Button variant="primary" onClick={downloadUpdate}>
            {t(phase === 'failed' ? 'common.retry' : 'update.download')}
          </Button>
        )}
      </div>

      {phase === 'downloading' && (
        <div className="release__progress">
          {/* 不知道总大小时画一小段，说明在动 */}
          <div className="release__bar" role="progressbar" aria-valuenow={percent ?? undefined} aria-valuemin={0} aria-valuemax={100}>
            <div style={{ width: `${percent ?? 8}%` }} />
          </div>
          <span className="set-row__desc cn-numeric">{percent == null ? t('update.downloadingNoSize') : t('update.downloading', { percent })}</span>
        </div>
      )}
      {note && <p className={downloadError && !manualReason ? 'release__note is-error' : 'release__note'}>{note}</p>}

      <div className="release__notes">
        {sections.map((s) => (
          <section key={s.title}>
            <h3>{s.title}</h3>
            <ul>
              {s.items.map((item, i) => (
                <li key={i}>{item}</li>
              ))}
            </ul>
          </section>
        ))}
        {!sections.length && <p>{info.notes || t('update.noNotes')}</p>}
      </div>

      {skipped ? (
        <p className="release__skipped">{t('update.skipped')}</p>
      ) : (
        phase !== 'applying' && (
          <button type="button" className="release__skip" onClick={skip}>
            {t('update.skip')}
          </button>
        )
      )}
    </div>
  );
}
