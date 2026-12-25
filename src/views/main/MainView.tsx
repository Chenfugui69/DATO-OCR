// 主窗口：左侧边栏 + 右内容，中间没有线，靠底色分开。平时关着，托盘里留图标。
// 进了设置，侧边栏整个换成设置分类（SettingsPage 自己画），不会出现两列导航。

import './main.css';

import { useQuery } from '@tanstack/react-query';
import { ClipboardList, Crop, Images, KeyRound, Languages, MonitorSmartphone, ScanText, ScrollText, Settings as SettingsIcon, TextSearch, type LucideIcon } from 'lucide-react';
import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { capture, clipboard } from '@/lib/ipc';
import { accelLabel } from '@/lib/platform';
import { useLiveInvalidation } from '@/lib/queries';
import { useSettings } from '@/lib/settings';
import { notify } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

import { ClipboardPage } from './ClipboardPage';
import { LibraryPage } from './LibraryPage';
import { OcrHistoryPage } from './OcrHistoryPage';
import { Onboarding } from './Onboarding';
import { SettingsPage } from './SettingsPage';
import { SidebarBrand } from './SidebarBrand';
import { SyncPage } from './SyncPage';
import { TotpPage } from './TotpPage';
import { TranslateHistoryPage } from './TranslateHistoryPage';
import { UpdateRow } from './UpdateRow';
import { useUpdate } from './useUpdate';

export type Page = 'library' | 'clipboard' | 'ocr' | 'translateHistory' | 'totp' | 'sync' | 'settings';

/** 上半截的动作：点了就开始截图。快捷键写在右边，没设就不写 */
const ACTIONS: { intent: 'normal' | 'longshot' | 'ocr'; hotkey: 'capture' | 'longshot' | 'ocr'; label: string; icon: LucideIcon }[] = [
  { intent: 'normal', hotkey: 'capture', label: 'nav.capture', icon: Crop },
  { intent: 'longshot', hotkey: 'longshot', label: 'nav.longshot', icon: ScrollText },
  { intent: 'ocr', hotkey: 'ocr', label: 'nav.ocrCapture', icon: ScanText },
];
const RECORDS: { id: Page; icon: LucideIcon }[] = [
  { id: 'library', icon: Images },
  { id: 'clipboard', icon: ClipboardList },
  { id: 'ocr', icon: TextSearch },
  { id: 'translateHistory', icon: Languages },
  { id: 'totp', icon: KeyRound },
];
const BOTTOM: { id: Page; icon: LucideIcon }[] = [
  { id: 'sync', icon: MonitorSmartphone },
  { id: 'settings', icon: SettingsIcon },
];

export default function MainView() {
  const { t } = useTranslation();
  useLiveInvalidation();
  const [page, setPage] = useState<Page>('library');
  /** 要打开设置的哪一类。每次都换一个新对象：已经在设置里、连着两次跳到同一类也要认 */
  const [target, setTarget] = useState<{ section: string | null }>({ section: null });
  /** 从截图、贴图里点了「添加两步验证」跳过来：扫到的那份的编号 */
  const [totpRequest, setTotpRequest] = useState<{ token: string } | null>(null);
  /** 进设置之前在哪一页，"返回"回到那里 */
  const cameFrom = useRef<Page>('library');
  // 有新版本时在「多端同步」上面多一行（UpdateRow）
  const { status: updateStatus } = useUpdate();
  // 首次启动引导（全新安装才是 false；设置 → 更新和关于里可以重新打开）
  const settings = useSettings();
  // 剪贴板页标题后面的条数在这里就先查好：进了那一页才查的话，列表先画出来，条数晚一步折到标题下面，会把列表顶下去一截
  // 这里不显示它，数变了不用跟着重新渲染整个窗口
  useQuery({ queryKey: ['clip-stats'], queryFn: clipboard.stats, notifyOnChangeProps: [] });

  const go = (next: Page, section: string | null = null) => {
    if (next === 'settings') {
      if (page !== 'settings') cameFrom.current = page;
      setTarget({ section });
    }
    // 弹过一次的不能留着：下次从侧边栏点进来又弹一遍
    setTotpRequest(next === 'totp' && section ? { token: section } : null);
    setPage(next);
  };

  // Rust 侧（托盘、剪贴板面板的齿轮按钮）可以指定打开哪一页：`settings` / `settings:translate` / `totp:<扫到的编号>`
  useEvent('navigate', (to) => {
    // 输入框是失焦才存的：换页之前先让它存下来，不然正在输的就丢了
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    const [p, s] = to.split(':');
    if (p === 'library' || p === 'clipboard' || p === 'ocr' || p === 'translateHistory' || p === 'totp' || p === 'sync' || p === 'settings') go(p, s ?? null);
  });

  const start = (intent: 'normal' | 'longshot' | 'ocr') => void capture.start(intent).catch(notify.error);

  const navItem = ({ id, icon: Icon }: { id: Page; icon: LucideIcon }) => (
    <button key={id} type="button" className="sidebar__item" aria-current={page === id ? 'page' : undefined} onClick={() => go(id)}>
      <Icon size={16} strokeWidth={1.75} />
      <span className="cn-truncate">{t(`nav.${id}`)}</span>
    </button>
  );

  return (
    <div className="main-root">
      {page === 'settings' ? (
        <SettingsPage target={target} onBack={() => setPage(cameFrom.current)} />
      ) : (
        <>
          <nav className="sidebar">
            <SidebarBrand />
            {ACTIONS.map(({ intent, hotkey, label, icon: Icon }) => {
              const accel = settings?.hotkeys[hotkey];
              const keys = accel && accelLabel(accel);
              return (
                // 快捷键太长时下面会整段不显示，完整的写在提示里
                <button key={intent} type="button" className="sidebar__item" title={keys ? `${t(label)} ${keys}` : undefined} onClick={() => start(intent)}>
                  <Icon size={16} strokeWidth={1.75} />
                  <span className="sidebar__fit">
                    <span className="cn-truncate">{t(label)}</span>
                    {/* PrintScreen 写成键盘上印的 PrtSc，不然加一个修饰键就放不下了 */}
                    {keys && <span className="sidebar__key">{keys.replace('PrintScreen', 'PrtSc')}</span>}
                  </span>
                </button>
              );
            })}
            <h2 className="sidebar__section">{t('nav.records')}</h2>
            {RECORDS.map(navItem)}
            <span className="sidebar__spacer" />
            <UpdateRow status={updateStatus} onOpen={() => go('settings', 'update')} />
            {BOTTOM.map(navItem)}
          </nav>
          <main className="content">
            <TitleBar />
            {page === 'library' && <LibraryPage />}
            {page === 'clipboard' && <ClipboardPage />}
            {page === 'ocr' && <OcrHistoryPage />}
            {page === 'translateHistory' && <TranslateHistoryPage />}
            {page === 'totp' && <TotpPage request={totpRequest} />}
            {page === 'sync' && <SyncPage />}
          </main>
        </>
      )}
      {settings && !settings.general.onboarded && <Onboarding settings={settings} />}
    </div>
  );
}
