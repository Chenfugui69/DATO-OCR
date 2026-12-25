// 更新的状态和「重启更新」这个动作。侧栏那一行（UpdateRow）、设置里的更新和关于（UpdateSection）共用。

import { useQuery, useQueryClient } from '@tanstack/react-query';

import i18n from '@/i18n';
import { useEvent } from '@/lib/events';
import { update } from '@/lib/ipc';
import { useSettings } from '@/lib/settings';
import { confirmDialog, notify } from '@/ui/overlays';

/** 一处查询，后端推事件时直接替换。`fresh` = 有新版本、且用户没选「不显示更新提示」 */
export function useUpdate() {
  const qc = useQueryClient();
  const settings = useSettings();
  const q = useQuery({ queryKey: ['update-status'], queryFn: update.status });
  useEvent('update-status', (s) => qc.setQueryData(['update-status'], s));
  const status = q.data;
  const fresh = !!status?.available && status.available.version !== settings?.update.skippedVersion;
  return { status, fresh };
}

/** 开始下载（失败后重试也是它） */
export function downloadUpdate() {
  update.download().catch(notify.error);
}

/**
 * 换成新版本并重开。手上有活时后端会挡住：正在录屏这种要等做完再点一次（不会过一会儿自己重启）；
 * 编辑窗口开着这种把会丢什么列出来，点头了才继续。
 */
export async function restartToUpdate(force = false): Promise<void> {
  try {
    const { blocked } = await update.restart(force);
    if (!blocked) return;
    if (blocked.kind === 'busy') {
      notify.info(i18n.t('update.busy', { what: blocked.what }));
      return;
    }
    const go = await confirmDialog({
      title: i18n.t('update.unsavedTitle'),
      body: blocked.what,
      confirmLabel: i18n.t('update.restartAnyway'),
      danger: true,
    });
    if (go) await restartToUpdate(true);
  } catch (err) {
    notify.error(err);
  }
}
