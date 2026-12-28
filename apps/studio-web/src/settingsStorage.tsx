import React, { useEffect, useState } from "react";
import { formatBytes } from "./attachments";
import { ActionStatus, Row, Section, useAction } from "./settingsKit";
import { SteadyButton } from "./SteadyButton.tsx";
import { studioStore } from "./store";
import { useText } from "./usePrefs.ts";
import { draftAttachmentIds } from "./draftAttachments.ts";

interface KindUsage {
  kind: "attachments" | "visual_evidence";
  total_bytes: number;
  count: number;
  deletable: string[];
  deletable_bytes: number;
  kept_referenced: number;
  kept_recent: number;
  kept_not_ours: number;
  kept_in_draft?: number;
  error?: string;
}

// Manual only: shows what attachments and desktop-task evidence use, and deletes only
// what nothing refers to and is older than a day, after the user confirms. The server
// re-checks every name, so anything that became referenced meanwhile is kept.
export function StorageSection({ estopEngaged }: { estopEngaged: boolean }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [kinds, setKinds] = useState<KindUsage[] | null>(null);
  const [loadError, setLoadError] = useState("");
  const load = () =>
    studioStore
      .api<{ kinds: KindUsage[] }>(`/api/storage/usage?in_use=${encodeURIComponent(draftAttachmentIds().join(","))}`)
      .then((res) => {
        setKinds(res.kinds);
        setLoadError("");
      })
      .catch(() => setLoadError(t("读取占用失败")));
  useEffect(() => {
    void load();
  }, []);

  const title = (kind: KindUsage["kind"]) => (kind === "attachments" ? t("对话附件") : t("桌面操作证据"));
  const clean = (usage: KindUsage) =>
    run(async () => {
      const ok = window.confirm(
        t("删除 {count} 项{name}，释放 {size}？被对话引用的和一天内的不会删除。删除后无法恢复。", {
          count: usage.deletable.length,
          name: title(usage.kind),
          size: formatBytes(usage.deletable_bytes)
        })
      );
      if (!ok) return t("已取消，没有删除任何内容");
      const res = await studioStore.api<{ removed: number; freed_bytes: number; kept_since_listed: number }>(
        "/api/storage/cleanup",
        {
          method: "POST",
          body: JSON.stringify({
            kind: usage.kind,
            confirmation_token: "HUMAN_CONFIRMED_CLEANUP",
            names: usage.deletable,
            in_use: draftAttachmentIds()
          })
        }
      );
      await load();
      return res.kept_since_listed > 0
        ? t("已删除 {removed} 项，释放 {size}；{kept} 项刚被引用或刚改过，已保留", {
            removed: res.removed,
            size: formatBytes(res.freed_bytes),
            kept: res.kept_since_listed
          })
        : t("已删除 {removed} 项，释放 {size}", { removed: res.removed, size: formatBytes(res.freed_bytes) });
    });

  return (
    <Section id="storage" note={t("不会自动删除。只清理没有被任何对话、排队消息、审批、外发记录、记忆、审查、竞技场记录或检查点引用，也不在任何打开着的草稿里，并且超过一天没动过的内容。桌面操作证据只要还有操作记录就不删。")}>
      {loadError && <p className="note note-danger">{loadError}</p>}
      {(kinds ?? []).map((usage) => {
        const hint = usage.error
          ? t("有记录读不了，无法确认哪些还在用，暂时不能清理。")
          : t("共 {count} 项，占用 {size}；被引用 {referenced} 项，一天内 {recent} 项", {
              count: usage.count,
              size: formatBytes(usage.total_bytes),
              referenced: usage.kept_referenced,
              recent: usage.kept_recent + (usage.kept_in_draft ?? 0)
            });
        // A button that can never do anything is not shown; the reason is written out instead.
        const empty = usage.error
          ? ""
          : usage.kind === "visual_evidence" && usage.kept_referenced > 0
            ? t("都有操作记录引用，目前不能清理")
            : t("没有可清理的");
        return (
          <Row key={usage.kind} title={title(usage.kind)} hint={hint}>
            {usage.deletable.length > 0 ? (
              <SteadyButton type="button" className="btn" disabled={busy || estopEngaged} onClick={() => void clean(usage)}>
                {t("清理 {count} 项（{size}）", { count: usage.deletable.length, size: formatBytes(usage.deletable_bytes) })}
              </SteadyButton>
            ) : (
              empty && <span className="note">{empty}</span>
            )}
          </Row>
        );
      })}
      {message && <ActionStatus message={message} failed={failed} />}
    </Section>
  );
}
