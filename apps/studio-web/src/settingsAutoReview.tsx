import React, { useEffect, useState } from "react";
import { AutoReviewPrefs, AutoReviewState, EMPTY_PREFS } from "./autoReview.ts";
import { CustomSelect } from "./CustomSelect";
import { PROVIDERS } from "./ModelPicker";
import { ActionStatus, Row, Section, Switch, useAction } from "./settingsKit";
import { describeError, StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const REVIEWER_PROVIDERS = new Set(["codex_app_server", "claude_stream_json", "antigravity_acp", "gemini_cli"]);

export function AutoReviewSection({ state }: { state: StudioState }): React.ReactElement {
  const { t, known } = useText();
  const save = useAction();
  const [prefs, setPrefs] = useState<AutoReviewPrefs | null>(null);
  const [loadProblem, setLoadProblem] = useState<string | null>(null);

  useEffect(() => {
    studioStore
      .api<AutoReviewState>("/api/review/auto")
      .then((res) => setPrefs({ ...EMPTY_PREFS, ...res.prefs }))
      .catch((err: unknown) => setLoadProblem(t("自动审查设置没有读出来：{reason}", { reason: describeError(err) })));
  }, []);

  // RATIONALE: every change is saved on the server at once, so the choice survives a restart and applies to turns started from any window.
  const commit = (next: AutoReviewPrefs) => {
    setPrefs(next);
    void save.run(async () => {
      const res = await studioStore.api<{ prefs: AutoReviewPrefs }>("/api/review/auto", {
        method: "POST",
        body: JSON.stringify(next)
      });
      setPrefs({ ...EMPTY_PREFS, ...res.prefs });
      return t("已保存。");
    });
  };

  const providers = PROVIDERS.filter((p) => REVIEWER_PROVIDERS.has(p.key));
  const accounts = prefs ? state.accounts.filter((a) => a.provider_key === prefs.provider) : [];
  return (
    <Section
      id="auto-review"
      note={t("默认关闭。打开后，一轮回复结束时若生产代码改动超过 100 行，或碰到鉴权、令牌、沙箱、审批、网络出口、打包签名等文件，会自动请另一家的模型盲审。会消耗下面这个账号的额度。只做提示，不会替你批准或修改任何东西。")}
    >
      {loadProblem && <p className="note note-danger">{loadProblem}</p>}
      {prefs && (
        <>
          <Row title={t("大改动后自动盲审")} hint={t("关闭时只在「Diff/审查」里提示，并给一个手动开始的按钮。")}>
            <Switch label={t("大改动后自动盲审")} checked={prefs.enabled} onChange={(enabled) => commit({ ...prefs, enabled })} />
          </Row>
          <Row title={t("由谁审查")} hint={t("必须和写代码的不是同一家。没有可用的另一家时会如实说明，不会改用同一家。")}>
            <CustomSelect
              ariaLabel={t("由谁审查")}
              value={prefs.provider}
              onChange={(provider) => commit({ ...prefs, provider, account_slot: "" })}
              options={[
                ...(prefs.provider ? [] : [{ value: "", label: t("请选择") }]),
                ...providers.map((p) => ({ value: p.key, label: known(p.name) }))
              ]}
            />
          </Row>
          {accounts.length > 0 && (
            <Row title={t("账号")}>
              <CustomSelect
                ariaLabel={t("账号")}
                value={prefs.account_slot}
                onChange={(account_slot) => commit({ ...prefs, account_slot })}
                options={[{ value: "", label: t("默认登录") }, ...accounts.map((a) => ({ value: a.slot_id, label: a.label }))]}
              />
            </Row>
          )}
          <Row title={t("模型 ID")}>
            <form
              className="set-inline-form"
              onSubmit={(e) => {
                e.preventDefault();
                const value = new FormData(e.currentTarget).get("model")?.toString().trim() ?? "";
                commit({ ...prefs, model_id: value });
              }}
            >
              <input
                name="model"
                className="set-input"
                type="text"
                aria-label={t("模型 ID")}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
                defaultValue={prefs.model_id}
                key={prefs.model_id}
              />
              <button type="submit" className="btn-mini">
                {t("保存")}
              </button>
            </form>
          </Row>
        </>
      )}
      {save.message && <ActionStatus {...save} />}
    </Section>
  );
}
