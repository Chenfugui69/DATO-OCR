import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';

const env = vi.hoisted(() => ({ label: 'editor', mac: true }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ label: env.label }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('@/lib/platform', () => ({
  get isMac() {
    return env.mac;
  },
}));

import { TitleBar } from './TitleBar';

const bar = (props: Parameters<typeof TitleBar>[0]) => renderToStaticMarkup(createElement(TitleBar, props));

afterEach(() => {
  env.label = 'editor';
  env.mac = true;
});

describe('标题栏', () => {
  it.each([true, false])('子窗口统一写 DATO OCR（mac=%s），尺寸写在右边', (mac) => {
    env.mac = mac;
    const html = bar({ title: '编辑图片', detail: '640 × 400' });
    expect(html).toContain('>DATO OCR</div>');
    expect(html).toContain('title="编辑图片"');
    expect(html).toMatch(/cn-titlebar__detail[^>]*>640 × 400</);
    expect(html).not.toContain('cn-titlebar__title');
  });

  it('主窗口不写软件名', () => {
    env.label = 'main';
    expect(bar({})).not.toContain('DATO OCR');
    expect(bar({ title: '设置' })).toMatch(/cn-titlebar__title[^>]*>设置</);
  });
});
