// 剪贴板条目的右键菜单（规格 05 §3.3）。面板用自己画的菜单窗口（popmenu），主窗口用网页菜单，共用这份定义。

import type { TFunction } from 'i18next';

import { clipboard, ocr } from '@/lib/ipc';
import type { ClipGroup, ClipItem } from '@/lib/types';
import { confirmDialog, notify, promptDialog } from '@/ui/overlays';
import type { NativeItem } from '@/ui/nativeMenu';

export function clipMenu(
  item: ClipItem,
  t: TFunction,
  opts: {
    groups: ClipGroup[];
    onTranslate?: (item: ClipItem) => void;
    inPanel: boolean;
    /** 面板里正在看某个分组：可以给卡片起名（显示在卡片标题栏上，存在备注里） */
    inBoard?: boolean;
    /** 菜单里弹的对话框关掉之后（面板要盯一下焦点） */
    onDialogClosed?: () => void;
  },
): NativeItem[] {
  const run = (p: Promise<unknown>) => void p.catch(notify.error);
  const items: NativeItem[] = [
    { label: t('clip.paste'), popIcon: 'paste', onSelect: () => run(clipboard.paste(item.id)) },
  ];
  if (item.type === 'text' && item.hasHtml) {
    items.push({ label: t('clip.pastePlain'), popIcon: 'pastePlain', onSelect: () => run(clipboard.paste(item.id, true)) });
  }
  items.push(
    {
      label: t('clip.copy'),
      popIcon: 'copy',
      onSelect: () => run(clipboard.copy(item.id).then(() => notify.success(t('clip.copied')))),
    },
    { separator: true },
    { label: t('clip.pin'), popIcon: 'pinTop', checked: item.pinned, onSelect: () => run(clipboard.setPinned(item.id, !item.pinned)) },
    { label: t('clip.favorite'), popIcon: 'star', checked: item.favorite, onSelect: () => run(clipboard.setFavorite(item.id, !item.favorite)) },
  );
  if (opts.inBoard) {
    items.push({
      label: t('clip.board.nameCard'),
      popIcon: 'tag',
      onSelect: () =>
        run(
          promptDialog({ title: t('clip.board.nameCard'), initial: item.note ?? '', placeholder: t('clip.board.nameCardPlaceholder') })
            .then((note) => (note === null ? undefined : clipboard.setNote(item.id, note.trim() || null)))
            .finally(() => opts.onDialogClosed?.()),
        ),
    });
  } else if (!opts.inPanel) {
    items.push({
      label: t('clip.note'),
      popIcon: 'note',
      onSelect: () =>
        run(
          promptDialog({ title: t('clip.note'), initial: item.note ?? '', placeholder: t('clip.notePlaceholder') }).then((note) =>
            note === null ? undefined : clipboard.setNote(item.id, note || null),
          ),
        ),
    });
  }
  if (opts.groups.length > 0) {
    items.push({
      label: t('clip.moveToGroup'),
      popIcon: 'folder',
      submenu: [
        { label: t('clip.noGroup'), checked: item.groupId === null, onSelect: () => run(clipboard.setGroup([item.id], null)) },
        { separator: true },
        ...opts.groups.map((g) => ({
          label: g.name,
          checked: item.groupId === g.id,
          onSelect: () => run(clipboard.setGroup([item.id], g.id)),
        })),
      ],
    });
  }
  items.push({ separator: true });
  // 存为片段：复制一份长期留着（隐藏内容不行：密码不该绕过自动删除一直留着）
  if (['text', 'link', 'color'].includes(item.type) && !item.concealed) {
    items.push({
      label: t('clip.snippet.saveAs'),
      popIcon: 'snippet',
      onSelect: () => run(clipboard.snippetSave(item.id).then(() => notify.success(t('clip.snippet.saved')))),
    });
  }
  // 隐藏内容不给翻译：会把密码发给翻译服务
  if ((item.type === 'text' || item.type === 'link') && opts.onTranslate && !item.concealed) {
    items.push({ label: t('clip.translate'), popIcon: 'translate', onSelect: () => opts.onTranslate?.(item) });
  }
  if (item.type === 'image') {
    items.push({ label: t('clip.ocr'), popIcon: 'ocr', onSelect: () => run(ocr.fromClip(item.id)) });
    items.push({ label: t('clip.pinToScreen'), popIcon: 'pinImage', onSelect: () => run(clipboard.pinImage(item.id)) });
    items.push({ label: t('clip.reveal'), popIcon: 'reveal', onSelect: () => run(clipboard.open(item.id)) });
  }
  if (item.type === 'files') items.push({ label: t('clip.reveal'), popIcon: 'reveal', onSelect: () => run(clipboard.open(item.id)) });
  if (item.type === 'link') items.push({ label: t('clip.openLink'), popIcon: 'link', onSelect: () => run(clipboard.open(item.id)) });
  items.push({ separator: true }, { label: t('common.delete'), popIcon: 'trash', danger: true, onSelect: () => run(clipboard.remove([item.id])) });
  return items;
}

/** 常用片段的右键菜单：粘贴、复制、编辑、挪位置、删除 */
export function snippetMenu(
  item: ClipItem,
  t: TFunction,
  opts: {
    onEdit: (item: ClipItem) => void;
    /** 往前 / 往后挪一格（第一条没有往前，最后一条没有往后） */
    onMove: (item: ClipItem, dir: -1 | 1) => void;
    first: boolean;
    last: boolean;
    /** 删之前问一句（主窗口）。面板里不问：面板窗口顶上那截被裁掉了，居中弹的确认框会被切掉一半 */
    confirmDelete?: boolean;
  },
): NativeItem[] {
  const run = (p: Promise<unknown>) => void p.catch(notify.error);
  const name = item.snippetTitle || (item.preview ?? '').slice(0, 20);
  const items: NativeItem[] = [
    { label: t('clip.paste'), popIcon: 'paste', onSelect: () => run(clipboard.paste(item.id)) },
    { label: t('clip.copy'), popIcon: 'copy', onSelect: () => run(clipboard.copy(item.id).then(() => notify.success(t('clip.copied')))) },
    { separator: true },
    { label: t('clip.snippet.edit'), popIcon: 'edit', onSelect: () => opts.onEdit(item) },
  ];
  if (!opts.first) items.push({ label: t('clip.snippet.moveUp'), popIcon: 'moveUp', onSelect: () => opts.onMove(item, -1) });
  if (!opts.last) items.push({ label: t('clip.snippet.moveDown'), popIcon: 'moveDown', onSelect: () => opts.onMove(item, 1) });
  items.push(
    { separator: true },
    {
      label: t('clip.snippet.delete'),
      popIcon: 'trash',
      danger: true,
      onSelect: () =>
        run(
          (opts.confirmDelete ? confirmDialog({ title: t('clip.snippet.deleteAsk', { name }), danger: true, confirmLabel: t('common.delete') }) : Promise.resolve(true)).then(
            (ok) => (ok ? clipboard.remove([item.id]) : undefined),
          ),
        ),
    },
  );
  return items;
}

/** 片段挪一格：按现在的顺序交换后整体重排 */
export function moveSnippet(list: ClipItem[], item: ClipItem, dir: -1 | 1): Promise<void> {
  const ids = list.map((i) => i.id);
  const from = ids.indexOf(item.id);
  const to = from + dir;
  if (from < 0 || to < 0 || to >= ids.length) return Promise.resolve();
  [ids[from], ids[to]] = [ids[to]!, ids[from]!];
  return clipboard.snippetReorder(ids);
}
