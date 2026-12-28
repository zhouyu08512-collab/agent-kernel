import React, { useRef, useState } from "react";
import { BotAvatar } from "./BotAvatar";
import { HUB_PILLARS, type StudioView } from "./hub.ts";
import { Icon, IconButton, type IconName } from "./icons";
import { PopPanel } from "./PopPanel";
import { groupThreads, isDirect } from "./railThreads.ts";
import { roleWritesFiles } from "./roles";
import { BotProfile, StudioState, studioStore } from "./store";
import { TeamAvatar } from "./TeamAvatar";
import { MOD_KEY, useText } from "./usePrefs.ts";

function Menu({ entries }: { entries: ReadonlyArray<{ icon: IconName; label: string; keys?: string; run: () => void }> }): React.ReactElement {
  const { t } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="icon-btn"
        aria-label={t("更多操作")}
        title={t("更多操作")}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <Icon name="more" />
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("更多操作")} width={232} height={260} onClose={() => setOpen(false)}>
          {entries.map((entry) => (
            <button
              key={entry.label}
              type="button"
              className="menu-row"
              onClick={() => {
                setOpen(false);
                entry.run();
              }}
            >
              <Icon name={entry.icon} />
              <span className="menu-row-label">{entry.label}</span>
              {entry.keys && <kbd>{entry.keys}</kbd>}
            </button>
          ))}
        </PopPanel>
      )}
    </>
  );
}

function RunStatus({ state, onOpenTasks }: { state: StudioState; onOpenTasks: () => void }): React.ReactElement {
  const { t, botName } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const writing = state.messages.filter((m) => m.receipt_confirmation === "streaming");
  const replies = Math.max(writing.length, state.turnBusy ? 1 : 0);
  const count = replies + (state.hyperdiveSession.running ? 1 : 0);
  const waiting = state.approvals.filter((a) => a.status === "pending").length + state.mcpConfirmations.length;
  const queued = state.threadQueue.filter((item) => item.status === "queued").length;
  const names = writing.map((m) => botName({ id: m.bot_id, display_name: m.bot_name })).join("、");
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="run-pill"
        data-running={count > 0}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={t("运行状态")}
        onClick={() => setOpen(!open)}
      >
        {t("{count} 运行中", { count })}
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("运行状态")} width={300} height={320} onClose={() => setOpen(false)}>
          <div className="pop-body">
            <h2 className="pop-title">{t("运行状态")}</h2>
            <dl className="run-list">
              <div>
                <dt>{t("回复")}</dt>
                <dd>{replies === 0 ? t("没有在运行") : names || t("正在准备")}</dd>
                {replies > 0 && (
                  <button type="button" className="btn-mini" onClick={() => void studioStore.cancelActiveTurn()}>
                    {t("停止生成")}
                  </button>
                )}
              </div>
              <div>
                <dt>HyperDive</dt>
                <dd>{state.hyperdiveSession.running ? t("运行中") : t("已关闭")}</dd>
                {state.hyperdiveSession.running && (
                  <button type="button" className="btn-mini" onClick={() => void studioStore.stopHyperdive()}>
                    {t("关闭 HyperDive")}
                  </button>
                )}
              </div>
              <div>
                <dt>{t("等你批准")}</dt>
                <dd>{waiting}</dd>
              </div>
              <div>
                <dt>{t("排队的消息")}</dt>
                <dd>{queued}</dd>
              </div>
            </dl>
            <button
              type="button"
              className="btn btn-wide"
              onClick={() => {
                setOpen(false);
                onOpenTasks();
              }}
            >
              {t("查看任务和预算")}
            </button>
          </div>
        </PopPanel>
      )}
    </>
  );
}

function ChatTitle({ state, owner }: { state: StudioState; owner: BotProfile | undefined }): React.ReactElement {
  const { t, botName, threadTitle } = useText();
  const thread = state.threads.find((item) => item.thread_id === state.activeThreadId);
  const writing = state.messages.some((m) => m.receipt_confirmation === "streaming");
  const { main } = groupThreads(state.threads, []).team;
  if (thread && isDirect(thread) && owner) {
    const title = threadTitle(thread.title);
    const access = roleWritesFiles(owner.id) ? t("可改文件") : t("只读");
    return (
      <>
        <BotAvatar botId={owner.id} appearance={owner.appearance} size={32} mode={writing ? "working" : "idle"} />
        <div className="stage-title">
          <h2>{botName(owner)}</h2>
          <p>{thread.title === owner.display_name ? access : `${title} · ${access}`}</p>
        </div>
      </>
    );
  }
  const lead = owner && owner.id !== "partner" ? ` · ${t("当前负责人 {name}", { name: botName(owner) })}` : "";
  return (
    <>
      <TeamAvatar roster={state.roster} size={32} mode={writing ? "working" : "idle"} />
      <div className="stage-title">
        <h2>{!thread ? t("没有打开的话题") : thread.thread_id === main?.thread_id ? t("项目总群") : threadTitle(thread.title)}</h2>
        <p>
          {t("{count} 个 Bot 协同", { count: state.roster.length })}
          {lead}
        </p>
      </div>
    </>
  );
}

export function StageHeader({
  state,
  view,
  leftShown,
  rightShown,
  onToggleLeft,
  onToggleRight,
  onFind,
  onSideNote,
  onOpenArena,
  onOpenTasks
}: {
  state: StudioState;
  view: StudioView;
  leftShown: boolean;
  rightShown: boolean;
  onToggleLeft: () => void;
  onToggleRight: () => void;
  onFind: () => void;
  onSideNote: () => void;
  onOpenArena: () => void;
  onOpenTasks: () => void;
}): React.ReactElement {
  const { t } = useText();
  const thread = state.threads.find((item) => item.thread_id === state.activeThreadId);
  const owner = state.roster.find((b) => b.id === (thread?.active_bot_id || "partner"));
  const pillar = view.kind === "hub" ? HUB_PILLARS.find((p) => p.id === view.pillar) : undefined;
  return (
    <header className="stage-head">
      {!leftShown && <IconButton icon="panelLeft" label={t("左侧栏")} expanded={false} onClick={onToggleLeft} />}
      {pillar ? (
        <>
          <span className="stage-icon">
            <Icon name={pillar.icon} size={20} />
          </span>
          <div className="stage-title">
            <h2>{t(pillar.label)}</h2>
            <p>{t("项目中心")}</p>
          </div>
        </>
      ) : (
        <ChatTitle state={state} owner={owner} />
      )}
      <RunStatus state={state} onOpenTasks={onOpenTasks} />
      {!pillar && (
        <span className="stage-find">
          <IconButton icon="search" label={t("在对话中查找（{keys}）", { keys: `${MOD_KEY} F` })} onClick={onFind} />
        </span>
      )}
      <Menu
        entries={[
          ...(pillar ? [] : [{ icon: "search" as const, label: t("在当前话题中查找"), keys: `${MOD_KEY} F`, run: onFind }]),
          { icon: "note", label: t("旁路追问"), keys: `${MOD_KEY} ⇧ K`, run: onSideNote },
          { icon: "fork", label: t("多厂商对比（竞技场）"), run: onOpenArena },
          { icon: "panelLeft", label: leftShown ? t("收起左侧栏") : t("展开左侧栏"), keys: `${MOD_KEY} B`, run: onToggleLeft }
        ]}
      />
      <IconButton icon="panelRight" label={t("右侧栏")} expanded={rightShown} onClick={onToggleRight} />
    </header>
  );
}
