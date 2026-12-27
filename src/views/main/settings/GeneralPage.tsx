// 设置 → 通用：基本、系统权限（macOS）、鼠标滚轮（macOS）、网络、备份和重置。

import { useQueryClient } from '@tanstack/react-query';
import { useTranslation } from 'react-i18next';

import { UI_LANGUAGE_NAMES, UI_LANGUAGES } from '@/i18n';
import { system } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import { useSettingsStore } from '@/lib/settings';
import type { Permissions } from '@/lib/types';
import { Button, Segmented, Select, Switch, TextField } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';

import { Group, Hint, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { usePermissions } from './queries';

export function GeneralPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const g = settings.general;
  const net = settings.network;
  return (
    <>
      <Group id="general" title={t('settings.page.basic')}>
        <Row title={t('settings.general.autoStart')}>
          <Switch checked={g.autoStart} onChange={(v) => set((d) => void (d.general.autoStart = v))} />
        </Row>
        <Row title={t('settings.general.closeToTray')} hint={t('settings.general.closeToTrayDesc')}>
          <Switch checked={g.closeToTray} onChange={(v) => set((d) => void (d.general.closeToTray = v))} />
        </Row>
        <Row title={t('settings.general.language')}>
          <Select
            value={g.language}
            options={[
              { value: 'system', label: t('settings.general.languageSystem') },
              ...UI_LANGUAGES.map((l) => ({ value: l, label: UI_LANGUAGE_NAMES[l] })),
            ]}
            onChange={(v) => set((d) => void (d.general.language = v))}
          />
        </Row>
      </Group>

      {isMac && <PermissionsGroup />}

      {/* 平滑是在 Rust 里做的（platform/macos/wheel.rs），只有 macOS 需要：WebView2 自己就是平滑的 */}
      {isMac && (
        <Group id="wheel" title={t('settings.page.wheel')}>
          <Row title={t('settings.page.smoothScroll')} hint={t('settings.page.smoothScrollDesc')}>
            <Switch checked={g.smoothScroll} onChange={(v) => set((d) => void (d.general.smoothScroll = v))} />
          </Row>
          {/* 关掉平滑就完全交还给系统，速度管不到 */}
          {g.smoothScroll && (
            <Row title={t('settings.page.scrollSpeed')} hint={t('settings.page.scrollSpeedDesc')}>
              <ValueSlider value={g.scrollSpeed} min={50} max={200} step={10} format={(v) => `${v}%`} onChange={(v) => set((d) => void (d.general.scrollSpeed = v))} />
            </Row>
          )}
        </Group>
      )}

      <Group id="network" title={t('settings.section.network')}>
        <Row title={t('settings.general.offline')} desc={t('settings.page.offlineShort')} hint={t('settings.page.offlineHint')}>
          <Switch checked={g.offlineMode} onChange={(v) => set((d) => void (d.general.offlineMode = v))} />
        </Row>
        <Row title={t('settings.network.proxy')} hint={t('settings.network.note')}>
          <Segmented
            value={net.proxyMode}
            options={[
              { value: 'system', label: t('settings.network.system') },
              { value: 'none', label: t('settings.network.none') },
              { value: 'custom', label: t('settings.network.custom') },
            ]}
            onChange={(v) => set((d) => void (d.network.proxyMode = v))}
          />
        </Row>
        {net.proxyMode === 'custom' && (
          <Row title={t('settings.network.address')} hint={t('settings.network.addressDesc')}>
            <TextField
              // 下面就能导入设置：导进来的地址要换上，不然移开焦点又把旧的存回去
              key={net.proxyUrl}
              defaultValue={net.proxyUrl}
              placeholder="http://127.0.0.1:7890"
              style={{ width: 280 }}
              onBlur={(e) => set((d) => void (d.network.proxyUrl = e.target.value.trim()))}
            />
          </Row>
        )}
      </Group>

      <BackupGroup />
    </>
  );
}

/** macOS 的屏幕录制、辅助功能。这一组在页面中间，状态没查回来时先空着那一格，不然查到了才冒出来，下面几组往下跳 */
function PermissionsGroup() {
  const { t } = useTranslation();
  const perms = usePermissions();
  const rows: (keyof Permissions)[] = ['screenCapture', 'accessibility'];
  const missing = rows.some((k) => perms.data?.[k] === false);
  return (
    <Group
      id="permissions"
      title={t('settings.section.permissions')}
      note={
        missing && (
          <>
            {t('settings.page.permissionRestart')}
            <Hint>{t('settings.permissions.note')}</Hint>
          </>
        )
      }
    >
      {rows.map((k) => {
        const name = k === 'screenCapture' ? 'screen' : 'accessibility';
        return (
          <Row key={k} title={t(`settings.permissions.${name}`)} desc={t(`settings.page.${name}Short`)} hint={t(`settings.permissions.${name}Desc`)}>
            {perms.data?.[k] === true ? (
              <span className="set-row__ok">{t('settings.permissions.granted')}</span>
            ) : perms.data?.[k] === false ? (
              <Button size="sm" onClick={() => void system.requestPermission(k).catch(notify.error)}>
                {t('settings.permissions.grant')}
              </Button>
            ) : null}
          </Row>
        );
      })}
    </Group>
  );
}

/** 导出 / 导入设置：对话框由后端弹、路径不经过页面；密钥在数据库里，不会被导出 */
function BackupGroup() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const exportNow = () =>
    system
      .exportSettings()
      .then((path) => path && notify.success(t('settings.general.exportDone', { path })))
      .catch(notify.error);
  const importNow = () =>
    system
      .importSettings()
      .then((next) => {
        if (!next) return;
        // 后端已经发了 settings-changed；这里再直接换上，免得事件晚到时界面先显示旧值
        useSettingsStore.setState({ settings: next });
        void qc.invalidateQueries({ queryKey: ['hotkeys'] });
        notify.success(t('settings.general.importDone'));
      })
      .catch(notify.error);
  const reset = async () => {
    if (!(await confirmDialog({ title: t('settings.storage.resetTitle'), body: t('settings.storage.resetDesc'), confirmLabel: t('settings.storage.reset'), danger: true }))) return;
    await system
      .resetSettings()
      .then((next) => {
        useSettingsStore.setState({ settings: next });
        void qc.invalidateQueries({ queryKey: ['hotkeys'] });
      })
      .catch(notify.error);
  };
  return (
    <Group id="backup" title={t('settings.page.backup')}>
      <Row
        title={t('settings.page.backupRow')}
        desc={t('settings.page.backupShort')}
        hint={
          <>
            <b>{t('settings.general.exportSettings')}</b>
            <br />
            {t('settings.general.exportSettingsDesc')}
            <br />
            <b>{t('settings.general.importSettings')}</b>
            <br />
            {t('settings.general.importSettingsDesc')}
          </>
        }
      >
        <Button size="sm" onClick={() => void exportNow()}>
          {t('settings.general.exportButton')}
        </Button>
        <Button size="sm" onClick={() => void importNow()}>
          {t('settings.general.importButton')}
        </Button>
      </Row>
      <Row title={t('settings.storage.reset')} hint={t('settings.storage.resetDesc')}>
        <Button size="sm" onClick={() => void reset()}>
          {t('settings.page.resetButton')}
        </Button>
      </Row>
    </Group>
  );
}
