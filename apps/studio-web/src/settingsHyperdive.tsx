import {DiveModel} from "./DiveSession";
import React, { useEffect, useId, useRef, useState } from "react";
import { CustomSelect } from "./CustomSelect";
import { Icon } from "./icons";
import { ActionStatus, Row, Section, Switch, useAction } from "./settingsKit";
import { type HyperDiveSettingsView, StudioState, studioStore } from "./store";
import { useText } from "./usePrefs.ts";

const HOTKEY_OPTIONS = [
  { value: "Option+Space", label: "⌥ Space" },
  { value: "Command+Shift+D", label: "⌘ ⇧ D" },
  { value: "Control+Space", label: "⌃ Space" }
] as const;

export function HyperdiveSettingsPage({ state }: { state: StudioState }): React.ReactElement {
  const { t } = useText();
  const settings = state.hyperdiveSettings;
  const saveAction = useAction();
  const clearAction = useAction();
  const haltAction = useAction();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const [draftInstructions, setDraftInstructions] = useState(settings.custom_instructions);

  useEffect(() => {
    void studioStore.refreshHyperdiveSettings().catch(() => undefined);
    void studioStore.refreshHyperdiveStatus().catch(() => undefined);
  }, []);

  const update = (patch: Partial<HyperDiveSettingsView>, savedNote?: string) => {
    void saveAction.run(async () => {
      await studioStore.saveHyperdiveSettings(patch);
      return savedNote ?? t("已保存。");
    });
  };

  const openInstructions = () => {
    setDraftInstructions(settings.custom_instructions);
    dialogRef.current?.showModal();
  };

  const saveInstructions = () => {
    dialogRef.current?.close();
    update({ custom_instructions: draftInstructions }, t("已更新自定义指令。"));
  };

  return (
    <>
      <Section id="hyperdive-general" title="常规控制">
        <Row
          title={t("HyperDive 独立程序与桌面控制")}
          hint={t("开启后在程序坞显示独立 HyperDive 图标与悬浮胶囊，关闭后自动退出。")}
        >
          {state.hyperdiveSession.running && (
            <button
              type="button"
              className="btn"
              disabled={haltAction.busy}
              onClick={() =>
                void haltAction.run(async () => {
                  await studioStore.haltHyperdive("settings_halt_button");
                  return t("已停止当前桌面任务，普通聊天不受影响。");
                })
              }
            >
              <Icon name="stop" size={13} />
              {t("停止桌面任务")}
            </button>
          )}
          <Switch
            label={t("HyperDive 独立程序与桌面控制")}
            checked={state.hyperdiveSession.running}
            disabled={state.estopEngaged}
            onChange={(on) => void (on ? studioStore.startHyperdive() : studioStore.stopHyperdive())}
          />
        </Row>
        <p className="note">{t("仅用于 HyperDive，不更改项目聊天模型。")}</p>
        <DiveModel state={state} prefix="dive-settings"/>
        <Row title={t("呼出快捷键")} hint={t("快速呼出或隐藏 HyperDive 悬浮胶囊。")}>
          <CustomSelect
            ariaLabel={t("呼出快捷键")}
            value={settings.hotkey}
            options={HOTKEY_OPTIONS.map((opt) => ({ value: opt.value, label: opt.label }))}
            onChange={(hotkey) => update({ hotkey })}
          />
        </Row>
        <Row title={t("模型速度")} hint={t("控制视觉操作时的思考与响应平衡。")}>
          <CustomSelect
            ariaLabel={t("模型速度")}
            value={settings.model_speed}
            options={[
              { value: "fast", label: t("快速") },
              { value: "balanced", label: t("均衡") },
              { value: "accurate", label: t("精准") }
            ]}
            onChange={(model_speed) => update({ model_speed: model_speed as HyperDiveSettingsView["model_speed"] })}
          />
        </Row>
        <Row title={t("鼠标速度")} hint={t("控制 AI 移动和点击鼠标时的速度档位。")}>
          <CustomSelect
            ariaLabel={t("鼠标速度")}
            value={settings.mouse_speed}
            options={[
              { value: "slow", label: t("慢") },
              { value: "normal", label: t("标准") },
              { value: "fast", label: t("快") }
            ]}
            onChange={(mouse_speed) => update({ mouse_speed: mouse_speed as HyperDiveSettingsView["mouse_speed"] })}
          />
        </Row>
        <Row
          title={t("自定义指令")}
          hint={
            settings.custom_instructions.trim()
              ? settings.custom_instructions.trim().slice(0, 80)
              : t("为 HyperDive 设定默认操作偏好与避让规则。")
          }
        >
          <button type="button" className="btn" onClick={openInstructions}>
            {t("管理")}
          </button>
        </Row>
        {(saveAction.message || haltAction.message) && (
          <ActionStatus
            message={haltAction.message || saveAction.message}
            failed={haltAction.failed || saveAction.failed}
          />
        )}
      </Section>

      <Section id="hyperdive-safety" title="交互与安全">
        <Row title={t("工作时打字交互")} hint={t("允许在 HyperDive 执行任务时继续输入补充说明。")}>
          <Switch
            label={t("工作时打字交互")}
            checked={settings.type_while_working}
            onChange={(type_while_working) => update({ type_while_working })}
          />
        </Row>
        <Row title={t("安全确认策略")} hint={t("支付、终端、系统设置、删除与外发始终需要人工确认。")}>
          <CustomSelect
            ariaLabel={t("安全确认策略")}
            value={settings.safety_policy}
            options={[
              { value: "confirm_high_risk", label: t("仅高危二次确认") },
              { value: "confirm_every_task", label: t("每次任务均确认") },
              { value: "session_lease", label: t("本会话常规直通") }
            ]}
            onChange={(safety_policy) =>
              update({ safety_policy: safety_policy as HyperDiveSettingsView["safety_policy"] })
            }
          />
        </Row>
        <Row title={t("默认执行模式")} hint={t("纯视觉模式零侵入、全程模拟真实键鼠操作。")}>
          <CustomSelect
            ariaLabel={t("默认执行模式")}
            value={settings.default_execution_mode}
            options={[
              { value: "pure_vision", label: t("纯视觉模式（推荐）") },
              { value: "assisted_native", label: t("辅助功能增强") },
              { value: "browser_enhanced", label: t("浏览器调试增强") }
            ]}
            onChange={(default_execution_mode) =>
              update({
                default_execution_mode: default_execution_mode as HyperDiveSettingsView["default_execution_mode"]
              })
            }
          />
        </Row>
        <Row title={t("发光多色 AI 光标")} hint={t("多任务并发时为每个 HyperDive 会话显示不同颜色的发光光标。")}>
          <Switch
            label={t("发光多色 AI 光标")}
            checked={settings.multi_color_cursor}
            onChange={(multi_color_cursor) => update({ multi_color_cursor })}
          />
        </Row>
        <Row title={t("并行会话上限")} hint={t("允许常规对话按需拉起的最大并行 HyperDive 实例数。")}>
          <CustomSelect
            ariaLabel={t("并行会话上限")}
            value={String(settings.max_concurrent_sessions)}
            options={[1, 2, 3, 4, 5, 6].map((n) => ({ value: String(n), label: String(n) }))}
            onChange={(val) => update({ max_concurrent_sessions: Number(val) })}
          />
        </Row>
        <Row title={t("任务记忆")} hint={t("清除所有项目的 HyperDive 任务历史和本地操作节奏统计。不会删除独立留存的任务证据。")}>
          <button
            type="button"
            className="btn"
            disabled={clearAction.busy}
            onClick={() =>
              void clearAction.run(async () => {
                await studioStore.clearHyperdiveMemory();
                return t("已清空任务记忆。");
              })
            }
          >
            {t("清空记忆")}
          </button>
        </Row>
        {clearAction.message && <ActionStatus {...clearAction} />}
      </Section>

      <dialog ref={dialogRef} aria-labelledby={titleId} {...({ closedby: "any" } as Record<string, string>)}>
        <div className="dialog-inner">
          <h1 id={titleId}>{t("HyperDive 自定义指令")}</h1>
          <p className="note-plain">{t("这些指令会附加到 HyperDive 桌面执行上下文中，不会覆盖安全硬红线。")}</p>
          <textarea
            className="set-textarea"
            rows={6}
            value={draftInstructions}
            placeholder={t("例如：操作浏览器时不要关闭我的已固定标签页；优先点击明确文字按钮。")}
            onChange={(e) => setDraftInstructions(e.target.value)}
          />
          <div className="dialog-actions">
            <button type="button" className="btn" onClick={() => dialogRef.current?.close()}>
              {t("取消")}
            </button>
            <button type="button" className="btn btn-primary" onClick={saveInstructions}>
              {t("保存")}
            </button>
          </div>
        </div>
      </dialog>
    </>
  );
}
