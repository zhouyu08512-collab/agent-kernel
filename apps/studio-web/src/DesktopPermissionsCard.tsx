import React, { useCallback, useEffect, useId, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { fill } from "./panelText.tsx";
import { describeError, studioStore } from "./store";
import "./desktopPermissions.css";
import { localTime, say } from "./say.ts";
import { useText } from "./usePrefs.ts";

type Tri = "yes" | "no" | "unknown";
type Functional = "yes" | "no" | "unverified" | "not_verifiable";
type ItemId = "accessibility" | "post_event" | "input_monitoring" | "screen_capture";

interface Item {
  id: ItemId;
  authorized: Tri;
  functional: Functional;
  functional_detail: string | null;
  functional_checked_at_ms: number | null;
  active: Tri;
  active_detail: string;
}

interface Snapshot {
  platform: string;
  checked_at_ms: number;
  doctor_error: string | null;
  daemon_running: boolean;
  responsible_app: { name: string; path: string; launched_from_terminal: boolean; bundle_found: boolean };
  items: Item[];
}

const NAME: Record<ItemId, Message> = {
  accessibility: "辅助功能",
  post_event: "事件发送",
  input_monitoring: "输入监控",
  screen_capture: "录屏",
};

const USE: Record<ItemId, Message> = {
  accessibility: "读取窗口和控件",
  post_event: "代你点击和打字",
  input_monitoring: "你操作键鼠时暂停，停手后继续",
  screen_capture: "看窗口里的画面",
};

const PANE: Record<ItemId, Message> = {
  accessibility: "辅助功能",
  post_event: "辅助功能",
  input_monitoring: "输入监控",
  screen_capture: "录屏与系统录音",
};

const AUTH_TEXT: Record<Tri, Message> = { yes: "已授权", no: "未授权", unknown: "未知" };
const FUNC_TEXT: Record<Functional, Message> = {
  yes: "试过能用",
  no: "试过不能用",
  unverified: "未验证",
  not_verifiable: "无法只读验证",
};
const ACTIVE_TEXT: Record<Tri, Message> = { yes: "正在使用", no: "未在使用", unknown: "未知" };

const DETAIL: Record<string, Message> = {
  post_event_not_read_only: "发送事件只有真的发一次才知道能不能用，这里不会替你发。",
  daemon_not_running: "HyperDive 没在运行。",
  desktop_task_driving: "桌面任务正在进行。",
  daemon_field_missing: "运行中的 HyperDive 还不报告这一项。",
};

const WITH_SECONDS = { hour: "2-digit", minute: "2-digit", second: "2-digit" } as const;

function tone(v: Tri | Functional): "ok" | "bad" | "muted" {
  if (v === "yes") return "ok";
  if (v === "no") return "bad";
  return "muted";
}

// RATIONALE: refocus can fire in bursts (window focus + visibilitychange); one recheck per short window keeps the doctor process from being spawned repeatedly.
const RECHECK_DEBOUNCE_MS = 800;

export function DesktopPermissionsCard(): React.ReactElement {
  const { t } = useText();
  const titleId = useId();
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const inflight = useRef(false);
  const last = useRef(0);
  const prev = useRef<Snapshot | null>(null);

  // Security invariant: loading only reads status; nothing here requests a permission, so no system prompt can appear at startup or on refocus.
  const load = useCallback(async (reason: "mount" | "focus" | "manual") => {
    if (inflight.current) return;
    if (reason === "focus" && Date.now() - last.current < RECHECK_DEBOUNCE_MS) return;
    inflight.current = true;
    last.current = Date.now();
    try {
      const next = await studioStore.api<Snapshot>("/api/desktop/permissions");
      const before = prev.current;
      if (reason === "focus" && before) {
        const changed = next.items.filter((i) => before.items.find((b) => b.id === i.id)?.authorized !== i.authorized);
        if (changed.length > 0) {
          const changes = changed.map((i) => say("{name}{state}", { name: say(NAME[i.id]), state: say(AUTH_TEXT[i.authorized]) }));
          studioStore.announcePolite(say("桌面权限有变化：{changes}", { changes: changes.join(say("，")) }));
        }
      }
      prev.current = next;
      setSnap(next);
      setError(null);
    } catch (err) {
      setError(describeError(err));
    } finally {
      inflight.current = false;
    }
  }, []);

  useEffect(() => {
    void load("mount");
    const onFocus = () => void load("focus");
    const onVisible = () => {
      if (document.visibilityState === "visible") void load("focus");
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [load]);

  const probe = async () => {
    setProbing(true);
    setNote(null);
    try {
      const next = await studioStore.api<Snapshot>("/api/desktop/permissions/probe", { method: "POST" });
      prev.current = next;
      setSnap(next);
      setError(null);
      studioStore.announcePolite(t("桌面权限检测完成"));
    } catch (err) {
      setNote(describeError(err));
    } finally {
      setProbing(false);
    }
  };

  const openSettings = async (id: ItemId) => {
    setNote(null);
    try {
      await studioStore.api("/api/desktop/permissions/open-settings", { method: "POST", body: JSON.stringify({ item: id }) });
      setNote(t("已打开系统设置的“{pane}”。改完回到这里会自动复检。", { pane: t(PANE[id]) }));
    } catch (err) {
      setNote(describeError(err));
    }
  };

  const app = snap?.responsible_app;
  return (
    <section className="dp" aria-labelledby={titleId}>
      <div className="dp-head">
        <h2 id={titleId} className="dp-title">
          {t("桌面权限")}
        </h2>
        <button type="button" className="btn" onClick={() => void probe()} disabled={probing}>
          <Icon name="check" size={14} />
          <span>{probing ? t("正在检测") : t("检测")}</span>
        </button>
        <button type="button" className="btn dp-icon-btn" aria-label={t("重新读取授权")} title={t("重新读取授权")} onClick={() => void load("manual")}>
          <Icon name="refresh" size={14} />
        </button>
      </div>
      <p className="dp-hint">
        {t("每项分三种状态：系统授权、实测可用、正在使用。授权了不等于能用，没检测过就写“未验证”。“检测”只做只读探测，不会替你点击或打字；这里也不会主动弹出系统权限窗口。")}
      </p>
      {app && (
        <p className="dp-app">
          {fill(
            app.launched_from_terminal
              ? t("Studio 是从终端启动的，macOS 把这些权限记在「{app}」名下，要在系统设置里给 {name} 授权。以后改用桌面版启动，需要重新授权给桌面版。")
              : app.bundle_found
                ? t("macOS 把这些权限记在「{app}」名下，请在系统设置里给它授权。")
                : t("没找到启动 Studio 的 App（不是从终端或桌面版启动的），macOS 可能把权限直接记在「{app}」名下；如果系统设置里找不到它，请改用终端或桌面版启动。"),
            { app: <strong>{app.name}</strong>, name: app.name }
          )}
          <span className="dp-path">{t("{path}（按当前进程链推断）", { path: app.path })}</span>
        </p>
      )}
      {snap?.doctor_error && <p className="dp-warn">{describeError(snap.doctor_error)}</p>}
      {error && (
        <p role="alert" className="dp-error">
          {error}
        </p>
      )}
      {snap && (
        <ul role="list" className="dp-list">
          {snap.items.map((i) => (
            <li key={i.id} className="dp-item">
              <div className="dp-item-head">
                <strong>{t(NAME[i.id])}</strong>
                <span className="dp-hint">{t(USE[i.id])}</span>
              </div>
              <dl className="dp-states">
                <div>
                  <dt>{t("系统授权")}</dt>
                  <dd data-tone={tone(i.authorized)}>{t(AUTH_TEXT[i.authorized])}</dd>
                </div>
                <div>
                  <dt>{t("实测可用")}</dt>
                  <dd data-tone={tone(i.functional)}>
                    {t(FUNC_TEXT[i.functional])}
                    {i.functional_checked_at_ms !== null && <span className="dp-sub">{t("{time} 检测", { time: localTime(i.functional_checked_at_ms, WITH_SECONDS) })}</span>}
                  </dd>
                </div>
                <div>
                  <dt>{t("正在使用")}</dt>
                  <dd data-tone={i.active === "yes" ? "live" : "muted"}>{t(ACTIVE_TEXT[i.active])}</dd>
                </div>
              </dl>
              {(i.functional_detail && DETAIL[i.functional_detail]) || DETAIL[i.active_detail] ? (
                <p className="dp-hint">{[DETAIL[i.functional_detail ?? ""], DETAIL[i.active_detail]].filter(Boolean).map((d) => t(d)).join(" ")}</p>
              ) : null}
              <button type="button" className="btn dp-open" onClick={() => void openSettings(i.id)}>
                <span>{t("打开系统设置 · {pane}", { pane: t(PANE[i.id]) })}</span>
                <Icon name="chevronRight" size={14} />
              </button>
            </li>
          ))}
        </ul>
      )}
      {snap && <p className="dp-hint">{t("授权状态 {time} 读取；切回这个窗口时会自动复检。", { time: localTime(snap.checked_at_ms, WITH_SECONDS) })}</p>}
      {note && <p className="dp-note">{note}</p>}
    </section>
  );
}
