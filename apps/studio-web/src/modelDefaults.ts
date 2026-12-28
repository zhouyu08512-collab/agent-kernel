// RATIONALE: these are only a starting point for a login whose model list has not been read yet. Each one is a real vendor model; a list read from the account always wins.
export const DEFAULT_MODEL: Record<string, string> = {
  codex_app_server: "gpt-5.3-codex",
  antigravity_acp: "gemini-2.5-pro",
  gemini_cli: "gemini-2.5-pro",
  claude_stream_json: "claude-sonnet-4-5",
  custom_api: "gpt-5.3-codex"
};

export interface FallbackModelOption {
  model_id: string;
  display_name: string;
  supported_efforts: string[];
  default_effort: string;
  effort_model_ids?: Record<string, string>;
}

// RATIONALE: Claude CLI may not always expose a dynamic model discovery endpoint; provide real selectable Claude defaults whenever discovered_models is empty.
export const CLAUDE_FALLBACK_MODELS: ReadonlyArray<FallbackModelOption> = [
  {
    model_id: "claude-sonnet-4-5",
    display_name: "Claude Sonnet 4.5",
    supported_efforts: ["low", "medium", "high"],
    default_effort: "medium"
  },
  {
    model_id: "claude-opus-4-1",
    display_name: "Claude Opus 4.1",
    supported_efforts: ["low", "medium", "high", "max"],
    default_effort: "high"
  },
  {
    model_id: "claude-haiku-4-5",
    display_name: "Claude Haiku 4.5",
    supported_efforts: ["low", "medium"],
    default_effort: "low"
  }
];

interface AccountModels {
  provider_key: string;
  discovered_models: { model_id: string }[];
}

export function effectiveModelsForAccount<T extends { model_id: string }>(
  providerKey: string,
  discovered: readonly T[]
): ReadonlyArray<T | FallbackModelOption> {
  if (discovered.length > 0) return discovered;
  if (providerKey === "claude_stream_json") return CLAUDE_FALLBACK_MODELS;
  return [];
}

export function startingModel(provider: string, account?: AccountModels | null): string {
  const listed = account?.provider_key === provider ? account.discovered_models[0]?.model_id : undefined;
  return listed ?? DEFAULT_MODEL[provider] ?? "";
}

// RATIONALE: choosing an account keeps the model already typed for the same vendor when that account has no list, but never carries one vendor's model over to another vendor.
export function modelForAccount(account: AccountModels, provider: string, current: string): string {
  if (account.discovered_models.length === 0 && account.provider_key === provider) return current;
  return startingModel(account.provider_key, account);
}
