// 两步验证码怎么显示：当前的码（只问正看着的那几条，到点自己换）和倒计时的细环。

import { useEffect, useState, type CSSProperties, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import { totp } from '@/lib/ipc';
import type { TotpCode } from '@/lib/types';
import { CodeStar } from '@/ui/CodeStar';
import { notify } from '@/ui/overlays';

import { ENDING_SECS, halves, leftOf } from './totpText';

/** 没要到验证码，隔多久再试 */
const RETRY_MS = 5000;

/**
 * 这几条（用户点开的）的当前验证码。到点就去要下一个，拿到之前一直显示旧的，不会闪一下空白。
 * 页面看不见时停；再看见时先重新要一遍，电脑睡醒后也不会还停在几小时前的码上。
 */
export function useTotpCodes(ids: readonly number[]): ReadonlyMap<number, TotpCode> {
  const [codes, setCodes] = useState<ReadonlyMap<number, TotpCode>>(new Map());
  const key = ids.join(',');
  useEffect(() => {
    const wanted = key ? key.split(',').map(Number) : [];
    if (!wanted.length) {
      setCodes(new Map());
      return;
    }
    let timer = 0;
    let live = true;
    /** 连着要不到只提示第一次 */
    let told = false;
    const pull = async () => {
      window.clearTimeout(timer);
      if (document.hidden) return;
      const list = await totp.codes(wanted).catch((err: unknown) => {
        if (live && !told) notify.error(err);
        told = true;
        return null;
      });
      if (!live) return;
      if (!list) {
        // 没要到：旧的可能已经过期，盖上，不让人照着抄；过几秒再试
        setCodes(new Map());
        window.clearTimeout(timer);
        timer = window.setTimeout(() => void pull(), RETRY_MS);
        return;
      }
      told = false;
      setCodes(new Map(list.map((c) => [c.id, c])));
      const until = Math.min(...list.map((c) => c.validUntilMs ?? Infinity));
      // 多等几毫秒：定时器可能早到一点点，早了拿回来的还是旧的。最多等一分钟：用户改了电脑时间也能跟上
      window.clearTimeout(timer);
      if (Number.isFinite(until)) timer = window.setTimeout(() => void pull(), Math.min(60_000, Math.max(0, until - Date.now()) + 20));
    };
    const seen = () => void pull();
    void pull();
    document.addEventListener('visibilitychange', seen);
    return () => {
      live = false;
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', seen);
    };
  }, [key]);
  return codes;
}

/** 一秒走几下。环一共 50 像素长、半分钟走完，一下还不到半个像素，看着就是连着走的；
 *  用动画的话每一帧都要重画，列表开着就一直占着 CPU */
const TICK_MS = 250;

/**
 * 让 `root` 里所有的 [`Ring`] 走起来。直接改 DOM，不进 React：列表不会每秒重新渲染几次。
 * 页面看不见时停。
 */
export function useRings(root: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    let timer = 0;
    const tick = () => {
      const now = Date.now();
      root.current?.querySelectorAll<HTMLElement>('[data-ring]').forEach((el) => {
        const period = Number(el.dataset.ring);
        const left = leftOf(period, now);
        // 写在会动的那一圈自己身上，不写在整行上：这个值会往下传，写在行上的话，一秒四次、每次整行的字和按钮
        // 都要重算样式，四十个账号就要占掉一成 CPU，滚动也跟着掉帧
        const bar = el.querySelector<SVGElement>('.totp-ring circle + circle') ?? el;
        bar.style.setProperty('--left', left.toFixed(4));
        el.toggleAttribute('data-ending', left * period <= ENDING_SECS);
      });
    };
    const start = () => {
      window.clearInterval(timer);
      if (document.hidden) return;
      tick();
      timer = window.setInterval(tick, TICK_MS);
    };
    start();
    document.addEventListener('visibilitychange', start);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', start);
    };
  }, [root]);
}

/** 验证码：中间空一格，没给 `code` 就是盖着的星号。两半分开放，盖着和点开一样宽 */
export function Digits({ code, digits }: { code?: string; digits: number }) {
  const { t } = useTranslation();
  return (
    <span className="totp-digits" style={{ '--n': digits } as CSSProperties} data-covered={!code || undefined} role="text" aria-label={code ?? t('totp.covered')}>
      {halves(code ?? '*'.repeat(digits)).map((half, i) => (
        <span key={i}>{code ? half : [...half].map((_, at) => <i key={at}><CodeStar /></i>)}</span>
      ))}
    </span>
  );
}

/** 还剩多久的细环。套在验证码外面的那个元素上标 `data-ring`，环和字一起跟着变（快换了时字变淡） */
export function Ring({ size = 18 }: { size?: number }) {
  return (
    <svg className="totp-ring" width={size} height={size} viewBox="0 0 18 18" aria-hidden>
      <circle cx="9" cy="9" r="7" />
      <circle cx="9" cy="9" r="7" />
    </svg>
  );
}

/** `data-ring` 的初始样子也算好：第一下还没走到时不会先画一个满的环 */
export function ringProps(period: number) {
  const left = leftOf(period, Date.now());
  return { 'data-ring': period, style: { '--left': left.toFixed(4) } as CSSProperties, 'data-ending': left * period <= ENDING_SECS ? '' : undefined };
}
