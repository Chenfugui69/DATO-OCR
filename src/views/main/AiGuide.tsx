// AI 设置里的新手教程：没用过 AI 接口的人不知道"模型""token""密钥"是什么，也不知道去哪弄。
// 这里只讲怎么做（去智谱开放平台注册、拿密钥、回来填上），每一步带能直接点开的网页链接，操作让用户自己来。
// 平时不占页面：点「服务」右边的「教程」、或者还没有服务时的「免费开通教程」打开。

import { ExternalLink, Plus } from 'lucide-react';
import { Fragment, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { system } from '@/lib/ipc';
import { notify } from '@/ui/overlays';

import { AI_PRESETS } from './aiPresets';
import { SettingsDialog } from './settingsParts';

/** 注册 / 登录，登录完直接到 API Keys 页面 */
const REGISTER_URL = 'https://bigmodel.cn/login?redirect=%2Fapikey%2Fplatform';
const API_KEYS_URL = 'https://bigmodel.cn/apikey/platform';
const PRICING_URL = 'https://bigmodel.cn/pricing';
const DOCS_URL = 'https://docs.bigmodel.cn/cn/guide/start/quick-start';

/** 文案里的 [名字] 换成对应的元素（模型名、接口地址做成能选中复制的小代码块） */
const fill = (text: string, parts: Record<string, ReactNode>) =>
  text.split(/\[(\w+)\]/).map((seg, i) => (i % 2 ? <Fragment key={i}>{parts[seg] ?? seg}</Fragment> : seg));

function Link({ href, children }: { href: string; children?: ReactNode }) {
  return (
    <a
      className="ai-guide__link"
      href={href}
      onClick={(e) => {
        e.preventDefault();
        void system.openUrl(href).catch(notify.error);
      }}
    >
      {children}
      <ExternalLink size={12} strokeWidth={2} />
    </a>
  );
}

/** `onAdd`：第三步直接点就加一个智谱服务、打开填密钥的弹窗，不用回去找菜单 */
export function AiGuideDialog({ onClose, onAdd, returnTo }: { onClose: () => void; onAdd: () => void; returnTo?: () => HTMLElement | null | undefined }) {
  const { t } = useTranslation();
  const code = (s: string) => <code className="ai-guide__code cn-selectable">{s}</code>;
  const names = { text: code('glm-4.7-flash'), vision: code('glm-4.6v-flash') };
  const steps: { title: string; body: ReactNode; link: ReactNode }[] = [
    { title: t('settings.ai.guide.s1'), body: t('settings.ai.guide.s1d'), link: <Link href={REGISTER_URL}>{t('settings.ai.guide.s1link')}</Link> },
    { title: t('settings.ai.guide.s2'), body: t('settings.ai.guide.s2d'), link: <Link href={API_KEYS_URL}>{t('settings.ai.guide.s2link')}</Link> },
    {
      title: t('settings.ai.guide.s3'),
      body: fill(t('settings.ai.guide.s3d'), { url: code(AI_PRESETS.find((p) => p.brand === 'glm')!.baseUrl) }),
      link: (
        <button type="button" className="ai-guide__link" onClick={onAdd}>
          <Plus size={12} strokeWidth={2.5} />
          {t('settings.ai.guide.s3link')}
        </button>
      ),
    },
    { title: t('settings.ai.guide.s4'), body: fill(t('settings.ai.guide.s4d'), names), link: null },
    { title: t('settings.ai.guide.s5'), body: fill(t('settings.ai.guide.s5d'), names), link: null },
  ];
  return (
    <SettingsDialog open onClose={onClose} title={t('settings.ai.guide.title')} returnTo={returnTo}>
      <p className="ai-guide__intro">{t('settings.ai.guide.intro')}</p>
      <ol className="ai-guide__steps">
        {steps.map((s) => (
          <li key={s.title}>
            <b>{s.title}</b>
            <span>
              {s.body} {s.link}
            </span>
          </li>
        ))}
      </ol>
      <p className="ai-guide__more">
        {t('settings.ai.guide.more')} <Link href={PRICING_URL}>{t('settings.ai.guide.pricing')}</Link>
        <Link href={DOCS_URL}>{t('settings.ai.guide.docs')}</Link>
      </p>
    </SettingsDialog>
  );
}
