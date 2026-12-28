import React, { useEffect, useRef, useState } from "react";
import { ApprovalCard } from "./ApprovalCard";
import { BotAvatar } from "./BotAvatar";
import { BotForm } from "./BotForm";
import { bindingOf } from "./botModel.ts";
import { CustomSelect } from "./CustomSelect";
import { inDesktopShell, requestPickFolder } from "./desktopBridge.ts";
import { effortLabel } from "./EffortSlider";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { ModelPicker, PROVIDERS } from "./ModelPicker";
import { ActionStatus, ConfirmButton, Row, Section, useAction } from "./settingsKit";
import { AutoReviewSection } from "./settingsAutoReview";
import { RankingRows, ScheduleRow } from "./settingsSchedule";
import { type AccountSlotView, type BotProfile, StudioState, studioStore, WorkspaceItem } from "./store";
import type { TurnSettings } from "./turnSettings";
import { useText } from "./usePrefs.ts";
import { WorktreePanel } from "./WorktreePanel";

const BILLING = [
  { value: "subscription_only", label: "只用订阅额度", hint: "默认。不会产生额外费用。" },
  { value: "allow_free_grant", label: "允许官方赠送额度", hint: "订阅之外，还可以用官方免费赠送的额度。" },
  { value: "allow_paid_api_opt_in", label: "允许付费 API", hint: "自定义 API 需要这一项。费用由你的 API 账户承担。" }
] as const;

export function ModelsPage({
  state,
  settings
}: {
  state: StudioState;
  settings: TurnSettings;
}): React.ReactElement {
  const { t, known, botName } = useText();
  const billing = useAction();
  const owner = useAction();
  const policy = BILLING.find((p) => p.value === state.billingPolicy);
  const withModels = state.accounts.filter((account) => account.discovered_models.length > 0);
  return (
    <>
      <Section
        title="智能调度策略"
        note={t("自动选模型时，只从你已登录账号报告的模型里选，不会改用付费通道。话题开始后不再换模型；你随时可以手动改。")}
      >
        <Row anchor="current-model" hint={t("和输入框下方的选型是同一个，绑定了模型的 Bot 除外。重启应用后恢复为自动路由。")}>
          <ModelPicker state={state} settings={settings} triggerId="settings-model-picker" />
        </Row>
        <ScheduleRow />
        <Row
          anchor="billing"
          hint={
            <>
              {policy && <span className="set-line">{t(policy.hint)}</span>}
              <span className="set-line">{t("对所有项目生效。不符合策略的请求会被拦下，不会自动改用付费通道。")}</span>
            </>
          }
        >
          <CustomSelect
            ariaLabel={t("费用策略")}
            value={state.billingPolicy}
            options={BILLING.map(({ value, label, hint }) => ({ value: value as string, label: t(label), hint: t(hint) }))}
            onChange={(value) =>
              void billing.run(async () => {
                await studioStore.setBillingPolicy(value);
                return "";
              })
            }
          />
        </Row>
        {billing.message && <ActionStatus {...billing} />}
        <Row anchor="default-owner" hint={t("没有点名时由它回答，默认使用搭档直接推进任务。")}>
          <CustomSelect
            ariaLabel={t("新群聊默认负责人")}
            value={state.teamDefaultBot}
            onChange={(botId) =>
              void owner.run(async () => {
                await studioStore.setTeamDefaultBot(botId);
                return "";
              })
            }
            options={state.roster.map((bot) => ({ value: bot.id, label: botName(bot) }))}
          />
        </Row>
        {owner.message && <ActionStatus {...owner} />}
      </Section>
      <AutoReviewSection state={state} />
      <Section id="capabilities" note={t("由各账号的官方命令行工具报告，在「账号与 API」里点「刷新模型」更新。")}>
        <RankingRows />
        {withModels.length === 0 ? (
          <p className="set-empty">{t("还没有发现任何模型。")}</p>
        ) : (
          withModels.flatMap((account) =>
            account.discovered_models.map((model) => (
              <Row
                key={`${account.slot_id}/${model.model_id}`}
                title={model.display_name}
                hint={<code>{`${account.label} · ${model.model_id}`}</code>}
              >
                <span className="set-value">
                  {model.supported_efforts.length > 0
                    ? model.supported_efforts.map((e) => known(effortLabel(e))).join(" / ")
                    : t("不支持调整思考深度")}
                </span>
              </Row>
            ))
          )
        )}
      </Section>
    </>
  );
}

const NEW_BOT = "";

const DUTIES: Readonly<Record<string, Message>> = {
  partner: "总控：理解目标、拆分任务、分派给其他角色",
  researcher: "产品对比、竞品分析、方案研究与需求澄清",
  architect: "系统架构、接口契约与关键技术选型",
  designer: "交互原型、高保真界面与视觉参考对齐",
  engineer: "前后端功能开发、Bug 修复与实施测试",
  critic: "异构独立挑刺、端到端实测与还原度把关"
};

const NOTHING_ASKED = { provider: "", accountSlot: "", modelId: "", effort: "" };

function BotRow({
  bot,
  accounts,
  onOpen
}: {
  bot: BotProfile;
  accounts: AccountSlotView[];
  onOpen: () => void;
}): React.ReactElement {
  const { t, known, botName } = useText();
  const [near, setNear] = useState(false);
  const duty = Object.hasOwn(DUTIES, bot.id) ? t(DUTIES[bot.id]) : bot.system_instructions?.trim().split("\n")[0];
  const binding = bindingOf(bot, accounts, NOTHING_ASKED);
  const account =
    accounts.find((a) => a.slot_id === bot.bound_account_slot)?.label ??
    known(PROVIDERS.find((p) => p.key === binding?.choice.provider)?.name ?? "");
  const model = !binding
    ? t("跟随话题")
    : binding.accountMissing
      ? t("绑定的账号已经不在了")
      : [binding.modelName, ...(bot.bound_effort ? [known(effortLabel(bot.bound_effort))] : []), account].join(" · ");
  return (
    <li>
      <button
        type="button"
        className="set-bot-row"
        data-bot={bot.id}
        onClick={onOpen}
        onPointerEnter={() => setNear(true)}
        onPointerLeave={() => setNear(false)}
      >
        <BotAvatar botId={bot.id} appearance={bot.appearance} size={32} mode={near ? "happy" : "idle"} />
        <span className="set-row-text">
          <span className="set-row-title">
            {botName(bot)} <code>@{bot.id}</code>
          </span>
          <span className="note">{duty || t("没有专属指令")}</span>
        </span>
        <span className="set-bot-model" data-missing={binding?.accountMissing || undefined}>
          {model}
        </span>
        <Icon name="chevronRight" size={14} />
      </button>
    </li>
  );
}

export function BotsPage({ state, initial }: { state: StudioState; initial?: string | "new" }): React.ReactElement {
  const { t, botName } = useText();
  const removal = useAction();
  const [editing, setEditing] = useState<string | null>(initial === "new" ? NEW_BOT : (initial ?? null));
  const [saved, setSaved] = useState("");
  const opener = useRef<string | null>(null);
  const bot = state.roster.find((b) => b.id === editing) ?? null;
  const open = editing === NEW_BOT || bot !== null;

  useEffect(() => {
    if (open || opener.current === null) return;
    const from = opener.current;
    opener.current = null;
    const row = from === NEW_BOT ? null : document.querySelector<HTMLElement>(`.set-bot-row[data-bot="${CSS.escape(from)}"]`);
    (row ?? document.getElementById("set-new-bot"))?.focus();
  }, [open]);

  const show = (id: string) => {
    opener.current = id;
    setSaved("");
    setEditing(id);
  };

  if (!open) {
    return (
      <Section
        id="bot-editor"
        actions={
          <button id="set-new-bot" type="button" className="btn btn-primary" onClick={() => show(NEW_BOT)}>
            <Icon name="plus" size={13} />
            {t("新建 Bot")}
          </button>
        }
      >
        {saved && <ActionStatus message={saved} failed={false} />}
        {removal.message && <ActionStatus {...removal} />}
        <ul className="set-list">
          {state.roster.map((b) => (
            <BotRow key={b.id} bot={b} accounts={state.accounts} onOpen={() => show(b.id)} />
          ))}
        </ul>
      </Section>
    );
  }
  return (
    <section id="set-bot-editor" data-anchor="bot-editor" className="set-bot-detail" aria-labelledby="set-bot-editor-title">
      <button type="button" className="set-back" autoFocus onClick={() => setEditing(null)}>
        <Icon name="arrowLeft" size={14} />
        {t("返回 Bot 列表")}
      </button>
      <BotForm
        key={bot?.id ?? NEW_BOT}
        bot={bot}
        accounts={state.accounts}
        knownTools={state.knownTools}
        heading={
          <h2 id="set-bot-editor-title" tabIndex={-1}>
            {bot ? botName(bot) : t("新建 Bot")}
          </h2>
        }
        onSaved={(id) => {
          opener.current = id;
          setSaved(t("已保存 {name}。", { name: `@${id}` }));
          setEditing(null);
        }}
      />
      {bot && !bot.is_builtin && (
        <div className="set-rows">
          <Row title={t("删除这个 Bot")} hint={t("自定义 Bot，可以删除。")}>
            <ConfirmButton
              label="删除"
              confirmLabel={t("确认删除 {name}", { name: botName(bot) })}
              disabled={removal.busy}
              onConfirm={() =>
                void removal.run(async () => {
                  await studioStore.deleteBot(bot.id);
                  setEditing(null);
                  return "";
                })
              }
            />
          </Row>
          {removal.message && <ActionStatus {...removal} />}
        </div>
      )}
    </section>
  );
}

function ProjectItem({ project, active }: { project: WorkspaceItem; active: boolean }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  return (
    <li className="set-item">
      <Row
        lead={
          <span className="set-round" aria-hidden="true">
            <Icon name="folder" />
          </span>
        }
        title={project.display_name}
        hint={<code>{project.root_path}</code>}
      >
        {active ? (
          <span className="set-badge" data-tone="ok">
            <Icon name="check" size={12} />
            {t("当前仓库")}
          </span>
        ) : (
          <button
            type="button"
            className="btn-mini"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await studioStore.switchWorkspace(project.workspace_id);
                return "";
              })
            }
          >
            {t("切换到这个项目")}
          </button>
        )}
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
    </li>
  );
}

export function ProjectsPage({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [path, setPath] = useState("");
  const [adding, setAdding] = useState(false);
  const waiting = state.approvals.filter((a) => a.status === "pending" && a.tool_name.startsWith("git_worktree"));
  return (
    <>
      <Section
        id="project-list"
        note={t("对话、文件改动和记忆都按项目分开。切换后，新的操作只在当前仓库里进行。")}
        actions={
          <button type="button" className="btn btn-primary" aria-expanded={adding} onClick={() => setAdding(!adding)}>
            <Icon name={adding ? "close" : "plus"} size={13} />
            {adding ? t("收起") : t("切换/打开项目")}
          </button>
        }
      >
        {adding && (
          <form
            className="set-inline-form set-block"
            onSubmit={(e) => {
              e.preventDefault();
              void run(async () => {
                await studioStore.registerWorkspace(path.trim());
                setPath("");
                return t("已添加。");
              });
            }}
          >
            <input
              type="text"
              className="set-input"
              required
              autoFocus
              autoComplete="off"
              spellCheck={false}
              aria-label={t("项目文件夹的完整路径")}
              placeholder={t("项目文件夹的完整路径，例如 /Users/me/project")}
              value={path}
              onChange={(e) => setPath(e.target.value)}
            />
            <button type="submit" className="btn" disabled={busy}>
              {t("添加项目")}
            </button>
            {inDesktopShell() && (
              <button type="button" className="btn" onClick={() => requestPickFolder()}>
                {t("选择文件夹…")}
              </button>
            )}
          </form>
        )}
        {message && <ActionStatus message={message} failed={failed} />}
        {state.workspaceProblem && <ActionStatus message={state.workspaceProblem} failed />}
        <ul className="set-list">
          {state.workspaces.map((project) => (
            <ProjectItem
              key={project.workspace_id}
              project={project}
              active={project.workspace_id === state.activeWorkspaceId}
            />
          ))}
        </ul>
      </Section>
      <Section id="worktrees">
        {waiting.map((ticket) => (
          <ApprovalCard key={ticket.approval_id} ticket={ticket} estopEngaged={state.estopEngaged} />
        ))}
        <WorktreePanel
          active
          workspaceId={state.activeWorkspaceId}
          revision={state.diffRevision}
          estopEngaged={state.estopEngaged}
        />
      </Section>
    </>
  );
}
