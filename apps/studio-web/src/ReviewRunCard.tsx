import React, { useCallback, useEffect, useState } from "react";
import type { Message } from "./i18n.ts";
import { onAutoReviewChange } from "./autoReview.ts";
import { CustomSelect } from "./CustomSelect";
import { Icon } from "./icons";
import { PROVIDERS } from "./ModelPicker";
import { describeError, StudioState, studioStore } from "./store";
import { useTurnSettings } from "./turnSettings";
import { joinText, localTime, say } from "./say.ts";
import { useText } from "./usePrefs.ts";

interface Finding {
  finding_id: string;
  file_path: string;
  line_number: number;
  quoted_source_line: string;
  severity: string;
  message: string;
}

interface ReviewRun {
  run_id: string;
  head_sha: string;
  author_vendor: string;
  reviewer_vendor: string;
  model_id: string;
  verdict: string;
  accepted: Finding[] | null;
  dropped_hallucinations: unknown[] | null;
  gates: { reasons?: string[]; files_not_reviewed?: { path: string }[] } | null;
  created_at_ms: number;
}

const AUTHORS = [
  { value: "openai", label: "Codex" },
  { value: "anthropic", label: "Claude" },
  { value: "google", label: "Gemini" }
];
const VENDOR_OF: Record<string, string> = {
  codex_app_server: "openai",
  claude_stream_json: "anthropic",
  antigravity_acp: "google",
  gemini_cli: "google"
};
const SEVERITY: Partial<Record<string, Message>> = { blocker: "阻断", major: "重要", minor: "次要", nit: "细节" };
const REASON: Partial<Record<string, Message>> = {
  reviewer_output_unparseable: "审查模型的回复无法解析",
  reviewer_output_malformed: "审查模型的部分结论格式不对",
  files_not_reviewed: "有文件没有审到",
  deleted_exports_without_allowlist: "删除了对外接口，且没有事先批准",
  non_monotonic_convergence: "阻断问题比上一次更多",
  head_previously_failed: "这个提交之前审查过且未通过，要有新提交才能重新判定"
};
const reasonText = (code: string) => {
  const [kind, count] = code.split(":");
  if (kind === "blockers") return say("{count} 个阻断问题", { count });
  if (kind === "majors") return say("{count} 个重要问题", { count });
  const text = REASON[code];
  return text ? say(text) : code;
};
const vendorName = (vendor: string) => AUTHORS.find((a) => a.value === vendor)?.label ?? vendor;

function RunResult({ run }: { run: ReviewRun }): React.ReactElement {
  const { t, known } = useText();
  const findings = run.accepted ?? [];
  const dropped = run.dropped_hallucinations?.length ?? 0;
  const passed = run.verdict === "pass";
  const reasons = (run.gates?.reasons ?? []).map(reasonText);
  return (
    <details className="assist-disclosure">
      <summary>
        <span className={`badge ${passed ? "ok" : "danger"}`}>{passed ? t("通过") : t("未通过")}</span>
        <code>{run.head_sha.slice(0, 8)}</code>
        <span className="note note-small">
          {t("{reviewer} 审 {author} · {count} 个问题 · {time}", {
            reviewer: vendorName(run.reviewer_vendor),
            author: vendorName(run.author_vendor),
            count: findings.length,
            time: localTime(run.created_at_ms)
          })}
        </span>
      </summary>
      {reasons.length > 0 && <p className="note">{t("未通过的原因：{reasons}。", { reasons: joinText(reasons, "；") })}</p>}
      {(run.gates?.files_not_reviewed ?? []).map((f) => (
        <p key={f.path} className="note">
          {t("没有审到：")}<code>{f.path}</code>
        </p>
      ))}
      {findings.length > 0 && (
        <ul className="review-findings">
          {findings.map((f) => (
            <li key={f.finding_id}>
              <p>
                <strong>{known(SEVERITY[f.severity] ?? f.severity)}</strong> {f.message}
              </p>
              <p className="note note-small">
                <code>
                  {f.file_path}:{f.line_number}
                </code>
              </p>
              <pre className="json-pre">{f.quoted_source_line}</pre>
            </li>
          ))}
        </ul>
      )}
      {dropped > 0 && <p className="note">{t("另有 {dropped} 条引用的代码对不上，已剔除。", { dropped })}</p>}
    </details>
  );
}

export function ReviewRunCard({ state, active }: { state: StudioState; active: boolean }): React.ReactElement {
  const { t } = useText();
  const settings = useTurnSettings(state.accounts);
  const [author, setAuthor] = useState("openai");
  const [running, setRunning] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [runs, setRuns] = useState<ReviewRun[]>([]);
  const workspaceId = state.activeWorkspaceId;

  const refresh = useCallback(async () => {
    const res = await studioStore.api<{ runs: ReviewRun[] }>("/api/review/ledger");
    setRuns(res.runs);
  }, []);

  useEffect(() => {
    if (!active) return;
    const load = () =>
      refresh().catch((err: unknown) => setProblem(t("审查记录没有读出来：{reason}", { reason: describeError(err) })));
    load();
    // RATIONALE: automatic reviews append to the same ledger, so the history reloads when one finishes.
    return onAutoReviewChange(load);
  }, [active, workspaceId, refresh]);

  const reviewers = PROVIDERS.filter((p) => VENDOR_OF[p.key] && VENDOR_OF[p.key] !== author);
  const provider = reviewers.some((p) => p.key === settings.provider) ? settings.provider : "";
  const accounts = state.accounts.filter((a) => a.provider_key === provider);

  const run = async (e: React.FormEvent) => {
    e.preventDefault();
    setProblem(null);
    setRunning(true);
    try {
      await studioStore.api("/api/review/run-cross-vendor", {
        method: "POST",
        body: JSON.stringify({
          author_vendor: author,
          provider,
          model_id: settings.modelId.trim(),
          account_slot: settings.accountSlot || undefined,
          effort: "medium"
        })
      });
      await refresh();
    } catch (err) {
      setProblem(t("没有完成审查：{reason}", { reason: describeError(err) }));
    } finally {
      setRunning(false);
    }
  };

  return (
    <div className="inspector-card">
      <h2 className="section-heading">{t("跨厂商盲审")}</h2>
      <p className="note">
        {t("让另一家的模型审查当前提交的全部文件。它看不到原对话，也不能改文件。没有提交的改动不在审查范围内。")}
      </p>
      <form onSubmit={(e) => void run(e)} className="field-group">
        <label htmlFor="review-author">{t("代码由谁写的")}</label>
        <CustomSelect id="review-author" value={author} onChange={setAuthor} options={AUTHORS} />
        <label htmlFor="review-provider">{t("由谁审查")}</label>
        <CustomSelect
          id="review-provider"
          value={provider}
          onChange={settings.changeProvider}
          options={[
            ...(provider ? [] : [{ value: "", label: t("请选择") }]),
            ...reviewers.map((p) => ({ value: p.key, label: p.name }))
          ]}
        />
        {accounts.length > 0 && (
          <>
            <label htmlFor="review-account">{t("账号")}</label>
            <CustomSelect
              id="review-account"
              value={settings.accountSlot}
              onChange={settings.changeAccountSlot}
              options={[
                { value: "", label: t("默认登录") },
                ...accounts.map((a) => ({ value: a.slot_id, label: a.label }))
              ]}
            />
          </>
        )}
        {provider && (
          <>
            <label htmlFor="review-model">{t("模型 ID")}</label>
            <input
              id="review-model"
              type="text"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              value={settings.modelId}
              onChange={(e) => settings.setModelId(e.target.value)}
              required
            />
          </>
        )}
        <button
          type="submit"
          className="btn btn-primary"
          disabled={running || !provider || !settings.modelId.trim() || state.estopEngaged}
        >
          <Icon name="check" size={14} />
          {running ? t("正在审查，可能需要几分钟") : t("审查当前提交")}
        </button>
      </form>
      {problem && (
        <p className="note note-danger" role="status">
          {problem}
        </p>
      )}
      {runs.length === 0 ? (
        <p className="note">{t("还没有审查记录。")}</p>
      ) : (
        runs.map((r) => <RunResult key={r.run_id} run={r} />)
      )}
    </div>
  );
}
