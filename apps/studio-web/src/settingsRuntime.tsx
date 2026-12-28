import { localCapture } from "./localOperations.ts";
import React, { useEffect, useState } from "react";
import { QueueBar } from "./Composer";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import { HostAccessSettings } from "./HostAccessSettings";
import { LoopControl } from "./LoopControl";
import { ActionStatus, Row, Section, useAction } from "./settingsKit";
import { describeError, OfficialCliInventory, StudioState, studioStore, VoiceEngineView } from "./store";
import { StorageSection } from "./settingsStorage";
import { UnresolvedIntents } from "./UnresolvedIntents";
import { useText } from "./usePrefs.ts";
import { anchorSummary, voiceFaultText } from "./VoiceSession";

interface Budget {
  root_task_id: string;
  limit_units: number;
  spent_units: number;
}

function BudgetItem({ budget, onSaved }: { budget: Budget; onSaved: () => Promise<void> }): React.ReactElement {
  const { t } = useText();
  const { busy, message, failed, run } = useAction();
  const [limit, setLimit] = useState(String(budget.limit_units));
  return (
    <li className="set-item">
      <Row
        title={<code>{budget.root_task_id}</code>}
        hint={t("已用 {spent} / 上限 {limit}", {
          spent: budget.spent_units.toLocaleString("en-US"),
          limit: budget.limit_units.toLocaleString("en-US")
        })}
      >
        <form
          className="set-inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              await studioStore.api("/api/kernel/budget", {
                method: "POST",
                body: JSON.stringify({ root_task_id: budget.root_task_id, limit_units: Number(limit) })
              });
              await onSaved();
              return t("已保存。");
            });
          }}
        >
          <input
            type="number"
            className="set-input"
            required
            min={0}
            step={1}
            aria-label={t("{name} 的上限", { name: budget.root_task_id })}
            value={limit}
            onChange={(e) => setLimit(e.target.value)}
          />
          <button type="submit" className="btn-mini" disabled={busy || limit === String(budget.limit_units)}>
            {t("保存上限")}
          </button>
        </form>
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
    </li>
  );
}

function Budgets({ revision }: { revision: number }): React.ReactElement {
  const { t, known } = useText();
  const [budgets, setBudgets] = useState<Budget[] | null>(null);
  const [problem, setProblem] = useState("");
  const load = async () => {
    const res = await studioStore.api<{ budgets: Budget[] }>("/api/kernel/budget");
    setBudgets(res.budgets);
  };
  useEffect(() => {
    setProblem("");
    load().catch((err: unknown) => setProblem(describeError(err)));
  }, [revision]);
  return (
    <Section id="budgets" note={t("一个单位约等于 1000 个 token。用到上限后，这个任务的新请求会被拦下。普通对话没有预算。")}>
      {problem && <ActionStatus message={known(problem)} failed />}
      {budgets?.length === 0 && <p className="set-empty">{t("没有设过预算的任务。")}</p>}
      {budgets && budgets.length > 0 && (
        <ul className="set-list">
          {budgets.map((budget) => (
            <BudgetItem key={budget.root_task_id} budget={budget} onSaved={load} />
          ))}
        </ul>
      )}
    </Section>
  );
}

export function TasksPage({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const stop = useAction();
  const reload = useAction();
  const [revision, setRevision] = useState(0);
  const loop = state.loop?.threadId === state.activeThreadId ? state.loop : null;
  const carriedOver = loop !== null && loop.checkpoint?.target_thread_id === loop.threadId;
  const quiet = !loop || (!loop.halt && !loop.reminders.some((r) => r !== "cache_expired") && !carriedOver);
  return (
    <>
      <HostAccessSettings />
      <Section
        id="current-reply"
        actions={
          <button
            type="button"
            className="btn"
            aria-disabled={reload.busy}
            onClick={() => {
              if (reload.busy) return;
              setRevision((r) => r + 1);
              void reload.run(async () => {
                await Promise.all([
                  studioStore.refreshQueue(),
                  studioStore.refreshLoop(),
                  studioStore.refreshUnresolvedIntents()
                ]);
                return "";
              });
            }}
          >
            <Icon name="refresh" size={13} />
            {t("刷新")}
          </button>
        }
      >
        {reload.message && <ActionStatus {...reload} />}
        <Row title={state.turnBusy ? t("正在回复") : t("当前没有正在生成的回复。")}>
          {state.turnBusy && (
            <button
              type="button"
              className="btn btn-danger"
              disabled={stop.busy}
              onClick={() =>
                void stop.run(async () => {
                  await studioStore.cancelActiveTurn();
                  return "";
                })
              }
            >
              {t("停止")}
            </button>
          )}
        </Row>
        {stop.message && <ActionStatus {...stop} />}
      </Section>
      <Section id="loop" note={t("同一个错误连续出现，或连续没有进展时，话题会先暂停。预算用完时会直接停止。")}>
        {loop && (
          <Row title={t("上下文长度")}>
            <span className="set-value">
              {t("约 {count} token", { count: loop.contextTokens.toLocaleString("en-US") })}
            </span>
          </Row>
        )}
        {quiet ? (
          <p className="set-empty">{t("本话题没有暂停，也没有需要处理的提醒。")}</p>
        ) : (
          <LoopControl key={state.activeThreadId} loop={loop} estopEngaged={state.estopEngaged} />
        )}
      </Section>
      <Section id="queue">
        {state.threadQueue.length === 0 && <p className="set-empty">{t("没有排队的消息。")}</p>}
        <QueueBar state={state} />
      </Section>
      <Section id="unresolved" note={t("应用意外退出时，结果不明的动作不会自动重做，需要你核对后再标记。")}>
        {state.unresolvedIntents.length === 0 && <p className="set-empty">{t("没有待核对的动作。")}</p>}
        <UnresolvedIntents state={state} />
      </Section>
      <Budgets revision={revision} />
    </>
  );
}

function Status({ ok, children }: { ok: boolean; children: React.ReactNode }): React.ReactElement {
  return (
    <span className="set-badge" data-tone={ok ? "ok" : "warn"}>
      {children}
    </span>
  );
}

const CLIS: ReadonlyArray<{ key: keyof OfficialCliInventory; name: string }> = [
  { key: "codex", name: "Codex" },
  { key: "claude", name: "Claude Code" },
  { key: "gemini", name: "Gemini" },
  { key: "agy_acp", name: "Antigravity" }
];

const PHASES: Record<VoiceEngineView["phase"], Message> = {
  cold: "未加载",
  starting: "正在加载",
  protocol_ready: "正在加载",
  model_loaded: "已加载",
  failed: "加载失败"
};

function EngineRow({
  name,
  installed,
  engine
}: {
  name: string;
  installed: boolean;
  engine: VoiceEngineView;
}): React.ReactElement {
  const { t, known } = useText();
  const { phase, device, reason } = engine;
  return (
    <Row
      title={name}
      hint={
        <>
          {t(PHASES[phase])}
          {device && ` · ${device === "gpu_metal" ? "GPU" : "CPU"}`}
          {phase === "failed" && reason && ` · ${known(voiceFaultText(reason))}`}
        </>
      }
    >
      <Status ok={installed}>{installed ? t("模型已下载") : t("缺少模型")}</Status>
    </Row>
  );
}

const CHECK_FAILURES: Record<string, Message> = {
  transcript_mismatch: "识别结果和原文不一致。",
  text_held: "识别结果和原文不一致。",
  no_audio_synthesized: "没有合成出可用的声音。",
  audio_held: "没有合成出可用的声音。",
  audio_not_finite: "没有合成出可用的声音。",
  engine_process_left_running: "自检用的语音进程没有正常退出。"
};

interface VoiceReport {
  ok: boolean;
  failure: string | null;
  spoken: string;
  heard: string;
  audio_ms: number;
  first_chunk_ms: number;
  recognition_ms: number;
  recognition_device: VoiceEngineView["device"];
  engines_exited: boolean;
  limitation: string;
}

function VoiceCheck({ estopEngaged }: { estopEngaged: boolean }): React.ReactElement {
  const { t, known } = useText();
  const { busy, message, failed, run } = useAction();
  const [report, setReport] = useState<VoiceReport | null>(null);
  const reasonFor = (failure: string) => {
    const code = failure.split(":")[0];
    return known(CHECK_FAILURES[code] ?? voiceFaultText(code));
  };
  const seconds = (ms: number) => t("{count} 秒", { count: (ms / 1000).toFixed(2) });
  return (
    <Section
      id="voice-check"
      note={t("让 Serena 合成一句话，再交给听写模型识别。不使用麦克风和扬声器。需要依次加载两个模型，可能要几十秒。")}
    >
      <Row title={t("检查本地语音模型")}>
        <button
          type="button"
          className="btn"
          disabled={busy || estopEngaged}
          onClick={() =>
            void run(async () => {
              setReport(null);
              const res = await studioStore.api<{ report: VoiceReport }>("/api/voice/self-check", { method: "POST" });
              setReport(res.report);
              return "";
            })
          }
        >
          {busy ? t("正在检查…") : t("开始自检")}
        </button>
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
      {report && (
        <div role="status" className="set-rows-inner">
          <Row
            title={t("自检结果")}
            hint={report.failure && reasonFor(report.failure)}
          >
            <Status ok={report.ok}>{report.ok ? t("通过") : t("没有通过")}</Status>
          </Row>
          {report.heard && (
            <>
              <Row title={t("合成的原文")}>
                <span className="set-value set-value-text">{report.spoken}</span>
              </Row>
              <Row title={t("识别到的内容")}>
                <span className="set-value set-value-text">{report.heard}</span>
              </Row>
              <Row title={t("听到第一段声音前的等待")}>
                <span className="set-value">{seconds(report.first_chunk_ms)}</span>
              </Row>
              <Row title={t("识别用时")}>
                <span className="set-value">
                  {seconds(report.recognition_ms)}
                  {report.recognition_device && ` · ${report.recognition_device === "gpu_metal" ? "GPU" : "CPU"}`}
                </span>
              </Row>
            </>
          )}
          <p className="note">{known(report.limitation)}</p>
        </div>
      )}
    </Section>
  );
}

interface DoctorReply {
  ok: boolean;
  error?: string;
  doctor?: { version?: string; capabilities?: Record<string, unknown> };
}

const PERMISSIONS = [
  { key: "screen_capture_access", label: "屏幕录制" },
  { key: "ax_trusted", label: "辅助功能" },
  { key: "input_monitoring_access", label: "输入监控" },
  { key: "post_event_access", label: "控制键盘和鼠标" }
] as const;

function HyperdiveCheck(): React.ReactElement {
  const { t, known } = useText();
  const { busy, message, failed, run } = useAction();
  const [reply, setReply] = useState<DoctorReply | null>(null);
  const capabilities = reply?.doctor?.capabilities;
  return (
    <Section id="hyperdive-check" note={t("只读取系统授权状态，不会截屏，也不会移动鼠标。权限要在 macOS 的系统设置里修改。")}>
      <Row title={t("桌面控制需要的系统权限")}>
        <button
          type="button"
          className="btn"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              setReply(await studioStore.api<DoctorReply>("/api/hyperdive/doctor"));
              return "";
            })
          }
        >
          {t("开始自检")}
        </button>
      </Row>
      {message && <ActionStatus message={message} failed={failed} />}
      {reply && (
        <div role="status" className="set-rows-inner">
          {reply.ok && capabilities ? (
            PERMISSIONS.map(({ key, label }) => (
              <Row key={key} title={t(label)}>
                <Status ok={capabilities[key] === true}>
                  {capabilities[key] === true ? t("已允许") : t("未允许")}
                </Status>
              </Row>
            ))
          ) : (
            <p className="note note-danger">
              {known(describeError(new Error(reply.error || "hyperdive_check_failed")))}
            </p>
          )}
        </div>
      )}
    </Section>
  );
}

const VERDICTS: Record<string, Message> = {
  UNVERIFIED: "未验证",
  CONDITIONS_NOT_MET: "条件未满足"
};

interface LocalReport { enabled: boolean; lost: number; log: string; dive?: string; replay?: string }

function LocalActivity(): React.ReactElement {
  const { t } = useText();
  const [report, setReport] = useState<LocalReport>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState(false);
  const [clear, ask] = useState(false);
  const command = async (op: "status" | "enable" | "disable" | "replay" | "clear") => {
    setPending(true);
    setError(false);
    ask(false);
    try {
      const next = await studioStore.api<LocalReport>("/api/diagnostics/local", {
        method: "POST", body: JSON.stringify({ op })
      });
      localCapture(next.enabled);
      setReport(next);
    } catch {
      setError(true);
    } finally {
      setPending(false);
    }
  };
  useEffect(() => { void command("status"); }, []);
  return (
    <Section id="local-activity" note={t("记录界面操作类别、请求耗时和结果。不会保存输入内容、按键值、语音、截图或账户。最多保留 3 份各 2 MiB 的日志，回放只在本机查看。")}>
      {error && <p role="alert">{t("本机操作记录不可用")}</p>}
      {report && <>
        <Row title={report.enabled ? t("正在记录") : t("已暂停记录")} hint={report.lost > 0 ? t("未写入的事件")+" "+report.lost : undefined}>
          <button type="button" className="btn" disabled={pending} onClick={() => void command(report.enabled ? "disable" : "enable")}>
            {report.enabled ? t("暂停记录") : t("继续记录")}
          </button>
        </Row>
        <div className="set-block" aria-live="polite" style={{overflowWrap:"anywhere",userSelect:"text"}}>
          <div>{t("操作日志")}<br/><code>{report.log}</code></div>
          {report.dive && <p>{t("最近一次桌面任务")}<br/><code>{report.dive}</code></p>}
          {report.replay && <p>{t("最近 500 条操作")}<br/><code>{report.replay}</code></p>}
        </div>
        <Row title={t("生成本地回放")} hint={t("包含最近的操作和任务结果。回放只显示步骤，不会再次操作电脑。")}>
          <button type="button" className="btn" disabled={pending} onClick={() => void command("replay")}>{t("生成本地回放")}</button>
        </Row>
        <Row title={t("清除操作记录")} hint={t("清除不会影响聊天和原有桌面任务证据。")}>
          {clear && <button type="button" className="btn" onClick={()=>ask(false)}>{t("取消")}</button>}
          <button type="button" data-no-log="" className="btn btn-danger" disabled={pending} onClick={()=> clear ? void command("clear") : ask(true)}>
            {clear ? t("确认清除本机日志和回放") : t("清除操作记录")}
          </button>
        </Row>
      </>}
    </Section>
  );
}

export function DiagnosticsPage({ state }: { state: StudioState }): React.ReactElement {
  const { t, known } = useText();
  const { busy, message, failed, run } = useAction();
  const { egressStatus: egress, voiceAssets: assets } = state;
  const verdict = (code: string) => (VERDICTS[code] ? `${t(VERDICTS[code])}（${code}）` : code);

  useEffect(() => {
    void studioStore.refreshEgressStatus();
    void studioStore.refreshVoice().catch(() => undefined);
  }, []);

  return (
    <>
      <LocalActivity />
      <Section id="clis" note={t("只检查程序是否存在，不检查是否已登录。新安装后，重启应用才会重新检测。")}>
        {CLIS.map(({ key, name }) => {
          const cli = state.officialClis?.[key];
          return (
            <Row key={key} title={name} hint={cli?.binary_path && <code>{cli.binary_path}</code>}>
              <Status ok={cli?.available === true}>{cli?.available ? t("已找到") : t("没有找到")}</Status>
            </Row>
          );
        })}
      </Section>
      <Section id="voice-engines" note={t("听写和朗读都在本机完成，不会改用云端。")}>
        <EngineRow name={t("听写")} installed={assets?.hf_cache_has_qwen3_asr === true} engine={state.voice.engines.asr} />
        <EngineRow name="Serena" installed={assets?.hf_cache_has_qwen3_tts === true} engine={state.voice.engines.tts} />
        <Row title={t("Serena 原声纹")}>
          <Status ok={state.voice.anchor?.verified === true}>{known(anchorSummary(state.voice.anchor))}</Status>
        </Row>
        <Row title={t("断网沙箱")} hint={t("语音进程在里面运行，不能访问网络。")}>
          <Status ok={assets?.strict_offline_sandbox_available === true}>
            {assets?.strict_offline_sandbox_available ? t("可用") : t("不可用")}
          </Status>
        </Row>
      </Section>
      <VoiceCheck estopEngaged={state.estopEngaged} />
      <HyperdiveCheck />
      <StorageSection estopEngaged={state.estopEngaged} />
      <Section id="egress" note={t("每次向外发送内容都会留下一条脱敏记录，记录首尾相连，改动任何一条都能查出来。")}>
        <Row
          title={t("记录是否完整")}
          hint={egress?.chain_valid ? t("已核对 {count} 条。", { count: egress.verified_count ?? 0 }) : undefined}
        >
          {egress && (
            <Status ok={egress.chain_valid}>
              {egress.chain_valid
                ? t("完整")
                : egress.seq === undefined
                  ? t("无法核对")
                  : t("第 {seq} 条被改动", { seq: egress.seq })}
            </Status>
          )}
          <button
            type="button"
            className="btn-mini"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await studioStore.refreshEgressStatus();
                return t("已重新核对。");
              })
            }
          >
            {t("重新核对")}
          </button>
        </Row>
        {message && <ActionStatus message={message} failed={failed} />}
      </Section>
      <Section id="about">
        <Row title={t("产品判定")}>
          <span className="set-value">{verdict(state.productVerdict)}</span>
        </Row>
        <Row title={t("发布授权")}>
          <span className="set-value">{verdict(state.releaseAuth)}</span>
        </Row>
        <Row title={t("产品使命")} hint={known(state.northStarMission)} />
      </Section>
    </>
  );
}
