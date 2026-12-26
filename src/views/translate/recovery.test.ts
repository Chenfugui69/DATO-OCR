import { describe, expect, it, vi } from 'vitest';

import { officialPages, openTranslationPage } from './recovery';

describe('翻译失败时的官网入口', () => {
  it('只给当前翻译源显示匹配的官网，离线或尚未加载设置时不显示', () => {
    expect(officialPages(['bing', 'transmart'], true)).toEqual([]);
    expect(officialPages(['bing'], undefined)).toEqual([]);
    expect(officialPages(['transmart'], false).map((p) => p.label)).toEqual(['translate.openTencentPage']);
    expect(officialPages(['azure', 'tencentcloud', 'google', 'custom'], false)).toEqual([]);
  });

  it('只给浏览器固定的 HTTPS 官网，不附加原文、语言或任何查询参数', async () => {
    const open = vi.fn(async (_url: string) => {});
    for (const id of ['bing', 'transmart', 'bing?text=private', 'https://example.org']) {
      await openTranslationPage(id, async () => false, open);
    }
    expect(open.mock.calls).toEqual([['https://www.bing.com/translator'], ['https://fanyi.qq.com/']]);
  });

  it('点击时若已切换到离线模式、或最新设置读取失败，绝不打开浏览器', async () => {
    const open = vi.fn(async () => {});
    await openTranslationPage('transmart', async () => true, open);
    await expect(openTranslationPage('bing', async () => { throw new Error('offline?'); }, open)).rejects.toThrow();
    expect(open).not.toHaveBeenCalled();
  });
});
