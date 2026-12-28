import type { Message } from "./i18n.ts";

export interface AutoReviewPrefs {
  enabled: boolean;
  provider: string;
  model_id: string;
  account_slot: string;
}

export interface AutoReviewEvent {
  event_id: number;
  thread_id: string;
  digest: string;
  head_sha: string;
  outcome: string;
  detail: {
    prod_lines?: number;
    security_paths?: string[];
    threshold?: number;
    author_provider?: string;
    author_model?: string;
    reviewer_vendor?: string | null;
    verdict?: string;
    blockers?: number;
    accepted?: number;
    error?: string;
    status?: number;
    waiting?: boolean;
  } | null;
  created_at_ms: number;
}

export interface AutoReviewState {
  prefs: AutoReviewPrefs;
  running: boolean;
  waiting: boolean;
  threshold: number;
  events: AutoReviewEvent[];
}

export const EMPTY_PREFS: AutoReviewPrefs = { enabled: false, provider: "", model_id: "", account_slot: "" };

// RATIONALE: every outcome the server can record has its own plain sentence, so the panel always says why a review did or did not run instead of showing a code.
export const OUTCOME_TEXT: Record<string, Message> = {
  auto_off: "这次改动够大，建议审查。自动审查没有打开，可以手动开始。",
  estop_engaged: "本次自动审查已中止。",
  shutting_down: "应用正在关闭，没有自动审查。",
  plan_mode: "这个话题是计划模式，没有自动审查。",
  turn_failed: "这一轮没有正常结束，没有自动审查。",
  uncommitted_changes: "改动还没有提交。盲审只审已提交的内容，提交后可以手动开始。",
  no_other_vendor: "没有可用的另一家账号，没有自动审查。不会改用同一家的模型。",
  vendor_unknown: "从型号名看不出写代码或审查的模型是哪一家的，没有自动审查。请换一个型号，或改用厂商自己的通道。",
  manual_review_running: "手动审查正在进行，这次自动审查让路了。",
  auto_review_running: "上一次自动审查还没结束，这次没有重复开始。",
  started: "自动审查已开始，可能需要几分钟。",
  passed: "自动审查通过。",
  failed: "自动审查未通过。只做提示，不会自动修改代码，也不会自动再发一轮。",
  error: "自动审查没有完成，可以点“现在审查”重试。",
  wait_stopped: "自动审查已关闭，不再等待提交。",
  wait_expired: "等了 2 小时还没有提交，已停止等待。提交后可以手动开始。"
};

export const WAITING_TEXT: Message = "改动还没有提交。提交后会自动审查（最长等 2 小时）。";

// RATIONALE: "review now" can be refused for reasons that never reach the event list (same diff, too small); each one still gets a sentence.
export const START_REASON: Record<string, Message> = {
  ...OUTCOME_TEXT,
  same_diff: "这份改动已经审过，没有重复审查。",
  below_threshold: "改动还不够大，也没有碰到安全相关文件，不需要审查。",
  no_change: "没有找到新的改动。",
  auto_off: "自动审查没有打开。",
  auto_review_task_failed: "后台任务出错，没有开始。"
};

export const isRunnableSkip = (outcome: string): boolean =>
  outcome === "auto_off" || outcome === "uncommitted_changes" || outcome === "error" || outcome === "wait_expired";

const listeners = new Set<() => void>();
export function onAutoReviewChange(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}
export function notifyAutoReview(): void {
  for (const l of listeners) l();
}

export function latestForThread(events: readonly AutoReviewEvent[], threadId: string): AutoReviewEvent | null {
  return events.find((e) => e.thread_id === threadId) ?? null;
}
