import { receiptText } from "./diveFollowups.ts";
import { say } from "./say.ts";

export type DiveSpeech = { readonly ended: AbortSignal };
export interface SpokenReceipt {
  pending?: { project_id: string; thread_id: string };
  ok?: boolean;
  error?: string;
  dive_id?: string;
  journal_error?: boolean;
  result?: {
    dry_run?: boolean;
    outcome?: { completed?: boolean; reviewed_result?: string; stop_reason?: string };
    display_check?: { matched: boolean | null; expected?: string } | null;
    scene_check?: { changed: boolean } | null;
  };
  evidence_audit?: {
    ok?: boolean;
    finished?: boolean;
    verified_steps?: number;
    foreground_verified?: boolean;
    unconfirmed_releases?: number;
  } | null;
}

// Never send goals, screen text, model summaries or raw errors to the speaker.
function status(reply: SpokenReceipt, accepted: boolean): string {
  if (reply.result?.dry_run) return "";
  if (reply.pending) return say("这一步需要你确认，请查看桌面任务。");
  if (/estop|emergency_stop|halted|double_escape|cancelled|interrupted/.test(reply.error ?? "")) return "";
  if (reply.ok === false || reply.error) return say("桌面任务没有完成，请查看任务详情。");
  const audit = reply.evidence_audit;
  const result = reply.result;
  // Require the task card's complete evidence check as well as the actual receipt.
  if (accepted && reply.ok === true && receiptText(reply.dive_id) && !reply.journal_error && audit?.ok === true &&
      audit.finished === true && audit.unconfirmed_releases === 0 && result?.outcome?.completed === true) {
    if (audit.foreground_verified && result.outcome.stop_reason === "foreground_verified") {
      return say("已确认目标窗口在前台，未执行应用内操作。");
    }
    if (result.outcome.stop_reason === "done_with_observation" && (audit.verified_steps ?? 0) > 0 &&
        (result.display_check
          ? result.display_check.matched === true && receiptText(result.display_check.expected)
          : receiptText(result.outcome.reviewed_result))) {
      return say("桌面任务已完成，结果已核对。");
    }
  }
  return say("暂时无法核实桌面任务的结果，请查看任务详情。");
}

export class DiveReplies {
  private session = new AbortController();
  private current?: DiveSpeech;
  private listeners = new Set<(text: string) => void>();

  subscribe = (listener: (text: string) => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  // Object identity binds the response to one spoken request. Follow-ups can
  // share a listening session, while each new utterance supersedes old speech.
  begin(): DiveSpeech {
    return this.current = { ended: this.session.signal };
  }

  interrupt(): void {
    this.current = undefined;
  }

  end(): void {
    this.interrupt();
    this.session.abort();
    this.session = new AbortController();
  }

  report(turn: DiveSpeech | undefined, reply: SpokenReceipt, accepted = false): void {
    if (!turn || turn !== this.current || turn.ended.aborted) return;
    if (!reply.pending) this.interrupt();
    const line = status(reply, accepted);
    if (line) for (const listener of this.listeners) listener(line);
  }
}

export const diveReplies = new DiveReplies();
