// 软件图标，画在界面里的那份（关于、引导页、Windows 侧栏、设置里的选择器）。
// 配色只有一处：src-tauri/icons/variants/variants.json，安装包、程序坞、任务栏的图也是照它生成的。

import { useId } from 'react';

import table from '../../src-tauri/icons/variants/variants.json';

import { useSettings } from '@/lib/settings';
import type { AppIconId } from '@/lib/types';

import { MARK_ROWS } from './BrandMark';

export type IconVariant = Exclude<AppIconId, 'default'>;

/** 设置里的显示与键盘导航顺序。variants 的顺序绑定了 Windows 快捷方式资源号。 */
export const ICON_VARIANTS = table.displayOrder as IconVariant[];
/** 安装包用的那款 */
export const DEFAULT_ICON = table.default as IconVariant;
const defaultLook = table.variants.find((v) => v.id === DEFAULT_ICON)!;

/** 设置里存的值 → 实际是哪款 */
export function iconVariant(id: AppIconId | undefined): IconVariant {
  return !id || id === 'default' ? DEFAULT_ICON : id;
}

/** `variant` 不给就是用户在设置里选的那款 */
export function AppIcon({ size, variant }: { size: number; variant?: IconVariant }) {
  const settings = useSettings();
  const id = variant ?? iconVariant(settings?.appearance.appIcon);
  const look = table.variants.find((v) => v.id === id) ?? defaultLook;
  // 一页里可能有好几个：渐变共用一个 id 的话，第一个被藏起来时别处的也跟着画不出来
  const uid = useId().replace(/:/g, '');
  const plate = `plate-${uid}`;
  const mark = `mark-${uid}`;
  const edge = size <= 32 ? 36 : 12;
  // 沿用 0.3.5 的留白，圆点和文字共享横向渐变。小图略微放大以保留点线间隙。
  const small = size <= 32 && look.id !== 'classic';
  const opacity = small || look.vertical ? table.smallDotOpacity : table.dotOpacity;
  const stops = look.plate.map((color, i) => <stop key={i} offset={i / (look.plate.length - 1)} stopColor={color} />);
  return (
    <svg className="app-icon" width={size} height={size} viewBox="32 32 960 960" aria-hidden>
      <defs>
        {look.vertical ? (
          <linearGradient id={plate} x1="0" y1="0" x2="0" y2="1">
            {stops}
          </linearGradient>
        ) : (
          <radialGradient id={plate} cx="0.3" cy="0.15" r="1.1">
            {stops}
          </radialGradient>
        )}
        <linearGradient id={mark} gradientUnits="userSpaceOnUse" x1="232" y1="0" x2="800" y2="0">
          <stop offset="0" stopColor={look.mark[0]} />
          <stop offset="1" stopColor={look.mark[1]} />
        </linearGradient>
      </defs>
      <rect x="32" y="32" width="960" height="960" rx="216" fill={`url(#${plate})`} />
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
      <g transform={small ? 'translate(512 512) scale(1.2) translate(-516 -512)' : undefined} fill={`url(#${mark})`}>
        {MARK_ROWS.map(([y, dots, end]) => (
          <g key={y}>
            {Array.from({ length: dots }, (_, i) => (
              <circle key={i} cx={272 + i * 104} cy={y} r={38} opacity={opacity[i]} />
            ))}
            <path d={`M ${272 + dots * 104} ${y} H ${end}`} stroke={`url(#${mark})`} strokeWidth={76} strokeLinecap="round" fill="none" />
          </g>
        ))}
      </g>
    </svg>
  );
}
