import { DiveConsent } from "./DiveConsent";
import { QuitRequestPrompt } from "./QuitRequestPrompt.tsx";
import React, { useEffect, useEffectEvent, useRef, useState, useSyncExternalStore } from "react";
import { Composer, type ReplyCitationDraft } from "./Composer";
import { parseRule } from "./completion";
import type { EngineerOutcome, WorkspaceChange } from "./DiffPanel";
import {
  RAIL_LIMITS,
  type RailPrefs,
  RailSide,
  readRailPrefs,
  resolveRails,
  storeRailPrefs,
  useElementWidth,
  useMediaQuery
} from "./layout";
import { LeftRail } from "./LeftRail";
import { MessageList } from "./MessageList";
import { installDesktopBridge, type ShellShortcut } from "./desktopBridge";
import { openChatFind } from "./chatFind";
import { subscribePreview } from "./previewRequest";
import { matchShortcut, type ShortcutAction } from "./prefs.ts";
import { Rail } from "./Rail";
import { RightRail } from "./RightRail";
import { useSerenaPlayback } from "./SerenaPlayback";
import { SettingsDialog } from "./SettingsDialog";
import { ArenaDialog } from "./ArenaDialog";
import type { PageId } from "./settingsIndex.ts";
import { SideNoteDialog } from "./SideNoteDialog";
import { SplitHandle } from "./SplitHandle";
import { StageHeader } from "./StageHeader";
import { CommandPalette } from "./CommandPalette";
import type { HubPillar, RailTab, StudioView } from "./hub.ts";
import { ProjectHub } from "./ProjectHub";
import { groupThreads } from "./railThreads.ts";
import { AttachmentView, type BotProfile, studioStore } from "./store";
import { answersTogether, groupModeOf } from "./botModel.ts";
import { useAutoModel } from "./schedule.ts";
import type { ModelChoice } from "./scheduleRules.ts";
import { LiveTurn } from "./SeveralAnswersNote";
import { useTurnModel, useTurnSettings } from "./turnSettings";
import { UnresolvedIntents } from "./UnresolvedIntents";
import { IS_MAC, setPref, usePrefs, useText } from "./usePrefs.ts";
import type { TurnChannel, VoiceScope } from "./voiceConversation.ts";
import { useCapsuleLink, useVoiceConversation } from "./VoiceSession";
import { useReportDraftAttachments } from "./draftAttachments.ts";

const SHELL_ACTIONS: Partial<Record<ShellShortcut, ShortcutAction>> = {
  settings: "settings",
  toggle_sidebar: "leftRail",
  toggle_panel: "rightRail",
  find: "find"
};

export function App(): React.ReactElement {
  const { t } = useText();
  const state = useSyncExternalStore(studioStore.subscribe, studioStore.getSnapshot);
  const settings = useTurnSettings(state.accounts);
  const { assist } = settings;
  const chooseModel = useAutoModel(state, settings);
  const [explicitTarget, setExplicitTarget] = useState("");
  const owner = state.threads.find((thread) => thread.thread_id === state.activeThreadId)?.active_bot_id;
  const selectedBot = explicitTarget || owner || "partner";
  const [draft, setDraft] = useState("");
  const [replyCitation, setReplyCitation] = useState<ReplyCitationDraft | null>(null);
  const model = useTurnModel(state, settings, explicitTarget, draft);
  const [sending, setSending] = useState(false);
  const serena = useSerenaPlayback(state);
  const [settingsBot, setSettingsBot] = useState<string | undefined>();
  const [attachments, setAttachments] = useState<AttachmentView[]>([]);
  useReportDraftAttachments(attachments.map((a) => a.attachment_id));
  const [railPrefs, setRailPrefs] = useState<RailPrefs>(() => readRailPrefs());
  const gridRef = useRef<HTMLDivElement>(null);
  const gridWidth = useElementWidth(gridRef);
  const [leftHidden, setLeftHidden] = useState(false);
  const { rightRail } = usePrefs();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsPage, setSettingsPage] = useState<PageId>("general");
  const [drawer, setDrawer] = useState<RailSide | null>(null);
  const rightIsDrawer = useMediaQuery("(max-width: 1100px)");
  const leftIsDrawer = useMediaQuery("(max-width: 760px)");
  const leftShown = leftIsDrawer ? drawer === "left" : !leftHidden;
  const rightShown = rightIsDrawer ? drawer === "right" : rightRail;
  const docked = { leftDocked: leftShown && !leftIsDrawer, rightDocked: rightShown && !rightIsDrawer };
  const resolvedRails = resolveRails(railPrefs, gridWidth, docked);
  const memoryWorkspaceRef = useRef("");
  const paletteRef = useRef<HTMLDialogElement>(null);
  const [view, setView] = useState<StudioView>({ kind: "chat" });
  const [railTab, setRailTab] = useState<RailTab>("preview");
  const arenaRef = useRef<HTMLDialogElement>(null);
  const sideNoteDialogRef = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    void studioStore.bootstrap();
  }, []);

  useEffect(() => {
    const nextWs = state.activeWorkspaceId;
    const prevWs = memoryWorkspaceRef.current;
    if (!nextWs || nextWs === prevWs) return;
    memoryWorkspaceRef.current = nextWs;
    if (!prevWs) return;
    void studioStore.refreshMemory("").catch(() => undefined);
  }, [state.activeWorkspaceId]);

  useEffect(() => {
    if ((drawer === "left" && !leftIsDrawer) || (drawer === "right" && !rightIsDrawer)) setDrawer(null);
  }, [drawer, leftIsDrawer, rightIsDrawer]);

  const toggleRail = (side: RailSide) => {
    const isDrawer = side === "left" ? leftIsDrawer : rightIsDrawer;
    if (isDrawer) setDrawer(drawer === side ? null : side);
    else if (side === "left") setLeftHidden(!leftHidden);
    else setPref("rightRail", !rightRail);
  };

  const onPreviewRequest = useEffectEvent(() => {
    openRailTab("preview");
  });
  useEffect(() => subscribePreview(onPreviewRequest), []);

  const waiting = state.approvals.filter((a) => a.status === "pending").length + state.mcpConfirmations.length;
  const showChat = () => {
    setView({ kind: "chat" });
    if (leftIsDrawer) setDrawer(null);
  };
  const openHub = (pillar: HubPillar) => {
    setView({ kind: "hub", pillar });
    if (leftIsDrawer) setDrawer(null);
  };
  const openSettings = (page: PageId) => {
    setSettingsPage(page);
    setSettingsOpen(true);
  };
  const openRailTab = (tab: RailTab) => {
    setRailTab(tab);
    if (rightIsDrawer) setDrawer("right");
    else if (!rightRail) setPref("rightRail", true);
  };
  useEffect(()=>{
    const open=()=>openRailTab("desktop");
    window.addEventListener("dive-open",open);
    return ()=>window.removeEventListener("dive-open",open);
  },[rightIsDrawer,rightRail]);
  const openTeam = () => {
    showChat();
    const { team } = groupThreads(state.threads, []);
    if (team.main) void studioStore.selectThread(team.main.thread_id);
  };
  const openBot = (bot: BotProfile) => {
    if (bot.id === "partner") return openTeam();
    showChat();
    const main = groupThreads(state.threads, [bot.id]).bots[bot.id].main;
    if (main) void studioStore.selectThread(main.thread_id);
    else void studioStore.createThread(bot.display_name, bot.id);
  };

  const shortcuts: Record<ShortcutAction, () => void> = {
    settings: () => setSettingsOpen(!settingsOpen),
    leftRail: () => toggleRail("left"),
    rightRail: () => toggleRail("right"),
    sideNote: () => sideNoteDialogRef.current?.showModal(),
    find: () => {
      if (view.kind === "chat") openChatFind();
    },
    palette: () => paletteRef.current?.showModal()
  };
  const runShortcut = useEffectEvent((action: ShortcutAction) => {
    const blocked = settingsOpen ? action !== "settings" : document.querySelector("dialog[open]") !== null;
    if (!blocked) shortcuts[action]();
  });
  const onShortcut = useEffectEvent((e: KeyboardEvent) => {
    const action = matchShortcut(e, IS_MAC);
    if (!action || e.isComposing || e.repeat) return;
    e.preventDefault();
    runShortcut(action);
  });
  useEffect(() => {
    window.addEventListener("keydown", onShortcut);
    return () => window.removeEventListener("keydown", onShortcut);
  }, []);
  useEffect(
    () =>
      installDesktopBridge(studioStore, {
        onShortcut: (shell) => {
          const action = SHELL_ACTIONS[shell];
          if (action) runShortcut(action);
        },
        onFolderAdded: (id) => void studioStore.openAddedFolder(id),
        onFolderRefused: (reason) => studioStore.reportFolderRefused(reason)
      }),
    []
  );

  const resetRails = () => {
    const defaults: RailPrefs = { left: RAIL_LIMITS.left.initial, right: RAIL_LIMITS.right.initial, rightRatio: null };
    storeRailPrefs(defaults);
    setRailPrefs(defaults);
  };

  const turnFields = (
    text: string,
    channel: TurnChannel,
    scope?: VoiceScope,
    attached: string[] = [],
    chosen?: ModelChoice | null,
    citation?: ReplyCitationDraft | null
  ) => ({
    text,
    channel,
    ...model.fields(chosen, scope?.threadId),
    assist,
    auto_speak: serena.shouldSpeakForChannel(channel),
    attachments: attached.length > 0 ? attached : undefined,
    reply_to_message_id: citation?.reply_to_message_id,
    question_id: citation?.question_id,
    quoted_question_snapshot: citation?.quoted_question_snapshot,
    selected_choice: citation?.selected_choice,
    workspace_id: scope?.workspaceId,
    thread_id: scope?.threadId
  });

  const sendDirect = async (
    text: string,
    targetIds: string[],
    channel: TurnChannel = "text",
    scope?: VoiceScope,
    attached?: string[],
    chosen?: ModelChoice | null,
    citation?: ReplyCitationDraft | null
  ): Promise<EngineerOutcome> => {
    const res = await studioStore.api<{
      assistant_message?: { receipt_confirmation: string };
      workspace_change?: WorkspaceChange | null;
      turn_receipt?: unknown;
    }>("/api/chat/send", {
      method: "POST",
      body: JSON.stringify({ ...turnFields(text, channel, scope, attached, chosen, citation), target_bot_ids: targetIds })
    });
    const receipt = res.assistant_message?.receipt_confirmation;
    return {
      answered: receipt === "confirmed" || (receipt === "unconfirmed" && Boolean(res.turn_receipt)),
      change: res.workspace_change ?? null
    };
  };

  const dispatchTurn = async (
    text: string,
    channel: TurnChannel,
    heardIn?: VoiceScope,
    attached?: string[],
    citation?: ReplyCitationDraft | null
  ) => {
    // CONCURRENCY: choosing a model takes a moment; naming the thread now means a message can never end up in another one the user opened meanwhile.
    const scope = heardIn ?? { workspaceId: state.activeWorkspaceId, threadId: state.activeThreadId };
    const targetIds = explicitTarget ? [explicitTarget] : [];
    const activeThread = state.threads.find((t) => t.thread_id === state.activeThreadId);
    const groupMode = groupModeOf(activeThread);
    setSending(true);
    try {
      // RATIONALE: nobody waits for advice in the middle of a spoken conversation.
      const { bots, needsModel } = model.answering(text);
      const chosen = await chooseModel(text, channel === "text", needsModel);
      if (bots.length > 1 || answersTogether(groupMode)) {
        await studioStore.sendGroupTurn({
          ...turnFields(text, channel, scope, attached, chosen, citation),
          group_mode: groupMode,
          target_bot_ids: targetIds.length > 0 ? targetIds : undefined
        });
      } else {
        await sendDirect(text, targetIds, channel, scope, attached, chosen, citation);
      }
      if (explicitTarget) {
        setExplicitTarget("");
      }
    } finally {
      setSending(false);
    }
  };

  const sendTyped = async (text: string, attached?: string[], citation?: ReplyCitationDraft | null) => {
    const rule = parseRule(text);
    if (!rule) return dispatchTurn(text, "text", undefined, attached, citation);
    const id = `rule-${Date.now()}`;
    await studioStore.addMemory(id, id, rule, "user_rule");
  };

  const sendLiveTurn = async (text: string, scope: VoiceScope, channel: TurnChannel) => {
    if (sending || state.turnBusy) {
      try {
        await studioStore.steerActiveTurn({
          text,
          bot_id: selectedBot,
          target_bot_ids: explicitTarget ? [explicitTarget] : [],
          channel,
          ...model.fields(),
          assist,
          auto_speak: serena.shouldSpeakForChannel(channel)
        });
        setExplicitTarget("");
        return;
      } catch (err) {
        if (!(err instanceof Error) || err.message !== "HTTP 409") throw err;
      }
    }
    await dispatchTurn(text, channel, scope);
  };

  const assign = async (text: string, botId: string) => {
    const bot = state.roster.find((b) => b.id === botId);
    if (!bot) return;
    const threadId = await studioStore.createThread(text.slice(0, 24), botId);
    showChat();
    await sendDirect(text, [], "text", { workspaceId: state.activeWorkspaceId, threadId });
  };

  const keepAsDraft = (text: string) => {
    setDraft((current) => (current.trim() ? `${current.trimEnd()}\n${text}` : text));
  };

  useVoiceConversation(state, {
    send: sendLiveTurn,
    keepAsDraft,
    interruptPlayback: serena.interrupt
  });
  useCapsuleLink(state);

  return (
    <div className="app-shell">
      <a href="#main-stage" className="skip-link visually-hidden">
        {t("跳至主对话区")}
      </a>

      <div aria-live="polite" className="visually-hidden">
        {state.politeAnnouncement}
      </div>
      <div role="alert" className="visually-hidden">
        {state.assertiveAnnouncement}
      </div>

      <div
        ref={gridRef}
        className="workspace-grid"
        data-left={leftShown}
        data-right={rightShown}
        style={
          {
            "--rail-left": `${resolvedRails.left}px`,
            "--rail-right": `${resolvedRails.right}px`
          } as React.CSSProperties
        }
      >
        <Rail side="left" drawer={leftIsDrawer} shown={leftShown} blocked={drawer === "right"} onClose={() => setDrawer(null)}>
          <LeftRail
            state={state}
            accountSlot={model.shown.accountSlot}
            view={view}
            onShowChat={showChat}
            onOpenHub={openHub}
            onEditBot={(bot) => {
              setSettingsBot(bot?.id ?? "new");
              setSettingsOpen(true);
            }}
            onOpenSettings={() => setSettingsOpen(true)}
            onOpenHyperdiveSettings={() => openSettings("hyperdive")}
            onOpenUsage={() => openSettings("usage")}
            onOpenPalette={() => paletteRef.current?.showModal()}
          />
        </Rail>
        {docked.leftDocked && (
          <SplitHandle
            side="left"
            current={{ left: resolvedRails.left, right: resolvedRails.right }}
            viewport={gridWidth}
            docked={docked}
            maxWidth={resolvedRails.leftMax}
            onResize={setRailPrefs}
          />
        )}

        <main id="main-stage" className="main-stage" tabIndex={-1} inert={drawer !== null}>
          <StageHeader
            state={state}
            leftShown={leftShown}
            rightShown={rightShown}
            onToggleLeft={() => toggleRail("left")}
            onToggleRight={() => toggleRail("right")}
            view={view}
            onFind={openChatFind}
            onSideNote={() => sideNoteDialogRef.current?.showModal()}
            onOpenArena={() => arenaRef.current?.showModal()}
            onOpenTasks={() => openSettings("tasks")}
          />
          <QuitRequestPrompt draft={draft} />
          <UnresolvedIntents state={state} />
          {state.pendingDesktopConfirmation &&
            !state.estopEngaged &&
            state.pendingDesktopConfirmation.project_id === state.activeWorkspaceId &&
            state.pendingDesktopConfirmation.thread_id === state.activeThreadId && (
              <DiveConsent onDismiss={() => void studioStore.cancelDesktopPending()}>
                <div>
                  <strong>
                    {state.pendingDesktopConfirmation.risk === "high_risk"
                      ? t("高危桌面操作待你点击确认")
                      : t("桌面操作待你确认")}
                  </strong>{" "}
                  <span>
                    {state.pendingDesktopConfirmation.target_app} — {state.pendingDesktopConfirmation.user_words}
                  </span>
                </div>
                <div className="unresolved-actions">
                  {state.pendingDesktopConfirmation.options.map((opt) => (
                    <button
                      key={opt.choice}
                      type="button"
                      className="btn btn-primary"
                      onClick={() => void studioStore.confirmDesktopPending(opt.choice)}
                    >
                      {opt.choice}
                    </button>
                  ))}
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void studioStore.cancelDesktopPending()}
                  >
                    {t("取消")}
                  </button>
                </div>
              </DiveConsent>
            )}
          {view.kind === "hub" && waiting > 0 && (
            <button type="button" className="hub-waiting" onClick={showChat}>
              {t("有 {count} 项操作等你批准", { count: waiting })}
            </button>
          )}
          {view.kind === "hub" && <ProjectHub state={state} pillar={view.pillar} onBack={showChat} onAssign={assign} />}
          <div className="chat-view" hidden={view.kind !== "chat"}>
          <LiveTurn value={{ state, model }}>
          <MessageList
            state={state}
            model={model}
            selectedBot={selectedBot}
            onReplyQuote={(citation) => {
              setReplyCitation(citation);
              document.getElementById("prompt-input")?.focus();
            }}
            onQuickReplyOption={(text, citation) => {
              setReplyCitation(null);
              void sendTyped(text, undefined, citation);
            }}
            onOpenAccounts={() => openSettings("accounts")}
            onQuickConnectLocal={() => studioStore.quickConnectLocalAccounts()}
          />
          <Composer
            onSideNote={() => sideNoteDialogRef.current?.showModal()}
            onOpenArena={() => arenaRef.current?.showModal()}
            state={state}
            model={model}
            serena={serena}
            selectedBot={selectedBot}
            explicitTarget={explicitTarget}
            setExplicitTarget={setExplicitTarget}
            draft={draft}
            setDraft={setDraft}
            attachments={attachments}
            setAttachments={setAttachments}
            replyCitation={replyCitation}
            onClearReplyCitation={() => setReplyCitation(null)}
            sending={sending}
            sendTyped={sendTyped}
          />
          </LiveTurn>
          </div>
        </main>

        {docked.rightDocked && (
          <SplitHandle
            side="right"
            current={{ left: resolvedRails.left, right: resolvedRails.right }}
            viewport={gridWidth}
            docked={docked}
            maxWidth={resolvedRails.rightMax}
            onResize={setRailPrefs}
          />
        )}
        <Rail side="right" drawer={rightIsDrawer} shown={rightShown} blocked={drawer === "left"} onClose={() => setDrawer(null)}>
          <RightRail
            state={state}
            tab={railTab}
            onTab={setRailTab}
            canEditFiles={true}
            onSendToEngineer={(text) => sendDirect(text, ["engineer"])}
            onAnnotate={keepAsDraft}
            onNeedWidth={(wide) =>
              setRailPrefs((prev) =>
                wide
                  ? {
                      ...prev,
                      right: Math.min(Math.max(prev.right, 680), resolvedRails.rightMax),
                      rightRatio: null
                    }
                  : readRailPrefs()
              )
            }
          />
        </Rail>
      </div>

      {settingsOpen && (
        <SettingsDialog
          state={state}
          settings={settings}
          serena={serena}
          page={settingsPage}
          botId={settingsBot}
          onPage={setSettingsPage}
          onResetRails={resetRails}
          onClose={() => {
            setSettingsOpen(false);
            setSettingsBot(undefined);
          }}
        />
      )}
      <CommandPalette
        dialogRef={paletteRef}
        state={state}
        onOpenTeam={() => openTeam()}
        onOpenBot={openBot}
        onOpenThread={(threadId) => {
          showChat();
          void studioStore.selectThread(threadId);
        }}
        onOpenHub={openHub}
        onOpenSettings={openSettings}
      />
      <ArenaDialog dialogRef={arenaRef} state={state} />
      <SideNoteDialog dialogRef={sideNoteDialogRef} settings={model.shown} />
    </div>
  );
}
