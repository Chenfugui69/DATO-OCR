// 设置 → 翻译：基本、翻译源、术语表、朗读、翻译记录。
//
// 翻译源是一个有序列表：排在最前面的可用源就是默认源，翻译失败时依次往后降级；
// 翻译面板"同时显示多个源"时也按这个顺序排。每个源都能单独"检测"一下通不通。

import { useQuery } from '@tanstack/react-query';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { system, translate } from '@/lib/ipc';
import { Select, Switch } from '@/ui/controls';
import { SpeakButton } from '@/ui/SpeakButton';
import { LANGS } from '@/views/translate/TranslateBox';

import { GlossaryGroup, TranslateHistoryGroup } from '../GlossarySettings';
import { Grid, Group, More, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';
import { TranslateProvidersGroup } from '../TranslateProviders';

export function TranslatePage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const tr = settings.translate;
  const providers = useQuery({ queryKey: ['translate-providers'], queryFn: translate.providers });
  return (
    <>
      <Group id="translate" title={t('settings.page.basic')}>
        <Row title={t('settings.translate.target')}>
          <Select
            value={tr.targetLanguage}
            options={[{ value: 'auto', label: t('translate.autoTarget') }, ...LANGS.map((l) => ({ value: l, label: t(`lang.${l}`) }))]}
            onChange={(v) => set((d) => void (d.translate.targetLanguage = v))}
          />
        </Row>
        <Row title={t('settings.translate.showAll')} hint={t('settings.translate.showAllDesc')}>
          <Switch checked={tr.showAllProviders} onChange={(v) => set((d) => void (d.translate.showAllProviders = v))} />
        </Row>
        <Row title={t('settings.translate.regionProvider')} hint={t('settings.translate.regionProviderDesc')}>
          <Select
            value={tr.regionProvider || 'auto'}
            options={[
              { value: 'auto', label: t('settings.translate.regionAuto') },
              ...(providers.data ?? [])
                .filter((p) => (p.enabled && p.configured) || p.id === tr.regionProvider)
                .map((p) => ({ value: p.id, label: p.name })),
            ]}
            onChange={(v) => set((d) => void (d.translate.regionProvider = v))}
          />
        </Row>
      </Group>

      <TranslateProvidersGroup settings={settings} set={set} />
      <GlossaryGroup settings={settings} set={set} />
      <SpeechGroup settings={settings} set={set} />
      <TranslateHistoryGroup settings={settings} set={set} />
    </>
  );
}

/** 朗读设置里能单独选声音的语言 */
const SPEECH_LANGS = ['zh', 'zh-TW', 'en', 'ja', 'ko'] as const;
const SPEECH_SAMPLES: Record<(typeof SPEECH_LANGS)[number], string> = {
  zh: '你好，这是朗读的效果。',
  'zh-TW': '你好，這是朗讀的效果。',
  en: 'Hello, this is how it sounds.',
  ja: 'こんにちは、読み上げのサンプルです。',
  ko: '안녕하세요, 읽어 주기 예시입니다.',
};

type VoiceOption = { id: string; name: string; lang: string; quality: number };
const SYSTEM_VOICE = '__system__';

/** 系统的声音（macOS 后端给）；别的平台用浏览器的语音列表 */
function useVoices(): VoiceOption[] {
  const [voices, setVoices] = useState<VoiceOption[]>([]);
  useEffect(() => {
    let alive = true;
    const fromWeb = () =>
      typeof window.speechSynthesis === 'undefined'
        ? []
        : window.speechSynthesis.getVoices().map((v) => ({ id: v.voiceURI, name: v.name, lang: v.lang.replace('_', '-'), quality: 1 }));
    // 留着引用，卸载时才能把它摘掉（不摘的话每打开一次设置页就多挂一个）
    const onVoices = () => alive && setVoices(fromWeb());
    void system
      .speakVoices()
      .then((list) => {
        if (!alive) return;
        if (list.length) return setVoices(list);
        setVoices(fromWeb());
        window.speechSynthesis?.addEventListener('voiceschanged', onVoices);
      })
      .catch(() => alive && setVoices(fromWeb()));
    return () => {
      alive = false;
      window.speechSynthesis?.removeEventListener('voiceschanged', onVoices);
    };
  }, []);
  return voices;
}

/** 某种语言能用的声音：繁体中文认 zh-TW / zh-HK，其他按语言部分 */
function voicesFor(voices: VoiceOption[], lang: string) {
  return voices.filter((v) => {
    const l = v.lang.toLowerCase();
    if (lang === 'zh-TW') return l === 'zh-tw' || l === 'zh-hk';
    if (lang === 'zh') return l === 'zh-cn' || l === 'zh';
    return l.split('-')[0] === lang;
  });
}

function SpeechGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const sp = settings.translate.speech;
  return (
    <Group id="speech" title={t('settings.speech.title')} hint={t('settings.speech.note')}>
      <Grid>
        <Row title={t('settings.speech.rate')}>
          <ValueSlider value={Math.round(sp.rate * 10)} min={5} max={20} format={(v) => `${(v / 10).toFixed(1)}×`} onChange={(v) => set((d) => void (d.translate.speech.rate = v / 10))} />
        </Row>
        <Row title={t('settings.speech.pitch')}>
          <ValueSlider value={Math.round(sp.pitch * 10)} min={5} max={20} format={(v) => `${(v / 10).toFixed(1)}×`} onChange={(v) => set((d) => void (d.translate.speech.pitch = v / 10))} />
        </Row>
      </Grid>
      <More label={t('settings.page.voices')}>
        <VoiceRows settings={settings} set={set} />
      </More>
    </Group>
  );
}

/** 每种语言用哪个声音。展开了才画：声音列表要问系统，平时用不着 */
function VoiceRows({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const sp = settings.translate.speech;
  const voices = useVoices();
  const quality = (q: number) => (q >= 3 ? ` · ${t('settings.speech.premium')}` : q === 2 ? ` · ${t('settings.speech.enhanced')}` : '');
  return (
    <>
      {SPEECH_LANGS.map((lang) => {
        const list = voicesFor(voices, lang);
        return (
          <Row key={lang} title={t('settings.speech.voiceFor', { lang: t(`lang.${lang}`) })}>
            <Select
              // 下拉框不收空值，"系统默认"用一个占位的值
              value={sp.voices[lang] && list.some((v) => v.id === sp.voices[lang]) ? sp.voices[lang] : SYSTEM_VOICE}
              width={220}
              options={[{ value: SYSTEM_VOICE, label: t('settings.speech.systemVoice') }, ...list.map((v) => ({ value: v.id, label: `${v.name}${quality(v.quality)}` }))]}
              onChange={(v) =>
                set((d) => {
                  if (v !== SYSTEM_VOICE) d.translate.speech.voices[lang] = v;
                  else delete d.translate.speech.voices[lang];
                })
              }
            />
            <SpeakButton text={SPEECH_SAMPLES[lang]} lang={lang} label={t('settings.speech.try')} />
          </Row>
        );
      })}
    </>
  );
}
