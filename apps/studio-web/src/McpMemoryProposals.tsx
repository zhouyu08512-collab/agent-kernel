import React, { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { CustomSelect } from "./CustomSelect";
import type { Message } from "./i18n.ts";
import { HubFold } from "./hubKit.tsx";
import { Icon } from "./icons";
import { describeError, studioStore } from "./store";
import "./mcpMemory.css";
import { localTime, say } from "./say.ts";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

type Status = "pending" | "approved" | "rejected";
type Filter = Status | "all";

interface Proposal {
  write_id: string;
  repo_id: string;
  requested_tier: string;
  entity_key: string;
  body: string;
  created_at_ms: number;
  status: Status;
  decided_at_ms: number | null;
  memory_item_id: string | null;
}

const TIER_LABEL: Record<string, Message> = {
  veto: "否决项",
  confirmed: "项目规则或已确认事实",
};

const STATUS_LABEL: Record<Status, Message> = {
  pending: "待确认",
  approved: "已批准",
  rejected: "已拒绝",
};

const FILTERS: { value: Filter; label: Message }[] = [
  { value: "pending", label: "只看待确认" },
  { value: "all", label: "全部" },
  { value: "approved", label: "已批准" },
  { value: "rejected", label: "已拒绝" },
];

export function externalSourceLabel(sourceRef: string | undefined): string | null {
  if (!sourceRef || !sourceRef.startsWith("mcp-tool:")) return null;
  const rest = sourceRef.slice("mcp-tool:".length);
  if (rest.startsWith("approved:")) return say("外部工具写入，用户已批准");
  if (rest.startsWith("hypothesis:")) return say("外部工具写入的推测，未经确认");
  return say("外部工具写入，未经确认");
}

export function McpMemoryProposals({ estopEngaged, readOnly }: { estopEngaged: boolean; readOnly: boolean }): React.ReactElement {
  const { t, known } = useText();
  const state = useSyncExternalStore(studioStore.subscribe, studioStore.getSnapshot);
  const [items, setItems] = useState<Proposal[]>([]);
  const [filter, setFilter] = useState<Filter>("pending");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const res = await studioStore.api<{ items: Proposal[] }>("/api/mcp/memory/proposals");
      setItems(res.items ?? []);
      setError(null);
    } catch (err) {
      setError(describeError(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, state.mcpProposalRevision, state.activeWorkspaceId]);

  const decide = async (p: Proposal, approve: boolean) => {
    setBusyId(p.write_id);
    setError(null);
    try {
      await studioStore.api(`/api/mcp/memory/proposals/${approve ? "approve" : "reject"}`, {
        method: "POST",
        body: JSON.stringify({ write_id: p.write_id }),
      });
      if (approve) await studioStore.refreshMemory("");
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusyId(null);
      await load();
    }
  };

  const pendingCount = items.filter((p) => p.status === "pending").length;
  const shown = useMemo(() => items.filter((p) => filter === "all" || p.status === filter), [items, filter]);
  const approveBlocked = estopEngaged ? t("当前无法批准") : readOnly ? t("本项目记忆不是可读写，不能批准") : "";

  return (
    <HubFold title={t("待你确认的写入")} count={pendingCount} open={pendingCount > 0}>
      <div className="mcp-proposals-head">
        <CustomSelect<Filter> value={filter} onChange={setFilter} options={FILTERS.map((f) => ({ ...f, label: t(f.label) }))} ariaLabel={t("筛选外部写入")} />
        <button type="button" className="icon-btn" aria-label={t("刷新")} title={t("刷新")} onClick={() => void load()}>
          <Icon name="refresh" size={14} />
        </button>
      </div>
      <p className="mcp-proposals-hint">
        {t("外部工具（经 /mcp）想写入否决项或规则时会停在这里。批准后只会存成“已验证事实”，并标注来源为外部工具，不会变成你的规则或否决项。")}
      </p>
      {approveBlocked && pendingCount > 0 && <p className="mcp-proposals-hint">{approveBlocked}</p>}
      {error && (
        <p role="alert" className="mcp-proposals-error">
          {error}
        </p>
      )}
      {shown.length === 0 ? (
        <p className="mcp-proposals-hint">{filter === "pending" ? t("没有待确认的写入。") : t("没有记录。")}</p>
      ) : (
        <ul className="hub-list" role="list">
          {shown.map((p) => (
            <li key={p.write_id} className="hub-item mcp-proposal" data-status={p.status}>
              <div className="mcp-proposal-meta">
                <span className="mcp-proposal-tag">{t("外部工具")}</span>
                <span>{t("请求：{tier}", { tier: known(TIER_LABEL[p.requested_tier] ?? p.requested_tier) })}</span>
                <span>{localTime(p.created_at_ms, { hour12: false })}</span>
                <span className="mcp-proposal-status">{t(STATUS_LABEL[p.status])}</span>
              </div>
              <div className="mcp-proposal-key">
                <code>{p.entity_key}</code>
              </div>
              <p className="mcp-proposal-body">{p.body || t("这条记忆已删除，正文不再保留。")}</p>
              {p.status === "pending" ? (
                <div className="mcp-proposal-actions">
                  <SteadyButton
                    type="button"
                    className="btn btn-primary hub-btn"
                    disabled={busyId !== null || Boolean(approveBlocked)}
                    title={approveBlocked || t("存为已验证事实")}
                    onClick={() => void decide(p, true)}
                  >
                    <Icon name="check" size={14} />
                    <span>{t("批准")}</span>
                  </SteadyButton>
                  <SteadyButton type="button" className="btn hub-btn" disabled={busyId !== null} onClick={() => void decide(p, false)}>
                    <Icon name="close" size={14} />
                    <span>{t("拒绝")}</span>
                  </SteadyButton>
                </div>
              ) : (
                p.decided_at_ms && <p className="mcp-proposals-hint">{t("处理于 {time}", { time: localTime(p.decided_at_ms, { hour12: false }) })}</p>
              )}
            </li>
          ))}
        </ul>
      )}
    </HubFold>
  );
}
