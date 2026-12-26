/** 设置页与录制栏共用。录制值来自后端，旧设置可能保存了不在预设里的时长。 */
export const videoQualityRange = { min: 10, max: 100, step: 5 };

export function videoLengthOptions(current: number, minutes: (count: number) => string) {
  const choices = new Set([60, 180, 300, 600, 1800, 3600, current]);
  return [...choices].sort((a, b) => a - b).map((s) => ({
    value: String(s),
    label: s % 60 === 0 ? minutes(s / 60) : [Math.floor(s / 60), s % 60].map((v) => String(v).padStart(2, '0')).join(':'),
  }));
}
