import { modelForAccount, startingModel } from "./modelDefaults.ts";
import type { ModelChoice } from "./scheduleRules.ts";

export interface ModelInfo {
  model_id: string;
  display_name: string;
  supported_efforts: string[];
  default_effort?: string | null;
  effort_model_ids?: Record<string, string>;
}

export interface AccountInfo {
  slot_id: string;
  label: string;
  provider_key: string;
  discovered_models: ModelInfo[];
}

export interface BindableBot {
  id: string;
  display_name: string;
  bound_provider?: string | null;
  bound_account_slot?: string | null;
  bound_model_id?: string | null;
  bound_effort?: string | null;
}

export interface Binding {
  choice: ModelChoice;
  modelName: string;
  accountMissing: boolean;
}

export function findModelEntry(models: readonly ModelInfo[], modelId: string): ModelInfo | undefined {
  if (!modelId) return undefined;
  return models.find(
    (m) => m.model_id === modelId || Object.values(m.effort_model_ids ?? {}).includes(modelId)
  );
}

// RATIONALE: the server decides with the same rule (bot_binding.rs): a model name without an account or a channel says nothing about where it runs, so it is not a binding.
export function bindingOf(bot: BindableBot, accounts: readonly AccountInfo[], asked: ModelChoice): Binding | null {
  const modelId = bot.bound_model_id?.trim();
  const slot = bot.bound_account_slot?.trim() ?? "";
  const channel = bot.bound_provider?.trim() ?? "";
  if (!modelId || (!slot && !channel)) return null;
  const account = accounts.find((a) => a.slot_id === slot);
  const provider = account?.provider_key ?? channel;
  if (provider === "local_partner") return null;
  const matched = findModelEntry(modelsFor(provider, slot, accounts), modelId);
  return {
    choice: { provider, accountSlot: slot, modelId, effort: bot.bound_effort?.trim() || asked.effort },
    modelName: matched?.display_name ?? modelId,
    accountMissing: slot !== "" && !account
  };
}

export function modelsFor(provider: string, slot: string, accounts: readonly AccountInfo[]): ModelInfo[] {
  const from = accounts.filter((a) => a.provider_key === provider && (!slot || a.slot_id === slot));
  return [...new Map(from.flatMap((a) => a.discovered_models).map((m) => [m.model_id, m])).values()];
}

export function withProvider(choice: ModelChoice, provider: string): ModelChoice {
  return { ...choice, provider, accountSlot: "", modelId: startingModel(provider) };
}

export function withAccount(choice: ModelChoice, accounts: readonly AccountInfo[], slot: string): ModelChoice {
  const account = accounts.find((a) => a.slot_id === slot);
  if (!account) return { ...choice, accountSlot: slot };
  return {
    ...choice,
    provider: account.provider_key,
    accountSlot: slot,
    modelId: modelForAccount(account, choice.provider, choice.modelId)
  };
}

const BOUNDARY = /[\s,，.。;；:：?？!！()（）[\]「」/|、]/;

// RATIONALE: mirrors parse_explicit_mentions in group_routing.rs, so the window shows the model of the role that will really answer.
export function mentionedBots(text: string, roster: readonly BindableBot[]): string[] {
  const found: string[] = [];
  const chars = [...text];
  chars.forEach((char, at) => {
    if (char !== "@" || (at > 0 && !BOUNDARY.test(chars[at - 1]))) return;
    const rest = chars.slice(at + 1);
    const end = rest.findIndex((c) => c === "@" || BOUNDARY.test(c));
    const token = (end < 0 ? rest : rest.slice(0, end)).join("");
    const bot = roster.find((b) => b.id.toLowerCase() === token.toLowerCase() || b.display_name === token);
    if (bot && !found.includes(bot.id)) found.push(bot.id);
  });
  return found;
}

export interface AnsweringThread {
  channel_kind: string;
  active_bot_id: string;
  has_explicit_owner?: boolean;
  group_mode?: string;
}

// RATIONALE: a one-to-one thread belongs to one bot. The server ignores a group mode stored there (round_mode in bot_binding.rs), so the window reads it as if there were none.
export function groupModeOf(thread: Pick<AnsweringThread, "channel_kind" | "group_mode"> | undefined): string {
  return thread?.channel_kind === "direct" ? "mentions" : (thread?.group_mode ?? "mentions");
}

export function answersTogether(groupMode: string): boolean {
  return groupMode === "parallel" || groupMode === "sequential" || groupMode === "independent";
}

// RATIONALE: an edit replaces its message and all that follows, and the server decides who answers as if they were already gone.
export function lastReplyBy(
  messages: ReadonlyArray<{ message_id: string; role: string; bot_id: string }>,
  editing?: string
): string | undefined {
  const cut = messages.findIndex((m) => m.message_id === editing);
  return (cut < 0 ? messages : messages.slice(0, cut)).findLast((m) => m.role === "assistant")?.bot_id;
}

export function answeringBots(asked: {
  text: string;
  target: string;
  thread: AnsweringThread | undefined;
  roster: readonly BindableBot[];
  lastReplyBy: string | undefined;
  teamDefault: string;
}): string[] {
  const { thread, target } = asked;
  if (thread?.channel_kind === "direct") return [thread.active_bot_id];
  if (answersTogether(groupModeOf(thread))) return target ? [target] : ["architect", "critic"];
  const named = target ? [target] : mentionedBots(asked.text, asked.roster);
  if (named.length > 0) return named;
  const known = (id: string | undefined) => asked.roster.some((b) => b.id === id);
  if (thread?.has_explicit_owner && known(thread.active_bot_id)) return [thread.active_bot_id];
  return [asked.lastReplyBy && known(asked.lastReplyBy) ? asked.lastReplyBy : asked.teamDefault];
}

export interface BotPick {
  account: string;
  model: string;
  effort: string;
}

const SLOT = "slot:";
const LOGIN = "login:";
export const FOLLOWS_THREAD = "";

export function accountKey(provider: string, slot: string): string {
  return slot ? SLOT + slot : LOGIN + provider;
}

export function accountOf(key: string, accounts: readonly AccountInfo[]): { provider: string; slot: string } | null {
  if (key.startsWith(LOGIN)) return { provider: key.slice(LOGIN.length), slot: "" };
  const account = key.startsWith(SLOT) ? accounts.find((a) => a.slot_id === key.slice(SLOT.length)) : undefined;
  return account ? { provider: account.provider_key, slot: account.slot_id } : null;
}

export function pickOf(bot: BindableBot | null): BotPick {
  const slot = bot?.bound_account_slot?.trim() ?? "";
  const provider = bot?.bound_provider?.trim() ?? "";
  if (!bot?.bound_model_id || (!slot && !provider)) return { account: FOLLOWS_THREAD, model: "", effort: "" };
  return { account: accountKey(provider, slot), model: bot.bound_model_id, effort: bot.bound_effort ?? "" };
}

// RATIONALE: each level follows from the one above it, so a model of another account or a depth the model does not offer can never stay behind.
export function repick(pick: BotPick, change: Partial<BotPick>, accounts: readonly AccountInfo[]): BotPick {
  const next = { ...pick, ...change };
  const account = accountOf(next.account, accounts);
  if (!account) return { account: next.account, model: "", effort: "" };
  const models = modelsFor(account.provider, account.slot, accounts);
  const keep = change.account === undefined && next.model !== "";
  const model = findModelEntry(models, next.model) ?? (keep ? undefined : models[0]);
  const offered = model?.supported_efforts ?? [];
  const effort =
    !next.effort || offered.length === 0 || offered.includes(next.effort)
      ? next.effort
      : offered.includes("high")
        ? "high"
        : offered[offered.length - 1];
  const resolvedModelId = model
    ? (effort && model.effort_model_ids?.[effort] ? model.effort_model_ids[effort] : model.model_id)
    : (keep ? next.model : startingModel(account.provider));
  return { account: next.account, model: resolvedModelId, effort };
}

export function boundFields(pick: BotPick, accounts: readonly AccountInfo[]): Omit<BindableBot, "id" | "display_name"> {
  const account = accountOf(pick.account, accounts);
  const model = pick.model.trim();
  if (!account || !model) return {};
  return {
    bound_provider: account.provider,
    bound_account_slot: account.slot || undefined,
    bound_model_id: model,
    bound_effort: pick.effort || undefined
  };
}
