import { useEffect, useState } from "react";
import { answeringBots, type Binding, bindingOf, lastReplyBy, withAccount, withProvider } from "./botModel.ts";
import { type ModelChoice, readChoices, withChoice } from "./scheduleRules.ts";
import { AccountSlotView, BotProfile, ModelFields, PartnerAssistSelection, StudioState } from "./store";

const EFFORTS = ["low", "medium", "high", "xhigh", "max", "ultra"] as const;
export type ReasoningEffort = (typeof EFFORTS)[number];

export interface TurnSettings {
  provider: string;
  accountSlot: string;
  modelId: string;
  effort: ReasoningEffort;
  assist: PartnerAssistSelection;
  setModelId: (id: string) => void;
  setEffort: (effort: ReasoningEffort) => void;
  selectModelEffort: (modelId: string, effort: ReasoningEffort) => void;
  setAssist: (assist: PartnerAssistSelection) => void;
  changeProvider: (provider: string) => void;
  changeAccountSlot: (slot: string) => void;
  apply: (choice: ModelChoice) => void;
}

type Change = (next: (now: ModelChoice) => ModelChoice) => void;

function settingsFor(
  choice: ModelChoice,
  change: Change,
  accounts: AccountSlotView[],
  assist: PartnerAssistSelection,
  setAssist: (assist: PartnerAssistSelection) => void
): TurnSettings {
  return {
    provider: choice.provider,
    accountSlot: choice.accountSlot,
    modelId: choice.modelId,
    effort: EFFORTS.find((level) => level === choice.effort) ?? "low",
    assist,
    setModelId: (modelId) => change((now) => ({ ...now, modelId })),
    setEffort: (effort) => change((now) => ({ ...now, effort })),
    selectModelEffort: (modelId, effort) => change((now) => ({ ...now, modelId, effort })),
    setAssist,
    changeProvider: (provider) => change((now) => withProvider(now, provider)),
    changeAccountSlot: (slot) => change((now) => withAccount(now, accounts, slot)),
    apply: (next) => change(() => next)
  };
}

export function useTurnSettings(accounts: AccountSlotView[]): TurnSettings {
  const [choice, setChoice] = useState<ModelChoice>({
    provider: "auto",
    accountSlot: "",
    modelId: "",
    effort: "low"
  });
  const [assist, setAssist] = useState<PartnerAssistSelection>({
    recommend_workflow: true,
    convert_to_professional_spec: false,
    guided_clarification: true,
    execute_verbatim: false
  });
  return settingsFor(choice, setChoice, accounts, assist, setAssist);
}

export interface FollowedBot {
  bot: BotProfile;
  binding: Binding;
}

export interface TurnModel {
  shown: TurnSettings;
  bound: FollowedBot[];
  following: boolean;
  follow: () => void;
  runsOn: (botId: string) => string;
  answering: (text: string, editing?: string) => { bots: string[]; needsModel: boolean };
  fields: (chosen?: ModelChoice | null, threadId?: string) => ModelFields;
}

const PICKS_KEY = "studio-bot-overrides";

function choiceOf(settings: TurnSettings): ModelChoice {
  const { provider, accountSlot, modelId, effort } = settings;
  return { provider, accountSlot, modelId, effort };
}

// RATIONALE: a choice made by hand while a bound role is being asked belongs to this thread alone, so it is kept apart from the choice every other thread uses.
export function useTurnModel(state: StudioState, settings: TurnSettings, target: string, draft: string): TurnModel {
  const [picks, setPicks] = useState(() => readChoices(localStorage.getItem(PICKS_KEY)));
  useEffect(() => localStorage.setItem(PICKS_KEY, JSON.stringify(picks)), [picks]);
  const threadId = state.activeThreadId;
  const thread = state.threads.find((item) => item.thread_id === threadId);
  const common = choiceOf(settings);
  const picked: ModelChoice | undefined = picks[threadId];
  // RATIONALE: the role picked under the message box goes with the next message only; an edit is sent without it.
  const whoAnswers = (text: string, editing?: string) =>
    answeringBots({
      text,
      target: editing === undefined ? target : "",
      thread,
      roster: state.roster,
      lastReplyBy: lastReplyBy(state.messages, editing),
      teamDefault: state.teamDefaultBot
    });
  const boundAmong = (ids: string[]) =>
    ids.flatMap((id): FollowedBot[] => {
      const bot = state.roster.find((b) => b.id === id);
      const binding = bot && bindingOf(bot, state.accounts, common);
      return bot && binding ? [{ bot, binding }] : [];
    });
  const bound = boundAmong(whoAnswers(draft));
  const following = bound.length > 0 && !picked;
  const now = picked ?? (following ? bound[0].binding.choice : common);
  const pick: Change = (next) => setPicks((all) => withChoice(all, threadId, next(all[threadId] ?? now)));
  return {
    shown:
      picked || following ? settingsFor(now, pick, state.accounts, settings.assist, settings.setAssist) : settings,
    bound,
    following,
    follow: () => setPicks(({ [threadId]: _dropped, ...others }) => others),
    runsOn: (botId) => (picked ?? boundAmong([botId])[0]?.binding.choice ?? common).provider,
    answering: (text, editing) => {
      const bots = whoAnswers(text, editing);
      return { bots, needsModel: !picked && boundAmong(bots).length < bots.length };
    },
    fields: (chosen, inThread = threadId) => {
      const byHand = picks[inThread];
      const asked = byHand ?? chosen ?? common;
      return {
        provider: asked.provider,
        model_id: asked.modelId,
        account_slot: asked.accountSlot || undefined,
        effort: asked.effort || undefined,
        follow_bot_binding: !byHand
      };
    }
  };
}
