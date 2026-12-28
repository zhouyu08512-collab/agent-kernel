import React, { useEffect, useState, useSyncExternalStore } from "react";
import { BotAvatar } from "./BotAvatar";
import { type ColorWarning, colorWarnings, CUSTOM_KEYS, pageColors, readableOn } from "./colors.ts";
import { CustomSelect } from "./CustomSelect";
import type { Message } from "./i18n.ts";
import { Icon } from "./icons";
import {
  ACCENTS,
  AVATAR_SIZES,
  DEFAULT_PREFS,
  EFFORT_PALETTES,
  FONT_SIZES,
  type FontSizeKey,
  isFontSize,
  type Prefs,
  SHORTCUTS
} from "./prefs.ts";
import type { SerenaPlayback } from "./SerenaPlayback";
import type { SectionId } from "./settingsIndex.ts";
import { Choice, Row, Section, Switch } from "./settingsKit";
import type { BotProfile } from "./store";
import { applyThemeChoice, fontInstalled, readStoredTheme, ThemeChoice, useDark } from "./theme.ts";
import { MOD_KEY, setPref, setPrefs, usePrefs, useText } from "./usePrefs.ts";
import { type AudioInputDevice, listAudioInputDevices, localMicrophone, serenaPlayer } from "./voiceAudio";
import {
  readVoiceSpeed,
  readVoiceVolume,
  VOICE_SPEEDS,
  type VoiceSpeed,
  writeVoiceSpeed,
  writeVoiceVolume
} from "./voicePreferences.ts";
import { ContinuousVoiceToggle } from "./VoiceSession";

export function GeneralPage({
  serena,
  estopEngaged
}: {
  serena: SerenaPlayback;
  estopEngaged: boolean;
}): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const micDeviceId = useSyncExternalStore(localMicrophone.subscribe, () => localMicrophone.getDeviceId());
  const [devices, setDevices] = useState<AudioInputDevice[]>([]);
  const [volumePct, setVolumePct] = useState(() => Math.round(readVoiceVolume(localStorage) * 100));
  const [speed, setSpeed] = useState<VoiceSpeed>(() => readVoiceSpeed(localStorage));

  useEffect(() => {
    let alive = true;
    const refresh = () => {
      void listAudioInputDevices().then((list) => {
        if (alive) setDevices(list);
      });
    };
    refresh();
    const md = navigator.mediaDevices;
    md?.addEventListener?.("devicechange", refresh);
    return () => {
      alive = false;
      md?.removeEventListener?.("devicechange", refresh);
    };
  }, []);

  const micOptions = [
    { value: "", label: t("系统默认麦克风") },
    ...devices.map((d) => ({ value: d.deviceId, label: d.label })),
    ...(micDeviceId && !devices.some((d) => d.deviceId === micDeviceId)
      ? [{ value: micDeviceId, label: t("已保存麦克风") }]
      : [])
  ];

  return (
    <Section title="基础偏好">
      <Row
        anchor="workspace-view"
        hint={t("专注只留对话，工程会显示右侧工具栏。窗口较窄时，用顶栏按钮临时打开。")}
      >
        <Choice
          label={t("界面工作模式")}
          value={prefs.rightRail ? "engineering" : "focus"}
          options={[
            { value: "focus", label: t("专注") },
            { value: "engineering", label: t("工程") }
          ]}
          onChange={(view) => setPref("rightRail", view === "engineering")}
        />
      </Row>
      <Row anchor="language" hint={t("角色名称、话题标题和回复内容保持原样，不会翻译。")}>
        <CustomSelect
          ariaLabel={t("界面语言")}
          value={prefs.lang}
          options={[
            { value: "zh", label: "中文" },
            { value: "en", label: "English" }
          ]}
          onChange={(lang) => setPref("lang", lang)}
        />
      </Row>
      <Row
        anchor="sending"
        hint={prefs.sendKey === "enter" ? t("按 Shift + Enter 换行。") : t("按 Enter 换行。")}
      >
        <CustomSelect
          ariaLabel={t("发送快捷键")}
          value={prefs.sendKey}
          options={[
            { value: "enter", label: "Enter" },
            { value: "mod_enter", label: `${MOD_KEY} + Enter` }
          ]}
          onChange={(sendKey) => setPref("sendKey", sendKey)}
        />
      </Row>
      <Row
        anchor="busy"
        hint={
          prefs.busyAction === "queue"
            ? t("加入队列，等当前回复结束后再发送。")
            : t("停下当前回复，马上处理新消息。")
        }
      >
        <CustomSelect
          ariaLabel={t("忙碌时回车行为")}
          value={prefs.busyAction}
          options={[
            { value: "queue", label: t("排队") },
            { value: "steer", label: t("插话") }
          ]}
          onChange={(busyAction) => setPref("busyAction", busyAction)}
        />
      </Row>
      <Row anchor="speech" hint={t("只朗读真实模型的回复。第一次朗读要先加载本地模型，需要几秒。")}>
        <Switch label={t("Serena 朗读回复")} checked={serena.autoSpeak} onChange={serena.setAutoSpeak} />
      </Row>
      <Row anchor="continuous-voice" hint={t("说完自动发送，然后继续听。")}>
        <ContinuousVoiceToggle disabled={estopEngaged} />
      </Row>
      <Row anchor="voice-volume" hint={t("调整 Serena 播报音量，独立于系统总音量。")}>
        <label className="voice-volume-control">
          <span className="visually-hidden">{t("播报音量")}</span>
          <input
            type="range"
            className="voice-volume-slider"
            min={0}
            max={100}
            step={5}
            value={volumePct}
            aria-label={t("播报音量")}
            aria-valuetext={`${volumePct}%`}
            style={
              {
                "--attr-min": 0,
                "--attr-max": 100,
                "--control-value": volumePct
              } as React.CSSProperties
            }
            onChange={(e) => {
              const nextPct = Number(e.target.value);
              setVolumePct(nextPct);
              serenaPlayer.setVolume(writeVoiceVolume(localStorage, nextPct / 100));
            }}
          />
          <span className="voice-volume-value" aria-hidden="true">{`${volumePct}%`}</span>
        </label>
      </Row>
      <Row anchor="voice-speed" hint={t("控制 Serena 语音播报语速，与悬浮语音条实时同步。")}>
        <Choice
          label={t("播报语速")}
          value={String(speed)}
          options={VOICE_SPEEDS.map((rate) => ({ value: String(rate), label: `${rate}x` }))}
          onChange={(next) => {
            const parsed = Number(next) as VoiceSpeed;
            setSpeed(parsed);
            serenaPlayer.setPlaybackRate(writeVoiceSpeed(localStorage, parsed));
          }}
        />
      </Row>
      <Row anchor="voice-mic" hint={t("选择连续语音和听写使用的本地麦克风。")}>
        <CustomSelect
          id="settings-voice-mic-device"
          ariaLabel={t("麦克风设备")}
          value={micDeviceId}
          menuWidth={260}
          options={micOptions}
          onChange={(next) => {
            void localMicrophone.setDeviceId(next).catch(() => undefined);
          }}
        />
      </Row>
    </Section>
  );
}

const THEMES = [
  { value: "system", label: "跟随系统" },
  { value: "light", label: "浅色" },
  { value: "dark", label: "深色" }
] as const;

const SHIFT_KEY = MOD_KEY === "⌘" ? "⇧" : "Shift";

const ACCENT_LABELS = { ink: "黑白", blue: "蓝", green: "绿", violet: "紫", orange: "橙" } as const;

const EFFORT_LABELS = {
  "obsidian-mono": "钛银墨玉",
  "cosmos-violet": "深空堇紫",
  "solar-amber": "熔金琥珀"
} as const;

const PLAIN_COLORS = { bgLight: "", bgDark: "", inkLight: "", inkDark: "" };

function pickTheme({ themePreset, accent, effortPalette, bgLight, bgDark, inkLight, inkDark }: Prefs): Partial<Prefs> {
  return { themePreset, accent, effortPalette, bgLight, bgDark, inkLight, inkDark };
}

function ThemePresetRow(): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const [status, setStatus] = useState<Message | null>(null);
  const copy = () =>
    navigator.clipboard
      .writeText(JSON.stringify(pickTheme(prefs), null, 2))
      .then(() => setStatus("已复制"))
      .catch(() => setStatus("没有复制成功。"));
  return (
    <Row anchor="theme-preset" hint={t("选择预设会清掉自定义的背景和前景。")}>
      <span className="note" role="status">
        {status && t(status)}
      </span>
      <button
        type="button"
        className="icon-btn"
        aria-label={t("还原默认主题")}
        title={t("还原默认主题")}
        onClick={() => {
          setPrefs(pickTheme(DEFAULT_PREFS));
          setStatus("已还原");
        }}
      >
        <Icon name="refresh" size={14} />
      </button>
      <button
        type="button"
        className="icon-btn"
        aria-label={t("复制当前主题配置")}
        title={t("复制当前主题配置")}
        onClick={() => void copy()}
      >
        <Icon name="copy" size={14} />
      </button>
      <CustomSelect
        ariaLabel={t("主题")}
        value={prefs.themePreset}
        options={[
          { value: "grok-build", label: "Grok Build", hint: t("细线分隔，黑白分明") },
          { value: "codex-paper", label: t("Codex 极简"), hint: t("柔和灰底，浅色面板") }
        ]}
        onChange={(themePreset) => {
          setPrefs({ ...PLAIN_COLORS, themePreset });
          setStatus(null);
        }}
      />
    </Row>
  );
}

function ColorRow({
  anchor,
  part,
  hint
}: {
  anchor: "background" | "foreground";
  part: "canvas" | "ink";
  hint: Message;
}): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const scheme = useDark() ? "dark" : "light";
  const key = CUSTOM_KEYS[scheme][part];
  const color = pageColors(prefs, scheme)[part];
  const name = t(anchor === "background" ? "背景" : "前景");
  return (
    <Row anchor={anchor} hint={t(hint, { scheme: t(scheme === "dark" ? "深色" : "浅色").toLowerCase() })}>
      {prefs[key] && (
        <button
          type="button"
          className="icon-btn"
          aria-label={t("{name}恢复默认", { name })}
          title={t("{name}恢复默认", { name })}
          onClick={() => setPref(key, "")}
        >
          <Icon name="refresh" size={14} />
        </button>
      )}
      <label className="set-color">
        <input type="color" aria-label={name} value={color} onChange={(e) => setPref(key, e.target.value.toLowerCase())} />
        <span>{color.toUpperCase()}</span>
      </label>
    </Row>
  );
}

function warningText(warning: ColorWarning, dark: boolean): [Message, Record<string, string>?] {
  if (warning.kind === "inverted") {
    return [dark ? "深色模式下文字比背景暗，代码高亮和状态颜色可能看不清。" : "浅色模式下背景比文字暗，代码高亮和状态颜色可能看不清。"];
  }
  const { kind, ratio } = warning;
  return [
    kind === "text"
      ? "文字和背景的对比度只有 {ratio}:1，低于 4.5:1，可能看不清。"
      : "强调色和背景的对比度只有 {ratio}:1，低于 3:1，按钮可能不明显。",
    { ratio }
  ];
}

function ColorWarnings(): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const dark = useDark();
  const scheme = dark ? "dark" : "light";
  const warnings = colorWarnings(prefs, scheme);
  // RATIONALE: this text and its button stay black or white, so they can be read when the chosen colors cannot.
  const readable = { "--readable": readableOn(pageColors(prefs, scheme).canvas) } as React.CSSProperties;
  return (
    <div className="set-color-warnings" style={readable}>
      <div role="status">
        {warnings.map((warning) => (
          <p key={warning.kind}>
            <Icon name="octagon" size={13} />
            {t(...warningText(warning, dark))}
          </p>
        ))}
      </div>
      {warnings.length > 0 && (
        <button
          type="button"
          className="btn-mini"
          onClick={() => setPrefs(dark ? { bgDark: "", inkDark: "" } : { bgLight: "", inkLight: "" })}
        >
          {t("恢复默认颜色")}
        </button>
      )}
    </div>
  );
}

function FontSizeInput({ name, label }: { name: FontSizeKey; label: string }): React.ReactElement {
  const saved = usePrefs()[name];
  const [draft, setDraft] = useState<string | null>(null);
  const { min, max, step } = FONT_SIZES[name];
  return (
    <span className="set-size">
      <input
        type="number"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        className="set-input"
        required
        value={draft ?? saved}
        onChange={(e) => {
          setDraft(e.target.value);
          if (isFontSize(name, e.target.valueAsNumber)) setPref(name, e.target.valueAsNumber);
        }}
        onBlur={() => setDraft(null)}
      />
      px
    </span>
  );
}

function AdvancedLook({ target }: { target: { section: SectionId } | null }): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const [open, setOpen] = useState(target?.section === "advanced-look");
  const [seen, setSeen] = useState(target);
  // RATIONALE: a search for a font size must land on open rows, so the state changes before the page is drawn.
  if (target !== seen) {
    setSeen(target);
    if (target?.section === "advanced-look") setOpen(true);
  }
  const sizeHint = (key: FontSizeKey, hint: Message) =>
    t(hint, { min: FONT_SIZES[key].min, max: FONT_SIZES[key].max, initial: DEFAULT_PREFS[key] });
  return (
    <Section
      id="advanced-look"
      actions={
        <button type="button" className="btn-mini set-fold" aria-expanded={open} onClick={() => setOpen(!open)}>
          {t(open ? "收起" : "展开")}
          <Icon name={open ? "chevronDown" : "chevronRight"} size={13} />
        </button>
      }
    >
      {open ? (
        <>
          <Row title={t("界面字号")} hint={sizeHint("uiFontSize", "菜单和控件的字号，{min} 到 {max}，默认 {initial}。")}>
            <FontSizeInput name="uiFontSize" label={t("界面字号")} />
          </Row>
          <Row title={t("内容字号")} hint={sizeHint("contentFontSize", "聊天消息和文档的字号，{min} 到 {max}，默认 {initial}。")}>
            <FontSizeInput name="contentFontSize" label={t("内容字号")} />
          </Row>
          <Row title={t("代码字号")} hint={sizeHint("codeFontSize", "代码块和改动对比的字号，{min} 到 {max}，默认 {initial}。")}>
            <FontSizeInput name="codeFontSize" label={t("代码字号")} />
          </Row>
          <Row title={t("减少动态效果")} hint={t("开启后停掉过渡和头像动画。")}>
            <Choice
              label={t("减少动态效果")}
              value={prefs.reduceMotion}
              options={[
                { value: "system", label: t("系统") },
                { value: "on", label: t("开启") },
                { value: "off", label: t("不减少") }
              ]}
              onChange={(reduceMotion) => setPref("reduceMotion", reduceMotion)}
            />
          </Row>
          <Row title={t("界面字体粗细")} hint={t("标题和按钮保持原来的粗细。")}>
            <CustomSelect
              ariaLabel={t("界面字体粗细")}
              value={prefs.fontWeight}
              options={[
                { value: "regular", label: t("常规") },
                { value: "medium", label: t("中等") }
              ]}
              onChange={(fontWeight) => setPref("fontWeight", fontWeight)}
            />
          </Row>
          <Row title={t("内容字体")} hint={t("聊天消息和文档使用的字体。")}>
            <CustomSelect
              ariaLabel={t("内容字体")}
              value={prefs.contentFont}
              options={[
                { value: "same", label: t("与界面字体相同") },
                { value: "sans", label: t("系统无衬线") },
                { value: "mono", label: t("等宽字体") }
              ]}
              onChange={(contentFont) => setPref("contentFont", contentFont)}
            />
          </Row>
        </>
      ) : (
        <p className="note set-fold-note">{t("展开后可以调整字号、动态效果、字体粗细和内容字体。")}</p>
      )}
    </Section>
  );
}

export function AppearancePage({
  sampleBot,
  target,
  onResetRails
}: {
  sampleBot: BotProfile | undefined;
  target: { section: SectionId } | null;
  onResetRails: () => void;
}): React.ReactElement {
  const { t } = useText();
  const prefs = usePrefs();
  const [theme, setTheme] = useState<ThemeChoice>(readStoredTheme);
  const [hasInter] = useState(() => fontInstalled("Inter"));

  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === "color-scheme") setTheme(readStoredTheme());
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  return (
    <>
      <Section title="视觉风格">
        <Row anchor="theme" hint={t("跟随系统，或固定用浅色、深色。")}>
          <div className="set-themes" role="radiogroup" aria-label={t("颜色模式")}>
            {THEMES.map(({ value, label }) => (
              <label key={value} data-theme-choice={value}>
                <input
                  type="radio"
                  name="theme"
                  checked={theme === value}
                  onChange={() => {
                    setTheme(value);
                    applyThemeChoice(value);
                  }}
                />
                <span className="set-theme-preview" data-scheme={value} aria-hidden="true">
                  <i />
                  <i />
                </span>
                <span>{t(label)}</span>
              </label>
            ))}
          </div>
        </Row>
        <ThemePresetRow />
        <Row anchor="accent" hint={t("用在主要按钮、选中的开关和勾选框上。")}>
          <CustomSelect
            ariaLabel={t("强调色")}
            value={prefs.accent}
            lead={<i className="set-accent-dot" data-accent={prefs.accent} aria-hidden="true" />}
            options={ACCENTS.map((accent) => ({ value: accent, label: t(ACCENT_LABELS[accent]) }))}
            onChange={(accent) => setPref("accent", accent)}
          />
        </Row>
        <Row anchor="effort-palette" hint={t("模型菜单里思考深度滑块的颜色。")}>
          <Choice
            separate
            label={t("思考深度配色")}
            value={prefs.effortPalette}
            options={EFFORT_PALETTES.map((palette) => ({
              value: palette,
              label: (
                <>
                  <i className="set-effort-dot" data-effort-palette={palette} aria-hidden="true" />
                  {t(EFFORT_LABELS[palette])}
                </>
              )
            }))}
            onChange={(palette) => setPref("effortPalette", palette)}
          />
        </Row>
        <ColorRow anchor="background" part="canvas" hint="只改{scheme}模式的页面底色，面板和边线会跟着调整。" />
        <ColorRow anchor="foreground" part="ink" hint="只改{scheme}模式的文字颜色。" />
        <ColorWarnings />
        <Row
          anchor="ui-font"
          hint={
            prefs.uiFont === "inter" && !hasInter
              ? t("这台电脑没有安装 Inter，现在显示的是系统字体。")
              : t("菜单、控件和标题使用的字体。")
          }
        >
          <CustomSelect
            ariaLabel={t("界面字体")}
            value={prefs.uiFont}
            options={[
              { value: "system", label: t("系统") },
              { value: "inter", label: "Inter", hint: hasInter ? undefined : t("这台电脑没有安装"), disabled: !hasInter },
              { value: "mono", label: "SF Mono" }
            ]}
            onChange={(uiFont) => setPref("uiFont", uiFont)}
          />
        </Row>
      </Section>
      <Section title="工作区布局">
        <Row anchor="avatars" hint={t("左侧栏 Bot 列表里的头像大小。")}>
          {sampleBot && (
            <span className="set-avatar-sample">
              <BotAvatar botId={sampleBot.id} appearance={sampleBot.appearance} size={prefs.avatarSize} />
            </span>
          )}
          <Choice
            label={t("侧栏机器人头像尺寸")}
            value={prefs.avatarSize}
            options={AVATAR_SIZES.map((size) => ({
              value: size,
              label: size === DEFAULT_PREFS.avatarSize ? t("{size}（推荐）", { size }) : String(size)
            }))}
            onChange={(size) => setPref("avatarSize", size)}
          />
        </Row>
        <Row anchor="rails" hint={t("左右栏恢复默认宽度。平时在主界面拖动分隔线调整。")}>
          <button type="button" className="btn" onClick={onResetRails}>
            <Icon name="refresh" size={13} />
            {t("重置")}
          </button>
        </Row>
      </Section>
      <AdvancedLook target={target} />
    </>
  );
}

function Keys({ keys }: { keys: string[] }): React.ReactElement {
  return <kbd className="set-keys">{keys.join(" ")}</kbd>;
}

export function ShortcutsPage(): React.ReactElement {
  const { t } = useText();
  const { sendKey, busyAction } = usePrefs();
  const send = sendKey === "enter" ? ["Enter"] : [MOD_KEY, "+", "Enter"];
  const newline = sendKey === "enter" ? ["Shift", "+", "Enter"] : ["Enter"];
  return (
    <>
      <Section id="global-keys">
        {SHORTCUTS.map((s) => (
          <Row key={s.action} title={t(s.label)}>
            <Keys keys={[MOD_KEY, ...(s.shift ? [SHIFT_KEY] : []), s.key.toUpperCase()]} />
          </Row>
        ))}
      </Section>
      <Section id="composer-keys" note={t("发送键可以在「常规与输入」里改。")}>
        <Row
          title={t("发送")}
          hint={busyAction === "queue" ? t("回复进行中会加入队列。") : t("回复进行中会插话。")}
        >
          <Keys keys={send} />
        </Row>
        <Row title={t("换行")}>
          <Keys keys={newline} />
        </Row>
        <Row title={t("打开命令列表")} hint={t("在消息开头输入。")}>
          <Keys keys={["/"]} />
        </Row>
        <Row title={t("点名角色或引用文件")}>
          <Keys keys={["@"]} />
        </Row>
        <Row title={t("选用列表里的建议")}>
          <Keys keys={["Tab"]} />
        </Row>
      </Section>
    </>
  );
}
