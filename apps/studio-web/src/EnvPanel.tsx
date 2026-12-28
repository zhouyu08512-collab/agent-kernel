import React, { useEffect, useState } from "react";
import { StudioState, studioStore } from "./store";
import { anchorSummary } from "./VoiceSession";
import { useText } from "./usePrefs.ts";

interface GitStatus {
  ok: boolean;
  error?: string;
  branch?: string;
  head?: string;
  dirty_count?: number;
  dirty_files?: string[];
}

interface SigningStatus {
  has_valid_codesigning_identity?: boolean;
  signature_trusted?: boolean;
  summary?: string[];
}

export function EnvPanel({
  active,
  state
}: {
  active: boolean;
  state: StudioState;
}): React.ReactElement {
  const { t } = useText();
  const [gitStatus, setGitStatus] = useState<GitStatus | null>(null);
  const [signingStatus, setSigningStatus] = useState<SigningStatus | null>(null);
  const [freezeSubdir, setFreezeSubdir] = useState("");
  const [freezeOwnerToken, setFreezeOwnerToken] = useState("");
  const [freezeMessage, setFreezeMessage] = useState("");

  const loadEnvPanels = async () => {
    try {
      const [g, s] = await Promise.all([
        studioStore.api<GitStatus>("/api/git/status"),
        studioStore.api<SigningStatus>("/api/signing/status"),
        studioStore.refreshEgressStatus()
      ]);
      setGitStatus(g);
      setSigningStatus(s);
    } catch (_e) {}
  };
  useEffect(() => {
    if (active) void loadEnvPanels();
  }, [active]);

  const handleFreezeWorkspace = async (e: React.FormEvent) => {
    e.preventDefault();
    setFreezeMessage("");
    try {
      const token = await studioStore.freezeWorkspace(freezeSubdir);
      setFreezeOwnerToken(token);
      setFreezeMessage(t("已冻结边界并签发一次性 16B Owner Token（仅本地展示一次，请妥善保存用于解冻）。"));
    } catch (err) {
      setFreezeMessage(t("冻结失败：{reason}", { reason: err instanceof Error ? err.message : String(err) }));
    }
  };
  const handleUnfreezeWorkspace = async (e: React.FormEvent) => {
    e.preventDefault();
    setFreezeMessage("");
    try {
      await studioStore.unfreezeWorkspace(freezeOwnerToken.trim());
      setFreezeOwnerToken("");
      setFreezeMessage(t("已凭 Owner Token 解除编辑边界冻结。"));
    } catch (err) {
      setFreezeMessage(t("解冻被拒：{reason}", { reason: err instanceof Error ? err.message : String(err) }));
    }
  };
  return (
<div className="tabpanel-inner">
                <div className="inspector-card">
                  <h2 className="section-heading">{t("离线语音与官方 CLI")}</h2>
                  <dl className="kv-list">
                    <dt>Codex CLI</dt>
                    <dd>{state.officialClis?.codex.available ? t("已检测") : t("未安装")}</dd>
                    <dt>Antigravity ACP</dt>
                    <dd>{state.officialClis?.agy_acp.available ? t("已检测") : t("未安装")}</dd>
                    <dt>Voice Python</dt>
                    <dd>{state.voiceAssets?.python_bin ?? "-"}</dd>
                    <dt>{t("Qwen3-ASR 离线")}</dt>
                    <dd>{state.voiceAssets?.hf_cache_has_qwen3_asr ? t("已就绪") : t("缺失")}</dd>
                    <dt>{t("Serena TTS 离线")}</dt>
                    <dd>{state.voiceAssets?.hf_cache_has_qwen3_tts ? t("已就绪") : t("缺失")}</dd>
                    <dt>{t("Serena 原声纹")}</dt>
                    <dd>{anchorSummary(state.voice.anchor)}</dd>
                    <dt>{t("Tier-1 断网沙箱")}</dt>
                    <dd>{state.voiceAssets?.strict_offline_sandbox_available ? t("已启用") : t("不可用")}</dd>
                  </dl>
                </div>
                <div className="inspector-card">
                  <h2 className="section-heading">{t("限定可编辑的目录")}</h2>
                  <dl className="kv-list">
                    <dt>{t("当前状态")}</dt>
                    <dd>{state.workspaceFreeze.active ? t("已冻结") : t("未冻结（仅受工作区根边界保护）")}</dd>
                    {state.workspaceFreeze.boundary_dir && (
                      <>
                        <dt>{t("冻结目录")}</dt>
                        <dd>{state.workspaceFreeze.boundary_dir}</dd>
                      </>
                    )}
                  </dl>
                  {!state.workspaceFreeze.active ? (
                    <form onSubmit={handleFreezeWorkspace} className="field-group">
                      <label htmlFor="freeze-dir-input">{t("限定子目录（留空则冻结当前工作区根）")}</label>
                      <input
                        id="freeze-dir-input"
                        type="text"
                        value={freezeSubdir}
                        onChange={(e) => setFreezeSubdir(e.target.value)}
                        placeholder={t("例如：crates/glacier")}
                      />
                      <button type="submit" className="btn btn-primary">
                        {t("冻结编辑边界")}
                      </button>
                    </form>
                  ) : (
                    <form onSubmit={handleUnfreezeWorkspace} className="field-group">
                      <label htmlFor="freeze-token-input">{t("输入 16B Owner Token 解除冻结")}</label>
                      <input
                        id="freeze-token-input"
                        type="text"
                        value={freezeOwnerToken}
                        onChange={(e) => setFreezeOwnerToken(e.target.value)}
                        required
                      />
                      <button type="submit" className="btn btn-danger">
                        {t("校验 Token 并解除冻结")}
                      </button>
                    </form>
                  )}
                  {freezeMessage && (
                    <p className="note">{freezeMessage}</p>
                  )}
                </div>
                <div className="inspector-card">
                  <h2 className="section-heading">{t("发往外部内容的脱敏记录")}</h2>
                  <dl className="kv-list">
                    <dt>{t("链完整性")}</dt>
                    <dd>
                      {state.egressStatus === null ? (
                        t("尚未检视")
                      ) : state.egressStatus.chain_valid ? (
                        <span className="badge ok">{t("完整")}</span>
                      ) : (
                        <span className="badge danger" role="alert">
                          {t("已篡改（seq #{seq}）", { seq: state.egressStatus.seq ?? "?" })}
                        </span>
                      )}
                    </dd>
                    <dt>{t("已核验回执数")}</dt>
                    <dd>{state.egressStatus?.verified_count ?? 0}</dd>
                  </dl>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void studioStore.refreshEgressStatus()}
                  >
                    {t("复核出站哈希链")}
                  </button>
                </div>
                <div className="inspector-card">
                  <h2 className="section-heading">{t("Git 与签名")}</h2>
                  <dl className="kv-list">
                    <dt>{t("当前分支")}</dt>
                    <dd>{gitStatus ? (gitStatus.ok ? `${gitStatus.branch}@${gitStatus.head}` : gitStatus.error) : t("正在读取")}</dd>
                    <dt>{t("没提交的改动")}</dt>
                    <dd>{gitStatus?.dirty_count ?? "-"}</dd>
                    <dt>{t("代码签名证书")}</dt>
                    <dd>{signingStatus ? (signingStatus.has_valid_codesigning_identity ? t("本机有可用证书") : t("本机没有可用证书")) : t("正在读取")}</dd>
                    <dt>{t("签名是否受信任")}</dt>
                    <dd>{signingStatus ? (signingStatus.signature_trusted ? t("已验证") : t("没有验证过")) : t("正在读取")}</dd>
                  </dl>
                  {!!gitStatus?.dirty_files?.length && <pre className="json-pre">{gitStatus.dirty_files.join("\n")}</pre>}
                  {!!signingStatus?.summary?.length && <pre className="json-pre">{signingStatus.summary.map((line) => line.trim()).join("\n")}</pre>}
                </div>
              </div>
  );
}
