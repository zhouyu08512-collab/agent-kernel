import React, { useLayoutEffect, useRef } from "react";
import { Icon } from "./icons";
import { useText } from "./usePrefs.ts";

export function HubHead({ name, note, children }: { name: string; note: string; children?: React.ReactNode }): React.ReactElement {
  const { t } = useText();
  return (
    <header className="hub-head">
      <div className="hub-head-text">
        <h2 className="hub-title">{t("项目中心 · {name}", { name })}</h2>
        <p className="hub-note">{note}</p>
      </div>
      {children && <div className="hub-head-actions">{children}</div>}
    </header>
  );
}

export function HubSection({
  title,
  note,
  aside,
  children
}: {
  title: string;
  note?: string;
  aside?: React.ReactNode;
  children: React.ReactNode;
}): React.ReactElement {
  return (
    <section className="hub-section">
      <div className="hub-section-head">
        <div className="hub-head-text">
          <h3 className="hub-title">{title}</h3>
          {note && <p className="hub-note">{note}</p>}
        </div>
        {aside}
      </div>
      {children}
    </section>
  );
}

export function HubFold({
  title,
  count,
  open = false,
  children
}: {
  title: string;
  count?: number;
  open?: boolean;
  children: React.ReactNode;
}): React.ReactElement {
  // RATIONALE: something waiting opens the fold, but finishing it must not close the fold over the result the user is reading.
  const box = useRef<HTMLDetailsElement>(null);
  useLayoutEffect(() => {
    if (open && box.current) box.current.open = true;
  }, [open]);
  return (
    <details ref={box} className="hub-fold">
      <summary>
        <Icon name="chevronRight" size={14} />
        <h3 className="hub-fold-title">{title}</h3>
        {count !== undefined && count > 0 && <span className="hub-count">{count}</span>}
      </summary>
      <div className="hub-fold-body">{children}</div>
    </details>
  );
}

export function HubTabs<T extends string>({
  value,
  tabs,
  label,
  onChange
}: {
  value: T;
  tabs: ReadonlyArray<{ id: T; label: string }>;
  label: string;
  onChange: (id: T) => void;
}): React.ReactElement {
  const refs = useRef<Partial<Record<T, HTMLButtonElement | null>>>({});
  const onKeyDown = (e: React.KeyboardEvent) => {
    const at = tabs.findIndex((tab) => tab.id === value);
    const next = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    const { id } = tabs[(next + tabs.length) % tabs.length];
    onChange(id);
    refs.current[id]?.focus();
  };
  return (
    <div className="hub-tabs" role="tablist" aria-label={label} onKeyDown={onKeyDown}>
      {tabs.map((tab) => (
        <button
          key={tab.id}
          ref={(el) => {
            refs.current[tab.id] = el;
          }}
          id={`hub-tab-${tab.id}`}
          type="button"
          role="tab"
          aria-selected={tab.id === value}
          aria-controls={`hub-panel-${tab.id}`}
          tabIndex={tab.id === value ? 0 : -1}
          onClick={() => onChange(tab.id)}
        >
          {tab.label}
        </button>
      ))}
    </div>
  );
}
