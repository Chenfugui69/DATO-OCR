// 隐藏内容（密码管理器复制的、设置是"隐藏保护"）的打码显示：平时只画一排圆点和"隐藏内容"，
// 按住眼睛按钮才显示原文，松开就又盖上。粘贴、拖拽照常是原文（打码只在显示上）。
// 剪贴板面板的卡片、预览，主窗口的列表和详情都用它。

import clsx from 'clsx';
import { Eye, LockKeyhole } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import './extras.css';

const DOTS = '••••••••';

/** 盖住时卡片 / 行里画的东西 */
export function ConcealedBody({ variant }: { variant: 'card' | 'row' | 'line' | 'detail' }) {
  const { t } = useTranslation();
  return (
    <span className={clsx('concealed', `concealed--${variant}`)}>
      <LockKeyhole size={variant === 'card' || variant === 'detail' ? 18 : 13} strokeWidth={1.8} />
      <span className="concealed__dots cn-mono">{DOTS}</span>
      {variant !== 'line' && <span className="concealed__label">{t('clip.concealed')}</span>}
    </span>
  );
}

/**
 * 按住才显示的眼睛按钮。按下时抓住指针（拖出按钮外再松开也收得到），松开 / 取消就盖回去。
 * 自己吃掉按下、点击、双击：不能冒到卡片上变成选中、粘贴、开始拖动
 */
export function RevealButton({ onReveal, className, size = 15 }: { onReveal: (shown: boolean) => void; className?: string; size?: number }) {
  const { t } = useTranslation();
  const stop = (e: React.SyntheticEvent) => e.stopPropagation();
  return (
    <button
      type="button"
      className={clsx('concealed__eye', className)}
      title={t('clip.concealedReveal')}
      aria-label={t('clip.concealedReveal')}
      onPointerDown={(e) => {
        e.stopPropagation();
        if (e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        onReveal(true);
      }}
      onPointerUp={() => onReveal(false)}
      onPointerCancel={() => onReveal(false)}
      onLostPointerCapture={() => onReveal(false)}
      onMouseDown={stop}
      onClick={stop}
      onDoubleClick={stop}
      onContextMenu={stop}
    >
      <Eye size={size} strokeWidth={1.8} />
    </button>
  );
}

/** 一段可能要打码的文字（预览、详情）：盖着时是圆点 + 眼睛，按住眼睛显示原文 */
export function MaybeConcealed({ concealed, children, variant = 'detail' }: { concealed: boolean; children: React.ReactNode; variant?: 'detail' | 'line' }) {
  const [shown, setShown] = useState(false);
  if (!concealed) return <>{children}</>;
  return (
    <span className={clsx('concealed-wrap', `concealed-wrap--${variant}`)}>
      {shown ? <span className="concealed-wrap__text">{children}</span> : <ConcealedBody variant={variant} />}
      <RevealButton onReveal={setShown} size={variant === 'line' ? 13 : 15} />
    </span>
  );
}
