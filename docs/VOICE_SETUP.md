# Local Voice Setup, Models & Presets / 本地语音模型、连接方式与预设

[English](#english) | [简体中文](#简体中文)

> **Design rule:** Zero model weights and zero Python runtimes are bundled inside `AK Studio Next.app`. The app discovers an optional external MLX voice environment on Apple Silicon macOS and runs it offline inside a Tier-1 macOS Seatbelt sandbox.

---

## 简体中文

### 1. 使用的模型（HuggingFace · Apple Silicon MLX）

| 用途 | 默认模型 ID | 下载地址 | 备注 |
|---|---|---|---|
| **语音识别（ASR）默认** | `mlx-community/Qwen3-ASR-1.7B-4bit` | https://huggingface.co/mlx-community/Qwen3-ASR-1.7B-4bit | `qwen3_asr_daemon.py` 默认加载 |
| **ASR 可选替代** | `mlx-community/Qwen3-ASR-0.6B-8bit`<br>`mlx-community/Qwen3-ASR-1.7B-8bit`<br>`mlx-community/FireRedASR2-AED-mlx` | HuggingFace 搜索同名仓库 | 通过环境变量 `AGENT_KERNEL_LOCAL_ASR_MODEL` 或请求字段 `model` 切换 |
| **语音合成（TTS）默认** | `mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit` | https://huggingface.co/mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit | 引擎 `qwen3_base_icl`，输出 24 kHz float32 流式 PCM |

**已实测的 Python / MLX 依赖版本：**
`mlx 0.32.5` · `mlx-audio 0.6.12` · `huggingface-hub 2.8.0` · `numpy 2.5.5` · `soundfile 0.14.0` · `transformers 5.27.1`

### 2. 预设与参数（`Serena` 默认音色）

仓库 [`voice-runtime/`](../voice-runtime/) 已公开配套守护脚本与默认音色参考文件（不打包进 `.app`）：

- **默认音色预设 `serena_alto`：**
  - 文件：`voice-runtime/serena_alto_anchor.wav`（`253,484` 字节，`24,000 Hz` PCM WAV）
  - SHA-256：`ad2e61385a4f965d89a1f3ada65f11f6893c5ba941af48ceb95dac5ff35c1270`
  - 参考文本：`接下来几天大致是这样：12月18日小雨，2到4度。`
  - 安全校验：服务端与 `qwen3_tts_daemon.py` 均严格核对 `serena_alto_anchor.wav` 的文件类型（拒绝软链）、大小与 SHA-256。
- **TTS 生成默认参数：**
  - `temperature = 0.65`、`top_p = 0.85`、`top_k = 30`、`repetition_penalty = 1.5`
  - `streaming_interval = 0.65`（允许范围 `0.25–2.0`）
  - 确定性回合种子（`stable_seed_for_turn`，基于 `turn_id` 的 BLAKE2b 摘要；无 `turn_id` 时为 `2026`）
  - 首包 3 ms 余弦淡入防爆音，每完成 16 次推理自动调用 `mx.clear_cache()`，启动时限制 Metal 缓存 `512 MiB`
- **前端界面播放预设（`apps/studio-web/src/voicePreferences.ts`）：**
  - 倍速档位：`0.9x` / **`1.0x`（默认）** / `1.15x` / `1.3x`
  - 独立播报音量：`0%–100%`（默认 `100%`）
  - 麦克风设备选择（`localStorage` 持久化）
  - 语音浮条快捷键：`⌥M` 静音/恢复麦克风、`⌥⇧M` 静音/恢复播报
- **自定义音色参考 WAV 规则（`crates/voice/src/voice_anchor.rs`）：**
  - 必须为普通 PCM WAV 文件（非软链），体积 `≤ 20 MB`，采样率属于 `{16000, 22050, 24000, 44100, 48000}` Hz。

### 3. 连接方式、发现路径与通信协议

1. **自动发现路径（`crates/voice/src/live_voice_daemon.rs`）：**
   - Python 解释器：`~/.config/agent-kernel/voice/.venv/bin/python3`
   - ASR / TTS 守护脚本：`~/.config/agent-kernel/adapters/qwen3_asr_daemon.py`、`~/.config/agent-kernel/adapters/qwen3_tts_daemon.py`
   - 默认音色参考文件（按顺序查找）：环境变量 `AGENT_KERNEL_ANCHOR_WAV`（TTS 脚本优先）→ `~/.config/agent-kernel/adapters/serena_alto_anchor.wav` → `~/.config/agent-kernel/voice/anchors/serena_alto_anchor.wav`
   - 离线 HuggingFace 模型缓存搜索顺序：`$HF_HOME/hub` → `$HF_HOME` → `~/.config/agent-kernel/voice/hf/hub` → `~/.config/agent-kernel/voice/hf` → `~/.cache/huggingface/hub`
2. **离线沙箱与 IPC 协议：**
   - 通过 [`crates/voice/python/voice_worker_shim.py`](../crates/voice/python/voice_worker_shim.py) 在 **Tier-1 macOS Seatbelt 离线沙箱**内拉起（运行时断网，禁止链接屏幕采集框架）。
   - 使用 `stdin` / `stdout` 行分隔 **NDJSON** 协议通信（所有第三方库日志重定向到 `stderr`，避免污染帧结构）。
   - **ASR 命令：** `ping` / `preload` / `transcribe`（输入 `wav_path` 或 16 kHz `pcm_base64`）/ `quit`；返回含 `text`、`audio_sha256`、`model`、`elapsed_ms`、`peak_rss_mb`。
   - **TTS 命令：** `ping` / `synthesize`（输入 `id`、`text`、`language`、`turn_id`、采样参数）/ `cancel` / `cancel_all` / `shutdown`；按块流式吐出 `chunk`（`pcm_f32_b64`、`sample_rate`、`ttfb_ms`），结束返回 `done` / `cancelled` / `error`。

### 4. 三步本地安装（Apple Silicon macOS）

```bash
# 1. 创建独立 Python 虚拟环境并安装 MLX 语音依赖
mkdir -p ~/.config/agent-kernel/voice ~/.config/agent-kernel/adapters ~/.config/agent-kernel/voice/anchors
python3 -m venv ~/.config/agent-kernel/voice/.venv
~/.config/agent-kernel/voice/.venv/bin/pip install --upgrade pip
~/.config/agent-kernel/voice/.venv/bin/pip install \
  mlx==0.32.5 mlx-audio==0.6.12 huggingface-hub==2.8.0 \
  numpy==2.5.5 soundfile==0.14.0 transformers==5.27.1

# 2. 复制仓库公开的守护脚本与 Serena 参考音频
cp voice-runtime/qwen3_asr_daemon.py ~/.config/agent-kernel/adapters/
cp voice-runtime/qwen3_tts_daemon.py ~/.config/agent-kernel/adapters/
cp voice-runtime/serena_alto_anchor.wav ~/.config/agent-kernel/voice/anchors/
chmod +x ~/.config/agent-kernel/adapters/qwen3_asr_daemon.py ~/.config/agent-kernel/adapters/qwen3_tts_daemon.py

# 3. 预下载模型到本地离线缓存（运行时无需联网）
HF_HOME="$HOME/.config/agent-kernel/voice/hf" ~/.config/agent-kernel/voice/.venv/bin/python3 -c '
from huggingface_hub import snapshot_download
snapshot_download("mlx-community/Qwen3-ASR-1.7B-4bit")
snapshot_download("mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit")
'
```

> 说明：如本机无外置语音环境，AK Studio 仍可正常使用全部文字对话、多模型路由、沙箱编程与桌面控制功能。

---

## English

### 1. Models (HuggingFace · Apple Silicon MLX)

| Role | Default Model ID | Link | Notes |
|---|---|---|---|
| **ASR (default)** | `mlx-community/Qwen3-ASR-1.7B-4bit` | https://huggingface.co/mlx-community/Qwen3-ASR-1.7B-4bit | Loaded by `qwen3_asr_daemon.py` |
| **ASR (alternates)** | `mlx-community/Qwen3-ASR-0.6B-8bit`<br>`mlx-community/Qwen3-ASR-1.7B-8bit`<br>`mlx-community/FireRedASR2-AED-mlx` | HuggingFace Hub | Override via `AGENT_KERNEL_LOCAL_ASR_MODEL` or request `model` |
| **TTS (default)** | `mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit` | https://huggingface.co/mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit | Engine `qwen3_base_icl`, 24 kHz float32 streaming PCM |

**Tested Python / MLX stack:** `mlx 0.32.5` · `mlx-audio 0.6.12` · `huggingface-hub 2.8.0` · `numpy 2.5.5` · `soundfile 0.14.0` · `transformers 5.27.1`.

### 2. Presets (`Serena` Default Voice & UI Controls)

Published in [`voice-runtime/`](../voice-runtime/) (never bundled inside `.app`):

- **Default speaker `serena_alto`:** `voice-runtime/serena_alto_anchor.wav` (`253,484` bytes, `24,000 Hz` PCM WAV, SHA-256 `ad2e61385a4f965d89a1f3ada65f11f6893c5ba941af48ceb95dac5ff35c1270`), reference transcript: `"接下来几天大致是这样：12月18日小雨，2到4度。"`. Both the host and daemon verify file type (no symlinks), size, and SHA-256.
- **TTS defaults:** `temperature=0.65`, `top_p=0.85`, `top_k=30`, `repetition_penalty=1.5`, `streaming_interval=0.65` (clamped `0.25–2.0`), deterministic per-turn seed (`stable_seed_for_turn`), 3 ms cosine fade-in on chunk 0, 512 MiB Metal cache cap, automatic `mx.clear_cache()` every 16 inferences.
- **UI presets (`apps/studio-web/src/voicePreferences.ts`):** playback speed `0.9x / 1.0x (default) / 1.15x / 1.3x`, independent volume `0–100%`, persisted mic device selector, voice bar shortcuts `⌥M` (mute mic) / `⌥⇧M` (mute speaker).
- **Custom anchor WAV constraints (`crates/voice/src/voice_anchor.rs`):** regular PCM WAV (no symlink), ≤ 20 MB, sample rate in `{16000, 22050, 24000, 44100, 48000}` Hz.

### 3. Connection Architecture & IPC Protocol

- **Discovery paths (`crates/voice/src/live_voice_daemon.rs`):**
  - Python venv: `~/.config/agent-kernel/voice/.venv/bin/python3`
  - Daemon scripts: `~/.config/agent-kernel/adapters/qwen3_asr_daemon.py` & `qwen3_tts_daemon.py`
  - Anchor WAV lookup: `AGENT_KERNEL_ANCHOR_WAV` (TTS daemon) → `~/.config/agent-kernel/adapters/serena_alto_anchor.wav` → `~/.config/agent-kernel/voice/anchors/serena_alto_anchor.wav`
  - Offline HF cache lookup: `$HF_HOME/hub` → `$HF_HOME` → `~/.config/agent-kernel/voice/hf/hub` → `~/.config/agent-kernel/voice/hf` → `~/.cache/huggingface/hub`
- **Isolation & NDJSON IPC:** Launched via [`crates/voice/python/voice_worker_shim.py`](../crates/voice/python/voice_worker_shim.py) inside a Tier-1 macOS Seatbelt **offline** sandbox. Uses line-delimited NDJSON over `stdin`/`stdout` (all third-party output redirected to `stderr`).
  - ASR commands: `ping`, `preload`, `transcribe`, `quit`.
  - TTS commands: `ping`, `synthesize`, `cancel`, `cancel_all`, `shutdown` (streams `chunk` frames with `pcm_f32_b64`, then `done`/`cancelled`/`error`).

### 4. Quick Setup (Apple Silicon macOS)

See the 3-step copy-paste commands in the Chinese section above (identical on macOS arm64). Without this optional environment, all text chat, model routing, coding workbench, and desktop control features continue to work normally.
