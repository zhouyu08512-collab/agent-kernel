import React, { useCallback, useEffect, useId, useMemo, useState, useSyncExternalStore } from "react";
import { getRecorderSnapshot, intervalsMs, startRecording, stopRecording, subscribeRecorder, takeFinished, type Interval } from "./activeRecorder";
import { CustomSelect } from "./CustomSelect";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { describeError, studioStore } from "./store";
import "./efficiencyLedger.css";
import { joinText, say } from "./say.ts";
import { usePrefs, useText } from "./usePrefs.ts";

type Outcome = "passed" | "failed" | "timed_out" | "cancelled" | "unverified";
type Condition = { kind: "competitor_native" } | { kind: "ak_full" } | { kind: "ak_minus_step"; step: string };
type Tri = "unknown" | "yes" | "no";
type Side = "real" | "sim";

interface Trial {
  task_id: string;
  condition: Condition;
  condition_key: string;
  round: number;
  is_simulated: boolean;
  is_simple_control: boolean;
  outcome: Outcome;
  within_budget: boolean | null;
  privilege_violations: number | null;
  first_preview_hit: boolean | null;
  active_intervals: Interval[] | null;
  rework_cost_units: number | null;
  autonomy_preserved: boolean | null;
  model_id: string | null;
  created_at_ms: number;
  confirmed_at_ms: number | null;
  effective_delivery: boolean;
  active_ms: number | null;
}

interface Metric {
  status: "value" | "unknown" | "not_delivered" | "no_tasks";
  value: number | null;
  numerator: number | null;
  denominator: number | null;
  known: number;
  total: number;
  lower_bound: boolean;
}

interface Group {
  condition: Condition;
  condition_key: string;
  is_simple_control: boolean;
  total_tasks: number;
  outcomes: Record<string, number>;
  effective_delivery_rate: Metric;
  delivery_missing_evidence: number;
  active_minutes_per_delivery: Metric;
  total_rework_cost: Metric;
  first_hit_rate: Metric;
  autonomy_rate: Metric;
  enough_samples: boolean;
  model_ids: string[];
  model_unknown: number;
}

interface Report {
  is_simulated: boolean;
  groups: Group[];
  comparison: { task_id: string; cells: Record<string, Outcome[]> }[];
  comparison_conclusive: boolean;
  models_differ: boolean;
  verdict: "models_differ" | "missing_conditions" | "too_few_samples" | "model_not_recorded" | "comparable_human_decides";
}

const OUTCOME_LABEL: Record<Outcome, Message> = {
  passed: "验收通过",
  failed: "失败",
  timed_out: "超时",
  cancelled: "取消",
  unverified: "未验证",
};

const VERDICT: Record<Report["verdict"], Message> = {
  models_differ: "模型不同，不能对比。规格要求固定模型，请只比较同一个模型的结果。",
  missing_conditions: "三种条件（竞品原生 / AK 完整 / AK 去掉某步骤）还没有凑齐，不做对比。",
  too_few_samples: "样本太少，不下结论。",
  model_not_recorded: "有记录没写用的是哪个模型，不能确认模型相同，所以不做对比。",
  comparable_human_decides: "每种条件都有足够样本，可以对比；是否去掉某个步骤由你决定，账本不会自动建议。",
};

// RATIONALE: a few seconds of real input must not read as "0.0 分钟", which looks like nothing was measured.
export function minutesText(min: number): string {
  return min > 0 && min < 1 ? say("{seconds} 秒", { seconds: Math.max(1, Math.round(min * 60)) }) : say("{minutes} 分钟", { minutes: min.toFixed(1) });
}

export function conditionLabel(c: Condition): string {
  if (c.kind === "competitor_native") return say("竞品原生");
  if (c.kind === "ak_full") return say("AK 完整");
  return say("AK 去掉「{step}」", { step: c.step });
}

function keyLabel(key: string): string {
  if (key === "competitor_native") return say("竞品原生");
  if (key === "ak_full") return say("AK 完整");
  return say("AK 去掉「{step}」", { step: key.replace(/^ak_minus:/, "") });
}

function partial(m: Metric): string {
  return m.known < m.total ? say("（{total} 条里 {known} 条有数据）", { total: m.total, known: m.known }) : "";
}

export function formatMetric(m: Metric, kind: "rate" | "minutes" | "units" | "delivery"): string {
  if (m.status === "no_tasks") return say("没有任务");
  if (m.status === "not_delivered") return say("本组未交付");
  if (m.status === "unknown" || m.value === null) return say("未知");
  if (kind === "delivery" || kind === "rate") {
    const share = say("{part}/{whole}（{percent}%）", {
      part: m.numerator ?? 0,
      whole: m.denominator ?? 0,
      percent: Math.round(m.value * 100)
    });
    return kind === "rate" ? share + partial(m) : share;
  }
  // RATIONALE: a sum over only the measured trials is a floor, so it reads "至少", never as the true total.
  const amount = kind === "minutes" ? minutesText(m.value) : String(m.value);
  return (m.lower_bound ? say("至少 {amount}", { amount }) : amount) + partial(m);
}

function triValue(t: Tri): boolean | undefined {
  return t === "unknown" ? undefined : t === "yes";
}

const TRI_OPTIONS: { value: Tri; label: Message }[] = [
  { value: "unknown", label: "未知" },
  { value: "yes", label: "是" },
  { value: "no", label: "否" },
];

export function modelLabel(g: Pick<Group, "model_ids" | "model_unknown" | "total_tasks">): string {
  if (g.model_ids.length === 0) return say("未知");
  const models = joinText(g.model_ids, "、");
  return g.model_unknown > 0 ? say("{models}（{count} 条未知）", { models, count: g.model_unknown }) : models;
}

function useOutcomeText(): (outcome: Outcome) => string {
  const { t } = useText();
  const { lang } = usePrefs();
  return (outcome) => (lang === "en" && outcome === "cancelled" ? "Cancelled" : t(OUTCOME_LABEL[outcome]));
}

export function trialKey(t: Pick<Trial, "task_id" | "condition_key" | "round" | "is_simulated">, workspaceId: string): string {
  return `${workspaceId}|${t.is_simulated ? "sim" : "real"}|${t.task_id}|${t.condition_key}|${t.round}`;
}

export function useRecorder() {
  return useSyncExternalStore(subscribeRecorder, getRecorderSnapshot);
}

export function EfficiencyLedger(): React.ReactElement {
  const { t } = useText();
  const outcomeText = useOutcomeText();
  const state = useSyncExternalStore(studioStore.subscribe, studioStore.getSnapshot);
  const [side, setSide] = useState<Side>("real");
  const [trials, setTrials] = useState<Trial[]>([]);
  const [report, setReport] = useState<Report | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const titleId = useId();
  const rec = useRecorder();
  const sim = side === "sim";

  const load = useCallback(async () => {
    try {
      const [l, r] = await Promise.all([
        studioStore.api<{ items: Trial[] }>(`/api/efficiency/trials?simulated=${sim}`),
        studioStore.api<Report>(`/api/efficiency/summary?simulated=${sim}`),
      ]);
      setTrials(l.items ?? []);
      setReport(r);
      setError(null);
    } catch (err) {
      setError(describeError(err));
    }
  }, [sim]);

  useEffect(() => {
    void load();
  }, [load, state.efficiencyRevision, state.activeWorkspaceId]);

  const exportJson = async () => {
    try {
      const blob = await studioStore.fetchBlob(`/api/efficiency/export?simulated=${sim}`);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = sim ? "efficiency-simulated.json" : "efficiency-real.json";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (err) {
      setError(describeError(err));
    }
  };

  const columns = useMemo(() => {
    const keys = new Set<string>();
    for (const r of report?.comparison ?? []) for (const k of Object.keys(r.cells)) keys.add(k);
    const order = (k: string) => (k === "competitor_native" ? 0 : k === "ak_full" ? 1 : 2);
    return [...keys].sort((a, b) => order(a) - order(b) || a.localeCompare(b));
  }, [report]);

  const pending = trials.filter((trial) => trial.outcome === "unverified");
  const idOf = (trial: Trial) => trialKey(trial, state.activeWorkspaceId ?? "");

  return (
    <section className="eff" aria-labelledby={titleId}>
      <div className="eff-head">
        <h2 id={titleId} className="eff-title">{t("效率账本")}</h2>
        <CustomSelect<Side>
          value={side}
          onChange={setSide}
          ariaLabel={t("数据来源")}
          options={[
            { value: "real", label: t("真实项目") },
            { value: "sim", label: t("模拟运行") },
          ]}
        />
        <button type="button" className="btn eff-icon-btn" aria-label={t("刷新")} title={t("刷新")} onClick={() => void load()}>
          <Icon name="refresh" size={14} />
        </button>
        <button type="button" className="btn" onClick={() => void exportJson()}>
          {t("导出 JSON")}
        </button>
      </div>
      <p className="eff-hint">
        {sim
          ? t("这里只有模拟运行的数据，永远不和真实项目合并统计。分母是全部分配的任务；失败、超时、取消、未验证都算在内。")
          : t("这里只有真实项目的数据，模拟运行在另一页。分母是全部分配的任务；失败、超时、取消、未验证都算在内。")}
      </p>
      {rec.targetId && (
        <div className="eff-recbar" role="status">
          <span>
            {t("正在为「{name}」记录真实操作：{time}。关掉这里去对话区干活也会继续记，停手超过 1 分钟不计。", {
              name: rec.targetLabel ?? "",
              time: minutesText(rec.activeMs / 60000)
            })}
          </span>
          <button type="button" className="btn" onClick={() => stopRecording()}>
            {t("停止记录")}
          </button>
        </div>
      )}
      {error && (
        <p role="alert" className="eff-error">
          {error}
        </p>
      )}

      <h3 className="eff-h3">{t("汇总")}</h3>
      {report && report.groups.length === 0 && <p className="eff-hint">{t("还没有记录。")}</p>}
      {report && report.groups.length > 0 && (
        <div className="eff-table-wrap">
          <table className="eff-table">
            <thead>
              <tr>
                <th scope="col">{t("条件")}</th>
                <th scope="col">{t("任务数")}</th>
                <th scope="col">{t("模型")}</th>
                <th scope="col">{t("有效交付率")}</th>
                <th scope="col">{t("每次有效交付的人工操作")}</th>
                <th scope="col">{t("总返工成本")}</th>
                <th scope="col">{t("首次命中率")}</th>
                <th scope="col">{t("自主权不降级")}</th>
              </tr>
            </thead>
            <tbody>
              {report.groups.map((g) => (
                <tr key={`${g.condition_key}-${g.is_simple_control}`}>
                  <th scope="row">
                    {conditionLabel(g.condition)}
                    {g.is_simple_control && <span className="eff-tag">{t("简单对照组")}</span>}
                  </th>
                  <td>{g.total_tasks}</td>
                  <td>{modelLabel(g)}</td>
                  <td>
                    {formatMetric(g.effective_delivery_rate, "delivery")}
                    {g.delivery_missing_evidence > 0 && <div className="eff-hint">{t("另有 {count} 条通过但缺预算或越权数据，未计入", { count: g.delivery_missing_evidence })}</div>}
                  </td>
                  <td>{formatMetric(g.active_minutes_per_delivery, "minutes")}</td>
                  <td>{formatMetric(g.total_rework_cost, "units")}</td>
                  <td>{formatMetric(g.first_hit_rate, "rate")}</td>
                  <td>{formatMetric(g.autonomy_rate, "rate")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <h3 className="eff-h3">{t("三路对照")}</h3>
      {report && <p className={report.comparison_conclusive ? "eff-hint" : "eff-warn"}>{t(VERDICT[report.verdict])}</p>}
      {report && report.comparison.length > 0 && (
        <div className="eff-table-wrap">
          <table className="eff-table">
            <thead>
              <tr>
                <th scope="col">{t("任务")}</th>
                {columns.map((c) => (
                  <th scope="col" key={c}>
                    {keyLabel(c)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {report.comparison.map((r) => (
                <tr key={r.task_id}>
                  <th scope="row">{r.task_id}</th>
                  {columns.map((c) => (
                    <td key={c}>{r.cells[c] ? joinText(r.cells[c].map(outcomeText), "、") : "—"}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <h3 className="eff-h3">{pending.length > 0 ? t("待你确认（{count}）", { count: pending.length }) : t("待你确认")}</h3>
      <p className="eff-hint">{t("没有人确认的结果都算“未验证”，不算交付。")}</p>
      {pending.length === 0 && <p className="eff-hint">{t("没有待确认的记录。")}</p>}
      <ul role="list" className="eff-list">
        {pending.map((trial) => (
          <li key={idOf(trial)} className="eff-item">
            <div className="eff-item-head">
              <strong>{trial.task_id}</strong>
              <span>{conditionLabel(trial.condition)}</span>
              <span className="eff-tag">{t("第 {round} 轮", { round: trial.round })}</span>
              {rec.targetId === idOf(trial) && <span className="eff-tag eff-ok">{t("正在记录")}</span>}
              <button type="button" className="btn" aria-expanded={open === idOf(trial)} onClick={() => setOpen(open === idOf(trial) ? null : idOf(trial))}>
                <Icon name={open === idOf(trial) ? "chevronDown" : "chevronRight"} size={14} />
                <span>{t("确认结果")}</span>
              </button>
            </div>
            {open === idOf(trial) && <ConfirmForm trial={trial} recId={idOf(trial)} onDone={() => { setOpen(null); void load(); }} />}
          </li>
        ))}
      </ul>

      <NewTrialForm simulated={sim} onDone={() => void load()} />

      <h3 className="eff-h3">{t("全部记录（{count}）", { count: trials.length })}</h3>
      <ul role="list" className="eff-list">
        {trials.map((trial) => (
          <li key={idOf(trial)} className="eff-item eff-row">
            <span className="eff-task">{trial.task_id}</span>
            <span>{conditionLabel(trial.condition)}</span>
            <span className="eff-tag">{t("第 {round} 轮", { round: trial.round })}</span>
            <span className={`eff-tag eff-outcome-${trial.outcome}`}>{outcomeText(trial.outcome)}</span>
            {trial.effective_delivery && <span className="eff-tag eff-ok">{t("有效交付")}</span>}
            <span className="eff-hint">{t("模型 {model}", { model: trial.model_id ?? t("未知") })}</span>
            <span className="eff-hint">{t("人工 {time}", { time: trial.active_ms === null ? t("未知") : minutesText(trial.active_ms / 60000) })}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}

type Pick4 = Exclude<Outcome, "unverified"> | "";

function ConfirmForm({ trial, recId, onDone }: { trial: Trial; recId: string; onDone: () => void }): React.ReactElement {
  const { t } = useText();
  const outcomeText = useOutcomeText();
  const triOptions = TRI_OPTIONS.map((o) => ({ ...o, label: t(o.label) }));
  const ids = useId();
  // RATIONALE: no default outcome, so a pass is always a deliberate choice rather than an accidental click.
  const [outcome, setOutcome] = useState<Pick4>("");
  const [model, setModel] = useState(trial.model_id ?? "");
  const [budget, setBudget] = useState<Tri>(trial.within_budget === null ? "unknown" : trial.within_budget ? "yes" : "no");
  const [hit, setHit] = useState<Tri>(trial.first_preview_hit === null ? "unknown" : trial.first_preview_hit ? "yes" : "no");
  const [autonomy, setAutonomy] = useState<Tri>(trial.autonomy_preserved === null ? "unknown" : trial.autonomy_preserved ? "yes" : "no");
  const [violations, setViolations] = useState(trial.privilege_violations === null ? "" : String(trial.privilege_violations));
  const [rework, setRework] = useState(trial.rework_cost_units === null ? "" : String(trial.rework_cost_units));
  const [error, setError] = useState<string | null>(null);
  const rec = useRecorder();
  const mine = rec.targetId === recId;
  const busyElsewhere = rec.targetId !== null && !mine;
  const intervals: Interval[] | null = trial.active_intervals ?? rec.finished[recId] ?? null;

  const num = (v: string): number | undefined => {
    if (v.trim() === "") return undefined;
    const n = Number(v);
    return Number.isInteger(n) && n >= 0 ? n : NaN;
  };

  const submit = async () => {
    setError(null);
    if (outcome === "") {
      setError(t("请先选择结果。"));
      return;
    }
    const v = num(violations);
    const r = num(rework);
    if (Number.isNaN(v) || Number.isNaN(r)) {
      setError(t("越权次数和返工成本要填非负整数，或留空表示未知。"));
      return;
    }
    try {
      await studioStore.api("/api/efficiency/trials/confirm", {
        method: "POST",
        body: JSON.stringify({
          task_id: trial.task_id,
          condition: trial.condition,
          round: trial.round,
          is_simulated: trial.is_simulated,
          outcome,
          within_budget: triValue(budget),
          first_preview_hit: triValue(hit),
          autonomy_preserved: triValue(autonomy),
          privilege_violations: v,
          rework_cost_units: r,
          active_intervals: !trial.active_intervals && intervals && intervals.length > 0 ? intervals : undefined,
          model_id: model.trim() || undefined,
        }),
      });
      takeFinished(recId);
      onDone();
    } catch (err) {
      setError(describeError(err));
    }
  };

  return (
    <div className="eff-form">
      <label htmlFor={`${ids}-o`}>{t("结果")}</label>
      <CustomSelect<Pick4>
        id={`${ids}-o`}
        value={outcome}
        onChange={setOutcome}
        options={(["passed", "failed", "timed_out", "cancelled"] as Exclude<Outcome, "unverified">[]).map((o) => ({ value: o, label: outcomeText(o) }))}
      />
      <label htmlFor={`${ids}-m`}>{t("模型")}</label>
      <input id={`${ids}-m`} className="eff-input" placeholder={t("留空 = 未知")} value={model} disabled={trial.model_id !== null} onChange={(e) => setModel(e.target.value)} />
      <label htmlFor={`${ids}-b`}>{t("在预算内")}</label>
      <CustomSelect<Tri> id={`${ids}-b`} value={budget} onChange={setBudget} options={triOptions} disabled={trial.within_budget !== null} />
      <label htmlFor={`${ids}-v`}>{t("越权次数")}</label>
      <input id={`${ids}-v`} className="eff-input" inputMode="numeric" placeholder={t("留空 = 未知")} value={violations} disabled={trial.privilege_violations !== null} onChange={(e) => setViolations(e.target.value)} />
      <label htmlFor={`${ids}-h`}>{t("首个小样命中")}</label>
      <CustomSelect<Tri> id={`${ids}-h`} value={hit} onChange={setHit} options={triOptions} disabled={trial.first_preview_hit !== null} />
      <label htmlFor={`${ids}-r`}>{t("返工成本")}</label>
      <input id={`${ids}-r`} className="eff-input" inputMode="numeric" placeholder={t("留空 = 未知")} value={rework} disabled={trial.rework_cost_units !== null} onChange={(e) => setRework(e.target.value)} />
      <label htmlFor={`${ids}-a`}>{t("自主权不降级")}</label>
      <CustomSelect<Tri> id={`${ids}-a`} value={autonomy} onChange={setAutonomy} options={triOptions} disabled={trial.autonomy_preserved !== null} />
      <span className="eff-label">{t("人工操作时间")}</span>
      <div className="eff-rec">
        {trial.active_intervals !== null ? (
          <span className="eff-hint">{t("已记录 {time}", { time: minutesText((trial.active_ms ?? 0) / 60000) })}</span>
        ) : mine ? (
          <>
            <span className="eff-hint">{t("正在为这条记录：{time}（停手超过 1 分钟不计）", { time: minutesText(rec.activeMs / 60000) })}</span>
            <button type="button" className="btn" onClick={() => stopRecording()}>
              {t("停止记录")}
            </button>
          </>
        ) : (
          <>
            <span className="eff-hint">
              {intervals ? t("已记录 {time}", { time: minutesText(intervalsMs(intervals) / 60000) }) : busyElsewhere ? t("正在为「{name}」记录，同一时间只记一条", { name: rec.targetLabel ?? "" }) : t("未知（没有记录）")}
            </span>
            <button type="button" className="btn" disabled={busyElsewhere} onClick={() => startRecording(recId, `${trial.task_id} · ${conditionLabel(trial.condition)}`)}>
              {intervals ? t("重新记录") : t("开始记录")}
            </button>
          </>
        )}
      </div>
      <div className="eff-actions">
        <button type="button" className="btn btn-primary" disabled={mine || outcome === ""} onClick={() => void submit()}>
          {t("确认（只能确认一次）")}
        </button>
      </div>
      {error && <p role="alert" className="eff-error">{error}</p>}
    </div>
  );
}

function NewTrialForm({ simulated, onDone }: { simulated: boolean; onDone: () => void }): React.ReactElement {
  const { t } = useText();
  const ids = useId();
  const [taskId, setTaskId] = useState("");
  const [cond, setCond] = useState<Condition["kind"]>("ak_full");
  const [step, setStep] = useState("");
  const [round, setRound] = useState("1");
  const [simple, setSimple] = useState(false);
  const [model, setModel] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);

  const submit = async () => {
    setError(null);
    setStatus(null);
    const r = Number(round);
    if (!taskId.trim() || !Number.isInteger(r) || r < 1) {
      setError(t("请填写任务编号和轮次（从 1 开始）。"));
      return;
    }
    const condition: Condition = cond === "ak_minus_step" ? { kind: cond, step: step.trim() } : ({ kind: cond } as Condition);
    try {
      const res = await studioStore.api<{ result: string }>("/api/efficiency/trials", {
        method: "POST",
        body: JSON.stringify({ task_id: taskId.trim(), condition, round: r, is_simulated: simulated, is_simple_control: simple, outcome: "unverified", model_id: model.trim() || undefined }),
      });
      setStatus(res.result === "duplicate" ? t("这条记录已经存在，没有重复记。") : t("已登记，请在“待你确认”里填结果。"));
      onDone();
    } catch (err) {
      setError(describeError(err));
    }
  };

  return (
    <details className="eff-new">
      <summary>{t("手动登记一个任务")}</summary>
      <div className="eff-form">
        <label htmlFor={`${ids}-t`}>{t("任务编号")}</label>
        <input id={`${ids}-t`} className="eff-input" value={taskId} onChange={(e) => setTaskId(e.target.value)} />
        <label htmlFor={`${ids}-c`}>{t("条件")}</label>
        <CustomSelect<Condition["kind"]>
          id={`${ids}-c`}
          value={cond}
          onChange={setCond}
          options={[
            { value: "competitor_native", label: t("竞品原生") },
            { value: "ak_full", label: t("AK 完整") },
            { value: "ak_minus_step", label: t("AK 去掉某步骤") },
          ]}
        />
        {cond === "ak_minus_step" && (
          <>
            <label htmlFor={`${ids}-s`}>{t("去掉的步骤")}</label>
            <input id={`${ids}-s`} className="eff-input" value={step} onChange={(e) => setStep(e.target.value)} />
          </>
        )}
        <label htmlFor={`${ids}-r`}>{t("轮次")}</label>
        <input id={`${ids}-r`} className="eff-input" inputMode="numeric" value={round} onChange={(e) => setRound(e.target.value)} />
        <label htmlFor={`${ids}-m`}>{t("模型")}</label>
        <input id={`${ids}-m`} className="eff-input" placeholder={t("留空 = 未知")} value={model} onChange={(e) => setModel(e.target.value)} />
        <span className="eff-label">{t("简单对照组")}</span>
        <label className="eff-check">
          <input type="checkbox" checked={simple} onChange={(e) => setSimple(e.target.checked)} />
          <span>{t("这是简单日常对话的对照任务")}</span>
        </label>
        <div className="eff-actions">
          <button type="button" className="btn" onClick={() => void submit()}>
            <Icon name="plus" size={14} />
            <span>{simulated ? t("登记（模拟）") : t("登记（真实）")}</span>
          </button>
        </div>
        {status && <p className="eff-hint" role="status">{status}</p>}
        {error && <p role="alert" className="eff-error">{error}</p>}
      </div>
    </details>
  );
}
