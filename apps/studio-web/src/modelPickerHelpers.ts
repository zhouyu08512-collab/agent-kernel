import type { ReasoningEffort } from "./turnSettings";

export interface QuotaHierarchyLike {
  vendors: ReadonlyArray<{
    accounts: ReadonlyArray<{
      slot_id: string;
      pools: ReadonlyArray<{
        pool_id: string;
        remaining_percent: number | null;
        reset_epoch_ms?: number | null;
      }>;
    }>;
  }>;
}

export function providerToVendor(providerKey: string): string {
  switch (providerKey) {
    case "codex_app_server":
      return "codex";
    case "antigravity_acp":
      return "antigravity";
    case "claude_stream_json":
      return "claude";
    case "gemini_cli":
      return "gemini";
    case "custom_api":
      return "custom_api";
    default:
      return "local";
  }
}

export function vendorForModel(modelId: string, providerKey: string): string {
  const lower = modelId.trim().toLowerCase();
  if (lower.includes("claude")) return "claude";
  if (lower.includes("gpt") || lower.includes("o1") || lower.includes("o3") || lower.includes("o4") || lower.includes("codex")) {
    return "codex";
  }
  if (lower.includes("gemini")) return "gemini";
  return providerToVendor(providerKey);
}

export interface DiscoverableModelLike {
  model_id: string;
  display_name: string;
  supported_efforts: string[];
  default_effort?: string | null;
  effort_model_ids?: Record<string, string>;
}

export const EFFORT_ORDER: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh", "max", "ultra"];

export function pickDefaultEffort(
  supported: string[] | undefined,
  explicitDefault?: string | null
): ReasoningEffort {
  const allowed = EFFORT_ORDER.filter((level) => supported?.includes(level));
  const pool = allowed.length > 0 ? allowed : EFFORT_ORDER;
  if (explicitDefault && pool.includes(explicitDefault as ReasoningEffort)) {
    return explicitDefault as ReasoningEffort;
  }
  if (pool.includes("high")) return "high";
  if (pool.includes("medium")) return "medium";
  return pool[0];
}

export function findModelForId<T extends DiscoverableModelLike>(
  models: readonly T[],
  modelId: string
): T | undefined {
  if (!modelId) return undefined;
  return models.find(
    (m) => m.model_id === modelId || Object.values(m.effort_model_ids ?? {}).includes(modelId)
  );
}

export function modelIdForEffort(
  model: Pick<DiscoverableModelLike, "model_id" | "effort_model_ids"> | undefined,
  effort: ReasoningEffort
): string | undefined {
  if (!model) return undefined;
  return model.effort_model_ids?.[effort] ?? model.model_id;
}

// RATIONALE: same rule as pool_covers_model in the gateway, which decides whether a message is sent.
function poolCoversModel(poolId: string, modelId: string): boolean {
  if (poolId.startsWith("extra:")) return false;
  const model = modelId.toLowerCase();
  if (!model) return true;
  if (poolId === "gemini_models") return model.includes("gemini");
  if (poolId === "claude_gpt") return !model.includes("gemini");
  if (poolId === "seven_day_opus") return model.includes("opus");
  if (poolId === "seven_day_sonnet") return model.includes("sonnet");
  return true;
}

// RATIONALE: every limit that covers the model has to have room, so the emptiest one is what the user can really use; a limit that has reset since it was read says nothing any more.
export function accountQuotaPercent(
  hierarchy: QuotaHierarchyLike | null | undefined,
  slotId: string,
  modelId: string,
  now = Date.now()
): number | null {
  if (!hierarchy || !slotId) return null;
  const node = hierarchy.vendors.flatMap((v) => v.accounts).find((acc) => acc.slot_id === slotId);
  const left = (node?.pools ?? [])
    .filter((pool) => poolCoversModel(pool.pool_id, modelId) && !(pool.reset_epoch_ms && pool.reset_epoch_ms <= now))
    .flatMap((pool) => (pool.remaining_percent === null ? [] : [pool.remaining_percent]));
  return left.length > 0 ? Math.min(...left) : null;
}
