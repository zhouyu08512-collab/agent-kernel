export type SchedulePreset = "manual" | "balanced" | "quality";

export interface ModelChoice {
  provider: string;
  accountSlot: string;
  modelId: string;
  effort: string;
}

export function sameChoice(a: ModelChoice, b: ModelChoice): boolean {
  return (
    a.provider === b.provider && a.accountSlot === b.accountSlot && a.modelId === b.modelId && a.effort === b.effort
  );
}

export type NextModel = { kind: "keep" } | { kind: "remember" } | { kind: "ask" };

// RATIONALE: a thread keeps the model it began with, because another vendor's program does not know the conversation so far. Whatever the user picks by hand always wins over the preset.
export function nextModel(
  preset: SchedulePreset,
  current: ModelChoice,
  opened: ModelChoice,
  saved: ModelChoice | undefined
): NextModel {
  if (preset === "manual") return { kind: "keep" };
  if (saved) return sameChoice(saved, current) ? { kind: "keep" } : { kind: "remember" };
  return sameChoice(opened, current) ? { kind: "ask" } : { kind: "remember" };
}

const KEPT_THREADS = 300;

export function withChoice(
  saved: Record<string, ModelChoice>,
  threadId: string,
  choice: ModelChoice
): Record<string, ModelChoice> {
  const { [threadId]: _replaced, ...others } = saved;
  const kept = Object.entries(others).slice(-(KEPT_THREADS - 1));
  return Object.fromEntries([...kept, [threadId, choice]]);
}

export function readChoices(raw: string | null): Record<string, ModelChoice> {
  try {
    const all: unknown = JSON.parse(raw ?? "{}");
    if (typeof all !== "object" || all === null || Array.isArray(all)) return {};
    const fields = ["provider", "accountSlot", "modelId", "effort"] as const;
    return Object.fromEntries(
      Object.entries(all as Record<string, ModelChoice | null>).filter((entry): entry is [string, ModelChoice] =>
        fields.every((field) => typeof entry[1]?.[field] === "string") && entry[1]?.provider !== "local_partner"
      )
    );
  } catch {
    return {};
  }
}
