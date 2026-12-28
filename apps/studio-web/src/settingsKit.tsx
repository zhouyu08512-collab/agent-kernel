import React, { useId, useRef, useState } from "react";
import { PopPanel } from "./PopPanel";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { type SectionId, sectionTitle } from "./settingsIndex.ts";
import { describeError } from "./store";
import { useText } from "./usePrefs.ts";

// RATIONALE: a search result can point at a whole group or at one row, so both carry the same anchor.
export function Section({
  id,
  title,
  note,
  actions,
  children
}: {
  id?: SectionId;
  title?: Message;
  note?: React.ReactNode;
  actions?: React.ReactNode;
  children: React.ReactNode;
}): React.ReactElement {
  const { t } = useText();
  const own = useId();
  const anchor = id ? `set-${id}` : own;
  const shown = title ?? (id && sectionTitle(id));
  return (
    <section id={anchor} data-anchor={id} className="set-section" aria-labelledby={`${anchor}-title`}>
      <header className="set-section-head">
        <h2 id={`${anchor}-title`} tabIndex={-1}>
          {shown && t(shown)}
        </h2>
        {actions && <div className="set-section-actions">{actions}</div>}
        {note && <p className="note">{note}</p>}
      </header>
      <div className="set-rows">{children}</div>
    </section>
  );
}

export function Row({
  anchor,
  title,
  hint,
  lead,
  wide,
  children
}: {
  anchor?: SectionId;
  title?: React.ReactNode;
  hint?: React.ReactNode;
  lead?: React.ReactNode;
  wide?: boolean;
  children?: React.ReactNode;
}): React.ReactElement {
  const { t } = useText();
  const id = anchor && `set-${anchor}`;
  return (
    <div id={id} data-anchor={anchor} className={wide ? "set-row set-row-wide" : "set-row"}>
      {lead}
      <div className="set-row-text">
        {anchor ? (
          <h3 id={`${id}-title`} tabIndex={-1} className="set-row-title">
            {title ?? t(sectionTitle(anchor))}
          </h3>
        ) : (
          <div className="set-row-title">{title}</div>
        )}
        {hint && <div className="note">{hint}</div>}
      </div>
      {children && <div className="set-row-control">{children}</div>}
    </div>
  );
}

export function Choice<T extends string | number>({
  label,
  name,
  value,
  options,
  separate,
  onChange
}: {
  label: string;
  name?: string;
  separate?: boolean;
  value: T;
  options: ReadonlyArray<{ value: T; label: React.ReactNode }>;
  onChange: (value: T) => void;
}): React.ReactElement {
  return (
    <div className={separate ? "set-choice set-choice-separate" : "set-choice"} role="radiogroup" aria-label={label}>
      {options.map((option) => (
        <label key={option.value}>
          <input
            type="radio"
            name={name ?? label}
            checked={option.value === value}
            onChange={() => onChange(option.value)}
          />
          <span>{option.label}</span>
        </label>
      ))}
    </div>
  );
}

export function Switch({
  label,
  checked,
  disabled,
  onChange
}: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}): React.ReactElement {
  return (
    <input
      type="checkbox"
      role="switch"
      className="set-switch"
      aria-label={label}
      checked={checked}
      disabled={disabled}
      onChange={(e) => onChange(e.target.checked)}
    />
  );
}

export function ConfirmButton({
  label,
  confirmLabel,
  disabled,
  onConfirm
}: {
  label: Message;
  confirmLabel: string;
  disabled?: boolean;
  onConfirm: () => void;
}): React.ReactElement {
  const { t } = useText();
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <button type="button" className="btn-mini" disabled={disabled} onClick={() => setAsking(true)}>
        {t(label)}
      </button>
    );
  }
  return (
    <>
      <button
        type="button"
        className="btn-mini set-danger"
        autoFocus
        onClick={() => {
          setAsking(false);
          onConfirm();
        }}
      >
        {confirmLabel}
      </button>
      <button type="button" className="btn-mini" onClick={() => setAsking(false)}>
        {t("取消")}
      </button>
    </>
  );
}

export interface MenuItem {
  label: string;
  confirm?: string;
  disabled?: boolean;
  onSelect: () => void;
}

export function MoreMenu({ label, items }: { label: string; items: MenuItem[] }): React.ReactElement {
  const { t } = useText();
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [asking, setAsking] = useState<MenuItem | null>(null);
  const dismiss = () => {
    setOpen(false);
    setAsking(null);
  };
  const close = () => {
    dismiss();
    trigger.current?.focus();
  };
  const choose = (item: MenuItem) => {
    if (item.disabled) return;
    if (item.confirm && asking !== item) return setAsking(item);
    close();
    item.onSelect();
  };
  const shown = asking ? [{ ...asking, label: asking.confirm ?? asking.label }] : items;
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="icon-btn set-more"
        aria-label={label}
        title={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => (open ? close() : setOpen(true))}
      >
        <Icon name="more" />
      </button>
      {open && (
        <PopPanel triggerRef={trigger} label={label} width={196} height={items.length * 34 + 14} onClose={dismiss}>
          <ul className="set-menu">
            {shown.map((item) => (
              <li key={item.label}>
                <button
                  type="button"
                  className={item.confirm ? "menu-row menu-row-danger" : "menu-row"}
                  aria-disabled={item.disabled}
                  onClick={() => choose(asking ?? item)}
                >
                  {item.label}
                </button>
              </li>
            ))}
            {asking && (
              <li>
                <button type="button" className="menu-row" onClick={() => setAsking(null)}>
                  {t("取消")}
                </button>
              </li>
            )}
          </ul>
        </PopPanel>
      )}
    </>
  );
}

export function useAction(): {
  busy: boolean;
  message: string;
  failed: boolean;
  run: (action: () => Promise<string>) => Promise<void>;
} {
  const { known } = useText();
  const [state, setState] = useState({ busy: false, message: "", failed: false });
  const run = async (action: () => Promise<string>) => {
    setState({ busy: true, message: "", failed: false });
    try {
      setState({ busy: false, message: await action(), failed: false });
    } catch (err) {
      setState({ busy: false, message: known(describeError(err)), failed: true });
    }
  };
  return { ...state, run };
}

export function ActionStatus({ message, failed }: { message: string; failed: boolean }): React.ReactElement {
  return (
    <p className={failed ? "note note-danger" : "note"} role="status">
      {message}
    </p>
  );
}
