// 设置 → 划词翻译：翻译按钮、哪些语言不弹、翻译面板。

import { useQuery } from '@tanstack/react-query';
import { RotateCcw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { translate } from '@/lib/ipc';
import { accelLabel, isMac } from '@/lib/platform';
import { PRESET_BLUE } from '@/lib/presetColors';
import { accentHex } from '@/lib/theme';
import type { GlassTuning, Settings, SolidDot } from '@/lib/types';
import { ColorPicker } from '@/ui/ColorPicker';
import { Button, Segmented, Select, Slider, Switch } from '@/ui/controls';
import { notify } from '@/ui/overlays';

import { GlassPreview } from '../GlassPreview';
import { Block, Chips, Grid, Group, PageNote, Row, ValueSlider, type SettingsPageProps } from '../settingsParts';

/** 自定义玻璃的滑块（顺序就是设置页里的顺序）和默认值（就是"液态玻璃"的样子，和 Rust 的 GlassTuning::default 一致） */
const GLASS_KEYS = ['dispersion', 'blur', 'refraction', 'magnify', 'veil', 'tint', 'highlight'] as const satisfies readonly (keyof GlassTuning)[];
const DEFAULT_GLASS: GlassTuning = { dispersion: 35, blur: 0, refraction: 48, magnify: 20, veil: 88, tint: 10, highlight: 70 };

/** "这些语言不弹"能选的：本地能认出来的几种（别的拉丁字母语言都算英文），和 Rust 的 detect::LANGUAGES 一致 */
const SKIP_LANGS = ['zh', 'zh-TW', 'en', 'ja', 'ko', 'ru', 'ar', 'th'];

/** 纯色圆点的默认配色（和 Rust 的 SolidDot::default 一样）：颜色跟着主题 */
const DEFAULT_SOLID: SolidDot = { background: '', icon: '', border: '', borderWidth: 0.5, shadow: 50 };
const SOLID_PRESETS = ['#FFFFFF', '#1C1C1E', PRESET_BLUE, '#34C759', '#FF9500', '#FF3B30'];

export function SelectionPage({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const sel = settings.translate.selection;
  const systemLang = useQuery({ queryKey: ['system-language'], queryFn: translate.systemLanguage, staleTime: Infinity });
  // 还没查回来时先占个位，不留一对空括号
  const langName = systemLang.data ? t(`lang.${systemLang.data}`, { defaultValue: systemLang.data }) : '…';
  const hotkey = accelLabel(settings.hotkeys.translate);
  return (
    <>
      <Group id="selection" title={t('settings.page.button')}>
        <Row title={t('settings.selection.showButton')} hint={t('settings.selection.showButtonDesc')}>
          <Switch checked={sel.showButton} onChange={(v) => set((d) => void (d.translate.selection.showButton = v))} />
        </Row>
        <Row title={t('settings.page.position')} hint={t('settings.selection.followDesc')} search={`${t('settings.selection.follow')} ${t('settings.selection.position')}`}>
          <Segmented
            value={sel.buttonFollow}
            options={[
              { value: 'cursor', label: t('settings.selection.followCursor') },
              { value: 'text', label: t('settings.selection.followText') },
            ]}
            onChange={(v) => set((d) => void (d.translate.selection.buttonFollow = v))}
          />
          <Select
            value={sel.buttonPosition}
            disabled={!sel.showButton}
            options={(['bottomRight', 'topRight', 'bottomLeft', 'topLeft'] as const).map((v) => ({ value: v, label: t(`settings.selection.${v}`) }))}
            onChange={(v) => set((d) => void (d.translate.selection.buttonPosition = v))}
          />
        </Row>
        <ButtonLook settings={settings} set={set} />
        <Row title={t('settings.selection.modifier')} hint={t('settings.selection.modifierDesc')}>
          <Segmented
            value={sel.modifier}
            options={[
              { value: 'none', label: t('settings.selection.modifierNone') },
              { value: 'alt', label: isMac ? '⌥ Option' : 'Alt' },
              { value: 'ctrl', label: isMac ? '⌃ Control' : 'Ctrl' },
            ]}
            onChange={(v) => set((d) => void (d.translate.selection.modifier = v))}
          />
        </Row>
      </Group>

      <Group id="selection-skip" title={t('settings.page.skipTitle')} hint={t('settings.selection.skipNote')}>
        {/* 系统语言是法语、德语这类本地认不出来的：开了也没用，不显示 */}
        {(!systemLang.data || SKIP_LANGS.includes(systemLang.data)) && (
          <Row
            title={t('settings.selection.skipSystem', { lang: langName })}
            hint={systemLang.data?.startsWith('zh') ? t('settings.selection.skipSystemDescZh') : t('settings.selection.skipSystemDesc', { lang: langName })}
          >
            <Switch checked={sel.skipSystemLanguage} disabled={!sel.showButton} onChange={(v) => set((d) => void (d.translate.selection.skipSystemLanguage = v))} />
          </Row>
        )}
        <Block title={t('settings.selection.skipLanguages')} hint={t('settings.selection.skipLanguagesDesc')}>
          <Chips
            label={t('settings.selection.skipLanguages')}
            options={SKIP_LANGS.map((l) => ({ value: l, label: t(`lang.${l}`) }))}
            value={sel.skipLanguages}
            disabled={!sel.showButton}
            onChange={(next) =>
              set((d) => {
                // 手改配置写了这里没有的语言：留着，不因为点了一下别的就丢掉
                const others = d.translate.selection.skipLanguages.filter((l) => !SKIP_LANGS.includes(l));
                d.translate.selection.skipLanguages = [...next, ...others];
              })
            }
          />
        </Block>
      </Group>

      <PanelGroup settings={settings} set={set} />

      {hotkey && <PageNote>{t('settings.selection.note', { hotkey })}</PageNote>}
    </>
  );
}

/** 翻译按钮的样子：标题和样式一行，下面左边是能拖着看的预览，右边是这种样式能调的几项 */
function ButtonLook({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const sel = settings.translate.selection;
  const style = sel.buttonStyle;
  // 预览里的示例画面用浅色还是深色：只管预览，不存
  const [dark, setDark] = useState(false);
  return (
    <Block
      title={t('settings.page.style')}
      hint={
        <>
          {t('settings.selection.buttonStyleDesc')}
          <br />
          {t('settings.selection.previewDesc')}
        </>
      }
      search={['buttonStyle', 'buttonSize', 'preview'].map((k) => t(`settings.selection.${k}`)).join(' ')}
      control={
        <Segmented
          value={style}
          options={[
            { value: 'liquid', label: t('settings.selection.liquid') },
            { value: 'frosted', label: t('settings.selection.frosted') },
            { value: 'solid', label: t('settings.selection.solid') },
            { value: 'dot', label: t('settings.selection.dot') },
            { value: 'custom', label: t('settings.selection.custom') },
          ]}
          onChange={(v) => set((d) => void (d.translate.selection.buttonStyle = v))}
        />
      }
    >
      <div className="glass-tune">
        <GlassPreview style={style} tuning={sel.glass} solid={sel.solid} plainDot={sel.plainDot} size={style === 'dot' ? sel.plainDot.size : sel.buttonSize} dark={dark} />
        <div className="glass-tune__sliders">
          <div className="glass-tune__row">
            <span className="glass-tune__name">{t('settings.page.previewOn')}</span>
            <span>
              <Segmented
                value={dark ? 'dark' : 'light'}
                options={[
                  { value: 'light', label: t('settings.selection.previewLight') },
                  { value: 'dark', label: t('settings.selection.previewDark') },
                ]}
                onChange={(v) => setDark(v === 'dark')}
              />
            </span>
          </div>
          {/* 小圆点的大小在它自己的选项里（四档），这个滑块管的是玻璃 / 纯色按钮 */}
          {style !== 'dot' && (
            <TuneSlider name={t('settings.page.size')} value={sel.buttonSize} min={20} max={48} onChange={(v) => set((d) => void (d.translate.selection.buttonSize = v))} />
          )}
          {style === 'dot' && (
            <>
              <ColorTune label={t('settings.selection.plainDot.color')} value={sel.plainDot.color} onChange={(c) => set((d) => void (d.translate.selection.plainDot.color = c))} />
              <div className="glass-tune__row">
                <span className="glass-tune__name">{t('settings.selection.plainDot.size')}</span>
                <span>
                  <Segmented
                    value={String(sel.plainDot.size)}
                    options={(['8', '10', '12', '14'] as const).map((v, i) => ({ value: v, label: t(`settings.selection.plainDot.sizes.${i}`) }))}
                    onChange={(v) => set((d) => void (d.translate.selection.plainDot.size = Number(v)))}
                  />
                </span>
              </div>
              <div className="glass-tune__row">
                <span className="glass-tune__name">{t('settings.selection.plainDot.border')}</span>
                {/* 包一层：这一行的第二个格子会被撑满，开关本身不能被拉长 */}
                <span>
                  <Switch checked={sel.plainDot.border} label={t('settings.selection.plainDot.border')} onChange={(v) => set((d) => void (d.translate.selection.plainDot.border = v))} />
                </span>
              </div>
            </>
          )}
          {style === 'solid' && (
            <>
              {(['background', 'icon', 'border'] as const).map((k) => (
                <ColorTune key={k} label={t(`settings.selection.solidDot.${k}`)} value={sel.solid[k]} onChange={(c) => set((d) => void (d.translate.selection.solid[k] = c))} />
              ))}
              <TuneSlider
                name={t('settings.selection.solidDot.borderWidth')}
                value={sel.solid.borderWidth}
                min={0}
                max={4}
                step={0.5}
                onChange={(v) => set((d) => void (d.translate.selection.solid.borderWidth = v))}
              />
              <TuneSlider name={t('settings.selection.solidDot.shadow')} value={sel.solid.shadow} min={0} max={100} onChange={(v) => set((d) => void (d.translate.selection.solid.shadow = v))} />
              <Button size="sm" variant="ghost" icon={RotateCcw} onClick={() => set((d) => void (d.translate.selection.solid = { ...DEFAULT_SOLID }))}>
                {t('settings.selection.solidDot.reset')}
              </Button>
            </>
          )}
          {style === 'custom' && (
            <>
              {GLASS_KEYS.map((k) => (
                <TuneSlider key={k} name={t(`settings.selection.glass.${k}`)} value={sel.glass[k]} min={0} max={100} onChange={(v) => set((d) => void (d.translate.selection.glass[k] = v))} />
              ))}
              <Button size="sm" variant="ghost" icon={RotateCcw} onClick={() => set((d) => void (d.translate.selection.glass = { ...DEFAULT_GLASS }))}>
                {t('settings.selection.glassReset')}
              </Button>
            </>
          )}
        </div>
      </div>
    </Block>
  );
}

function TuneSlider({ name, value, min, max, step = 1, onChange }: { name: string; value: number; min: number; max: number; step?: number; onChange: (v: number) => void }) {
  return (
    <div className="glass-tune__row">
      <span className="glass-tune__name">{name}</span>
      <Slider value={value} min={min} max={max} step={step} label={name} onChange={onChange} />
      <span className="glass-tune__value cn-numeric">{value}</span>
    </div>
  );
}

/** 纯色圆点的一种颜色：几个常用色、自己取色、"跟随主题"（空） */
function ColorTune({ label, value, onChange }: { label: string; value: string; onChange: (hex: string) => void }) {
  const { t } = useTranslation();
  const custom = !!value && !SOLID_PRESETS.includes(value.toUpperCase());
  return (
    <div className="glass-tune__row">
      <span className="glass-tune__name">{label}</span>
      <div className="frame-swatches">
        <button type="button" className="set-chip solid-auto" data-on={!value || undefined} onClick={() => onChange('')}>
          {t('settings.selection.solidDot.auto')}
        </button>
        {SOLID_PRESETS.map((c) => (
          <button
            key={c}
            type="button"
            className="frame-swatch"
            data-active={value.toUpperCase() === c || undefined}
            style={{ background: c }}
            title={c}
            onClick={() => onChange(c)}
          />
        ))}
        <ColorPicker value={value || accentHex()} onChange={onChange} onCommit={onChange}>
          <button
            type="button"
            className="frame-swatch frame-swatch--custom"
            data-active={custom || undefined}
            title={t('settings.frame.custom')}
            style={custom ? { background: value } : undefined}
          />
        </ColorPicker>
      </div>
    </div>
  );
}

function PanelGroup({ settings, set }: SettingsPageProps) {
  const { t } = useTranslation();
  const pop = settings.translate.popup;
  const px = (v: number) => `${v}px`;
  return (
    <Group
      id="popup"
      title={t('settings.page.translatePanel')}
      hint={t('settings.popup.note')}
      search={`${t('settings.popup.title')} ${t('settings.popup.reset')}`}
      action={
        <Button
          size="sm"
          icon={RotateCcw}
          onClick={() =>
            set((d) => {
              d.translate.popup = { ...d.translate.popup, width: 380, height: 0, fontSize: 15, opacity: 0.45, radius: 24, showSource: false, blur: true };
            })
          }
        >
          {t('settings.popup.resetButton')}
        </Button>
      }
    >
      <PreviewRow popup={pop} />
      <Grid>
        <Row title={t('settings.popup.width')}>
          <ValueSlider live value={pop.width} min={320} max={900} step={10} format={px} onChange={(v) => set((d) => void (d.translate.popup.width = v))} />
        </Row>
        <Row title={t('settings.popup.fontSize')}>
          <ValueSlider live value={pop.fontSize} min={12} max={22} format={px} onChange={(v) => set((d) => void (d.translate.popup.fontSize = v))} />
        </Row>
        <Row title={t('settings.popup.radius')}>
          <ValueSlider live value={pop.radius} min={0} max={24} format={px} onChange={(v) => set((d) => void (d.translate.popup.radius = v))} />
        </Row>
        <Row title={t('settings.popup.opacity')} hint={pop.blur ? t('settings.popup.opacityDesc') : undefined}>
          <ValueSlider
            live
            value={Math.round(pop.opacity * 100)}
            min={pop.blur ? 30 : 60}
            max={100}
            format={(v) => `${v}%`}
            onChange={(v) => set((d) => void (d.translate.popup.opacity = v / 100))}
          />
        </Row>
      </Grid>
      <Row title={t('settings.popup.height')} hint={t('settings.popup.heightDesc')}>
        {pop.height > 0 && <ValueSlider live value={pop.height} min={200} max={1000} step={10} format={px} onChange={(v) => set((d) => void (d.translate.popup.height = v))} />}
        <Segmented
          value={pop.height === 0 ? 'auto' : 'fixed'}
          options={[
            { value: 'auto', label: t('settings.popup.auto') },
            { value: 'fixed', label: t('settings.popup.fixed') },
          ]}
          onChange={(v) => set((d) => void (d.translate.popup.height = v === 'auto' ? 0 : 360))}
        />
      </Row>
      <Grid>
        <Row title={t('settings.popup.blur')} hint={t('settings.popup.blurDesc')}>
          <Switch
            checked={pop.blur}
            onChange={(v) =>
              set((d) => {
                d.translate.popup.blur = v;
                // 系统亚克力自带一层色调，页面上再铺的色调太浓就看不出模糊了，给个看得出效果的默认值
                if (v && d.translate.popup.opacity > 0.6) d.translate.popup.opacity = 0.45;
              })
            }
          />
        </Row>
        <Row title={t('settings.popup.showSource')} hint={t('settings.popup.showSourceDesc')}>
          <Switch checked={pop.showSource} onChange={(v) => set((d) => void (d.translate.popup.showSource = v))} />
        </Row>
      </Grid>
      <Row title={t('settings.popup.aiLayout')} hint={t('settings.popup.aiLayoutDesc')}>
        <Segmented
          value={pop.aiLayout}
          options={[
            { value: 'drawer', label: t('settings.popup.drawer') },
            { value: 'side', label: t('settings.popup.side') },
          ]}
          onChange={(v) => set((d) => void (d.translate.popup.aiLayout = v))}
        />
      </Row>
    </Group>
  );
}

/**
 * 悬浮预览：调面板外观时，在主窗口旁边把真的翻译面板亮出来（就是平时弹出来的那个窗口），大小、材质、圆角、
 * 字号都是实际的 —— 放在主窗口里面画一个的话，看不出平时用的时候到底多大。
 * 一动下面的选项就自己出现并跟着变；离开这一页、主窗口藏起来时收掉。
 */
function PreviewRow({ popup }: { popup: Settings['translate']['popup'] }) {
  const { t } = useTranslation();
  const [on, setOn] = useState(false);
  const look = JSON.stringify([popup.width, popup.height, popup.fontSize, popup.blur, popup.opacity, popup.radius, popup.showSource, popup.aiLayout]);
  const first = useRef(look);
  // 动了外观的选项：自动打开预览
  useEffect(() => {
    if (look !== first.current) setOn(true);
  }, [look]);
  // 开着的时候，设置每变一次（等后端存好）就按新的重摆一次
  useEffect(() => {
    if (!on) return;
    const timer = window.setTimeout(() => void translate.popupPreview(true).catch(notify.error), 200);
    return () => window.clearTimeout(timer);
  }, [on, look]);
  // 面板上点了关闭：开关跟着拨回去
  useEvent('translate-preview-closed', () => setOn(false));
  useEffect(() => {
    if (!on) return;
    const hide = () => void translate.popupPreview(false).catch(() => undefined);
    const onVisibility = () => document.hidden && setOn(false);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      document.removeEventListener('visibilitychange', onVisibility);
      hide();
    };
  }, [on]);
  return (
    <Row title={t('settings.page.livePreview')} hint={t('settings.popup.previewDesc')} search={t('settings.popup.preview')}>
      <Switch checked={on} onChange={setOn} />
    </Row>
  );
}
