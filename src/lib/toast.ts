/** 提示停留多久：报错要读得完，长的多留一会儿（3–6 秒），其他 1.5 秒；
 *  带按钮的要留出移过去点的时间（至少 8 秒，鼠标停在上面时不走，见 ToastView） */
export function toastStay(kind: 'success' | 'error' | 'info', message: string, hasAction = false): number {
  if (hasAction) return Math.max(8000, 1500 + message.length * 80);
  if (kind !== 'error') return 1500;
  return Math.min(6000, Math.max(3000, 1500 + message.length * 80));
}
