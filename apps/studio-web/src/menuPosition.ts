export interface MenuPosition {
  left: number;
  minWidth: number;
  maxWidth: number;
  maxHeight: number;
  top?: number;
  bottom?: number;
}

const GUTTER = 12;
const GAP = 6;

export function placeMenu(
  trigger: { left: number; top: number; bottom: number; width: number },
  viewport: { width: number; height: number },
  desiredWidth: number,
  desiredHeight: number
): MenuPosition {
  const maxWidth = viewport.width - GUTTER * 2;
  const minWidth = Math.min(Math.max(trigger.width, desiredWidth), maxWidth);
  const left = Math.max(GUTTER, Math.min(trigger.left, viewport.width - minWidth - GUTTER));
  const below = viewport.height - trigger.bottom - GAP - GUTTER;
  const above = trigger.top - GAP - GUTTER;
  const openUp = below < desiredHeight && above > below;
  const maxHeight = Math.max(80, Math.min(desiredHeight, openUp ? above : below));
  return openUp
    ? { left, minWidth, maxWidth, maxHeight, bottom: viewport.height - trigger.top + GAP }
    : { left, minWidth, maxWidth, maxHeight, top: trigger.bottom + GAP };
}

export function portalHost(trigger: Element | null): Element {
  return trigger?.closest("dialog") ?? document.body;
}
