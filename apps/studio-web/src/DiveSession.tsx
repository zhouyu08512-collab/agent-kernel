import type { DiveSpeech } from "./diveSpeech.ts";
import React, {useSyncExternalStore} from "react";
import {CustomSelect} from "./CustomSelect";
import {desktopModelOptions, preferredDesktopModel, DESKTOP_BACKEND_VENDOR} from "./desktopTaskDefaults.ts";
import type {StudioState} from "./store";
import {useText} from "./usePrefs.ts";

export const diveWindow = "hd-" + crypto.randomUUID();
const changed = "dive-profile-change";

function subscribe(listener:()=>void) {
  window.addEventListener(changed,listener);
  window.addEventListener("storage",listener);
  return ()=>{window.removeEventListener(changed,listener);window.removeEventListener("storage",listener);};
}

export function activeDive(project:string) {
  const key="studio.dive.id."+project;
  let id=localStorage.getItem(key);
  if(!id || !/^hd-[a-f0-9-]{36}$/.test(id)){
    id="hd-"+crypto.randomUUID();
    if(project) localStorage.setItem(key,id);
  }
  return id;
}

export function diveFence(state:StudioState) {
  const project=state.activeWorkspaceId;
  if(!project || state.estopEngaged || state.hyperdiveHalted || !state.hyperdiveSession.running) return "";
  const id=activeDive(project);
  const profile=localStorage.getItem("studio.dive.profile."+project+"."+id);
  return JSON.stringify([project,id,profile,state.estopEpoch]);
}

export function useDiveSession(project:string) {
  return useSyncExternalStore(subscribe,()=>project?activeDive(project):diveWindow);
}

export function DiveTabs({state,disabled}:{state:StudioState;disabled:boolean}) {
  const {t}=useText();
  const project=state.activeWorkspaceId;
  const current=useDiveSession(project);
  const key="studio.dive.sessions."+project;
  const raw=useSyncExternalStore(subscribe,()=>localStorage.getItem(key));
  let ids:string[]=[];
  try { const saved=JSON.parse(raw||"[]"); if(Array.isArray(saved))ids=saved.filter(id=>typeof id==="string"&&/^hd-[a-f0-9-]{36}$/.test(id)); } catch { /* Keep the active task. */ }
  if(!ids.includes(current))ids.push(current);
  const select=(id:string)=>{
    if(!project || disabled || id===current)return;
    if(!ids.includes(id))ids.push(id);
    localStorage.setItem(key,JSON.stringify(ids));
    localStorage.setItem("studio.dive.id."+project,id);
    window.dispatchEvent(new Event(changed));
  };
  return <nav className="dive-tabs" aria-label={t("独立桌面会话")}>
    {ids.map(id=><button key={id} className="btn" type="button" aria-pressed={current===id} disabled={disabled} onClick={()=>select(id)}># {id.slice(3,7).toUpperCase()}</button>)}
    {ids.length<state.hyperdiveSettings.max_concurrent_sessions && <button className="btn" type="button" disabled={disabled} onClick={()=>select("hd-"+crypto.randomUUID())}>{t("新增桌面会话")}</button>}
  </nav>;
}

export interface DiveProfile {backend:string; account:string; model:string; effort:string}
export function useDiveModel(state:StudioState) {
  const project=state.activeWorkspaceId;
  const session=useDiveSession(project);
  const key="studio.dive.profile."+project+"."+session;
  const raw=useSyncExternalStore(subscribe,()=>localStorage.getItem(key));

  const defaults={backend:"codex",account:"",model:preferredDesktopModel("codex",state.accounts,""),effort:"low"};
  let profile:DiveProfile=defaults;
  try { if(raw) profile={...defaults,...JSON.parse(raw)}; } catch { /* Keep invalid preferences out of requests. */ }
  const change=(patch:Partial<DiveProfile>)=>{
    localStorage.setItem(key,JSON.stringify({...profile,...patch}));
    window.dispatchEvent(new Event(changed));
  };
  return {session,change,...profile};
}

export function DiveModel({state,prefix="hd-visual",disabled=false}:{state:StudioState;prefix?:string;disabled?:boolean}){
  const {t}=useText();
  const {backend,account,model,effort,change}=useDiveModel(state);
  const accounts=state.accounts.filter(a=>a.vendor===DESKTOP_BACKEND_VENDOR[backend]);
  const modelChoices=desktopModelOptions(backend,state.accounts,account,model);
  if (backend === "codex") {
    for (const value of ["gpt-6.1-sol", "gpt-6.1-terra"]) {
      if (!modelChoices.some(choice => choice.value === value)) {
        modelChoices.push({ value, label: value, hint: t("运行时核对可用性") });
      }
    }
  }
  return <div className="inline-grid-2 dive-model">
          <div className="field-group">
            <label htmlFor={prefix + "-backend"}>{t("通道")}</label>
            <CustomSelect
              id={prefix + "-backend"}
              disabled={disabled}
              value={backend}
              onChange={(next) => {
                change({backend: next, account: "", model: preferredDesktopModel(next, state.accounts, "")});
              }}
              options={[
                { value: "codex", label: "Codex" },
                { value: "acp", label: "Antigravity" },
                { value: "claude", label: "Claude" },
                { value: "gemini", label: "Gemini" }
              ]}
            />
          </div>
          <div className="field-group">
            <label htmlFor={prefix + "-account"}>{t("账号")}</label>
            <CustomSelect
              id={prefix + "-account"}
              disabled={disabled}
              value={account}
              onChange={(nextSlot) => {
                change({account: nextSlot, model: preferredDesktopModel(backend, state.accounts, nextSlot)});
              }}
              options={[
                ...accounts.map((a) => ({ value: a.slot_id, label: a.label })),
                { value: "", label: t("本机登录") }
              ]}
            />
          </div>
          <div className="field-group">
            <label htmlFor={prefix + "-model"}>{t("模型")}</label>
            <CustomSelect
              id={prefix + "-model"}
              disabled={disabled}
              ariaLabel={t("模型")}
              value={model}
              onChange={(model)=>change({model})}
              options={modelChoices}
            />
          </div>
          <div className="field-group">
            <label htmlFor={prefix + "-effort"}>{t("思考深度")}</label>
            <CustomSelect
              id={prefix + "-effort"}
              disabled={disabled}
              value={effort}
              onChange={(effort)=>change({effort})}
              options={["low", "medium", "high"].map((v) => ({ value: v, label: v }))}
            />
          </div>
  </div>;
}

export function openDive() { window.dispatchEvent(new Event("dive-open")); }

export interface DiveUtterance {project:string;session:string;text:string;draft:boolean;speech?:DiveSpeech}
export function sendDiveGoal(text:string,project:string,session:string,draft=false,speech?:DiveSpeech) {
  if(!text.trim() || !project || session!==activeDive(project)) return;
  openDive();
  window.dispatchEvent(new CustomEvent<DiveUtterance>("dive-goal",{detail:{project,session,text,draft,speech}}));
}
