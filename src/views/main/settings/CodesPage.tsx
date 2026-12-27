// 设置 → 验证码：输入框旁边的提示（settings.codes，见 code_hint/）；收到的验证码（短信、邮箱）怎么处理，
// 存在 settings.clipboard 里的老字段，只是界面搬到了这里；两步验证的入口和备份，管理在主窗口的那一页（TotpPage）。

import { X } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import { Button, Select, Switch, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { MailCodesRows } from '../MailCodesSettings';
import { Block, Grid, Group, Row, type SettingsPageProps } from '../settingsParts';
import { useBackupDialogs } from '../TotpDialogs';
import { usePermissions } from './queries';

/** 验证码保留时间的预设（秒）；0 = 不删 */
const EXPIRE_PRESETS = ['30', '60', '300', '0'];

export function CodesPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const cb = settings.clipboard;
  const perms = usePermissions();
  return (
    <>
      <HintGroup settings={settings} set={set} />
      <Group id="codes-inbox" title={t('settings.page.codesInbox')}>
        {isMac && (
          <Row title={t('settings.clipboard.smsCodes')} hint={t('settings.clipboard.smsCodesDesc')}>
            <Switch checked={cb.smsCodes} onChange={(v) => set((d) => void (d.clipboard.smsCodes = v))} />
          </Row>
        )}
        {isMac && cb.smsCodes && perms.data?.fullDiskAccess === false && (
          <Row title={t('settings.permissions.fullDisk')} desc={t('settings.page.fullDiskShort')} hint={t('settings.permissions.fullDiskDesc')}>
            <Button size="sm" onClick={() => void system.requestPermission('fullDiskAccess').catch(notify.error)}>
              {t('settings.permissions.grant')}
            </Button>
          </Row>
        )}
        <MailCodesRows settings={settings} set={set} />
        <Row title={t('settings.clipboard.otpMask')} hint={t('settings.clipboard.otpMaskDesc')}>
          <Switch checked={cb.otpMask} onChange={(v) => set((d) => void (d.clipboard.otpMask = v))} />
        </Row>
        <ExpireRow settings={settings} set={set} />
      </Group>
      <TotpGroup />
    </>
  );
}

function HintGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const codes = settings.codes;
  const perms = usePermissions();
  return (
    <Group id="codes-popup" title={t('settings.page.hintTitle')}>
      <Row title={t('settings.page.hintOn')} hint={t('settings.page.hintOnDesc')}>
        <Switch checked={codes.hintEnabled} onChange={(v) => set((d) => void (d.codes.hintEnabled = v))} />
      </Row>
      {codes.hintEnabled && (
        <>
          {perms.data?.accessibility === false && (
            <Row title={t('settings.page.hintPermission')} desc={t('settings.page.hintPermissionShort')}>
              <Button size="sm" onClick={() => void system.requestPermission('accessibility').catch(notify.error)}>
                {t('settings.permissions.grant')}
              </Button>
            </Row>
          )}
          <Grid>
            {/* Mac 上系统自己也会弹短信验证码；Windows 上没有这回事，不用说 */}
            <Row title={t('settings.page.hintSms')} hint={isMac && t('settings.page.hintSmsMac')}>
              <Switch checked={codes.hintSms} onChange={(v) => set((d) => void (d.codes.hintSms = v))} />
            </Row>
            <Row title={t('settings.page.hintMail')}>
              <Switch checked={codes.hintMail} onChange={(v) => set((d) => void (d.codes.hintMail = v))} />
            </Row>
            <Row title={t('nav.totp')}>
              <Switch checked={codes.hintTotp} onChange={(v) => set((d) => void (d.codes.hintTotp = v))} />
            </Row>
            <Row title={t('settings.page.hintMask')} hint={t('settings.page.hintMaskDesc')}>
              <Switch checked={codes.hintMask} onChange={(v) => set((d) => void (d.codes.hintMask = v))} />
            </Row>
            <Row title={t('settings.page.hintHover')} hint={t('settings.page.hintHoverDesc')}>
              <Switch checked={codes.hintHover} onChange={(v) => set((d) => void (d.codes.hintHover = v))} />
            </Row>
          </Grid>
          {codes.blockedSites.length > 0 && (
            <Block title={t('settings.page.hintBlocked')}>
              <div className="set-chips">
                {codes.blockedSites.map((site) => (
                  <button
                    key={site}
                    type="button"
                    className="set-chip"
                    title={t('settings.page.hintAllow', { site })}
                    aria-label={t('settings.page.hintAllow', { site })}
                    onClick={() => set((d) => void (d.codes.blockedSites = d.codes.blockedSites.filter((s) => s !== site)))}
                  >
                    {site}
                    <X size={12} strokeWidth={2} />
                  </button>
                ))}
              </div>
            </Block>
          )}
        </>
      )}
    </Group>
  );
}

function TotpGroup() {
  const { t } = useTranslation();
  const backups = useBackupDialogs();
  return (
    <Group id="codes-totp" title={t('nav.totp')} search="2FA TOTP OTP">
      <Row title={t('totp.manage')} hint={t('totp.manageHint')}>
        <Button size="sm" onClick={() => void system.showMain('totp').catch(notify.error)}>
          {t('common.open')}
        </Button>
      </Row>
      <Row title={t('totp.backupRow')} hint={t('totp.backupHint')} search={`${t('totp.export')} ${t('totp.restore')}`}>
        <Button size="sm" onClick={backups.restoreBackup}>
          {t('totp.restore')}
        </Button>
        <Button size="sm" onClick={backups.exportBackup}>
          {t('totp.export')}
        </Button>
      </Row>
      {backups.dialog}
    </Group>
  );
}

function ExpireRow({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const secs = settings.clipboard.otpExpireSecs;
  // 选了"自定义"、数值还没改成预设以外的值时，也要显示输入框
  const [custom, setCustom] = useState(false);
  const mode = custom || !EXPIRE_PRESETS.includes(String(secs)) ? 'custom' : String(secs);
  return (
    <Row title={t('settings.clipboard.otpExpire')} hint={t('settings.clipboard.otpExpireDesc')}>
      {mode === 'custom' && (
        <>
          <TextField
            key={secs}
            type="number"
            min={5}
            max={86400}
            defaultValue={secs || 120}
            style={{ width: 84 }}
            onBlur={(e) => {
              const next = Math.round(Number(e.target.value));
              if (next >= 5 && next <= 86400) set((d) => void (d.clipboard.otpExpireSecs = next));
            }}
          />
          <span className="set-row__value">{t('settings.clipboard.otpSeconds')}</span>
        </>
      )}
      <Select
        value={mode}
        options={[...EXPIRE_PRESETS, 'custom'].map((v) => ({ value: v, label: t(`settings.clipboard.otpExpireOpt.${v}`) }))}
        onChange={(v) => {
          setCustom(v === 'custom');
          if (v !== 'custom') set((d) => void (d.clipboard.otpExpireSecs = Number(v)));
        }}
      />
    </Row>
  );
}
