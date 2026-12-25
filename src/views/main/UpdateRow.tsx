// 侧栏「多端同步」上面那一行：有新版本时才出现。灰底、不抢眼，点一下下载、再点一下重启。
// 想看更新了什么，去设置 › 更新和关于。显示不显示由后端算（status.sidebar）。

import { ArrowDownToLine, RotateCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import type { UpdateStatus } from '@/lib/types';
import { Spinner } from '@/ui/controls';

import { downloadUpdate, restartToUpdate } from './useUpdate';

export function UpdateRow({ status, onOpen }: { status: UpdateStatus | undefined; onOpen: () => void }) {
  const { t } = useTranslation();
  if (!status?.sidebar || !status.available) return null;
  const { phase, progress, manualReason, downloadError } = status;
  const version = status.available.version;
  const row = {
    // 自己换不了的（开发版、没拖进「应用程序」）：去设置里看原因和下载页
    available: { icon: <ArrowDownToLine size={16} strokeWidth={1.75} />, text: t('update.rowAvailable'), right: version, run: manualReason ? onOpen : downloadUpdate },
    // 点进去能看进度、能取消
    downloading: { icon: <Ring value={progress} />, text: t('update.rowDownloading'), right: progress == null ? '' : `${Math.floor(progress * 100)}%`, run: onOpen },
    failed: { icon: <RotateCw size={16} strokeWidth={1.75} />, text: t('update.rowFailed'), right: '', run: downloadUpdate },
    ready: { icon: <RotateCw size={16} strokeWidth={1.75} />, text: t('update.rowReady'), right: version, run: manualReason ? onOpen : () => void restartToUpdate() },
    applying: { icon: <Spinner size={16} />, text: t('update.rowApplying'), right: '', run: undefined },
    idle: null,
  }[phase];
  if (!row) return null;
  // 侧栏窄，放不下版本号、失败原因时，悬停能看到完整的
  const title = downloadError ?? (row.right ? `${row.text} ${row.right}` : row.text);
  return (
    <button type="button" className="sidebar__item sidebar__update" data-phase={phase} disabled={!row.run} title={title} onClick={row.run}>
      {row.icon}
      <span className="sidebar__fit">
        <span className="cn-truncate">{row.text}</span>
        {row.right && <span className="sidebar__key cn-numeric">{row.right}</span>}
      </span>
    </button>
  );
}

/** 下载进度的小圆环，和旁边的图标一样大。不知道总大小时停在一小段 */
function Ring({ value }: { value: number | null }) {
  const r = 6.25;
  const length = 2 * Math.PI * r;
  return (
    <svg width={16} height={16} viewBox="0 0 16 16" fill="none" strokeWidth={1.75} strokeLinecap="round" aria-hidden>
      <circle cx={8} cy={8} r={r} stroke="currentColor" opacity={0.22} />
      <circle
        cx={8}
        cy={8}
        r={r}
        stroke="currentColor"
        strokeDasharray={length}
        strokeDashoffset={length * (1 - Math.max(value ?? 0.12, 0.03))}
        transform="rotate(-90 8 8)"
      />
    </svg>
  );
}
