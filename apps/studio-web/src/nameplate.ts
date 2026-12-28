import type { StudioMessage } from "./store";
import { say, sayIfKnown } from "./say.ts";

const PROVIDER_NAMES: Record<string, string> = {
  auto: "自动路由",
  codex_app_server: "Codex",
  antigravity_acp: "Antigravity",
  gemini_cli: "Gemini",
  claude_stream_json: "Claude Code",
  custom_api: "自定义 API"
};

const EFFORT_NAMES: Record<string, string> = {
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "超高",
  max: "最大",
  ultra: "极致"
};

export interface Nameplate {
  parts: string[];
  tone: "ok" | "warn" | "danger";
  detail: string;
}

type NameplateSource = Pick<
  StudioMessage,
  | "provider"
  | "account_label"
  | "model_requested"
  | "model_confirmed"
  | "effort_requested"
  | "effort_confirmed"
  | "receipt_confirmation"
>;

export function buildNameplate(msg: NameplateSource): Nameplate {
  const provider = msg.provider ? sayIfKnown(PROVIDER_NAMES[msg.provider] ?? msg.provider) : null;
  const detail = say("请求模型：{requested}；回执：{receipt}", { requested: msg.model_requested || say("未记录"), receipt: msg.receipt_confirmation });
  const confirmed = msg.receipt_confirmation === "confirmed" && msg.model_confirmed;
  const parts = [
    [provider, msg.account_label].filter(Boolean).join(" ") || null,
    msg.receipt_confirmation === "mismatch_blocked"
      ? say("模型不符，实际为 {actual}", { actual: msg.model_confirmed ?? say("未知") })
      : confirmed
        ? msg.model_confirmed
        : say("模型未确认"),
    msg.effort_confirmed ? say("思考深度 {level}", { level: sayIfKnown(EFFORT_NAMES[msg.effort_confirmed] ?? msg.effort_confirmed) }) : null
  ].filter((p): p is string => Boolean(p));
  const tone = msg.receipt_confirmation === "mismatch_blocked" ? "danger" : confirmed ? "ok" : "warn";
  return { parts, tone, detail };
}
