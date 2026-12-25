// 屏幕右下角的轻提示窗口（规格 06 §4.7）：鼠标穿透、不抢焦点、不进通知中心。
// 多个提示垂直堆叠，新的在下方；全部消失后把窗口藏起来。
// 有的提示带一个按钮（去授权、重试……，做什么由后端的 `ToastAction` 决定）：窗口平时整个穿透，
// 这里把带按钮的那几条占的区域报给后端，鼠标移进这块时后端才关掉穿透，按钮点得到。

import clsx from 'clsx';
import { CheckCircle2, Info, XCircle } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useEvent } from '@/lib/events';
import { system } from '@/lib/ipc';
import type { ToastPayload } from '@/lib/types';
import { toastStay } from '@/lib/toast';
import { Button, Icon } from '@/ui/controls';

interface Item extends ToastPayload {
  id: number;
  leaving: boolean;
}

const icons = { success: CheckCircle2, error: XCircle, info: Info };
/** 鼠标离开带按钮的提示后再留多久 */
const LINGER_MS = 2000;

export default function ToastView() {
  const { t } = useTranslation();
  const [items, setItems] = useState<Item[]>([]);
  const seq = useRef(0);
  const timers = useRef(new Map<number, number>());
  const stackRef = useRef<HTMLDivElement>(null);
  const lastHit = useRef<string>('null');

  const dismiss = (id: number) => {
    timers.current.delete(id);
    setItems((list) => list.map((i) => (i.id === id ? { ...i, leaving: true } : i)));
    window.setTimeout(() => setItems((list) => list.filter((i) => i.id !== id)), 170);
  };
  const schedule = (id: number, ms: number) => {
    window.clearTimeout(timers.current.get(id));
    timers.current.set(id, window.setTimeout(() => dismiss(id), ms));
  };

  useEvent('toast', (p) => {
    const id = ++seq.current;
    setItems((list) => [...list.filter((i) => !i.leaving).slice(-2), { ...p, id, leaving: false }]);
    schedule(id, toastStay(p.kind, p.message, p.action != null));
  });

  useEffect(() => {
    if (items.length === 0 && seq.current > 0) void system.hideToast();
  }, [items.length]);

  // 带按钮的提示占的区域（几条合成一个外框）报给后端；进场动画有位移，动画结束后再量一次
  useLayoutEffect(() => {
    const report = () => {
      const els = stackRef.current?.querySelectorAll<HTMLElement>('[data-action]:not([data-leaving])') ?? [];
      let rect: [number, number, number, number] | null = null;
      if (els.length > 0) {
        let [l, tp, r, b] = [Infinity, Infinity, -Infinity, -Infinity];
        els.forEach((el) => {
          const bb = el.getBoundingClientRect();
          l = Math.min(l, bb.left);
          tp = Math.min(tp, bb.top);
          r = Math.max(r, bb.right);
          b = Math.max(b, bb.bottom);
        });
        rect = [l - 4, tp - 4, r - l + 8, b - tp + 8];
      }
      const key = JSON.stringify(rect);
      if (key === lastHit.current) return;
      lastHit.current = key;
      void system.toastHitArea(rect).catch(() => {});
    };
    report();
    const later = window.setTimeout(report, 260);
    return () => window.clearTimeout(later);
  }, [items]);

  const run = (item: Item) => {
    if (!item.action) return;
    void system.runToastAction(item.action).catch(() => {});
    window.clearTimeout(timers.current.get(item.id));
    dismiss(item.id);
  };

  return (
    <div className="toast-stack" ref={stackRef}>
      {items.map((item) => (
        <div
          key={item.id}
          className={clsx('cn-toast', `cn-toast--${item.kind}`)}
          data-leaving={item.leaving || undefined}
          data-action={item.action ?? undefined}
          // 鼠标停在带按钮的提示上时别让它自己消失（读字、找按钮），移开后再留一会儿
          onMouseEnter={item.action ? () => window.clearTimeout(timers.current.get(item.id)) : undefined}
          onMouseLeave={item.action && !item.leaving ? () => schedule(item.id, LINGER_MS) : undefined}
        >
          <Icon icon={icons[item.kind]} size={16} />
          <span className="toast-stack__text">{item.message}</span>
          {item.action && (
            <Button size="sm" className="toast-stack__action" onClick={() => run(item)}>
              {t(`toastAction.${item.action}`)}
            </Button>
          )}
        </div>
      ))}
      <style>{`
        html[data-view='toast'], html[data-view='toast'] body { background: transparent !important; }
        .toast-stack { position: fixed; right: 8px; bottom: 8px; left: 8px; display: flex; flex-direction: column; align-items: flex-end; gap: 8px; }
        /* 窗口四周只留了 8：大阴影会被窗口边切出一条直线，用轻的那档。再描一圈很淡的亮边，压在深色画面上也看得出轮廓 */
        .toast-stack .cn-toast { box-shadow: var(--cn-shadow-thumb), 0 0 0 0.5px color-mix(in srgb, var(--cn-label-on-inverse) 24%, transparent); }
        /* 报错里常带路径、网址，中间没有空格也要能折行，不然会伸到按钮底下 */
        .toast-stack__text { flex: 1; min-width: 0; overflow-wrap: anywhere; }
        /* 带按钮的那条：外框上下收紧，高度和不带按钮的一样；收掉的 4 补在字上，写了好几行时字不会贴着边 */
        .toast-stack .cn-toast[data-action] { padding: 6px 6px 6px 14px; }
        .toast-stack .cn-toast[data-action] .toast-stack__text { padding: 4px 0; }
        .toast-stack .toast-stack__action { flex: none; margin-left: 4px; border-radius: var(--cn-radius-full);
          background: color-mix(in srgb, var(--cn-label-on-inverse) 16%, transparent); color: var(--cn-label-on-inverse); }
        .toast-stack .toast-stack__action:hover:not(:disabled) { background: color-mix(in srgb, var(--cn-label-on-inverse) 26%, transparent); }
      `}</style>
    </div>
  );
}
