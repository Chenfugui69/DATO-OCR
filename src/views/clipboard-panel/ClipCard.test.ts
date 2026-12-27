import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeAll, expect, it, vi } from 'vitest';

import { loadDataDir } from '@/lib/platform';
import type { ClipItem } from '@/lib/types';

import { ClipCard } from './ClipCard';
import { PickCheck } from './PickBar';

vi.mock('@tauri-apps/api/core', () => ({ convertFileSrc: (path: string) => 'http://asset.localhost/' + path, invoke: vi.fn(async () => '/data') }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));

beforeAll(() => loadDataDir());

const base = {
  id: 1, type: 'files', preview: null, files: [], thumbPath: null, filePath: null, concealed: false, lastUsedAt: 100, createdAt: 100,
} as unknown as ClipItem;

/** `known`：后端已经答过的预览（undefined = 还没答，null = 出不了） */
function card(item: Partial<ClipItem>, layout: 'card' | 'row' = 'card', known?: string | null) {
  const client = new QueryClient();
  const full = { ...base, ...item } as ClipItem;
  if (known !== undefined) client.setQueryData(['clip-file-preview', full.id, full.lastUsedAt, full.thumbPath], known);
  const html = renderToStaticMarkup(
    createElement(QueryClientProvider, { client }, createElement(ClipCard, { item: full, layout, index: 0, selected: false, onClick: () => undefined, onContextMenu: () => undefined })),
  );
  client.clear();
  return html;
}

const photo = { files: ['/Users/me/Desktop/旅行合影-2026.png'] };

it('还没有预览、出不了预览的图片文件照文件画：系统图标加路径，文件名只写一遍', () => {
  for (const known of [undefined, null]) {
    const html = card(photo, 'card', known);
    expect(html).toContain('clip-card__fileart');
    expect(html).not.toContain('clip-card__image');
    expect(html).not.toContain('clip-card--bleed');
    expect(html).toContain('>Desktop/旅行合影-2026.png<');
    expect(html).toContain('>文件<');
    const row = card(photo, 'row', known);
    expect(row).toContain('clip-card__fname');
    expect(row).not.toContain('clip-card__image');
  }
  expect(card({ files: ['/tmp/a.gif'] }, 'card', null)).toContain('clip-card__fileart');
});

it('有预览的按图片画，刚补好的不等列表刷新', () => {
  for (const html of [card({ ...photo, thumbPath: 'clipboard/a.thumb.jpg', width: 40, height: 30 }), card(photo, 'card', 'clipboard/a.thumb.jpg')]) {
    expect(html).toContain('clip-card__image');
    expect(html).toContain('a.thumb.jpg');
    expect(html).not.toContain('clip-card__fileart');
    expect(html).toContain('>图片<');
  }
  expect(card({ files: ['/tmp/a.gif'] }, 'card', 'clipboard/a.gif')).toContain('clip-card__gif');
});

it('微信的乱码文件名没有预览时也换成看得懂的，悬停看得到原名', () => {
  const html = card({ files: ['/tmp/a123456789abcdef9876543210abcdef.jpg'], sourceApp: '微信' });
  expect(html).toContain('>JPG<');
  expect(html).toContain('title="a123456789abcdef9876543210abcdef.jpg"');
});

it('主窗口的勾选框写第几个勾的，没给顺序的还是对勾', () => {
  const box = (p: { checked: boolean; index?: number }) => renderToStaticMarkup(createElement(PickCheck, { ...p, onToggle: () => undefined }));
  expect(box({ checked: true, index: 12 })).toContain('<span class="clip-order-number">12</span>');
  expect(box({ checked: true })).toContain('<svg');
  expect(box({ checked: false, index: undefined })).not.toMatch(/<svg|clip-order-number/);
});
