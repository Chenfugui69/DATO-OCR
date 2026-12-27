/**
 * 只把当前筛选下已加载的截图加入选择。保留手动选择的顺序，翻页后不自动追加。
 * Shift 连选从起点往终点数：往回选时圈里的数字也挨着走，下一次连选接着刚点的那张
 */
export function extendSelection(
  shots: readonly { id: number }[],
  picked: readonly number[],
  range?: { from: number | null; to: number },
) {
  const ids = shots.map((shot) => shot.id);
  const visible = new Set(ids);
  const result = new Set(picked.filter((id) => visible.has(id)));
  if (!range) {
    for (const id of ids) result.add(id);
  } else {
    const to = ids.indexOf(range.to);
    if (to < 0) return result;
    const from = range.from === null ? -1 : ids.indexOf(range.from);
    if (from < 0) result.add(range.to);
    else {
      const span = ids.slice(Math.min(from, to), Math.max(from, to) + 1);
      if (from > to) span.reverse();
      for (const id of span) result.add(id);
    }
  }
  return result;
}

type ShotKey = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'repeat' | 'isComposing'>;

/** Delete 只处理明确勾选的截图，不删除上次单击过的那一张。 */
export function shotShortcut(e: ShotKey, mac: boolean, picking: boolean, count: number) {
  if (e.repeat || e.isComposing || e.shiftKey || e.altKey || (e.metaKey && (!mac || e.ctrlKey))) return null;
  if (e.ctrlKey || e.metaKey) {
    if (e.key.toLowerCase() === 'a') return 'selectAll';
    if (count && e.key.toLowerCase() === 'c') return 'copy';
    if (count && e.metaKey && e.key === 'Backspace') return 'delete';
  } else {
    if (picking && e.key === 'Escape') return 'cancel';
    if (count && (e.key === 'Delete' || (mac && e.key === 'Backspace'))) return 'delete';
  }
  return null;
}
