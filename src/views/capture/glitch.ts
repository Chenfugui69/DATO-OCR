// 「记录现场」：截图时画面被一块东西挡住这类偶发问题，等说清楚再去复现往往就没了。
// 出现的当下按 Ctrl / ⌘ + Shift + D：把屏幕此刻真实的样子、截图开始时冻结的画面、
// 遮罩里大块的元素都存进日志文件夹，只留在本机。

import i18n from '@/i18n';
import { capture } from '@/lib/ipc';
import { notify } from '@/ui/overlays';

import { get } from './store';

/** 盖住屏幕多大一块才算"大块" */
const BIG = 0.04;

/** 遮罩里大块的、看得见的元素：谁、在哪、什么颜色 */
function bigElements(): string[] {
  const total = window.innerWidth * window.innerHeight;
  const out: string[] = [];
  for (const el of document.body.querySelectorAll<HTMLElement | SVGElement>('*')) {
    const r = el.getBoundingClientRect();
    if (r.width * r.height < total * BIG) continue;
    const css = getComputedStyle(el);
    if (css.visibility === 'hidden' || css.display === 'none') continue;
    const look = [
      css.backgroundColor !== 'rgba(0, 0, 0, 0)' && `bg=${css.backgroundColor}`,
      css.backgroundImage !== 'none' && 'bg-image',
      css.backdropFilter && css.backdropFilter !== 'none' && `backdrop=${css.backdropFilter}`,
      css.opacity !== '1' && `opacity=${css.opacity}`,
      css.transform !== 'none' && `transform=${css.transform}`,
    ].filter(Boolean);
    const box = [r.x, r.y, r.width, r.height].map(Math.round).join(',');
    out.push(`${el.tagName.toLowerCase()}.${el.getAttribute('class') ?? ''} [${box}] ${look.join(' ')}`);
    if (out.length >= 60) break;
  }
  return out;
}

export async function recordGlitch(monitorId: number): Promise<void> {
  const st = get();
  if (!st.session) return;
  const state = [
    `phase=${st.phase} intent=${st.session.intent} tool=${st.tool ?? '-'}`,
    `viewport=${window.innerWidth}x${window.innerHeight} dpr=${window.devicePixelRatio} visible=${document.visibilityState}`,
    `cursor=${JSON.stringify(st.cursor)} hover=${JSON.stringify(st.hover)} selection=${JSON.stringify(st.selection)}`,
    `codes=${st.codes?.length ?? 0} structured=${st.structured?.status ?? '-'} translating=${!!st.trLoading}`,
    ...bigElements(),
  ].join('\n');
  try {
    const name = await capture.recordGlitch(st.session.sessionId, monitorId, state);
    notify.success(i18n.t('capture.glitchSaved', { name }));
  } catch (err) {
    notify.error(err);
  }
}
