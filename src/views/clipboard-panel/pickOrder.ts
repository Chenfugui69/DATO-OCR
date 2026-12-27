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

/**
 * 数字对应当前结果的前九张，和已勾选的顺序无关。搜索框里的普通数字仍用于输入。
 * 法语这类键盘数字要按 Shift 才打得出来：打出来的是数字就算；按着 ⌘ / Ctrl 时打不出数字，改看按的是哪个键。
 * 不按 ⌘ / Ctrl 时不看键的位置：那排键上是 & é " è，用户在打字，要留给搜索框。
 */
export function panelNumberShortcut(
  e: Modifiers & Pick<KeyboardEvent, 'key' | 'repeat'> & Partial<Pick<KeyboardEvent, 'code'>>,
  searching: boolean,
  mac: boolean,
) {
  const typed = /^[1-9]$/.exec(e.key)?.[0];
  const shiftOnly = e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey;
  const mode = shiftOnly && typed ? 'paste' : panelNumberMode(e, mac);
  const digit = typed ?? (mode === 'toggle' ? /^Digit([1-9])$/.exec(e.code ?? '')?.[1] : undefined);
  if (!digit || !mode || (searching && mode === 'paste')) return null;
  // 按住一个数字时也吃掉重复事件，避免连续勾选、取消，或松开 Ctrl 后意外粘贴。
  return { index: Number(digit) - 1, action: e.repeat ? 'ignore' : mode } as const;
}
