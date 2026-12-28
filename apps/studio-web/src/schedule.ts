import { useEffect, useRef, useSyncExternalStore } from "react";
import { type ModelChoice, nextModel, readChoices, type SchedulePreset, withChoice } from "./scheduleRules.ts";
import { type StudioState, studioStore } from "./store";
import type { TurnSettings } from "./turnSettings";

export interface ScoredModel {
  provider: string;
  account_slot: string;
  model_id: string;
  effort: string;
  display_name: string;
  intelligence: number;
  cost_per_task: number;
  seconds: number;
}

export interface ScheduleStatus {
  preset: SchedulePreset;
  has_key: boolean;
  fetched_at_ms: number | null;
  index_version: string | null;
  stale: boolean;
  matched: ScoredModel[];
  unmatched: { model_id: string; effort: string; display_name: string; account_slot: string }[];
  source_url: string;
}

export type ScheduleNote =
  | { kind: "choosing" }
  | { kind: "chosen"; preset: SchedulePreset; model: ScoredModel; advised: boolean; reason: string; unanswered: boolean }
  | { kind: "not_ready" };

interface View {
  status: ScheduleStatus | null;
  note: ScheduleNote | null;
}

const CHOICES_KEY = "studio-schedule-choices";
let view: View = { status: null, note: null };
const listeners = new Set<() => void>();

function commit(patch: Partial<View>): void {
  view = { ...view, ...patch };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useScheduleView(): View {
  return useSyncExternalStore(subscribe, () => view);
}

async function call(path: string, body?: unknown): Promise<void> {
  const init = body === undefined ? undefined : { method: "POST", body: JSON.stringify(body) };
  commit({ status: await studioStore.api<ScheduleStatus>(path, init) });
}

export const scheduleApi = {
  load: () => call("/api/schedule"),
  setPreset: (preset: SchedulePreset) => call("/api/schedule/preset", { preset }),
  setKey: (apiKey: string) => call("/api/schedule/key", { api_key: apiKey }),
  refresh: () => call("/api/schedule/refresh", {})
};

function choices(): Record<string, ModelChoice> {
  return readChoices(localStorage.getItem(CHOICES_KEY));
}

function remember(threadId: string, choice: ModelChoice): void {
  localStorage.setItem(CHOICES_KEY, JSON.stringify(withChoice(choices(), threadId, choice)));
}

interface Chosen {
  preset: SchedulePreset;
  pick: ScoredModel;
  by: "advisor" | "rule";
  reason: string;
  fallback: string | null;
}

const NOT_ASKED = ["not_asked", "no_choice"];

export function useAutoModel(
  state: StudioState,
  settings: TurnSettings
): (text: string, advice: boolean, needed: boolean) => Promise<ModelChoice | null> {
  const { status } = useScheduleView();
  const preset = status?.preset ?? "manual";
  const threadId = state.activeThreadId;
  const current: ModelChoice = {
    provider: settings.provider,
    accountSlot: settings.accountSlot,
    modelId: settings.modelId,
    effort: settings.effort
  };
  const opened = useRef(current);

  useEffect(() => {
    if (state.connected) void scheduleApi.load().catch(() => undefined);
  }, [state.connected]);

  // RATIONALE: runs when another thread is opened or the preset changes, and only then; what the user picks in between is compared with the values kept here.
  useEffect(() => {
    commit({ note: null });
    const saved = preset === "manual" ? undefined : choices()[threadId];
    if (saved) settings.apply(saved);
    opened.current = saved ?? current;
  }, [threadId, preset]);

  return async (text, advice, needed) => {
    if (!needed) {
      commit({ note: null });
      return null;
    }
    const next = nextModel(preset, current, opened.current, choices()[threadId]);
    if (next.kind === "remember") remember(threadId, current);
    if (next.kind !== "ask") {
      commit({ note: null });
      return null;
    }
    commit({ note: { kind: "choosing" } });
    try {
      const chosen = await studioStore.api<Chosen>("/api/schedule/choose", {
        method: "POST",
        body: JSON.stringify({ text, advice })
      });
      const { pick } = chosen;
      const choice: ModelChoice = {
        provider: pick.provider,
        accountSlot: pick.account_slot,
        modelId: pick.model_id,
        effort: pick.effort
      };
      remember(threadId, choice);
      if (studioStore.getSnapshot().activeThreadId !== threadId) return choice;
      opened.current = choice;
      settings.apply(choice);
      commit({
        note: {
          kind: "chosen",
          preset: chosen.preset,
          model: pick,
          advised: chosen.by === "advisor",
          reason: chosen.reason,
          unanswered: chosen.fallback !== null && !NOT_ASKED.includes(chosen.fallback)
        }
      });
      return choice;
    } catch (err) {
      if (err instanceof Error && err.message === "schedule_not_ready") {
        commit({ note: { kind: "not_ready" } });
        return null;
      }
      commit({ note: null });
      throw err;
    }
  };
}
