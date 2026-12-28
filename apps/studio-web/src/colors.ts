import type { Prefs } from "./prefs.ts";

export type Scheme = "light" | "dark";

// RATIONALE: the page needs these before any stylesheet is read; a test keeps them equal to tokens.css.
export const BASE: Record<Prefs["themePreset"], Record<Scheme, { canvas: string; ink: string }>> = {
  "grok-build": {
    light: { canvas: "#ffffff", ink: "#09090b" },
    dark: { canvas: "#000000", ink: "#fafafa" }
  },
  "codex-paper": {
    light: { canvas: "#f6f6f4", ink: "#1f1f1d" },
    dark: { canvas: "#1c1c1b", ink: "#ececea" }
  }
};

export const ACCENT_COLORS: Record<Exclude<Prefs["accent"], "ink">, Record<Scheme, string>> = {
  blue: { light: "#1d4ed8", dark: "#7aa7ff" },
  green: { light: "#15703a", dark: "#4ccf82" },
  violet: { light: "#6d28d9", dark: "#b79bff" },
  orange: { light: "#b1450b", dark: "#ff9d57" }
};

const TEXT_MIN = 4.5;
const EDGE_MIN = 3;

const channels = (hex: string): number[] => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));

function mix(from: string, to: string, share: number): string {
  const end = channels(to);
  const mixed = channels(from).map((v, i) => Math.round(v + (end[i] - v) * share));
  return `#${mixed.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

function luminance(hex: string): number {
  const [r, g, b] = channels(hex).map((v) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: string, b: string): number {
  const [dark, light] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (light + 0.05) / (dark + 0.05);
}

export const CUSTOM_KEYS = {
  light: { canvas: "bgLight", ink: "inkLight" },
  dark: { canvas: "bgDark", ink: "inkDark" }
} as const;

export function pageColors(prefs: Prefs, scheme: Scheme): { canvas: string; ink: string } {
  const base = BASE[prefs.themePreset][scheme];
  const keys = CUSTOM_KEYS[scheme];
  return { canvas: prefs[keys.canvas] || base.canvas, ink: prefs[keys.ink] || base.ink };
}

export const CUSTOM_NAMES = [
  "canvas",
  "sidebar",
  "surface",
  "hover",
  "active",
  "border",
  "border-strong",
  "ink",
  "ink-sec",
  "ink-ter",
  "cta-bg",
  "cta-ink"
] as const;

// RATIONALE: panels, lines and secondary text follow the chosen pair, otherwise light text would land on a light panel.
export function customColors(prefs: Prefs, scheme: Scheme): Record<(typeof CUSTOM_NAMES)[number], string> | null {
  const keys = CUSTOM_KEYS[scheme];
  if (!prefs[keys.canvas] && !prefs[keys.ink]) return null;
  const { canvas, ink } = pageColors(prefs, scheme);
  const step = (share: number) => mix(canvas, ink, share);
  const hover = step(0.06);
  const readable = [0.68, 0.76, 0.84, 0.92].find((share) => contrast(step(share), hover) >= TEXT_MIN);
  return {
    canvas,
    sidebar: step(0.025),
    surface: step(0.045),
    hover,
    active: step(0.1),
    border: step(0.12),
    "border-strong": step(0.2),
    ink,
    "ink-sec": readable === undefined ? ink : step(readable),
    "ink-ter": step(0.55),
    "cta-bg": ink,
    "cta-ink": canvas
  };
}

export function readableOn(canvas: string): string {
  return contrast("#000000", canvas) > contrast("#ffffff", canvas) ? "#000000" : "#ffffff";
}

export type ColorWarning = { kind: "text" | "accent"; ratio: string } | { kind: "inverted" };

export function colorWarnings(prefs: Prefs, scheme: Scheme): ColorWarning[] {
  const { canvas, ink } = pageColors(prefs, scheme);
  const custom = customColors(prefs, scheme);
  const found: ColorWarning[] = [];
  const text = Math.min(contrast(ink, canvas), contrast(ink, custom?.hover ?? canvas));
  if (text < TEXT_MIN) found.push({ kind: "text", ratio: floor1(text) });
  if (prefs.accent !== "ink") {
    const edge = contrast(ACCENT_COLORS[prefs.accent][scheme], canvas);
    if (edge < EDGE_MIN) found.push({ kind: "accent", ratio: floor1(edge) });
  }
  if (luminance(canvas) < luminance(ink) === (scheme === "light")) found.push({ kind: "inverted" });
  return found;
}

// RATIONALE: rounding up would show "4.5" for a pair that fails 4.5.
const floor1 = (ratio: number): string => (Math.floor(ratio * 10) / 10).toFixed(1);
