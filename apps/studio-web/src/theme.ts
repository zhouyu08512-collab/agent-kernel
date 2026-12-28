import { useSyncExternalStore } from "react";
import { CUSTOM_NAMES, customColors, type Scheme } from "./colors.ts";
import type { Prefs } from "./prefs.ts";

export type ThemeChoice = "system" | "light" | "dark";

export function readStoredTheme(): ThemeChoice {
  try {
    const v = localStorage.getItem("color-scheme");
    if (v === "light" || v === "dark") {
      return v;
    }
  } catch (_e) {}
  return "system";
}

export function applyThemeChoice(choice: ThemeChoice): void {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  const metaVal = choice === "system" ? "light dark" : choice;
  if (meta) {
    meta.content = metaVal;
  }
  try {
    if (choice === "system") {
      localStorage.removeItem("color-scheme");
    } else {
      localStorage.setItem("color-scheme", choice);
    }
  } catch (_e) {}
}

const SCHEME_META = 'meta[name="color-scheme"]';

function isDark(): boolean {
  const scheme = document.querySelector<HTMLMetaElement>(SCHEME_META)?.content;
  if (scheme === "dark" || scheme === "light") return scheme === "dark";
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function watchDark(notify: () => void): () => void {
  const system = window.matchMedia("(prefers-color-scheme: dark)");
  const observer = new MutationObserver(notify);
  const meta = document.querySelector(SCHEME_META);
  system.addEventListener("change", notify);
  if (meta) observer.observe(meta, { attributes: true, attributeFilter: ["content"] });
  return () => {
    system.removeEventListener("change", notify);
    observer.disconnect();
  };
}

export function useDark(): boolean {
  return useSyncExternalStore(watchDark, isDark);
}

const REDUCED_QUERY = "(prefers-reduced-motion: reduce)";

let motionChoice: Prefs["reduceMotion"] = "system";
let watchingSystemMotion = false;
const motionListeners = new Set<() => void>();

export function motionReduced(): boolean {
  return motionChoice === "system" ? window.matchMedia(REDUCED_QUERY).matches : motionChoice === "on";
}

function applyMotion(): void {
  const next = motionReduced() ? "reduced" : "full";
  if (document.documentElement.dataset.motion === next) return;
  document.documentElement.dataset.motion = next;
  motionListeners.forEach((notify) => notify());
}

export function watchMotion(notify: () => void): () => void {
  motionListeners.add(notify);
  return () => motionListeners.delete(notify);
}

export function applyLook(prefs: Prefs): void {
  const { dataset, style } = document.documentElement;
  dataset.accent = prefs.accent;
  dataset.themePreset = prefs.themePreset;
  dataset.effortPalette = prefs.effortPalette;
  dataset.uiFont = prefs.uiFont;
  dataset.contentFont = prefs.contentFont;
  dataset.fontWeight = prefs.fontWeight;
  for (const scheme of ["light", "dark"] satisfies Scheme[]) {
    const custom = customColors(prefs, scheme);
    for (const name of CUSTOM_NAMES) {
      if (custom) style.setProperty(`--gb-${name}-${scheme}`, custom[name]);
      else style.removeProperty(`--gb-${name}-${scheme}`);
    }
  }
  style.setProperty("--ui-font-size", String(prefs.uiFontSize));
  style.setProperty("--fs-content", `${prefs.contentFontSize}px`);
  style.setProperty("--fs-code", `${prefs.codeFontSize}px`);
  motionChoice = prefs.reduceMotion;
  if (!watchingSystemMotion) window.matchMedia(REDUCED_QUERY).addEventListener("change", applyMotion);
  watchingSystemMotion = true;
  applyMotion();
}

// RATIONALE: the browser never reports a missing font, but two different fallbacks only measure the same when the font is there.
export function fontInstalled(name: string): boolean {
  const context = document.createElement("canvas").getContext("2d");
  if (!context) return false;
  const width = (fallback: string): number => {
    context.font = `72px "${name}", ${fallback}`;
    return context.measureText("mmmmiiiiWW0@").width;
  };
  return width("monospace") === width("serif");
}
