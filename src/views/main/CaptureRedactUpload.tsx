// 设置 → 截图 下面的两小节：自动打码识别哪几类、截图上传（通用的自定义 HTTP 图床）。
//
// 上传令牌只往后端送，存进加密的密钥表（不进 settings.json）；页面上读不回明文，只显示打码后的样子。
// 请求头 / 表单里写 {token} 引用它。上传只在用户点了按钮时发生（截图工具条、截图库右键、编辑窗口、这里的测试）。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Plus, Trash2, UploadCloud } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { upload } from '@/lib/ipc';
import { useSettingsStore } from '@/lib/settings';
import type { Settings, UploadKeyValue, UploadSettings } from '@/lib/types';
import { Button, IconButton, Select, Switch, TextField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { findSensitive, REDACT_KINDS, redactKindsOf } from '@/views/annotate/redact';

import { Group, Row } from './settingsParts';

type SetFn = (mutate: (d: Settings) => void) => void;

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
        // 键值改了才存（失焦时），key 带上内容：套用预设后输入框跟着换
        <div key={`${i}-${kv.key}-${kv.value}`} style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
          <TextField
            defaultValue={kv.key}
            placeholder={keyHolder}
            style={{ width: 180 }}
            onBlur={(e) => e.target.value.trim() !== kv.key && edit(i, { key: e.target.value.trim() })}
          />
          <TextField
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

export function CaptureRedactUpload({ settings, set }: { settings: Settings; set: SetFn }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const c = settings.capture;
  const kinds = redactKindsOf(c.redactKinds);
  const u: UploadSettings = { ...DEFAULT_UPLOAD, ...c.upload };
  const setUpload = (patch: Partial<UploadSettings>) => set((d) => void (d.capture.upload = { ...DEFAULT_UPLOAD, ...d.capture.upload, ...patch }));
  const preset = presetOf(u);
  const warn = endpointWarning(u.endpoint);
  // 请求头 / 表单里直接写了令牌（而不是 {token}）：会明文进 settings.json，提醒一下
  const leaked = [...u.headers, ...u.form].some(
    (kv) => !kv.value.includes('{token}') && (findSensitive(kv.value, ['secret']).length > 0 || /^(bearer|token)\s+\S{12,}/i.test(kv.value.trim())),
  );
  const [token, setToken] = useState('');
  const [testing, setTesting] = useState(false);
  const tokenStatus = useQuery({ queryKey: ['upload-token'], queryFn: upload.tokenStatus });
  const refreshToken = () => void qc.invalidateQueries({ queryKey: ['upload-token'] });

  const saveToken = async () => {
    const value = token.trim();
    if (!value) return;
    await upload.setToken(value).then(() => setToken(''), notify.error);
    refreshToken();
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
      const link = await upload.test();
      notify.success(t('settings.upload.testOk', { url: link }));
    } catch (err) {
      notify.error(err);
    } finally {
      setTesting(false);
    }
  };

  return (
    <>
      <Group id="capture-redact" title={t('settings.redact.title')} note={t('settings.redact.note')}>
        {REDACT_KINDS.map((k) => (
          <Row key={k} title={t(`settings.redact.kind.${k}`)} desc={t(`settings.redact.example.${k}`)}>
            <Switch
              checked={kinds.includes(k)}
              onChange={(on) => set((d) => void (d.capture.redactKinds = REDACT_KINDS.filter((x) => (x === k ? on : kinds.includes(x)))))}
            />
          </Row>
        ))}
      </Group>

      <Group id="capture-upload" title={t('settings.upload.title')} note={t('settings.upload.note')}>
        <Row title={t('settings.upload.preset')} desc={t('settings.upload.presetDesc')}>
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
        </Row>
        <Row
          title={t('settings.upload.endpoint')}
          desc={
            warn ? (
              <span className={warn === 'http' ? undefined : 'set-row__error'}>{t(`settings.upload.warn.${warn}`)}</span>
            ) : (
              t('settings.upload.endpointDesc')
            )
          }
        >
          <TextField
            key={u.endpoint}
            type="url"
            placeholder={preset === 'custom' ? 'https://' : PRESETS[preset].endpoint}
            defaultValue={u.endpoint}
            style={{ width: 300 }}
            onBlur={(e) => e.target.value.trim() !== u.endpoint && setUpload({ endpoint: e.target.value.trim() })}
          />
        </Row>
        <Row title={t('settings.upload.token')} desc={tokenStatus.data ? t('settings.upload.tokenSaved', { masked: tokenStatus.data }) : t('settings.upload.tokenDesc')}>
          <>
            <TextField
              type="password"
              value={token}
              placeholder={tokenStatus.data ? t('settings.upload.tokenReplace') : t('settings.upload.tokenPlaceholder')}
              style={{ width: 200 }}
              onChange={(e) => setToken(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && void saveToken()}
            />
            <Button size="sm" disabled={!token.trim()} onClick={() => void saveToken()}>
              {t('settings.upload.tokenSave')}
            </Button>
            {tokenStatus.data && (
              <Button size="sm" variant="ghost" onClick={() => void clearToken()}>
                {t('settings.upload.tokenClear')}
              </Button>
            )}
          </>
        </Row>
        <Row title={t('settings.upload.fileField')} desc={t('settings.upload.fileFieldDesc')}>
          <TextField
            key={u.fileField}
            defaultValue={u.fileField}
            placeholder="file"
            style={{ width: 160 }}
            onBlur={(e) => e.target.value.trim() !== u.fileField && setUpload({ fileField: e.target.value.trim() || 'file' })}
          />
        </Row>
        <Row title={t('settings.upload.urlPath')} desc={t('settings.upload.urlPathDesc')}>
          <TextField
            key={u.urlPath}
            defaultValue={u.urlPath}
            placeholder="data.url"
            style={{ width: 200 }}
            onBlur={(e) => e.target.value.trim() !== u.urlPath && setUpload({ urlPath: e.target.value.trim() })}
          />
        </Row>
        <div className="set-row set-row--stack">
          <div className="set-row__label">
            <div className="set-row__title">{t('settings.upload.headers')}</div>
            <div className="set-row__desc">{t('settings.upload.headersDesc')}</div>
          </div>
          <PairList value={u.headers} onChange={(headers) => setUpload({ headers })} keyHolder="Authorization" valueHolder="Bearer {token}" />
          {leaked && <div className="set-row__error">{t('settings.upload.leakWarn')}</div>}
        </div>
        <div className="set-row set-row--stack">
          <div className="set-row__label">
            <div className="set-row__title">{t('settings.upload.form')}</div>
            <div className="set-row__desc">{t('settings.upload.formDesc')}</div>
          </div>
          <PairList value={u.form} onChange={(form) => setUpload({ form })} keyHolder="album_id" valueHolder="1" />
        </div>
        <Row title={t('settings.upload.test')} desc={t('settings.upload.testDesc')}>
          <Button size="sm" icon={UploadCloud} loading={testing} disabled={!u.endpoint.trim() || warn === 'invalid' || warn === 'httpBlocked'} onClick={() => void test()}>
            {t('settings.upload.testButton')}
          </Button>
        </Row>
      </Group>
    </>
  );
}
