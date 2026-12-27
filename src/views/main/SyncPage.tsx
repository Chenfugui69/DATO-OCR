// 多端同步（规格 09）：局域网设备码 + 手机网页，WebDAV 网盘账号同步，同步选项。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import clsx from 'clsx';
import { Copy, Globe, Laptop, Monitor, RefreshCw, Smartphone, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { relativeTime } from '@/lib/format';
import { capture, sync, system } from '@/lib/ipc';
import { useSettings, useSettingsStore } from '@/lib/settings';
import type { Settings, SyncPeer, SyncStatus } from '@/lib/types';
import { Button, IconButton, Select, Switch, TextField } from '@/ui/controls';
import { confirmDialog, notify } from '@/ui/overlays';

import { Group, Row } from './settingsParts';
import { BarTitle, PageTitle } from './PageTitle';
import { useHeadEdge } from './useHeadEdge';

/** 常见 WebDAV 服务。115 没有官方 WebDAV，要用 Alist / CloudDrive2 之类挂出来。 */
const PRESETS = [
  { value: 'jianguoyun', url: 'https://dav.jianguoyun.com/dav/' },
  { value: '115', url: 'http://127.0.0.1:5244/dav/' },
  { value: 'custom', url: '' },
] as const;

function presetOf(url: string): string {
  if (url.startsWith('https://dav.jianguoyun.com')) return 'jianguoyun';
  if (/:5244\/dav/.test(url)) return '115';
  return 'custom';
}

function PeerIcon({ peer }: { peer: Pick<SyncPeer, 'kind' | 'platform'> }) {
  const Icon = peer.kind === 'web' ? (peer.platform === 'ios' || peer.platform === 'android' ? Smartphone : Globe) : peer.platform === 'macos' ? Laptop : Monitor;
  return <Icon size={18} strokeWidth={1.75} />;
}

function formatCode(code: string) {
  return `${code.slice(0, 4)} ${code.slice(4)}`;
}

export function SyncPage() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const settings = useSettings();
  const update = useSettingsStore((s) => s.update);
  const status = useQuery({ queryKey: ['sync-status'], queryFn: sync.status, refetchInterval: 5000 });
  useEvent('sync-changed', () => void qc.invalidateQueries({ queryKey: ['sync-status'] }));
  // 顶栏盖在内容上面，滚起来之后底下垫一条玻璃（见 useHeadEdge）
  const pageRef = useRef<HTMLElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  useHeadEdge(pageRef, barRef, bodyRef);

  if (!settings) return null;
  // 状态还没查回来时标题先出来，不然点进来先是一整页空白
  const s = status.data;
  const set = (mutate: (d: Settings) => void) => {
    update(mutate).catch(notify.error);
  };

  return (
    <section ref={pageRef} className="page page--under page--column">
      {/* 这一页没有筛选和操作，空着的一行留着：标题和别的几页在同一条线上，也能按住拖动窗口 */}
      <div ref={barRef} className="lib-bar sync-bar edge-glass" data-tauri-drag-region>
        <BarTitle title={t('sync.title')} />
      </div>
      <div ref={bodyRef} className="page__body sync">
        <PageTitle title={t('sync.title')} />
        <div className="settings">
          <p className="sync-intro">{t('sync.intro')}</p>
          {/* 离线时下面少了局域网、网盘两块：要说清是为什么、配好的都还在，不然像设备丢了 */}
          {settings.general.offlineMode && (
            <Group id="sync-offline">
              <Row title={t('sync.offline')} desc={t('sync.offlineDesc')}>
                <Button size="sm" onClick={() => void system.showMain('settings:network').catch(notify.error)}>
                  {t('settings.page.goSet')}
                </Button>
              </Row>
            </Group>
          )}
          {/* 有人在等着点"同意"：放最上面，不用往下翻 */}
          {!settings.general.offlineMode && !!s?.pending.length && <PendingRequests status={s} />}
          {s && (
            <>
              <ThisDevice status={s} settings={settings} set={set} />
              {!settings.general.offlineMode && <>
                <LanGroup status={s} settings={settings} set={set} />
                <WebdavGroup status={s} settings={settings} set={set} />
              </>}
              <OptionsGroup settings={settings} set={set} />
            </>
          )}
        </div>
      </div>
    </section>
  );
}

type Setter = (mutate: (d: Settings) => void) => void;

function ThisDevice({ status, settings, set }: { status: SyncStatus; settings: Settings; set: Setter }) {
  const { t } = useTranslation();
  const [name, setName] = useState(settings.sync.deviceName);
  useEffect(() => setName(settings.sync.deviceName), [settings.sync.deviceName]);
  return (
    <Group id="sync-device" title={t('sync.device.title')}>
      <Row title={t('sync.device.name')} desc={t('sync.device.nameDesc')}>
        <TextField
          className="sync-name"
          value={name}
          placeholder={status.defaultName}
          maxLength={40}
          onChange={(e) => setName(e.target.value)}
          onBlur={() => name.trim() !== settings.sync.deviceName && set((d) => void (d.sync.deviceName = name.trim()))}
          onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()}
        />
      </Row>
    </Group>
  );
}

function PendingRequests({ status }: { status: SyncStatus }) {
  const { t } = useTranslation();
  const decide = (id: string, ok: boolean) => void sync.approve(id, ok).catch(notify.error);
  return (
    <Group id="sync-pending" title={t('sync.pending.title')} bare>
      {status.pending.map((r) => (
        <div key={r.id} className="set-row sync-request">
          <div className="sync-request__icon">
            <PeerIcon peer={r} />
          </div>
          <div className="set-row__label">
            <div className="set-row__title">{t('sync.pending.ask', { name: r.name })}</div>
            <div className="set-row__desc">
              {r.kind === 'web' ? t('sync.pending.web', { address: r.address }) : t('sync.pending.desktop', { address: r.address })}
            </div>
          </div>
          {r.sas && (
            <div className="sync-sas" title={t('sync.pending.sasDesc')}>
              <span>{t('sync.pending.sas')}</span>
              <b className="sync-digits">{r.sas}</b>
            </div>
          )}
          <div className="set-row__control">
            <Button size="sm" variant="secondary" onClick={() => decide(r.id, false)}>
              {t('sync.pending.deny')}
            </Button>
            <Button size="sm" variant="primary" onClick={() => decide(r.id, true)}>
              {t('sync.pending.approve')}
            </Button>
          </div>
        </div>
      ))}
    </Group>
  );
}

function LanGroup({ status, settings, set }: { status: SyncStatus; settings: Settings; set: Setter }) {
  const { t } = useTranslation();
  const sy = settings.sync;
  return (
    <Group id="sync-lan" title={t('sync.lan.title')} note={sy.lanEnabled ? t('sync.lan.note') : undefined}>
      <Row title={t('sync.lan.enable')} desc={t('sync.lan.enableDesc')}>
        <Switch checked={sy.lanEnabled} onChange={(v) => set((d) => void (d.sync.lanEnabled = v))} />
      </Row>
      {sy.lanEnabled && status.lanError && (
        <Row title={<span className="set-row__error">{status.lanError}</span>} desc={t('sync.lan.portDesc')} />
      )}
      {sy.lanEnabled && status.lanMode === 'host' && <HostMode status={status} settings={settings} set={set} />}
      {sy.lanEnabled && status.lanMode === 'member' && <MemberMode status={status} />}
      {sy.lanEnabled && status.lanMode === 'host' && <JoinRow status={status} />}
    </Group>
  );
}

function HostMode({ status, settings, set }: { status: SyncStatus; settings: Settings; set: Setter }) {
  const { t } = useTranslation();
  const [urlIndex, setUrlIndex] = useState(0);
  const url = status.urls[urlIndex] ?? status.urls[0];
  const qr = useQuery({ queryKey: ['sync-qr', url], queryFn: () => sync.qr(url!), enabled: !!url, staleTime: Infinity });
  const copy = (text: string) => void capture.writeText(text).then(() => notify.success(t('sync.copied')), notify.error);

  return (
    <>
      <div className="set-row sync-code">
        <div className="set-row__label">
          <div className="set-row__title">{t('sync.lan.code')}</div>
          <div className="set-row__desc">{t('sync.lan.codeDesc')}</div>
        </div>
        <div className="sync-digits">{formatCode(status.code)}</div>
        <div className="set-row__control">
          <IconButton icon={Copy} onClick={() => copy(status.code)} label={t('sync.copy')} title={t('sync.copy')} />
          <IconButton
            icon={RefreshCw}
            label={t('sync.lan.regenerate')}
            title={t('sync.lan.regenerate')}
            onClick={async () => {
              if (await confirmDialog({ title: t('sync.lan.regenerateAsk'), body: t('sync.lan.regenerateBody') })) {
                sync.regenerateCode().catch(notify.error);
              }
            }}
          />
        </div>
      </div>

      <Row title={t('sync.lan.web')} hint={t('sync.lan.webDesc')}>
        <Switch checked={settings.sync.webEnabled} onChange={(v) => set((d) => void (d.sync.webEnabled = v))} />
      </Row>
      {settings.sync.webEnabled && url && (
        <div className="set-row sync-web">
          {/* 二维码还没画好时先留着它的位置，出来时右边的字和下面的设备不挪 */}
          {!qr.isError && <div className="sync-qr" dangerouslySetInnerHTML={{ __html: qr.data ?? '' }} />}
          <div className="sync-web__info">
            <div className="sync-web__title">{t('sync.lan.scan')}</div>
            <div className="set-row__desc">{t('sync.lan.scanDesc')}</div>
            <div className="sync-url">
              <code className="cn-mono">{url.replace(/#.*$/, '')}</code>
              <IconButton icon={Copy} size="sm" onClick={() => copy(url)} label={t('sync.copy')} title={t('sync.copy')} />
            </div>
            {status.urls.length > 1 && (
              <Select
                align="start"
                value={String(urlIndex)}
                options={status.urls.map((u, i) => ({ value: String(i), label: u.replace(/^http:\/\/|\/#.*$/g, '') }))}
                onChange={(v) => setUrlIndex(Number(v))}
              />
            )}
          </div>
        </div>
      )}

      {status.members.length > 0 && <h3 className="sync-peers">{t('sync.lan.members')}</h3>}
      {status.members.map((p) => (
        <PeerRow key={p.deviceId} peer={p} />
      ))}
    </>
  );
}

function PeerRow({ peer }: { peer: SyncPeer }) {
  const { t } = useTranslation();
  const remove = async () => {
    if (await confirmDialog({ title: t('sync.removeAsk', { name: peer.name }), body: t('sync.removeBody'), danger: true, confirmLabel: t('sync.remove') })) {
      sync.removePeer(peer.deviceId).catch(notify.error);
    }
  };
  const seen = peer.online ? t('sync.online') : peer.lastSeen ? t('sync.lastSeen', { time: relativeTime(peer.lastSeen) }) : t('sync.never');
  return (
    <div className="set-row sync-peer">
      <div className={clsx('sync-peer__icon', peer.online && 'is-online')}>
        <PeerIcon peer={peer} />
      </div>
      <div className="set-row__label">
        <div className="set-row__title">{peer.name}</div>
        <div className="set-row__desc">
          {peer.kind === 'web' ? t('sync.kindWeb') : t('sync.kindDesktop')} · {seen}
          {peer.address ? ` · ${peer.address}` : ''}
        </div>
      </div>
      <div className="set-row__control">
        <Button size="sm" onClick={remove}>
          {t('sync.remove')}
        </Button>
      </div>
    </div>
  );
}

function MemberMode({ status }: { status: SyncStatus }) {
  const { t } = useTranslation();
  const host = status.host;
  const hs = status.hostStatus;
  if (!host) return null;
  const leave = async () => {
    if (await confirmDialog({ title: t('sync.member.leaveAsk', { name: host.name }), body: t('sync.member.leaveBody'), danger: true })) {
      sync.leave().catch(notify.error);
    }
  };
  return (
    <div className="set-row sync-peer">
      <div className={clsx('sync-peer__icon', hs?.online && 'is-online')}>
        <Monitor size={18} strokeWidth={1.75} />
      </div>
      <div className="set-row__label">
        <div className="set-row__title">{t('sync.member.joined', { name: host.name })}</div>
        <div className="set-row__desc">
          {hs?.online ? t('sync.member.online', { address: hs.address ?? '' }) : (hs?.error ?? t('sync.member.connecting'))}
        </div>
      </div>
      <div className="set-row__control">
        <Button size="sm" onClick={leave}>
          {t('sync.member.leave')}
        </Button>
      </div>
    </div>
  );
}

function JoinRow({ status }: { status: SyncStatus }) {
  const { t } = useTranslation();
  const [code, setCode] = useState('');
  const [address, setAddress] = useState('');
  const [manual, setManual] = useState(false);
  const j = status.join;
  const busy = j.phase === 'searching' || j.phase === 'waiting';
  const start = () => void sync.join(code, manual ? address : undefined).catch(notify.error);

  return (
    <div className="set-row sync-join">
      <div className="set-row__label">
        <div className="set-row__title">{t('sync.join.title')}</div>
        <div className="set-row__desc">{t('sync.join.desc')}</div>
      </div>
      <div className="set-row__control">
        {manual && <TextField className="sync-join__addr" value={address} placeholder="192.168.1.8" onChange={(e) => setAddress(e.target.value)} />}
        <TextField
          className="sync-join__code"
          value={code}
          placeholder="0000 0000"
          inputMode="numeric"
          maxLength={9}
          disabled={busy}
          onChange={(e) => setCode(e.target.value.replace(/[^\d ]/g, ''))}
          onKeyDown={(e) => e.key === 'Enter' && !busy && start()}
        />
        {busy ? (
          <Button size="sm" variant="secondary" icon={X} onClick={() => void sync.cancelJoin()}>
            {t('sync.join.cancel')}
          </Button>
        ) : (
          <Button size="sm" variant="primary" disabled={code.replace(/\D/g, '').length !== 8} onClick={start}>
            {t('sync.join.join')}
          </Button>
        )}
        <Button size="sm" onClick={() => setManual((m) => !m)}>
          {manual ? t('sync.join.auto') : t('sync.join.manual')}
        </Button>
      </div>
      {/* 进行到哪一步：单独占一行。核对数字要和另一台电脑上的比，写大 */}
      {j.phase === 'searching' && <div className="sync-join__state">{t('sync.join.searching')}</div>}
      {j.phase === 'waiting' && (
        <div className="sync-join__state sync-join__state--sas">
          <span>{t('sync.join.waiting')}</span>
          <b className="sync-digits">{j.sas}</b>
        </div>
      )}
      {j.phase === 'error' && <div className="sync-join__state set-row__error">{j.error}</div>}
      {j.phase === 'done' && <div className="sync-join__state set-row__ok">{t('sync.join.done', { name: j.hostName ?? '' })}</div>}
    </div>
  );
}

function WebdavGroup({ status, settings, set }: { status: SyncStatus; settings: Settings; set: Setter }) {
  const { t } = useTranslation();
  const sy = settings.sync;
  const [url, setUrl] = useState(sy.webdavUrl);
  const [user, setUser] = useState(sy.webdavUser);
  const [password, setPassword] = useState('');
  const [folder, setFolder] = useState(sy.webdavFolder);
  const [syncPassword, setSyncPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState(!status.webdav.configured);
  const w = status.webdav;
  const devices = useQuery({ queryKey: ['sync-dav-devices'], queryFn: sync.webdavDevices, enabled: w.configured && sy.webdavEnabled, staleTime: 60_000 });

  const connect = async () => {
    setBusy(true);
    try {
      await sync.webdavConnect({ url, user, password, folder, syncPassword });
      setPassword('');
      setSyncPassword('');
      setEditing(false);
      notify.success(t('sync.dav.connected'));
    } catch (e) {
      notify.error(e);
    } finally {
      setBusy(false);
    }
  };
  const disconnect = async () => {
    if (await confirmDialog({ title: t('sync.dav.disconnectAsk'), body: t('sync.dav.disconnectBody'), danger: true })) {
      sync.webdavDisconnect().then(() => setEditing(true), notify.error);
    }
  };

  return (
    <Group id="sync-webdav" title={t('sync.dav.title')} note={t('sync.dav.note')}>
      {!editing && w.configured ? (
        <>
          <Row title={t('sync.dav.enable')} desc={`${sy.webdavUser} · ${sy.webdavUrl}${sy.webdavFolder}`}>
            <Switch checked={sy.webdavEnabled} onChange={(v) => set((d) => void (d.sync.webdavEnabled = v))} />
          </Row>
          {sy.webdavEnabled && (
            <Row
              title={t('sync.dav.status')}
              desc={
                w.error ? (
                  <span className="set-row__error">{w.error}</span>
                ) : w.lastSync ? (
                  t('sync.dav.lastSync', { time: relativeTime(w.lastSync) })
                ) : (
                  t('sync.dav.starting')
                )
              }
            >
              <Button size="sm" icon={RefreshCw} onClick={() => void sync.webdavNow()}>
                {t('sync.dav.now')}
              </Button>
            </Row>
          )}
          <Row title={t('sync.dav.interval')} hint={t('sync.dav.intervalDesc')}>
            <Select
              value={String(sy.webdavInterval)}
              options={[5, 10, 15, 30, 60, 120].map((n) => ({ value: String(n), label: t('sync.dav.seconds', { n }) }))}
              onChange={(v) => set((d) => void (d.sync.webdavInterval = Number(v)))}
            />
          </Row>
          {(devices.data ?? []).map((d) => (
            <div key={d.deviceId} className="set-row sync-peer">
              <div className="sync-peer__icon">
                <PeerIcon peer={{ kind: 'desktop', platform: d.platform }} />
              </div>
              <div className="set-row__label">
                <div className="set-row__title">
                  {d.name}
                  {d.deviceId === status.deviceId && <span className="sync-me">{t('sync.dav.thisDevice')}</span>}
                </div>
                <div className="set-row__desc">{t('sync.lastSeen', { time: relativeTime(d.lastSeen) })}</div>
              </div>
            </div>
          ))}
          <Row title={t('sync.dav.account')}>
            <Button size="sm" variant="secondary" onClick={() => setEditing(true)}>
              {t('sync.dav.edit')}
            </Button>
            <Button size="sm" onClick={disconnect}>
              {t('sync.dav.disconnect')}
            </Button>
          </Row>
        </>
      ) : (
        <>
          <Row title={t('sync.dav.provider')}>
            <Select
              value={presetOf(url)}
              options={PRESETS.map((p) => ({ value: p.value, label: t(`sync.dav.presets.${p.value}`) }))}
              // 选「自定义」就把地址清空让人自己填：留着原来的地址，下拉又会跳回原来那家
              onChange={(v) => setUrl(PRESETS.find((x) => x.value === v)?.url ?? '')}
            />
          </Row>
          {presetOf(url) === '115' && <p className="set-row sync-dav-hint">{t('sync.dav.hint115')}</p>}
          {presetOf(url) === 'jianguoyun' && <p className="set-row sync-dav-hint">{t('sync.dav.hintJianguo')}</p>}
          <Row title={t('sync.dav.url')}>
            <TextField className="sync-input" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://" />
          </Row>
          <Row title={t('sync.dav.user')}>
            <TextField className="sync-input" value={user} onChange={(e) => setUser(e.target.value)} />
          </Row>
          <Row title={t('sync.dav.password')} desc={w.configured ? t('sync.dav.passwordKeep') : undefined}>
            <TextField className="sync-input" type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </Row>
          <Row title={t('sync.dav.folder')}>
            <TextField className="sync-input" value={folder} onChange={(e) => setFolder(e.target.value)} />
          </Row>
          <Row title={t('sync.dav.syncPassword')} desc={t('sync.dav.syncPasswordDesc')}>
            <TextField className="sync-input" type="password" value={syncPassword} onChange={(e) => setSyncPassword(e.target.value)} />
          </Row>
          <Row title="">
            {w.configured && (
              <Button size="sm" variant="ghost" onClick={() => setEditing(false)}>
                {t('sync.join.cancel')}
              </Button>
            )}
            <Button size="sm" variant="primary" loading={busy} disabled={!url || !user || syncPassword.length < 6} onClick={connect}>
              {t('sync.dav.connect')}
            </Button>
          </Row>
        </>
      )}
    </Group>
  );
}

function OptionsGroup({ settings, set }: { settings: Settings; set: Setter }) {
  const { t } = useTranslation();
  const sy = settings.sync;
  return (
    <Group id="sync-options" title={t('sync.options.title')} note={t('sync.options.note')}>
      <Row title={t('sync.options.autoWrite')} hint={t('sync.options.autoWriteDesc')}>
        <Switch checked={sy.autoWrite} onChange={(v) => set((d) => void (d.sync.autoWrite = v))} />
      </Row>
      <Row title={t('sync.options.images')} hint={t('sync.options.imagesDesc')}>
        <Switch checked={sy.sendImages} onChange={(v) => set((d) => void (d.sync.sendImages = v))} />
      </Row>
      {sy.sendImages && (
        <Row title={t('sync.options.maxImage')}>
          <Select
            value={String(sy.maxImageMb)}
            options={[2, 5, 10, 20, 50].map((n) => ({ value: String(n), label: `${n} MB` }))}
            onChange={(v) => set((d) => void (d.sync.maxImageMb = Number(v)))}
          />
        </Row>
      )}
    </Group>
  );
}
