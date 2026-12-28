import type { Message } from "./i18n.ts";
import { translate } from "./i18n.ts";
import type { Prefs } from "./prefs.ts";

// RATIONALE: the server stores these names in Chinese, and a mention is matched by the stored name or by the id. The English names are the ids, so "@Engineer" reaches the same bot.
export const BUILTIN_BOTS: Readonly<Record<string, Message>> = {
  partner: "搭档",
  researcher: "调研官",
  architect: "架构师",
  designer: "设计师",
  engineer: "工程师",
  critic: "验收官"
};

// RATIONALE: only the original name of a built-in bot is translated; a name someone chose, even for a built-in bot, is shown as written.
export function botNameIn(lang: Prefs["lang"], id: string, name: string): string {
  const builtin = Object.hasOwn(BUILTIN_BOTS, id) ? BUILTIN_BOTS[id] : null;
  return builtin && builtin === name ? translate(lang, builtin) : name;
}

export function threadTitleIn(lang: Prefs["lang"], title: string): string {
  if (title === "默认会话") return translate(lang, title);
  const numbered = /^(新话题|分支话题) #(\d+)$/.exec(title);
  if (!numbered) return title;
  return translate(lang, numbered[1] === "新话题" ? "新话题 #{n}" : "分支话题 #{n}", { n: numbered[2] });
}

// RATIONALE: an edit box starts with the translated name. Saving it unchanged must not turn that translation into a name the user chose.
export function nameToSave(stored: string, shown: string, typed: string): string {
  const name = typed.trim();
  return name === shown ? stored : name;
}
