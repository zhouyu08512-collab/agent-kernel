import { diveReplies, type DiveSpeech } from "./diveSpeech.ts";
import { DiveFollowups, receiptText, type DiveReceipt } from "./diveFollowups.ts";
import { DiveConsent } from "./DiveConsent";
import { activeDive, diveFence, DiveTabs, DiveModel, useDiveModel, type DiveUtterance } from "./DiveSession";
import React, { useCallback, useEffect, useRef, useState } from "react";
import { CustomSelect } from "./CustomSelect";
import {
  DEFAULT_DESKTOP_GOAL,
  DEFAULT_DESKTOP_MAX_ROUNDS,
} from "./desktopTaskDefaults.ts";
import { describeError, StudioState, studioStore } from "./store";
import "./desktopTask.css";
import { say } from "./say.ts";
import { useText } from "./usePrefs.ts";

interface RunningApp {
  bundle_id: string;
  name: string;
}

interface PendingTask {
  pending_id: string;
  project_id: string;
  thread_id: string;
  client_window_id: string;
  intent_digest: string;
  target_app: string;
  user_words: string;
  options: { choice: string; literal: string }[];
  question: { kind: "leading_zero"; token: string } | { kind: "saved_scene" } | null;
  plan: { desktop_scope?: boolean; model_id: string; account_label: string | null; mode: string; expected_display: string | null; web_url: string | null };
  expires_in_ms: number;
}

interface TaskReply extends DiveReceipt {
  pending?: PendingTask;
  ok?: boolean;
  error?: string;
  evidence_dir?: string;
  evidence_audit?: { dispatched_steps?: number; verified_steps?: number; ok?: boolean; foreground_verified?: boolean; finished?: boolean; unconfirmed_releases?: number; frames?: number; observed_window?: {window_id?: number; application?: string; pid?: number; start_time_us?: number} } | null;
  result?: {
    dry_run?: boolean;
    requested_model?: string;
    confirmed_model?: string;
    outcome?: {
      completed: boolean; reviewed_result?: string; completion_summary?: string;
      stop_reason?: string; actions_dispatched?: number; actions_verified?: number;
    };
    display_check?: { expected: string; matched: boolean | null; read?: string[] } | null;
    scene_check?: { changed: boolean } | null;
  };
}

interface Outcome {
  good: boolean;
  text: string;
  detail: TaskReply | null;
}

function singleTaskUrl(goal: string): string | null {
  const urls = goal.match(/https?:\/\/[^\s，。！？、<>]+/gi);
  if (urls?.length !== 1) return null;
  const url = URL.parse(urls[0]);
  return url && !url.username && !url.password ? urls[0] : null;
}

const APP_HINTS: [RegExp, string][] = [
  [/\bChrome\b|谷歌浏览器|打开浏览器|启动浏览器|open (?:the )?browser/i,"com.google.Chrome"],
  [/Safari|苹果浏览器/i,"com.apple.Safari"],
  [/计算器|calculator/i, "com.apple.calculator"],
  [/文本编辑(?:器)?(?:里|中|内|应用|程序)|\btextedit\b/i, "com.apple.TextEdit"],
  [/备忘录|\bnotes\b/i, "com.apple.Notes"],
  [/blender/i, "org.blenderfoundation.blender"]
];

function desktopEntry(request: string, apps: RunningApp[]): string {
  const text = request.replace(/https?:\/\/[^\s，。！？、<>]+/gi, " ").toLowerCase();
  const matches: { index: number; id: string }[] = [];
  for (const [pattern, id] of APP_HINTS) {
    const index = text.search(pattern);
    if (index >= 0) matches.push({index,id});
  }
  for (const app of apps) {
    const name = app.name.trim().toLowerCase();
    if (!app.bundle_id || name.length < 2) continue;
    const index = text.indexOf(name);
    if (index >= 0 && !/[a-z0-9]/.test(text[index-1] ?? "") && !/[a-z0-9]/.test(text[index+name.length] ?? "")) matches.push({index,id:app.bundle_id});
  }
  const first = matches.sort((a,b)=>a.index-b.index)[0];
  if (!first || /不要|别打开|不用|禁止|don't|do not/i.test(text)) return "";
  return first.id;
}

function choiceText(choice: string): string {
  const decimal = /^按小数:(.+)$/.exec(choice);
  if (decimal) return say("按小数:{number}", { number: decimal[1] });
  const whole = /^按整数:(.+)$/.exec(choice);
  if (whole) return say("按整数:{number}", { number: whole[1] });
  if (choice === "确认执行") return say("确认执行");
  return choice === "已保存，确认执行" ? say("已保存，确认执行") : choice;
}

function explain(code: string): string {
  if (code.includes("secure_mask_unverifiable")) return say("无法确认窗口内的敏感区域，已停止发送画面和操作。可在设置的本机操作记录中查看详情。");
  const parts = code.split(/[^a-zA-Z0-9_]+/);
  if (parts.includes("type_text_action_must_have_non_empty_text")) return say("模型返回的输入文字为空，已拦下这次输入。");
  if (parts.includes("desktop_start_requires_studio_foreground")) return say("任务启动时 AK Studio 不在前台，未能接续。");
  if (parts.includes("desktop_entry_uncertain")) return say("无法确定要操作哪个应用，请指明应用名。");
  if (parts.includes("desktop_entry_requires_single_open_app")) return say("模型未选出唯一的起始应用，尚未开始操作。");
  if (parts.includes("app_switch_interrupted")) return say("切换应用时控制状态发生变化，已停止输入。");
  if (parts.includes("desktop_resume_target_changed")) return say("续接时目标窗口已变化，未继续输入。");
  if (parts.includes("desktop_target_not_front")) return say("无法确认目标窗口在前台，已停止输入。");
  if (parts.includes("desktop_app_identity_unknown")) return say("未能确认目标应用的身份，已停止输入。");
  if (parts.includes("foreground_unverified")) return say("无法核实目标窗口已在前台，请查看任务记录。");
  if (parts.includes("creation_not_verified")) return say("已有操作，但画面无法证明已新建。请先查看原窗口，避免重复新建。");
  if (parts.includes("no_verified_operation_evidence")) return say("未取得足以核实任务完成的操作证据，已停止输入。");
  if (/app_not_found/.test(code)) return say("未能确认目标应用，请在任务中写明应用名。");
  if (/application_not_on_dock|desktop_spotlight_not_verified|desktop_search_mismatch|dock_target/.test(code)) return say("未能通过程序坞或聚焦搜索确认新窗口，已停止输入。");
  if (/human_|double_escape/.test(code)) return say("任务已停止。请在目标应用中查看进度。");
  if (code.startsWith("refused_done:")) return say("没有足够的新画面核实结果。已停止输入，请查看任务记录。");
  const blocked = /^visual_planner_blocked:(.+)/s.exec(code);
  if (blocked) return say("模型说做不下去了：{reason}", { reason: blocked[1] });
  if (/^vision_(model_mismatch|unconfirmed_selection|model_or_image)/.test(code)) return say("实际用的模型和你选的不一致，或这个模型看不了图，没有继续。");
  if (code.startsWith("vision_refused")) return say("模型想调用工具，已拦下并停止任务。");
  if (code.startsWith("vision_")) return say("看屏模型没有正常回答，操作已停下（{code}）。", { code: code.split(":")[0] });
  const inner = code.replace(/^(aborted|refused|refused_done|connect_vision_planner_failed|dispatch_aborted\([^)]*\)):/, "");
  if (inner !== code) return explain(inner);
  const known = code.split(":")[0];
  const text = describeError(known);
  return text === known ? say("没有完成：{code}", { code }) : text;
}

function describe(reply: TaskReply, stopped: boolean): Outcome {
  const check = reply.result?.display_check;
  if (reply.result?.dry_run) return { good: true, text: say("配置可用。没有动鼠标和键盘。"), detail: reply };
  if (reply.error === "result_not_verified" && check) {
    const { expected, read } = check;
    const text = read?.length
      ? say("操作做完了，但结果对不上：应为 {expected}，读到的是“{read}”。", { expected, read: read.join(" / ") })
      : say("操作做完了，但结果对不上：应为 {expected}，没有读到显示内容。", { expected });
    return { good: false, text, detail: reply };
  }
  if (!reply.ok && stopped) return { good: false, text: say("桌面任务已中断。做到哪一步请看目标应用。"), detail: reply };
  if (!reply.ok) return { good: false, text: explain(reply.error ?? "hyperdive_task_failed"), detail: reply };
  const audit = reply.evidence_audit;
  const receipt = reply.result?.outcome;
  if (audit?.foreground_verified === true || receipt?.stop_reason === "foreground_verified") {
    const window = audit?.observed_window;
    const id = window?.application;
    const valid = reply.ok === true && audit?.foreground_verified === true && receipt?.stop_reason === "foreground_verified"
      && audit.ok === true && audit.finished === true && audit.unconfirmed_releases === 0 && audit.frames === 1
      && typeof id === "string" && id.length <= 155 && id.includes(".")
      && !/^[.-]|[^A-Za-z0-9._-]/.test(id)
      && [window?.pid, window?.start_time_us, window?.window_id].every(n => Number.isSafeInteger(n) && (n ?? 0) > 0)
      && (window?.pid ?? 0) <= 0x7fffffff && (window?.window_id ?? 0) <= 0xffffffff
      && receipt.completed === true
      && [audit.dispatched_steps, audit.verified_steps, receipt.actions_dispatched, receipt.actions_verified].every(n => n === 0);
    return { good: valid, text: valid ? say("已核对目标窗口在前台。未执行应用内操作。") : say("无法核实目标窗口已在前台，请查看任务记录。"), detail: reply };
  }
  const reviewed = receiptText(receipt?.reviewed_result);
  const summary = receiptText(receipt?.completion_summary);
  if (audit?.ok !== true || audit.finished !== true || audit.unconfirmed_releases!==0 || receipt?.completed !== true
     || receipt.stop_reason !== "done_with_observation" || !Number.isSafeInteger(audit.dispatched_steps) || !Number.isSafeInteger(audit.verified_steps)
     || (audit.verified_steps??0)<1 || (audit.verified_steps??0)>(audit.dispatched_steps??0)
     || audit.dispatched_steps!==receipt.actions_dispatched || audit.verified_steps!==receipt.actions_verified || (check
       ? check.matched !== true || !receiptText(check.expected)
       : !reviewed && !summary)) {
    return { good:false, text:explain("refused_done:no_verified_operation_evidence"), detail:reply };
  }
  if (reply.result?.scene_check && !reply.result.scene_check.changed) {
    return { good: false, text: say("操作做完了，但没有确认到场景已更换，请自己看一眼。"), detail: reply };
  }
  const text = check
    ? say("完成，显示结果 {expected}，已核对。", { expected: receiptText(check.expected) })
    : reviewed
      ? say("已通过前后画面复核。{proof}", { proof: reviewed })
      : say("任务结果（模型报告）{summary}", { summary });
  return { good: true, text, detail: reply };
}

export function DesktopTaskCard({ active, state }: { active: boolean; state: StudioState }): React.ReactElement {
  const { t } = useText();
  const [apps, setApps] = useState<RunningApp[]>([]);
  const [goal, setGoal] = useState(DEFAULT_DESKTOP_GOAL);
  const {backend,account,model,effort,session}=useDiveModel(state);
  const [mode, setMode] = useState("drive_mixed");
  const [live,setLive]=useState<{stream:null|{frame:number;id:string;yielding?:boolean};history:{goal:string;model:string;confirmed_model?:string;effort?:string;state:string;at_ms:number;timing_turns?:number}[]}|null>(null);
  const [missing,setMissing]=useState(false);
  const sending=useRef(false);
  const nextVoice=useRef(new DiveFollowups());
  const pendingSpeech = useRef<DiveSpeech | undefined>(undefined);
  const [hasSupplement,setHasSupplement]=useState(false);
  const owner=diveFence(state);
  const taskUrl=useRef("");
  const clearSupplement=()=>{
    nextVoice.current.reset();
    setHasSupplement(false);
  };
  React.useLayoutEffect(()=>{
    let current=diveFence(studioStore.getSnapshot());
    const changed=()=>{
      const stamp=diveFence(studioStore.getSnapshot());
      if(stamp===current)return;
      current=stamp;
      if(!nextVoice.current.owns(stamp))clearSupplement();
    };
    const unsubscribe=studioStore.subscribe(changed);
    window.addEventListener("storage",changed);
    window.addEventListener("dive-profile-change",changed);
    return ()=>{
      unsubscribe();
      window.removeEventListener("storage",changed);
      window.removeEventListener("dive-profile-change",changed);
      nextVoice.current.reset();
    };
  },[]);
  const [maxRounds, setMaxRounds] = useState(DEFAULT_DESKTOP_MAX_ROUNDS);
  const [busy, setBusy] = useState<"" | "check" | "ask" | "run">("");
  const [pending, setPending] = useState<PendingTask | null>(null);
  const [secondsLeft, setSecondsLeft] = useState(0);
  const [outcome, setOutcome] = useState<Outcome | null>(null);

  useEffect(()=>{
    setOutcome(null);setLive(null);setMissing(false);setPending(null);setGoal("");setMode("drive_mixed");
  },[session]);
  const outcomeRef = useRef<HTMLDivElement>(null);

  const loadApps = useCallback(async () => {
    const res = await studioStore.apiResult<{ apps?: RunningApp[] }>("/api/hyperdive/apps");
    if (res.ok && res.body.apps) setApps(res.body.apps);
  }, []);

  useEffect(() => {
    if (!active) return;
    void loadApps();
    const refresh = () => void loadApps();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [active, loadApps]);

  useEffect(() => {
    if (!pending) return;
    const deadline = performance.now() + pending.expires_in_ms;
    const tick = () => setSecondsLeft(Math.max(0, Math.ceil((deadline - performance.now()) / 1000)));
    tick();

    const timer = window.setInterval(tick, 250);
    return () => window.clearInterval(timer);
  }, [pending]);

  useEffect(() => {
    if (outcome) outcomeRef.current?.focus();
  }, [outcome]);

  const stale =
    pending !== null &&
    (secondsLeft === 0 ||
      state.estopEngaged ||
      pending.project_id !== state.activeWorkspaceId ||
      pending.thread_id !== session || state.hyperdiveHalted);

  const isolatedUrl = singleTaskUrl(goal);
  const appName = (id: string) => apps.find((a) => a.bundle_id === id)?.name ?? id;

  useEffect(()=>{
    if (!state.hyperdiveSession.running || state.hyperdiveHalted || state.estopEngaged) {
      setPending(null); setLive(null); return;
    }
    if (!active && !busy) return;
    let valid=true;
    let timer=0;
    const refresh=async()=>{
      try{
        const next=await studioStore.api<NonNullable<typeof live> & {project_id:string}>("/api/hyperdive/session/"+session);
        if(valid && next.project_id===state.activeWorkspaceId) {setLive(next);setMissing(false);}
      }catch{if(valid){setMissing(true);setLive(null);}}
      if(valid && busy)timer=window.setTimeout(refresh,750);
    };
    void refresh();
    return ()=>{valid=false; clearTimeout(timer);};
  },[state.activeWorkspaceId,state.hyperdiveSession.running,state.hyperdiveHalted,state.estopEngaged,session,active,busy]);
  const recordReply=(body:TaskReply, stamp:string, speech?:DiveSpeech)=>{
    if(!nextVoice.current.owns(stamp)||stamp!==diveFence(studioStore.getSnapshot()))return;
    if(body.pending){
      pendingSpeech.current=speech;
      if(body.pending.project_id===state.activeWorkspaceId && body.pending.thread_id===session) diveReplies.report(speech,body);
      setPending(body.pending);return;
    }
    nextVoice.current.finish(stamp,body);
    if(!nextVoice.current.owns(stamp))setHasSupplement(false);
    const now=studioStore.getSnapshot();
    const outcome=describe(body, now.hyperdiveHalted||now.estopEngaged);
    if(nextVoice.current.owns(stamp)) diveReplies.report(speech,body,outcome.good);
    setOutcome(outcome);
  };
  const submit = async (dryRun: boolean, request=goal, url="",after?:string,speech?:DiveSpeech) => {
    if(speech?.ended.aborted)return;
    if (!request.trim() || busy || pending || sending.current || state.estopEngaged || state.hyperdiveHalted) return;
    const requestedModel = model.trim();
    if (!requestedModel) {
      diveReplies.report(speech,{ok:false});
      setOutcome({ good: false, text: t("模型未确认"), detail: null });
      return;
    }
    const desktop = !url;
    const first = desktop ? desktopEntry(request, apps) : "";
    if(after && (!owner || owner!==diveFence(studioStore.getSnapshot())))return;
    let stamp=owner;
    sending.current=true;
    setBusy(dryRun ? "check" : "ask");
    setOutcome(null);
    setPending(null);
    try {
      if(!dryRun && !state.hyperdiveSession.running) {
        if(after)return;
        await studioStore.startHyperdive();
        stamp=diveFence(studioStore.getSnapshot());
      }
      const now=studioStore.getSnapshot();
      if(now.activeWorkspaceId!==state.activeWorkspaceId || session!==activeDive(now.activeWorkspaceId) || (!dryRun && (!stamp||stamp!==diveFence(now)))) return;
      if(!dryRun){taskUrl.current=url;nextVoice.current.begin(stamp);}
      const { body } = await studioStore.apiResult<TaskReply>("/api/hyperdive/visual-task", {
        method: "POST",
        body: JSON.stringify({
          goal: request.trim(),after_task:after,
          project_id: state.activeWorkspaceId, session_id:session,
          backend,
          account_slot: account,
          model_id: requestedModel,
          effort,
          mode,
          max_rounds: Math.max(0, Math.floor(Number.isFinite(maxRounds) ? maxRounds : 0)),
          dry_run: dryRun,
          desktop_scope: desktop,
          target_app: first,
          web_url: url,
          client_window_id: session
        })
      });
      if (studioStore.getSnapshot().activeWorkspaceId !== state.activeWorkspaceId) return;
      if(dryRun)setOutcome(describe(body,false));
      else recordReply(body,stamp,speech);
    } catch (_e) {
      if(nextVoice.current.owns(stamp) && stamp===diveFence(studioStore.getSnapshot())) diveReplies.report(speech,{});
      nextVoice.current.finish(stamp,{});
      setOutcome({ good: false, text: t("和本地服务断开了，不知道操作有没有做完，请看一眼目标应用。"), detail: null });
    } finally {
      sending.current=false;
      setBusy("");
    }
  };

  useEffect(()=>{
    const receive=(event:Event)=>{
      const msg=(event as CustomEvent<DiveUtterance>).detail;
      if(!owner || owner!==diveFence(studioStore.getSnapshot()) || msg.session!==session || msg.project!==state.activeWorkspaceId)return;
      const text=msg.text.trim();
      if(!text||msg.speech?.ended.aborted)return;
      if(!msg.draft && nextVoice.current.add(owner,text,msg.speech)){
        msg.speech?.ended.addEventListener("abort",()=>setHasSupplement(nextVoice.current.pruneEnded()),{once:true});
        setHasSupplement(true);return;
      }
      setGoal(text);
      if(msg.draft||busy||pending||sending.current||state.hyperdiveHalted){
        setOutcome({good:false,text:t("任务仍在进行，新的指令尚未执行。"),detail:null});return;
      }
      void submit(false,text,"",undefined,msg.speech);
    };
    window.addEventListener("dive-goal",receive);
    return ()=>window.removeEventListener("dive-goal",receive);
  });

  useEffect(()=>{
    if(busy||pending||sending.current||!owner||owner!==diveFence(studioStore.getSnapshot()))return;
    const followup=nextVoice.current.take(owner);
    if(!followup)return;
    setHasSupplement(false);
    setGoal(followup.text);
    if(followup.after) void submit(false,followup.text,taskUrl.current,followup.after,followup.speech);
    else setOutcome({good:false,text:t("补充内容已留在目标框，请核对后手动提交。"),detail:null});
  });

  const confirm = async (choice: string) => {
    if (!pending || busy || stale || !nextVoice.current.owns(owner) || owner!==diveFence(studioStore.getSnapshot())) return;
    const task = pending;
    const speech = pendingSpeech.current;
    setPending(null);
    setBusy("run");
    try {
      const { body } = await studioStore.apiResult<TaskReply>(`/api/hyperdive/pending/${task.pending_id}/confirm`, {
        method: "POST",
        body: JSON.stringify({
          project_id: task.project_id,
          thread_id: task.thread_id,
          client_window_id: task.client_window_id,
          intent_digest: task.intent_digest,
          choice
        })
      });
      recordReply(body,owner,speech);
    } catch (_e) {
      if(nextVoice.current.owns(owner) && owner===diveFence(studioStore.getSnapshot())) diveReplies.report(speech,{});
      nextVoice.current.finish(owner,{});
      setPending(null);
      setOutcome({ good: false, text: t("和本地服务断开了，不知道操作有没有做完，请看一眼目标应用。"), detail: null });
    } finally {
      setBusy("");
    }
  };

  const cancel = async () => {
    if (!pending) return;
    clearSupplement();
    const task = pending;
    setPending(null);
    setOutcome({ good: true, text: t("已取消，没有动鼠标和键盘。"), detail: null });
    await studioStore.apiResult(`/api/hyperdive/pending/${task.pending_id}/cancel`, {
      method: "POST",
      body: JSON.stringify({ project_id: task.project_id, thread_id: task.thread_id })
    });
  };

  return (
    <div className="inspector-card" data-dive-controls="">
      <h2 className="section-heading">HyperDive · {t("独立桌面会话")}</h2>
      <div className="dive-live" data-on={Boolean(live?.stream)}>
        {missing?t("共享状态不可用"):live?.stream?.yielding?t("已让出键鼠，等待在原窗口继续"):live?.stream?t("单窗共享中 · 第 {n} 帧",{n:live.stream.frame}):busy && busy!=="check"?t("正在等待目标画面"):t("未共享屏幕")}
      </div>
      {live?.stream && !state.hyperdiveHalted && <button
        type="button" className="btn btn-danger"
        data-op="dive_stop" onClick={() => {clearSupplement(); void studioStore.haltHyperdive("dive_task_stop",live.stream?.id).catch(error =>
          setOutcome({good:false,text:describeError(error),detail:null}));}}
      >{t("停止桌面任务")}</button>}
      <p className="note">{t("仅共享任务窗口。普通操作直接执行，敏感操作需确认。你操作时暂停，停手 1.2 秒后在原窗口继续。连按两次 Esc 可停止。")}</p>
      {hasSupplement && owner && <p className="note" role="status">{t("已收到补充。等本轮核验结束后，按原权限重新检查并接续。")} <button type="button" className="btn" onClick={()=>{nextVoice.current.cancelSpeech();setHasSupplement(false);}}>{t("撤回补充")}</button></p>}
      {outcome?.detail?.context_used && <p className="note">{t("已引用本桌面会话的上一任务摘要。")}</p>}
      <DiveTabs state={state} disabled={!!busy||!!pending}/>
      <DiveModel state={state} disabled={!!busy || !!pending}/>
      {state.hyperdiveHalted && <button type="button" className="btn" onClick={()=>void studioStore.resumeHyperdive()}>{t("恢复桌面控制")}</button>}
      {live?.history.length ? <ol className="dive-history">{live.history.slice(-5).map(item=>
        <li key={item.at_ms}><span>{item.goal}</span>
          <small>
            {item.confirmed_model === item.model
              ? t("已确认模型 {id}", {id:item.model})
              : t("所选 {id}", {id:item.model})}
            {item.effort && <> · {item.effort}</>}
            {item.confirmed_model && item.confirmed_model !== item.model && <> · {t("已确认模型 {id}", {id:item.confirmed_model})}</>}
            {!item.confirmed_model && item.state !== "requested" && <> · {t("模型未确认")}</>}
            {" · "}{item.state==="completed"?t("本次已核验"):item.state==="requested"?t("尚未回报"):t("未核验")}
            {item.timing_turns ? t(" · 本地节奏记忆 {n} 轮",{n:item.timing_turns}) : ""}
          </small>
        </li>)}</ol>:null}
      <div className="field-group">
        <label htmlFor="hd-visual-goal">{t("要做什么")}</label>
        <textarea data-op="dive_goal"
          id="hd-visual-goal"
          rows={2}
          value={goal}
          maxLength={400}
          placeholder={t("描述要让 HyperDive 完成的桌面任务...")}
          onChange={(e) => setGoal(e.target.value)}
        />
      </div>
      <p className="note">{t("按任务自动切换应用。只共享当前任务所需的窗口。")}</p>
      <details className="desktop-task-more">
        <summary>{t("模型与操作方式")}</summary>
        {isolatedUrl && <button
          type="button" className="btn"
          disabled={!!busy || !!pending || state.hyperdiveHalted || state.estopEngaged}
          data-op="dive_start" onClick={() => void submit(false, goal, isolatedUrl)}
        >{t("仅本次在无登录信息的独立网页中执行")}</button>}
        <div className="inline-grid-2">
          <div className="field-group">
            <label htmlFor="hd-visual-mode">{t("操作方式")}</label>
            <CustomSelect
              id="hd-visual-mode"
              value={mode}
              onChange={setMode}
              options={[
                { value: "drive_mouse_only", label: t("只用鼠标") },
                { value: "drive_mixed", label: t("鼠标和键盘") }
              ]}
            />
          </div>
          <div className="field-group">
            <label htmlFor="hd-visual-max-rounds">{t("最大轮次（0 为不限）")}</label>
            <input
              id="hd-visual-max-rounds"
              type="number"
              min={0}
              max={200}
              value={maxRounds}
              onChange={(e) => setMaxRounds(Math.max(0, Number(e.target.value) || 0))}
            />
          </div>
        </div>
      </details>
      <div className="button-row">
        <button type="button" className="btn" disabled={busy !== "" || state.estopEngaged} data-op="dive_check" onClick={() => void submit(true)}>
          {busy === "check" ? t("检查中") : t("只检查配置")}
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy !== "" || !!pending || state.hyperdiveHalted || state.estopEngaged || !goal.trim()}
          data-op="dive_start" onClick={() => void submit(false)}
        >
          {t("开始桌面任务")}
        </button>
      </div>

      {pending && (
        <DiveConsent onDismiss={()=>void cancel()}><section tabIndex={-1} className="desktop-confirm" aria-labelledby="desktop-confirm-title">
          <h3 id="desktop-confirm-title">{pending.plan.mode === "drive_mixed" ? t("确认后会动你的鼠标和键盘") : t("确认后会动你的鼠标")}</h3>
          <dl>
            <dt>{pending.plan.desktop_scope ? t("操作方式") : pending.plan.web_url ? t("打开的网页") : t("目标应用")}</dt>
            <dd>
              {pending.plan.desktop_scope ? t("整台电脑 · 自动切换应用") : <>{!pending.plan.web_url && appName(pending.target_app)} <code>{pending.target_app}</code></>}
            </dd>
            <dt>{t("你的原话")}</dt>
            <dd>{pending.user_words}</dd>
            <dt>{t("由谁操作")}</dt>
            <dd>
              {pending.plan.account_label ?? t("本机登录的账号")} · {pending.plan.model_id}
            </dd>
            {pending.plan.expected_display && (
              <>
                <dt>{t("做完后核对")}</dt>
                <dd>{t("显示应为 {value}", { value: pending.plan.expected_display })}</dd>
              </>
            )}
          </dl>
          {pending.question?.kind === "leading_zero" && (
            <p>{t("“{token}”有两种读法，请选一种：", { token: pending.question.token })}</p>
          )}
          {pending.question?.kind === "saved_scene" && (
            <p>{t("这一步可能换掉当前场景。请先在应用里保存；启动画面和 Blender 自己画的弹窗检测不到，请确认已关掉。")}</p>
          )}
          <div className="desktop-confirm-options">
            {pending.options.map((option) => (
              <div key={option.choice}>
                <p className="desktop-literal">
                  <span>{t("发给模型的文字")}</span>
                  {option.literal}
                </p>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={busy !== "" || stale}
                  data-op="dive_confirm" onClick={() => void confirm(option.choice)}
                >
                  {choiceText(option.choice)}
                </button>
              </div>
            ))}
          </div>
          <div className="button-row">
            <button type="button" className="btn" disabled={busy === "run"} data-op="dive_cancel" onClick={() => void cancel()}>
              {t("取消")}
            </button>
            <span className="note" aria-hidden="true">
              {busy === "run" ? t("操作键鼠时暂停，连按两次 Esc 停止") : stale ? t("已失效，请重新发起") : t("{seconds} 秒内有效", { seconds: secondsLeft })}
            </span>
          </div>
          <p className="visually-hidden" role="status">
            {busy === "run" ? t("正在操作桌面") : stale ? t("这次确认已失效，请重新发起") : ""}
          </p>
        </section></DiveConsent>
      )}

      <div role="status" ref={outcomeRef} tabIndex={-1}>
        {outcome?.detail?.result?.confirmed_model && (
          <small className="note">
            {outcome.detail.result.requested_model && outcome.detail.result.requested_model !== outcome.detail.result.confirmed_model &&
              <>{t("所选 {id}", {id:outcome.detail.result.requested_model})} · </>}
            {t("已确认模型 {id}", {id:outcome.detail.result.confirmed_model})}
          </small>
        )}
        {outcome && (
          <p className={outcome.good ? "desktop-outcome" : "desktop-outcome desktop-outcome-bad"}>{outcome.text}</p>
        )}
      </div>
      {outcome?.detail && (
        <details className="desktop-task-more">
          <summary>{t("详细记录")}</summary>
          <pre className="json-pre">{JSON.stringify(outcome.detail, null, 2)}</pre>
        </details>
      )}
    </div>
  );
}
