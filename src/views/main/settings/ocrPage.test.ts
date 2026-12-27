import { createElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { EngineStatus, Settings } from '@/lib/types';

const env = vi.hoisted(() => ({
  mac: true,
  offline: false,
  engines: {} as Partial<EngineStatus>,
  engine: { value: '', options: [] as string[] },
}));
vi.mock('@/lib/platform', () => ({
  get isMac() {
    return env.mac;
  },
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('@tanstack/react-query', () => ({ useQueryClient: () => ({}) }));
vi.mock('@/lib/events', () => ({ useEvent: () => undefined }));
vi.mock('@/lib/ipc', () => ({ ocr: {} }));
vi.mock('@/lib/settings', () => ({ useSettings: () => ({ general: { offlineMode: env.offline } }) }));
vi.mock('@/ui/overlays', () => ({ notify: {} }));
vi.mock('@/ui/controls', () => ({
  Button: () => null,
  Segmented: () => null,
  Switch: () => null,
  // 第一个下拉就是识字引擎
  Select: (props: { value: string; options: { value: string; label: string }[] }) => {
    if (!env.engine.value) env.engine = { value: props.value, options: props.options.map((o) => o.label) };
    return null;
  },
}));
vi.mock('../FrameStyleRows', () => ({ FrameStyleRows: () => null }));
vi.mock('../settingsParts', () => {
  const pass = ({ children }: { children?: ReactNode }) => createElement('div', null, children);
  return { Group: pass, Grid: pass, Row: ({ desc, children }: { desc?: ReactNode; children?: ReactNode }) => createElement('div', null, desc, children), ValueSlider: () => null };
});
vi.mock('./queries', () => ({ useAppInfo: () => ({ data: { ocr: env.engines } }) }));

import { OcrPage } from './OcrPage';

const render = (engine: Settings['ocr']['engine']) =>
  renderToStaticMarkup(createElement(OcrPage, { settings: { capture: {}, ocr: { engine } } as unknown as Settings, set: () => undefined }));

beforeEach(() => {
  Object.assign(env, { mac: true, offline: false, engines: { rapid: false, system: true, paddle: false }, engine: { value: '', options: [] } });
});

describe('设置 → 文字识别', () => {
  it('macOS 没有 RapidOCR：不列出来，默认值按实际在用的「系统自带」显示', () => {
    render('rapid');
    expect(env.engine).toEqual({ value: 'system', options: ['settings.ocr.system'] });
  });

  it('macOS 上装了 PaddleOCR、选了它，照旧', () => {
    env.engines = { rapid: false, system: true, paddle: true };
    render('paddle');
    expect(env.engine).toEqual({ value: 'paddle', options: ['PaddleOCR', 'settings.ocr.system'] });
  });

  it('Windows 照旧：有就列，坏了写明不可用', () => {
    env.mac = false;
    env.engines = { rapid: true, system: true, paddle: false };
    render('rapid');
    expect(env.engine).toEqual({ value: 'rapid', options: ['RapidOCR', 'settings.ocr.system'] });
    env.engine = { value: '', options: [] };
    env.engines = { rapid: false, system: true, paddle: false };
    render('rapid');
    expect(env.engine.options[0]).toBe('RapidOCR (settings.ocr.unavailable)');
  });

  it('离线时说的是不能下载，大小和说明还在', () => {
    env.offline = true;
    env.engines = { ...env.engines, paddleSupported: true, latexSupported: true };
    const html = render('rapid');
    expect(html).toContain('settings.page.paddleShort · settings.ocr.downloadOffline');
    expect(html).not.toContain('settings.general.offline');
  });
});
