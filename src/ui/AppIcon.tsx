// 软件图标，画在界面里的那份（关于、引导页、Windows 侧栏、设置里的选择器）。
// 配色只有一处：src-tauri/icons/variants/variants.json，安装包、程序坞、任务栏的图也是照它生成的。

import { useId } from 'react';

import table from '../../src-tauri/icons/variants/variants.json';

import { useSettings } from '@/lib/settings';
import type { AppIconId } from '@/lib/types';

import { MARK_ROWS } from './BrandMark';

export type IconVariant = Exclude<AppIconId, 'default'>;

/** 有哪几款，顺序就是设置里显示的顺序 */
export const ICON_VARIANTS = table.variants.map((v) => v.id as IconVariant);
/** 安装包用的那款 */
export const DEFAULT_ICON = table.default as IconVariant;

/** 设置里存的值 → 实际是哪款 */
export function iconVariant(id: AppIconId | undefined): IconVariant {
  return !id || id === 'default' ? DEFAULT_ICON : id;
}

/** `variant` 不给就是用户在设置里选的那款 */
export function AppIcon({ size, variant }: { size: number; variant?: IconVariant }) {
  const settings = useSettings();
  const id = variant ?? iconVariant(settings?.appearance.appIcon);
  const look = table.variants.find((v) => v.id === id) ?? table.variants[0]!;
  // 一页里可能有好几个：渐变共用一个 id 的话，第一个被藏起来时别处的也跟着画不出来
  const uid = useId().replace(/:/g, '');
  const [plate, glow, dot] = [`plate-${uid}`, `glow-${uid}`, `dot-${uid}`];
  // 小了以后三行线会糊成一团，图形画大一点；黑、白两款的细边也画粗一点（都和 make-icons.mjs 里一样）
  const small = size <= 32;
  const scale = small ? 1.42 : 1.12;
  const edge = small ? 36 : 12;
  return (
    <svg className="app-icon" width={size} height={size} viewBox="32 32 960 960" aria-hidden>
      <defs>
        <linearGradient id={plate} x1="0.33" y1="0" x2="0.62" y2="1">
          {look.plate.map((color, i) => (
            <stop key={i} offset={i / (look.plate.length - 1)} stopColor={color} />
          ))}
        </linearGradient>
        {look.glow && (
          <radialGradient id={glow} gradientUnits="userSpaceOnUse" cx="300" cy="32" r="932">
            <stop offset="0" stopColor={look.glow.color} stopOpacity={look.glow.opacity} />
            <stop offset="1" stopColor={look.glow.color} stopOpacity="0" />
          </radialGradient>
        )}
        <linearGradient id={dot} gradientUnits="userSpaceOnUse" x1="0" y1="314" x2="0" y2="710">
          <stop offset="0" stopColor={look.dots[0]} />
          <stop offset="1" stopColor={look.dots[1]} />
        </linearGradient>
      </defs>
      {(look.glow ? [plate, glow] : [plate]).map((id) => (
        <rect key={id} x="32" y="32" width="960" height="960" rx="216" fill={`url(#${id})`} />
      ))}
      {look.edge && (
        <rect
          x={32 + edge / 2}
          y={32 + edge / 2}
          width={960 - edge}
          height={960 - edge}
          rx={216 - edge / 2}
          fill="none"
          stroke={look.edge.color}
          strokeOpacity={look.edge.opacity}
          strokeWidth={edge}
        />
      )}
      <g transform={`translate(512 512) scale(${scale}) translate(-516 -512)`}>
        {MARK_ROWS.map(([y, dots, end]) => (
          <g key={y}>
            {Array.from({ length: dots }, (_, i) => (
              <circle key={i} cx={272 + i * 104} cy={y} r={38} fill={`url(#${dot})`} />
            ))}
            <path d={`M ${272 + dots * 104} ${y} H ${end}`} stroke={look.line} strokeWidth={76} strokeLinecap="round" fill="none" />
          </g>
        ))}
      </g>
    </svg>
  );
}
