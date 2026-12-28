import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { EN } from "../src/en.ts";
import { ACCENT_COLORS, BASE, colorWarnings, contrast, CUSTOM_NAMES, customColors, pageColors, readableOn } from "../src/colors.ts";
import { translate, translateIfKnown } from "../src/i18n.ts";
import { DEFAULT_PREFS, matchShortcut, parsePrefs, SHORTCUTS, wantsSend } from "../src/prefs.ts";
import { searchSettings, sectionTitle, SETTINGS_PAGES } from "../src/settingsIndex.ts";

const press = (key, held = {}) => ({
  key,
  metaKey: false,
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  ...held
});

test("偏好：坏数据和越界的值逐项退回默认", () => {
  for (const raw of [null, "", "{", "null", "7", '"zh"', "[]"]) assert.deepEqual(parsePrefs(raw), DEFAULT_PREFS);
  const saved = parsePrefs('{"lang":"en","avatarSize":32,"accent":"pink","rightRail":"yes","sendKey":"mod_enter"}');
  assert.deepEqual(saved, { ...DEFAULT_PREFS, lang: "en", avatarSize: 32, sendKey: "mod_enter" });
  assert.equal(parsePrefs('{"rightRail":false}').rightRail, false);
});

test("外观偏好：越界的字号、坏颜色和没有的选项退回默认，好的值留下", () => {
  const bad = {
    uiFontSize: [11, 19, 13.5, "14", null, Infinity],
    contentFontSize: [11.5, 20.5, 14.2, "16"],
    codeFontSize: [10.5, 16.5, 12.3],
    bgLight: ["red", "#fff", "#12345g", "#ffffff;}", 7],
    inkDark: ["url(x)", "#1234567"],
    themePreset: ["midnight-oled", 1],
    effortPalette: ["pink"],
    uiFont: ["Comic Sans"],
    reduceMotion: [true],
    fontWeight: [500],
    contentFont: ["serif"]
  };
  for (const [key, values] of Object.entries(bad)) {
    for (const value of values) assert.deepEqual(parsePrefs(JSON.stringify({ [key]: value })), DEFAULT_PREFS, `${key} ${value}`);
  }
  const good = {
    ...DEFAULT_PREFS,
    themePreset: "codex-paper",
    effortPalette: "solar-amber",
    bgDark: "#101820",
    uiFont: "mono",
    uiFontSize: 18,
    contentFontSize: 16.5,
    codeFontSize: 11,
    reduceMotion: "off",
    fontWeight: "medium",
    contentFont: "mono"
  };
  assert.deepEqual(parsePrefs(JSON.stringify(good)), good);
  assert.equal(parsePrefs('{"bgLight":"#AABBCC"}').bgLight, "#aabbcc");
});

test("主题颜色：代码里的底色、文字色和强调色与样式表一致", () => {
  const css = (name) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
  const [plain, paper] = css("tokens.css").split('[data-theme-preset="codex-paper"]');
  for (const [preset, source] of [["grok-build", plain], ["codex-paper", paper]]) {
    for (const scheme of ["light", "dark"]) {
      for (const part of ["canvas", "ink"]) {
        assert.equal(source.match(new RegExp(`--gb-${part}-${scheme}: (#\\w+);`))[1], BASE[preset][scheme][part]);
      }
    }
  }
  for (const [accent, { light, dark }] of Object.entries(ACCENT_COLORS)) {
    assert.ok(css("settings.css").includes(`[data-accent="${accent}"] {\n    --accent: light-dark(${light}, ${dark});`), accent);
  }
  for (const name of CUSTOM_NAMES) assert.ok(plain.includes(`--gb-${name}-light:`) && plain.includes(`--gb-${name}-dark:`), name);
});

test("主题颜色：预设自带的颜色在深浅两套下都够清楚", () => {
  const css = readFileSync(new URL("../src/tokens.css", import.meta.url), "utf8");
  const [plain, paper] = css.split('[data-theme-preset="codex-paper"]');
  for (const [preset, source] of [["grok-build", plain], ["codex-paper", paper]]) {
    for (const scheme of ["light", "dark"]) {
      const color = (name) => source.match(new RegExp(`--gb-${name}-${scheme}: (#\\w+);`))[1];
      for (const text of ["ink", "ink-sec"]) {
        for (const ground of ["canvas", "sidebar", "surface", "hover", "active"]) {
          assert.ok(contrast(color(text), color(ground)) >= 4.5, `${preset} ${scheme} ${text} ${ground}`);
        }
      }
      assert.ok(contrast(color("cta-ink"), color("cta-bg")) >= 4.5);
      for (const accent of ["ink", ...Object.keys(ACCENT_COLORS)]) {
        assert.deepEqual(colorWarnings({ ...DEFAULT_PREFS, themePreset: preset, accent }, scheme), []);
      }
    }
  }
});

test("自定义颜色：只影响对应的深浅色，面板跟着走，看不清时提示", () => {
  assert.equal(customColors(DEFAULT_PREFS, "light"), null);
  const navy = { ...DEFAULT_PREFS, bgDark: "#0b1d33" };
  assert.equal(customColors(navy, "light"), null);
  assert.deepEqual(pageColors(navy, "light"), BASE["grok-build"].light);
  const colors = customColors(navy, "dark");
  assert.deepEqual(Object.keys(colors), [...CUSTOM_NAMES]);
  for (const ground of ["canvas", "sidebar", "surface", "hover"]) assert.ok(contrast(colors["ink-sec"], colors[ground]) >= 4.5, ground);
  assert.deepEqual(colorWarnings(navy, "dark"), []);

  const pale = colorWarnings({ ...DEFAULT_PREFS, inkLight: "#9a9a9a" }, "light");
  assert.deepEqual(pale.map((w) => w.kind), ["text"]);
  assert.ok(Number(pale[0].ratio) < 4.5);
  const swapped = colorWarnings({ ...DEFAULT_PREFS, bgLight: "#101010", inkLight: "#f0f0f0", accent: "blue" }, "light");
  assert.deepEqual(swapped.map((w) => w.kind), ["accent", "inverted"]);
  assert.equal(contrast("#000000", "#ffffff"), 21);
  for (const canvas of ["#ffffff", "#000000", "#777777", "#ff0000", "#0000ff"]) assert.ok(contrast(readableOn(canvas), canvas) >= 4.5, canvas);
});

test("发送键：两种设置下换行和发送互不混淆", () => {
  assert.equal(wantsSend(press("Enter"), "enter"), true);
  assert.equal(wantsSend(press("Enter", { shiftKey: true }), "enter"), false);
  assert.equal(wantsSend(press("Enter"), "mod_enter"), false);
  assert.equal(wantsSend(press("Enter", { metaKey: true }), "mod_enter"), true);
  assert.equal(wantsSend(press("Enter", { ctrlKey: true }), "mod_enter"), true);
  assert.equal(wantsSend(press("a", { metaKey: true }), "mod_enter"), false);
});

test("快捷键：Mac 上不抢终端要用的 Control 组合", () => {
  for (const { action, key, shift } of SHORTCUTS) {
    const typed = shift ? key.toUpperCase() : key;
    assert.equal(matchShortcut(press(typed, { metaKey: true, shiftKey: shift }), true), action);
    assert.equal(matchShortcut(press(typed, { ctrlKey: true, shiftKey: shift }), true), null);
    assert.equal(matchShortcut(press(typed, { ctrlKey: true, shiftKey: shift }), false), action);
    const twin = SHORTCUTS.find((s) => s.key === key && s.shift === !shift)?.action ?? null;
    assert.notEqual(twin, action);
    assert.equal(matchShortcut(press(typed, { metaKey: true, shiftKey: !shift }), true), twin);
    assert.equal(matchShortcut(press(typed, { metaKey: true, altKey: true, shiftKey: shift }), true), null);
    assert.equal(matchShortcut(press(typed, { shiftKey: shift }), true), null);
  }
});

test("设置搜索：每个分节都能用中英文标题和关键词搜到", () => {
  const sections = SETTINGS_PAGES.flatMap((page) => page.sections.map((section) => ({ page, section })));
  assert.equal(new Set(sections.map(({ section }) => section.id)).size, sections.length);
  for (const { page, section } of sections) {
    for (const query of [section.title, EN[section.title].toUpperCase(), ...section.words.split(" ")]) {
      const hit = searchSettings(query).find((h) => h.section === section.id);
      assert.equal(hit?.page, page.id, `${query} -> ${section.id}`);
    }
    assert.equal(sectionTitle(section.id), section.title);
  }
  assert.deepEqual(searchSettings("   "), []);
  assert.deepEqual(searchSettings("不存在的设置"), []);
  assert.deepEqual(
    searchSettings("外观 深色").map((h) => h.section),
    ["theme"]
  );
});

test("译文：占位符两边一致，没有漏翻或残留中文", () => {
  const slots = (text) => (text.match(/\{\w+\}/g) ?? []).sort();
  for (const [zh, en] of Object.entries(EN)) {
    assert.deepEqual(slots(en), slots(zh), zh);
    assert.ok(en.trim(), zh);
    assert.doesNotMatch(en, /[\u3000-\u303f\u4e00-\u9fff\uff00-\uffef]/, zh);
  }
  assert.equal(translate("en", "已添加 {name}。", { name: "a" }), "Added a.");
  assert.equal(translate("zh", "已添加 {name}。", { name: "a" }), "已添加 a。");
  assert.equal(translateIfKnown("en", "HTTP 500"), "HTTP 500");
  assert.equal(translateIfKnown("en", "toString"), "toString");
  const kept = "写入时这个文件又被修改，没能恢复原状。换下来的内容没有删除，在同一目录：.studio-next-write-1-2";
  assert.match(translateIfKnown("en", kept), /^[ -~]+ \.studio-next-write-1-2$/);
  assert.equal(translateIfKnown("zh", kept), kept);
  assert.equal(translateIfKnown("en", "没见过的句子：a.txt"), "没见过的句子：a.txt");
});

test("译文：没有不再使用的条目", () => {
  const dir = new URL("../src/", import.meta.url);
  const source = readdirSync(dir)
    .filter((name) => /\.tsx?$/.test(name) && !/^en([A-Z]\w*)?\.ts$/.test(name))
    .map((name) => readFileSync(new URL(name, dir), "utf8"))
    .join("\n");
  const server = ["voice/src/loopback.rs", "studio-server/src/loop_control.rs", "studio-server/src/studio_runtime.rs", "studio-server/src/turn_access.rs", "gateway/src/acp_write_tools.rs", "gateway/src/acp_writes.rs", "gateway/src/live_adapters.rs", "gateway/src/claude_writes.rs", "gateway/src/activity_timeline.rs"]
    .map((path) => readFileSync(new URL(`../../../crates/${path}`, import.meta.url), "utf8"))
    .join("\n");
  const unused = Object.keys(EN).filter(
    (zh) => !source.includes(JSON.stringify(zh).slice(1, -1)) && !server.includes(zh) && !server.includes(`"${zh.replace(/。$/, "")}"`)
  );
  assert.deepEqual(unused, []);
});
