import React, { useEffect, useRef, useState } from "react";
import type { Message } from "./i18n.ts";
import { localTime } from "./say.ts";
import { ActionStatus, type MenuItem, useAction } from "./settingsKit";
import { type AccountLoginCheck, type AccountLoginView, type AccountSlotView, describeError, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const RESULT: Record<string, Message> = {
  succeeded: "登录成功。",
  timed_out: "超过 10 分钟没有完成，登录程序已结束。需要时重新登录。",
  cancelled_by_user: "已取消登录。",
  estop_engaged: "登录程序已结束，请重新登录。",
  login_command_failed: "登录程序报告失败，账号没有登录。可以重试，或用命令在终端里登录查看原因。",
  not_signed_in_after_login: "登录程序已结束，但官方命令仍显示未登录。请重新登录。",
  could_not_start: "登录程序没有启动成功。请确认命令行工具能正常运行。",
  keychain_unavailable: "这个账号的独立钥匙串打不开，没有启动登录程序。",
  login_command_lost: "登录程序意外中断。请重新登录。"
};

function resultText(login: AccountLoginView): Message | null {
  return RESULT[login.reason ?? login.phase] ?? RESULT[login.phase] ?? null;
}

function CopyButton({ text, label }: { text: string; label: Message }): React.ReactElement {
  const { t } = useText();
  const [copied, setCopied] = useState("");
  return (
    <button
      type="button"
      className="btn-mini"
      onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(text))}
    >
      {copied === text ? t("已复制") : t(label)}
    </button>
  );
}

function WaitingForUser({ login, onOpen, busy }: { login: AccountLoginView; onOpen: () => void; busy: boolean }): React.ReactElement {
  const { t } = useText();
  const byCode = login.mode === "device_code";
  return (
    <div className="set-login">
      <p className="note">
        {login.phase === "checking"
          ? t("登录程序已完成，正在向官方命令确认。")
          : byCode
            ? t("打开登录页面，输入下面的设备码。只在你自己发起登录时使用它，不要发给别人。")
            : t("登录程序会自动打开浏览器。没有打开时，点「打开登录页面」。")}
      </p>
      {byCode && login.device_code && (
        <div className="set-login-line">
          <code className="set-login-code" tabIndex={0} aria-label={t("设备码")}>
            {login.device_code}
          </code>
          <CopyButton text={login.device_code} label="复制设备码" />
        </div>
      )}
      {login.url && (
        <div className="set-command">
          <code tabIndex={0} aria-label={t("登录网址")}>
            {login.url}
          </code>
          <button type="button" className="btn-mini" aria-disabled={busy} onClick={onOpen}>
            {t("打开登录页面")}
          </button>
        </div>
      )}
      <p className="note note-small">
        {t("请在 {time} 前完成，超时会自动结束。", { time: localTime(login.deadline_ms, { timeStyle: "short" }) })}
      </p>
    </div>
  );
}

export interface AccountLoginParts {
  live: boolean;
  signedIn: boolean | null;
  accountEmail: string | null;
  authMethod: string | null;
  status: string;
  button: React.ReactNode;
  items: MenuItem[];
  detail: React.ReactNode;
}

export function useAccountLogin(
  account: AccountSlotView,
  login: AccountLoginView | undefined,
  check: AccountLoginCheck | undefined
): AccountLoginParts {
  const { t, known } = useText();
  const { busy, message, failed, run } = useAction();
  // RATIONALE: a disabled button drops the keyboard focus, so these stay focusable and ignore clicks while a request runs.
  const act = (action: () => Promise<string | void>) => {
    if (!busy) void run(async () => (await action()) ?? "");
  };
  const [command, setCommand] = useState("");
  const toggle = useRef<HTMLButtonElement>(null);
  const wantsFocus = useRef(false);
  const live = login !== undefined && login.ended_at_ms === null;
  const canLaunch = account.login_modes.includes("browser");
  const signedIn = check?.signed_in ?? null;
  const slot = account.slot_id;

  useEffect(() => {
    if (!live || !wantsFocus.current) return;
    wantsFocus.current = false;
    toggle.current?.focus();
  }, [live]);

  const start = (mode: string) => {
    wantsFocus.current = true;
    act(async () => {
      setCommand("");
      await studioStore.startAccountLogin(slot, mode);
    });
  };

  const checkedAt = check && localTime(check.checked_at_ms, { timeStyle: "short" });
  const status = live
    ? login.phase === "checking"
      ? t("正在确认登录结果")
      : t("等待你完成登录")
    : !canLaunch
      ? t("Gemini 只能在它自己的终端界面里登录，这里不能直接登录，也查不到登录状态。")
      : !check || !checkedAt
        ? t("登录状态还没有检查")
        : check.signed_in === null
          ? t("{time} 检查：无法确认。{reason}", { time: checkedAt, reason: known(describeError(check.reason ?? "")) })
          : check.signed_in
            ? t("{time} 检查：已登录", { time: checkedAt })
            : t("{time} 检查：未登录", { time: checkedAt });
  const result = login && !live ? resultText(login) : null;

  const items: MenuItem[] = [];
  if (!live && account.login_modes.includes("device_code")) {
    items.push({ label: t("用设备码登录"), disabled: busy, onSelect: () => start("device_code") });
  }
  if (!live && account.can_check_login) {
    items.push({
      label: t("检查登录状态"),
      disabled: busy,
      onSelect: () => act(() => studioStore.checkAccountLogin(slot))
    });
  }
  if (!live) {
    items.push({
      label: t("获取登录命令"),
      disabled: busy,
      onSelect: () =>
        act(async () => {
          setCommand(await studioStore.planAccountLogin(slot, "terminal"));
          return account.vendor === "gemini"
            ? t("在终端运行下面的命令，在它的界面里选择登录方式，完成后回来点「刷新模型」。")
            : t("在终端运行下面的命令登录。");
        })
    });
  }

  return {
    live,
    signedIn,
    accountEmail: check?.account_email ?? login?.account_email ?? null,
    authMethod: check?.auth_method ?? login?.auth_method ?? null,
    status: [result && t(result), (check || !result) && status].filter(Boolean).join(" "),
    button: canLaunch && (
      <button
        ref={toggle}
        type="button"
        className="btn-mini"
        aria-disabled={busy}
        onClick={() => (live ? act(() => studioStore.cancelAccountLogin(slot)) : start("browser"))}
      >
        {live ? t("取消登录") : t("登录账号")}
      </button>
    ),
    items,
    detail: (
      <>
        {message && <ActionStatus message={message} failed={failed} />}
        {live && (
          <WaitingForUser login={login} busy={busy} onOpen={() => act(() => studioStore.openAccountLogin(slot))} />
        )}
        {command && !live && (
          <div className="set-command">
            <code tabIndex={0} aria-label={t("登录命令")}>
              {command}
            </code>
            <CopyButton text={command} label="复制" />
          </div>
        )}
      </>
    )
  };
}
