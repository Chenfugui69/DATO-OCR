// 打开麦克风 / 摄像头之前的检查：先要系统权限，摄像头再看看是不是真的出得来画面。
// 录制栏和设置页的开关共用。

import i18n from '@/i18n';
import { notify } from '@/ui/overlays';

import { record } from './ipc';
import type { CameraProbe, MediaKind } from './types';

/** 摄像头没有权限以外的问题该怎么说 */
const CAMERA_TROUBLE = { noDevice: 'record.cameraNoDevice', noPicture: 'record.cameraNoPicture' } as const;

/**
 * 能不能打开这个设备：没问过就弹系统授权框，摄像头再实际打开看一眼（看完就关）。
 * 不能用时提示一句原因并返回 false，调用方就别把开关打开。摄像头要几百毫秒到几秒。
 * `onTrouble`：没权限以外的原因也交给调用方（设置页写在开关下面，提示条一会儿就没了；有没有权限那边自己会查）
 */
export async function ensureMedia(kind: MediaKind, onTrouble?: (why: string) => void): Promise<boolean> {
  // 没权限时 Windows 会顺便打开系统设置里对应的那一页（提示里说的就是它）
  const access = await record.mediaRequest(kind).catch(() => 'denied' as const);
  let state: CameraProbe = access === 'granted' ? 'ready' : access === 'unsupported' ? 'noDevice' : 'denied';
  if (state === 'ready' && kind === 'camera') state = await record.cameraProbe().catch(() => 'noPicture' as const);
  if (state === 'ready') return true;
  const why =
    state === 'denied' || kind === 'microphone'
      ? i18n.t('settings.record.denied', { name: i18n.t(`settings.record.${kind}`) })
      : i18n.t(CAMERA_TROUBLE[state]);
  notify.error(why);
  if (state !== 'denied') onTrouble?.(why);
  return false;
}
