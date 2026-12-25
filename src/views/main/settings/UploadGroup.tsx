// 设置 → 截图 → 上传（通用的自定义 HTTP 图床）。页面上只有一行，要填的东西都在弹窗里：不用图床的人占多数，摊开来有七八行。
//
// 上传令牌只往后端送，存进加密的密钥表（不进 settings.json）；页面上读不回明文，只显示打码后的样子。
// 请求头 / 表单里写 {token} 引用它。上传只在用户点了按钮时发生（截图工具条、截图库右键、编辑窗口、这里的测试）。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Plus, Trash2, UploadCloud } from 'lucide-react';
import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { upload } from '@/lib/ipc';
import { useSettingsStore } from '@/lib/settings';
import type { Settings, UploadKeyValue, UploadSettings } from '@/lib/types';
import { Button, IconButton, Select, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { findSensitive } from '@/views/annotate/redact';

import { Field } from '../serviceParts';
import { Block, Group, Row, SettingsDialog, type SetSettings, type SettingsPageProps } from '../settingsParts';

/** 常见图床的预设：只填好字段名、请求头和链接在返回里的位置；地址、令牌还是用户自己填 */
const PRESETS = {
  lsky: {
    endpoint: 'https://img.example.com/api/v1/upload',
    fileField: 'file',
    headers: [
      { key: 'Authorization', value: 'Bearer {token}' },
      { key: 'Accept', value: 'application/json' },
    ],
    form: [],
    urlPath: 'data.links.url',
  },
  smms: {
    endpoint: 'https://sm.ms/api/v2/upload',
    fileField: 'smfile',
    headers: [{ key: 'Authorization', value: '{token}' }],
    form: [],
    urlPath: 'data.url',
  },
  chevereto: {
    endpoint: 'https://img.example.com/api/1/upload',
    fileField: 'source',
    headers: [{ key: 'X-API-Key', value: '{token}' }],
    form: [],
    urlPath: 'image.url',
  },
} satisfies Record<string, UploadSettings>;
type Preset = keyof typeof PRESETS | 'custom';

const DEFAULT_UPLOAD: UploadSettings = { endpoint: '', fileField: 'file', form: [], headers: [], urlPath: 'data.url' };

const samePairs = (a: UploadKeyValue[], b: UploadKeyValue[]) => a.length === b.length && a.every((x, i) => x.key === b[i]!.key && x.value === b[i]!.value);

/** 现在的字段对得上哪个预设（对不上就是自定义） */
function presetOf(u: UploadSettings): Preset {
  for (const [id, p] of Object.entries(PRESETS)) {
    if (u.fileField === p.fileField && u.urlPath === p.urlPath && samePairs(u.headers, p.headers)) return id as Preset;
  }
  return 'custom';
}

/** 地址的提醒：http:// 只给本机 / 局域网（和后端 upload::check_endpoint 一样的规则），别的协议不行 */
function endpointWarning(endpoint: string): 'http' | 'httpBlocked' | 'invalid' | null {
  const v = endpoint.trim();
  if (!v) return null;
  let url: URL;
  try {
    url = new URL(v);
  } catch {
    return 'invalid';
  }
  if (url.protocol === 'https:') return null;
  if (url.protocol !== 'http:') return 'invalid';
  const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, '');
  const local =
    host === 'localhost' ||
    ['.localhost', '.local', '.lan', '.home.arpa', '.internal'].some((s) => host.endsWith(s)) ||
    /^(127\.|10\.|192\.168\.|169\.254\.)/.test(host) ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(host) ||
    host === '::1' ||
    /^f[cd][0-9a-f]{2}:/.test(host) ||
    /^fe[89ab][0-9a-f]:/.test(host);
  return local ? 'http' : 'httpBlocked';
}

/** 一组键值对（请求头 / 表单字段）：每行两个输入框和删除，最下面"添加" */
function PairList({ value, onChange, keyHolder, valueHolder }: { value: UploadKeyValue[]; onChange: (v: UploadKeyValue[]) => void; keyHolder: string; valueHolder: string }) {
  const { t } = useTranslation();
  const edit = (i: number, patch: Partial<UploadKeyValue>) => onChange(value.map((x, j) => (j === i ? { ...x, ...patch } : x)));
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
      {value.map((kv, i) => (
        // 键值改了才存（失焦时），key 带上内容：套用预设后输入框跟着换。
        // 两格各带各的：放在整行上的话，填完左边点右边，左边一存整行就重建，右边刚点进去的光标没了，接着打的字全丢
        <div key={i} style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
          <TextField
            key={`name:${kv.key}`}
            defaultValue={kv.key}
            placeholder={keyHolder}
            style={{ width: 160, flex: 'none' }}
            onBlur={(e) => e.target.value.trim() !== kv.key && edit(i, { key: e.target.value.trim() })}
          />
          <TextField
            key={`value:${kv.value}`}
            className="set-pair__value"
            defaultValue={kv.value}
            placeholder={valueHolder}
            style={{ flex: 1, minWidth: 0 }}
            onBlur={(e) => e.target.value !== kv.value && edit(i, { value: e.target.value })}
          />
          <IconButton icon={Trash2} label={t('common.delete')} size="sm" onClick={() => onChange(value.filter((_, j) => j !== i))} />
        </div>
      ))}
      <div>
        <Button size="sm" variant="ghost" icon={Plus} onClick={() => onChange([...value, { key: '', value: '' }])}>
          {t('settings.upload.addPair')}
        </Button>
      </div>
    </div>
  );
}

/** 一行就能看出设没设：地址里的域名，没填就写「没设置」 */
function hostOf(endpoint: string): string | null {
  try {
    return new URL(endpoint.trim()).host || null;
  } catch {
    return endpoint.trim() || null;
  }
}

export function UploadGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const host = hostOf(settings.capture.upload?.endpoint ?? '');
  // 弹窗里的那几项从这一行搜得到
  const inside = ['preset', 'endpoint', 'token', 'fileField', 'urlPath', 'headers', 'form', 'test'].map((k) => t(`settings.upload.${k}`)).join(' ');
  return (
    <Group id="capture-upload" title={t('settings.upload.title')}>
      <Row title={t('settings.page.imageHost')} desc={host ?? t('settings.page.notSet')} hint={t('settings.upload.note')} search={inside}>
        <Button size="sm" onClick={() => setOpen(true)}>
          {t('settings.page.setup')}
        </Button>
      </Row>
      <UploadDialog settings={settings} set={set} open={open} onClose={() => setOpen(false)} />
    </Group>
  );
}

function UploadDialog({ settings, set, open, onClose }: { settings: Settings; set: SetSettings; open: boolean; onClose: () => void }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const u: UploadSettings = { ...DEFAULT_UPLOAD, ...settings.capture.upload };
  const setUpload = (patch: Partial<UploadSettings>) => set((d) => void (d.capture.upload = { ...DEFAULT_UPLOAD, ...d.capture.upload, ...patch }));
  const preset = presetOf(u);
  const warn = endpointWarning(u.endpoint);
  // 请求头 / 表单里直接写了令牌（而不是 {token}）：会明文进 settings.json，提醒一下
  const leaked = [...u.headers, ...u.form].some(
    (kv) => !kv.value.includes('{token}') && (findSensitive(kv.value, ['secret']).length > 0 || /^(bearer|token)\s+\S{12,}/i.test(kv.value.trim())),
  );
  const [token, setToken] = useState('');
  const [testing, setTesting] = useState(false);
  // 查令牌要读系统的钥匙串：打开弹窗才查
  const tokenStatus = useQuery({ queryKey: ['upload-token'], queryFn: upload.tokenStatus, enabled: open });
  const refreshToken = () => void qc.invalidateQueries({ queryKey: ['upload-token'] });

  // 点「保存」时输入框先失焦、再点到按钮，两处都会来存：前一次没存完就不再来一遍（不然钥匙串会问两次）
  const saving = useRef<Promise<void> | null>(null);
  const saveToken = () => {
    const value = token.trim();
    if (!value || saving.current) return;
    saving.current = upload
      .setToken(value)
      // 存不进去（钥匙串没给授权）时留着已经输入的，不用重新粘一遍
      .then(() => setToken(''), notify.error)
      .finally(() => {
        saving.current = null;
        refreshToken();
      });
  };
  const clearToken = async () => {
    await upload.setToken(null).catch(notify.error);
    refreshToken();
  };
  const test = async () => {
    setTesting(true);
    try {
      // 刚改完的输入框是失焦时才存的：排在还没存完的改动后面，确保后端用的是界面上这一份
      await useSettingsStore.getState().update(() => undefined);
      // 令牌也是移开就存：粘完直接点测试时它还在加密，等存完再发，不然用的是旧令牌
      await saving.current;
      const link = await upload.test();
      notify.success(t('settings.upload.testOk', { url: link }));
    } catch (err) {
      notify.error(err);
    } finally {
      setTesting(false);
    }
  };

  return (
    <SettingsDialog
      open={open}
      onClose={onClose}
      title={t('settings.page.imageHost')}
      footer={
        <Button icon={UploadCloud} loading={testing} title={t('settings.upload.testDesc')} disabled={!u.endpoint.trim() || warn === 'invalid' || warn === 'httpBlocked'} onClick={() => void test()}>
          {t('settings.upload.testButton')}
        </Button>
      }
    >
      <Field label={t('settings.upload.preset')} hint={t('settings.upload.presetDesc')}>
        <Select
          value={preset}
          width={170}
          options={(['custom', 'lsky', 'smms', 'chevereto'] as Preset[]).map((p) => ({ value: p, label: t(`settings.upload.presets.${p}`) }))}
          onChange={(p) => {
            if (p === 'custom') return;
            const { endpoint: _example, ...fields } = PRESETS[p];
            setUpload({ ...fields, headers: fields.headers.map((x) => ({ ...x })), form: [] });
          }}
        />
      </Field>
      <Field
        label={t('settings.upload.endpoint')}
        note={warn === 'http' ? t('settings.upload.warn.http') : undefined}
        error={warn && warn !== 'http' ? t(`settings.upload.warn.${warn}`) : undefined}
        hint={t('settings.upload.endpointDesc')}
      >
        <TextField
          key={u.endpoint}
          type="url"
          placeholder={preset === 'custom' ? 'https://' : PRESETS[preset].endpoint}
          defaultValue={u.endpoint}
          onBlur={(e) => e.target.value.trim() !== u.endpoint && setUpload({ endpoint: e.target.value.trim() })}
        />
      </Field>
      <Field label={t('settings.upload.token')} note={tokenStatus.data ? t('settings.upload.tokenSaved', { masked: tokenStatus.data }) : undefined} hint={t('settings.upload.tokenDesc')}>
        <TextField
          type="password"
          value={token}
          placeholder={tokenStatus.data ? t('settings.upload.tokenReplace') : t('settings.upload.tokenPlaceholder')}
          onChange={(e) => setToken(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && saveToken()}
          // 和别的格子一样，移开就存：关弹窗时没点「保存」也不会丢
          onBlur={saveToken}
        />
        {token.trim() ? (
          <Button size="sm" onClick={saveToken}>
            {t('settings.upload.tokenSave')}
          </Button>
        ) : (
          tokenStatus.data && (
            <Button size="sm" onClick={() => void clearToken()}>
              {t('settings.upload.tokenClear')}
            </Button>
          )
        )}
      </Field>
      <Field label={t('settings.upload.fileField')} hint={t('settings.upload.fileFieldDesc')}>
        <TextField
          key={u.fileField}
          defaultValue={u.fileField}
          placeholder="file"
          onBlur={(e) => e.target.value.trim() !== u.fileField && setUpload({ fileField: e.target.value.trim() || 'file' })}
        />
      </Field>
      <Field label={t('settings.upload.urlPath')} hint={t('settings.upload.urlPathDesc')}>
        <TextField
          key={u.urlPath}
          defaultValue={u.urlPath}
          placeholder="data.url"
          onBlur={(e) => e.target.value.trim() !== u.urlPath && setUpload({ urlPath: e.target.value.trim() })}
        />
      </Field>
      <Block title={t('settings.upload.headers')} hint={t('settings.upload.headersDesc')}>
        <PairList value={u.headers} onChange={(headers) => setUpload({ headers })} keyHolder="Authorization" valueHolder="Bearer {token}" />
        {leaked && <div className="set-row__error">{t('settings.upload.leakWarn')}</div>}
      </Block>
      <Block title={t('settings.upload.form')} hint={t('settings.upload.formDesc')}>
        <PairList value={u.form} onChange={(form) => setUpload({ form })} keyHolder="album_id" valueHolder="1" />
      </Block>
    </SettingsDialog>
  );
}
