import React, { useRef, useState } from "react";
import { BotAvatar } from "./BotAvatar";
import { TeamAvatar } from "./TeamAvatar";
import { CustomSelect } from "./CustomSelect";
import { Icon, IconButton } from "./icons";
import { inDesktopShell, requestPickFolder } from "./desktopBridge";
import { HUB_PILLARS, type HubPillar, type StudioView } from "./hub.ts";
import { useHubCounts } from "./ProjectHub";
import { PopPanel } from "./PopPanel";
import { groupThreads, type ThreadBranch } from "./railThreads.ts";
import { HyperdiveButton, QuotaButton } from "./RailFooter";
import { BotProfile, StudioState, studioStore, ThreadItem } from "./store";
import { nameToSave } from "./names.ts";
import { MOD_KEY, usePrefs, useText } from "./usePrefs.ts";

function AddWorkspace({ onDone }: { onDone: () => void }): React.ReactElement {
  const { t } = useText();
  const [path, setPath] = useState("");
  return (
    <form
      className="inline-add-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (path.trim()) void studioStore.registerWorkspace(path.trim()).then(onDone);
      }}
    >
      <label htmlFor="add-workspace-path" className="visually-hidden">
        {t("添加工作区绝对路径")}
      </label>
      <input
        id="add-workspace-path"
        type="text"
        value={path}
        autoFocus
        onChange={(e) => setPath(e.target.value)}
        placeholder="/path/to/project"
      />
      <button type="submit" className="btn">
        {t("添加")}
      </button>
    </form>
  );
}

function RenameThread({ thread, onDone }: { thread: ThreadItem; onDone: () => void }): React.ReactElement {
  const { t, threadTitle } = useText();
  const shown = threadTitle(thread.title);
  const [title, setTitle] = useState(shown);
  return (
    <form
      className="inline-add-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (title.trim()) void studioStore.updateThread(thread.thread_id, { title: nameToSave(thread.title, shown, title) }).then(onDone);
      }}
    >
      <label htmlFor={`rename-${thread.thread_id}`} className="visually-hidden">
        {t("重命名话题")}
      </label>
      <input
        id={`rename-${thread.thread_id}`}
        type="text"
        value={title}
        autoFocus
        onChange={(e) => setTitle(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") onDone();
          if (e.key === "Enter" && (e.nativeEvent.isComposing || e.keyCode === 229)) e.preventDefault();
        }}
      />
      <button type="submit" className="btn">
        {t("保存")}
      </button>
    </form>
  );
}

type Activity = "working" | "waiting" | null;

function ActivityDot({ activity }: { activity: Activity }): React.ReactElement | null {
  const { t } = useText();
  if (!activity) return null;
  const label = activity === "working" ? t("运行中") : t("等你批准");
  return <span className="rail-dot" data-activity={activity} role="img" aria-label={label} title={label} />;
}

function ThreadRow({ thread, active, activity }: { thread: ThreadItem; active: boolean; activity: Activity }): React.ReactElement {
  const { t, threadTitle } = useText();
  const title = threadTitle(thread.title);
  const [renaming, setRenaming] = useState(false);
  if (renaming) return <RenameThread thread={thread} onDone={() => setRenaming(false)} />;
  return (
    <div className="rail-row rail-row-child" data-current={active} data-thread={thread.thread_id}>
      <button
        type="button"
        className="rail-main"
        aria-current={active ? "true" : undefined}
        onClick={() => void studioStore.selectThread(thread.thread_id)}
      >
        {thread.pinned && <Icon name="pin" size={12} />}
        <span className="rail-title">{title}</span>
        <ActivityDot activity={activity} />
      </button>
      <span className="rail-actions">
        <IconButton
          icon="pin"
          label={`${thread.pinned ? t("取消置顶") : t("置顶")} ${title}`}
          pressed={thread.pinned}
          onClick={() => void studioStore.updateThread(thread.thread_id, { pinned: !thread.pinned })}
        />
        <IconButton icon="edit" label={t("重命名 {title}", { title })} onClick={() => setRenaming(true)} />
        <IconButton
          icon="trash"
          label={t("删除 {title}", { title })}
          onClick={() => void studioStore.deleteThread(thread.thread_id)}
        />
      </span>
    </div>
  );
}

function BotMenu({ name, bot, onEdit, onNewThread }: { name: string; bot: BotProfile; onEdit: () => void; onNewThread: () => void }): React.ReactElement {
  const { t } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const pick = (action: () => void) => () => {
    setOpen(false);
    action();
  };
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="icon-btn"
        aria-label={t("{name} 的更多操作", { name })}
        title={t("{name} 的更多操作", { name })}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setAsking(false);
          setOpen(!open);
        }}
      >
        <Icon name="more" />
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("{name} 的更多操作", { name })} width={192} height={170} onClose={() => setOpen(false)}>
          <button type="button" className="menu-row" onClick={pick(onEdit)}>
            <Icon name="settings" />
            {t("Bot 配置与模型")}
          </button>
          <button type="button" className="menu-row" onClick={pick(onNewThread)}>
            <Icon name="messagePlus" />
            {t("新话题")}
          </button>
          {!bot.is_builtin && (
            <button
              type="button"
              className="menu-row menu-row-danger"
              onClick={asking ? pick(() => void studioStore.deleteBot(bot.id)) : () => setAsking(true)}
            >
              <Icon name="trash" />
              {asking ? t("确认删除 {name}", { name }) : t("删除 Bot")}
            </button>
          )}
        </PopPanel>
      )}
    </>
  );
}

function BotRow({
  bot,
  active,
  activity,
  onSelect,
  onEdit,
  onNewThread
}: {
  bot: BotProfile;
  active: boolean;
  activity: Activity;
  onSelect: () => void;
  onEdit: () => void;
  onNewThread: () => void;
}): React.ReactElement {
  const { t, botName } = useText();
  const name = botName(bot);
  const [hovered, setHovered] = useState(false);
  const { avatarSize } = usePrefs();
  return (
    <div
      className="rail-row rail-row-bot"
      data-current={active}
      data-bot={bot.id}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
    >
      <button type="button" className="rail-main" aria-current={active ? "true" : undefined} onClick={onSelect}>
        <BotAvatar
          botId={bot.id}
          appearance={bot.appearance}
          size={avatarSize}
          mode={activity === "working" ? "working" : hovered ? "happy" : "idle"}
        />
        <span className="rail-title">{name}</span>
        <ActivityDot activity={activity} />
      </button>
      <span className="rail-actions">
        <IconButton icon="messagePlus" label={t("和 {name} 新开话题", { name })} onClick={onNewThread} />
        <BotMenu name={name} bot={bot} onEdit={onEdit} onNewThread={onNewThread} />
      </span>
    </div>
  );
}

export function LeftRail({
  state,
  accountSlot,
  view,
  onShowChat,
  onOpenHub,
  onEditBot,
  onOpenSettings,
  onOpenHyperdiveSettings,
  onOpenUsage,
  onOpenPalette
}: {
  state: StudioState;
  accountSlot: string;
  view: StudioView;
  onShowChat: () => void;
  onOpenHub: (pillar: HubPillar) => void;
  onEditBot: (bot: BotProfile | null) => void;
  onOpenSettings: () => void;
  onOpenHyperdiveSettings: () => void;
  onOpenUsage: () => void;
  onOpenPalette: () => void;
}): React.ReactElement {
  const { t, known } = useText();
  const [adding, setAdding] = useState(false);
  const [teamHovered, setTeamHovered] = useState(false);
  const counts = useHubCounts(state);
  const bots = state.roster.filter((bot) => bot.id !== "partner");
  const { team, bots: direct } = groupThreads(
    state.threads,
    bots.map((bot) => bot.id)
  );
  const workspace = state.workspaces.find((ws) => ws.workspace_id === state.activeWorkspaceId);
  const inChat = view.kind === "chat";
  const isActive = (thread: ThreadItem | null) => inChat && thread?.thread_id === state.activeThreadId;
  const activityOf = (thread: ThreadItem | null): Activity => {
    if (!thread) return null;
    if (state.approvals.some((a) => a.status === "pending" && a.thread_id === thread.thread_id)) return "waiting";
    return state.turnBusy && thread.thread_id === state.activeThreadId ? "working" : null;
  };
  const children = ({ children: list }: ThreadBranch) =>
    list.length > 0 && (
      <ul className="rail-list rail-children" role="list">
        {list.map((thread) => (
          <li key={thread.thread_id} onClickCapture={onShowChat}>
            <ThreadRow thread={thread} active={isActive(thread)} activity={activityOf(thread)} />
          </li>
        ))}
      </ul>
    );
  return (
    <nav className="left-rail" aria-label={t("工作区、话题与角色")}>
      <h1 className="visually-hidden">AK Studio</h1>
      <div className="rail-head">
        <CustomSelect
          id="workspace-select"
          ariaLabel={t("当前工作区")}
          value={state.activeWorkspaceId}
          onChange={(id) => void studioStore.switchWorkspace(id)}
          menuWidth={232}
          lead={
            <span className="rail-monogram" aria-hidden="true">
              {(workspace?.display_name ?? "A").slice(0, 1).toUpperCase()}
            </span>
          }
          options={state.workspaces.map((ws) => ({ value: ws.workspace_id, label: ws.display_name, hint: ws.root_path }))}
        />
        <IconButton
          icon="folder"
          label={t("添加工作区")}
          expanded={inDesktopShell() ? undefined : adding}
          onClick={() => {
            studioStore.clearWorkspaceProblem();
            if (!requestPickFolder()) setAdding(!adding);
          }}
        />
        <IconButton icon="search" label={t("命令面板（{keys}）", { keys: `${MOD_KEY} K` })} onClick={onOpenPalette} />
      </div>
      <div className="rail-scroll">
        <p className="connection" role="status" hidden={state.connected}>
          {state.connected ? "" : t("正在重连")}
        </p>
        {state.workspaceProblem && <p className="note note-danger">{known(state.workspaceProblem)}</p>}
        {adding && <AddWorkspace onDone={() => setAdding(false)} />}
        <section>
          <div className="rail-section">
            <h2>{t("频道")}</h2>
          </div>
          <div
            className="rail-row rail-row-team"
            data-current={isActive(team.main)}
            onPointerEnter={() => setTeamHovered(true)}
            onPointerLeave={() => setTeamHovered(false)}
          >
            <button
              type="button"
              className="rail-main"
              aria-current={isActive(team.main) ? "true" : undefined}
              onClick={() => {
                onShowChat();
                if (team.main) void studioStore.selectThread(team.main.thread_id);
                else void studioStore.createThread();
              }}
            >
              <TeamAvatar
                roster={state.roster}
                size={30}
                mode={activityOf(team.main) === "working" ? "working" : teamHovered ? "happy" : "idle"}
              />
              <span className="rail-title">{t("项目总群")}</span>
              <ActivityDot activity={activityOf(team.main)} />
            </button>
            <span className="rail-actions">
              <IconButton
                icon="messagePlus"
                label={t("新话题")}
                onClick={() => {
                  onShowChat();
                  void studioStore.createThread();
                }}
              />
            </span>
          </div>
          {children(team)}
        </section>
        <section>
          <div className="rail-section">
            <h2>Bot</h2>
            <IconButton icon="plus" label={t("新建 Bot")} onClick={() => onEditBot(null)} />
          </div>
          <ul className="rail-list" role="list">
            {bots.map((bot) => {
              const branch = direct[bot.id];
              const open = (fresh: boolean) => {
                onShowChat();
                if (branch.main && !fresh) void studioStore.selectThread(branch.main.thread_id);
                else void studioStore.createThread(fresh ? undefined : bot.display_name, bot.id);
              };
              return (
                <li key={bot.id}>
                  <BotRow
                    bot={bot}
                    active={isActive(branch.main)}
                    activity={activityOf(branch.main)}
                    onSelect={() => open(false)}
                    onEdit={() => onEditBot(bot)}
                    onNewThread={() => open(true)}
                  />
                  {children(branch)}
                </li>
              );
            })}
          </ul>
        </section>
        <section>
          <div className="rail-section">
            <h2>{t("项目中心")}</h2>
          </div>
          <ul className="rail-list" role="list">
            {HUB_PILLARS.map((pillar) => {
              const active = view.kind === "hub" && view.pillar === pillar.id;
              const count = counts[pillar.id] ?? 0;
              return (
                <li key={pillar.id} className="rail-row rail-row-hub" data-current={active} data-pillar={pillar.id}>
                  <button type="button" className="rail-main" aria-current={active ? "page" : undefined} onClick={() => onOpenHub(pillar.id)}>
                    <Icon name={pillar.icon} />
                    <span className="rail-title">{t(pillar.label)}</span>
                    {count > 0 && <span className="rail-count">{count}</span>}
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      </div>
      <div className="rail-foot">
        <button type="button" className="rail-main" onClick={onOpenSettings}>
          <Icon name="gear" />
          <span>{t("设置")}</span>
        </button>
        <HyperdiveButton state={state} onOpenHyperdiveSettings={onOpenHyperdiveSettings} />
        <QuotaButton state={state} accountSlot={accountSlot} onOpenUsage={onOpenUsage} />
      </div>
    </nav>
  );
}
