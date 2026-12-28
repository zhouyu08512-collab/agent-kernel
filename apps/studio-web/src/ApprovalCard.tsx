import React, { useMemo } from "react";
import type { Message } from "./i18n.ts";
import { studioStore, type ApprovalTicket } from "./store";
import { usePrefs, useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

interface FileChange {
  path: string;
  kind: string;
  move_path: string | null;
  diff: string;
}

interface ChangeNote {
  path: string;
  code: string;
}

type WriteProposal =
  | { type: "files"; changes: FileChange[]; notes?: ChangeNote[] }
  | { type: "command"; command: string; cwd: string; reason: string | null };

const TOOL_LABEL: Record<string, Message> = {
  model_file_change: "模型要修改文件",
  model_command: "模型要在沙箱外运行命令"
};

const PLAIN_LABEL: Record<string, Message> = {
  arena_apply_winner: "采用竞技场的改动",
  arena_undo_winner: "撤销已采用的改动"
};

const KIND_LABEL: Record<string, Message> = { add: "新建", delete: "删除", update: "修改" };

const NOTE_TEXT: Record<string, Message> = {
  run_by_git: "这个文件会被 Git 当作脚本或配置执行，批准前请看清内容。",
  runs_as_settings: "这个文件会被当作设置或命令执行，批准前请看清内容。",
  ignored_by_git: "这个文件被 Git 忽略，检查点不一定能撤回这次改动。",
  other_repository: "这个文件在项目里的另一个 Git 仓库中，检查点不一定能撤回这次改动。",
  undo_unknown: "Git 没有正常回答，这次改动可能撤不回。",
  new_line_ends: "整个文件的换行符也会改变，下面的差异里看不出来。"
};

function readProposal(ticket: ApprovalTicket): WriteProposal | null {
  if (!(ticket.tool_name in TOOL_LABEL)) return null;
  try {
    return JSON.parse(ticket.payload_json) as WriteProposal;
  } catch (_e) {
    return null;
  }
}

function lineKind(change: FileChange, line: string): "add" | "del" | "hunk" | "plain" {
  if (change.kind === "add" && !change.diff.startsWith("@@")) return "add";
  if (change.kind === "delete" && !change.diff.startsWith("@@")) return "del";
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+")) return "add";
  return line.startsWith("-") ? "del" : "plain";
}

function ProposalBody({ proposal }: { proposal: WriteProposal }) {
  const { t, known } = useText();
  if (proposal.type === "command") {
    return (
      <>
        {"host_cwd" in proposal && <p>{t("工作目录")} <code>{proposal.cwd}</code></p>}
        {proposal.reason && <p>{t("模型给出的理由：{reason}", { reason: proposal.reason })}</p>}
        <pre className="diff-code" tabIndex={0} aria-label={t("待批准的命令")}>
          {proposal.command}
        </pre>
      </>
    );
  }
  return (
    <>
      {proposal.changes.map((change) => (
        <div key={change.path} className="approval-change">
          <p>
            {known(KIND_LABEL[change.kind] ?? change.kind)} <code>{change.path}</code>
            {change.move_path && (
              <>
                {" "}
                {t("并移动到")} <code>{change.move_path}</code>
              </>
            )}
          </p>
          {(proposal.notes ?? [])
            .filter((note) => note.code in NOTE_TEXT && (note.path === change.path || note.path === change.move_path))
            .map((note) => (
              <p key={note.code} className="approval-caution">
                {t(NOTE_TEXT[note.code])}
              </p>
            ))}
          <pre className="diff-code" tabIndex={0} aria-label={t("{path} 的待批准改动", { path: change.path })}>
            {change.diff.split("\n").map((line, idx) => (
              <div key={idx} className={`diff-line diff-line-${lineKind(change, line)}`}>
                <span>{line || " "}</span>
              </div>
            ))}
          </pre>
        </div>
      ))}
    </>
  );
}

export function ApprovalCard({
  ticket,
  estopEngaged
}: {
  ticket: ApprovalTicket;
  estopEngaged: boolean;
}): React.ReactElement {
  const { t } = useText();
  const { lang } = usePrefs();
  const label = TOOL_LABEL[ticket.tool_name] ?? PLAIN_LABEL[ticket.tool_name];
  const proposal = useMemo(() => readProposal(ticket), [ticket]);
  const remember = proposal && "remember_host_scope" in proposal && proposal.remember_host_scope === true;
  const expiresAt = new Date(ticket.expires_at_ms).toLocaleTimeString(lang === "en" ? "en-US" : "zh-CN", {
    hour: "2-digit",
    minute: "2-digit"
  });
  return (
    <article className="handoff-card hitl-card">
      <header>
        <strong>{label ? t(label) : t("审批请求：{name}", { name: ticket.tool_name })}</strong>
        <span className="badge warn">{remember ? t("待审阅 · 记住操作") : t("待审阅 · 仅限单次")}</span>
      </header>
      <p>{ticket.summary}</p>
      {proposal && (
        <div className="hitl-body" tabIndex={0} role="region" aria-label={t("待批准的内容")}>
          <ProposalBody proposal={proposal} />
        </div>
      )}
      <p className="note note-small">
        {t("{time} 前有效", { time: expiresAt })} · <code>{ticket.approval_id}</code> · sha256:
        <code>{ticket.payload_sha256.slice(0, 12)}</code>
      </p>
      <footer>
        <SteadyButton
          type="button"
          className="btn btn-primary"
          disabled={estopEngaged}
          onClick={() => void studioStore.allowApprovalOnce(ticket.approval_id)}
        >
          {remember ? t("允许并记住") : t("允许本次（Allow Once）")}
        </SteadyButton>
        <SteadyButton
          type="button"
          className="btn btn-danger"
          onClick={() => void studioStore.rejectApproval(ticket.approval_id)}
        >
          {t("拒绝（零写入）")}
        </SteadyButton>
      </footer>
    </article>
  );
}
