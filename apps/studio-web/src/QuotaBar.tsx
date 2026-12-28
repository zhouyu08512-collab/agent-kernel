import React from "react";
import type { Message } from "./i18n.ts";
import { useText } from "./usePrefs.ts";

const SOURCES: Record<string, Message> = {
  stream_push: "模型回复",
  official_cli_refresh: "官方命令行工具"
};

export function quotaTone(percent: number | null): "ok" | "warn" | "danger" | "unknown" {
  if (percent === null) return "unknown";
  if (percent >= 50) return "ok";
  return percent >= 20 ? "warn" : "danger";
}

export function QuotaBar({
  label,
  percent,
  source
}: {
  label: string;
  percent: number | null;
  source: string;
}): React.ReactElement {
  const { t } = useText();
  const tone = quotaTone(percent);
  const value = percent === null ? t("未观测") : `${percent}%`;
  return (
    <div className="quota-row">
      <span className="quota-label">{label}</span>
      <span
        className="quota-bar"
        role="meter"
        aria-label={t("{name} 剩余额度", { name: label })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent ?? 0}
        aria-valuetext={value}
        data-tone={tone}
      >
        <i style={{ inlineSize: `${percent ?? 0}%` }} />
      </span>
      <span className="quota-value" title={t("来源：{source}", { source: SOURCES[source] ? t(SOURCES[source]) : source })}>
        {value}
      </span>
    </div>
  );
}

export function QuotaMeter({
  label,
  percent,
  source,
  valueLabel
}: {
  label: string;
  percent: number;
  source: string;
  valueLabel?: Message;
}): React.ReactElement {
  const { t } = useText();
  const value = t(valueLabel ?? "剩 {count}%", { count: percent });
  return (
    <span className="quota-meter" title={t("来源：{source}", { source: SOURCES[source] ? t(SOURCES[source]) : source })}>
      <span
        className="quota-bar"
        role="meter"
        aria-label={t("{name} 剩余额度", { name: label })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent}
        aria-valuetext={`${percent}%`}
        data-tone={quotaTone(percent)}
      >
        <i style={{ inlineSize: `${percent}%` }} />
      </span>
      <span className="quota-value">{value}</span>
    </span>
  );
}

export function QuotaRing({ percent }: { percent: number | null }): React.ReactElement {
  const length = 2 * Math.PI * 9;
  return (
    <svg className="quota-ring" viewBox="0 0 24 24" width="22" height="22" data-tone={quotaTone(percent)} aria-hidden="true">
      <circle cx="12" cy="12" r="9" />
      {percent !== null && <circle cx="12" cy="12" r="9" strokeDasharray={`${(length * percent) / 100} ${length}`} />}
    </svg>
  );
}
