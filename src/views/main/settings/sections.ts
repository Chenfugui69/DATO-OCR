// 设置的分类，和每一组属于哪一类。单独一个文件：侧边栏、跳转、搜索和单测都要用，里面不能有界面代码。

/** 侧边栏上的分类，分三块，顺序就是显示的顺序。第一块紧挨着搜索框，不写组名；`title` 是 `settings.group.*` */
export const SECTION_GROUPS = [
  { title: null, sections: ['general', 'appearance', 'hotkeys', 'storage', 'update'] },
  { title: 'screen', sections: ['capture', 'longshot', 'record'] },
  { title: 'text', sections: ['ocr', 'translate', 'selection', 'ai', 'clipboard', 'codes'] },
] as const;
/** 所有分类，搜索时右边也按这个顺序排 */
export const SECTIONS = SECTION_GROUPS.flatMap((g) => [...g.sections]);
export type Section = (typeof SECTIONS)[number];

/**
 * 组（Group 的 id）→ 它在哪个分类里。第一组就叫分类的名字，不用写。
 * `settings:permissions` 这样的跳转靠它找到分类、再滚到那一组，所以新加的组都要登记（sections.test.ts 会查漏）。
 * permissions、network、mcp、about 以前是单独的分类，popup、speech、ai-chat 这些是老的组名，从别处跳进来照样要认，不能删。
 */
const GROUPS: Record<string, Section> = {
  permissions: 'general',
  wheel: 'general',
  network: 'general',
  backup: 'general',
  'capture-select': 'capture',
  'capture-frame': 'capture',
  'capture-toolbar': 'capture',
  'capture-instant': 'capture',
  'capture-redact': 'capture',
  'capture-merge': 'capture',
  'capture-upload': 'capture',
  'record-video': 'record',
  'record-media': 'record',
  'record-run': 'record',
  'ocr-frame': 'ocr',
  'ocr-engines': 'ocr',
  'translate-providers': 'translate',
  glossary: 'translate',
  speech: 'translate',
  'translate-history': 'translate',
  'selection-skip': 'selection',
  popup: 'selection',
  'ai-chat': 'ai',
  'ai-prompts': 'ai',
  'ai-look': 'ai',
  mcp: 'ai',
  'clipboard-panel': 'clipboard',
  'clipboard-smart': 'clipboard',
  'clipboard-privacy': 'clipboard',
  'codes-inbox': 'codes',
  'codes-totp': 'codes',
  'codes-popup': 'codes',
  'hotkeys-text': 'hotkeys',
  'hotkeys-clipboard': 'hotkeys',
  'app-icon': 'appearance',
  'storage-space': 'storage',
  'update-new': 'update',
  about: 'update',
};

/** 分类名或组名 → 分类；都不是就是 null */
export function sectionOf(id: string | null | undefined): Section | null {
  if (!id) return null;
  if ((SECTIONS as readonly string[]).includes(id)) return id as Section;
  return Object.hasOwn(GROUPS, id) ? GROUPS[id]! : null;
}
