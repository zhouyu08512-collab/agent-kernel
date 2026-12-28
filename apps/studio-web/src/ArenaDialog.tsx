import React, { RefObject, useCallback, useEffect, useId, useMemo, useState } from "react";
import type { Message } from "./i18n.ts";
import { ApprovalCard } from "./ApprovalCard";
import { CustomSelect } from "./CustomSelect";
import { LIGHT_DISMISS, useDialogOpen } from "./dialogs";
import { parseDiff } from "./diffModel";
import { Icon } from "./icons";
import { PROVIDERS } from "./ModelPicker";
import { AccountSlotView, describeError, StudioState, studioStore } from "./store";
import { DEFAULT_MODEL } from "./modelDefaults.ts";
import { EfficiencyLedger, useRecorder } from "./EfficiencyLedger";
import "./arena.css";
import { joinText, localTime, say } from "./say.ts";
import { useText } from "./usePrefs.ts";
import { SteadyButton } from "./SteadyButton.tsx";

// RATIONALE: the ledger shares the arena's left rail as a fixed item; this sentinel can never collide with a real arena_id.
const LEDGER = "__efficiency_ledger__";

interface Entrant {
  key: number;
  provider: string;
  account: string;
  model: string;
}

type Receipt = { actual_model: string | null; confirmation: "confirmed" | "unconfirmed" } | null;

interface Entry {
  label: string;
  provider: string;
  model_id: string;
  account_slot: string | null;
  edits_directly: boolean;
  status: "waiting" | "running" | "done" | "failed" | "timed_out" | "cancelled";
  error: string | null;
  started_at_ms: number | null;
  ended_at_ms: number | null;
  files: string[];
  added: number;
  removed: number;
  test: { status: "passed" | "failed" | "timed_out" | "not_run"; exit_code: number | null; output: string } | null;
  reply: string;
  receipt?: Receipt;
}

interface ArenaRun {
  arena_id: string;
  task: string;
  test_command: string | null;
  base_commit: string;
  had_uncommitted: boolean;
  status: "preparing" | "running" | "judging" | "done" | "cancelled" | "failed" | "interrupted";
  error: string | null;
  created_at_ms: number;
  finished_at_ms: number | null;
  contestants: Entry[];
  judge: {
    provider: string;
    model_id: string;
    scores: Record<string, number | null>;
    reason: string;
    same_vendor_as: string[];
    clipped: boolean;
    contaminated: string | null;
    receipt?: Receipt;
  } | null;
  applied: { label: string; checkpoint_id: string; files: string[] } | null;
}

const RIVALS = PROVIDERS.filter((p) => p.cli);
const RUN_STATUS: Record<ArenaRun["status"], Message> = {
  preparing: "正在准备副本",
  running: "正在比赛",
  judging: "裁判正在打分",
  done: "已结束",
  cancelled: "已停止",
  failed: "没有跑成",
  interrupted: "应用关闭时中断"
};
const ENTRY_STATUS: Record<Entry["status"], [Message, string]> = {
  waiting: ["等待", ""],
  running: ["进行中", "warn"],
  done: ["已交卷", "ok"],
  failed: ["没有交卷", "danger"],
  timed_out: ["超时", "danger"],
  cancelled: ["已停止", ""]
};
const TEST_STATUS: Record<NonNullable<Entry["test"]>["status"], [Message, string]> = {
  passed: ["测试通过", "ok"],
  failed: ["测试没通过", "danger"],
  timed_out: ["测试超时", "danger"],
  not_run: ["测试没有跑起来", "warn"]
};
const isLive = (run: ArenaRun) => run.finished_at_ms === null;
const unproven = (receipt?: Receipt) => Boolean(receipt) && receipt?.confirmation !== "confirmed";
const nameOf = (provider: string) => PROVIDERS.find((p) => p.key === provider)?.name ?? provider;

let nextKey = 0;
const entrant = (provider: string): Entrant => ({
  key: nextKey++,
  provider,
  account: "",
  model: DEFAULT_MODEL[provider] ?? ""
});
const toWire = (e: Entrant) => ({
  provider: e.provider,
  model_id: e.model.trim(),
  account_slot: e.account || undefined
});

function EntrantFields({
  title,
  value,
  accounts,
  onChange,
  onRemove
}: {
  title: string;
  value: Entrant;
  accounts: AccountSlotView[];
  onChange: (next: Entrant) => void;
  onRemove?: () => void;
}): React.ReactElement {
  const { t } = useText();
  const id = useId();
  const slots = accounts.filter((a) => a.provider_key === value.provider);
  const models = slots.find((a) => a.slot_id === value.account)?.discovered_models ?? [];
  return (
    <fieldset className="arena-entrant">
      <legend>{title}</legend>
      <CustomSelect
        ariaLabel={t("{title}的工具", { title })}
        value={value.provider}
        onChange={(provider) => onChange({ ...value, provider, account: "", model: DEFAULT_MODEL[provider] ?? "" })}
        options={RIVALS.map((p) => ({ value: p.key, label: p.name }))}
      />
      <CustomSelect
        ariaLabel={t("{title}的账号", { title })}
        value={value.account}
        onChange={(account) => {
          const first = slots.find((a) => a.slot_id === account)?.discovered_models[0]?.model_id;
          onChange({ ...value, account, model: first ?? value.model });
        }}
        options={[{ value: "", label: t("默认登录") }, ...slots.map((a) => ({ value: a.slot_id, label: a.label }))]}
      />
      <input
        className="pc-input"
        type="text"
        aria-label={t("{title}的模型 ID", { title })}
        list={models.length > 0 ? id : undefined}
        autoCorrect="off"
        autoCapitalize="none"
        spellCheck={false}
        value={value.model}
        onChange={(e) => onChange({ ...value, model: e.target.value })}
        required
      />
      {models.length > 0 && (
        <datalist id={id}>
          {models.map((m) => (
            <option key={m.model_id} value={m.model_id} />
          ))}
        </datalist>
      )}
      {onRemove && (
        <button type="button" className="btn pc-icon-btn" aria-label={t("移除{title}", { title })} onClick={onRemove}>
          <Icon name="close" size={14} />
        </button>
      )}
    </fieldset>
  );
}

function NewRun({ state, onStarted }: { state: StudioState; onStarted: (run: ArenaRun) => void }): React.ReactElement {
  const { t } = useText();
  const id = useId();
  const [task, setTask] = useState("");
  const [command, setCommand] = useState("");
  const [minutes, setMinutes] = useState("15");
  const [rivals, setRivals] = useState(() => [entrant("codex_app_server"), entrant("claude_stream_json")]);
  const [judge, setJudge] = useState<Entrant | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setProblem(null);
    setBusy(true);
    try {
      const res = await studioStore.api<{ run: ArenaRun }>("/api/arena/run", {
        method: "POST",
        body: JSON.stringify({
          task,
          test_command: command,
          timeout_s: Number(minutes) * 60,
          contestants: rivals.map(toWire),
          judge: judge ? toWire(judge) : undefined
        })
      });
      onStarted(res.run);
    } catch (err) {
      setProblem(t("没有开始：{reason}", { reason: describeError(err) }));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="arena-form" onSubmit={(e) => void submit(e)}>
      <p className="pc-hint">
        {t("每位参赛者拿到一份独立的项目副本，从最近一次提交开始，同时动手，互相看不到。你的项目在你选定之前不会改变。")}
      </p>
      <label htmlFor={`${id}-task`}>{t("任务")}</label>
      <textarea
        id={`${id}-task`}
        className="pc-input"
        rows={4}
        maxLength={20000}
        value={task}
        onChange={(e) => setTask(e.target.value)}
        required
      />
      <h2 className="section-heading">{t("参赛者")}</h2>
      {rivals.map((r, i) => (
        <EntrantFields
          key={r.key}
          title={t("参赛者 {letter}", { letter: String.fromCharCode(65 + i) })}
          value={r}
          accounts={state.accounts}
          onChange={(next) => setRivals(rivals.map((old) => (old.key === r.key ? next : old)))}
          onRemove={rivals.length > 2 ? () => setRivals(rivals.filter((old) => old.key !== r.key)) : undefined}
        />
      ))}
      {rivals.length < 4 && (
        <button type="button" className="btn arena-start" onClick={() => setRivals([...rivals, entrant("codex_app_server")])}>
          <Icon name="plus" size={14} />
          {t("加一位")}
        </button>
      )}
      <p className="pc-hint">
        {t("Codex 会直接在副本里改文件。Claude、Gemini、Antigravity 在竞技场里不直接改文件，它们把完整文件写在回复里，由 Studio 写入副本。两种方式不完全对等。")}
      </p>
      <label htmlFor={`${id}-test`}>{t("测试命令（可不填）")}</label>
      <input
        id={`${id}-test`}
        className="pc-input"
        type="text"
        autoCorrect="off"
        autoCapitalize="none"
        spellCheck={false}
        placeholder="npm test"
        value={command}
        onChange={(e) => setCommand(e.target.value)}
      />
      <p className="pc-hint">{t("在每份副本里运行一次，不能联网，也不能写副本以外的地方。")}</p>
      <label htmlFor={`${id}-min`}>{t("每位最多用几分钟")}</label>
      <input
        id={`${id}-min`}
        className="pc-input arena-minutes"
        type="number"
        min={1}
        max={60}
        value={minutes}
        onChange={(e) => setMinutes(e.target.value)}
        required
      />
      <h2 className="section-heading">{t("裁判")}</h2>
      {judge ? (
        <EntrantFields
          title={t("裁判")}
          value={judge}
          accounts={state.accounts}
          onChange={setJudge}
          onRemove={() => setJudge(null)}
        />
      ) : (
        <button type="button" className="btn arena-start" onClick={() => setJudge(entrant("antigravity_acp"))}>
          <Icon name="plus" size={14} />
          {t("请一位裁判")}
        </button>
      )}
      <p className="pc-hint">{t("裁判只看到编号和改动，看不到是谁写的。参赛的账号和模型不能当裁判。")}</p>
      {problem && (
        <p className="pc-error" role="alert">
          {problem}
        </p>
      )}
      <button type="submit" className="btn btn-primary arena-start" disabled={busy || state.estopEngaged}>
        {busy ? t("正在开始") : t("开始比赛")}
      </button>
    </form>
  );
}

function Patch({ run, entry }: { run: ArenaRun; entry: Entry }): React.ReactElement {
  const { t } = useText();
  const [text, setText] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let stale = false;
    studioStore
      .api<{ patch: string }>(`/api/arena/${run.arena_id}/patch?label=${entry.label}`)
      .then((res) => !stale && setText(res.patch))
      .catch((err: unknown) => !stale && setProblem(describeError(err)));
    return () => {
      stale = true;
    };
  }, [run.arena_id, entry.label]);
  const lines = useMemo(() => {
    const files = (text ?? "").split(/^(?=diff --git )/m).filter(Boolean);
    return files.flatMap(parseDiff);
  }, [text]);
  return (
    <section className="arena-patch">
      <h3 className="pc-h3">{t("{label} 的改动", { label: entry.label })}</h3>
      {problem ? (
        <p className="pc-error">{problem}</p>
      ) : text === null ? (
        <p className="pc-hint">{t("正在读取")}</p>
      ) : (
        <pre className="diff-code" tabIndex={0} aria-label={t("{label} 的改动", { label: entry.label })}>
          {lines.map((l, i) => (
            <div key={i} className={`diff-line diff-line-${l.kind}`}>
              <span className="diff-gutter">{l.line}</span>
              <span>{l.text || " "}</span>
            </div>
          ))}
        </pre>
      )}
    </section>
  );
}

function elapsed(entry: Entry, now: number): string | null {
  if (entry.started_at_ms === null) return null;
  const seconds = Math.max(0, Math.round(((entry.ended_at_ms ?? now) - entry.started_at_ms) / 1000));
  return seconds < 60 ? say("{seconds} 秒", { seconds }) : say("{minutes} 分 {seconds} 秒", { minutes: Math.floor(seconds / 60), seconds: seconds % 60 });
}

function EntryCard({
  run,
  entry,
  now,
  shown,
  onToggle,
  onChange,
  canChange
}: {
  run: ArenaRun;
  entry: Entry;
  now: number;
  shown: boolean;
  onToggle: () => void;
  onChange: (label: string | null) => void;
  canChange: boolean;
}): React.ReactElement {
  const { t } = useText();
  const [status, tone] = ENTRY_STATUS[entry.status];
  const test = entry.test ? TEST_STATUS[entry.test.status] : null;
  const score = run.judge?.scores[entry.label];
  const time = elapsed(entry, now);
  const applied = run.applied?.label === entry.label;
  return (
    <article className="arena-card" data-applied={applied}>
      <header>
        <h3>{entry.label}</h3>
        <span className={`badge ${tone}`}>{t(status)}</span>
        {test && <span className={`badge ${test[1]}`}>{t(test[0])}</span>}
        {applied && <span className="badge ok">{t("已采用")}</span>}
      </header>
      <div className="arena-facts">
        <p>
          {nameOf(entry.provider)} · <code>{entry.model_id}</code>
          {unproven(entry.receipt) && t("（所选模型，厂商没有完整确认）")}
        </p>
        <p className="pc-hint">
          {entry.edits_directly ? t("直接改文件") : t("由 Studio 代写文件")}
          {time && t(" · 用时 {time}", { time })}
        </p>
        {entry.error && <p className="pc-error">{describeError(new Error(entry.error))}</p>}
        {entry.status === "done" && (
          <p>
            {t("改了 {count} 个文件", { count: entry.files.length })} <span className="arena-added">+{entry.added}</span>{" "}
            <span className="arena-removed">-{entry.removed}</span>
          </p>
        )}
        {score !== undefined && <p>{t("裁判评分：{score}", { score: score ?? t("未验证") })}</p>}
        {entry.test && entry.test.output && (
          <details>
            <summary>{t("测试输出")}</summary>
            <pre className="pc-pre" tabIndex={0}>
              {entry.test.output}
            </pre>
          </details>
        )}
        {entry.reply && (
          <details>
            <summary>{t("完整回复")}</summary>
            <pre className="pc-pre" tabIndex={0}>
              {entry.reply}
            </pre>
          </details>
        )}
      </div>
      {entry.status === "done" && (
        <footer className="pc-actions">
          <button type="button" className="btn" aria-pressed={shown} onClick={onToggle}>
            {shown ? t("收起改动") : t("看改动")}
          </button>
          {applied ? (
            <SteadyButton type="button" className="btn" disabled={!canChange} onClick={() => onChange(null)}>
              {t("撤销采用")}
            </SteadyButton>
          ) : (
            <SteadyButton
              type="button"
              className="btn btn-primary"
              disabled={!canChange || run.applied !== null}
              onClick={() => onChange(entry.label)}
            >
              {t("采用 {label}", { label: entry.label })}
            </SteadyButton>
          )}
        </footer>
      )}
    </article>
  );
}

function RunView({
  run,
  state,
  onChanged
}: {
  run: ArenaRun;
  state: StudioState;
  onChanged: () => Promise<void>;
}): React.ReactElement {
  const { t } = useText();
  const live = isLive(run);
  const [now, setNow] = useState(() => Date.now());
  const [shown, setShown] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (!live) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [live]);

  const done = run.contestants.filter((e) => e.status === "done");
  const visible = shown ?? (live ? [] : done.slice(0, 2).map((e) => e.label));
  const ticket = state.approvals.find((t) => t.status === "pending" && t.tool_name.startsWith("arena_"));

  const change = async (label: string | null) => {
    setProblem(null);
    setNote(null);
    setBusy(true);
    try {
      const res = await studioStore.gatedPost<{ run: ArenaRun }>(
        `/api/arena/${run.arena_id}/${label ? "apply" : "undo"}-winner`,
        label ? { label } : {},
        () => setNote(t("当前是 Ask 模式，请先批准下面的请求。"))
      );
      setNote(label ? t("已采用 {label}，改动了 {count} 个文件。", { label, count: res.run.applied?.files.length ?? 0 }) : t("已撤销，项目回到采用之前。"));
      await onChanged();
    } catch (err) {
      setNote(null);
      setProblem(`${label ? t("没有采用") : t("没有撤销")}：${describeError(err)}`);
    } finally {
      setBusy(false);
    }
  };
  const cancel = async () => {
    setProblem(null);
    try {
      await studioStore.api(`/api/arena/${run.arena_id}/cancel`, { method: "POST" });
    } catch (err) {
      setProblem(describeError(err));
    }
  };

  return (
    <div className="arena-run">
      <div className="arena-run-head">
        <p className="arena-task">{run.task}</p>
        {live && (
          <button type="button" className="btn btn-danger" onClick={() => void cancel()}>
            <Icon name="stop" size={14} />
            {t("停止比赛")}
          </button>
        )}
      </div>
      <p className="pc-hint" role="status">
        {t(RUN_STATUS[run.status])}
        {!live && t("，{count}/{total} 位交卷", { count: done.length, total: run.contestants.length })}
        {t(" · 起点 {commit} · {time}", { commit: run.base_commit.slice(0, 8), time: localTime(run.created_at_ms) })}
        {run.test_command && t(" · 测试命令：{command}", { command: run.test_command })}
      </p>
      {run.error && <p className="pc-error">{describeError(new Error(run.error.split(":")[0]))}</p>}
      {run.had_uncommitted && (
        <p className="pc-warn">{t("开始时你有未提交的改动，参赛者看不到它们。采用时如果改到同一处，会拒绝，不会覆盖你的内容。")}</p>
      )}
      {!live && done.length > 1 && (
        <p className="pc-hint">{t("每位只跑了一次，差异可能是偶然。Studio 不自动选胜者，由你决定。")}</p>
      )}
      {note && (
        <p className="pc-hint" role="status">
          {note}
        </p>
      )}
      {ticket && <ApprovalCard ticket={ticket} estopEngaged={state.estopEngaged} />}
      {problem && (
        <p className="pc-error" role="alert">
          {problem}
        </p>
      )}
      <div className="arena-cards">
        {run.contestants.map((entry) => (
          <EntryCard
            key={entry.label}
            run={run}
            entry={entry}
            now={now}
            shown={visible.includes(entry.label)}
            canChange={!live && !busy && !state.estopEngaged}
            onChange={(label) => void change(label)}
            onToggle={() =>
              setShown(visible.includes(entry.label) ? visible.filter((l) => l !== entry.label) : [...visible, entry.label])
            }
          />
        ))}
      </div>
      {run.judge && (
        <p className="pc-hint">
          {t("裁判 {name} · {model}：", { name: nameOf(run.judge.provider), model: run.judge.model_id })}
          {unproven(run.judge.receipt) && t("（所选模型，厂商没有完整确认）")}
          {run.judge.contaminated
            ? t("有改动里夹带了评分结果或证据路径，没有交给裁判，记为未验证。")
            : run.judge.reason || t("没有给出可用的分数，记为未验证。")}
          {Object.values(run.judge.scores).some((s) => s !== null) && t(" 裁判只评了一次，分数仅供参考。")}
          {run.judge.same_vendor_as.length > 0 && t(" 裁判和 {names} 来自同一家，可能有偏向。", { names: joinText(run.judge.same_vendor_as, "、") })}
          {run.judge.clipped && t(" 有改动太长，裁判没有看全。")}
        </p>
      )}
      {visible.length > 0 && (
        <div className="arena-patches">
          {done
            .filter((e) => visible.includes(e.label))
            .map((e) => (
              <Patch key={`${run.arena_id}-${e.label}`} run={run} entry={e} />
            ))}
        </div>
      )}
    </div>
  );
}

export function ArenaDialog({
  dialogRef,
  state
}: {
  dialogRef: RefObject<HTMLDialogElement | null>;
  state: StudioState;
}): React.ReactElement {
  const { t } = useText();
  const open = useDialogOpen(dialogRef);
  const [runs, setRuns] = useState<ArenaRun[]>([]);
  const [picked, setPicked] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const res = await studioStore.api<{ runs: ArenaRun[] }>("/api/arena/runs");
      setRuns(res.runs);
      setProblem(null);
    } catch (err) {
      setProblem(t("比赛记录没有读出来：{reason}", { reason: describeError(err) }));
    }
  }, []);

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh, state.arenaRevision, state.activeWorkspaceId]);

  const rec = useRecorder();
  const ledger = picked === LEDGER;
  const current = ledger ? undefined : runs.find((r) => r.arena_id === (picked ?? runs.find(isLive)?.arena_id));
  return (
    <dialog ref={dialogRef} className="pc-dialog" aria-labelledby="arena-title" {...LIGHT_DISMISS}>
      {open && (
        <div className="pc-shell">
          <header className="pc-head">
            <h1 id="arena-title" className="pc-title">
              {t("竞技场")}
            </h1>
            <span className="pc-sub">{t("同一个任务，几位模型各做一份，你来选")}</span>
            <button type="button" className="btn pc-icon-btn" aria-label={t("关闭竞技场")} onClick={() => dialogRef.current?.close()}>
              <Icon name="close" size={16} />
            </button>
          </header>
          <div className="pc-body">
            <nav className="pc-nav" aria-label={t("比赛记录")}>
              <button type="button" className="pc-nav-item" aria-current={!current && !ledger} onClick={() => setPicked("")}>
                <span>{t("新比赛")}</span>
                <Icon name="plus" size={14} />
              </button>
              {runs.map((r) => (
                <button
                  key={r.arena_id}
                  type="button"
                  className="pc-nav-item"
                  aria-current={current?.arena_id === r.arena_id}
                  onClick={() => setPicked(r.arena_id)}
                >
                  <span className="arena-nav-text">
                    <span>{r.task}</span>
                    <span className="pc-hint">
                      {t(RUN_STATUS[r.status])} · {localTime(r.created_at_ms)}
                    </span>
                  </span>
                </button>
              ))}
              <details className="arena-ledger-disclosure" open={ledger || Boolean(rec.targetId) || undefined}>
                <summary>{t("更多工具")}</summary>
                <button type="button" className="pc-nav-item" aria-current={ledger} onClick={() => setPicked(LEDGER)}>
                  <span className="arena-nav-text">
                    <span>{t("效率账本")}</span>
                    {rec.targetId && <span className="pc-hint">{t("正在为「{label}」记录", { label: rec.targetLabel })}</span>}
                  </span>
                  <Icon name="note" size={14} />
                </button>
              </details>
            </nav>
            <section className="pc-panel">
              {problem && <p className="pc-error">{problem}</p>}
              {ledger ? (
                <EfficiencyLedger />
              ) : current ? (
                <RunView key={current.arena_id} run={current} state={state} onChanged={refresh} />
              ) : (
                <NewRun
                  state={state}
                  onStarted={(run) => {
                    setRuns((old) => [run, ...old]);
                    setPicked(run.arena_id);
                  }}
                />
              )}
            </section>
          </div>
        </div>
      )}
    </dialog>
  );
}
