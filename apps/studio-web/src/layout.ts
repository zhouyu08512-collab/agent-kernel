import { useEffect, useState, useSyncExternalStore } from "react";

export type RailSide = "left" | "right";

export const RAIL_LIMITS: Record<RailSide, { min: number; max: number; initial: number }> = {
  left: { min: 240, max: 400, initial: 280 },
  right: { min: 260, max: 1600, initial: 360 }
};

// RATIONALE: calibrated against Antigravity's narrow docked chat column (~260px) so the right workspace panel can expand smoothly on wide screens while chat stays single-row usable.
export const MIN_STAGE = 260;

const RATIO_KEY = "studio-rail-right-ratio";

export interface RailPrefs {
  left: number;
  right: number;
  rightRatio: number | null;
}

export interface DockedState {
  leftDocked: boolean;
  rightDocked: boolean;
}

export interface ResolvedRails {
  left: number;
  right: number;
  stage: number;
  leftMax: number;
  rightMax: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

export function clampRail(side: RailSide, width: number, viewport: number, otherRail: number): number {
  const { min, max } = RAIL_LIMITS[side];
  const dynamicMax = side === "right" ? Math.max(min, viewport - otherRail - MIN_STAGE) : Math.min(max, Math.max(min, viewport - otherRail - MIN_STAGE));
  return Math.round(clamp(width, min, dynamicMax));
}

export function resolveRails(prefs: RailPrefs, viewport: number, docked: DockedState): ResolvedRails {
  const safeViewport = Math.max(320, Math.round(viewport));
  const { leftDocked, rightDocked } = docked;

  if (!leftDocked && !rightDocked) {
    return {
      left: Math.round(clamp(prefs.left, RAIL_LIMITS.left.min, RAIL_LIMITS.left.max)),
      right: Math.round(Math.max(RAIL_LIMITS.right.min, prefs.right)),
      stage: safeViewport,
      leftMax: RAIL_LIMITS.left.max,
      rightMax: Math.max(RAIL_LIMITS.right.min, safeViewport - MIN_STAGE)
    };
  }

  if (leftDocked && !rightDocked) {
    const leftMax = Math.min(RAIL_LIMITS.left.max, Math.max(RAIL_LIMITS.left.min, safeViewport - MIN_STAGE));
    const left = Math.round(clamp(prefs.left, RAIL_LIMITS.left.min, leftMax));
    return {
      left,
      right: Math.round(Math.max(RAIL_LIMITS.right.min, prefs.right)),
      stage: Math.max(0, safeViewport - left),
      leftMax,
      rightMax: Math.max(RAIL_LIMITS.right.min, safeViewport - left - MIN_STAGE)
    };
  }

  if (!leftDocked && rightDocked) {
    const rightMax = Math.max(RAIL_LIMITS.right.min, safeViewport - MIN_STAGE);
    const targetRight = prefs.rightRatio !== null ? Math.round(prefs.rightRatio * safeViewport) : prefs.right;
    const right = Math.round(clamp(targetRight, RAIL_LIMITS.right.min, rightMax));
    return {
      left: Math.round(clamp(prefs.left, RAIL_LIMITS.left.min, RAIL_LIMITS.left.max)),
      right,
      stage: Math.max(0, safeViewport - right),
      leftMax: RAIL_LIMITS.left.max,
      rightMax
    };
  }

  const leftMin = RAIL_LIMITS.left.min;
  const rightMin = RAIL_LIMITS.right.min;
  const leftMax = Math.min(RAIL_LIMITS.left.max, Math.max(leftMin, safeViewport - rightMin - MIN_STAGE));
  const rightMax = Math.max(rightMin, safeViewport - leftMin - MIN_STAGE);
  const budget = Math.max(leftMin + rightMin, safeViewport - MIN_STAGE);

  let left = Math.round(clamp(prefs.left, leftMin, leftMax));
  const desiredRight =
    prefs.rightRatio !== null ? Math.round(prefs.rightRatio * Math.max(1, safeViewport - left)) : prefs.right;
  let right = Math.round(clamp(desiredRight, rightMin, rightMax));

  const excess = left + right - budget;
  if (excess > 0) {
    const leftSlack = Math.max(0, left - leftMin);
    const rightSlack = Math.max(0, right - rightMin);
    const totalSlack = leftSlack + rightSlack;
    if (totalSlack > 0) {
      const cutLeft = Math.min(leftSlack, Math.round((excess * leftSlack) / totalSlack));
      const cutRight = Math.min(rightSlack, excess - cutLeft);
      left = Math.max(leftMin, left - cutLeft);
      right = Math.max(rightMin, right - cutRight);
      const remaining = left + right - budget;
      if (remaining > 0) {
        const extraRight = Math.min(right - rightMin, remaining);
        right -= extraRight;
        left = Math.max(leftMin, left - (remaining - extraRight));
      }
    }
  }

  return {
    left,
    right,
    stage: Math.max(0, safeViewport - left - right),
    leftMax,
    rightMax
  };
}

// RATIONALE: dragging past MIN_STAGE smoothly compresses the opposite rail down to its own minimum instead of hitting a premature wall, matching Antigravity's split-pane feel.
export function dragRail(
  side: RailSide,
  rawWidth: number,
  viewport: number,
  current: { left: number; right: number },
  docked: DockedState
): RailPrefs {
  const safeViewport = Math.max(320, Math.round(viewport));
  const { leftDocked, rightDocked } = docked;
  const leftMin = RAIL_LIMITS.left.min;
  const rightMin = RAIL_LIMITS.right.min;

  if (side === "left") {
    const leftHardMax = Math.min(
      RAIL_LIMITS.left.max,
      Math.max(leftMin, safeViewport - (rightDocked ? rightMin : 0) - MIN_STAGE)
    );
    const nextLeft = Math.round(clamp(rawWidth, leftMin, leftHardMax));
    if (!rightDocked) {
      return { left: nextLeft, right: current.right, rightRatio: readRightRatio() };
    }
    const maxRight = Math.max(rightMin, safeViewport - MIN_STAGE - nextLeft);
    const nextRight = Math.min(current.right, maxRight);
    const ratio = nextRight !== current.right ? computeRightRatio(nextRight, safeViewport, nextLeft) : readRightRatio();
    return { left: nextLeft, right: Math.round(nextRight), rightRatio: ratio };
  }

  const rightHardMax = Math.max(rightMin, safeViewport - (leftDocked ? leftMin : 0) - MIN_STAGE);
  const nextRight = Math.round(clamp(rawWidth, rightMin, rightHardMax));
  if (!leftDocked) {
    return {
      left: current.left,
      right: nextRight,
      rightRatio: computeRightRatio(nextRight, safeViewport, 0)
    };
  }
  const maxLeft = Math.min(RAIL_LIMITS.left.max, Math.max(leftMin, safeViewport - MIN_STAGE - nextRight));
  const nextLeft = clamp(current.left, leftMin, maxLeft);
  return {
    left: Math.round(nextLeft),
    right: nextRight,
    rightRatio: computeRightRatio(nextRight, safeViewport, nextLeft)
  };
}

function computeRightRatio(right: number, viewport: number, left: number): number {
  const shareBase = Math.max(1, viewport - left);
  return Math.round(clamp(right / shareBase, 0.15, 0.88) * 10000) / 10000;
}

export function readRail(side: RailSide): number {
  const stored = Number(localStorage.getItem(`studio-rail-${side}`));
  const { min, max, initial } = RAIL_LIMITS[side];
  return Number.isFinite(stored) && stored >= min && stored <= max ? stored : initial;
}

export function readRightRatio(): number | null {
  try {
    const raw = localStorage.getItem(RATIO_KEY);
    if (!raw) return null;
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed >= 0.15 && parsed <= 0.88 ? parsed : null;
  } catch {
    return null;
  }
}

export function readRailPrefs(): RailPrefs {
  return {
    left: readRail("left"),
    right: readRail("right"),
    rightRatio: readRightRatio()
  };
}

export function storeRail(side: RailSide, width: number): void {
  localStorage.setItem(`studio-rail-${side}`, String(Math.round(width)));
}

export function storeRightRatio(ratio: number | null): void {
  try {
    if (ratio === null) localStorage.removeItem(RATIO_KEY);
    else localStorage.setItem(RATIO_KEY, String(ratio));
  } catch {
    // RATIONALE: storage access can throw in restricted preview frames.
  }
}

export function storeRailPrefs(prefs: RailPrefs): void {
  storeRail("left", prefs.left);
  storeRail("right", prefs.right);
  storeRightRatio(prefs.rightRatio);
}

export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (notify) => {
      const list = window.matchMedia(query);
      list.addEventListener("change", notify);
      return () => list.removeEventListener("change", notify);
    },
    () => window.matchMedia(query).matches
  );
}

export function useElementWidth(ref: React.RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(() => (typeof window !== "undefined" ? window.innerWidth : 1440));
  useEffect(() => {
    const update = () => {
      const next = ref.current?.getBoundingClientRect().width || window.innerWidth;
      if (next > 0) setWidth(Math.round(next));
    };
    update();
    window.addEventListener("resize", update);
    const el = ref.current;
    if (!el || typeof ResizeObserver === "undefined") {
      return () => window.removeEventListener("resize", update);
    }
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => {
      window.removeEventListener("resize", update);
      observer.disconnect();
    };
  }, [ref]);
  return width;
}
