// 设置 → 剪贴板：记录、面板、智能推荐、隐私。验证码那几项在「验证码」分类里（CodesPage），这里只留一行跳过去。

import { ChevronRight } from 'lucide-react';
import { useContext } from 'react';
import { useTranslation } from 'react-i18next';

import { clipboard } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import { Button, Segmented, Select, Switch, TextField } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';
import { ORB_COLORS, WaterOrb } from '@/views/clipboard-panel/WaterOrb';
import '@/views/clipboard-panel/orb.css';

import { modelLabel } from '../aiProviderState';
import { Grid, Group, PageNote, Row, SettingsJumpContext, type SettingsPageProps } from '../settingsParts';

export function ClipPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const cb = settings.clipboard;
  const clear = async () => {
    if (!(await confirmDialog({ title: t('clip.clearTitle'), body: t('clip.clearBody'), confirmLabel: t('clip.clear'), danger: true }))) return;
    await clipboard
      .clear('unpinned')
      .then((n) => notify.success(t('clip.cleared', { count: n })))
      .catch(notify.error);
  };
  return (
    <>
      <Group id="clipboard" title={t('settings.page.records')}>
        <Row title={t('settings.clipboard.enabled')}>
          <Switch checked={cb.enabled} onChange={(v) => set((d) => void (d.clipboard.enabled = v))} />
        </Row>
        <Row title={t('settings.page.keep')} hint={t('settings.clipboard.retentionDesc')} search={`${t('settings.clipboard.retention')} ${t('settings.clipboard.maxItems')}`}>
          <Select
            value={String(cb.retentionDays)}
            options={['0', '30', '90', '180', '365'].map((v) => ({ value: v, label: v === '0' ? t('settings.clipboard.forever') : t('settings.clipboard.days', { count: Number(v) }) }))}
            onChange={(v) => set((d) => void (d.clipboard.retentionDays = Number(v)))}
          />
          <Select
            value={String(cb.retentionMaxItems)}
            options={['0', '10000', '50000'].map((v) => ({ value: v, label: v === '0' ? t('settings.clipboard.unlimited') : t('settings.page.maxCount', { count: Number(v) }) }))}
            onChange={(v) => set((d) => void (d.clipboard.retentionMaxItems = Number(v)))}
          />
        </Row>
        <Row title={t('settings.clipboard.limits')}>
          <Select
            value={String(cb.maxTextMb)}
            options={['1', '5', '20'].map((v) => ({ value: v, label: t('settings.clipboard.textMb', { mb: v }) }))}
            onChange={(v) => set((d) => void (d.clipboard.maxTextMb = Number(v)))}
          />
          <Select
            value={String(cb.maxImageMb)}
            options={['10', '30', '100'].map((v) => ({ value: v, label: t('settings.clipboard.imageMb', { mb: v }) }))}
            onChange={(v) => set((d) => void (d.clipboard.maxImageMb = Number(v)))}
          />
        </Row>
        <Row title={t('settings.clipboard.clear')} hint={t('settings.clipboard.clearDesc')}>
          <Button size="sm" className="set-danger" onClick={() => void clear()}>
            {t('clip.clear')}
          </Button>
        </Row>
      </Group>

      <PanelGroup settings={settings} set={set} />
      <SmartGroup settings={settings} set={set} />
      <PrivacyGroup settings={settings} set={set} />

      <PageNote>{t('settings.clipboard.privacyNote')}</PageNote>
    </>
  );
}

function PanelGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const cb = settings.clipboard;
  const bottom = cb.panelStyle === 'bottom';
  return (
    <Group id="clipboard-panel" title={t('settings.page.panel')}>
      <Row title={t('settings.page.style')} search={t('settings.clipboard.panelStyle')}>
        <Segmented
          value={cb.panelStyle}
          options={[
            { value: 'bottom', label: t('settings.clipboard.bottom') },
            { value: 'vertical', label: t('settings.clipboard.vertical') },
          ]}
          onChange={(v) => set((d) => void (d.clipboard.panelStyle = v))}
        />
      </Row>
      <Grid>
        {bottom && (
          <Row title={t('settings.clipboard.docked')} hint={t('settings.clipboard.dockedDesc')}>
            <Switch checked={cb.panelDocked} onChange={(v) => set((d) => void (d.clipboard.panelDocked = v))} />
          </Row>
        )}
        {bottom && (
          <Row
            title={t(isMac ? 'settings.clipboard.overDock' : 'settings.clipboard.overTaskbar')}
            hint={t(isMac ? 'settings.clipboard.overDockDesc' : 'settings.clipboard.overTaskbarDesc')}
          >
            <Switch checked={cb.panelOverDock} onChange={(v) => set((d) => void (d.clipboard.panelOverDock = v))} />
          </Row>
        )}
        <Row title={t('settings.clipboard.animation')} hint={t('settings.clipboard.animationDesc')}>
          <Switch checked={cb.panelAnimation} onChange={(v) => set((d) => void (d.clipboard.panelAnimation = v))} />
        </Row>
        <Row title={t('settings.clipboard.blur')} hint={t('settings.clipboard.blurDesc')}>
          <Switch checked={cb.panelBlur} onChange={(v) => set((d) => void (d.clipboard.panelBlur = v))} />
        </Row>
      </Grid>
      <Row title={t('clip.pasteFilesIndividually')} desc={t('clip.pasteFilesIndividuallyDesc')}>
        <Switch checked={cb.pasteFilesIndividually} onChange={(v) => set((d) => void (d.clipboard.pasteFilesIndividually = v))} />
      </Row>
      <Row title={t('settings.clipboard.peekSize')} hint={t('settings.clipboard.peekSizeDesc')}>
        <Segmented
          value={cb.peekSize ?? 'medium'}
          options={(['small', 'medium', 'large'] as const).map((v) => ({ value: v, label: t(`settings.clipboard.size.${v}`) }))}
          onChange={(v) => set((d) => void (d.clipboard.peekSize = v))}
        />
      </Row>
      {bottom && (
        <Row title={t('settings.clipboard.scrollFeel')} hint={t('settings.clipboard.scrollFeelDesc')}>
          <Segmented
            value={cb.scrollFeel ?? 'smooth'}
            options={(['smooth', 'classic'] as const).map((v) => ({ value: v, label: t(`settings.clipboard.scroll.${v}`) }))}
            onChange={(v) => set((d) => void (d.clipboard.scrollFeel = v))}
          />
        </Row>
      )}
    </Group>
  );
}

function SmartGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const cb = settings.clipboard;
  const models = settings.ai.providers
    .filter((p) => p.enabled)
    .flatMap((p) => p.models.map((m) => ({ value: `${p.id}/${m}`, label: modelLabel(p, m) })));
  return (
    <Group id="clipboard-smart" title={t('settings.page.smart')}>
      <Row title={t('settings.page.color')} hint={t('settings.clipboard.orbColorDesc')} search={t('settings.clipboard.orbColor')}>
        <div className="orb-picker" role="radiogroup" aria-label={t('settings.clipboard.orbColor')}>
          {ORB_COLORS.map((c) => (
            <button
              key={c}
              type="button"
              role="radio"
              aria-checked={(cb.orbColor || 'ocean') === c}
              aria-label={t(`settings.clipboard.orb.${c}`)}
              className="orb-picker__item"
              title={t(`settings.clipboard.orb.${c}`)}
              onClick={() => set((d) => void (d.clipboard.orbColor = c))}
            >
              <WaterOrb color={c} size={22} interactive />
            </button>
          ))}
        </div>
      </Row>
      <Row title={t('settings.page.useAi')} desc={t('settings.page.smartAiShort')} hint={t('settings.clipboard.smartAiDesc')} search={t('settings.clipboard.smartAi')}>
        <Switch checked={cb.smartAi} onChange={(v) => set((d) => void (d.clipboard.smartAi = v))} />
      </Row>
      {cb.smartAi && (
        <Row title={t('settings.clipboard.smartModel')} hint={t('settings.clipboard.smartModelDesc')}>
          <Select
            value={models.some((m) => m.value === cb.smartModel) ? cb.smartModel : ''}
            width={220}
            options={[{ value: '', label: t('settings.clipboard.smartModelDefault') }, ...models]}
            onChange={(v) => set((d) => void (d.clipboard.smartModel = v))}
          />
        </Row>
      )}
    </Group>
  );
}

function PrivacyGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const jump = useContext(SettingsJumpContext);
  const cb = settings.clipboard;
  return (
    <Group id="clipboard-privacy" title={t('settings.page.privacy')}>
      {/* 密码管理器标了"别记录"的内容：三选一，下面一行写清这一档怎么处理 */}
      <Row
        title={t('settings.clipboard.privacyMode')}
        desc={t(`settings.page.privacyShort.${cb.privacyMode}`)}
        hint={`${t('settings.clipboard.privacyModeDesc')} ${t(`settings.clipboard.privacyOptDesc.${cb.privacyMode}`)}`}
      >
        <Segmented
          value={cb.privacyMode}
          options={(['record', 'protect', 'skip'] as const).map((v) => ({ value: v, label: t(`settings.clipboard.privacyOpt.${v}`) }))}
          onChange={(v) => set((d) => void (d.clipboard.privacyMode = v))}
        />
      </Row>
      {cb.privacyMode === 'protect' && (
        <Row title={t('settings.clipboard.privacyExpire')} hint={t('settings.clipboard.privacyExpireDesc')}>
          <Select
            value={['0', '1', '5', '10', '30', '60'].includes(String(cb.privacyExpireMins)) ? String(cb.privacyExpireMins) : '10'}
            options={['1', '5', '10', '30', '60', '0'].map((v) => ({ value: v, label: t(`settings.clipboard.privacyExpireOpt.${v}`) }))}
            onChange={(v) => set((d) => void (d.clipboard.privacyExpireMins = Number(v)))}
          />
        </Row>
      )}
      <Row title={t('settings.clipboard.blacklist')} hint={t('settings.clipboard.blacklistDesc')} search={t('settings.clipboard.blacklistApps')}>
        {cb.useBlacklist && (
          <TextField
            defaultValue={cb.blacklist.join(', ')}
            placeholder="keepass.exe, 1password.exe"
            aria-label={t('settings.clipboard.blacklistApps')}
            title={t('settings.clipboard.blacklistApps')}
            style={{ width: 280 }}
            onBlur={(e) =>
              set((d) => {
                d.clipboard.blacklist = e.target.value
                  .split(/[,，\s]+/)
                  .map((s) => s.trim())
                  .filter(Boolean);
              })
            }
          />
        )}
        <Switch checked={cb.useBlacklist} onChange={(v) => set((d) => void (d.clipboard.useBlacklist = v))} />
      </Row>
      <Row title={t('settings.section.codes')} desc={t('settings.page.codesMoved')}>
        <Button size="sm" onClick={() => jump('codes')}>
          {t('settings.page.goSet')}
          <ChevronRight size={14} strokeWidth={2} />
        </Button>
      </Row>
    </Group>
  );
}
