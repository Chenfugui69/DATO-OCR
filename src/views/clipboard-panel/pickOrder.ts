/** Set 保留勾选顺序。列表只负责剔除已删除或不在当前结果里的卡片。 */
export function pickOrder(picked: ReadonlySet<number>, items: readonly { id: number }[]) {
  const order = new Map<number, number>();
  if (!picked.size) return order;
  const present = new Set(items.map(({ id }) => id));
  for (const id of picked) if (present.has(id)) order.set(id, order.size + 1);
  return order;
}

type Modifiers = Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey'>;

/** 卡片上的快捷提示和实际操作共用判断。Mac 同时接受 ⌘ 和 Control，Windows 键留给系统。 */
export function panelNumberMode(e: Modifiers, mac: boolean) {
  if (e.altKey || e.shiftKey) return null;
  if (e.metaKey) return mac && !e.ctrlKey ? 'toggle' : null;
  return e.ctrlKey ? 'toggle' : 'paste';
}

/** 数字对应当前结果的前九张，和已勾选的顺序无关。搜索框里的普通数字仍用于输入。 */
export function panelNumberShortcut(
  e: Modifiers & Pick<KeyboardEvent, 'key' | 'repeat'>,
  searching: boolean,
  mac: boolean,
) {
  const mode = panelNumberMode(e, mac);
  if (!/^[1-9]$/.test(e.key) || !mode || (searching && mode === 'paste')) return null;
  // 按住一个数字时也吃掉重复事件，避免连续勾选、取消，或松开 Ctrl 后意外粘贴。
  return { index: Number(e.key) - 1, action: e.repeat ? 'ignore' : mode } as const;
}
