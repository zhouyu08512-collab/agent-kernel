import React, { useCallback, useEffect, useRef, useState } from "react";
import { Icon } from "./icons";
import { PopPanel } from "./PopPanel";
import { ConfirmButton, Row, Section } from "./settingsKit";
import { studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const MODES = {
  ask: {
    title: "请求批准",
    hint: "本机命令需要联网、启动应用或更改项目外文件时询问。",
    icon: "shield"
  },
  remember: {
    title: "帮我批准",
    hint: "按项目、角色和操作范围记住你批准的常规操作。新范围再询问，复杂命令仅批准一次。",
    icon: "sparkle"
  },
  full: {
    title: "完全访问权限",
    hint: "允许读写项目外文件、在本机运行命令和打开应用，不再逐次询问。",
    icon: "octagon"
  }
} as const;

type Mode = keyof typeof MODES;
type Access = { mode: Mode; grants: number };
type Update =
  | { op: "mode"; mode: Exclude<Mode, "full"> }
  | { op: "mode"; mode: "full"; confirmed: true }
  | { op: "clear" };

export function HostAccessSettings(): React.ReactElement {
  const { t } = useText();
  const trigger = useRef<HTMLButtonElement>(null);
  const version = useRef(0);
  const [access, setAccess] = useState<Access | null>(null);
  const [busy, setBusy] = useState(true);
  const [panel, setPanel] = useState<"modes" | "confirm" | null>(null);
  const title = t("应如何批准 AK Studio 操作？");
  const scope = t("仅适用于使用这项设置的 Studio 工具。会话模式和 macOS 系统权限仍然有效。");

  const sync = useCallback(async (change?: Update) => {
    const id = ++version.current;
    setPanel(null);
    setBusy(true);
    try {
      const result = await studioStore.api<Access>("/api/settings/host-access", change
        ? { method: "POST", body: JSON.stringify(change) }
        : { cache: "no-store" });
      if (version.current !== id) return;
      if (typeof result.mode !== "string" || !Object.hasOwn(MODES, result.mode) || !Number.isSafeInteger(result.grants) || result.grants < 0) {
        throw new Error("invalid_access_state");
      }
      setAccess({ mode: result.mode, grants: result.grants });
    } catch {
      if (version.current === id) setAccess(null);
    } finally {
      if (version.current === id) setBusy(false);
    }
  }, []);

  useEffect(() => {
    void sync();
    return () => { version.current++; };
  }, [sync]);

  const choose = (mode: Mode) => {
    if (busy || !access) return;
    if (mode === "full" && access.mode !== "full") {
      setPanel("confirm");
      return;
    }
    setPanel(null);
    trigger.current?.focus();
    if (mode !== "full" && mode !== access.mode) void sync({ op: "mode", mode });
  };

  return (
    <Section id="host-access" note={scope}>
      <Row title={title} hint={access && t(MODES[access.mode].hint)}>
        {access ? (
          <button
            type="button"
            className="btn host-access-trigger"
            ref={trigger}
            aria-haspopup="dialog"
            aria-expanded={panel !== null}
            data-full={access.mode === "full"}
            disabled={busy}
            onClick={() => setPanel(panel ? null : "modes")}
          >
            <Icon name={MODES[access.mode].icon} size={16} />
            {t(MODES[access.mode].title)}
            <Icon name="chevronDown" size={14} />
          </button>
        ) : !busy && (
          <button type="button" className="btn" onClick={() => void sync()}>{t("重新读取授权")}</button>
        )}
        {busy && <span className="note" role="status">{t("处理中")}</span>}
      </Row>
      {!access && !busy && (
        <p className="note note-danger" role="alert">{t("无法确认当前权限，请重新读取。")}</p>
      )}
      {access && (
        <Row
          title={t("已记住 {count} 项授权", { count: access.grants })}
          hint={t("清除后会忘记已批准的范围，当前权限模式保持不变。")}
        >
          <ConfirmButton
            key={access.mode}
            label="清除授权记录"
            confirmLabel={t("确认清除授权")}
            disabled={busy || access.grants === 0}
            onConfirm={() => { if (!busy) void sync({ op: "clear" }); }}
          />
        </Row>
      )}
      {access && panel && (
        <PopPanel triggerRef={trigger} width={380} height={306} label={title} onClose={() => setPanel(null)}>
          {panel === "confirm" ? (
            <div className="host-access-confirm">
              <strong>{t("启用完全访问权限？")}</strong>
              <p>{t(MODES.full.hint)}</p>
              <p className="note">{scope}</p>
              <div className="button-row">
                <button type="button" className="btn" autoFocus onClick={() => {
                  setPanel(null);
                  trigger.current?.focus();
                }}>{t("取消")}</button>
                <button type="button" className="btn btn-danger" disabled={busy}
                  onClick={() => void sync({ op: "mode", mode: "full", confirmed: true })}>
                  {t("确认启用完全访问权限")}
                </button>
              </div>
            </div>
          ) : (
            <div className="host-access-menu">
              <div>{title}</div>
              {(Object.keys(MODES) as Mode[]).map((mode) => (
                <button
                  type="button" key={mode}
                  aria-pressed={access.mode === mode}
                  data-full={mode === "full"}
                  onClick={() => choose(mode)}
                >
                  <Icon name={MODES[mode].icon} size={18} />
                  <span>
                    <strong>{t(MODES[mode].title)}</strong>
                    <span className="note">{t(MODES[mode].hint)}</span>
                  </span>
                  {access.mode === mode && <Icon name="check" size={18} />}
                </button>
              ))}
            </div>
          )}
        </PopPanel>
      )}
    </Section>
  );
}
