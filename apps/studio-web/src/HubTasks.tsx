import React, { useEffect, useMemo, useState } from "react";
import { CustomSelect } from "./CustomSelect";
import { HubHead } from "./hubKit.tsx";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { localTime } from "./say.ts";
import { describeError, type StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

interface TaskThread {
  thread_id: string;
  title: string;
  permission_mode: string;
  updated_at_ms: number;
  queue: { queue_id: string; status: string; prompt: string; created_at_ms: number }[];
}

interface TaskList {
  threads: TaskThread[];
  unresolved_intents: number;
}

const FIRST_CHOICE = "engineer";

const QUEUE_STATUS: Record<string, Message> = {
  queued: "排队中",
  claimed: "正在处理",
  paused_after_crash: "重启后已暂停"
};

function AssignTask({ state, onAssign }: { state: StudioState; onAssign: (text: string, botId: string) => Promise<void> }): React.ReactElement {
  const { t, botName } = useText();
  const [text, setText] = useState("");
  const [picked, setPicked] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const botId = picked || (state.roster.find((bot) => bot.id === FIRST_CHOICE) ?? state.roster[0])?.id || "";
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!text.trim() || !botId) return;
    setBusy(true);
    setError(null);
    try {
      await onAssign(text.trim(), botId);
      setText("");
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="hub-bar hub-bar-ruled" onSubmit={(e) => void submit(e)}>
      <input
        id="hub-task-text"
        className="hub-input"
        aria-label={t("新任务目标")}
        placeholder={t("输入新任务目标…")}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.nativeEvent.isComposing || e.keyCode === 229)) e.preventDefault();
        }}
      />
      <CustomSelect
        id="hub-task-bot"
        ariaLabel={t("交给哪个 Bot")}
        value={botId}
        onChange={setPicked}
        options={state.roster.map((bot) => ({ value: bot.id, label: botName(bot) }))}
      />
      <button type="submit" className="btn btn-primary" disabled={busy || state.estopEngaged || !text.trim() || !botId}>
        {t("派发任务")}
      </button>
      {error && <p role="alert" className="pc-error hub-bar-note">{error}</p>}
    </form>
  );
}

export function TasksPage({
  state,
  onBack,
  onAssign
}: {
  state: StudioState;
  onBack: () => void;
  onAssign?: (text: string, botId: string) => Promise<void>;
}): React.ReactElement {
  const { t, threadTitle } = useText();
  const [data, setData] = useState<TaskList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { projectCenterRevision, activeWorkspaceId, threadQueue, turnBusy } = state;
  useEffect(() => {
    let current = true;
    studioStore
      .api<TaskList>("/api/project-center/pillar/tasks")
      .then((next) => {
        if (!current) return;
        setData(next);
        setError(null);
      })
      .catch((err: unknown) => current && setError(describeError(err)));
    return () => {
      current = false;
    };
  }, [projectCenterRevision, activeWorkspaceId, threadQueue, turnBusy]);
  const waiting = useMemo(() => (data?.threads ?? []).filter((thread) => thread.queue.length > 0), [data]);
  const queued = waiting.reduce((sum, thread) => sum + thread.queue.length, 0);
  const jump = (threadId: string) => {
    void studioStore.selectThread(threadId);
    onBack();
  };
  return (
    <>
      <HubHead
        name={t("任务")}
        note={queued > 0 ? t("{threads} 个话题里有 {count} 条消息在排队", { threads: waiting.length, count: queued }) : t("把目标派给一个 Bot，排队中的消息也列在这里")}
      >
        <button type="button" className="btn" onClick={onBack}>
          {t("返回对话")}
        </button>
      </HubHead>
      {onAssign && <AssignTask state={state} onAssign={onAssign} />}
      {error && <p role="alert" className="pc-error">{error}</p>}
      {data && data.unresolved_intents > 0 && (
        <p className="pc-warn">{t("有 {count} 个操作状态未确认，请在活动记录里核对。", { count: data.unresolved_intents })}</p>
      )}
      {data && waiting.length === 0 && <p className="hub-empty">{t("没有排队中的消息。")}</p>}
      {waiting.length > 0 && (
        <ul role="list" className="hub-list">
          {waiting.map((thread) => (
            <li key={thread.thread_id} className="hub-item">
              <div className="hub-item-head">
                <strong>{threadTitle(thread.title) || thread.thread_id}</strong>
                <span className="pc-tag">{t("{count} 条排队", { count: thread.queue.length })}</span>
                <button type="button" className="btn hub-btn" onClick={() => jump(thread.thread_id)}>
                  <span>{t("跳转到话题")}</span>
                  <Icon name="chevronRight" size={13} />
                </button>
              </div>
              <ul role="list" className="pc-queue">
                {thread.queue.map((q) => (
                  <li key={q.queue_id}>
                    <span className="pc-tag">{QUEUE_STATUS[q.status] ? t(QUEUE_STATUS[q.status]) : q.status}</span>
                    <span className="pc-queue-text">{q.prompt}</span>
                    <span className="hub-meta">{localTime(q.created_at_ms, { hour12: false })}</span>
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
