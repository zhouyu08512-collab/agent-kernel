import { EN } from "./en.ts";
import type { Prefs } from "./prefs.ts";

export type Message = keyof typeof EN;
type Values = Record<string, string | number>;

export function translate(lang: Prefs["lang"], message: Message, values: Values = {}): string {
  const template: string = lang === "en" ? EN[message] : message;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => String(values[name] ?? whole));
}

export function translateIfKnown(lang: Prefs["lang"], text: string): string {
  if (lang !== "en") return text;
  if (Object.hasOwn(EN, text)) return EN[text as Message];
  // RATIONALE: a server sentence may end with the name of a file, which stays as it is.
  const at = text.lastIndexOf("：") + 1;
  const named = `${text.slice(0, at)}{name}`;
  return at > 0 && Object.hasOwn(EN, named) ? translate(lang, named as Message, { name: text.slice(at) }) : text;
}
