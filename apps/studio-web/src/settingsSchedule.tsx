import React, { useId, useState } from "react";
import { scheduleApi, useScheduleView } from "./schedule.ts";
import { effortLabel } from "./EffortSlider";
import { PRESETS } from "./ScheduleNote";
import { ActionStatus, Choice, ConfirmButton, Row, useAction } from "./settingsKit";
import { joinText, localTime } from "./say.ts";
import { useText } from "./usePrefs.ts";

const KEY_PAGE = "https://artificialanalysis.ai/data-api";

export function ScheduleRow(): React.ReactElement {
  const { t } = useText();
  const { status } = useScheduleView();
  const action = useAction();
  const preset = PRESETS.find((p) => p.value === (status?.preset ?? "manual")) ?? PRESETS[0];
  return (
    <>
      <Row anchor="schedule" hint={t(preset.hint)}>
        <Choice
          label={t("调度模式")}
          name="schedule"
          value={preset.value}
          options={PRESETS.map((p) => ({ value: p.value, label: t(p.label) }))}
          onChange={(value) =>
            void action.run(async () => {
              await scheduleApi.setPreset(value);
              return "";
            })
          }
        />
      </Row>
      {action.message && <ActionStatus {...action} />}
    </>
  );
}

export function RankingRows(): React.ReactElement {
  const { t, known } = useText();
  const { status } = useScheduleView();
  const action = useAction();
  const [key, setKey] = useState("");
  const keyId = useId();
  const day = (ms: number) => localTime(ms, { dateStyle: "medium" });
  const run = (work: () => Promise<void>, done: string) =>
    void action.run(async () => {
      await work();
      return done;
    });
  return (
    <>
      <Row
        title={<label htmlFor={keyId}>{t("排行榜密钥")}</label>}
        hint={
          <>
            {t("在 Artificial Analysis 注册后免费获取，每天最多自动更新一次。密钥只存在本机。")}{" "}
            <a href={KEY_PAGE} target="_blank" rel="noreferrer">
              {t("获取密钥")}
            </a>
          </>
        }
      >
        {status?.has_key ? (
          <ConfirmButton
            label="删除密钥"
            confirmLabel={t("确认删除")}
            disabled={action.busy}
            onConfirm={() => run(() => scheduleApi.setKey(""), t("已删除密钥和排行榜数据。"))}
          />
        ) : (
          <form
            className="set-inline-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (!key.trim()) return;
              run(async () => {
                await scheduleApi.setKey(key.trim());
                setKey("");
                await scheduleApi.refresh();
              }, t("已保存密钥并更新排行榜。"));
            }}
          >
            <input
              id={keyId}
              className="set-input"
              type="password"
              autoComplete="new-password"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
            <button type="submit" className="btn-mini" disabled={action.busy || !key.trim()}>
              {t("保存")}
            </button>
          </form>
        )}
      </Row>
      {status?.has_key && (
        <Row
          title={t("排行榜数据")}
          hint={
            status.fetched_at_ms === null
              ? t("还没有数据。")
              : status.stale
                ? t("更新于 {day}，已超过 30 天，不再用来自动选模型。", { day: day(status.fetched_at_ms) })
                : t("更新于 {day}。", { day: day(status.fetched_at_ms) })
          }
        >
          <button
            type="button"
            className="btn-mini"
            disabled={action.busy}
            onClick={() => run(() => scheduleApi.refresh(), t("已更新排行榜。"))}
          >
            {t("立即更新")}
          </button>
        </Row>
      )}
      {action.message && <ActionStatus {...action} />}
      {status && status.matched.length > 0 && (
        <div className="set-block">
          <table className="schedule-table">
            <thead>
              <tr>
                <th scope="col">{t("模型")}</th>
                <th scope="col">{t("智能")}</th>
                <th scope="col">{t("每项任务成本")}</th>
                <th scope="col">{t("用时")}</th>
              </tr>
            </thead>
            <tbody>
              {[...status.matched]
                .sort((a, b) => b.intelligence - a.intelligence)
                .map((m) => (
                  <tr key={`${m.account_slot}/${m.model_id}/${m.effort}`}>
                    <td>
                      {m.display_name} <span className="note">{known(effortLabel(m.effort))}</span>
                    </td>
                    <td>{m.intelligence.toFixed(0)}</td>
                    <td>${m.cost_per_task.toFixed(2)}</td>
                    <td>{t("{seconds} 秒", { seconds: m.seconds.toFixed(0) })}</td>
                  </tr>
                ))}
            </tbody>
          </table>
          <p className="note">
            {t("成本是按 API 价格估算的，用订阅时不会另外收费，只用来比较。")}{" "}
            <a href={status.source_url} target="_blank" rel="noreferrer">
              {t("数据来源：Artificial Analysis")}
            </a>
          </p>
        </div>
      )}
      {status && status.unmatched.length > 0 && status.fetched_at_ms !== null && (
        <p className="note">
          {t("排行榜里没有对应数据，不参与自动选择：{names}", {
            names: joinText([...new Set(status.unmatched.map((m) => m.display_name))], "、")
          })}
        </p>
      )}
    </>
  );
}
