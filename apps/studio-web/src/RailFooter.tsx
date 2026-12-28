import {openDive} from "./DiveSession";
import React, { useRef, useState } from "react";
import { isLocalLoopbackHost } from "./accountHelpers.ts";
import { Icon } from "./icons";
import { PopPanel } from "./PopPanel";
import { QuotaRing, quotaTone } from "./QuotaBar";
import { VendorMark } from "./settingsIcons";
import { Switch } from "./settingsKit";
import { AccountSlotView, StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

interface QuotaPopoverItem {
  slotId: string;
  vendor: string;
  name: string;
  tier: string | null;
  percent: number | null;
  isCustom: boolean;
  isLocalApi: boolean;
  source: string;
}

function lowestPoolFor(state: StudioState, slotId: string): { percent: number | null; source: string } {
  const node = (state.quotaHierarchy?.vendors ?? [])
    .flatMap((vendor) => vendor.accounts)
    .find((account) => account.slot_id === slotId);
  if (!node) return { percent: null, source: "" };
  const now = Date.now();
  const pools = node.pools.filter(
    (p) => !p.pool_id.startsWith("extra:") && p.remaining_percent !== null && !(p.reset_epoch_ms && p.reset_epoch_ms <= now)
  );
  const lowest = pools.reduce<(typeof pools)[number] | null>(
    (least, pool) => (least === null || (pool.remaining_percent ?? 0) < (least.remaining_percent ?? 0) ? pool : least),
    null
  );
  return { percent: lowest?.remaining_percent ?? null, source: lowest?.source ?? "" };
}

function quotaPopoverItems(state: StudioState): QuotaPopoverItem[] {
  const seen = new Set<string>();
  const fromAccounts = state.accounts.map((account: AccountSlotView): QuotaPopoverItem => {
    seen.add(account.slot_id);
    const { percent, source } = lowestPoolFor(state, account.slot_id);
    const isCustom = account.vendor === "custom_api";
    const isLocalApi = isCustom && isLocalLoopbackHost(account.custom_api?.target_host);
    const authMethod = state.accountLoginChecks[account.slot_id]?.auth_method?.trim() || null;
    const tier = isCustom ? (isLocalApi ? "Local" : "API") : authMethod;
    return {
      slotId: account.slot_id,
      vendor: account.vendor,
      name: account.label,
      tier,
      percent,
      isCustom,
      isLocalApi,
      source
    };
  });
  const unlinked = (state.quotaHierarchy?.vendors ?? []).flatMap((vendor) =>
    vendor.accounts
      .filter((account) => !seen.has(account.slot_id))
      .map((account): QuotaPopoverItem => {
        const { percent, source } = lowestPoolFor(state, account.slot_id);
        return {
          slotId: account.slot_id,
          vendor: vendor.vendor,
          name: account.label || account.slot_id,
          tier: null,
          percent,
          isCustom: vendor.vendor === "custom_api",
          isLocalApi: false,
          source
        };
      })
  );
  return [...fromAccounts, ...unlinked];
}

export function QuotaButton({
  state,
  accountSlot,
  onOpenUsage
}: {
  state: StudioState;
  accountSlot: string;
  onOpenUsage: () => void;
}): React.ReactElement {
  const { t } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const items = quotaPopoverItems(state);
  const known = items
    .filter((a) => !accountSlot || a.slotId === accountSlot)
    .flatMap((a) => (a.percent === null ? [] : [a.percent]));
  const lowest = known.length > 0 ? Math.min(...known) : null;
  const summary = lowest === null ? t("额度未观测") : t("余 {quota}%", { quota: lowest });

  const refreshAllQuotas = () => {
    if (refreshing) return;
    setRefreshing(true);
    const targets = state.accounts.filter((a) => a.can_query_quota);
    const work =
      targets.length > 0
        ? Promise.allSettled(targets.map((a) => studioStore.refreshAccountQuota(a.slot_id))).then(() => undefined)
        : studioStore.refreshAccounts().then(() => undefined);
    void work.finally(() => setRefreshing(false));
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="icon-btn rail-quota"
        aria-label={`${t("额度与用量")}：${summary}`}
        title={summary}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <QuotaRing percent={lowest} />
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("额度与用量")} width={300} height={380} onClose={() => setOpen(false)}>
          <div className="quota-pop">
            <div className="quota-pop-head">
              <h2 className="pop-title">{t("额度与用量")}</h2>
              <button
                type="button"
                data-testid="quota-popover-refresh"
                className="icon-btn quota-pop-refresh"
                aria-label={t("刷新额度")}
                title={t("刷新额度")}
                disabled={refreshing}
                onClick={refreshAllQuotas}
              >
                <Icon name="refresh" size={14} />
              </button>
            </div>
            {items.length === 0 ? (
              <p className="note">{t("还没有额度数据。模型回复或刷新后才会显示。")}</p>
            ) : (
              <ul className="quota-pop-list" role="list">
                {items.map((item) => {
                  const tone = item.isCustom ? "ok" : quotaTone(item.percent);
                  const fillPercent = item.isCustom ? 100 : (item.percent ?? 0);
                  const valueText = item.isCustom
                    ? item.isLocalApi
                      ? t("本机")
                      : t("按量计费")
                    : item.percent === null
                      ? t("未观测")
                      : `${item.percent}%`;
                  return (
                    <li key={item.slotId} className="quota-pop-item">
                      <div className="quota-pop-top">
                        <span className="quota-pop-id">
                          <span className="picker-account-badge">
                            <VendorMark vendor={item.vendor} size={13} />
                          </span>
                          <span className="quota-pop-name">{item.name}</span>
                          {item.tier && <span className="quota-pop-tier">{item.tier}</span>}
                        </span>
                        <span className="quota-pop-pct">{valueText}</span>
                      </div>
                      <span
                        className="quota-bar quota-bar-full"
                        role="meter"
                        aria-label={t("{name} 剩余额度", { name: item.name })}
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-valuenow={item.percent ?? 0}
                        aria-valuetext={valueText}
                        data-tone={tone}
                      >
                        <i style={{ inlineSize: `${fillPercent}%` }} />
                      </span>
                    </li>
                  );
                })}
              </ul>
            )}
            <button
              type="button"
              className="quota-pop-foot"
              onClick={() => {
                setOpen(false);
                onOpenUsage();
              }}
            >
              {t("查看全部用量详情")}
            </button>
          </div>
        </PopPanel>
      )}
    </>
  );
}

export function HyperdiveButton({
  state,
  onOpenHyperdiveSettings
}: {
  state: StudioState;
  onOpenHyperdiveSettings?: () => void;
}): React.ReactElement {
  const { t } = useText();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const running = state.hyperdiveSession.running;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="icon-btn rail-hyperdive"
        data-running={running}
        aria-label={t("HyperDive 桌面控制")}
        title={t("HyperDive 桌面控制")}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          if (!open) {
            void studioStore.refreshHyperdiveStatus();
          }
          setOpen(!open);
        }}
      >
        <Icon name="desktop" size={18} />
      </button>
      {open && (
        <PopPanel triggerRef={triggerRef} label={t("HyperDive 桌面控制")} width={294} height={215} onClose={() => setOpen(false)}>
          <div className="pop-body">
            <div className="pop-head">
              <h2 className="pop-title">HyperDive</h2>
              <Switch
                label={t("HyperDive 桌面控制与悬浮胶囊")}
                checked={running}
                disabled={state.estopEngaged}
                onChange={(on) => void (on ? studioStore.startHyperdive() : studioStore.stopHyperdive())}
              />
            </div>
            <p className="note">{t("开启后启动独立程序图标与悬浮胶囊，默认允许按设置操作桌面；关闭后自动退出。")}</p>
            <button className="btn" type="button" onClick={()=>{setOpen(false);openDive();}}>{t("打开独立会话")}</button>
            {onOpenHyperdiveSettings && (
              <button
                type="button"
                className="quota-pop-foot hd-pop-foot-link"
                onClick={() => {
                  setOpen(false);
                  onOpenHyperdiveSettings();
                }}
              >
                {t("打开 HyperDive 设置 →")}
              </button>
            )}
          </div>
        </PopPanel>
      )}
    </>
  );
}
