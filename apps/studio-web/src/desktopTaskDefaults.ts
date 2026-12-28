import { DEFAULT_MODEL, effectiveModelsForAccount } from "./modelDefaults.ts";

export const DEFAULT_DESKTOP_GOAL = "";
export const DEFAULT_DESKTOP_MAX_ROUNDS = 0;

export const DESKTOP_BACKEND_PROVIDER: Record<string, string> = {
  codex: "codex_app_server",
  acp: "antigravity_acp",
  claude: "claude_stream_json",
  gemini: "gemini_cli"
};

export const DESKTOP_BACKEND_VENDOR: Record<string, string> = {
  codex: "codex",
  acp: "antigravity",
  claude: "claude",
  gemini: "gemini"
};

export const DESKTOP_DEFAULT_MODELS: Record<string, string> = {
  codex: DEFAULT_MODEL.codex_app_server,
  acp: DEFAULT_MODEL.antigravity_acp,
  claude: DEFAULT_MODEL.claude_stream_json,
  gemini: DEFAULT_MODEL.gemini_cli
};

export interface DesktopAccountLike {
  slot_id: string;
  vendor: string;
  provider_key: string;
  discovered_models: ReadonlyArray<{ model_id: string; display_name: string }>;
}

export interface DesktopModelOption {
  value: string;
  label: string;
  hint?: string;
}

export function desktopModelOptions(
  backend: string,
  accounts: readonly DesktopAccountLike[],
  selectedSlotId: string,
  currentModel: string
): DesktopModelOption[] {
  const providerKey = DESKTOP_BACKEND_PROVIDER[backend] ?? "";
  const vendor = DESKTOP_BACKEND_VENDOR[backend] ?? "";
  const matchingAccounts = accounts.filter((a) => a.vendor === vendor);
  const chosenAccount = selectedSlotId
    ? matchingAccounts.find((a) => a.slot_id === selectedSlotId)
    : matchingAccounts[0];

  const discovered = chosenAccount
    ? chosenAccount.discovered_models
    : matchingAccounts.flatMap((a) => a.discovered_models);
  const effective = effectiveModelsForAccount(providerKey, discovered);

  const options = new Map<string, DesktopModelOption>();
  for (const m of effective) {
    if (!options.has(m.model_id)) {
      options.set(m.model_id, {
        value: m.model_id,
        label: backend === "codex" ? m.model_id : m.display_name || m.model_id,
        hint: backend !== "codex" && m.display_name && m.display_name !== m.model_id ? m.model_id : undefined
      });
    }
  }

  const fallback = DESKTOP_DEFAULT_MODELS[backend];
  if (fallback && !options.has(fallback)) {
    options.set(fallback, { value: fallback, label: fallback });
  }
  const trimmedCurrent = currentModel.trim();
  if (trimmedCurrent && !options.has(trimmedCurrent)) {
    options.set(trimmedCurrent, { value: trimmedCurrent, label: trimmedCurrent });
  }

  return [...options.values()];
}

export function preferredDesktopModel(
  backend: string,
  accounts: readonly DesktopAccountLike[],
  selectedSlotId: string
): string {
  const opts = desktopModelOptions(backend, accounts, selectedSlotId, "");
  return opts[0]?.value ?? DESKTOP_DEFAULT_MODELS[backend] ?? "";
}
