// 设置 → 存储：数据放在哪；占了多少、上限、定时清理、手动清理。
// 置顶、收藏、有备注、已分组的剪贴板记录和收藏的截图不删（和剪贴板面板里"清空"一样）。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { FolderOpen, Trash2 } from 'lucide-react';
import { useContext, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { formatBytes } from '@/lib/format';
import { system } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import type { StorageTarget } from '@/lib/types';
import { Button, Select } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';

import { Block, Chevron, Chips, Group, Row, SettingsSearchingContext, type SettingsPageProps } from '../settingsParts';
import { useAppInfo } from './queries';

const TARGETS: StorageTarget[] = ['clipboard', 'screenshots', 'ocr', 'ai', 'logs'];
/** 自动清理能勾的几类：AI 对话有自己的保留天数（设置 → AI），不在这里重复 */
const AUTO_TARGETS = TARGETS.filter((k) => k !== 'ai');
const AUTO_DAYS = ['0', '7', '15', '30', '90'] as const;
/** 存储上限可选的档（GB），0 = 不限 */
const CAP_GB = [0, 2, 5, 10, 20, 50, 100];
const GB = 1024 * 1024 * 1024;
/** 用到上限的这么多就提醒一句 */
const CAP_WARN = 0.85;

export function StoragePage(props: SettingsPageProps) {
  return (
    <>
      <LocationGroup />
      <SpaceGroup {...props} />
    </>
  );
}

function LocationGroup() {
  const { t } = useTranslation();
  const info = useAppInfo();
  /** 换数据位置：选文件夹 → 确认 → 应用重启，启动时把数据搬过去 */
  const move = async (toDefault: boolean) => {
    const dir = toDefault ? null : await system.pickDirectory().catch(() => null);
    if (!toDefault && !dir) return;
    const shown = toDefault ? (info.data?.defaultDataDir ?? '') : `${dir!.replace(/[\\/]+$/, '')}${isMac ? '/' : '\\'}DATO OCR`;
    const ok = await confirmDialog({
      title: t('settings.storage.moveTitle', { path: /[\\/]DATO OCR$/.test(dir ?? '') ? dir : shown }),
      // 搬的时候一个窗口都没有，数据多时用户以为卡死会强退：先说清楚要搬多少、要等、别强退
      body: `${t('settings.storage.moveBody')} ${t('settings.storage.moveWait', { size: info.data ? formatBytes(info.data.dataBytes) : '…' })}`,
      confirmLabel: t('settings.storage.moveConfirm'),
    });
    if (!ok) return;
    system.changeDataDir(dir).catch(notify.error);
  };
  return (
    <Group id="storage" title={t('settings.page.location')}>
      <Row
        title={t('settings.storage.dataDir')}
        desc={
          <>
            <span className="cn-selectable">{info.data?.dataDir}</span>
            {info.data?.relocateError && <span className="set-row__error"> · {t('settings.storage.moveFailed', { reason: info.data.relocateError })}</span>}
          </>
        }
      >
        <Button size="sm" icon={FolderOpen} onClick={() => void system.openFolder('data').catch(notify.error)}>
          {t('common.open')}
        </Button>
        <Button size="sm" onClick={() => void move(false)}>
          {t('settings.storage.move')}
        </Button>
        {info.data && info.data.dataDir !== info.data.defaultDataDir && (
          <Button size="sm" onClick={() => void move(true)}>
            {t('settings.storage.moveBack')}
          </Button>
        )}
      </Row>
      <Row title={t('settings.storage.logs')} hint={t('settings.storage.logsDesc')}>
        <Button size="sm" icon={FolderOpen} onClick={() => void system.openFolder('logs').catch(notify.error)}>
          {t('common.open')}
        </Button>
      </Row>
    </Group>
  );
}

function SpaceGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const info = useAppInfo();
  const usage = useQuery({ queryKey: ['storage-usage'], queryFn: system.storageUsage });
  const total = usage.data?.reduce((n, u) => n + u.bytes, 0);
  // 老版本的设置文件里还没有这一节（后端补上默认值之前）
  const auto = settings.storage ?? { autoCleanDays: 0, autoCleanTargets: [] };
  const cap = auto.maxTotalGb ?? 0;
  // 手改配置写了不在档里的值：也列出来，不然下拉框显示不出当前值
  const caps = (CAP_GB.includes(cap) ? CAP_GB : [...CAP_GB, cap].sort((a, b) => a - b)).map((gb) => ({
    value: String(gb),
    label: gb === 0 ? t('settings.storage.capOff') : `${gb} GB`,
  }));
  const ratio = cap > 0 && total != null ? total / (cap * GB) : 0;
  // 设得比现在已用的还小：先确认，下一轮定时清理就会删老数据
  const chooseCap = async (gb: number) => {
    if (gb > 0 && total != null && total > gb * GB) {
      const ok = await confirmDialog({
        title: t('settings.storage.capLowerTitle', { limit: `${gb} GB` }),
        body: t('settings.storage.capLowerBody', { used: formatBytes(total) }),
        confirmLabel: t('settings.storage.capLowerConfirm'),
        danger: true,
      });
      if (!ok) return;
    }
    set((d) => void (d.storage = { ...auto, ...d.storage, maxTotalGb: gb }));
  };
  return (
    <Group id="storage-space" title={t('settings.page.space')}>
      {/* 占多少要把几个文件夹数一遍，等一会儿才有：进度条的位置先留好，不然出来时下面几行往下跳 */}
      {cap > 0 && !usage.isError ? (
        <Block
          title={t('settings.storage.used')}
          desc={ratio > CAP_WARN && <span className="set-row__error">{t('settings.storage.capNear')}</span>}
          control={<span className="set-row__value cn-numeric">{total == null ? '…' : t('settings.storage.capUsage', { used: formatBytes(total), limit: `${cap} GB` })}</span>}
        >
          <div className="set-meter" data-warn={ratio > CAP_WARN || undefined}>
            <div style={{ width: `${Math.min(100, ratio * 100)}%` }} />
          </div>
        </Block>
      ) : (
        <Row title={t('settings.storage.used')}>
          <span className="set-row__value cn-numeric">{info.data ? formatBytes(info.data.dataBytes) : '…'}</span>
        </Row>
      )}
      <Row title={t('settings.storage.cap')} hint={t('settings.storage.capDesc')}>
        <Select value={String(cap)} options={caps} onChange={(v) => void chooseCap(Number(v))} />
      </Row>
      <Row title={t('settings.storage.auto')} hint={t('settings.storage.autoDesc')}>
        <Select
          value={String(auto.autoCleanDays)}
          options={AUTO_DAYS.map((v) => ({ value: v, label: t(`settings.storage.autoDays.${v}`) }))}
          onChange={(v) => set((d) => void (d.storage = { ...auto, ...d.storage, autoCleanDays: Number(v) }))}
        />
      </Row>
      {auto.autoCleanDays > 0 && (
        <Row title={t('settings.page.cleanWhat')}>
          <Chips
            label={t('settings.page.cleanWhat')}
            options={AUTO_TARGETS.map((k) => ({ value: k, label: t(`settings.storage.target.${k}`) }))}
            value={auto.autoCleanTargets}
            onChange={(next) => set((d) => void (d.storage = { ...auto, ...d.storage, autoCleanTargets: next }))}
          />
        </Row>
      )}
      <CleanRows usage={usage.data} total={total} />
    </Group>
  );
}

/** 一键清理，展开后每一类单独清 */
function CleanRows({ usage, total }: { usage: { key: string; bytes: number; count: number }[] | undefined; total: number | undefined }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const searching = useContext(SettingsSearchingContext);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<StorageTarget | 'all' | null>(null);

  const clean = async (targets: StorageTarget[], key: StorageTarget | 'all') => {
    const names = targets.map((k) => t(`settings.storage.target.${k}`)).join(t('settings.page.listComma'));
    const ok = await confirmDialog({
      title: t('settings.storage.cleanTitle', { names }),
      body: t('settings.storage.cleanBody'),
      confirmLabel: t('settings.storage.cleanConfirm'),
      danger: true,
    });
    if (!ok) return;
    setBusy(key);
    await system
      .storageClean(targets)
      .then((r) => notify.success(t('settings.storage.cleaned', { size: formatBytes(r.freedBytes) })))
      .catch(notify.error);
    setBusy(null);
    void qc.invalidateQueries({ queryKey: ['storage-usage'] });
    void qc.invalidateQueries({ queryKey: ['app-info'] });
  };

  return (
    <>
      <Row title={t('settings.storage.clean')} hint={total != null ? t('settings.storage.cleanDesc', { size: formatBytes(total) }) : t('settings.storage.cleanBody')}>
        <Button size="sm" icon={Trash2} loading={busy === 'all'} disabled={busy != null} onClick={() => void clean(TARGETS, 'all')}>
          {t('settings.storage.cleanAll')}
        </Button>
        <Button size="sm" aria-expanded={open || searching} onClick={() => setOpen((v) => !v)}>
          {t('settings.storage.cleanEach')}
          <Chevron open={open || searching} />
        </Button>
      </Row>
      {(open || searching) && (
        <div className="set-sub">
          {TARGETS.map((k) => {
            const u = usage?.find((x) => x.key === k);
            return (
              <Row key={k} title={t(`settings.storage.target.${k}`)}>
                <span className="set-row__value cn-numeric">
                  {u ? t(k === 'logs' ? 'settings.storage.usageFiles' : 'settings.storage.usageItems', { size: formatBytes(u.bytes), count: u.count }) : '…'}
                </span>
                <Button size="sm" loading={busy === k} disabled={busy != null || !u?.count} onClick={() => void clean([k], k)}>
                  {t('settings.storage.cleanOne')}
                </Button>
              </Row>
            );
          })}
        </div>
      )}
    </>
  );
}
