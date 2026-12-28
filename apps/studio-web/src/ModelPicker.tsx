import React, { useEffect, useRef, useState } from "react";
import { isLocalLoopbackHost } from "./accountHelpers.ts";
import { allowedEfforts, EffortKineticSlider, effortLabel } from "./EffortSlider";
import { Icon } from "./icons";
import { effectiveModelsForAccount } from "./modelDefaults.ts";
import {
  accountQuotaPercent,
  findModelForId,
  modelIdForEffort,
  pickDefaultEffort,
  providerToVendor,
  vendorForModel
} from "./modelPickerHelpers.ts";
import { PopPanel } from "./PopPanel";
import { useScheduleView } from "./schedule.ts";
import { VendorMark } from "./settingsIcons";
import { AccountSlotView, describeError, OfficialCliInventory, StudioState, studioStore } from "./store";
import { ReasoningEffort, TurnModel, TurnSettings } from "./turnSettings";
import { joinText } from "./say.ts";
import { useText } from "./usePrefs.ts";

type CliKey = keyof OfficialCliInventory;

export const PROVIDERS: ReadonlyArray<{ key: string; name: string; hint: string; cli?: CliKey }> = [
  { key: "codex_app_server", name: "Codex", hint: "官方 App Server", cli: "codex" },
  { key: "antigravity_acp", name: "Antigravity", hint: "官方 ACP", cli: "agy_acp" },
  { key: "gemini_cli", name: "Gemini", hint: "官方 CLI ACP", cli: "gemini" },
  { key: "claude_stream_json", name: "Claude Code", hint: "官方 Stream JSON", cli: "claude" },
  { key: "custom_api", name: "自定义 API", hint: "远程 API 或本机模型接口" }
];

type PickerView = "effort" | "models" | "accounts";

function canRefreshAccount(account: AccountSlotView | null | undefined): boolean {
  if (!account) return false;
  if (account.vendor === "custom_api") {
    return account.has_api_key || isLocalLoopbackHost(account.custom_api?.target_host);
  }
  return true;
}

function VendorGlyph({ vendor, size = 14 }: { vendor: string; size?: number }): React.ReactElement {
  if (vendor === "local" || vendor === "auto") return <Icon name="sparkle" size={size} />;
  return <VendorMark vendor={vendor} size={size} />;
}

function QuotaBadge({ percent, isCustom, isLocalApi }: { percent: number | null; isCustom: boolean; isLocalApi: boolean }): React.ReactElement | null {
  if (isCustom) return <span className="picker-quota">{isLocalApi ? "Local" : "API"}</span>;
  if (percent === null) return null;
  const tone = percent <= 0 ? "danger" : percent < 20 ? "warn" : undefined;
  return (
    <span className="picker-quota" data-tone={tone}>
      {`${percent}%`}
    </span>
  );
}

function PickerRow({
  lead,
  title,
  hint,
  tooltip,
  meta,
  selected,
  onClick
}: {
  lead?: React.ReactNode;
  title: string;
  hint?: string;
  tooltip?: string;
  meta?: React.ReactNode;
  selected: boolean;
  onClick: () => void;
}): React.ReactElement {
  return (
    <li>
      <button type="button" className="picker-row" title={tooltip} aria-pressed={selected} onClick={onClick}>
        <span className="picker-row-main">
          {lead && <span className="picker-row-lead">{lead}</span>}
          <span className="picker-row-text">
            <span className="picker-row-title">{title}</span>
            {hint && <span className="select-option-hint">{hint}</span>}
          </span>
        </span>
        <span className="picker-row-end">
          {meta}
          {selected && <Icon name="check" size={14} />}
        </span>
      </button>
    </li>
  );
}

export function ModelPicker({
  state,
  settings,
  model: turnModel,
  triggerId = "model-picker-trigger"
}: {
  state: StudioState;
  settings: TurnSettings;
  model?: TurnModel;
  triggerId?: string;
}): React.ReactElement {
  const { provider, accountSlot, modelId, effort } = settings;
  const { t, known, botName } = useText();
  const { status } = useScheduleView();
  const presetValue = status?.preset === "quality" ? "quality" : "balanced";
  const triggerRef = useRef<HTMLButtonElement>(null);
  const shellRef = useRef<HTMLDivElement>(null);
  const selectedSlotRef = useRef(accountSlot);
  selectedSlotRef.current = accountSlot;
  const autoTriedRef = useRef<Set<string>>(new Set());
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<PickerView>("effort");
  const [refreshing, setRefreshing] = useState(false);
  const [refreshMsg, setRefreshMsg] = useState("");

  useEffect(() => {
    if (!open) return;
    const shell = shellRef.current;
    if (shell && !shell.contains(document.activeElement)) {
      shell.closest<HTMLElement>(".pop-panel")?.focus();
    }
  }, [open, view]);

  const currentProvider = PROVIDERS.find((p) => p.key === provider) ?? null;
  const account = state.accounts.find((a) => a.slot_id === accountSlot) ?? null;
  const bound = turnModel?.bound ?? [];
  const following = turnModel?.following ?? false;
  const [first] = bound;
  const models = effectiveModelsForAccount(account?.provider_key ?? provider, account?.discovered_models ?? []);
  const activeModel = findModelForId(models, modelId);
  const isAuto = provider === "auto" || !provider;
  const isCustomApi = provider === "custom_api";
  const isLocalApi = isCustomApi && isLocalLoopbackHost(account?.custom_api?.target_host);
  const accountName = account?.label ?? (currentProvider ? known(currentProvider.name) : t("自动均衡"));
  const activeModelName = isAuto
    ? presetValue === "quality"
      ? t("自动质量")
      : t("自动均衡")
    : (activeModel?.display_name ?? (modelId || (currentProvider ? known(currentProvider.name) : t("自动均衡"))));
  const triggerBrand = isAuto
    ? "auto"
    : vendorForModel(following && first ? first.binding.choice.modelId : modelId, provider);
  const currentQuota = accountSlot ? accountQuotaPercent(state.quotaHierarchy, accountSlot, modelId) : null;
  const allowed = allowedEfforts(activeModel?.supported_efforts);
  const defaultEffort = pickDefaultEffort(activeModel?.supported_efforts, activeModel?.default_effort);
  const canRefreshSlot = canRefreshAccount(account);

  const commitEffort = (nextEffort: ReasoningEffort) => {
    const mappedId = modelIdForEffort(activeModel, nextEffort);
    if (mappedId) settings.selectModelEffort(mappedId, nextEffort);
    else settings.setEffort(nextEffort);
  };

  const triggerAutoFetchForSlot = (slot: AccountSlotView) => {
    if (slot.discovered_models.length > 0 || slot.last_models_refreshed_ms !== null || !canRefreshAccount(slot)) return;
    if (autoTriedRef.current.has(slot.slot_id)) return;
    autoTriedRef.current.add(slot.slot_id);
    setRefreshing(true);
    setRefreshMsg(t("正在自动获取可用模型…"));
    void studioStore
      .fetchAccountModelsShared(slot.slot_id)
      .then((count) => {
        if (selectedSlotRef.current !== slot.slot_id) return;
        const refreshed = studioStore.getSnapshot().accounts.find((a) => a.slot_id === slot.slot_id);
        const firstDiscovered = refreshed?.discovered_models[0];
        if (firstDiscovered) {
          const nextEffort = pickDefaultEffort(firstDiscovered.supported_efforts, firstDiscovered.default_effort);
          const nextModelId = modelIdForEffort(firstDiscovered, nextEffort) ?? firstDiscovered.model_id;
          settings.apply({
            provider: slot.provider_key,
            accountSlot: slot.slot_id,
            modelId: nextModelId,
            effort: nextEffort
          });
        }
        setRefreshMsg(count > 0 ? "" : t("没有取到模型列表。请确认这个账号已登录。"));
      })
      .catch((err) => {
        if (selectedSlotRef.current === slot.slot_id) {
          setRefreshMsg(describeError(err));
        }
      })
      .finally(() => {
        if (selectedSlotRef.current === slot.slot_id) setRefreshing(false);
      });
  };

  const selectAccountSlot = (slotId: string) => {
    selectedSlotRef.current = slotId;
    setRefreshing(false);
    const chosen = state.accounts.find((a) => a.slot_id === slotId);
    if (!chosen) {
      settings.changeAccountSlot(slotId);
      setRefreshMsg("");
      setView("effort");
      return;
    }
    const slotModels = effectiveModelsForAccount(chosen.provider_key, chosen.discovered_models);
    const existingMatch = chosen.provider_key === provider ? findModelForId(slotModels, modelId) : undefined;
    const chosenModel = existingMatch ?? slotModels[0];
    const nextEffort = pickDefaultEffort(chosenModel?.supported_efforts, chosenModel?.default_effort);
    const nextModelId = modelIdForEffort(chosenModel, nextEffort);
    if (nextModelId) {
      settings.apply({
        provider: chosen.provider_key,
        accountSlot: slotId,
        modelId: nextModelId,
        effort: nextEffort
      });
    } else {
      settings.changeAccountSlot(slotId);
      settings.setEffort(nextEffort);
    }
    setRefreshMsg("");
    setView("effort");
    triggerAutoFetchForSlot(chosen);
  };

  const selectProviderChannel = (key: string) => {
    selectedSlotRef.current = "";
    setRefreshing(false);
    const leavingAuto = isAuto;
    if (key === "auto") {
      settings.apply({ provider: "auto", accountSlot: "", modelId: "", effort: "low" });
      setRefreshMsg("");
      setView("effort");
      return;
    }
    if (key !== provider) settings.changeProvider(key);
    setRefreshMsg("");
    if (leavingAuto) settings.setEffort(pickDefaultEffort(undefined));
    setView("effort");
  };

  const refreshActiveModels = () => {
    if (refreshing) return;
    setRefreshing(true);
    setRefreshMsg("");
    const targetSlotId = canRefreshSlot && account ? account.slot_id : "";
    const targetAccount = canRefreshSlot && account ? account : null;
    const work = targetAccount
      ? studioStore.fetchAccountModelsShared(targetAccount.slot_id).then((count) => {
          if (targetAccount.can_query_quota) {
            void studioStore.refreshAccountQuota(targetAccount.slot_id).catch(() => undefined);
          }
          if (selectedSlotRef.current !== targetAccount.slot_id) return "";
          const refreshed = studioStore.getSnapshot().accounts.find((a) => a.slot_id === targetAccount.slot_id);
          const matched = refreshed ? findModelForId(refreshed.discovered_models, modelId) : undefined;
          const target = matched ?? refreshed?.discovered_models[0];
          if (target) {
            const nextEff = pickDefaultEffort(target.supported_efforts, target.default_effort);
            const nextId = modelIdForEffort(target, nextEff) ?? target.model_id;
            if (!matched) {
              settings.apply({
                provider: targetAccount.provider_key,
                accountSlot: targetAccount.slot_id,
                modelId: nextId,
                effort: nextEff
              });
            }
          }
          return t("发现 {count} 个模型。", { count });
        })
      : studioStore.refreshAccounts().then(() => "");
    void work
      .then((msg) => {
        if (!targetSlotId || selectedSlotRef.current === targetSlotId) setRefreshMsg(msg);
      })
      .catch((err) => {
        if (!targetSlotId || selectedSlotRef.current === targetSlotId) setRefreshMsg(describeError(err));
      })
      .finally(() => {
        if (!targetSlotId || selectedSlotRef.current === targetSlotId) setRefreshing(false);
      });
  };

  const openPicker = () => {
    if (open) {
      setOpen(false);
      return;
    }
    setRefreshMsg("");
    setView("effort");
    setOpen(true);
  };

  const autoTag = presetValue === "quality" ? t("质量") : t("均衡");

  return (
    <>
      <button
        ref={triggerRef}
        id={triggerId}
        type="button"
        className="select-trigger picker-trigger"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={openPicker}
      >
        <VendorGlyph vendor={triggerBrand} size={14} />
        <span className="select-label">
          {following && bound.length > 1
            ? t("跟随 {count} 个 Bot", { count: bound.length })
            : following && first
              ? first.binding.modelName
              : activeModelName}
        </span>
        {following && bound.length === 1 && <span className="select-prefix">{t("跟随 Bot")}</span>}
        {!isAuto && !(following && bound.length > 1) && (
          <>
            <span className="picker-effort">{known(effortLabel(effort))}</span>
            <span className="select-prefix picker-summary">· {account?.label ?? (currentProvider ? known(currentProvider.name) : "")}</span>
          </>
        )}
        {currentQuota !== null && currentQuota < 15 && <span className="picker-low-dot" aria-hidden="true" />}
        <Icon name="chevronDown" size={13} />
      </button>

      {open && (
        <PopPanel
          triggerRef={triggerRef}
          label={t("选择通道、账号与模型")}
          width={280}
          height={420}
          onClose={() => setOpen(false)}
        >
          <div ref={shellRef} className="picker-shell">
            {turnModel && first && (
              <ul className="picker-list picker-follow" role="list">
                <PickerRow
                  title={
                    bound.length > 1
                      ? t("跟随 Bot：各用各的模型")
                      : t("跟随 Bot：{model}", { model: first.binding.modelName })
                  }
                  hint={
                    bound.length > 1
                      ? joinText(
                          bound.map(({ bot, binding }) => `${botName(bot)} ${binding.modelName}`),
                          "；"
                        )
                      : first.binding.accountMissing
                        ? t("{name} 绑定的账号已经不在了，请到设置里重新选择", { name: botName(first.bot) })
                        : t("{name} 自己的账号和思考深度", { name: botName(first.bot) })
                  }
                  selected={following}
                  onClick={() => {
                    turnModel.follow();
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                />
              </ul>
            )}

            {view === "effort" && (
              <>
                <div className="picker-a-head">
                  <button
                    type="button"
                    className="icon-btn picker-head-btn"
                    title={t("快捷低延迟（切至最低档）")}
                    aria-label={t("快捷低延迟（切至最低档）")}
                    disabled={isAuto || allowed.length <= 1}
                    onClick={() => commitEffort(allowed[0])}
                  >
                    <Icon name="zap" size={14} />
                  </button>

                  <button
                    type="button"
                    data-testid="picker-open-models"
                    className="picker-model-btn"
                    onClick={() => setView(isAuto ? "accounts" : "models")}
                  >
                    <VendorGlyph vendor={triggerBrand} size={13} />
                    <span className="picker-model-name">{isAuto ? t("自动选择模型") : activeModelName}</span>
                    <Icon name="chevronRight" size={13} />
                  </button>

                  <button
                    type="button"
                    className="icon-btn picker-head-btn"
                    title={isAuto ? t("刷新") : t("恢复模型默认思考深度")}
                    aria-label={isAuto ? t("刷新") : t("恢复模型默认思考深度")}
                    onClick={() => {
                      if (isAuto) refreshActiveModels();
                      else commitEffort(defaultEffort);
                    }}
                  >
                    <Icon name={isAuto ? "refresh" : "rotateCcw"} size={14} />
                  </button>
                </div>

                <div className="picker-a-body">
                  {isAuto ? (
                    <div className="picker-auto-card">
                      <p className="picker-auto-title">
                        {presetValue === "quality" ? t("智能质量优先调度") : t("智能多账号均衡调度")}
                      </p>
                      <p className="note note-small">
                        {t("自动按任务复杂度与剩余额度择优路由，或点击下方账号固定模型与思考深度。")}
                      </p>
                    </div>
                  ) : (
                    <EffortKineticSlider
                      value={effort}
                      supported={activeModel?.supported_efforts}
                      defaultEffort={activeModel?.default_effort}
                      onChange={commitEffort}
                    />
                  )}
                  {refreshMsg && (
                    <p className="note picker-status" role="status">
                      {refreshMsg}
                    </p>
                  )}
                </div>

                <div className="picker-a-foot">
                  <button
                    type="button"
                    data-testid="picker-open-accounts"
                    className="picker-account-btn"
                    onClick={() => setView("accounts")}
                  >
                    <span className="picker-account-badge">
                      <VendorGlyph vendor={isAuto ? "auto" : providerToVendor(provider)} size={13} />
                    </span>
                    <span className="picker-account-name">
                      {isAuto ? (presetValue === "quality" ? t("自动质量") : t("自动均衡")) : accountName}
                    </span>
                    <Icon name="chevronRight" size={13} />
                  </button>
                  <div className="picker-foot-end">
                    {!isAuto && <QuotaBadge percent={currentQuota} isCustom={isCustomApi} isLocalApi={isLocalApi} />}
                    <button
                      type="button"
                      className="icon-btn picker-foot-refresh"
                      title={canRefreshSlot ? t("刷新模型") : t("刷新")}
                      aria-label={canRefreshSlot ? t("刷新模型") : t("刷新")}
                      disabled={refreshing}
                      onClick={refreshActiveModels}
                    >
                      <Icon name="refresh" size={13} />
                    </button>
                  </div>
                </div>
              </>
            )}

            {view === "models" && (
              <>
                <div className="picker-sub-head">
                  <button type="button" data-testid="picker-back" className="picker-back-btn" onClick={() => setView("effort")}>
                    <Icon name="back" size={14} />
                    <span>{t("返回")}</span>
                  </button>
                  <span className="picker-sub-title">{t("选择模型")}</span>
                  <span className="picker-sub-meta">{account?.label ?? (currentProvider ? known(currentProvider.name) : "")}</span>
                </div>

                <div className="picker-scroll">
                  {models.length > 0 ? (
                    <ul className="picker-list" role="list">
                      {models.map((m) => {
                        const selected =
                          !following &&
                          (m.model_id === modelId || Object.values(m.effort_model_ids ?? {}).includes(modelId));
                        const defEff = pickDefaultEffort(m.supported_efforts, m.default_effort);
                        return (
                          <PickerRow
                            key={m.model_id}
                            lead={<VendorGlyph vendor={vendorForModel(m.model_id, provider)} size={14} />}
                            title={m.display_name}
                            tooltip={m.display_name === m.model_id ? m.model_id : `${m.display_name} (${m.model_id})`}
                            meta={
                              m.supported_efforts.length > 1 ? (
                                <span className="picker-def-tag">
                                  {t("默认：{level}", { level: known(effortLabel(defEff)) })}
                                </span>
                              ) : undefined
                            }
                            selected={selected}
                            onClick={() => {
                              const nextAllowed = allowedEfforts(m.supported_efforts);
                              const nextEffort = nextAllowed.includes(effort) ? effort : defEff;
                              const nextModelId = modelIdForEffort(m, nextEffort) ?? m.model_id;
                              settings.selectModelEffort(nextModelId, nextEffort);
                              setView("effort");
                            }}
                          />
                        );
                      })}
                    </ul>
                  ) : (
                    <div className="picker-empty-models">
                      <p className="note">
                        {refreshing
                          ? t("正在自动获取可用模型…")
                          : !account
                            ? t("在「设置 → 账号与 API」接入本机账号后即可自动获取模型列表。")
                            : t("还没有获取到模型。请确认账号已登录或 API 密钥有效。")}
                      </p>
                      {canRefreshSlot && (
                        <button type="button" className="btn-mini" disabled={refreshing} onClick={refreshActiveModels}>
                          <Icon name="refresh" size={12} />
                          {t("重新获取模型")}
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </>
            )}

            {view === "accounts" && (
              <>
                <div className="picker-sub-head">
                  <button type="button" data-testid="picker-back" className="picker-back-btn" onClick={() => setView("effort")}>
                    <Icon name="back" size={14} />
                    <span>{t("返回")}</span>
                  </button>
                  <span className="picker-sub-title">{t("切换账号")}</span>
                  <button
                    type="button"
                    className="icon-btn picker-foot-refresh"
                    title={t("刷新")}
                    aria-label={t("刷新")}
                    disabled={refreshing}
                    onClick={() => {
                      setRefreshing(true);
                      void studioStore.refreshAccounts().finally(() => setRefreshing(false));
                    }}
                  >
                    <Icon name="refresh" size={13} />
                  </button>
                </div>

                <div className="picker-scroll">
                  <ul className="picker-list" role="list">
                    <PickerRow
                      lead={
                        <span className="picker-account-badge">
                          <VendorGlyph vendor="auto" size={13} />
                        </span>
                      }
                      title={t("自动路由")}
                      meta={<span className="picker-def-tag">{autoTag}</span>}
                      selected={!following && isAuto}
                      onClick={() => selectProviderChannel("auto")}
                    />
                  </ul>

                  <div className="picker-divider" role="separator" />

                  {state.accounts.length > 0 ? (
                    <ul className="picker-list" role="list">
                      {state.accounts.map((slot) => {
                        const slotModels = effectiveModelsForAccount(slot.provider_key, slot.discovered_models);
                        const slotModel = slot.slot_id === accountSlot ? modelId : (slotModels[0]?.model_id ?? "");
                        const quota = accountQuotaPercent(state.quotaHierarchy, slot.slot_id, slotModel);
                        const check = state.accountLoginChecks[slot.slot_id];
                        const slotIsLocalApi =
                          slot.vendor === "custom_api" && isLocalLoopbackHost(slot.custom_api?.target_host);
                        const tooltip = [
                          slot.label,
                          check?.account_email,
                          t("已发现 {count} 个模型", { count: slotModels.length }),
                          slot.slot_id !== slot.label ? slot.slot_id : undefined
                        ]
                          .filter(Boolean)
                          .join(" · ");
                        return (
                          <PickerRow
                            key={slot.slot_id}
                            lead={
                              <span className="picker-account-badge">
                                <VendorGlyph vendor={providerToVendor(slot.provider_key)} size={13} />
                              </span>
                            }
                            title={slot.label}
                            tooltip={tooltip}
                            meta={<QuotaBadge percent={quota} isCustom={slot.vendor === "custom_api"} isLocalApi={slotIsLocalApi} />}
                            selected={!following && slot.slot_id === accountSlot}
                            onClick={() => selectAccountSlot(slot.slot_id)}
                          />
                        );
                      })}
                    </ul>
                  ) : (
                    <ul className="picker-list" role="list">
                      {PROVIDERS.map((p) => {
                        const missing = p.cli && !state.officialClis?.[p.cli]?.available;
                        return (
                          <PickerRow
                            key={p.key}
                            lead={
                              <span className="picker-account-badge">
                                <VendorGlyph vendor={providerToVendor(p.key)} size={13} />
                              </span>
                            }
                            title={known(p.name)}
                            tooltip={missing ? t("{hint}，未检测到", { hint: known(p.hint) }) : known(p.hint)}
                            meta={
                              <span className="picker-def-tag">
                                {missing ? t("未安装") : p.key === "custom_api" ? "API" : t("本机")}
                              </span>
                            }
                            selected={!following && provider === p.key && !accountSlot}
                            onClick={() => selectProviderChannel(p.key)}
                          />
                        );
                      })}
                    </ul>
                  )}
                </div>
              </>
            )}
          </div>
        </PopPanel>
      )}
    </>
  );
}
