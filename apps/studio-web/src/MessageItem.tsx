import React, { memo, RefObject, useEffect, useId, useMemo, useRef, useState } from "react";
import { ActivityTimeline } from "./ActivityTimeline";
import { AttachmentList } from "./attachments";
import { BotAvatar } from "./BotAvatar";
import type { ReplyCitationDraft } from "./Composer";
import { Icon } from "./icons";
import { MarkdownView } from "./MarkdownView";
import { buildNameplate } from "./nameplate";
import { routeSourceLabel } from "./roles";
import { SeveralAnswersNote } from "./SeveralAnswersNote";
import { BotAppearance3D, StudioMessage, describeError, studioStore } from "./store";
import { TurnModel } from "./turnSettings";
import { useText } from "./usePrefs.ts";
import { joinText } from "./say.ts";

export interface TurnContext {
  model: TurnModel;
  selectedBot: string;
}

function useNearViewport(eager: boolean): [RefObject<HTMLElement | null>, boolean] {
  const ref = useRef<HTMLElement>(null);
  const [near, setNear] = useState(eager);
  useEffect(() => {
    if (near || !ref.current) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) setNear(true);
      },
      { root: ref.current.closest(".messages-pane"), rootMargin: "800px 0px" }
    );
    observer.observe(ref.current);
    return () => observer.disconnect();
  }, [near]);
  return [ref, near];
}

interface ExtractedPromptChoice {
  questionId: string;
  questionSnapshot: string;
  options: Array<{ index: number; label: string }>;
}

// Extracts structured 1/2/3 choices ONLY when an assistant message explicitly poses a question + numbered options.
function extractNumberedQuestion(msg: StudioMessage): ExtractedPromptChoice | null {
  const text = msg.content.trim();
  if (!text) return null;
  const lines = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  const optionLines: Array<{ index: number; label: string }> = [];
  let firstOptionIdx = -1;
  for (let i = 0; i < lines.length; i++) {
    const m = /^([1-5])[.、)]\s*(.+)$/.exec(lines[i]);
    if (m) {
      const idx = Number(m[1]);
      if (optionLines.length === 0 && idx === 1) {
        firstOptionIdx = i;
        optionLines.push({ index: idx, label: m[2].replace(/\*\*/g, "").trim() });
      } else if (optionLines.length > 0 && idx === optionLines[optionLines.length - 1].index + 1) {
        optionLines.push({ index: idx, label: m[2].replace(/\*\*/g, "").trim() });
      }
    }
  }
  if (optionLines.length < 2 || optionLines.length > 5) return null;
  const hasQuestionPrompt = /[？?]/.test(text) || /(请选择|你希望|是否允许|哪一种|方案)/.test(text);
  if (!hasQuestionPrompt) return null;
  const questionLine =
    (firstOptionIdx > 0 ? lines[firstOptionIdx - 1] : lines[lines.length - 1])
      .replace(/\*\*/g, "")
      .trim()
      .slice(0, 180) || text.slice(0, 140);
  return {
    questionId: `q-${msg.message_id}`,
    questionSnapshot: questionLine,
    options: optionLines.map((o) => ({
      index: o.index,
      label: o.label.length > 64 ? `${o.label.slice(0, 61)}…` : o.label
    }))
  };
}

function summarizeQuestionQuote(content: string): string {
  const lines = content
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith("```"));
  const questionLine = [...lines].reverse().find((l) => /[？?]$/.test(l)) ?? lines[0] ?? content.trim();
  const clean = questionLine.replace(/\*\*/g, "").trim();
  return clean.length > 160 ? `${clean.slice(0, 157)}…` : clean;
}

function AssistDetails({
  summary,
  onAnchorBeforeToggle
}: {
  summary: Record<string, unknown>;
  onAnchorBeforeToggle?: (triggerEl: HTMLElement) => void;
}): React.ReactElement | null {
  const { t } = useText();
  const summaryRef = useRef<HTMLElement>(null);
  const packId = summary.recommended_method_pack_id;
  const assumptions = Array.isArray(summary.explicit_assumptions) ? (summary.explicit_assumptions as string[]) : [];
  const questions = Array.isArray(summary.decisive_questions) ? (summary.decisive_questions as string[]) : [];
  if (!packId && !summary.professional_spec && questions.length === 0) return null;
  const lock = () => {
    if (summaryRef.current) onAnchorBeforeToggle?.(summaryRef.current);
  };
  return (
    <details className="codex-disclosure" onToggle={lock}>
      <summary ref={summaryRef} className="codex-disclosure-trigger" onPointerDown={lock}>
        <span>{t("搭档辅助对照详情（按需展开）")}</span>
        <span className="codex-disclosure-chevron" aria-hidden="true">
          <Icon name="chevronRight" size={14} />
        </span>
      </summary>
      <div className="codex-disclosure-body assist-disclosure-body">
        {Boolean(packId) && (
          <div className="assist-row">
            <span>
              {t("只读方法包推荐，未自动启用：")} <code>{String(packId)}</code>
            </span>
            <button
              type="button"
              className="btn-mini"
              onClick={() => void studioStore.rejectPartnerProposal(String(packId))}
            >
              {t("拒绝此类建议")}
            </button>
          </div>
        )}
        {Boolean(summary.professional_spec) && (
          <p className="note note-strong">{t("专业规格对照：{spec}", { spec: String(summary.professional_spec) })}</p>
        )}
        {assumptions.length > 0 && <p className="note">{t("显式假设：{items}", { items: joinText(assumptions, "；") })}</p>}
        {questions.length > 0 && (
          <ul className="note-list">
            {questions.map((q) => (
              <li key={q}>{q}</li>
            ))}
          </ul>
        )}
      </div>
    </details>
  );
}

function HandoffCard({
  msg,
  turn,
  estopEngaged
}: {
  msg: StudioMessage;
  turn: RefObject<TurnContext>;
  estopEngaged: boolean;
}): React.ReactElement | null {
  const { t, botName } = useText();
  const [problem, setProblem] = useState<string | null>(null);
  const { handoff } = msg;
  if (!handoff) return null;
  const to = botName({ id: handoff.to_role, display_name: handoff.to_display_name });
  const from = botName({ id: msg.bot_id, display_name: msg.bot_name });
  const status =
    handoff.status === "pending" ? t("待你确认") : handoff.status === "confirmed" ? t("已确认交接") : t("已留在当前负责人");
  return (
    <article className="handoff-card" aria-label={t("角色交接建议")}>
      <header>
        <strong>
          {t(handoff.to_writes_files ? "建议交接给 {name}（可修改文件）" : "建议交接给 {name}（只读）", { name: to })}
        </strong>
        <span className="badge">{status}</span>
      </header>
      <p>{handoff.reason}</p>
      {handoff.status === "pending" && (
        <footer>
          <button
            type="button"
            className="btn btn-primary"
            disabled={estopEngaged}
            onClick={() => {
              const { model } = turn.current;
              setProblem(null);
              studioStore
                .confirmHandoff(msg.message_id, model.fields(), model.shown.assist)
                .catch((err: unknown) => setProblem(t("没有交接：{reason}", { reason: describeError(err) })));
            }}
          >
            {t(handoff.to_writes_files ? "交给{name}继续（可修改文件）" : "交给{name}继续", { name: to })}
          </button>
          <button type="button" className="btn" onClick={() => void studioStore.dismissHandoff(msg.message_id)}>
            {t("留在{name}", { name: from })}
          </button>
        </footer>
      )}
      {problem && (
        <p className="note note-danger" role="status">
          {problem}
        </p>
      )}
    </article>
  );
}

function EditForm({
  msg,
  draft,
  turn,
  onClose,
  onRefused
}: {
  msg: StudioMessage;
  draft: string;
  turn: RefObject<TurnContext>;
  onClose: () => void;
  onRefused: (text: string, err: unknown) => void;
}): React.ReactElement {
  const { t } = useText();
  const [text, setText] = useState(draft);
  const submit = () => {
    const next = text.trim();
    if (!next && !msg.attachments?.length) return;
    onClose();
    const { model, selectedBot } = turn.current;
    const sent = studioStore.editMessage(msg.message_id, {
      ...model.fields(),
      text: next,
      bot_id: selectedBot,
      assist: model.shown.assist
    });
    sent.catch((err: unknown) => onRefused(next, err));
  };
  return (
    <form
      className="field-group message-edit"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <label htmlFor={`edit-msg-${msg.message_id}`} className="visually-hidden">
        {t("编辑消息并重发")}
      </label>
      <textarea
        id={`edit-msg-${msg.message_id}`}
        value={text}
        autoFocus
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
          if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing || e.keyCode === 229) return;
          e.preventDefault();
          submit();
        }}
      />
      <SeveralAnswersNote text={text} attached={Boolean(msg.attachments?.length)} editing={msg.message_id} />
      <div className="button-row">
        <button type="submit" className="btn btn-primary">
          {t("保存并重发")}
        </button>
        <button type="button" className="btn" onClick={onClose}>
          {t("取消")}
        </button>
      </div>
    </form>
  );
}

// Phase J6 (GPT Codex minimal header): sleek single-line role identity; full model/account/route/latency
// metadata is revealed cleanly on demand via native popover toggletip instead of permanent 2-row clutter.
function AssistantHead({
  msg,
  appearance,
  hovered
}: {
  msg: StudioMessage;
  appearance: BotAppearance3D | null | undefined;
  hovered: boolean;
}): React.ReactElement {
  const { t, botName } = useText();
  const popId = useId();
  const streaming = msg.receipt_confirmation === "streaming";
  const plate = buildNameplate(msg);
  const hasToneAlert = !streaming && (plate.tone === "warn" || plate.tone === "danger");
  const modelLine = streaming
    ? t("正在回复，模型待确认")
    : `${plate.parts.join(" · ")}${msg.latency_ms > 0 ? t(" · {seconds} 秒", { seconds: (msg.latency_ms / 1000).toFixed(1) }) : ""}`;

  return (
    <header className="message-head message-head-minimal">
      <BotAvatar
        botId={msg.bot_id}
        appearance={appearance}
        size={24}
        mode={streaming ? "working" : hovered ? "happy" : "idle"}
      />
      <strong className="message-author">{botName({ id: msg.bot_id, display_name: msg.bot_name })}</strong>
      {msg.read_only_forced && <span className="badge danger">{t("强制只读（未获写授权）")}</span>}
      {hasToneAlert && (
        <span className="nameplate-inline-warn" data-tone={plate.tone}>
          {plate.parts[plate.parts.length - 1]}
        </span>
      )}
      <div className="message-meta-anchor">
        <button
          type="button"
          className="message-meta-trigger"
          aria-label={t("查看模型与回执详情")}
          {...({ popovertarget: popId, popovertargetaction: "toggle" } as Record<string, string>)}
        >
          <span className="message-meta-short">
            {streaming ? t("生成中…") : plate.parts[plate.parts.length - 1] || t("详情")}
          </span>
        </button>
        <div
          id={popId}
          className="message-meta-pop"
          role="tooltip"
          {...({ popover: "auto" } as Record<string, string>)}
        >
          <p className="message-meta-pop-line">{modelLine}</p>
          <p className="message-meta-pop-sub">
            {msg.route_source ? routeSourceLabel(msg.route_source) : ""}
            {msg.route_source && msg.execution_mode ? " · " : ""}
            {msg.execution_mode ? (msg.execution_mode === "workspace_write" ? t("可改文件") : t("只读")) : ""}
          </p>
          {plate.detail && <p className="message-meta-pop-sub">{plate.detail}</p>}
        </div>
      </div>
    </header>
  );
}

export const MessageItem = memo(function MessageItem({
  msg,
  appearance,
  eager,
  isLatestAssistant,
  estopEngaged,
  turn,
  onAnchorBeforeToggle,
  onReplyQuote,
  onQuickReplyOption
}: {
  msg: StudioMessage;
  appearance: BotAppearance3D | null | undefined;
  eager: boolean;
  isLatestAssistant?: boolean;
  estopEngaged: boolean;
  turn: RefObject<TurnContext>;
  onAnchorBeforeToggle?: (triggerEl: HTMLElement) => void;
  onReplyQuote?: (citation: ReplyCitationDraft) => void;
  onQuickReplyOption?: (text: string, citation: ReplyCitationDraft) => void;
}): React.ReactElement {
  const { t, known } = useText();
  const [ref, near] = useNearViewport(eager);
  const [editing, setEditing] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [hovered, setHovered] = useState(false);
  const [planNote, setPlanNote] = useState<string | null>(null);
  const isUser = msg.role === "user";
  const settled = msg.receipt_confirmation !== "streaming";

  const extractedChoices = useMemo(
    () => (!isUser && settled && isLatestAssistant ? extractNumberedQuestion(msg) : null),
    [isUser, settled, isLatestAssistant, msg]
  );

  const regenerate = () => {
    const { model } = turn.current;
    setProblem(null);
    studioStore
      .regenerateMessage(msg.message_id, model.fields(), model.shown.assist)
      .catch((err: unknown) => setProblem(t("没有重新生成，原回复保留：{reason}", { reason: describeError(err) })));
  };

  const saveAsPlan = () => {
    setPlanNote(null);
    studioStore
      .saveAsPlan(msg.content)
      .then((path) => setPlanNote(t("已存为计划：{path}", { path })))
      .catch((err: unknown) => setProblem(t("没有存为计划：{reason}", { reason: describeError(err) })));
  };

  const startQuoteReply = () => {
    onReplyQuote?.({
      reply_to_message_id: msg.message_id,
      question_id: `q-${msg.message_id}`,
      quoted_question_snapshot: summarizeQuestionQuote(msg.content)
    });
  };

  return (
    <article
      ref={ref}
      id={`msg-${msg.message_id}`}
      className={isUser ? "message message-user" : "message"}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
    >
      {!isUser && <AssistantHead msg={msg} appearance={appearance} hovered={hovered} />}
      {!isUser && <ActivityTimeline message={msg} onAnchorBeforeToggle={onAnchorBeforeToggle} />}
      <AttachmentList attachments={msg.attachments ?? []} />
      {editing !== null ? (
        <EditForm
          msg={msg}
          draft={editing}
          turn={turn}
          onClose={() => {
            setEditing(null);
            setProblem(null);
          }}
          onRefused={(text, err) => {
            setEditing(text);
            setProblem(t("没有重发，原消息保留：{reason}", { reason: describeError(err) }));
          }}
        />
      ) : isUser ? (
        <div className="message-user-bubble">
          {msg.quoted_question_snapshot && (
            <blockquote className="qa-quote-box">{msg.quoted_question_snapshot}</blockquote>
          )}
          <p className="message-text">{msg.content}</p>
        </div>
      ) : !near ? (
        <p className="message-text">{msg.content}</p>
      ) : (
        <MarkdownView text={known(msg.content)} settled={settled} />
      )}
      {extractedChoices && onQuickReplyOption && !estopEngaged && (
        <div className="qa-option-chips" role="group" aria-label={t("快速选择回复")}>
          {extractedChoices.options.map((opt) => (
            <button
              key={opt.index}
              type="button"
              className="qa-option-chip"
              onClick={() =>
                onQuickReplyOption(`${opt.index}. ${opt.label}`, {
                  reply_to_message_id: msg.message_id,
                  question_id: extractedChoices.questionId,
                  quoted_question_snapshot: extractedChoices.questionSnapshot,
                  selected_choice: opt.label
                })
              }
            >
              <span className="qa-option-num">{opt.index}</span>
              <span>{opt.label}</span>
            </button>
          ))}
          {onReplyQuote && (
            <button type="button" className="qa-option-chip qa-option-custom" onClick={startQuoteReply}>
              {t("自定义回复…")}
            </button>
          )}
        </div>
      )}
      {!isUser && msg.assist_summary && (
        <AssistDetails summary={msg.assist_summary} onAnchorBeforeToggle={onAnchorBeforeToggle} />
      )}
      {!isUser && <HandoffCard msg={msg} turn={turn} estopEngaged={estopEngaged} />}
      {problem && (
        <p className="note note-danger" role="status">
          {problem}
        </p>
      )}
      {planNote && (
        <p className="note" role="status">
          {planNote}
        </p>
      )}
      {settled && editing === null && (
        <div className="message-actions">
          <button type="button" className="btn-mini" onClick={() => void navigator.clipboard?.writeText(msg.content)}>
            <Icon name="copy" size={13} />
            {t("复制")}
          </button>
          {isUser ? (
            <button type="button" className="btn-mini" onClick={() => setEditing(msg.content)}>
              <Icon name="edit" size={13} />
              {t("编辑重发")}
            </button>
          ) : (
            <>
              {onReplyQuote && (
                <button type="button" className="btn-mini" onClick={startQuoteReply}>
                  <Icon name="messagePlus" size={13} />
                  {t("引用回复")}
                </button>
              )}
              <button type="button" className="btn-mini" onClick={regenerate}>
                <Icon name="refresh" size={13} />
                {t("重新生成")}
              </button>
              <button type="button" className="btn-mini" disabled={estopEngaged} onClick={saveAsPlan}>
                <Icon name="note" size={13} />
                {t("存为计划")}
              </button>
            </>
          )}
          <button type="button" className="btn-mini" onClick={() => void studioStore.forkThread(msg.message_id)}>
            <Icon name="fork" size={13} />
            {t("从此处分叉")}
          </button>
        </div>
      )}
    </article>
  );
});
