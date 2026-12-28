import React, { RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { MenuPosition, placeMenu, portalHost } from "./menuPosition";

export function PopPanel({
  triggerRef,
  label,
  width,
  height,
  onClose,
  children
}: {
  triggerRef: RefObject<HTMLElement | null>;
  label: string;
  width: number;
  height: number;
  onClose: () => void;
  children: React.ReactNode;
}): React.ReactElement | null {
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const [position, setPosition] = useState<MenuPosition | null>(null);

  useLayoutEffect(() => {
    const place = () => {
      const rect = triggerRef.current?.getBoundingClientRect();
      const viewport = { width: window.innerWidth, height: window.innerHeight };
      if (rect) setPosition(placeMenu(rect, viewport, width, height));
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [triggerRef, width, height]);

  useEffect(() => {
    if (position) panelRef.current?.focus();
  }, [position === null]);

  useEffect(() => {
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target;
      if (!(target instanceof Element)) return;
      if (triggerRef.current?.contains(target) || panelRef.current?.contains(target)) return;
      if (target.closest(".select-menu")) return;
      closeRef.current();
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [triggerRef]);

  if (!position) return null;
  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      aria-label={label}
      tabIndex={-1}
      className="pop-panel"
      style={{ ...position }}
      onKeyDown={(e) => {
        if (e.key !== "Escape") return;
        e.preventDefault();
        e.stopPropagation();
        onClose();
        triggerRef.current?.focus();
      }}
    >
      {children}
    </div>,
    portalHost(triggerRef.current)
  );
}
