// 内置翻译源使用本地打包的官网图标，来源见 assets/providers/README.md。自定义地址不请求站点图标。

import { Sparkles } from 'lucide-react';
import type { CSSProperties } from 'react';

import type { AiBrand } from '@/views/main/aiPresets';

/** 圆角小方块（行内样式：主窗口和翻译面板都用，不依赖哪个页面的样式表） */
const tile = (size: number, extra?: CSSProperties): CSSProperties => ({
  flex: 'none',
  display: 'inline-grid',
  placeItems: 'center',
  width: size,
  height: size,
  overflow: 'hidden',
  borderRadius: '27%',
  color: '#fff',
  fontWeight: 700,
  lineHeight: 1,
  boxShadow: 'inset 0 0 0 0.5px rgba(0, 0, 0, 0.12)',
  ...extra,
});

const PROVIDER_ICONS: Record<string, string> = {
  bing: new URL('../../assets/providers/bing.svg', import.meta.url).href,
  transmart: new URL('../../assets/providers/tencent-translate.png', import.meta.url).href,
  youdao: new URL('../../assets/providers/youdao.png', import.meta.url).href,
  google: new URL('../../assets/providers/google.ico', import.meta.url).href,
  baidu: new URL('../../assets/providers/baidu.ico', import.meta.url).href,
  deepl: new URL('../../assets/providers/deepl.svg', import.meta.url).href,
  caiyun: new URL('../../assets/providers/caiyun.png', import.meta.url).href,
  niutrans: new URL('../../assets/providers/niutrans.svg', import.meta.url).href,
  azure: new URL('../../assets/providers/azure.ico', import.meta.url).href,
  tencentcloud: new URL('../../assets/providers/tencentcloud.svg', import.meta.url).href,
  volcengine: new URL('../../assets/providers/volcengine.png', import.meta.url).href,
};

/** 用户自己加的没有专门的颜色：按 id 从这几种里固定挑一种，改名字颜色不变，加了好几个也分得开 */
const TINTS = [
  'linear-gradient(160deg, #7d8aa0, #56627a)',
  'linear-gradient(160deg, #35a99c, #14786e)',
  'linear-gradient(160deg, #d18a3d, #a8611a)',
  'linear-gradient(160deg, #d1648b, #a63c65)',
  'linear-gradient(160deg, #7f9a4a, #566e25)',
  'linear-gradient(160deg, #8f78c9, #6650a4)',
];
const tint = (id: string) => TINTS[[...id].reduce((sum, c) => (sum * 31 + c.codePointAt(0)!) >>> 0, 7) % TINTS.length]!;

/** 名字的第一个字，英文大写 */
const initial = (name: string) => [...name.trim()][0]?.toUpperCase() ?? '?';

/** AI 服务的标志：字母加各家的主色。首字母撞在一起的（OpenAI、OpenRouter、Ollama）写两个字母 */
const AI_BADGES: Record<AiBrand, { bg: string; text: string; ink?: string }> = {
  openai: { bg: 'linear-gradient(160deg, #40444c, #17191d)', text: 'O' },
  anthropic: { bg: 'linear-gradient(160deg, #e0906f, #c4623f)', text: 'A' },
  deepseek: { bg: 'linear-gradient(160deg, #7590ff, #4060f2)', text: 'D' },
  qwen: { bg: 'linear-gradient(160deg, #8f86f8, #5c50e0)', text: 'Q' },
  kimi: { bg: 'linear-gradient(160deg, #4b5470, #20263a)', text: 'K' },
  glm: { bg: 'linear-gradient(160deg, #46a6f7, #1b6fe0)', text: 'Z' },
  siliconflow: { bg: 'linear-gradient(160deg, #b069f5, #7d2ad1)', text: 'Si' },
  openrouter: { bg: 'linear-gradient(160deg, #8e98ab, #5d677b)', text: 'Or' },
  antigravity: { bg: 'linear-gradient(160deg, #3cc2b4, #2b78dc)', text: 'Ag' },
  ollama: { bg: 'linear-gradient(160deg, #ffffff, #eceef1)', text: 'Ol', ink: '#1c1e22' },
};

/** `brand` 认不出来（自定义的服务、中转站）时用名字的第一个字 */
export function AiLogo({ brand, id, name, size = 26 }: { brand: AiBrand | null; id: string; name: string; size?: number }) {
  const badge = brand ? AI_BADGES[brand] : { bg: tint(id), text: initial(name) };
  const text = badge.text;
  const scale = text.length > 1 ? 0.48 : text.charCodeAt(0) > 0x2e80 ? 0.54 : 0.58;
  return (
    <span
      aria-hidden
      style={tile(size, {
        background: badge.bg,
        fontSize: Math.round(size * scale),
        letterSpacing: text.length > 1 ? '-0.03em' : undefined,
        ...('ink' in badge && badge.ink ? { color: badge.ink } : {}),
      })}
    >
      {text}
    </span>
  );
}

/** `name`：用户自己添加的翻译没有专门的标志，用名字的第一个字 */
export function ProviderLogo({ id, size = 16, name }: { id: string; size?: number; name?: string }) {
  const icon = PROVIDER_ICONS[id];
  if (icon) {
    return (
      <img
        src={icon}
        alt=""
        width={size}
        height={size}
        draggable={false}
        style={{ flex: 'none', display: 'block', objectFit: 'contain', borderRadius: '18%' }}
      />
    );
  }
  if (id === 'openai') {
    return (
      <span style={tile(size, { background: 'linear-gradient(135deg, #8b5cf6, #ec4899)' })}>
        <Sparkles size={size * 0.68} strokeWidth={2.2} color="#fff" />
      </span>
    );
  }
  const text = initial(name?.trim() || id);
  // 汉字比字母占得满，小一号
  const wide = text.charCodeAt(0) > 0x2e80;
  return (
    <span style={tile(size, { background: tint(id), fontSize: Math.round(size * (wide ? 0.6 : 0.72)) })}>
      {text}
    </span>
  );
}
