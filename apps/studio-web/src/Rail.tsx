import React, { useEffect, useRef } from "react";
import { RailSide } from "./layout";
import { useText } from "./usePrefs.ts";

export function Rail({
  side,
  drawer,
  shown,
  blocked,
  onClose,
  children
}: {
  side: RailSide;
  drawer: boolean;
  shown: boolean;
  blocked: boolean;
  onClose: () => void;
  children: React.ReactNode;
}): React.ReactElement {
  const { t } = useText();
  const ref = useRef<HTMLDivElement>(null);
  const modal = drawer && shown;

  useEffect(() => {
    if (!modal) return;
    const opener = document.activeElement;
    ref.current?.focus();
    return () => {
      if (opener instanceof HTMLElement) requestAnimationFrame(() => opener.focus());
    };
  }, [modal]);

  return (
    <>
      {modal && <div className="rail-backdrop" onPointerDown={onClose} />}
      <div
        ref={ref}
        className={`rail rail-${side}`}
        data-drawer={drawer}
        hidden={!shown}
        inert={blocked}
        role={modal ? "dialog" : undefined}
        aria-modal={modal || undefined}
        aria-label={modal ? (side === "left" ? t("左侧栏") : t("右侧栏")) : undefined}
        tabIndex={modal ? -1 : undefined}
        onKeyDown={(e) => {
          if (modal && e.key === "Escape" && !e.defaultPrevented) onClose();
        }}
      >
        {modal && (
          <button type="button" className="btn-mini rail-close" onClick={onClose}>
            {t("收起")}
          </button>
        )}
        {children}
      </div>
    </>
  );
}
