import React, { useId, useState } from "react";
import { StudioState, studioStore } from "./store";
import { joinText } from "./say.ts";
import { useText } from "./usePrefs.ts";

export function PartnerPanel({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const [packQuery, setPackQuery] = useState("");
  const [habitKey, setHabitKey] = useState("");
  const [habitVal, setHabitVal] = useState("");
  const [decisionSummaryInput, setDecisionSummaryInput] = useState("");
  const [pivotOldId, setPivotOldId] = useState("");
  const [pivotNewSummary, setPivotNewSummary] = useState("");
  const [approvalIdInput, setApprovalIdInput] = useState("");
  const [approvalScopeInput, setApprovalScopeInput] = useState("");
  const [partnerFeedback, setPartnerFeedback] = useState<string | null>(null);
  const partnerAccordionTitleId = useId();

  const habits = Object.values(state.partnerState.habits);
  const activeDecisions = Object.values(state.partnerState.decisions).filter((d) => d.active);
  const approvals = Object.values(state.partnerState.approvals);

  const nextDecisionId = () => `dec-${Date.now().toString(36)}`;

  return (
    <div className="tabpanel-inner">
      <section className="accordion" aria-labelledby={partnerAccordionTitleId}>
        <h2 id={partnerAccordionTitleId} className="section-heading">
          {t("个人习惯与项目决定")}
        </h2>
        <p className="note">
          {t("这里的个人习惯与已确认决定会自动带入后续对话，帮助搭档和专职角色保持一致。")}
        </p>
        {partnerFeedback && (
          <p className="note" role="status">
            {partnerFeedback}
          </p>
        )}

        <details open>
          <summary>{t("个人习惯与建议偏好")}</summary>
          <div className="accordion-body">
            <label className="checkbox-row" htmlFor="partner-personalization-toggle">
              <input
                id="partner-personalization-toggle"
                type="checkbox"
                checked={state.partnerState.personalization_enabled}
                onChange={(e) =>
                  void studioStore.updatePartnerPreferences({
                    personalization_enabled: e.target.checked
                  })
                }
              />
              <span>{t("启用个人习惯记忆")}</span>
            </label>
            <label className="checkbox-row" htmlFor="partner-mute-toggle">
              <input
                id="partner-mute-toggle"
                type="checkbox"
                checked={state.partnerState.suggestions_muted}
                onChange={(e) =>
                  void studioStore.updatePartnerPreferences({
                    suggestions_muted: e.target.checked
                  })
                }
              />
              <span>{t("静音主动建议（重新开启不重放旧提案）")}</span>
            </label>
            <form
              className="field-group"
              onSubmit={(e) => {
                e.preventDefault();
                if (!habitKey.trim() || !habitVal.trim()) return;
                void studioStore
                  .updatePartnerPreferences({
                    upsert_habit: { key: habitKey.trim(), value: habitVal.trim() }
                  })
                  .then(() => {
                    setHabitKey("");
                    setHabitVal("");
                    setPartnerFeedback(t("已保存个人习惯。"));
                  });
              }}
            >
              <label htmlFor="partner-habit-key">{t("添加/更新习惯")}</label>
              <input
                id="partner-habit-key"
                type="text"
                value={habitKey}
                onChange={(e) => setHabitKey(e.target.value)}
                placeholder={t("键，如 reply_style")}
              />
              <input
                type="text"
                aria-label={t("习惯值")}
                value={habitVal}
                onChange={(e) => setHabitVal(e.target.value)}
                placeholder={t("值，如 concise")}
              />
              <button type="submit" className="btn" disabled={!habitKey.trim() || !habitVal.trim()}>
                {t("保存习惯")}
              </button>
            </form>
            {habits.length === 0 ? (
              <p className="note">{t("还没有保存任何个人习惯。")}</p>
            ) : (
              <ul className="note-list">
                {habits.map((h) => (
                  <li key={h.key}>
                    <span>
                      <strong>{h.key}</strong>: {h.value}
                    </span>{" "}
                    <button
                      type="button"
                      className="btn-mini"
                      onClick={() => void studioStore.updatePartnerPreferences({ delete_habit: h.key })}
                    >
                      {t("删除")}
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {Object.keys(state.partnerState.rejected_proposals).length > 0 && (
              <p className="note">
                {t("已拒绝提案：{ids}", {
                  ids: Object.keys(state.partnerState.rejected_proposals).join(", ")
                })}
              </p>
            )}
          </div>
        </details>

        <details open>
          <summary>{t("已确认的项目决定（{count}）", { count: activeDecisions.length })}</summary>
          <div className="accordion-body">
            <p className="note">
              {t("当前决定版本：r{revision}", { revision: state.partnerState.active_plan_revision })}
            </p>
            {activeDecisions.length === 0 ? (
              <p className="note">{t("还没有记录项目决定。把已经敲定的方向记在这里，避免后续模型跑偏。")}</p>
            ) : (
              <ul className="note-list">
                {activeDecisions.map((d) => (
                  <li key={d.decision_id}>
                    <span>
                      <code>{d.decision_id}</code> (r{d.revision}): {d.summary}
                    </span>{" "}
                    <button
                      type="button"
                      className="btn-mini"
                      onClick={() => setPivotOldId(d.decision_id)}
                    >
                      {t("改向")}
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <form
              className="field-group"
              onSubmit={(e) => {
                e.preventDefault();
                const summary = decisionSummaryInput.trim();
                if (!summary) return;
                const id = nextDecisionId();
                void studioStore.recordPartnerDecision(id, summary).then(() => {
                  setDecisionSummaryInput("");
                  setPartnerFeedback(t("已记录决定 {id}", { id }));
                });
              }}
            >
              <label htmlFor="partner-dec-summary">{t("记录新决定")}</label>
              <input
                id="partner-dec-summary"
                type="text"
                value={decisionSummaryInput}
                onChange={(e) => setDecisionSummaryInput(e.target.value)}
                placeholder={t("例如：优先保证离线可用，前端使用浅色主题")}
              />
              <button type="submit" className="btn" disabled={!decisionSummaryInput.trim()}>
                {t("记录决定")}
              </button>
            </form>

            {activeDecisions.length > 0 && (
              <details className="desktop-task-more">
                <summary>{t("中途改向（级联作废旧审批）")}</summary>
                <form
                  className="field-group"
                  onSubmit={(e) => {
                    e.preventDefault();
                    const oldId = pivotOldId.trim();
                    const newSummary = pivotNewSummary.trim();
                    if (!oldId || !newSummary) return;
                    const newId = nextDecisionId();
                    void studioStore.pivotPartnerDecision(oldId, newId, newSummary).then((inv) => {
                      setPivotOldId("");
                      setPivotNewSummary("");
                      setPartnerFeedback(
                        inv.length
                          ? t("改向完成，已级联作废 {count} 条旧审批（{ids}）", {
                              count: inv.length,
                              ids: inv.join(", ")
                            })
                          : t("改向完成，已级联作废 {count} 条旧审批", { count: 0 })
                      );
                    });
                  }}
                >
                  <label htmlFor="partner-pivot-old">{t("要替换的旧决定 ID")}</label>
                  <input
                    id="partner-pivot-old"
                    type="text"
                    value={pivotOldId}
                    onChange={(e) => setPivotOldId(e.target.value)}
                    placeholder={t("点上方决定旁的「改向」或输入旧决定 ID")}
                  />
                  <input
                    type="text"
                    aria-label={t("新决定摘要")}
                    value={pivotNewSummary}
                    onChange={(e) => setPivotNewSummary(e.target.value)}
                    placeholder={t("输入新的方向摘要")}
                  />
                  <button type="submit" className="btn btn-danger" disabled={!pivotOldId.trim() || !pivotNewSummary.trim()}>
                    {t("执行改向")}
                  </button>
                </form>
              </details>
            )}
          </div>
        </details>

        <details>
          <summary>{t("查找方法包（只推荐，不会自动启用）")}</summary>
          <div className="accordion-body">
            <search>
              <form
                className="field-group"
                onSubmit={(e) => {
                  e.preventDefault();
                  void studioStore.searchMethodPacks(packQuery);
                }}
              >
                <label htmlFor="method-pack-search">{t("按领域或大白话检索方法包")}</label>
                <div className="button-row">
                  <input
                    id="method-pack-search"
                    type="search"
                    value={packQuery}
                    onChange={(e) => setPackQuery(e.target.value)}
                    placeholder={t("如：字幕显示不全 / 落地页 / 老是报错")}
                  />
                  <button type="submit" className="btn">
                    {t("检索")}
                  </button>
                </div>
              </form>
            </search>
            {state.methodPacks.map((pack) => {
              const rejected = Boolean(state.partnerState.rejected_proposals[pack.id]);
              return (
                <article key={pack.id} className="method-pack-card">
                  <header>
                    <strong>{pack.id}</strong>
                    <span className="badge">
                      {pack.domain} · {pack.license}
                    </span>
                  </header>
                  <p className="note">
                    {t("来源：{name}（{date}）", {
                      name: pack.provenance.source_name,
                      date: pack.provenance.verified_at
                    })}
                  </p>
                  <p className="note note-strong">
                    {t("步骤：{steps}", { steps: pack.workflow_steps.join(" → ") })}
                  </p>
                  <p className="note">
                    {t("防坑：{pitfalls}", { pitfalls: joinText(pack.pitfalls_counterexamples, "；") })}
                  </p>
                  <footer>
                    {rejected ? (
                      <span className="badge warn">{t("已拒绝（不再推荐）")}</span>
                    ) : (
                      <button
                        type="button"
                        className="btn-mini"
                        onClick={() => {
                          void studioStore
                            .rejectPartnerProposal(pack.id, "user_muted_from_panel")
                            .then(() => setPartnerFeedback(t("已永久静音建议 {id}", { id: pack.id })));
                        }}
                      >
                        {t("不再推荐")}
                      </button>
                    )}
                  </footer>
                </article>
              );
            })}
          </div>
        </details>

        <details>
          <summary>{t("单次审批记录（{count}）", { count: approvals.length })}</summary>
          <div className="accordion-body">
            {approvals.length === 0 ? (
              <p className="note">{t("当前没有单次审批记录。")}</p>
            ) : (
              <ul className="note-list">
                {approvals.map((a) => (
                  <li key={a.approval_id}>
                    <code>{a.approval_id}</code> ({a.scope}, r{a.bound_decision_revision}):{" "}
                    <strong>{a.status}</strong>
                  </li>
                ))}
              </ul>
            )}
            <div className="field-group">
              <label htmlFor="partner-approval-id">{t("单次审批（禁止外溢）")}</label>
              <input
                id="partner-approval-id"
                type="text"
                value={approvalIdInput}
                onChange={(e) => setApprovalIdInput(e.target.value)}
                placeholder={t("审批编号")}
              />
              <input
                type="text"
                aria-label={t("审批作用域")}
                value={approvalScopeInput}
                onChange={(e) => setApprovalScopeInput(e.target.value)}
                placeholder={t("审批作用域")}
              />
              <div className="button-row">
                <button
                  type="button"
                  className="btn"
                  disabled={!approvalIdInput.trim() || !approvalScopeInput.trim()}
                  onClick={() => {
                    const aid = approvalIdInput.trim();
                    const scope = approvalScopeInput.trim();
                    void studioStore
                      .grantPartnerApproval(aid, scope)
                      .then(() => setPartnerFeedback(t("已授出单次审批 {id}", { id: aid })))
                      .catch((err) => setPartnerFeedback(String(err)));
                  }}
                >
                  {t("授予单次审批")}
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={!approvalIdInput.trim() || !approvalScopeInput.trim()}
                  onClick={() => {
                    const aid = approvalIdInput.trim();
                    const scope = approvalScopeInput.trim();
                    void studioStore
                      .consumePartnerApproval(aid, scope)
                      .then(() => setPartnerFeedback(t("已消费审批 {id}", { id: aid })))
                      .catch((err) => setPartnerFeedback(String(err)));
                  }}
                >
                  {t("校验并消费")}
                </button>
              </div>
            </div>
          </div>
        </details>
        <p className="note">{t("技能和方法包的导入、审批在“项目中心 · 技能”里。")}</p>
      </section>
    </div>
  );
}
