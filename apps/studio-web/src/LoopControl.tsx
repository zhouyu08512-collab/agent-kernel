import React, { useState } from "react";
import type { Message } from "./i18n.ts";
import { describeError, haltSummary, LoopReminder, LoopView, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const REMINDERS: Record<Exclude<LoopReminder, "cache_expired">, Message> = {
  token_growth: "上下文已有约 {tokens} tokens，继续对话会更慢、更贵。",
  long_turn: "刚才这一轮用时超过 10 分钟。"
};

export function LoopControl({
  loop,
  estopEngaged
}: {
  loop: LoopView | null;
  estopEngaged: boolean;
}): React.ReactElement | null {
  const { t, known } = useText();
  const [handoff, setHandoff] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!loop) return null;

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };
  const carried = loop.checkpoint?.target_thread_id === loop.threadId ? loop.checkpoint : null;
  const { halt } = loop;
  const reminders = loop.reminders.filter((r) => r !== "cache_expired");

  return (
    <>
      {carried && (
        <p className="loop-note">
          {t("本话题承接自上一话题的交接记录。")}
          {carried.trust === "current"
            ? t("Git 版本未变化，记录可直接使用。")
            : carried.trust_reason === "verify_first_git_head_drifted"
              ? t("先核对（Verify first）：Git 版本已变化，记录可能过时。")
              : t("先核对（Verify first）：记录中没有实际运行或读取的依据。")}
        </p>
      )}
      {!halt && reminders.length > 0 && (
        <div className="loop-note">
          {reminders.map((r) => (
            <span key={r}>
              {t(REMINDERS[r], { tokens: loop.contextTokens.toLocaleString("en-US") })}
            </span>
          ))}
          <button
            type="button"
            className="btn-mini"
            disabled={busy || estopEngaged}
            onClick={() => void run(() => studioStore.rotateThread())}
          >
            {t("保存交接并新开话题")}
          </button>
          <button
            type="button"
            className="btn-mini"
            onClick={() => studioStore.dismissLoopReminders()}
          >
            {t("知道了")}
          </button>
        </div>
      )}
      {halt && (
        <article className="handoff-card loop-halt" aria-label={t("循环控制")}>
          <header>
            <strong>{halt.level === "paused" ? t("本话题已暂停") : t("本话题已强制停止")}</strong>
          </header>
          <p>{known(haltSummary(halt))}</p>
          {(halt.reason === "repeated_failure" || halt.reason === "no_progress") && (
            <details className="assist-disclosure">
              <summary>{t("查看原文")}</summary>
              <p>{halt.detail}</p>
            </details>
          )}
          <footer>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy || estopEngaged}
              onClick={() => void run(() => studioStore.rotateThread())}
            >
              {t("保存交接并新开话题")}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy || estopEngaged}
              onClick={() => void run(() => studioStore.resumeLoop())}
            >
              {t("继续本话题")}
            </button>
            {halt.checkpoint_id && (
              <button
                type="button"
                className="btn"
                aria-expanded={handoff !== null}
                onClick={() =>
                  handoff !== null
                    ? setHandoff(null)
                    : void run(async () => setHandoff(await studioStore.loadHandoffMarkdown()))
                }
              >
                {handoff !== null ? t("收起交接记录") : t("查看交接记录")}
              </button>
            )}
          </footer>
          {handoff !== null && (
            <pre className="loop-handoff" tabIndex={0} aria-label={t("交接记录内容")}>
              {handoff}
            </pre>
          )}
        </article>
      )}
      {error && (
        <p className="loop-note" role="alert">
          {t("操作没有完成：{reason}", { reason: known(error) })}
        </p>
      )}
    </>
  );
}
