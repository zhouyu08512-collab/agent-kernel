import React from "react";
import type { Message } from "./i18n.ts";
import { useScheduleView } from "./schedule.ts";
import type { SchedulePreset } from "./scheduleRules.ts";
import { useText } from "./usePrefs.ts";

export const PRESETS: ReadonlyArray<{ value: SchedulePreset; label: Message; hint: Message }> = [
  { value: "manual", label: "手动", hint: "一直用你选的模型。" },
  { value: "balanced", label: "均衡", hint: "每个话题开始时，先问一个又快又便宜的模型该用谁，再选够好里最省的。" },
  { value: "quality", label: "质量", hint: "每个话题开始时，选你的账号里最聪明的模型。" }
];

export function ScheduleNoteLine(): React.ReactElement | null {
  const { t, known } = useText();
  const { note } = useScheduleView();
  if (!note) return null;
  if (note.kind === "choosing") {
    return (
      <p className="note schedule-note" role="status">
        {t("正在挑选模型…")}
      </p>
    );
  }
  if (note.kind === "not_ready") {
    return (
      <p className="note schedule-note" role="status">
        {t("没有可用的排行榜数据，这次用了你当前选的模型。请在「设置 → 模型与调度」里检查密钥，并在「账号与 API」里刷新模型。")}
      </p>
    );
  }
  const preset = PRESETS.find((p) => p.value === note.preset) ?? PRESETS[0];
  return (
    <p className="note schedule-note" role="status">
      {t("{preset}：这个话题使用 {model}。", { preset: known(preset.label), model: note.model.display_name })}
      {note.reason && ` ${note.reason}`}
      {note.unanswered && ` ${t("顾问模型没有给出建议，已按规则选择。")}`}
    </p>
  );
}
