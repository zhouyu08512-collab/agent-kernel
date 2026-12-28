import React, { useEffect, useRef, useState } from "react";
import { dragRail, type DockedState, RAIL_LIMITS, type RailPrefs, type RailSide, storeRailPrefs } from "./layout";
import { useText } from "./usePrefs.ts";

export function SplitHandle({
  side,
  current,
  viewport,
  docked,
  maxWidth,
  onResize
}: {
  side: RailSide;
  current: { left: number; right: number };
  viewport: number;
  docked: DockedState;
  maxWidth: number;
  onResize: (prefs: RailPrefs) => void;
}): React.ReactElement {
  const { t } = useText();
  const [dragging, setDragging] = useState(false);
  const handleRef = useRef<HTMLDivElement>(null);
  const drag = useRef<{
    startX: number;
    start: { left: number; right: number };
    next: RailPrefs | null;
    frame: number;
  } | null>(null);
  const direction = side === "left" ? 1 : -1;
  const value = side === "left" ? current.left : current.right;
  const latest = useRef({ viewport, docked, onResize });
  latest.current = { viewport, docked, onResize };

  const commit = (next: RailPrefs) => {
    latest.current.onResize(next);
    storeRailPrefs(next);
  };

  useEffect(() => {
    if (!dragging) return;
    const onMove = (e: PointerEvent) => {
      const active = drag.current;
      if (!active) return;
      const startWidth = side === "left" ? active.start.left : active.start.right;
      const raw = startWidth + (e.clientX - active.startX) * direction;
      const next = dragRail(side, raw, latest.current.viewport, active.start, latest.current.docked);
      active.next = next;
      const grid = handleRef.current?.parentElement;
      cancelAnimationFrame(active.frame);
      active.frame = requestAnimationFrame(() => {
        grid?.style.setProperty("--rail-left", `${next.left}px`);
        grid?.style.setProperty("--rail-right", `${next.right}px`);
      });
    };
    const onEnd = () => {
      const active = drag.current;
      if (!active) return;
      cancelAnimationFrame(active.frame);
      document.documentElement.classList.remove("is-resizing");
      setDragging(false);
      drag.current = null;
      if (active.next) commit(active.next);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      onEnd();
    };
  }, [dragging, direction, side]);

  const stepTo = (raw: number) => {
    commit(dragRail(side, raw, viewport, current, docked));
  };

  return (
    <div
      ref={handleRef}
      className={`split-handle split-handle-${side}`}
      role="separator"
      tabIndex={0}
      data-dragging={dragging || undefined}
      aria-orientation="vertical"
      aria-label={side === "left" ? t("调整左栏宽度") : t("调整右栏宽度")}
      aria-valuemin={RAIL_LIMITS[side].min}
      aria-valuemax={maxWidth}
      aria-valuenow={value}
      onPointerDown={(e) => {
        if (e.button !== 0 && e.pointerType === "mouse") return;
        e.preventDefault();
        try {
          e.currentTarget.setPointerCapture(e.pointerId);
        } catch {
          // RATIONALE: synthetic pointer events in automated smokes may lack an active pointerId.
        }
        drag.current = { startX: e.clientX, start: { ...current }, next: null, frame: 0 };
        setDragging(true);
        document.documentElement.classList.add("is-resizing");
      }}
      onDoubleClick={() => {
        const resetTarget = RAIL_LIMITS[side].initial;
        const next = dragRail(side, resetTarget, viewport, current, docked);
        commit(side === "right" ? { ...next, rightRatio: null } : next);
      }}
      onKeyDown={(e) => {
        const step = e.shiftKey ? 48 : 16;
        if (e.key === "ArrowRight") stepTo(value + step * direction);
        else if (e.key === "ArrowLeft") stepTo(value - step * direction);
        else if (e.key === "Home") stepTo(RAIL_LIMITS[side].min);
        else if (e.key === "End") stepTo(maxWidth);
        else return;
        e.preventDefault();
      }}
    />
  );
}
