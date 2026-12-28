import { type Message, translate, translateIfKnown } from "./i18n.ts";
import { botNameIn, threadTitleIn } from "./names.ts";
import type { Prefs } from "./prefs.ts";

let lang: Prefs["lang"] = "zh";

export function setSayLanguage(next: Prefs["lang"]): void {
  lang = next;
}

// RATIONALE: for text produced outside a component, such as announcements and stored notices; components use useText so they follow a language switch.
export function say(message: Message, values?: Record<string, string | number>): string {
  return translate(lang, message, values);
}

export function sayIfKnown(text: string): string {
  return translateIfKnown(lang, text);
}

export function sayBotName(id: string, name: string): string {
  return botNameIn(lang, id, name);
}

export function sayThreadTitle(title: string): string {
  return threadTitleIn(lang, title);
}

export function localTime(ms: number, options: Intl.DateTimeFormatOptions = { dateStyle: "short", timeStyle: "short" }): string {
  return new Date(ms).toLocaleString(lang === "en" ? "en-US" : "zh-CN", options);
}

export function joinText(items: ReadonlyArray<string>, mark: "、" | "；"): string {
  return items.join(lang === "zh" ? mark : mark === "、" ? ", " : "; ");
}
