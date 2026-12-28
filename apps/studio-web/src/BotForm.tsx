import React, { useId, useState } from "react";
import { BotAvatar } from "./BotAvatar";
import { accountKey, accountOf, boundFields, findModelEntry, FOLLOWS_THREAD, modelsFor, pickOf, repick } from "./botModel.ts";
import { CustomSelect } from "./CustomSelect";
import { allowedEfforts, effortLabel } from "./EffortSlider";
import type { Message } from "./i18n.ts";
import { LUMICORE_SHAPES, type LumicoreMode } from "./lumicore";
import { ActionStatus, Choice, Row, useAction } from "./settingsKit";
import { PROVIDERS } from "./ModelPicker";
import { AccountSlotView, BotProfile, studioStore } from "./store";
import { nameToSave } from "./names.ts";
import { useText } from "./usePrefs.ts";

const MOODS: ReadonlyArray<{ value: LumicoreMode; label: Message }> = [
  { value: "idle", label: "待机" },
  { value: "happy", label: "开心" },
  { value: "working", label: "工作中" }
];

const SWATCHES = [
  "#f1ede4",
  "#2c2e35",
  "#e85d2a",
  "#2563eb",
  "#0d9488",
  "#6366f1",
  "#d946ef",
  "#e11d48",
  "#f59e0b",
  "#475569"
];

const FALLBACK_TOOLS = ["read_file", "search_workspace", "workspace_write"];

export function BotForm({
  bot,
  accounts,
  knownTools,
  heading,
  onCancel,
  onSaved
}: {
  bot: BotProfile | null;
  accounts: AccountSlotView[];
  knownTools: string[];
  heading?: React.ReactNode;
  onCancel?: () => void;
  onSaved: (botId: string) => void;
}): React.ReactElement {
  const { t, known, botName } = useText();
  const { busy, message, failed, run } = useAction();
  const fieldId = useId();
  const [id, setId] = useState(bot?.id ?? "");
  const shown = bot ? botName(bot) : "";
  const [name, setName] = useState(shown);
  const [shape, setShape] = useState<string>(bot ? (bot.appearance?.shape ?? "orb") : "prism");
  const [color, setColor] = useState(bot?.appearance?.accent_color ?? "#2563eb");
  const [mood, setMood] = useState<LumicoreMode>("idle");
  const [instructions, setInstructions] = useState(bot?.system_instructions ?? "");
  const [pick, setPick] = useState(() => pickOf(bot));
  const [tools, setTools] = useState<string[]>(
    bot ? (bot.allowed_tools ?? ["read_file"]) : ["read_file", "search_workspace"]
  );

  const account = accountOf(pick.account, accounts);
  const gone = pick.account !== FOLLOWS_THREAD && !account;
  const nameOnly =
    pick.account === FOLLOWS_THREAD && Boolean(bot?.bound_model_id) && pickOf(bot).account === FOLLOWS_THREAD;
  const models = account ? modelsFor(account.provider, account.slot, accounts) : [];
  const model = findModelEntry(models, pick.model);
  const providerName = (key: string) => known(PROVIDERS.find((p) => p.key === key)?.name ?? key);
  const change = (next: Partial<typeof pick>) => setPick((now) => repick(now, next, accounts));

  const save = (e: React.FormEvent) => {
    e.preventDefault();
    void run(async () => {
      const payload = {
        id: id.trim(),
        display_name: bot ? nameToSave(bot.display_name, shown, name) : name.trim(),
        appearance: { shape, accent_color: color },
        system_instructions: instructions,
        // RATIONALE: saving a new name must not quietly turn a role whose account is gone into one that answers with whatever the thread uses.
        ...(gone && bot
          ? {
              bound_provider: bot.bound_provider,
              bound_account_slot: bot.bound_account_slot,
              bound_model_id: bot.bound_model_id,
              bound_effort: bot.bound_effort
            }
          : boundFields(pick, accounts)),
        allowed_tools: tools,
        writes_files: tools.includes("workspace_write")
      };
      await (bot ? studioStore.updateBot(payload) : studioStore.createBot(payload));
      onSaved(payload.id);
      return t("已保存。");
    });
  };

  return (
    <form className="bot-form" onSubmit={save}>
      <div className="set-bot-head">
        <div className="set-bot-stage">
          <BotAvatar botId={id || "new"} appearance={{ shape, accent_color: color }} size={96} mode={mood} draggable />
        </div>
        <div>
          {heading}
          <p className="note">{t("拖动左侧的 3D 机器人，可以转着看。")}</p>
          <Choice
            label={t("预览状态")}
            value={mood}
            options={MOODS.map((m) => ({ value: m.value, label: t(m.label) }))}
            onChange={setMood}
          />
        </div>
      </div>
      <div className="set-rows">
        {!bot && (
          <Row
            title={<label htmlFor={`${fieldId}-id`}>{t("Bot ID")}</label>}
            hint={t("小写字母、数字、下划线、短横线。保存后不能修改。")}
          >
            <input
              id={`${fieldId}-id`}
              className="set-input"
              type="text"
              required
              autoFocus
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              value={id}
              onChange={(e) => setId(e.target.value)}
              placeholder="video_helper"
            />
          </Row>
        )}
        <Row title={<label htmlFor={`${fieldId}-name`}>{t("显示名称")}</label>}>
          <input
            id={`${fieldId}-name`}
            className="set-input"
            type="text"
            required
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t("视频精修助手")}
          />
        </Row>
        <Row title={t("3D 造型")}>
          <div className="set-shapes" role="radiogroup" aria-label={t("3D 造型")}>
            {LUMICORE_SHAPES.map((s) => (
              <label key={s.key} title={t(s.label)}>
                <input
                  type="radio"
                  name={`${fieldId}-shape`}
                  aria-label={t(s.label)}
                  checked={shape === s.key}
                  onChange={() => setShape(s.key)}
                />
                <span>
                  <BotAvatar botId={id || "new"} appearance={{ shape: s.key, accent_color: color }} size={28} />
                </span>
              </label>
            ))}
          </div>
        </Row>
        <Row title={<label htmlFor={`${fieldId}-color`}>{t("主题色")}</label>} hint={t("点色块快速选择，或用右侧取色器自选。")}>
          <div className="set-swatches">
            {SWATCHES.map((hex) => (
              <button
                key={hex}
                type="button"
                style={{ background: hex }}
                aria-label={t("使用颜色 {color}", { color: hex })}
                aria-pressed={color.toLowerCase() === hex}
                onClick={() => setColor(hex)}
              />
            ))}
            <input id={`${fieldId}-color`} type="color" value={color} onChange={(e) => setColor(e.target.value)} />
          </div>
        </Row>
        <Row
          wide
          title={<label htmlFor={`${fieldId}-instructions`}>{t("专属指令")}</label>}
          hint={t("最多 4096 字节。")}
        >
          <textarea
            id={`${fieldId}-instructions`}
            className="set-input"
            value={instructions}
            onChange={(e) => setInstructions(e.target.value)}
            placeholder={t("例如：优先给出可判断的小样，不擅自批量覆盖文件。")}
          />
        </Row>
        <Row
          title={<label htmlFor={`${fieldId}-account`}>{t("执行账号")}</label>}
          hint={t("选了账号，这个 Bot 就始终用它回答，话题里另选的模型除外。")}
        >
          <CustomSelect
            id={`${fieldId}-account`}
            menuWidth={290}
            value={pick.account}
            onChange={(next) => change({ account: next })}
            options={[
              { value: FOLLOWS_THREAD, label: t("跟随话题"), hint: t("用输入框里选的模型") },
              ...accounts.map((a) => ({
                value: accountKey(a.provider_key, a.slot_id),
                label: a.label,
                hint: `${providerName(a.provider_key)} · ${t("已发现 {count} 个模型", { count: a.discovered_models.length })}`
              })),
              ...PROVIDERS.filter((p) => p.cli).map((p) => ({
                value: accountKey(p.key, ""),
                label: t("{provider} 默认登录", { provider: known(p.name) }),
                hint: t("使用本机官方 CLI 当前登录的账号")
              })),
              ...(gone
                ? [{ value: pick.account, label: bot?.bound_account_slot ?? "", hint: t("账号已经不在了"), disabled: true }]
                : [])
            ]}
          />
        </Row>
        {gone && (
          <p className="note note-danger" role="status">
            {t("原来绑定的账号已经不在了，这个 Bot 现在答不了。请重新选一个账号。")}
          </p>
        )}
        {nameOnly && (
          <p className="note" role="status">
            {t("以前只填了模型名 {model}，没有选账号，所以一直没有生效。选一个账号就会生效。", {
              model: bot?.bound_model_id ?? ""
            })}
          </p>
        )}
        <Row
          title={<label htmlFor={`${fieldId}-model`}>{t("指定模型")}</label>}
          hint={account && models.length === 0 ? t("这个账号没有模型列表，请填写模型 ID。") : t("列出所选账号能用的模型。")}
        >
          {account && models.length === 0 ? (
            <input
              id={`${fieldId}-model`}
              className="set-input"
              type="text"
              required
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              value={pick.model}
              onChange={(e) => setPick({ ...pick, model: e.target.value })}
            />
          ) : (
            <CustomSelect
              id={`${fieldId}-model`}
              menuWidth={290}
              disabled={!account}
              value={model ? model.model_id : pick.model}
              onChange={(next) => change({ model: next })}
              options={[
                ...models.map((m) => ({
                  value: m.model_id,
                  label: m.display_name,
                  hint: m.display_name === m.model_id ? undefined : m.model_id
                })),
                ...(model
                  ? []
                  : [
                      {
                        value: pick.model,
                        label: pick.model || t("跟随话题"),
                        hint: account ? t("不在这个账号的模型列表里") : undefined
                      }
                    ])
              ]}
            />
          )}
        </Row>
        <Row title={<label htmlFor={`${fieldId}-effort`}>{t("思考深度")}</label>} hint={t("只列出这个模型支持的档位。")}>
          <CustomSelect
            id={`${fieldId}-effort`}
            menuWidth={290}
            disabled={!account}
            value={pick.effort}
            onChange={(next) => change({ effort: next })}
            options={[
              { value: "", label: t("跟随话题") },
              ...allowedEfforts(model?.supported_efforts).map((value) => ({
                value: value as string,
                label: known(effortLabel(value))
              }))
            ]}
          />
        </Row>
        <Row wide title={t("允许使用的工具")} hint={t("勾选 workspace_write 后可以改文件。")}>
          <div className="set-tools" role="group" aria-label={t("允许使用的工具")}>
            {(knownTools.length > 0 ? knownTools : FALLBACK_TOOLS).map((tool) => (
              <label key={tool} className="checkbox-row brand-control">
                <input
                  type="checkbox"
                  checked={tools.includes(tool)}
                  onChange={(e) => setTools(e.target.checked ? [...tools, tool] : tools.filter((known) => known !== tool))}
                />
                <code>{tool}</code>
              </label>
            ))}
          </div>
        </Row>
      </div>
      {message && <ActionStatus message={message} failed={failed} />}
      <div className="set-form-foot">
        <p className="note">{t("任何 Bot 都不能批准自己的操作，也不能推翻验证结果。")}</p>
        {onCancel && (
          <button type="button" className="btn" onClick={onCancel}>
            {t("取消")}
          </button>
        )}
        <button type="submit" className="btn btn-primary" disabled={busy}>
          {t("保存 Bot")}
        </button>
      </div>
    </form>
  );
}
