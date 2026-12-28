import React, { useCallback, useEffect, useState } from "react";
import {
  AutoReviewState,
  isRunnableSkip,
  latestForThread,
  onAutoReviewChange,
  OUTCOME_TEXT,
  START_REASON,
  WAITING_TEXT
} from "./autoReview.ts";
import { Icon } from "./icons";
import { localTime } from "./say.ts";
import { describeError, StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

export function AutoReviewCard({ state, active }: { state: StudioState; active: boolean }): React.ReactElement | null {
  const { t, known } = useText();
  const [data, setData] = useState<AutoReviewState | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);

  const refresh = useCallback(async () => {
    setData(await studioStore.api<AutoReviewState>("/api/review/auto"));
  }, []);

  useEffect(() => {
    if (!active) return;
    const load = () =>
      refresh().catch((err: unknown) => setProblem(t("自动审查状态没有读出来：{reason}", { reason: describeError(err) })));
    load();
    return onAutoReviewChange(load);
  }, [active, state.activeWorkspaceId, refresh]);

  if (!data) return problem ? <p className="note note-danger">{problem}</p> : null;
  const event = latestForThread(data.events, state.activeThreadId);
  const detail = event?.detail ?? {};
  const outcome = event?.outcome ?? "";
  const busy = data.running || outcome === "started";
  const offerRun = isRunnableSkip(outcome) && !(outcome === "uncommitted_changes" && data.waiting);

  const runNow = async () => {
    if (!event) return;
    setProblem(null);
    setStarting(true);
    try {
      const res = await studioStore.api<{ started: boolean; reason?: string }>("/api/review/auto/run-now", {
        method: "POST",
        body: JSON.stringify({ thread_id: event.thread_id, author_provider: detail.author_provider ?? "", author_model: detail.author_model ?? "" })
      });
      if (!res.started) {
        const reason = res.reason && START_REASON[res.reason] ? known(START_REASON[res.reason]) : (res.reason ?? "");
        setProblem(t("没有开始：{reason}", { reason }));
      }
      await refresh();
    } catch (err) {
      setProblem(t("没有开始审查：{reason}", { reason: describeError(err) }));
    } finally {
      setStarting(false);
    }
  };

  return (
    <div className="inspector-card" aria-live="polite">
      <h2 className="section-heading">{t("自动盲审")}</h2>
      <p className="note">
        {data.prefs.enabled
          ? t("已打开。生产代码改动超过 {threshold} 行，或碰到安全相关文件时，会请另一家的模型审查。", {
              threshold: data.threshold
            })
          : t("没有打开，只做提示。在「设置 › 模型与调度」里打开后会自动开始，并消耗另一家账号的额度。")}
      </p>
      {event && (
        <div className="auto-review-event">
          <p className={outcome === "failed" || outcome === "error" ? "note note-danger" : "note"}>
            {outcome === "uncommitted_changes" && data.waiting
              ? known(WAITING_TEXT)
              : OUTCOME_TEXT[outcome]
                ? known(OUTCOME_TEXT[outcome])
                : outcome}
          </p>
          <p className="note note-small">
            {detail.prod_lines === undefined
              ? localTime(event.created_at_ms)
              : t("生产代码 {lines} 行 · {time}", { lines: detail.prod_lines, time: localTime(event.created_at_ms) })}
            {event.head_sha && (
              <>
                {" · "}
                <code>{event.head_sha.slice(0, 8)}</code>
              </>
            )}
          </p>
          {(detail.security_paths ?? []).length > 0 && (
            <p className="note note-small">
              {t("涉及安全相关文件：")}
              {(detail.security_paths ?? []).map((p) => (
                <code key={p} className="auto-review-path">
                  {p}
                </code>
              ))}
            </p>
          )}
          {outcome === "failed" && (
            <p className="note">{t("{count} 个阻断问题，详情见下方的审查记录。", { count: detail.blockers ?? 0 })}</p>
          )}
          {outcome === "error" && detail.error && (
            <p className="note note-small">
              <code>{detail.error}</code>
            </p>
          )}
          {offerRun && (
            <button
              type="button"
              className="btn"
              disabled={starting || busy || state.estopEngaged || !data.prefs.provider || !data.prefs.model_id}
              onClick={() => void runNow()}
            >
              <Icon name="check" size={14} />
              {starting ? t("正在开始") : t("现在审查（消耗另一家账号的额度）")}
            </button>
          )}
          {offerRun && (!data.prefs.provider || !data.prefs.model_id) && (
            <p className="note note-small">{t("先在设置里选好由谁审查。")}</p>
          )}
        </div>
      )}
      {problem && (
        <p className="note note-danger" role="status">
          {problem}
        </p>
      )}
    </div>
  );
}
