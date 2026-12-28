import React from "react";
import { StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

export function UnresolvedIntents({ state }: { state: StudioState }): React.ReactElement | null {
  const { t } = useText();
  if (state.unresolvedIntents.length === 0) return null;
  return (

            <section className="inspector-card" role="alert" aria-label={t("崩溃后待核对的动作")}>
              <div className="split-row">
                <strong>
                  {t("上次意外退出时有 {count} 个动作结果不明。它们不会自动重做，请核对后标记。", {
                    count: state.unresolvedIntents.length
                  })}
                </strong>
              </div>
              <ul className="memory-list" role="list">
                {state.unresolvedIntents.map((item) => {
                  const aid = item.intent.action_id;
                  const canResolve = item.state === "Unknown";
                  return (
                    <li key={aid} className="memory-item">
                      <div className="memory-item-head">
                        <strong>{aid}</strong>
                        <span className="badge warn">{item.state}</span>
                      </div>
                      <span className="note">
                        {t("任务 {task} · 权限 {permission}", {
                          task: item.intent.task_id,
                          permission: item.intent.permission
                        })}
                        {item.note ? ` · ${item.note}` : ""}
                      </span>
                      {canResolve && (
                        <div className="button-row">
                          <button
                            type="button"
                            className="btn"
                            aria-label={t("把 {name} 标记为已完成", { name: aid })}
                            onClick={() =>
                              void studioStore.resolveUnresolvedIntent(aid, "verified", "human_verified")
                            }
                          >
                            {t("已核对，完成了")}
                          </button>
                          <button
                            type="button"
                            className="btn"
                            aria-label={t("把 {name} 标记为失败", { name: aid })}
                            onClick={() =>
                              void studioStore.resolveUnresolvedIntent(aid, "failed", "human_marked_failed")
                            }
                          >
                            {t("没有完成")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-danger"
                            aria-label={t("把 {name} 归档为无法确定", { name: aid })}
                            onClick={() =>
                              void studioStore.resolveUnresolvedIntent(
                                aid,
                                "unresolved",
                                "human_archived_unresolved"
                              )
                            }
                          >
                            {t("无法确定，归档")}
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          
  );
}
