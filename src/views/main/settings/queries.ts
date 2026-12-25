// 好几个分类都要查的状态。写在一起，查询的名字和刷新的条件才不会各写各的。

import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useEffect } from 'react';

import { useEvent } from '@/lib/events';
import { record, system } from '@/lib/ipc';

/**
 * 版本、数据和保存位置、识字引擎的状态。
 *
 * 每次打开都重新查，不用几秒前的旧结果：引擎正在下载时切到别的分类，下完的那条事件没人接，
 * 回来还拿旧的就会一直停在「正在下载」。
 */
const APP_INFO = { queryKey: ['app-info'], queryFn: system.appInfo, gcTime: Infinity };
export const useAppInfo = () => useQuery({ ...APP_INFO, refetchOnMount: 'always' });

/** macOS 的几项系统权限（别的平台都是 null）。用户去系统设置里改完回来时窗口重新获得焦点，顺带重查一次 */
const PERMISSIONS = { queryKey: ['permissions'], queryFn: system.permissions, gcTime: Infinity };
export const usePermissions = () => useQuery({ ...PERMISSIONS, refetchOnWindowFocus: true });

/**
 * 打开设置时先查好这两样（查过就不再查）。版本那一条要把数据文件夹整个数一遍大小，东西多时要等一会儿：
 * 等点到截图、文字识别、存储那几类才查的话，路径和说明晚一步冒出来，把下面的往下顶
 */
export function useSettingsPrefetch() {
  const qc = useQueryClient();
  useEffect(() => {
    void qc.prefetchQuery({ ...APP_INFO, staleTime: Infinity });
    void qc.prefetchQuery({ ...PERMISSIONS, staleTime: Infinity });
  }, [qc]);
}

/**
 * 每个全局快捷键注册上没有。改了键、录制框出来时占不上，后端重新注册完会报过来，不用猜多久之后再查。
 * 页面没开着时报的收不到，所以每次打开都重新查
 */
export function useHotkeys() {
  const qc = useQueryClient();
  useEvent('hotkeys-status', (all) => qc.setQueryData(['hotkeys'], all));
  return useQuery({ queryKey: ['hotkeys'], queryFn: system.hotkeys, refetchOnMount: 'always' });
}

/** 麦克风、摄像头的权限 */
export const useMediaAccess = () =>
  useQuery({
    queryKey: ['media-access'],
    queryFn: async () => ({ microphone: await record.mediaAccess('microphone'), camera: await record.mediaAccess('camera') }),
    refetchOnWindowFocus: true,
  });
