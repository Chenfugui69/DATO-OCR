// 设置 → AI：编辑一条快捷提问，或者系统提示词（没有名字那一栏）。移开就存。

import { useRef } from 'react';
import { useTranslation } from 'react-i18next';

import { Button, TextField } from '@/ui/controls';

import { Field } from '../serviceParts';
import { SettingsDialog } from '../settingsParts';

export function PromptDialog({
  title,
  label,
  prompt,
  note,
  isNew,
  onSave,
  onClose,
  onRemove,
  returnTo,
}: {
  title: string;
  /** 快捷提问的名字；系统提示词没有 */
  label?: string;
  prompt: string;
  note?: string;
  /** 刚加的：光标放在名字上、整个选中，直接打字就换掉「新提问」 */
  isNew?: boolean;
  onSave: (patch: { label?: string; prompt?: string }) => void;
  onClose: () => void;
  onRemove?: () => void;
  returnTo?: () => HTMLElement | null | undefined;
}) {
  const { t } = useTranslation();
  const name = useRef<HTMLInputElement>(null);
  const text = useRef<HTMLTextAreaElement>(null);
  const area = (
    <textarea
      ref={text}
      className="cn-textarea svc-prompt"
      rows={8}
      defaultValue={prompt}
      aria-label={label === undefined ? title : t('settings.ai.promptText')}
      onBlur={(e) => e.target.value !== prompt && onSave({ prompt: e.target.value })}
    />
  );
  return (
    <SettingsDialog
      open
      onClose={onClose}
      title={title}
      initialFocus={isNew ? name : label === undefined ? text : undefined}
      returnTo={returnTo}
      footer={
        onRemove && (
          <Button className="set-danger" onClick={onRemove}>
            {t('settings.ai.removePrompt')}
          </Button>
        )
      }
    >
      {label === undefined ? (
        <>
          {area}
          {note && <p className="svc-prompt__note">{note}</p>}
        </>
      ) : (
        <>
          <Field label={t('settings.ai.name')}>
            <TextField
              ref={name}
              defaultValue={label}
              aria-label={t('settings.ai.name')}
              onFocus={(e) => isNew && e.target.value === label && e.target.select()}
              onBlur={(e) => {
                const next = e.target.value.trim();
                if (!next) e.target.value = label;
                else if (next !== label) onSave({ label: next });
              }}
            />
          </Field>
          <Field label={t('settings.ai.promptText')} note={note}>
            {area}
          </Field>
        </>
      )}
    </SettingsDialog>
  );
}
