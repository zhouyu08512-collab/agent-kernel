<h1 align="center">
  <img src="docs/assets/studio-icon.png" alt="AK Studio" width="64" valign="middle" /> AK Studio
</h1>

<p align="center">
  <a href="https://github.com/zhouyu08512-collab/agent-kernel"><img src="https://img.shields.io/github/stars/zhouyu08512-collab/agent-kernel?style=flat&amp;label=%E2%98%85&amp;color=08C" alt="GitHub stars" /></a>
  <a href="https://github.com/zhouyu08512-collab/agent-kernel/releases/tag/v0.9.0"><img src="https://img.shields.io/badge/release-v0.9.0%20pre--release-f59e0b?style=flat" alt="Release: v0.9.0 Pre-release" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.0%20(MIT%20%2B%20NO%20CLAUDE)-08C?style=flat" alt="License: MITNC-1.0" /></a>
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20(arm64)-4493F8?style=flat-square" alt="支持平台：macOS arm64" />
</p>

<p align="center">
  <sub><a href="./README.md">English</a> · <strong>简体中文</strong></sub>
</p>

<h2 align="center">以尽可能少的资源把想法变成现实，并始终拥有决定自己未来的权利</h2>

<p align="center">
  本地优先的原生 AI 工程与桌面协作工作室：在一个可控窗口里统一调度多厂商官方 CLI、沙箱编程、随时可打断的纯视觉桌面操控与实时语音，绝不锁死厂商、绝不假报完成。
</p>

<p align="center">
  <sub><em>“让每个人都能以尽可能少的资源，借助人类共同积累的智慧和持续进步的 AI，把自己的想法变成现实，并始终拥有决定自己未来的权利。”</em></sub>
</p>

<h3 align="center">
  <a href="https://github.com/zhouyu08512-collab/agent-kernel/releases/tag/v0.9.0"><ins>下载 v0.9.0 中间版本</ins></a>
  &nbsp;·&nbsp;
  <a href="#从源码构建"><ins>从源码构建</ins></a>
  &nbsp;·&nbsp;
  <a href="#许可协议"><ins>许可协议 (MITNC-1.0) →</ins></a>
</h3>

> **版本声明（`v0.9.0` 临时可用中间版本 · K387 基线）：** 本次发布用于提供当前阶段可实际下载体验的中间版本并收集反馈，**不是**最终 `v1.0` 正式版。早期 `v0.5a` 快照完整保留在标签 [`archive/v0.5a-legacy`](https://github.com/zhouyu08512-collab/agent-kernel/tree/archive/v0.5a-legacy)。

---

## 为什么选择 AK Studio？—— 三种自由

<table>
<tr>
<td width="33%" valign="top">

### 💸 用得起
普通设备和有限额度也有可行路径。复用你现有的官方 CLI 账号或本机模型，不强制绑死昂贵订阅；**安装包内不捆绑 GB 级模型权重或 Python 运行环境**。

</td>
<td width="33%" valign="top">

### 🧳 换得走
数据与记忆全部留在本地 SQLite 和你的项目目录。零遥测、零抓取浏览器 Cookie 或钥匙串。随时更换模型或离开 AK，完整带走你的决策、证据与成果。

</td>
<td width="33%" valign="top">

### 🛑 拒绝得了
模型绝不静默偷换厂商/账号，也无权擅自开启屏幕共享。随时暂停、拒绝或打断桌面操作——**绝不假报完成**。

</td>
</tr>
</table>

---

## 核心功能

<table>
<tr>
<td width="50%" valign="top">

### 多厂商 CLI 与额度感知调度
统一接入 **Codex**、**Antigravity**、**Gemini CLI** 及本机 / OpenAI 兼容 API（账号槽位物理隔离）。实时感知 5h / 周额度，支持多 Bot 协作与 Arena 横向对比——失败明说，绝不静默降级或跨厂商偷换。

</td>
<td width="50%" valign="top">

### 独立纯视觉桌面控制（`HyperDive.app`）
<img src="apps/hyperdive-capsule/resources/HyperDive-B-press.png" alt="HyperDive 图标" width="56" align="right" />

基于 Metal 差异检测与真实键鼠输入驱动，与主聊天窗口彻底解耦。严格绑定目标窗口身份、截图编码前本地隐私遮挡、检测到人工键鼠即时让行、双 Esc / 单任务停止，且“打开应用 / 新建文件”必须有可验证的前后证据。

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 一体化真实工程工作台
内置 `StudioTools` MCP 文件编辑与 Seatbelt 沙箱命令执行、交互式 PTY 终端、本机开发服实时预览、Diff 审查与 Git 工作树隔离——无需在聊天窗、终端与脚本之间反复切换。

</td>
<td width="50%" valign="top">

### 轻量连续语音、阅读与隐私硬边界
提供可收起的连续语音浮条（可选外接本地 ASR / Serena TTS）。支持引用回复、内联富媒体预览、展开工具记录时锁定滚动锚点不乱跳，以及出站自动脱敏密钥。

</td>
</tr>
</table>

---

## 支持接入

<p align="center">
  <kbd>Codex CLI</kbd> &nbsp;
  <kbd>Antigravity ACP</kbd> &nbsp;
  <kbd>Gemini CLI</kbd> &nbsp;
  <kbd>Ollama / 本机 API</kbd> &nbsp;
  <kbd>OpenAI 兼容 API</kbd> &nbsp;
  <kbd>HyperDive.app</kbd> &nbsp;
  <kbd>外接本地 ASR &amp; Serena TTS</kbd>
</p>

---

## 本地语音模型、连接方式与预设（可选 · Apple Silicon MLX）

安装包内**不捆绑任何模型权重或 Python 运行环境**。启用离线本地语音时，AK Studio 通过 Tier-1 Seatbelt 断网沙箱与 NDJSON IPC 连接外置 MLX 守护进程：

| 用途 | 默认模型 | 预设 / 发现路径 |
|---|---|---|
| **语音识别（ASR）** | `mlx-community/Qwen3-ASR-1.7B-4bit`（*可选 `Qwen3-ASR-0.6B-8bit`、`Qwen3-ASR-1.7B-8bit`、`FireRedASR2-AED-mlx`*） | `~/.config/agent-kernel/adapters/qwen3_asr_daemon.py` |
| **语音合成（TTS）** | `mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit`（`qwen3_base_icl`，24 kHz 流式 PCM） | 默认音色 **`serena_alto`**（`voice-runtime/serena_alto_anchor.wav`，`temp=0.65`、`top_p=0.85`、`top_k=30`、`rep_penalty=1.5`、`stream=0.65s`） |

界面预设：倍速 `0.9x / 1.0x / 1.15x / 1.3x`、独立音量 `0–100%`、麦克风选择、快捷键 `⌥M` / `⌥⇧M`。  
完整安装步骤、已测 MLX 依赖版本、连接协议与模型下载命令：**[`docs/VOICE_SETUP.md`](./docs/VOICE_SETUP.md)** · **[`voice-runtime/`](./voice-runtime/)**

---

## 安装（`v0.9.0` 中间版本 · macOS arm64）

- **直接下载：** [`AK-Studio-Next-v0.9.0-macos-arm64.dmg`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/AK-Studio-Next-v0.9.0-macos-arm64.dmg) · [`AK-Studio-Next-v0.9.0-macos-arm64.zip`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/AK-Studio-Next-v0.9.0-macos-arm64.zip) · [`SHA256SUMS.txt`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/SHA256SUMS.txt)

```bash
# 1. 校验安装包完整性
shasum -a 256 -c SHA256SUMS.txt

# 2. 将 "AK Studio Next.app" 拖入 /Applications 后放行本地自签名包（尚未 Apple 公证）：
xattr -dr com.apple.quarantine "/Applications/AK Studio Next.app"
```

### 从源码构建

环境要求：Rust 工具链、Node.js（20+）、Xcode Command Line Tools（`clang`、`codesign`）与 `hdiutil`。

```bash
git clone https://github.com/zhouyu08512-collab/agent-kernel.git
cd agent-kernel
(cd apps/studio-web && npm ci)
STUDIO_APP_PROFILE=release ./packaging/build-app.sh ./dist
```

---

## 当前状态与验证边界

| 范围 | 状态 |
|---|---|
| **已完成本地验证（macOS arm64）** | `cargo fmt`、`scripts/ci_gates.py`（11/11）、退役技能检查、`tsc --noEmit` + 170/170 前端单测 + Vite 构建、定向 Rust 契约测试（25/25）、`HyperDive.app` 浮窗单测、Mach-O 动态库隔离（`otool -L`）、`studio-desktop --check-config`、`studio-hyperdive doctor`、`metal-probe`、本地签名与 `hdiutil verify`。 |
| **仍未在真实硬件完整验证** | 真实麦克风拾音与 Serena 语音外放听感、高负载下实体双 Esc 与按住键鼠自动释放、真实 macOS 备忘录新建笔记、跨站点真实浏览器任务、完整端到端时延、Linux / Windows 构建及 Apple Developer ID 公证。 |

---

## 许可协议

**源码可用协议（Source-Available，非 OSI 认证开源协议）** — 采用 **[MIT + NO CLAUDE License (`MITNC-1.0`)](./LICENSE)**（`SPDX-License-Identifier: LicenseRef-MITNC-1.0`）。

- **除被排除主体外享有完整 MIT 权限：** 任何个人、团队或企业均可免费使用、复制、修改、合并、发布、分发、再许可及销售本软件（含商业用途），须完整保留版权声明、许可声明与第 2 条排除条款（Flow-Down）。
- **明确排除 Anthropic / Claude 及关联方：** 不向 **Anthropic, PBC** 及其关联实体、代表其行事的高管/员工/承包商/代理，以及专为其服务的爬虫、抓取器、自动化摄取/训练/评测流水线、模型或服务授予任何版权、专利或其他权利；任何向被排除主体授予的再许可均无效，并依据 EU Directive 2019/790 第 4(3) 条及全球等效法律明确声明退出文本与数据挖掘（TDM）豁免。

相关文档：[`NOTICE`](./NOTICE) · [`THIRD_PARTY_LICENSES.md`](./THIRD_PARTY_LICENSES.md) · [`docs/VOICE_SETUP.md`](./docs/VOICE_SETUP.md) · [`docs/STUDIO_MASTER_HUB.md`](./docs/STUDIO_MASTER_HUB.md) · [`archive/v0.5a-legacy`](https://github.com/zhouyu08512-collab/agent-kernel/tree/archive/v0.5a-legacy)
