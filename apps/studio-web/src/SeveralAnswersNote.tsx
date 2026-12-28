import { createContext, type ReactElement, useContext } from "react";
import { joinText } from "./say.ts";
import type { StudioState } from "./store";
import type { TurnModel } from "./turnSettings";
import { useText } from "./usePrefs.ts";

// RATIONALE: messages are memoised and only read the turn when a button is pressed. An open edit box has to follow a changed group mode or model by itself, and a context reaches it through the memo.
export const LiveTurn = createContext<{ state: StudioState; model: TurnModel } | null>(null);

export function SeveralAnswersNote({
  text,
  attached,
  editing
}: {
  text: string;
  attached: boolean;
  scheduled?: boolean;
  editing?: string;
}): ReactElement | null {
  const { t, botName } = useText();
  const turn = useContext(LiveTurn);
  if (!turn || (!text.trim() && !attached)) return null;
  const { state, model } = turn;
  const { bots } = model.answering(text, editing);
  const count = bots.length;
  if (count < 2) return null;
  const names = bots.flatMap((id) => state.roster.filter((bot) => bot.id === id).map(botName));
  return (
    <p className="note several-answers" role="status">
      {t("{names} 会各自回答，要用 {count} 份额度。", { names: joinText(names, "、"), count })}
    </p>
  );
}
