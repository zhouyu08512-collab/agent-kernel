import React, { useEffect, useId, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { ApprovalCard } from "./ApprovalCard";
import { McpConfirmationCard } from "./McpConfirmationCard";
import { AttachmentList, uploadAttachment } from "./attachments";
import {
  applyCompletion,
  botItems,
  CompletionItem,
  CompletionTrigger,
  findTrigger,
  groupCommand,
  parseRule,
  slashItems
} from "./completion";
import { BotAvatar } from "./BotAvatar";
import { Icon, type IconName } from "./icons";
import { LoopControl } from "./LoopControl";
import { ScheduleNoteLine } from "./ScheduleNote";
import { ModelPicker } from "./ModelPicker";
import { PopPanel } from "./PopPanel";
import { wantsSend } from "./prefs.ts";
import { roleWritesFiles } from "./roles";
import { isDirect } from "./railThreads.ts";
import type { SerenaPlayback } from "./SerenaPlayback";
import { AttachmentView, PartnerAssistSelection, StudioState, describeError, studioStore } from "./store";
import { TurnModel, TurnSettings } from "./turnSettings";
import { MOD_KEY, usePrefs, useText } from "./usePrefs.ts";
import { VoiceButtons, VoiceFloatingBar, VoiceSession } from "./VoiceSession";
import { joinText } from "./say.ts";
import { useMcpPending } from "./mcpPending.ts";
import { SeveralAnswersNote } from "./SeveralAnswersNote";

type PermissionMode = "plan" | "ask" | "auto";

const GROUP_MODES: ReadonlyArray<{ value: string; label: Message; hint: Message }> = [
  { value: "mentions", label: "按提及路由", hint: "点名谁就由谁回答，点名几个就用几份额度" },
  { value: "designated", label: "指定负责人", hint: "始终由当前负责人回答" },
  { value: "parallel", label: "并行讨论", hint: "多个角色同时回答" },
  { value: "sequential", label: "顺序接力", hint: "后一个能看到前一个的回答" },
  { value: "independent", label: "盲审独立", hint: "互相看不到对方的回答" }
];

const PERMISSION_MODES: ReadonlyArray<{ value: PermissionMode; label: Message; hint: Message }> = [
  { value: "plan", label: "只读规划", hint: "Plan，不改动任何文件" },
  { value: "ask", label: "逐次审阅", hint: "Ask，每次改动前先问你" },
  { value: "auto", label: "边界自动", hint: "Auto，只在工作区内自动执行" }
];

const COMMAND_PERMISSION: Record<string, PermissionMode> = { "/plan": "plan", "/ask": "ask", "/auto": "auto" };

const ASSIST_OPTIONS: ReadonlyArray<{ key: keyof PartnerAssistSelection; label: Message }> = [
  { key: "recommend_workflow", label: "推荐专业工作流" },
  { key: "convert_to_professional_spec", label: "转换为专业需求" },
  { key: "guided_clarification", label: "引导式提问" },
  { key: "execute_verbatim", label: "按原话执行（跳过建议）" }
];

function toggleAssist(
  assist: PartnerAssistSelection,
  key: keyof PartnerAssistSelection,
  on: boolean
): PartnerAssistSelection {
  if (key !== "execute_verbatim") return { ...assist, [key]: on, execute_verbatim: false };
  return {
    recommend_workflow: false,
    convert_to_professional_spec: false,
    guided_clarification: false,
    execute_verbatim: on
  };
}

export function QueueBar({ state }: { state: StudioState }): React.ReactElement | null {
  const { t, known, botName } = useText();
  const nameOf = (id: string) => botName(state.roster.find((b) => b.id === id) ?? { id, display_name: id });
  const [problem, setProblem] = useState<string | null>(null);
  const waiting = state.threadQueue.filter((item) => item.status !== "claimed");
  const parked = !state.turnBusy && waiting.some((item) => item.status === "queued");
  const [showWhy, setShowWhy] = useState(false);
  // RATIONALE: between a finished reply and the next queued one the thread is idle for a moment, which is not worth a notice.
  useEffect(() => {
    if (!parked) return setShowWhy(false);
    const timer = window.setTimeout(() => setShowWhy(true), 1500);
    return () => window.clearTimeout(timer);
  }, [parked]);
  if (waiting.length === 0) return null;
  const run = (action: Promise<void>) => {
    setProblem(null);
    action.catch((err: unknown) => setProblem(t("操作没有完成：{reason}", { reason: known(describeError(err)) })));
  };
  return (
    <div className="queue-bar" role="group" aria-label={t("排队的消息")}>
      {waiting.map((item) => (
        <div key={item.queue_id} className="queue-chip">
          <span className={`badge ${item.status === "paused_after_crash" ? "warn" : ""}`}>
            {item.status === "paused_after_crash" ? t("崩溃暂停") : t("队列")}
          </span>
          {item.target_bot_ids.length > 0 && (
            <span className="badge">
              {t("发送给")} {joinText(item.target_bot_ids.map(nameOf), "、")}
            </span>
          )}
          <span className="queue-text">{item.prompt || t("（仅图片）")}</span>
          <button
            type="button"
            className="btn-mini"
            disabled={state.estopEngaged}
            onClick={() => run(studioStore.dispatchQueueItem(item.queue_id))}
          >
            {t("立即发送")}
          </button>
          <button type="button" className="btn-mini" onClick={() => run(studioStore.cancelQueueItem(item.queue_id))}>
            {t("取消")}
          </button>
        </div>
      ))}
      {showWhy && (
        <p className="note" role="status">
          {t("没有自动发送：上一条回复被停下或出错，或者应用重启过。可以立即发送，也可以取消；下一条回复正常结束后也会接着发送。")}
        </p>
      )}
      {problem && (
        <p className="note note-danger" role="status">
          {problem}
        </p>
      )}
    </div>
  );
}

type AddPage = "main" | "mention" | "group" | "assist";

function MenuRow({
  icon,
  label,
  hint,
  selected,
  more,
  id,
  onClick
}: {
  icon: IconName;
  label: string;
  hint?: string;
  selected?: boolean;
  more?: boolean;
  id?: string;
  onClick: () => void;
}): React.ReactElement {
  return (
    <button type="button" id={id} className="menu-row" aria-pressed={selected} onClick={onClick}>
      <Icon name={icon} />
      <span className="menu-row-label">{label}</span>
      {hint && <kbd>{hint}</kbd>}
      {selected && <Icon name="check" size={14} />}
      {more && <Icon name="chevronRight" size={14} />}
    </button>
  );
}

const PERMISSION_ICONS: Record<PermissionMode, IconName> = { plan: "layers", ask: "shield", auto: "zap" };

function AddMenu({
  state,
  settings,
  explicitTarget,
  onTarget,
  onPickFiles,
  onSideNote,
  onOpenArena
}: {
  state: StudioState;
  settings: TurnSettings;
  explicitTarget: string;
  onTarget: (botId: string) => void;
  onPickFiles: () => void;
  onSideNote: () => void;
  onOpenArena: () => void;
}): React.ReactElement {
  const { t, botName } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [page, setPage] = useState<AddPage | null>(null);
  const thread = state.threads.find((item) => item.thread_id === state.activeThreadId);
  const direct = isDirect(thread);
  const permission = thread?.permission_mode ?? "auto";
  const groupMode = thread?.group_mode ?? "mentions";
  const close = () => setPage(null);
  const then = (action: () => void) => () => {
    close();
    action();
  };
  const back = (label: string) => (
    <button type="button" className="menu-row menu-back" onClick={() => setPage("main")}>
      <Icon name="back" size={14} />
      <span className="menu-row-label">{label}</span>
    </button>
  );
  return (
    <>
      <button
        ref={triggerRef}
        id="composer-add"
        type="button"
        className="icon-btn"
        aria-label={t("添加内容或切换模式")}
        title={t("添加内容或切换模式")}
        aria-haspopup="dialog"
        aria-expanded={page !== null}
        onClick={() => setPage(page === null ? "main" : null)}
      >
        <Icon name="plus" size={18} />
      </button>
      {page !== null && (
        <PopPanel triggerRef={triggerRef} label={t("添加内容或切换模式")} width={264} height={430} onClose={close}>
          {page === "main" && (
            <>
              <p className="menu-title">{t("添加内容")}</p>
              <MenuRow icon="image" label={t("添加图片")} onClick={then(onPickFiles)} />
              {!direct && <MenuRow icon="at" label={t("点名角色")} more onClick={() => setPage("mention")} />}
              <MenuRow icon="note" label={t("旁路追问")} hint={`${MOD_KEY} ⇧ K`} onClick={then(onSideNote)} />
              <hr className="menu-rule" />
              <p className="menu-title">{t("执行权限")}</p>
              {PERMISSION_MODES.map((mode) => (
                <MenuRow
                  key={mode.value}
                  id={`permission-mode-${mode.value}`}
                  icon={PERMISSION_ICONS[mode.value]}
                  label={t(mode.label)}
                  hint={`/${mode.value}`}
                  selected={permission === mode.value}
                  onClick={then(() => thread && void studioStore.setThreadPermissionMode(thread.thread_id, mode.value))}
                />
              ))}
              <hr className="menu-rule" />
              <p className="menu-title">{t("协作方式")}</p>
              {!direct && <MenuRow icon="bot" label={t("群聊协作模式")} more onClick={() => setPage("group")} />}
              <MenuRow icon="sparkle" label={t("搭档前置辅助")} more onClick={() => setPage("assist")} />
              <MenuRow icon="fork" label={t("多厂商对比（竞技场）")} onClick={then(onOpenArena)} />
            </>
          )}
          {page === "mention" && (
            <>
              {back(t("点名角色"))}
              {state.roster.map((bot) => (
                <button
                  key={bot.id}
                  type="button"
                  className="menu-row"
                  data-target={bot.id}
                  aria-pressed={explicitTarget === bot.id}
                  onClick={then(() => onTarget(explicitTarget === bot.id ? "" : bot.id))}
                >
                  <BotAvatar botId={bot.id} appearance={bot.appearance} size={20} mode="idle" />
                  <span className="menu-row-label">{botName(bot)}</span>
                  <kbd>{(bot.writes_files ?? roleWritesFiles(bot.id)) ? t("可改文件") : t("只读")}</kbd>
                  {explicitTarget === bot.id && <Icon name="check" size={14} />}
                </button>
              ))}
            </>
          )}
          {page === "group" && (
            <>
              {back(t("群聊协作模式"))}
              {GROUP_MODES.map((mode) => (
                <label key={mode.value} className="menu-choice">
                  <input
                    id={`group-mode-${mode.value}`}
                    type="radio"
                    name="group_mode"
                    checked={groupMode === mode.value}
                    onChange={() => thread && void studioStore.setThreadGroupMode(thread.thread_id, mode.value)}
                  />
                  <span>
                    {t(mode.label)}
                    <small>{t(mode.hint)}</small>
                  </span>
                </label>
              ))}
            </>
          )}
          {page === "assist" && (
            <>
              {back(t("搭档前置辅助"))}
              {ASSIST_OPTIONS.map((option) => (
                <label key={option.key} className="menu-choice">
                  <input
                    type="checkbox"
                    checked={settings.assist[option.key]}
                    onChange={(e) => settings.setAssist(toggleAssist(settings.assist, option.key, e.target.checked))}
                  />
                  <span>{t(option.label)}</span>
                </label>
              ))}
            </>
          )}
        </PopPanel>
      )}
    </>
  );
}

function ModeChip({ label, onClear, clearLabel }: { label: string; onClear: () => void; clearLabel: string }): React.ReactElement {
  return (
    <span className="mode-chip">
      {label}
      <button type="button" aria-label={clearLabel} title={clearLabel} onClick={onClear}>
        <Icon name="close" size={12} />
      </button>
    </span>
  );
}

function useCompletion(state: StudioState, trigger: CompletionTrigger | null, direct: boolean): CompletionItem[] {
  const { t, botName } = useText();
  const [files, setFiles] = useState<{ query: string; items: CompletionItem[] }>({ query: "", items: [] });
  const query = trigger?.kind === "mention" ? trigger.query : null;
  useEffect(() => {
    if (query === null) return;
    let current = true;
    const timer = window.setTimeout(() => {
      studioStore
        .api<{ files: Array<{ path: string }> }>(`/api/workspace/files?limit=8&q=${encodeURIComponent(query)}`)
        .then((res) => {
          if (!current) return;
          const items = res.files.map((f) => ({
            id: `file-${f.path}`,
            label: f.path,
            hint: t("文件"),
            insert: `@${f.path} `
          }));
          setFiles({ query, items });
        })
        .catch(() => current && setFiles({ query, items: [] }));
    }, 120);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query]);
  if (!trigger) return [];
  if (trigger.kind === "slash") return slashItems(trigger.query, direct);
  return [...botItems(state.roster, trigger.query, botName), ...(files.query === query ? files.items : [])].slice(0, 12);
}

export interface ReplyCitationDraft {
  reply_to_message_id: string;
  question_id?: string;
  quoted_question_snapshot: string;
  selected_choice?: string;
}

export function Composer({
  state,
  model,
  serena,
  selectedBot,
  explicitTarget,
  setExplicitTarget,
  draft,
  setDraft,
  attachments,
  setAttachments,
  replyCitation,
  onClearReplyCitation,
  sending,
  sendTyped,
  onSideNote,
  onOpenArena
}: {
  state: StudioState;
  model: TurnModel;
  serena: SerenaPlayback;
  selectedBot: string;
  explicitTarget: string;
  setExplicitTarget: (botId: string) => void;
  draft: string;
  setDraft: React.Dispatch<React.SetStateAction<string>>;
  attachments: AttachmentView[];
  setAttachments: React.Dispatch<React.SetStateAction<AttachmentView[]>>;
  replyCitation?: ReplyCitationDraft | null;
  onClearReplyCitation?: () => void;
  sending: boolean;
  sendTyped: (text: string, attached?: string[], citation?: ReplyCitationDraft | null) => Promise<void>;
  onSideNote: () => void;
  onOpenArena: () => void;
}): React.ReactElement {
  const { t, known, botName } = useText();
  const settings = model.shown;
  const { sendKey, busyAction } = usePrefs();
  const listId = useId();
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const [trigger, setTrigger] = useState<CompletionTrigger | null>(null);
  const [active, setActive] = useState(0);
  const [uploading, setUploading] = useState(0);
  const [dropping, setDropping] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const thread = state.threads.find((t) => t.thread_id === state.activeThreadId);
  const direct = isDirect(thread);
  const items = useCompletion(state, trigger, direct);
  const target = state.roster.find((bot) => bot.id === explicitTarget);
  const permission = PERMISSION_MODES.find((mode) => mode.value === (thread?.permission_mode ?? "auto"));
  const group = direct ? undefined : GROUP_MODES.find((mode) => mode.value === thread?.group_mode);
  const pending = state.approvals.filter((a) => a.status === "pending");
  const mcpPending = useMcpPending(state.mcpConfirmations, state.connected);
  const busy = sending || state.turnBusy;
  const hasContent = Boolean(draft.trim()) || attachments.length > 0;
  const needsGroup = direct && groupCommand(draft) !== undefined;
  const canSend = hasContent && uploading === 0 && !state.estopEngaged && !needsGroup;
  const attachmentIds = attachments.length > 0 ? attachments.map((a) => a.attachment_id) : undefined;

  const refreshTrigger = (text: string, caret: number) => {
    setTrigger(findTrigger(text, caret));
    setActive(0);
  };

  const pick = (item: CompletionItem) => {
    if (!trigger) return;
    const next = applyCompletion(draft, trigger, item.insert);
    setDraft(next.text);
    setTrigger(findTrigger(next.text, next.caret));
    setActive(0);
    const permission = COMMAND_PERMISSION[item.label];
    const group = groupCommand(item.label);
    if (thread && permission) void studioStore.setThreadPermissionMode(thread.thread_id, permission);
    if (thread && group) void studioStore.setThreadGroupMode(thread.thread_id, group);
    requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.setSelectionRange(next.caret, next.caret);
    });
  };

  const addFiles = async (files: File[]) => {
    if (files.length === 0) return;
    setProblem(null);
    setUploading((n) => n + files.length);
    const failures: string[] = [];
    for (const file of files) {
      try {
        const added = await uploadAttachment(file);
        setAttachments((list) => [...list, added]);
      } catch (err) {
        failures.push(err instanceof Error ? err.message : String(err));
      } finally {
        setUploading((n) => n - 1);
      }
    }
    if (failures.length > 0) setProblem(t("没有添加：{names}", { names: joinText(failures, "；") }));
  };

  const deliver = (send: (text: string) => Promise<void>) => {
    const text = draft.trim();
    const kept = attachments;
    setDraft("");
    setAttachments([]);
    setProblem(null);
    send(text).catch((err: unknown) => {
      setDraft((typed) => (typed.trim() ? `${text}\n${typed}` : text));
      setAttachments((added) => [...kept, ...added]);
      setProblem(t("没有发出，内容已放回输入框：{reason}", { reason: describeError(err) }));
    });
  };

  const turn = {
    bot_id: selectedBot,
    target_bot_ids: explicitTarget ? [explicitTarget] : [],
    channel: "text",
    ...model.fields(),
    assist: settings.assist,
    auto_speak: serena.shouldSpeakForChannel("text"),
    attachments: attachmentIds
  };
  const forgetTarget = () => setExplicitTarget("");
  const queueDraft = () => deliver((text) => studioStore.enqueueMessage({ ...turn, text }).then(forgetTarget));
  const steerDraft = () =>
    deliver((text) => studioStore.steerActiveTurn({ ...turn, text }).then(forgetTarget));
  const submit = () => {
    if (!canSend) return;
    const currentCitation = replyCitation ?? null;
    if (!busy || parseRule(draft)) {
      onClearReplyCitation?.();
      deliver((text) => sendTyped(text, attachmentIds, currentCitation));
    } else if (busyAction === "queue") queueDraft();
    else steerDraft();
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (items.length > 0) {
      const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
      if (step !== 0) {
        e.preventDefault();
        setActive((active + step + items.length) % items.length);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        pick(items[Math.min(active, items.length - 1)]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setTrigger(null);
        return;
      }
    }
    if (wantsSend(e, sendKey)) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <form
      className="composer"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDropping(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropping(false);
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDropping(false);
        void addFiles([...e.dataTransfer.files]);
      }}
    >
      <ScheduleNoteLine />
      <QueueBar state={state} />
      <LoopControl
        key={state.activeThreadId}
        loop={state.loop?.threadId === state.activeThreadId ? state.loop : null}
        estopEngaged={state.estopEngaged}
      />
      {pending.length + mcpPending.length > 0 && (
        <section className="hitl-stack" aria-label={t("待人工审批的执行请求")}>
          {pending.map((ticket) => (
            <ApprovalCard key={ticket.approval_id} ticket={ticket} estopEngaged={state.estopEngaged} />
          ))}
          {mcpPending.map((request) => (
            <McpConfirmationCard key={request.ticket} request={request} estopEngaged={state.estopEngaged} />
          ))}
        </section>
      )}
      <VoiceFloatingBar
        voice={state.voice}
        speakEnabled={serena.effectiveAutoSpeak}
        onToggleSpeak={serena.toggleVoiceSpeak}
        onStopReading={serena.speaking ? serena.interrupt : null}
        estopEngaged={state.estopEngaged}
      />
      <div className="composer-box" data-dropping={dropping || undefined}>
        {replyCitation && (
          <div className="composer-reply-quote" role="note">
            <span className="composer-reply-quote-text">{replyCitation.quoted_question_snapshot}</span>
            <button
              type="button"
              className="icon-btn"
              aria-label={t("取消引用")}
              title={t("取消引用")}
              onClick={onClearReplyCitation}
            >
              <Icon name="close" size={13} />
            </button>
          </div>
        )}
        {items.length > 0 && (
          <div id={listId} role="listbox" aria-label={t("补全建议")} className="completion">
            {items.map((item, index) => (
              <div
                key={item.id}
                id={`${listId}-${index}`}
                role="option"
                className="select-option"
                aria-selected={index === active}
                data-active={index === active}
                onPointerMove={() => setActive(index)}
                onPointerDown={(e) => e.preventDefault()}
                onClick={() => pick(item)}
              >
                <span className="select-option-label">{item.label}</span>
                <span className="select-option-hint">{known(item.hint)}</span>
              </div>
            ))}
          </div>
        )}
        <AttachmentList
          attachments={attachments}
          onRemove={(id) => setAttachments((list) => list.filter((a) => a.attachment_id !== id))}
        />
        <label htmlFor="prompt-input" className="visually-hidden">
          {t("输入对话内容或任务目标")}
        </label>
        <textarea
          ref={inputRef}
          id="prompt-input"
          rows={1}
          value={draft}
          placeholder={t("输入目标或需求，@ 点名角色或文件，/ 用命令，可拖入图片")}
          disabled={state.estopEngaged}
          aria-autocomplete="list"
          aria-controls={items.length > 0 ? listId : undefined}
          aria-activedescendant={items.length > 0 ? `${listId}-${Math.min(active, items.length - 1)}` : undefined}
          onChange={(e) => {
            setDraft(e.target.value);
            refreshTrigger(e.target.value, e.target.selectionStart);
          }}
          onBlur={() => setTrigger(null)}
          onClick={(e) => refreshTrigger(draft, e.currentTarget.selectionStart)}
          onKeyDown={onKeyDown}
          onPaste={(e) => {
            const files = [...e.clipboardData.files];
            if (files.length === 0) return;
            e.preventDefault();
            void addFiles(files);
          }}
        />
        <div className="composer-bar">
          <AddMenu
            state={state}
            settings={settings}
            explicitTarget={explicitTarget}
            onTarget={setExplicitTarget}
            onPickFiles={() => fileRef.current?.click()}
            onSideNote={onSideNote}
            onOpenArena={onOpenArena}
          />
          <input
            ref={fileRef}
            type="file"
            accept="image/*"
            multiple
            hidden
            aria-label={t("选择图片")}
            onChange={(e) => {
              void addFiles([...(e.target.files ?? [])]);
              e.target.value = "";
            }}
          />
          {target && (
            <ModeChip
              label={t("发送给 {name}", { name: botName(target) })}
              clearLabel={t("不再点名")}
              onClear={() => setExplicitTarget("")}
            />
          )}
          {thread && permission && permission.value !== "auto" && (
            <ModeChip
              label={t(permission.label)}
              clearLabel={t("改回边界自动")}
              onClear={() => void studioStore.setThreadPermissionMode(thread.thread_id, "auto")}
            />
          )}
          {thread && group && group.value !== "mentions" && (
            <ModeChip
              label={t(group.label)}
              clearLabel={t("改回按提及路由")}
              onClear={() => void studioStore.setThreadGroupMode(thread.thread_id, "mentions")}
            />
          )}
          <ModelPicker state={state} settings={settings} model={model} />
          <div className="composer-actions">
            {serena.speaking && state.voice.mode !== "continuous" && (
              <button
                type="button"
                className="icon-btn"
                aria-label={t("停止朗读")}
                title={t("停止朗读")}
                onClick={serena.interrupt}
              >
                <Icon name="volumeOff" size={15} />
              </button>
            )}
            <VoiceButtons disabled={state.estopEngaged || !state.activeThreadId} />
            {busy ? (
              <>
                {hasContent && (
                  <>
                    <button type="button" className="btn" disabled={!canSend} onClick={queueDraft}>
                      {t("加入队列")}
                    </button>
                    <button type="button" className="btn" disabled={!canSend} onClick={steerDraft}>
                      {t("插话")}
                    </button>
                  </>
                )}
                <button
                  type="button"
                  className="send-btn send-btn-stop"
                  aria-label={t("停止生成")}
                  title={t("停止生成")}
                  onClick={() => void studioStore.cancelActiveTurn()}
                >
                  <Icon name="stop" size={18} />
                </button>
              </>
            ) : (
              <button type="submit" className="send-btn" aria-label={t("发送")} title={t("发送（{keys}）", { keys: sendKey === "enter" ? "Enter" : `${MOD_KEY} Enter` })} disabled={!canSend}>
                <Icon name="arrowUp" size={18} />
              </button>
            )}
          </div>
        </div>
      </div>
      {needsGroup && (
        <p className="note composer-refusal" role="status">
          {t("一对一话题只有这个 Bot 回答，要多个 Bot 一起答请到项目总群。")}
        </p>
      )}
      <SeveralAnswersNote text={draft} attached={attachments.length > 0} scheduled={!busy} />
      {(problem || uploading > 0) && (
        <p className={problem ? "note note-danger" : "note"} role="status">
          {problem ?? t("正在添加 {uploading} 个附件", { uploading })}
        </p>
      )}
      <VoiceSession voice={state.voice} estopEngaged={state.estopEngaged} />
    </form>
  );
}
