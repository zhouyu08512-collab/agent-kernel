import React, { useEffect, useState } from "react";
import { fill } from "./panelText.tsx";
import { studioStore, type McpConfirmation } from "./store";
import { localTime } from "./say.ts";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

export function McpConfirmationCard({
  request,
  estopEngaged
}: {
  request: McpConfirmation;
  estopEngaged: boolean;
}): React.ReactElement {
  const { t } = useText();
  const [answered, setAnswered] = useState(false);
  const [expired, setExpired] = useState(() => request.expires_at_ms <= Date.now());
  useEffect(() => {
    const timer = window.setTimeout(() => setExpired(true), Math.max(0, request.expires_at_ms - Date.now()));
    return () => window.clearTimeout(timer);
  }, [request.expires_at_ms]);
  const answer = (allow: boolean) => {
    setAnswered(true);
    void studioStore.answerMcpConfirmation(request, allow);
  };
  return (
    <article className="handoff-card hitl-card">
      <header>
        <strong>{t("外部工具请求执行")}</strong>
        <span className="badge warn">{expired ? t("已过期") : t("待审阅 · 仅限单次")}</span>
      </header>
      <p>
        {fill(
          request.workspace_root ? t("{client} 要运行 {tool}，当前项目 {project}") : t("{client} 要运行 {tool}"),
          {
            client: <code>{request.name}</code>,
            tool: <code>{request.tool}</code>,
            project: <code>{request.workspace_root}</code>
          }
        )}
      </p>
      <pre className="diff-code" tabIndex={0} aria-label={t("工具参数（密钥已隐藏）")}>
        {request.arguments_redacted}
      </pre>
      {request.arguments_truncated && (
        <p className="note note-danger">{t("参数太长，只显示了前 4000 个字符。看不到全部内容时，建议拒绝。")}</p>
      )}
      <p className="note note-small">{t("{time} 前有效", { time: localTime(request.expires_at_ms, { hour: "2-digit", minute: "2-digit" }) })}</p>
      <footer>
        <SteadyButton
          type="button"
          className="btn btn-primary"
          disabled={estopEngaged || expired || answered}
          onClick={() => answer(true)}
        >
          {t("允许本次")}
        </SteadyButton>
        <SteadyButton type="button" className="btn btn-danger" disabled={answered} onClick={() => answer(false)}>
          {t("拒绝")}
        </SteadyButton>
      </footer>
    </article>
  );
}
