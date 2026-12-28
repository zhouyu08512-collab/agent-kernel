import { useCallback, useSyncExternalStore } from "react";
import { type Message, translate, translateIfKnown } from "./i18n.ts";
import { parsePrefs, type Prefs } from "./prefs.ts";
import { botNameIn, threadTitleIn } from "./names.ts";
import { setSayLanguage } from "./say.ts";
import { applyLook } from "./theme.ts";

const STORAGE_KEY = "studio-prefs";
export const IS_MAC = /Mac|iPhone|iPad/.test(navigator.platform);
export const MOD_KEY = IS_MAC ? "⌘" : "Ctrl";

let prefs = parsePrefs(localStorage.getItem(STORAGE_KEY));
const listeners = new Set<() => void>();

function use(next: Prefs): void {
  prefs = next;
  setSayLanguage(prefs.lang);
  document.documentElement.lang = prefs.lang === "en" ? "en" : "zh-CN";
  applyLook(prefs);
  listeners.forEach((notify) => notify());
}

use(prefs);
window.addEventListener("storage", (e) => {
  if (e.key === STORAGE_KEY) use(parsePrefs(e.newValue));
});

function subscribe(notify: () => void): () => void {
  listeners.add(notify);
  return () => listeners.delete(notify);
}

export function setPrefs(changes: Partial<Prefs>): void {
  const next = { ...prefs, ...changes };
  localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  use(next);
}

export function setPref<K extends keyof Prefs>(key: K, value: Prefs[K]): void {
  setPrefs({ [key]: value });
}

export function usePrefs(): Prefs {
  return useSyncExternalStore(subscribe, () => prefs);
}

export function useText(): {
  t: (message: Message, values?: Record<string, string | number>) => string;
  known: (text: string) => string;
  botName: (bot: { id: string; display_name: string }) => string;
  threadTitle: (title: string) => string;
} {
  const { lang } = usePrefs();
  const t = useCallback(
    (message: Message, values?: Record<string, string | number>) => translate(lang, message, values),
    [lang]
  );
  const known = useCallback((text: string) => translateIfKnown(lang, text), [lang]);
  const botName = useCallback((bot: { id: string; display_name: string }) => botNameIn(lang, bot.id, bot.display_name), [lang]);
  const threadTitle = useCallback((title: string) => threadTitleIn(lang, title), [lang]);
  return { t, known, botName, threadTitle };
}
