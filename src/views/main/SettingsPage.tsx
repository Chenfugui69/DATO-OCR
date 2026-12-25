// 设置页的外壳：侧边栏整个换成"返回 + 搜索 + 分类"，右边单列居中，只显示选中的那一类。
// 这里只管侧边栏、跳转、搜索和滚动；每一类里有什么在 settings/ 下，一类一个文件。
//
// 不是当前页就不建：以前所有分类都挂着、只是不显示，打开任何一类都会把 AI、图床、翻译源的查询全跑一遍（要读钥匙串）。
// 加新分类：settings/sections.ts 里加名字，下面两张表里配图标和页面；加新的组：在 sections.ts 登记组名，别处才跳得到。

import {
  ArrowLeft,
  ClipboardList,
  Crop,
  HardDrive,
  KeyRound,
  Keyboard,
  Languages,
  type LucideIcon,
  Palette,
  RefreshCw,
  ScanText,
  Search,
  ScrollText,
  Settings2,
  Sparkles,
  TextSelect,
  Video,
} from 'lucide-react';
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type ComponentType } from 'react';
import { useTranslation } from 'react-i18next';

import type { Settings } from '@/lib/types';
import { useSettings, useSettingsStore } from '@/lib/settings';
import { EmptyState, SearchField } from '@/ui/controls';
import { notify } from '@/ui/overlays';
import { TitleBar } from '@/ui/TitleBar';

import { AiPage } from './settings/AiPage';
import { AppearancePage } from './settings/AppearancePage';
import { CapturePage } from './settings/CapturePage';
import { ClipPage } from './settings/ClipPage';
import { CodesPage } from './settings/CodesPage';
import { GeneralPage } from './settings/GeneralPage';
import { HotkeysPage } from './settings/HotkeysPage';
import { LongshotPage } from './settings/LongshotPage';
import { OcrPage } from './settings/OcrPage';
import { useSettingsPrefetch } from './settings/queries';
import { RecordPage } from './settings/RecordPage';
import { filterSettings, wordsOf } from './settings/search';
import { SECTION_GROUPS, SECTIONS, sectionOf, type Section } from './settings/sections';
import { SelectionPage } from './settings/SelectionPage';
import { StoragePage } from './settings/StoragePage';
import { TranslatePage } from './settings/TranslatePage';
import { UpdateSection } from './settings/UpdateSection';
import { SettingsJumpContext, SettingsSearchingContext, SettingsSectionContext, type SettingsPageProps } from './settingsParts';
import { BarTitle } from './PageTitle';
import { SidebarBrand } from './SidebarBrand';
import { useHeadEdge } from './useHeadEdge';
import { useUpdate } from './useUpdate';

const ICONS: Record<Section, LucideIcon> = {
  general: Settings2,
  capture: Crop,
  longshot: ScrollText,
  record: Video,
  ocr: ScanText,
  translate: Languages,
  selection: TextSelect,
  ai: Sparkles,
  clipboard: ClipboardList,
  codes: KeyRound,
  hotkeys: Keyboard,
  appearance: Palette,
  storage: HardDrive,
  update: RefreshCw,
};
/** 套 memo：搜索时每打一个字外壳都会重画，十几个分类不用跟着重画 */
const PAGES: Record<Section, ComponentType<SettingsPageProps>> = {
  general: memo(GeneralPage),
  capture: memo(CapturePage),
  longshot: memo(LongshotPage),
  record: memo(RecordPage),
  ocr: memo(OcrPage),
  translate: memo(TranslatePage),
  selection: memo(SelectionPage),
  ai: memo(AiPage),
  clipboard: memo(ClipPage),
  codes: memo(CodesPage),
  hotkeys: memo(HotkeysPage),
  appearance: memo(AppearancePage),
  storage: memo(StoragePage),
  update: memo(UpdateSection),
};

/** 停在哪一类；`group` 是还要滚到的那一组（分类名本身就停在顶上） */
interface Place {
  section: Section;
  group: string | null;
}
function placeOf(id: string | null | undefined): Place | null {
  const section = sectionOf(id);
  return section && { section, group: id === section ? null : id! };
}

export function SettingsPage({ target, onBack }: { target: { section: string | null }; onBack: () => void }) {
  const { t } = useTranslation();
  const settings = useSettings();
  const update = useSettingsStore((s) => s.update);
  // 进了设置，侧边栏那一行更新提示就看不到了，在「更新和关于」旁边点一下
  const { fresh } = useUpdate();
  useSettingsPrefetch();
  const pageRef = useRef<HTMLDivElement>(null);
  const edgeRef = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  // 顶上那条玻璃：滚起来之后字从它底下淡出去（见 useHeadEdge）
  useHeadEdge(pageRef, edgeRef, scroller);

  const set = useCallback(
    (mutate: (d: Settings) => void) => {
      update(mutate).catch(notify.error);
    },
    [update],
  );

  // ── 停在哪一类 ──
  // 侧边栏点的，或者别处（剪贴板面板的"剪贴板设置…"、托盘、提示条上的按钮）指定的。指定的可以是某一组的名字：打开它所在的分类，再滚过去。
  // 一上来就取要去的那一类：先落在"通用"再换过去，等于把整类多建一遍
  const [at, setAt] = useState<Place>(() => placeOf(target.section) ?? { section: 'general', group: null });
  const [query, setQuery] = useState('');
  const open = useCallback((id: string) => {
    const place = placeOf(id);
    if (!place) return;
    // 输入框是失焦才存的：先让它存下来，不然这一类一拆，刚输的就丢了
    const active = document.activeElement;
    if (active instanceof HTMLElement && scroller.current?.contains(active)) active.blur();
    setQuery('');
    setAt(place);
  }, []);
  const first = useRef(target);
  useLayoutEffect(() => {
    // 第一次的已经在上面的初始值里了
    if (target !== first.current && target.section) open(target.section);
    first.current = target;
  }, [target, open]);
  useLayoutEffect(() => {
    scroller.current?.scrollTo({ top: 0 });
  }, [at]);
  // 滚到指定的那一组。系统权限、AI 工具要等状态查回来才画全，头一秒里高度一变就重新对齐；用户自己动了就不再管
  useEffect(() => {
    const list = listRef.current;
    if (!at.group || !list) return;
    const observer = new ResizeObserver(() => document.getElementById(`set-${at.group}`)?.scrollIntoView({ block: 'start' }));
    observer.observe(list);
    const stop = () => {
      observer.disconnect();
      window.clearTimeout(timer);
      for (const e of ['wheel', 'pointerdown', 'keydown']) window.removeEventListener(e, stop, true);
    };
    const timer = window.setTimeout(stop, 1000);
    for (const e of ['wheel', 'pointerdown', 'keydown']) window.addEventListener(e, stop, true);
    return stop;
  }, [at]);

  // ── 搜索：有字时右边显示所有分类，只留标题 / 说明里有这些字的行（分组标题、分类名对上了整组都留） ──
  const [hits, setHits] = useState<Set<string> | null>(null);
  const searching = wordsOf(query).length > 0;
  useLayoutEffect(() => {
    const list = listRef.current;
    const run = () => {
      const found = filterSettings(list, query);
      setHits((prev) => (sameSet(prev, found) ? prev : found));
    };
    run();
    if (!searching || !list) return;
    // 状态查回来、开关打开后多出几行：跟着重新过滤。只看增减，过滤自己改的是 class，不会绕回来
    const changed = new MutationObserver(run);
    changed.observe(list, { childList: true, subtree: true, characterData: true });
    return () => changed.disconnect();
  }, [query, searching]);
  useEffect(() => {
    scroller.current?.scrollTo({ top: 0 });
  }, [query]);
  // ⌘F / Ctrl+F 跳到搜索框
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        searchRef.current?.focus();
        searchRef.current?.select();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  if (!settings) return null;
  const title = t(searching ? 'settings.search.title' : `settings.section.${at.section}`);
  const navItem = (s: Section) => {
    const Icon = ICONS[s];
    const active = !searching && at.section === s;
    return (
      <button
        key={s}
        type="button"
        className="sidebar__item"
        aria-current={active ? 'page' : undefined}
        data-dim={searching && !hits?.has(s)}
        onClick={() => open(s)}
      >
        <Icon size={16} strokeWidth={1.75} />
        <span className="cn-truncate">{t(`settings.section.${s}`)}</span>
        {s === 'update' && fresh && <span className="sidebar__dot" title={t('update.dot')} />}
      </button>
    );
  };

  return (
    <>
      <nav className="sidebar sidebar--settings">
        <SidebarBrand />
        <button type="button" className="sidebar__item sidebar__back" onClick={onBack}>
          <ArrowLeft size={16} strokeWidth={1.75} />
          {t('settings.back')}
        </button>
        <SearchField
          ref={searchRef}
          className="sidebar__search"
          value={query}
          placeholder={t('settings.search.placeholder')}
          onChange={setQuery}
          onKeyDown={(e) => {
            if (e.key === 'Escape' && query) {
              e.stopPropagation();
              setQuery('');
            }
          }}
        />
        {SECTION_GROUPS.map((g) => (
          <Fragment key={g.title}>
            {g.title && (
              <h2 className="sidebar__section" data-dim={searching && !g.sections.some((s) => hits?.has(s))}>
                {t(`settings.group.${g.title}`)}
              </h2>
            )}
            {g.sections.map(navItem)}
          </Fragment>
        ))}
      </nav>
      <main className="content">
        <TitleBar />
        <div ref={pageRef} className="page">
          <div ref={edgeRef} className="settings-edge edge-glass" aria-hidden>
            <BarTitle title={title} />
          </div>
          <div ref={scroller} className="settings-main">
            <div ref={listRef} className="settings">
              <h1 className="settings__title" data-page-title>
                {title}
              </h1>
              {searching && !!hits?.size && <p className="settings__sub">{t('settings.search.desc', { query: query.trim() })}</p>}
              {searching && hits?.size === 0 && <EmptyState icon={Search} title={t('settings.search.empty', { query: query.trim() })} />}
              <SettingsJumpContext.Provider value={open}>
                <SettingsSearchingContext.Provider value={searching}>
                  {SECTIONS.map((s) => {
                    const Page = PAGES[s];
                    return (
                      (searching || s === at.section) && (
                        <SettingsSectionContext.Provider key={s} value={s}>
                          <Page settings={settings} set={set} />
                        </SettingsSectionContext.Provider>
                      )
                    );
                  })}
                </SettingsSearchingContext.Provider>
              </SettingsJumpContext.Provider>
            </div>
          </div>
        </div>
      </main>
    </>
  );
}

function sameSet(a: Set<string> | null, b: Set<string> | null) {
  if (!a || !b) return a === b;
  return a.size === b.size && [...a].every((x) => b.has(x));
}
