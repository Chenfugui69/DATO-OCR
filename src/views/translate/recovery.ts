/** 只允许用户主动打开空白官网。翻译君与交互翻译是腾讯的不同产品，不能把它当成交互翻译的接口。 */
const pages = [
  { id: 'bing', label: 'translate.openBingPage', url: 'https://www.bing.com/translator' },
  { id: 'transmart', label: 'translate.openTencentPage', url: 'https://fanyi.qq.com/' },
] as const;

export function officialPages(providers: readonly string[], offline: boolean | undefined) {
  if (offline !== false) return [];
  return pages.filter(({ id }) => providers.includes(id));
}

/** 窗口设置同步可能晚于用户在设置页开启离线模式，点击时重新读取。 */
export async function openTranslationPage(id: string, isOffline: () => Promise<boolean>, open: (url: string) => Promise<void>) {
  const [page] = officialPages([id], await isOffline());
  if (page) await open(page.url);
}
