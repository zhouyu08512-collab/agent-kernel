import React, { useEffect, useId, useRef, useState } from "react";
import {
  CUSTOM_API_PRESETS,
  type CustomApiPreset,
  extractHostFromApiUrl,
  isLocalLoopbackHost,
  nextUniqueSlotId,
  SLOT_ID_PATTERN
} from "./accountHelpers.ts";
import { useAccountLogin } from "./AccountLogin";
import { CustomSelect } from "./CustomSelect";
import { Icon } from "./icons";
import type { Message } from "./i18n.ts";
import { effectiveModelsForAccount } from "./modelDefaults.ts";
import { QuotaMeter } from "./QuotaBar";
import { VendorMark } from "./settingsIcons";
import type { SectionId } from "./settingsIndex.ts";
import { ActionStatus, Choice, type MenuItem, MoreMenu, Row, Section, useAction } from "./settingsKit";
import {
  type AccountSlotView,
  describeError,
  type DiscoveredLocalAccount,
  type QuotaAccountNode,
  type QuotaPoolBucketView,
  type StudioState,
  studioStore
} from "./store";
import { joinText, localTime } from "./say.ts";
import { useText } from "./usePrefs.ts";

const VENDORS = [
  { value: "codex", label: "Codex" },
  { value: "antigravity", label: "Antigravity" },
  { value: "claude", label: "Claude" },
  { value: "gemini", label: "Gemini" }
];

const DIALECT_OPTIONS: ReadonlyArray<{ value: CustomApiPreset["dialect"]; label: Message }> = [
  { value: "openai_compat", label: "OpenAI 兼容" },
  { value: "anthropic", label: "Anthropic Messages" },
  { value: "gemini_api", label: "Gemini API" }
];

const vendorName = (vendor: string) => VENDORS.find((v) => v.value === vendor)?.label ?? vendor;

// RATIONALE: the tightest weekly window decides; when only the short window is known, that one is named instead.
function headline(node: QuotaAccountNode | undefined): { pool: QuotaPoolBucketView; percent: number; weekly: boolean } | null {
  const seen = (node?.pools ?? []).flatMap((pool) =>
    pool.remaining_percent === null ? [] : [{ pool, percent: pool.remaining_percent, weekly: isWeekly(pool) }]
  );
  const weekly = seen.filter((entry) => entry.weekly);
  const from = weekly.length > 0 ? weekly : seen;
  return from.length > 0 ? from.reduce((low, entry) => (entry.percent < low.percent ? entry : low)) : null;
}

function VendorBadge({ vendor }: { vendor: string }): React.ReactElement {
  return (
    <span className="set-round" aria-hidden="true">
      <VendorMark vendor={vendor} />
    </span>
  );
}

function FormRow({
  label,
  hint,
  error,
  children
}: {
  label: string;
  hint?: string;
  error?: string;
  children: (id: string, describedBy: string | undefined) => React.ReactNode;
}): React.ReactElement {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const errId = error ? `${id}-err` : undefined;
  const describedBy = [hintId, errId].filter(Boolean).join(" ") || undefined;
  return (
    <div className="set-form-row">
      <div className="set-form-meta">
        <label htmlFor={id} className="set-form-label">
          {label}
        </label>
        {hint && (
          <span id={hintId} className="note note-small">
            {hint}
          </span>
        )}
      </div>
      <div className="set-form-control">
        {children(id, describedBy)}
        {error && (
          <span id={errId} className="set-field-error">
            {error}
          </span>
        )}
      </div>
    </div>
  );
}

function AccountDetailsDrawer({
  account,
  onClose
}: {
  account: AccountSlotView;
  onClose: () => void;
}): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [cliCmd, setCliCmd] = useState("");
  const [copied, setCopied] = useState(false);
  const isCustom = account.vendor === "custom_api";

  const credentialSummary = isCustom
    ? account.has_api_key
      ? t("API 密钥文件（{mode}）", { mode: account.key_file_mode ?? "0600" })
      : t("未设置密钥")
    : account.use_default_host_home
      ? t("本机工具管理")
      : account.vendor === "codex" && account.codex_config_file_store_verified
        ? t("文件存储（0600）")
        : account.isolated_keychain_ready
          ? t("独立钥匙串就绪")
          : t("独立隔离目录");

  const loadCommand = () => {
    if (busy) return;
    void run(async () => {
      const cmd = await studioStore.planAccountLogin(account.slot_id, "terminal");
      setCliCmd(cmd);
      setCopied(false);
      return "";
    });
  };

  return (
    <div className="set-detail-panel">
      <div className="set-detail-head">
        <span className="set-detail-title">{t("技术详情 · {name}", { name: account.label })}</span>
        <button type="button" className="btn-mini" onClick={onClose}>
          {t("收起技术详情")}
        </button>
      </div>
      <dl className="set-detail-list">
        <div className="set-detail-row">
          <dt>{t("账号 ID")}</dt>
          <dd>
            <code>{account.slot_id}</code>
          </dd>
        </div>
        <div className="set-detail-row">
          <dt>{t("连接方式")}</dt>
          <dd>{account.use_default_host_home ? t("复用本机登录") : t("独立隔离目录")}</dd>
        </div>
        <div className="set-detail-row">
          <dt>{isCustom ? t("接口地址（HTTPS）") : t("隔离目录")}</dt>
          <dd>
            {isCustom ? (
              <code>{account.custom_api?.endpoint_url ?? account.profile_dir}</code>
            ) : account.use_default_host_home ? (
              <span>{t("本机默认位置（不覆盖目录）")}</span>
            ) : (
              <code>{account.profile_dir}</code>
            )}
          </dd>
        </div>
        <div className="set-detail-row">
          <dt>{t("环境变量")}</dt>
          <dd>
            {account.isolation_env_keys.length > 0 ? (
              <code>{account.isolation_env_keys.join(", ")}</code>
            ) : (
              <span>{t("本机默认环境")}</span>
            )}
          </dd>
        </div>
        <div className="set-detail-row">
          <dt>{t("凭据存储")}</dt>
          <dd>{credentialSummary}</dd>
        </div>
      </dl>
      {!isCustom && (
        <div className="set-detail-foot">
          {!cliCmd ? (
            <button type="button" className="btn-mini" aria-disabled={busy} onClick={loadCommand}>
              {t("获取并复制命令")}
            </button>
          ) : (
            <div className="set-command">
              <code tabIndex={0} aria-label={t("登录命令")}>
                {cliCmd}
              </code>
              <button
                type="button"
                className="btn-mini"
                onClick={() => void navigator.clipboard.writeText(cliCmd).then(() => setCopied(true))}
              >
                {copied ? t("已复制") : t("复制")}
              </button>
            </div>
          )}
          {message && <ActionStatus message={message} failed={failed} />}
        </div>
      )}
    </div>
  );
}

function EditAccountPanel({
  account,
  onDone
}: {
  account: AccountSlotView;
  onDone: () => void;
}): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const isCustom = account.vendor === "custom_api";
  const initialDialect: CustomApiPreset["dialect"] =
    account.custom_api?.dialect === "anthropic" || account.custom_api?.dialect === "gemini_api"
      ? account.custom_api.dialect
      : "openai_compat";
  const [label, setLabel] = useState(account.label);
  const [dialect, setDialect] = useState<CustomApiPreset["dialect"]>(initialDialect);
  const [endpointUrl, setEndpointUrl] = useState(
    account.custom_api?.endpoint_url ?? CUSTOM_API_PRESETS[initialDialect].endpoint_url
  );
  const [targetHost, setTargetHost] = useState(
    account.custom_api?.target_host ?? CUSTOM_API_PRESETS[initialDialect].target_host
  );
  const [hostManual, setHostManual] = useState(false);
  const [modelId, setModelId] = useState(account.custom_api?.model_id ?? "");
  const [apiKey, setApiKey] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});

  const endpointRef = useRef<HTMLInputElement>(null);
  const hostRef = useRef<HTMLInputElement>(null);
  const modelRef = useRef<HTMLInputElement>(null);
  const keyRef = useRef<HTMLInputElement>(null);
  const savedHost = account.custom_api?.target_host.trim().toLowerCase() ?? "";
  const needsNewKey = isCustom && account.has_api_key && targetHost.trim().toLowerCase() !== savedHost;

  const onEndpointChange = (nextUrl: string) => {
    setEndpointUrl(nextUrl);
    setErrors((prev) => ({ ...prev, endpoint_url: "" }));
    if (!hostManual) {
      const derived = extractHostFromApiUrl(nextUrl);
      if (derived) setTargetHost(derived);
    }
  };

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    if (isCustom) {
      const nextErr: Record<string, string> = {};
      if (!extractHostFromApiUrl(endpointUrl)) nextErr.endpoint_url = t("请填写有效的 HTTPS 或本机 HTTP 接口地址。");
      if (!targetHost.trim()) nextErr.target_host = t("请填写允许访问的主机名。");
      if (needsNewKey && !isLocalLoopbackHost(targetHost) && !apiKey.trim()) {
        nextErr.api_key = t("换了主机，请填写新主机的密钥。");
      }
      if (Object.keys(nextErr).length > 0) {
        setErrors(nextErr);
        if (nextErr.endpoint_url) endpointRef.current?.focus();
        else if (nextErr.target_host) hostRef.current?.focus();
        else keyRef.current?.focus();
        return;
      }
    }
    void run(async () => {
      const updated = await studioStore.updateAccount(account.slot_id, {
        label: label.trim() || account.slot_id,
        ...(isCustom && {
          dialect,
          endpoint_url: endpointUrl.trim(),
          target_host: targetHost.trim(),
          model_id: modelId.trim(),
          ...(apiKey.trim() ? { api_key: apiKey.trim() } : {})
        })
      });
      if (isCustom && (updated.has_api_key || isLocalLoopbackHost(updated.custom_api?.target_host))) {
        void studioStore.autoFetchAccountModels(updated.slot_id);
      }
      onDone();
      return t("已更新 {name}。", { name: label.trim() || account.slot_id });
    });
  };

  return (
    <form className="set-edit-panel" noValidate autoComplete="off" onSubmit={submit}>
      <div className="set-detail-head">
        <span className="set-detail-title">{t("编辑账号 · {name}", { name: account.slot_id })}</span>
        <button type="button" className="btn-mini" onClick={onDone}>
          {t("取消")}
        </button>
      </div>
      <div className="set-form-rows">
        <FormRow label={t("显示名称")} hint={t("留空则使用账号 ID。")}>
          {(id, describedBy) => (
            <input
              id={id}
              type="text"
              className="set-input"
              aria-describedby={describedBy}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
            />
          )}
        </FormRow>
        {isCustom && (
          <>
            <FormRow label={t("接口协议")} hint={t("选择此自定义 API 端点使用的请求协议。")}>
              {(id) => (
                <CustomSelect
                  id={id}
                  value={dialect}
                  onChange={(next) => {
                    const d = next as CustomApiPreset["dialect"];
                    setDialect(d);
                  }}
                  options={DIALECT_OPTIONS.map((opt) => ({ value: opt.value, label: t(opt.label) }))}
                />
              )}
            </FormRow>
            <FormRow
              label={t("接口地址（HTTPS 或本机 HTTP）")}
              hint={t("填写远程 HTTPS 地址，或本机模型 HTTP 地址（如 http://127.0.0.1:11434/v1/chat/completions），主机名会自动同步。")}
              error={errors.endpoint_url}
            >
              {(id, describedBy) => (
                <input
                  ref={endpointRef}
                  id={id}
                  type="url"
                  className="set-input"
                  required
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  aria-invalid={errors.endpoint_url ? "true" : "false"}
                  value={endpointUrl}
                  onChange={(e) => onEndpointChange(e.target.value)}
                />
              )}
            </FormRow>
            <FormRow label={t("允许访问的主机")} hint={t("必须和接口地址里的主机一致。")} error={errors.target_host}>
              {(id, describedBy) => (
                <input
                  ref={hostRef}
                  id={id}
                  type="text"
                  className="set-input"
                  required
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  aria-invalid={errors.target_host ? "true" : "false"}
                  value={targetHost}
                  onChange={(e) => {
                    setHostManual(true);
                    setTargetHost(e.target.value);
                    setErrors((prev) => ({ ...prev, target_host: "" }));
                  }}
                />
              )}
            </FormRow>
            <FormRow
              label={t("模型 ID")}
              hint={t("留空则保存后自动获取 API 模型；也可手动填写模型 ID。")}
            >
              {(id, describedBy) => (
                <input
                  ref={modelRef}
                  id={id}
                  type="text"
                  className="set-input"
                  placeholder={CUSTOM_API_PRESETS[dialect].model_id}
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  value={modelId}
                  onChange={(e) => setModelId(e.target.value)}
                />
              )}
            </FormRow>
            <FormRow
              label={t("API 密钥")}
              hint={needsNewKey ? t("现有密钥不会发给新主机。") : t("留空则保留现有密钥。")}
              error={errors.api_key}
            >
              {(id, describedBy) => (
                <div className="set-secret-wrap">
                  <input
                    ref={keyRef}
                    aria-invalid={errors.api_key ? "true" : "false"}
                    id={id}
                    type={showKey ? "text" : "password"}
                    className="set-input"
                    autoComplete="new-password"
                    autoCorrect="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    aria-describedby={describedBy}
                    value={apiKey}
                    onChange={(e) => {
                      setApiKey(e.target.value);
                      setErrors((prev) => ({ ...prev, api_key: "" }));
                    }}
                  />
                  <button
                    type="button"
                    className="btn-mini"
                    aria-pressed={showKey}
                    onClick={() => setShowKey((v) => !v)}
                  >
                    {showKey ? t("隐藏密钥") : t("显示密钥")}
                  </button>
                </div>
              )}
            </FormRow>
          </>
        )}
      </div>
      <div className="set-form-actions">
        <button type="button" className="btn" onClick={onDone}>
          {t("取消")}
        </button>
        <button type="submit" className="btn btn-primary" disabled={busy}>
          {t("保存修改")}
        </button>
      </div>
      {message && <ActionStatus message={message} failed={failed} />}
    </form>
  );
}

function AccountItem({ account, state }: { account: AccountSlotView; state: StudioState }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [editing, setEditing] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const login = useAccountLogin(
    account,
    state.accountLogins[account.slot_id],
    state.accountLoginChecks[account.slot_id]
  );
  const isCustom = account.vendor === "custom_api";
  const availableModelsCount = effectiveModelsForAccount(account.provider_key, account.discovered_models).length;
  const quota = headline(
    state.quotaHierarchy?.vendors.flatMap((v) => v.accounts).find((node) => node.slot_id === account.slot_id)
  );
  const items: MenuItem[] = [
    ...(isCustom ? [] : login.items),
    {
      label: t("刷新模型"),
      disabled: busy,
      onSelect: () =>
        void run(async () =>
          t("发现 {count} 个模型。", { count: await studioStore.refreshAccountModels(account.slot_id) })
        )
    },
    {
      label: t("编辑账号"),
      disabled: busy,
      onSelect: () => {
        setShowDetails(false);
        setEditing((prev) => !prev);
      }
    },
    {
      label: showDetails ? t("收起技术详情") : t("查看技术详情"),
      disabled: busy,
      onSelect: () => {
        setEditing(false);
        setShowDetails((prev) => !prev);
      }
    },
    {
      label: t("删除"),
      confirm: t("删除账号和它的登录资料"),
      disabled: busy,
      onSelect: () =>
        void run(async () => {
          await studioStore.deleteAccount(account.slot_id);
          return "";
        })
    }
  ];
  const subtitleIdentity = isCustom
    ? account.custom_api?.target_host ?? account.slot_id
    : login.accountEmail ?? account.slot_id;
  return (
    <li className="set-item">
      <Row
        lead={<VendorBadge vendor={account.vendor} />}
        title={
          <>
            {account.label}
            {!isCustom && (
              <span className="set-badge">
                {account.use_default_host_home ? t("本机默认") : t("独立隔离")}
              </span>
            )}
            {!isCustom && login.authMethod && <span className="set-badge">{login.authMethod}</span>}
            {isCustom ? (
              isLocalLoopbackHost(account.custom_api?.target_host) ? (
                <span className="set-badge">{t("本机模型 API")}</span>
              ) : account.has_api_key ? (
                <span className="set-badge">API Key</span>
              ) : (
                <span className="set-badge" data-tone="warn">
                  {t("缺少 API Key")}
                </span>
              )
            ) : (
              login.signedIn !== null && (
                <span className="set-badge" data-tone={login.signedIn ? "ok" : "warn"}>
                  {login.signedIn ? t("已登录") : t("未登录")}
                </span>
              )
            )}
          </>
        }
        hint={
          <>
            <span className="set-line">
              {`${isCustom ? t("自定义 API") : vendorName(account.vendor)} · ${subtitleIdentity} · `}
              {t("已发现 {count} 个模型", { count: availableModelsCount })}
            </span>
            {!isCustom && (
              <span className="set-line" role="status">
                {login.status}
              </span>
            )}
          </>
        }
      >
        {quota && (
          <QuotaMeter
            label={poolLabel(quota.pool, t)}
            percent={quota.percent}
            source={quota.pool.source}
            valueLabel={quota.weekly ? "周剩 {count}%" : "剩 {count}%"}
          />
        )}
        {!isCustom && login.button}
        <MoreMenu label={t("{name} 的更多操作", { name: account.label })} items={items} />
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
      {!isCustom && login.detail}
      {editing && <EditAccountPanel account={account} onDone={() => setEditing(false)} />}
      {showDetails && <AccountDetailsDrawer account={account} onClose={() => setShowDetails(false)} />}
    </li>
  );
}

interface AddAccountFormProps {
  accounts: AccountSlotView[];
  initialVendor?: string;
  onClose: () => void;
}

function AddAccountForm({ accounts, initialVendor = "codex", onClose }: AddAccountFormProps): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [kind, setKind] = useState<"cli" | "custom_api">(initialVendor === "custom_api" ? "custom_api" : "cli");
  const [cliVendor, setCliVendor] = useState(initialVendor === "custom_api" ? "codex" : initialVendor);
  const [connMode, setConnMode] = useState<"isolated" | "host">("isolated");
  const [slotId, setSlotId] = useState(() => nextUniqueSlotId(initialVendor, accounts, false));
  const [slotManual, setSlotManual] = useState(false);
  const [label, setLabel] = useState("");
  const [dialect, setDialect] = useState<CustomApiPreset["dialect"]>("openai_compat");
  const [endpointUrl, setEndpointUrl] = useState(CUSTOM_API_PRESETS.openai_compat.endpoint_url);
  const [targetHost, setTargetHost] = useState(CUSTOM_API_PRESETS.openai_compat.target_host);
  const [hostManual, setHostManual] = useState(false);
  const [modelId, setModelId] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});

  const slotRef = useRef<HTMLInputElement>(null);
  const endpointRef = useRef<HTMLInputElement>(null);
  const hostRef = useRef<HTMLInputElement>(null);
  const modelRef = useRef<HTMLInputElement>(null);

  const effectiveVendor = kind === "custom_api" ? "custom_api" : cliVendor;
  const isCustom = kind === "custom_api";
  const hostTaken = accounts.some((a) => a.vendor === cliVendor && a.use_default_host_home);
  const useHostHome = !isCustom && connMode === "host" && !hostTaken;
  const canDirectLogin = !isCustom && !useHostHome && cliVendor !== "gemini";

  const switchKind = (nextKind: "cli" | "custom_api") => {
    setKind(nextKind);
    setFieldErrors({});
    if (!slotManual) {
      const v = nextKind === "custom_api" ? "custom_api" : cliVendor;
      const nextHost = nextKind === "cli" && connMode === "host" && !hostTaken;
      setSlotId(nextUniqueSlotId(v, accounts, nextHost));
    }
  };

  const switchVendor = (nextVendor: string) => {
    setCliVendor(nextVendor);
    setFieldErrors({});
    const nextTaken = accounts.some((a) => a.vendor === nextVendor && a.use_default_host_home);
    const nextMode = nextTaken ? "isolated" : connMode;
    if (nextTaken) setConnMode("isolated");
    if (!slotManual) setSlotId(nextUniqueSlotId(nextVendor, accounts, nextMode === "host"));
  };

  const switchConnMode = (nextMode: "isolated" | "host") => {
    if (nextMode === "host" && hostTaken) return;
    setConnMode(nextMode);
    if (!slotManual) setSlotId(nextUniqueSlotId(cliVendor, accounts, nextMode === "host"));
  };

  const switchDialect = (nextDialect: CustomApiPreset["dialect"]) => {
    const preset = CUSTOM_API_PRESETS[nextDialect];
    setDialect(nextDialect);
    setEndpointUrl(preset.endpoint_url);
    setTargetHost(preset.target_host);
    setHostManual(false);
    setFieldErrors({});
  };

  const validateAndFocus = (): boolean => {
    const nextErr: Record<string, string> = {};
    if (!SLOT_ID_PATTERN.test(slotId.trim())) {
      nextErr.slot_id = t("请填写有效的账号 ID（仅限字母、数字、下划线和连字符）。");
    }
    if (isCustom) {
      if (!extractHostFromApiUrl(endpointUrl)) nextErr.endpoint_url = t("请填写有效的 HTTPS 或本机 HTTP 接口地址。");
      if (!targetHost.trim()) nextErr.target_host = t("请填写允许访问的主机名。");
    }
    setFieldErrors(nextErr);
    if (Object.keys(nextErr).length === 0) return true;
    if (nextErr.slot_id) slotRef.current?.focus();
    else if (nextErr.endpoint_url) endpointRef.current?.focus();
    else if (nextErr.target_host) hostRef.current?.focus();
    return false;
  };

  const saveAccount = (launchAfter: boolean) => {
    if (busy || !validateAndFocus()) return;
    void run(async () => {
      const slot = slotId.trim();
      const created = await studioStore.createAccount({
        slot_id: slot,
        label: label.trim() || slot,
        vendor: effectiveVendor,
        use_default_host_home: useHostHome,
        ...(isCustom && {
          dialect,
          endpoint_url: endpointUrl.trim(),
          target_host: targetHost.trim(),
          model_id: modelId.trim(),
          api_key: apiKey.trim()
        })
      });
      if (launchAfter && canDirectLogin) {
        await studioStore.startAccountLogin(created.slot_id, "browser");
        onClose();
        return t("已添加 {name}，正在打开官方登录。", { name: created.label });
      }
      let autoCount: number | null = null;
      const canAutoCustom = isCustom && (created.has_api_key || isLocalLoopbackHost(created.custom_api?.target_host));
      if (canAutoCustom || (!isCustom && useHostHome)) {
        autoCount = await studioStore.autoFetchAccountModels(created.slot_id);
      }
      const nextAccounts = [...accounts, { slot_id: created.slot_id }];
      const nextMode = useHostHome ? "isolated" : connMode;
      if (useHostHome) setConnMode("isolated");
      setSlotId(nextUniqueSlotId(effectiveVendor, nextAccounts, nextMode === "host"));
      setSlotManual(false);
      setLabel("");
      setModelId("");
      setApiKey("");
      setFieldErrors({});
      if (autoCount !== null && autoCount > 0) {
        return t("已添加 {name}，自动获取到 {count} 个模型。", { name: slot, count: autoCount });
      }
      return isCustom || useHostHome || cliVendor === "gemini"
        ? t("已添加 {name}。", { name: slot })
        : t("已添加 {name}。还需要在上面的列表里登录。", { name: slot });
    });
  };

  return (
    <form
      className="set-form set-form-wide"
      noValidate
      autoComplete="off"
      onSubmit={(e) => {
        e.preventDefault();
        saveAccount(false);
      }}
    >
      <div className="set-form-top">
        <p className="note">{t("添加后即保留独立的登录目录；也可以直接接入本机已登录账号。")}</p>
        <Choice
          label={t("账号类型")}
          value={kind}
          onChange={switchKind}
          options={[
            { value: "cli", label: t("CLI 订阅账号") },
            { value: "custom_api", label: t("自定义 API") }
          ]}
        />
      </div>

      <div className="set-form-rows">
        {!isCustom && (
          <>
            <FormRow label={t("厂商")}>
              {(id) => (
                <CustomSelect
                  id={id}
                  value={cliVendor}
                  onChange={switchVendor}
                  options={VENDORS}
                />
              )}
            </FormRow>
            <FormRow
              label={t("连接方式")}
              hint={
                hostTaken
                  ? t("该厂商已接入本机默认账号，新建将使用独立隔离目录。")
                  : useHostHome
                    ? t("直接使用本机命令行工具当前已登录的账号，无需重复登录。")
                    : t("为这个账号单独存放登录资料，同一厂商可并行登录多个账号。")
              }
            >
              {() => (
                <Choice
                  label={t("连接方式")}
                  value={useHostHome ? "host" : "isolated"}
                  onChange={switchConnMode}
                  options={
                    hostTaken
                      ? [{ value: "isolated", label: t("独立隔离目录") }]
                      : [
                          { value: "isolated", label: t("独立隔离目录") },
                          { value: "host", label: t("复用本机登录") }
                        ]
                  }
                />
              )}
            </FormRow>
          </>
        )}

        {isCustom && (
          <FormRow label={t("接口协议")} hint={t("选择此自定义 API 端点使用的请求协议。")}>
            {(id) => (
              <CustomSelect
                id={id}
                value={dialect}
                onChange={(next) => switchDialect(next as CustomApiPreset["dialect"])}
                options={DIALECT_OPTIONS.map((opt) => ({ value: opt.value, label: t(opt.label) }))}
              />
            )}
          </FormRow>
        )}

        <FormRow
          label={t("账号 ID")}
          hint={t("只能用字母、数字、下划线和连字符，最多 64 个字符。添加后不能修改。")}
          error={fieldErrors.slot_id}
        >
          {(id, describedBy) => (
            <input
              ref={slotRef}
              id={id}
              type="text"
              className="set-input set-input-mono"
              required
              autoComplete="off"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              pattern="[A-Za-z0-9_\-]{1,64}"
              aria-describedby={describedBy}
              aria-invalid={fieldErrors.slot_id ? "true" : "false"}
              value={slotId}
              onChange={(e) => {
                setSlotManual(true);
                setSlotId(e.target.value);
                setFieldErrors((prev) => ({ ...prev, slot_id: "" }));
              }}
              onBlur={() => {
                if (!SLOT_ID_PATTERN.test(slotId.trim())) {
                  setFieldErrors((prev) => ({
                    ...prev,
                    slot_id: t("请填写有效的账号 ID（仅限字母、数字、下划线和连字符）。")
                  }));
                }
              }}
            />
          )}
        </FormRow>

        <FormRow label={t("显示名称")} hint={t("留空则使用账号 ID。")}>
          {(id, describedBy) => (
            <input
              id={id}
              type="text"
              className="set-input"
              autoComplete="off"
              aria-describedby={describedBy}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
            />
          )}
        </FormRow>

        {isCustom && (
          <>
            <FormRow
              label={t("接口地址（HTTPS 或本机 HTTP）")}
              hint={t("填写远程 HTTPS 地址，或本机模型 HTTP 地址（如 http://127.0.0.1:11434/v1/chat/completions），主机名会自动同步。")}
              error={fieldErrors.endpoint_url}
            >
              {(id, describedBy) => (
                <input
                  ref={endpointRef}
                  id={id}
                  type="url"
                  className="set-input set-input-mono"
                  required
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  aria-invalid={fieldErrors.endpoint_url ? "true" : "false"}
                  value={endpointUrl}
                  onChange={(e) => {
                    const nextUrl = e.target.value;
                    setEndpointUrl(nextUrl);
                    setFieldErrors((prev) => ({ ...prev, endpoint_url: "" }));
                    if (!hostManual) {
                      const derived = extractHostFromApiUrl(nextUrl);
                      if (derived) setTargetHost(derived);
                    }
                  }}
                />
              )}
            </FormRow>

            <FormRow
              label={t("允许访问的主机")}
              hint={t("必须和接口地址里的主机一致。")}
              error={fieldErrors.target_host}
            >
              {(id, describedBy) => (
                <input
                  ref={hostRef}
                  id={id}
                  type="text"
                  className="set-input set-input-mono"
                  required
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  aria-invalid={fieldErrors.target_host ? "true" : "false"}
                  value={targetHost}
                  onChange={(e) => {
                    setHostManual(true);
                    setTargetHost(e.target.value);
                    setFieldErrors((prev) => ({ ...prev, target_host: "" }));
                  }}
                />
              )}
            </FormRow>

            <FormRow
              label={t("模型 ID")}
              hint={t("留空则保存后自动获取 API 模型；也可手动填写模型 ID。")}
            >
              {(id, describedBy) => (
                <input
                  ref={modelRef}
                  id={id}
                  type="text"
                  className="set-input set-input-mono"
                  placeholder={CUSTOM_API_PRESETS[dialect].model_id}
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  spellCheck={false}
                  aria-describedby={describedBy}
                  value={modelId}
                  onChange={(e) => setModelId(e.target.value)}
                />
              )}
            </FormRow>

            <FormRow
              label={t("API 密钥")}
              hint={t("单独保存在本机，只有当前系统用户能读取。使用前还要在「模型与调度」里允许付费 API。")}
            >
              {(id, describedBy) => (
                <div className="set-secret-wrap">
                  <input
                    id={id}
                    type={showKey ? "text" : "password"}
                    className="set-input set-input-mono"
                    autoComplete="new-password"
                    autoCorrect="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    aria-describedby={describedBy}
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                  />
                  <button
                    type="button"
                    className="btn-mini"
                    aria-pressed={showKey}
                    onClick={() => setShowKey((v) => !v)}
                  >
                    {showKey ? t("隐藏密钥") : t("显示密钥")}
                  </button>
                </div>
              )}
            </FormRow>
          </>
        )}
      </div>

      <div className="set-form-actions">
        <button type="button" className="btn" onClick={onClose}>
          {t("取消")}
        </button>
        <button type="submit" className={canDirectLogin ? "btn" : "btn btn-primary"} disabled={busy}>
          {t("保存账号")}
        </button>
        {canDirectLogin && (
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => saveAccount(true)}
          >
            {t("保存并立即登录")}
          </button>
        )}
      </div>
      {message && <ActionStatus message={message} failed={failed} />}
    </form>
  );
}

function LocalDiscoveryPanel({
  discovered,
  accounts,
  onConnectOne,
  onConnectAll,
  onAddIsolated,
  onClose,
  busy
}: {
  discovered: DiscoveredLocalAccount[];
  accounts: AccountSlotView[];
  onConnectOne: (item: DiscoveredLocalAccount) => void;
  onConnectAll: (items: DiscoveredLocalAccount[]) => void;
  onAddIsolated: (vendor: string) => void;
  onClose: () => void;
  busy: boolean;
}): React.ReactElement {
  const { t } = useText();
  const connectedVendors = new Set(accounts.filter((a) => a.use_default_host_home).map((a) => a.vendor));
  const readySignedIn = discovered.filter(
    (d) => d.installed && d.signed_in === true && !d.already_connected_slot_id && !connectedVendors.has(d.vendor)
  );
  return (
    <div className="set-discover-panel">
      <div className="set-detail-head">
        <div>
          <div className="set-detail-title">{t("本机已安装的命令行工具")}</div>
          <p className="note note-small">{t("仅在你点击后通过官方状态命令检查，不读取也不复制任何凭据文件。")}</p>
        </div>
        <div className="set-section-actions">
          {readySignedIn.length > 0 && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              onClick={() => onConnectAll(readySignedIn)}
            >
              <Icon name="zap" size={13} />
              {t("全部一键接入")}
            </button>
          )}
          <button type="button" className="btn-mini" onClick={onClose}>
            {t("收起")}
          </button>
        </div>
      </div>
      <ul className="set-discover-list">
        {discovered.map((item) => {
          const isConnected = Boolean(item.already_connected_slot_id || connectedVendors.has(item.vendor));
          const statusBadge = !item.installed ? (
            <span className="set-badge">{t("未安装")}</span>
          ) : item.signed_in === true ? (
            <span className="set-badge" data-tone="ok">
              {t("已登录")}
            </span>
          ) : item.signed_in === false ? (
            <span className="set-badge" data-tone="warn">
              {t("未登录")}
            </span>
          ) : !item.can_check_login ? (
            <span className="set-badge">{t("需终端登录")}</span>
          ) : (
            <span className="set-badge">{t("已安装")}</span>
          );
          const hintParts = [item.binary_name, item.account_email, item.auth_method].filter(Boolean);
          return (
            <li key={item.vendor} className="set-discover-item">
              <Row
                lead={<VendorBadge vendor={item.vendor} />}
                title={
                  <>
                    {vendorName(item.vendor)}
                    {statusBadge}
                    {item.auth_method && item.signed_in === true && (
                      <span className="set-badge">{item.auth_method}</span>
                    )}
                  </>
                }
                hint={hintParts.join(" · ")}
              >
                {isConnected ? (
                  <span className="set-badge" data-tone="ok">
                    {t("已接入")}
                  </span>
                ) : item.installed ? (
                  <button
                    type="button"
                    className={item.signed_in === true ? "btn btn-primary" : "btn-mini"}
                    disabled={busy}
                    onClick={() => onConnectOne(item)}
                  >
                    {item.signed_in === true ? t("一键接入") : t("接入本机")}
                  </button>
                ) : null}
                {item.installed && (
                  <button
                    type="button"
                    className="btn-mini"
                    disabled={busy}
                    onClick={() => onAddIsolated(item.vendor)}
                  >
                    {t("新建隔离账号")}
                  </button>
                )}
              </Row>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function AccountsPage({
  state,
  target
}: {
  state: StudioState;
  target: { section: SectionId } | null;
}): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const discoverAction = useAction();
  const [adding, setAdding] = useState(target?.section === "add-account");
  const [formVendor, setFormVendor] = useState("codex");
  const [formSeed, setFormSeed] = useState(0);
  const [discovered, setDiscovered] = useState<DiscoveredLocalAccount[] | null>(null);
  const [seen, setSeen] = useState(target);
  // RATIONALE: a search for "add account" must land on an open form, so the state changes before the dialog scrolls to it.
  if (target !== seen) {
    setSeen(target);
    if (target?.section === "add-account") setAdding(true);
  }
  useEffect(() => {
    void studioStore.refreshAccounts().catch(() => undefined);
  }, [state.connected]);
  const checkable = state.accounts.filter(
    (a) => a.can_check_login && state.accountLogins[a.slot_id]?.ended_at_ms !== null
  );

  const checkAll = () =>
    void run(async () => {
      const refused: string[] = [];
      // CONCURRENCY: one official command at a time, so several sign-in checks never compete for the same keychain.
      for (const account of checkable) {
        await studioStore.checkAccountLogin(account.slot_id).catch(() => refused.push(account.label));
      }
      if (refused.length > 0) throw new Error(t("这些账号没有检测成功：{names}", { names: joinText(refused, "、") }));
      return t("已检测 {count} 个账号。", { count: checkable.length });
    });

  const scanLocal = () => {
    if (discoverAction.busy) return;
    void discoverAction.run(async () => {
      const res = await studioStore.discoverLocalAccounts();
      setDiscovered(res.discovered);
      const readyCount = res.discovered.filter(
        (d) => d.installed && d.signed_in === true && !d.already_connected_slot_id
      ).length;
      if (readyCount > 0) return t("检测到 {count} 个已登录本机账号，可一键接入。", { count: readyCount });
      if (state.accounts.length === 0) return t("本机没有发现已登录的新账号。你可以直接添加独立隔离账号。");
      return t("已扫描本机命令行工具。");
    });
  };

  const connectLocalOne = (item: DiscoveredLocalAccount) => {
    if (discoverAction.busy) return;
    void discoverAction.run(async () => {
      const slotId = nextUniqueSlotId(item.vendor, state.accounts, true);
      const created = await studioStore.createAccount({
        slot_id: slotId,
        label: item.suggested_label || vendorName(item.vendor),
        vendor: item.vendor,
        use_default_host_home: true
      });
      if (created.can_check_login) {
        await studioStore.checkAccountLogin(created.slot_id).catch(() => undefined);
      }
      const autoCount = await studioStore.autoFetchAccountModels(created.slot_id);
      setDiscovered((prev) =>
        prev
          ? prev.map((d) =>
              d.vendor === item.vendor ? { ...d, already_connected_slot_id: created.slot_id } : d
            )
          : prev
      );
      return autoCount !== null && autoCount > 0
        ? t("已接入本机 {name}，自动获取到 {count} 个模型。", { name: created.label, count: autoCount })
        : t("已接入本机 {name}。", { name: created.label });
    });
  };

  const connectLocalAll = (items: DiscoveredLocalAccount[]) => {
    if (discoverAction.busy) return;
    void discoverAction.run(async () => {
      let count = 0;
      const seenSlots = [...state.accounts];
      const connectedMap = new Map<string, string>();
      for (const item of items) {
        const slotId = nextUniqueSlotId(item.vendor, seenSlots, true);
        const created = await studioStore.createAccount({
          slot_id: slotId,
          label: item.suggested_label || vendorName(item.vendor),
          vendor: item.vendor,
          use_default_host_home: true
        });
        seenSlots.push(created);
        connectedMap.set(item.vendor, created.slot_id);
        if (created.can_check_login) {
          await studioStore.checkAccountLogin(created.slot_id).catch(() => undefined);
        }
        await studioStore.autoFetchAccountModels(created.slot_id);
        count += 1;
      }
      setDiscovered((prev) =>
        prev
          ? prev.map((d) =>
              connectedMap.has(d.vendor) ? { ...d, already_connected_slot_id: connectedMap.get(d.vendor) ?? null } : d
            )
          : prev
      );
      return t("已一键接入 {count} 个本机账号。", { count });
    });
  };

  const openIsolatedFor = (vendor: string) => {
    setDiscovered(null);
    setFormVendor(vendor);
    setFormSeed((n) => n + 1);
    setAdding(true);
  };

  return (
    <>
      <Section
        id="account-list"
        note={t("每个账号的登录资料分开存放，互不影响。打开这一页不会调用任何外部程序。")}
        actions={
          <>
            <button
              type="button"
              className="btn"
              aria-disabled={discoverAction.busy}
              onClick={scanLocal}
            >
              <Icon name="search" size={13} />
              {discoverAction.busy ? t("正在扫描本机账号…") : t("检测本机账号")}
            </button>
            {checkable.length > 0 && (
              <button type="button" className="btn" aria-disabled={busy} onClick={() => !busy && checkAll()}>
                <Icon name="refresh" size={13} />
                {busy ? t("正在检测…") : t("检测全部")}
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary"
              aria-expanded={adding}
              onClick={() => {
                if (!adding) {
                  setDiscovered(null);
                  setFormVendor("codex");
                  setFormSeed((n) => n + 1);
                }
                setAdding(!adding);
              }}
            >
              <Icon name={adding ? "close" : "plus"} size={13} />
              {adding ? t("收起") : t("添加账号 / API")}
            </button>
          </>
        }
      >
        {discoverAction.message && (
          <ActionStatus message={discoverAction.message} failed={discoverAction.failed} />
        )}
        {message && <ActionStatus message={message} failed={failed} />}
        {discovered && (
          <LocalDiscoveryPanel
            discovered={discovered}
            accounts={state.accounts}
            busy={discoverAction.busy}
            onConnectOne={connectLocalOne}
            onConnectAll={connectLocalAll}
            onAddIsolated={openIsolatedFor}
            onClose={() => setDiscovered(null)}
          />
        )}
        {state.accounts.length === 0 ? (
          <div className="set-empty-block">
            <p className="set-empty">{t("还没有账号。没有添加时，使用本机命令行工具当前登录的账号。")}</p>
            {!discovered && (
              <div className="set-empty-actions">
                <button
                  type="button"
                  className="btn btn-primary"
                  aria-disabled={discoverAction.busy}
                  onClick={scanLocal}
                >
                  <Icon name="zap" size={13} />
                  {discoverAction.busy ? t("正在扫描本机账号…") : t("检测并接入本机账号")}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => openIsolatedFor("codex")}
                >
                  <Icon name="plus" size={13} />
                  {t("新建隔离账号")}
                </button>
              </div>
            )}
          </div>
        ) : (
          <ul className="set-list">
            {state.accounts.map((account) => (
              <AccountItem key={account.slot_id} account={account} state={state} />
            ))}
          </ul>
        )}
      </Section>
      {adding && (
        <Section id="add-account">
          <AddAccountForm
            key={`${formVendor}-${formSeed}`}
            accounts={state.accounts}
            initialVendor={formVendor}
            onClose={() => setAdding(false)}
          />
        </Section>
      )}
    </>
  );
}

const AVAILABILITY: Record<string, Message> = {
  healthy: "可用",
  strict_wait_exhausted: "额度已用完",
  refresh_backoff: "暂时无法确认",
  unobserved: "还没有额度信息"
};

const POOLS: Record<string, Message> = {
  window_5h: "5 小时",
  window_weekly: "每周",
  gemini_models: "Gemini 模型",
  claude_gpt: "Claude 与 GPT 模型",
  seven_day_opus: "Opus 每周",
  seven_day_sonnet: "Sonnet 每周"
};

const WINDOWS: Record<string, Message> = { "5h": "5 小时", Weekly: "每周" };

const NO_QUERY: Record<string, Message> = {
  claude: "Claude 没有查询余量的命令，只在它的回复带有限额信息时显示。",
  gemini: "Gemini 没有提供余量信息。",
  custom_api: "自定义 API 没有余量信息。"
};

function poolParts(pool: QuotaPoolBucketView, t: ReturnType<typeof useText>["t"]): { family: string; span: string } {
  const name = POOLS[pool.pool_id];
  const [raw, span] = pool.pool_label.split(" · ");
  const label = name ? t(name) : raw;
  return span ? { family: label, span: WINDOWS[span] ? t(WINDOWS[span]) : span } : { family: "", span: label };
}

function poolLabel(pool: QuotaPoolBucketView, t: ReturnType<typeof useText>["t"]): string {
  const { family, span } = poolParts(pool, t);
  return family ? `${family} · ${span}` : span;
}

function isWeekly(pool: QuotaPoolBucketView): boolean {
  return /week|seven_day/i.test(`${pool.pool_id} ${pool.pool_label}`);
}

const TONES: Record<string, "ok" | "danger" | "warn"> = {
  healthy: "ok",
  strict_wait_exhausted: "danger",
  refresh_backoff: "warn"
};

function PoolRow({ pool, vendor }: { pool: QuotaPoolBucketView; vendor: string }): React.ReactElement {
  const { t } = useText();
  const { family, span } = poolParts(pool, t);
  return (
    <li className="set-pool">
      <div className="set-row-text">
        <div className="set-pool-name">
          <span className="set-tag">
            <VendorMark vendor={vendor} size={12} />
            {family || vendorName(vendor)}
          </span>
          {span}
        </div>
        {pool.reset_epoch_ms !== null && (
          <div className="note">
            {t("{time} 重置", {
              time: localTime(pool.reset_epoch_ms, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })
            })}
          </div>
        )}
      </div>
      {pool.remaining_percent === null ? (
        <span className="note">{t("未观测")}</span>
      ) : (
        <QuotaMeter label={poolLabel(pool, t)} percent={pool.remaining_percent} source={pool.source} />
      )}
    </li>
  );
}

function AccountQuota({ node, account }: { node: QuotaAccountNode; account: AccountSlotView | undefined }): React.ReactElement {
  const { t, known } = useText();
  const { busy, message, failed, run } = useAction();
  const seen = node.pools.filter((pool) => pool.remaining_percent !== null || pool.reset_epoch_ms !== null);
  const status = AVAILABILITY[node.availability];
  const canQuery = account?.can_query_quota ?? false;
  const noQuery = NO_QUERY[node.vendor];
  const waiting = busy || node.refresh_in_flight;
  return (
    <li className="set-item">
      <Row
        lead={<VendorBadge vendor={node.vendor} />}
        title={
          <>
            {account ? account.label : t("本机登录的账号")}
            {node.vendor === "custom_api" && <span className="set-badge">API Key</span>}
          </>
        }
      >
        <span className="set-badge" data-tone={TONES[node.availability]}>
          {status ? t(status) : node.availability}
        </span>
        {canQuery && (
          <button
            type="button"
            className="btn-mini"
            aria-disabled={waiting}
            onClick={() => {
              if (waiting) return;
              void run(async () => {
                await studioStore.refreshAccountQuota(node.slot_id);
                return "";
              });
            }}
          >
            {node.refresh_in_flight ? t("正在查询") : t("刷新余量")}
          </button>
        )}
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
      {node.last_refresh_error && !node.refresh_in_flight && (
        <ActionStatus message={known(describeError(node.last_refresh_error))} failed />
      )}
      {seen.length > 0 && (
        <ul className="set-pools">
          {seen.map((pool) => (
            <PoolRow key={pool.pool_id} pool={pool} vendor={node.vendor} />
          ))}
        </ul>
      )}
      {!canQuery && seen.length === 0 && noQuery && <p className="set-pools note">{t(noQuery)}</p>}
    </li>
  );
}

export function UsageActions({ state, onManage }: { state: StudioState; onManage: () => void }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const queryable = state.accounts.filter((account) => account.can_query_quota);
  const refresh = () =>
    void run(async () => {
      const refused: string[] = [];
      for (const account of queryable) {
        await studioStore.refreshAccountQuota(account.slot_id).catch(() => refused.push(account.label));
      }
      if (refused.length > 0) throw new Error(t("这些账号没有查到余量：{names}", { names: joinText(refused, "、") }));
      return "";
    });
  return (
    <div className="set-section-actions">
      <button type="button" className="btn" onClick={onManage}>
        <Icon name="user" size={13} />
        {t("管理账号")}
      </button>
      {queryable.length > 0 && (
        <button type="button" className="btn" aria-disabled={busy} onClick={() => !busy && refresh()}>
          <Icon name="refresh" size={13} />
          {busy ? t("正在查询") : t("刷新额度")}
        </button>
      )}
      {message && <ActionStatus message={message} failed={failed} />}
    </div>
  );
}

export function UsagePage({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const quota = state.quotaHierarchy;
  const usage = quota?.ordinary_chat_usage;
  const vendors = quota?.vendors.filter((vendor) => vendor.accounts.length > 0) ?? [];

  useEffect(() => {
    void studioStore.refreshQuota();
  }, []);

  return (
    <>
      <Section id="quota" note={t("余量来自官方命令行工具，或模型回复时附带的限额信息。打开这一页不会查询，点「刷新额度」才查。没有数据就不显示，也不会用估算值代替。")}>
        {vendors.length === 0 ? (
          <p className="set-empty">{t("还没有账号。添加后，额度会显示在这里。")}</p>
        ) : (
          <ul className="set-list">
            {vendors.flatMap((vendor) =>
              vendor.accounts.map((node) => (
                <AccountQuota
                  key={`${vendor.vendor}/${node.slot_id}`}
                  node={node}
                  account={state.accounts.find((account) => account.slot_id === node.slot_id)}
                />
              ))
            )}
          </ul>
        )}
      </Section>
      <Section id="chat-usage" note={t("普通对话没有用量上限，这里只做统计。")}>
        {(
          [
            ["对话轮数", usage?.total_turns],
            ["输入 token", usage?.total_input_tokens],
            ["输出 token", usage?.total_output_tokens]
          ] as const
        ).map(([label, value]) => (
          <Row key={label} title={t(label)}>
            <span className="set-value">{(value ?? 0).toLocaleString("en-US")}</span>
          </Row>
        ))}
      </Section>
    </>
  );
}
