import React, { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { MenuPosition, placeMenu, portalHost } from "./menuPosition";
import { useText } from "./usePrefs.ts";

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  hint?: string;
  disabled?: boolean;
}

const MENU_HEIGHT = 300;
const TYPEAHEAD_MS = 600;

export function CustomSelect<T extends string>({
  id,
  value,
  options,
  onChange,
  ariaLabel,
  prefix,
  lead,
  disabled = false,
  menuWidth = 200
}: {
  id?: string;
  value: T;
  options: ReadonlyArray<SelectOption<T>>;
  onChange: (value: T) => void;
  ariaLabel?: string;
  prefix?: string;
  lead?: React.ReactNode;
  disabled?: boolean;
  menuWidth?: number;
}): React.ReactElement {
  const { t } = useText();
  const listId = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const typed = useRef({ text: "", atMs: 0 });
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [position, setPosition] = useState<MenuPosition | null>(null);
  const selectedIndex = options.findIndex((o) => o.value === value);
  const selectedLabel = options[selectedIndex]?.label ?? t("未选择");

  const openMenu = () => {
    if (disabled || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    setPosition(placeMenu(rect, viewport, menuWidth, MENU_HEIGHT));
    setActive(selectedIndex >= 0 ? selectedIndex : options.findIndex((o) => !o.disabled));
    setOpen(true);
  };

  const commit = (index: number) => {
    const option = options[index];
    if (!option || option.disabled) return;
    setOpen(false);
    triggerRef.current?.focus();
    if (option.value !== value) onChange(option.value);
  };

  const move = (from: number, step: 1 | -1) => {
    for (let i = from + step; i >= 0 && i < options.length; i += step) {
      if (!options[i].disabled) return setActive(i);
    }
  };

  const typeahead = (key: string) => {
    const now = performance.now();
    typed.current.text = now - typed.current.atMs < TYPEAHEAD_MS ? typed.current.text + key : key;
    typed.current.atMs = now;
    const query = typed.current.text.toLowerCase();
    const hit = options.findIndex((o) => !o.disabled && o.label.toLowerCase().startsWith(query));
    if (hit >= 0) setActive(hit);
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!open) {
      if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
        e.preventDefault();
        openMenu();
      }
      return;
    }
    if (e.key === "Tab") return setOpen(false);
    if (e.key === "Escape") setOpen(false);
    else if (e.key === "ArrowDown") move(active, 1);
    else if (e.key === "ArrowUp") move(active, -1);
    else if (e.key === "Home") move(-1, 1);
    else if (e.key === "End") move(options.length, -1);
    else if (e.key === "Enter" || (e.key === " " && performance.now() - typed.current.atMs > TYPEAHEAD_MS)) commit(active);
    else if (e.key.length === 1 && !e.metaKey && !e.ctrlKey) typeahead(e.key);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  useEffect(() => {
    if (!open) return;
    typed.current.text = "";
    const inside = (target: EventTarget | null) =>
      target instanceof Node &&
      (triggerRef.current?.contains(target) || menuRef.current?.contains(target));
    const onPointerDown = (e: PointerEvent) => {
      if (!inside(e.target)) setOpen(false);
    };
    const onScroll = (e: Event) => {
      if (!(e.target instanceof Node) || !menuRef.current?.contains(e.target)) setOpen(false);
    };
    const close = () => setOpen(false);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", close);
    };
  }, [open]);

  useLayoutEffect(() => {
    if (open) menuRef.current?.children[active]?.scrollIntoView({ block: "nearest" });
  }, [open, active]);

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        className="select-trigger"
        disabled={disabled}
        aria-label={ariaLabel ? t("{label}：{value}", { label: ariaLabel, value: selectedLabel }) : undefined}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={open && active >= 0 ? `${listId}-${active}` : undefined}
        data-value={value}
        onClick={() => (open ? setOpen(false) : openMenu())}
        onKeyDown={onKeyDown}
      >
        {lead}
        {prefix && <span className="select-prefix">{prefix}</span>}
        <span className="select-label">{selectedLabel}</span>
        <Icon name="chevronDown" size={13} />
      </button>
      {open &&
        position &&
        createPortal(
          <div ref={menuRef} id={listId} role="listbox" className="select-menu" style={{ ...position }}>
            {options.map((option, index) => (
              <div
                key={option.value}
                id={`${listId}-${index}`}
                role="option"
                className="select-option"
                aria-selected={option.value === value}
                aria-disabled={option.disabled}
                data-active={index === active}
                data-value={option.value}
                onPointerMove={() => !option.disabled && setActive(index)}
                onPointerDown={(e) => e.preventDefault()}
                onClick={() => commit(index)}
              >
                <span>
                  <span className="select-option-label">{option.label}</span>
                  {option.hint && <span className="select-option-hint">{option.hint}</span>}
                </span>
                {option.value === value && <Icon name="check" size={14} />}
              </div>
            ))}
          </div>,
          portalHost(triggerRef.current)
        )}
    </>
  );
}
