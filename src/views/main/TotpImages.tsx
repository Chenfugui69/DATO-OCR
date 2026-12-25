// 两步验证页：从图片里认二维码。拖进来、「选择图片…」、粘贴，三个入口走一条路。
//
// 图片和文件路径不经过页面：拖进来的由后端的窗口事件记下，选文件框在后端弹，剪贴板也是后端读；
// 页面只知道有几张、认出了哪些名字，和拿去添加的编号。

import './ocrBatch.css';

import { Image as ImageIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { totp } from '@/lib/ipc';
import { isMac } from '@/lib/platform';
import type { OtpFailed, OtpFound } from '@/lib/types';
import { Icon, Spinner } from '@/ui/controls';
import { notify } from '@/ui/overlays';

/** 和后端 `images::MAX_IMAGES` 一样 */
const MAX_IMAGES = 30;

/** 盖在上面的提示：正拖着（其中几张图片）/ 正在认。`late`：不是拖进来的，慢了才显示，免得闪一下 */
export type Hint = { kind: 'drag'; images: number } | { kind: 'reading'; late: boolean };

export function useTotpImages({
  token,
  blocked,
  onFound,
}: {
  /** 确认框还开着：再拿来的并进这一份 */
  token: string | null;
  /** 开着别的弹窗、正在扫屏幕：这时候不收 */
  blocked: boolean;
  onFound: (found: OtpFound) => void;
}): { hint: Hint | null; pick: () => void } {
  const { t } = useTranslation();
  const [hint, setHint] = useState<Hint | null>(null);
  const latest = useRef({ token, blocked, onFound });
  latest.current = { token, blocked, onFound };
  /** 正在认、选文件框正开着 */
  const busy = useRef(false);
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => void (here.current = false);
  }, []);

  /** 认一轮。认完时已经离开这一页了：没人看得到确认框，扫到的密钥马上丢掉 */
  const read = async (ask: (token: string | null) => Promise<OtpFound | null>, late: boolean) => {
    if (busy.current) return;
    busy.current = true;
    setHint({ kind: 'reading', late });
    try {
      const found = await ask(latest.current.token);
      if (here.current) {
        if (found) latest.current.onFound(found);
        else notify.info(t('totp.pasteNone'));
      } else if (found?.scan) await totp.forget(found.scan.token);
    } catch (err) {
      notify.error(err);
    } finally {
      busy.current = false;
      setHint(null);
    }
  };

  const pick = async () => {
    if (busy.current) return;
    busy.current = true;
    const picked = await totp.pickImages().catch((err: unknown) => (notify.error(err), false));
    busy.current = false;
    if (picked) await read(totp.readImages, true);
  };

  useEvent('totp-drag', (d) => {
    if (busy.current) return;
    // 拖的是选中的文字之类：和这里无关，什么都不显示
    if (d.kind === 'leave' || d.files === 0 || latest.current.blocked) setHint(null);
    else if (d.kind === 'enter') setHint({ kind: 'drag', images: d.images });
    else if (d.images > 0) void read(totp.readImages, false);
    else {
      setHint(null);
      notify.info(t('totp.dropNone'));
    }
  });

  // ⌘V / Ctrl+V。听按键不听 paste 事件：焦点不在输入框里时，macOS 的 WebKit 不一定给这个事件
  const readRef = useRef(read);
  readRef.current = read;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const paste = e.key.toLowerCase() === 'v' && (isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey) && !e.shiftKey && !e.altKey;
      if (!paste || e.repeat || e.defaultPrevented || latest.current.blocked) return;
      const at = e.target instanceof Element ? e.target : null;
      // 在输入框里是贴文字；焦点在别的弹窗、菜单里时，那一层正等着用户回答
      if (at?.closest('input, textarea, [contenteditable]') || at?.closest('[role="dialog"], [role="menu"]')?.matches(':not(.totp-dialog)')) return;
      e.preventDefault();
      void readRef.current(totp.pasteImages, true);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  return { hint, pick: () => void pick() };
}

/** 盖在页面（或确认框）上的提示，样子和识字记录页拖文件时一样。不挡松手：事件是窗口层面收的 */
export function ImagesHint({ hint }: { hint: Hint | null }) {
  const { t } = useTranslation();
  if (!hint) return null;
  const reading = hint.kind === 'reading';
  const none = !reading && hint.images === 0;
  return (
    <div className="ocr-batch-drop totp-drop" role="status" data-empty={none} data-reading={reading || undefined} data-late={(reading && hint.late) || undefined}>
      {reading ? <Spinner size={22} /> : <Icon icon={ImageIcon} size={28} />}
      <div className="ocr-batch-drop__title">{t(reading ? 'totp.reading' : none ? 'totp.dropNone' : 'totp.dropTitle')}</div>
      {!reading && !none && <div className="ocr-batch-drop__sub">{t('totp.dropCount', { count: hint.images })}</div>}
    </div>
  );
}

/** 为什么没认出来，一句话 */
export function useWhy(): (why: OtpFailed['why']) => string {
  const { t } = useTranslation();
  return (why) => t(`totp.why.${why}`, { max: MAX_IMAGES });
}

/** 没认出来的几张：文件名和原因 */
export function FailedList({ failed }: { failed: OtpFailed[] }) {
  const { t } = useTranslation();
  const why = useWhy();
  return failed.map((f, i) => <p key={i}>{f.name ? t('totp.skippedOne', { name: f.name, reason: why(f.why) }) : why(f.why)}</p>);
}
