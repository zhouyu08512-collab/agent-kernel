import React, { useEffect, useState } from "react";
import { useDiveSession } from "./DiveSession";
import { DesktopPermissionsCard } from "./DesktopPermissionsCard";
import { DesktopTaskCard } from "./DesktopTaskCard";
import { Switch } from "./settingsKit";
import { describeError, StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

export function HyperdivePanel({ active, state }: { active: boolean; state: StudioState }): React.ReactElement {
  const { t } = useText();
  const [frontWindow, setFrontWindow] = useState<string | null>(null);
  const [leaseBusy, setLeaseBusy] = useState(false);
  const [leaseError, setLeaseError] = useState<string | null>(null);
  const running = state.hyperdiveSession.running;
  const session = useDiveSession(state.activeWorkspaceId);
  const bySession = state.hyperdiveSettings.safety_policy === "session_lease";
  const lease = state.hyperdiveSessionLease;
  const leaseActive = Boolean(
    lease?.active && lease.workspace_id === state.activeWorkspaceId && lease.thread_id === session &&
      !state.estopEngaged &&
      (lease.granted_estop_epoch === undefined || lease.granted_estop_epoch === state.estopEpoch)
  );

  useEffect(() => {
    if (!active) return;
    void studioStore.refreshHyperdiveStatus();
    setLeaseError(null);
    if (bySession) void studioStore.refreshHyperdiveSessionLease(session);
  }, [active, state.activeWorkspaceId, bySession, session]);

  const toggleSessionLease = async (next: boolean) => {
    if (leaseBusy || state.estopEngaged) return;
    setLeaseBusy(true);
    setLeaseError(null);
    try {
      await studioStore.setHyperdiveSessionLease(next, session);
    } catch (err) {
      setLeaseError(describeError(err));
    } finally {
      setLeaseBusy(false);
    }
  };

  const readFrontWindow = async () => {
    try {
      const res = await studioStore.api<Record<string, unknown>>("/api/hyperdive/front-window");
      setFrontWindow(JSON.stringify(res, null, 2));
    } catch (err) {
      setFrontWindow(describeError(err));
    }
  };

  return (
    <div className="tabpanel-inner">
      <DesktopTaskCard key={state.activeWorkspaceId} active={active} state={state} />
      {bySession && <div className="inspector-card">
        <h2 className="section-heading">{t("会话桌面授权")}</h2>
        <div className="hd-lease-row">
          <div className="hd-lease-copy">
            <span>{t("允许当前 HyperDive 会话执行常规操作")}</span>
            <p className="note">
              {t("只对当前桌面会话生效。敏感操作仍需确认，停止桌面控制后授权失效。")}
            </p>
          </div>
          <Switch
            label={t("允许当前 HyperDive 会话执行常规操作")}
            checked={leaseActive}
            disabled={leaseBusy || state.estopEngaged || state.hyperdiveHalted || !state.activeWorkspaceId}
            onChange={(on) => void toggleSessionLease(on)}
          />
        </div>
        {leaseError && (
          <p className="note note-danger" role="alert">
            {leaseError}
          </p>
        )}
      </div>}
      {active && <DesktopPermissionsCard />}
      <div className="inspector-card">
        <h2 className="section-heading">{t("HyperDive 后台进程")}</h2>
        <p className="note">
          {running
            ? t("HyperDive 独立后台进程正在运行，退出 Studio 时会自动结束。")
            : t("HyperDive 独立后台进程当前未启动。发起桌面任务时会自动按需启动，也可以在这里手动提前开启。")}
        </p>
        <div className="button-row">
          {running ? (
            <button type="button" className="btn btn-danger" onClick={() => void studioStore.stopHyperdive()}>
              {t("关闭 HyperDive")}
            </button>
          ) : (
            <button
              type="button"
              className="btn"
              onClick={() => void studioStore.startHyperdive()}
              disabled={state.estopEngaged}
            >
              {t("开启 HyperDive")}
            </button>
          )}
          <button type="button" className="btn" disabled={!running} onClick={() => void readFrontWindow()}>
            {t("读取前台窗口")}
          </button>
        </div>
        {running && (
          <details className="desktop-task-more">
            <summary>{t("进程状态")}</summary>
            <pre className="json-pre">{JSON.stringify(state.hyperdiveSession, null, 2)}</pre>
          </details>
        )}
        {frontWindow && <pre className="json-pre">{frontWindow}</pre>}
      </div>
    </div>
  );
}
