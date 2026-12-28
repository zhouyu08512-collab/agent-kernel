export interface CompletionTrigger {
  kind: "slash" | "mention";
  query: string;
  start: number;
  end: number;
}

export interface CompletionItem {
  id: string;
  label: string;
  hint: string;
  insert: string;
}

export const SLASH_COMMANDS: ReadonlyArray<{ name: string; hint: string; group?: string }> = [
  { name: "plan", hint: "切换为只读规划" },
  { name: "ask", hint: "切换为逐次审阅" },
  { name: "auto", hint: "切换为边界内自动执行" },
  { name: "swarm", hint: "切换为并行讨论", group: "parallel" },
  { name: "compare", hint: "切换为互不可见的独立作答", group: "independent" },
  { name: "handoff", hint: "选择下一条消息发给谁" },
  { name: "rule", hint: "把后面的文字存为项目规则" }
];

export function findTrigger(text: string, caret: number): CompletionTrigger | null {
  const before = text.slice(0, caret);
  const slash = /^\/([a-z]*)$/i.exec(before);
  if (slash) return { kind: "slash", query: slash[1].toLowerCase(), start: 0, end: caret };
  const mention = /(?:^|[^\w.@])@([^\s@]*)$/.exec(before);
  if (!mention) return null;
  return { kind: "mention", query: mention[1], start: caret - mention[1].length - 1, end: caret };
}

export function applyCompletion(
  text: string,
  trigger: CompletionTrigger,
  insert: string
): { text: string; caret: number } {
  const head = text.slice(0, trigger.start) + insert;
  return { text: head + text.slice(trigger.end), caret: head.length };
}

export function groupCommand(text: string): string | undefined {
  const name = /^\/([a-z]+)(?=\s|$)/i.exec(text.trim())?.[1].toLowerCase();
  return SLASH_COMMANDS.find((c) => c.name === name)?.group;
}

export function slashItems(query: string, direct: boolean): CompletionItem[] {
  return SLASH_COMMANDS.filter((c) => c.name.startsWith(query) && !(direct && c.group)).map((c) => ({
    id: `slash-${c.name}`,
    label: `/${c.name}`,
    hint: c.hint,
    insert: c.name === "rule" ? "/rule " : c.name === "handoff" ? "@" : ""
  }));
}

export function botItems(
  bots: ReadonlyArray<{ id: string; display_name: string }>,
  query: string,
  shown: (bot: { id: string; display_name: string }) => string = (bot) => bot.display_name
): CompletionItem[] {
  const needle = query.toLowerCase();
  return bots
    .filter((b) => [shown(b), b.display_name, b.id].some((name) => name.toLowerCase().includes(needle)))
    .map((b) => ({ id: `bot-${b.id}`, label: `@${shown(b)}`, hint: "角色", insert: `@${shown(b)} ` }));
}

export function parseRule(text: string): string | null {
  const match = /^\/rule\s+([\s\S]+)$/.exec(text.trim());
  return match ? match[1].trim() : null;
}
