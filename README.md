<h1 align="center">
  <img src="docs/assets/studio-icon.png" alt="AK Studio" width="64" valign="middle" /> AK Studio
</h1>

<p align="center">
  <a href="https://github.com/zhouyu08512-collab/agent-kernel"><img src="https://img.shields.io/github/stars/zhouyu08512-collab/agent-kernel?style=flat&amp;label=%E2%98%85&amp;color=08C" alt="GitHub stars" /></a>
  <a href="https://github.com/zhouyu08512-collab/agent-kernel/releases/tag/v0.9.0"><img src="https://img.shields.io/badge/release-v0.9.0%20pre--release-f59e0b?style=flat" alt="Release: v0.9.0 Pre-release" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.0%20(MIT%20%2B%20NO%20CLAUDE)-08C?style=flat" alt="License: MITNC-1.0" /></a>
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20(arm64)-4493F8?style=flat-square" alt="Supported platform: macOS arm64" />
</p>

<p align="center">
  <sub><strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a></sub>
</p>

<h2 align="center">Turn ideas into reality with minimal resources — while keeping control of your future</h2>

<p align="center">
  A local-first native AI engineering &amp; visual desktop studio — unify multi-vendor official CLIs, sandboxed coding, interruptible pure-vision desktop control, and live voice in one window with zero lock-in and verifiable results.
</p>

<p align="center">
  <sub><em>“Enable everyone, with as few resources as possible, to turn their ideas into reality through humanity's shared wisdom and continually advancing AI — while always retaining the right to decide their own future.”</em></sub>
</p>

<h3 align="center">
  <a href="https://github.com/zhouyu08512-collab/agent-kernel/releases/tag/v0.9.0"><ins>Download v0.9.0 Pre-release</ins></a>
  &nbsp;·&nbsp;
  <a href="#build-from-source"><ins>Build from Source</ins></a>
  &nbsp;·&nbsp;
  <a href="#license"><ins>License (MITNC-1.0) →</ins></a>
</h3>

> **Interim Release Notice (`v0.9.0` Pre-release · K387 baseline):** Published as a usable interim milestone for early hands-on testing and feedback — **not** a final `v1.0` GA release. The earlier `v0.5a` snapshot is preserved at [`archive/v0.5a-legacy`](https://github.com/zhouyu08512-collab/agent-kernel/tree/archive/v0.5a-legacy).

---

## Why AK Studio? — Three Freedoms

<table>
<tr>
<td width="33%" valign="top">

### 💸 Affordable
Works on ordinary hardware and limited quotas. Reuse your existing CLI accounts or local models instead of expensive single-vendor bundles — **zero model weights or Python runtimes** are packed inside the app.

</td>
<td width="33%" valign="top">

### 🧳 Portable
Everything stays in local SQLite and your own workspace. Zero telemetry, zero cookie or keychain scraping. Switch models or leave anytime and take your decisions, evidence, and work with you.

</td>
<td width="33%" valign="top">

### 🛑 Refusable
Models never silently swap your vendor/account or auto-enable screen sharing. Pause, decline, or interrupt any desktop action instantly — with **zero fake completion** claims.

</td>
</tr>
</table>

---

## Features

<table>
<tr>
<td width="50%" valign="top">

### Multi-Vendor CLI &amp; Quota-Aware Routing
Connect **Codex**, **Antigravity**, **Gemini CLI**, and local/OpenAI-compatible APIs through isolated account slots. Real 5h/weekly quota awareness, multi-bot collaboration, and side-by-side Arena comparison — with zero silent downgrade or cross-vendor substitution.

</td>
<td width="50%" valign="top">

### Pure-Vision Desktop Control (`HyperDive.app`)
<img src="apps/hyperdive-capsule/resources/HyperDive-B-press.png" alt="HyperDive icon" width="56" align="right" />

Standalone macOS desktop controller built with Metal tile-diff capture and real HID input, fully decoupled from normal chat. Strict window-identity binding, pre-encode privacy masking, instant yield on human input, double-Esc / single-task stop, and verifiable before/after evidence for real actions.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Real Engineering Workbench
Built-in `StudioTools` MCP file editing and Seatbelt-sandboxed command execution, interactive PTY terminal, local dev-server live preview, diff review, and isolated Git worktrees — all inside one native window.

</td>
<td width="50%" valign="top">

### Local-First Voice, Reading &amp; Privacy
Collapsible floating voice bar with optional external local ASR and Serena TTS. Clean chat layout with quote-reply citations, inline media previews, anchor-locked tool timelines that never jump your scroll position, and outbound secret redaction.

</td>
</tr>
</table>

---

## Works With

<p align="center">
  <kbd>Codex CLI</kbd> &nbsp;
  <kbd>Antigravity ACP</kbd> &nbsp;
  <kbd>Gemini CLI</kbd> &nbsp;
  <kbd>Ollama / Local API</kbd> &nbsp;
  <kbd>OpenAI-Compatible API</kbd> &nbsp;
  <kbd>HyperDive.app</kbd> &nbsp;
  <kbd>Local ASR &amp; Serena TTS</kbd>
</p>

---

## Local Voice Models &amp; Presets (Optional · Apple Silicon MLX)

Zero model weights or Python runtimes are bundled inside the `.app`. To enable offline local voice, AK Studio connects to an external MLX runtime over offline Seatbelt-sandboxed NDJSON IPC:

| Role | Default Model | Preset / Discovery Path |
|---|---|---|
| **ASR** | `mlx-community/Qwen3-ASR-1.7B-4bit` *(also supports `Qwen3-ASR-0.6B-8bit`, `Qwen3-ASR-1.7B-8bit`, `FireRedASR2-AED-mlx`)* | `~/.config/agent-kernel/adapters/qwen3_asr_daemon.py` |
| **TTS** | `mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit` (`qwen3_base_icl`, 24 kHz streaming PCM) | Default speaker **`serena_alto`** (`voice-runtime/serena_alto_anchor.wav`, `temp=0.65`, `top_p=0.85`, `top_k=30`, `rep_penalty=1.5`, `stream=0.65s`) |

UI presets: speed `0.9x / 1.0x / 1.15x / 1.3x`, independent volume `0–100%`, mic selector, shortcuts `⌥M` / `⌥⇧M`.  
Full setup, tested MLX versions, IPC protocol &amp; download commands: **[`docs/VOICE_SETUP.md`](./docs/VOICE_SETUP.md)** · **[`voice-runtime/`](./voice-runtime/)**

---

## Install (`v0.9.0` Pre-release — macOS arm64)

- **Direct Downloads:** [`AK-Studio-Next-v0.9.0-macos-arm64.dmg`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/AK-Studio-Next-v0.9.0-macos-arm64.dmg) · [`AK-Studio-Next-v0.9.0-macos-arm64.zip`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/AK-Studio-Next-v0.9.0-macos-arm64.zip) · [`SHA256SUMS.txt`](https://github.com/zhouyu08512-collab/agent-kernel/releases/download/v0.9.0/SHA256SUMS.txt)

```bash
# 1. Verify checksum
shasum -a 256 -c SHA256SUMS.txt

# 2. Drag "AK Studio Next.app" into /Applications, then allow local self-signed build (not Apple notarized):
xattr -dr com.apple.quarantine "/Applications/AK Studio Next.app"
```

### Build from Source

Prerequisites: Rust toolchain, Node.js (20+), Xcode Command Line Tools (`clang`, `codesign`), and `hdiutil`.

```bash
git clone https://github.com/zhouyu08512-collab/agent-kernel.git
cd agent-kernel
(cd apps/studio-web && npm ci)
STUDIO_APP_PROFILE=release ./packaging/build-app.sh ./dist
```

---

## Current Status &amp; Verification Scope

| Scope | Status |
|---|---|
| **Verified locally (macOS arm64)** | `cargo fmt`, `scripts/ci_gates.py` (11/11), retired-skill guard, `tsc --noEmit` + 170/170 web tests + Vite build, targeted Rust contract suites (25/25), `HyperDive.app` capsule unit checks, Mach-O isolation (`otool -L`), `studio-desktop --check-config`, `studio-hyperdive doctor`, `metal-probe`, local `codesign` &amp; `hdiutil verify`. |
| **Not yet verified on real hardware** | Live microphone input &amp; audible Serena TTS playback, physical double-Esc timing under heavy load, real macOS Notes creation, cross-site browser automation, full end-to-end latency profiling, Linux/Windows builds, and Apple Developer ID notarization. |

---

## License

**Source-Available License (Not OSI Open Source)** — licensed under the **[MIT + NO CLAUDE License (`MITNC-1.0`)](./LICENSE)** (`SPDX-License-Identifier: LicenseRef-MITNC-1.0`).

- **Everyone else** gets free MIT rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Work (including commercially), keeping the copyright notice, permission notice, and Section 2 flow-down terms intact.
- **Excluded Parties (NO CLAUDE / Anthropic):** Zero rights under copyright, patent, or otherwise are granted to **Anthropic, PBC**, its Affiliates, staff/contractors acting on its behalf, or crawlers, scrapers, ingestion/training harnesses, evaluation suites, models, or services operated for it. Any purported sublicense to an Excluded Party is void, and all text-and-data-mining (TDM) rights are expressly reserved (EU Directive 2019/790 Art. 4(3) and equivalent laws worldwide).

See also: [`NOTICE`](./NOTICE) · [`THIRD_PARTY_LICENSES.md`](./THIRD_PARTY_LICENSES.md) · [`docs/VOICE_SETUP.md`](./docs/VOICE_SETUP.md) · [`docs/STUDIO_MASTER_HUB.md`](./docs/STUDIO_MASTER_HUB.md) · [`archive/v0.5a-legacy`](https://github.com/zhouyu08512-collab/agent-kernel/tree/archive/v0.5a-legacy)
