import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => 'http://asset.localhost/' + encodeURIComponent(path),
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
vi.mock('@/lib/ipc', () => ({
  system: { dataDir: async () => 'D:\\测试数据\\DATO OCR' },
  clipboard: { filePreview: vi.fn() },
}));

afterEach(() => {
  vi.unstubAllGlobals();
});

it('微信原文件不存在时仍从应用测试目录拼接缓存地址，卡片渲染真实 img', async () => {
  vi.stubGlobal('navigator', { userAgent: 'Windows' });
  const { loadDataDir } = await import('@/lib/platform');
  const { clipboard } = await import('@/lib/ipc');
  const { FileThumbnail } = await import('./FileThumbnail');
  await loadDataDir();
  const client = new QueryClient();
  const entry = {
    id: 1,
    lastUsedAt: 100,
    files: ['C:\\Temp\\expired.dat'],
    thumbPath: 'clipboard/2026/01/generated.thumb.jpg',
  };
  const html = renderToStaticMarkup(
    createElement(QueryClientProvider, { client }, createElement(FileThumbnail, { item: entry, fallback: 'fallback' })),
  );
  expect(html).toContain('<img');
  expect(decodeURIComponent(html)).toContain('http://asset.localhost/D:\\测试数据\\DATO OCR\\clipboard\\2026\\01\\generated.thumb.jpg');
  expect(html).not.toContain('expired.dat');
  expect(html).not.toContain('fallback');
  expect(clipboard.filePreview).not.toHaveBeenCalled();
  client.clear();
});
