import React, { useEffect, useRef, useState } from "react";
import { Icon } from "./icons";
import type { Message } from "./i18n.ts";
import { ActivityFileChange, ActivityStep, StudioMessage } from "./store";
import { say } from "./say.ts";
import { useText } from "./usePrefs.ts";

const KIND_LABEL: Record<ActivityStep["kind"], Message> = {
  thinking: "思考",
  command: "运行命令",
  read: "读取",
  file_change: "修改文件",
  search: "搜索",
  tool: "调用工具",
  permission: "请求权限"
};

const STATUS_LABEL: Record<ActivityStep["status"], Message> = {
  running: "进行中",
  completed: "完成",
  failed: "失败",
  declined: "已拒绝",
  interrupted: "已中断"
};

export function formatDuration(ms: number): string {
  if (ms < 1000) return say("{seconds} 秒", { seconds: "<1" });
  const total = Math.round(ms / 1000);
  const minutes = Math.floor(total / 60);
  return minutes > 0
    ? say("{minutes} 分 {seconds} 秒", { minutes, seconds: total % 60 })
    : say("{seconds} 秒", { seconds: total });
}

function collectChanges(steps: ActivityStep[]): ActivityFileChange[] {
  const byPath = new Map<string, ActivityFileChange>();
  for (const step of steps) {
    if (step.kind !== "file_change" || step.status !== "completed") continue;
    for (const f of step.files) {
      const prev = byPath.get(f.path);
      byPath.set(
        f.path,
        prev ? { ...f, added: prev.added + f.added, removed: prev.removed + f.removed } : f
      );
    }
  }
  return [...byPath.values()];
}

function conciseSummary(steps: ActivityStep[], t: (m: Message, vars?: Record<string, string | number>) => string): string | null {
  const reads = steps.filter((s) => s.kind === "read").length;
  const cmds = steps.filter((s) => s.kind === "command").length;
  const searches = steps.filter((s) => s.kind === "search").length;
  const tools = steps.filter((s) => s.kind === "tool").length;
  const parts = [
    reads > 0 ? t("已读取 {count} 个文件", { count: reads }) : null,
    cmds > 0 ? t("已运行 {count} 条命令", { count: cmds }) : null,
    searches > 0 ? t("已搜索 {count} 次", { count: searches }) : null,
    tools > 0 ? t("已调用 {count} 次工具", { count: tools }) : null
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function ActivityTimeline({
  message,
  onAnchorBeforeToggle
}: {
  message: StudioMessage;
  onAnchorBeforeToggle?: (triggerEl: HTMLElement) => void;
}): React.ReactElement | null {
  const { t, known } = useText();
  const summaryRef = useRef<HTMLElement>(null);
  const steps = message.activity_steps ?? [];
  const streaming = message.receipt_confirmation === "streaming";
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (!streaming) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [streaming, message.message_id]);

  if (!streaming && steps.length === 0) return null;
  const elapsed = Math.max(0, now - message.created_at_ms);
  const headlineTime = streaming
    ? t("正在工作 {time}", { time: formatDuration(Math.floor(elapsed / 1000) * 1000) })
    : message.latency_ms > 0
      ? t("用时 {time}", { time: formatDuration(message.latency_ms) })
      : t("详情");
  if (steps.length === 0) {
    return <div className="activity-timeline note" role="timer">{headlineTime}</div>;
  }
  const changes = collectChanges(steps);
  const added = changes.reduce((sum, f) => sum + f.added, 0);
  const removed = changes.reduce((sum, f) => sum + f.removed, 0);
  const noted = steps.reduce((sum, step) => sum + step.files.filter((f) => f.change === "noted").length, 0);
  const headline = [
    headlineTime,
    changes.length > 0 ? t("改动 {count} 个文件（+{added} -{removed}）", { count: changes.length, added, removed }) : null,
    noted > 0 ? t("{count} 处需要留意", { count: noted }) : null
  ].filter(Boolean);
  const digest = conciseSummary(steps, t);

  const lockAnchor = () => {
    if (summaryRef.current) onAnchorBeforeToggle?.(summaryRef.current);
  };

  return (
    <details
      className="codex-disclosure activity-timeline"
      onToggle={() => {
        if (summaryRef.current) onAnchorBeforeToggle?.(summaryRef.current);
      }}
    >
      <summary
        ref={summaryRef}
        className="codex-disclosure-trigger"
        onPointerDown={lockAnchor}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") lockAnchor();
        }}
      >
        <span>{headline.join(" · ")}</span>
        <span className="codex-disclosure-chevron" aria-hidden="true">
          <Icon name="chevronRight" size={14} />
        </span>
      </summary>
      <div className="codex-disclosure-body">
        {digest && <p className="activity-digest">{digest}</p>}
        <ol className="activity-steps">
          {steps.map((step) => (
            <li key={step.step_id} data-status={step.status}>
              <div className="activity-step-head">
                <strong>{t(KIND_LABEL[step.kind])}</strong>
                {step.title && <code>{step.title}</code>}
                <span className="activity-step-meta">
                  {t(STATUS_LABEL[step.status])}
                  {step.duration_ms !== null && ` · ${formatDuration(step.duration_ms)}`}
                </span>
              </div>
              {step.detail && <p>{known(step.detail)}</p>}
              {step.kind !== "command" && step.files.length > 0 && (
                <ul>
                  {step.files.map((f) => (
                    <li key={f.path}>
                      <code>{f.path}</code>
                      {f.change !== "read" && f.change !== "noted" && ` +${f.added} -${f.removed}`}
                    </li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ol>
      </div>
    </details>
  );
}
