// 设置里 AI 服务列表的规则：一行写什么状态、哪个是默认、删掉之后要跟着清什么。不碰界面，单独写了测试。

import { AppError } from '@/lib/ipc';
import type { AiProvider, AiSettings, AntigravityStatus, Settings } from '@/lib/types';

import { aiHost, isLocalAiUrl } from './aiUrl';

/** 一行右边那句话（文案在 settings.ai.state.*）。`todo`：还差一步没配好，用主色提醒去处理 */
export interface AiState {
  key: 'off' | 'agyChecking' | 'agyOffline' | 'agyFailed' | 'agyMissing' | 'agySignedOut' | 'agyReady' | 'noUrl' | 'noKey' | 'noModel' | 'ready' | 'unknown';
  todo: boolean;
}

/**
 * `hasKey` 还没查回来时是 undefined：先不下结论，免得一打开闪一下「还没填密钥」。
 * `agyError`：Antigravity 的状态没查成。离线模式下就查不了，不能一直写着「正在检查」
 */
export function aiState(p: AiProvider, hasKey: boolean | undefined, agy?: AntigravityStatus | null, agyError?: unknown): AiState {
  const is = (key: AiState['key'], todo = false): AiState => ({ key, todo });
  if (!p.enabled) return is('off');
  if (p.kind === 'antigravity') {
    if (!agy) return is(isOffline(agyError) ? 'agyOffline' : agyError ? 'agyFailed' : 'agyChecking');
    if (!agy.installed) return is('agyMissing', true);
    if (!agy.loggedIn) return is('agySignedOut', true);
    return p.models.length ? is('agyReady') : is('noModel', true);
  }
  if (!p.baseUrl.trim()) return is('noUrl', true);
  if (!hasKey && !isLocalAiUrl(p.baseUrl)) return hasKey === undefined ? is('unknown') : is('noKey', true);
  return p.models.length ? is('ready') : is('noModel', true);
}

export const isOffline = (err: unknown) => err instanceof AppError && err.code === 'offline';

/** 没有单独指定模型时用的是哪个。和后端 ai::resolve 同一条规则：默认模型还在就是它，不然是第一个开着、有模型的 */
export function defaultTarget(ai: Pick<AiSettings, 'providers' | 'defaultModel'>): { provider: AiProvider; model: string } | null {
  const usable = ai.providers.filter((p) => p.enabled);
  // 模型名里可能带斜杠（OpenRouter 的 `厂商/模型`），只从第一个斜杠分
  const at = ai.defaultModel.indexOf('/');
  const provider = at > 0 ? usable.find((p) => p.id === ai.defaultModel.slice(0, at)) : undefined;
  const model = ai.defaultModel.slice(at + 1);
  if (provider?.models.includes(model)) return { provider, model };
  const first = usable.find((p) => p.models.length > 0);
  return first ? { provider: first, model: first.models[0]! } : null;
}

/**
 * 删了服务、去掉了模型之后，把还指着它们的几处设置清空（空 = 跟着默认走）：默认模型、看图识别用的、智能推荐用的。
 * 停用不清：重新打开还是原来选的那个。
 */
export function clearGoneModels(d: Settings, id: string): void {
  const left = d.ai.providers.find((p) => p.id === id)?.models ?? [];
  const gone = (spec: string) => spec.startsWith(`${id}/`) && !left.includes(spec.slice(id.length + 1));
  if (gone(d.ai.defaultModel)) d.ai.defaultModel = '';
  if (gone(d.ai.visionModel)) d.ai.visionModel = '';
  if (gone(d.clipboard.smartModel)) d.clipboard.smartModel = '';
}

/** 同一个预设加第二次：「OpenAI」「OpenAI 2」「OpenAI 3」 */
export function uniqueName(name: string, taken: string[]): string {
  if (!taken.includes(name)) return name;
  for (let n = 2; ; n++) if (!taken.includes(`${name} ${n}`)) return `${name} ${n}`;
}

/** 名字还是「自定义服务」（带不带序号都算）：填完地址可以替用户换成域名 */
export const isStockName = (name: string, stock: string): boolean =>
  name === stock || (name.startsWith(`${stock} `) && /^\d+$/.test(name.slice(stock.length + 1)));

/** 自定义服务的名字：地址里的域名，去掉没有信息的 api. / www.；本机的带上端口，不然几个都叫 localhost */
export function nameFromUrl(url: string): string {
  const host = aiHost(url).replace(/^(api|www)\./, '');
  if (!host || !isLocalAiUrl(url)) return host;
  const port = /:(\d+)(\/|$)/.exec(url.replace(/^[a-z]+:\/\//i, ''))?.[1];
  return port ? `${host}:${port}` : host;
}

/**
 * 刚加进来、什么都没填就关掉了：悄悄拿掉，不留一个空的。`start` 是刚加时的样子，改过名字、换过格式都算填过。
 * Antigravity 不填也能用，不算
 */
export const isUntouched = (p: AiProvider, start: AiProvider, hasKey: boolean): boolean =>
  p.kind !== 'antigravity' && !hasKey && p.models.length === 0 && p.baseUrl === start.baseUrl && p.name === start.name && p.kind === start.kind;

/** 下拉里一个模型怎么写。Antigravity 的 default 是「跟它里面选的一样」，没有名字，只写服务（和 AI 窗口的模型胶囊一致） */
export const modelLabel = (p: Pick<AiProvider, 'name' | 'kind'>, model: string): string =>
  p.kind === 'antigravity' && model === 'default' ? p.name : `${p.name} · ${model}`;
