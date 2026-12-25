// 常见 AI 服务商的预设：只是帮用户填好名称、格式和接口地址，密钥还是自己填。

import { isChineseUi } from '@/i18n';
import type { AiProvider } from '@/lib/types';

import { aiHost, isLocalAiUrl } from './aiUrl';

/** 认得出来的服务，配各自的标志（见 ProviderLogo.tsx 的 AiLogo） */
export type AiBrand = 'openai' | 'anthropic' | 'deepseek' | 'qwen' | 'kimi' | 'glm' | 'siliconflow' | 'openrouter' | 'antigravity' | 'ollama';

export interface AiPreset {
  brand: AiBrand;
  name: string;
  en?: string;
  kind: AiProvider['kind'];
  baseUrl: string;
}

export const AI_PRESETS: AiPreset[] = [
  { brand: 'openai', name: 'OpenAI', kind: 'openai', baseUrl: 'https://api.openai.com/v1' },
  { brand: 'anthropic', name: 'Anthropic', kind: 'anthropic', baseUrl: 'https://api.anthropic.com' },
  { brand: 'deepseek', name: 'DeepSeek', kind: 'openai', baseUrl: 'https://api.deepseek.com/v1' },
  { brand: 'qwen', name: '通义千问', en: 'Qwen (Tongyi)', kind: 'openai', baseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1' },
  { brand: 'kimi', name: 'Kimi', kind: 'openai', baseUrl: 'https://api.moonshot.cn/v1' },
  { brand: 'glm', name: '智谱 GLM', en: 'Zhipu GLM', kind: 'openai', baseUrl: 'https://open.bigmodel.cn/api/paas/v4' },
  { brand: 'siliconflow', name: '硅基流动', en: 'SiliconFlow', kind: 'openai', baseUrl: 'https://api.siliconflow.cn/v1' },
  { brand: 'openrouter', name: 'OpenRouter', kind: 'openai', baseUrl: 'https://openrouter.ai/api/v1' },
  // 本机的 Antigravity CLI：不走 HTTP，地址和密钥都不用填
  { brand: 'antigravity', name: 'Antigravity', kind: 'antigravity', baseUrl: '' },
  { brand: 'ollama', name: 'Ollama', kind: 'openai', baseUrl: 'http://localhost:11434/v1' },
];

/** 预设在当前界面语言下叫什么 */
export const presetName = (p: AiPreset) => (!isChineseUi() && p.en ? p.en : p.name);

/** 各家接口的域名（国内国外两套的都写上） */
const HOSTS: [AiBrand, string[]][] = [
  ['openai', ['openai.com']],
  ['anthropic', ['anthropic.com']],
  ['deepseek', ['deepseek.com']],
  ['qwen', ['aliyuncs.com']],
  ['kimi', ['moonshot.cn', 'moonshot.ai', 'kimi.com']],
  ['glm', ['bigmodel.cn', 'z.ai']],
  ['siliconflow', ['siliconflow.cn', 'siliconflow.com']],
  ['openrouter', ['openrouter.ai']],
];

/** 这是哪一家：看地址，不看名字。名字随便改，中转站也常起名叫 OpenAI；认不出来是 null，用名字的首字当标志 */
export function brandOf(p: Pick<AiProvider, 'kind' | 'baseUrl'>): AiBrand | null {
  if (p.kind === 'antigravity') return 'antigravity';
  if (isLocalAiUrl(p.baseUrl)) return /:11434(\/|$)/.test(p.baseUrl) ? 'ollama' : null;
  const host = aiHost(p.baseUrl);
  return HOSTS.find(([, tails]) => tails.some((tail) => host === tail || host.endsWith(`.${tail}`)))?.[0] ?? null;
}
