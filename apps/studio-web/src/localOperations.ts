// Scoped to this Studio webview. This module never reads editable values, filenames,
// labels, clipboard contents, message bodies or typed characters.
type Area = "studio"|"settings"|"composer"|"voice"|"desktop"|"dialog"|"sidebar"|"chat"|"inspector"|"terminal"|"preview";
type VoiceStage = "speech_end"|"transcribing"|"recognized"|"submitted"|"first_audio";
type Gesture = VoiceStage|"opened"|"click"|"double_click"|"context"|"change"|"submit"|"drop"|"drag"|"shortcut"|"confirm"|"cancel"|"scroll"|"fault"|"request_failed"|"closed";
const named = ["dive_start","dive_stop","dive_check","dive_goal","dive_confirm","dive_cancel","voice_start","send","settings"] as const;
type Control = (typeof named)[number] | "window"|"button"|"input"|"select"|"toggle"|"link"|"menu"|"tab"|"field"|"other"|"file";
export interface Operation { area: Area; gesture: Gesture; control: Control; ordinal: number; interaction: number; at: number }
type Sink = (entries: Operation[]) => Promise<unknown>;
const regions: [string,Area][] = [
  ["[data-dive-controls],.desktop-confirm","desktop"],[".voice-floating-bar,.voice-panel","voice"],
  [".settings,.set-section","settings"],["dialog,[role=dialog]","dialog"],[".composer","composer"],
  [".left-rail","sidebar"],[".terminal-actions,.terminal-body,.xterm","terminal"],[".preview-console,.preview-panel","preview"],
  [".right-rail,.inspector-card","inspector"],[".chat-view,#main-stage","chat"]
];
const clickable = "button,a,input,select,textarea,summary,[role=button],[role=tab],[role=menuitem],[role=switch],[data-op]";
let current = 0, last = 0, paused = false;
let capture: ((area: Area, gesture: Gesture, control: Control, ordinal: number, direct: boolean) => void) | undefined;
export function actionHeader(): string | undefined {
  return !paused && current && Date.now()-last < 1500 ? String(current) : undefined;
}
export function localCapture(enabled: boolean): void { paused = !enabled; last = 0; }
export function voiceStage(stage: VoiceStage): void { capture?.("voice",stage,"window",0,false); }
function category(node: Element | null): Control {
  if (!node) return "other";
  const id = named.find(key=>node.matches('[data-op="'+key+'"]'));
  if (id) return id;
  if (node.matches(".send-btn[type=submit]")) return "send";
  if (node.matches("[role=tab]")) return "tab";
  if (node.matches("[role=menuitem]")) return "menu";
  if (node.matches("[role=switch],input[type=checkbox],input[type=radio]")) return "toggle";
  if (node.matches("input[type=file]")) return "file";
  if (node.matches("input")) return "input";
  if (node.matches("textarea")) return "field";
  if (node.matches("select")) return "select";
  if (node.matches("a")) return "link";
  return "button";
}
export function installOperations(sink: Sink): void {
  if (capture) return;
  let batch: Operation[] = [];
  let due: number | undefined;
  function flush(): void {
    if (due !== undefined) window.clearTimeout(due);
    due = undefined;
    const entries = batch;
    batch = [];
    if (!paused && entries.length) void sink(entries).catch(()=>undefined);
  }
  capture = (area,gesture,control,ordinal,direct) => {
    if (paused) return;
    const at = Date.now();
    if (direct) { current = (current + 1) >>> 0 || 1; last = at; }
    batch.push({area,gesture,control,ordinal,interaction: direct ? current : 0,at});
    if (batch.length >= 24 || gesture === "closed" || gesture === "fault") flush();
    else due ??= window.setTimeout(flush, 70);
  };
  function observe(event: Event, gesture: Gesture): void {
    if (paused || !event.isTrusted) return;
    const target = event.target instanceof Element ? event.target : null;
    if (!target || target.closest('input[type=password],[autocomplete="one-time-code"],[data-no-log]')) return;
    const region = regions.find(([selector])=>target.closest(selector));
    const node = target.closest(clickable);
    const control = category(node);
    // Position among the same kind of sibling, never a DOM id, selector or label.
    let ordinal = node ? 1 : 0;
    for (let prev=node?.previousElementSibling; prev && ordinal<256; prev=prev.previousElementSibling) {
      if(prev.localName===node?.localName) ordinal++;
    }
    capture?.(region?.[1] ?? "studio", gesture, control, ordinal, true);
  }
  const kinds: [string, Gesture][] = [["click","click"],["dblclick","double_click"],["contextmenu","context"],
    ["change","change"],["submit","submit"],["drop","drop"],["dragend","drag"],["scrollend","scroll"]];
  for (const [event,gesture] of kinds) document.addEventListener(event,e=>observe(e,gesture),{capture:true,passive:true});
  document.addEventListener("keydown",e=>{
    if(e.isComposing || e.repeat || e.target instanceof Element && e.target.closest(".xterm,[contenteditable=true],input[type=password]")) return;
    if (e.key === "Escape") observe(e,"cancel");
    else if (e.key === "Enter" && !e.shiftKey) observe(e,"confirm");
    else if ((e.metaKey || e.ctrlKey) && !["Control","Meta","Alt","Shift"].includes(e.key)) observe(e,"shortcut");
  },true);
  const fault = () => capture?.("studio","fault","window",0,false);
  window.addEventListener("error",fault);
  window.addEventListener("unhandledrejection",fault);
  window.addEventListener("pagehide",()=>capture?.("studio","closed","window",0,false));
  document.addEventListener("visibilitychange",()=>{ if(document.hidden) flush(); });
  capture("studio","opened","window",0,false);
}
