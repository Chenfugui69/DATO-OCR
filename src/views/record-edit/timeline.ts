export type TrimRange = [number, number];

/** 整段不足 200ms 时保留整段，避免负数起点、结束时间越界传给 Rust。 */
export function moveTrimHandle(range: TrimRange, edge: 'in' | 'out', ms: number, duration: number): TrimRange {
  const [start, end] = range;
  const value = Math.min(duration, Math.max(0, Math.round(ms)));
  const minimum = Math.min(duration, 200);
  return edge === 'in' ? [Math.min(value, end - minimum), end] : [start, Math.max(value, start + minimum)];
}

/** 先在总时长上取整，避免出现 00:60.0。慢速导出时结果可以超过一小时。 */
export function editTime(ms: number): string {
  const tenths = Math.round(Math.max(ms, 0) / 100);
  const hours = Math.floor(tenths / 36_000);
  const minutes = Math.floor(tenths / 600) % 60;
  const seconds = Math.floor(tenths / 10) % 60;
  const parts = hours ? [hours, minutes, seconds] : [minutes, seconds];
  return `${parts.map((n) => String(n).padStart(2, '0')).join(':')}.${tenths % 10}`;
}
