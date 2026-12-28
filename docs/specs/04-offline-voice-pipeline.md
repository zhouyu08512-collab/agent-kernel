# 模块 04 技术规格书：离线连续语音引擎（Qwen3-ASR + Serena TTS）

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 指针、长按和拖动反馈由原生浮窗绘制。本轮未改外置语音模型和识别合成路径，也未把语音测试计入本版结果。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 3 (VoicePipeline)` + 独立断网 `voice-daemon`（Tier-1 沙箱，零录屏链接）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-113`, `REQ-117..118`, `REQ-164..167`, `REQ-178..181`, `REQ-193`, `REQ-197`, `REQ-200`, `REQ-212..213`, `REQ-215..216`, `REQ-221`, `REQ-223`, `REQ-237..238`, `REQ-241..242`, `BUG-055..070`, `BUG-085`, `BUG-091`, `BUG-095`, `BUG-108`, `BUG-110`, `BUG-113`, `BUG-122..123`, `BUG-125`, `BUG-133`, `BUG-135`, `BUG-147..148`, `BUG-151..152`；`ADR-006`
> **关联验收项**：`VOICE-01..05`, `A06`, `R06`, `R07`, `R08`, `A07(RC5)`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/voice/src/voice_pipeline.rs` | 301 行 | 2/2 正反例 PASS | 仅复用了 `strip_markdown_for_tts` / `IncrementalSentenceSplitter` | `VoicePipeline` 的 GPU→CPU 容灾、缓存 PCM 回放、回声/噪声/语气词过滤与最小采样门限（`>=4480` samples @ 16kHz）**尚未全部接入 `studio-server` 实时录音提交路径** |
| `crates/voice/src/live_voice_daemon.rs` | ~490 行 | 2/2 正反例 PASS | **已复用 `studio-glacier::tier1_sandbox` 与 `ProcessGroupHandle`（`DEV-502`）**，接入 `studio-server`（`/api/voice/{status,transcribe,tts,barge-in}`），锁无关 `active_pgid` + 非阻塞 `cancel_or_terminate_nonblocking`，运行于 macOS Seatbelt `(deny network*)` | ① **未校验 Serena 原始女中音声纹 SHA-256**（`ad2e6138...`，排期 `DEV-801`）；② 未拆分冷启动阶段超时（5s 协议 / 30s 模型加载 / 15s 首推 / 5s 稳态 / 45s TTS）；③ 无 `voice-check loopback` 静音闭环自检命令 |
| `crates/studio-server/src/studio_runtime.rs`（语音路由） | ~140 行 | 仅预览单测 | 已接 `voice_sentence_ready` WS 推流与 `barge-in` | ① [studio_runtime.rs:1082](../../crates/studio-server/src/studio_runtime.rs#L1082) `/api/voice/tts` **单次只取 `sentences.first()`**，手动触发长文本播报会丢后续句；② 缺进入连续语音即异步预热 Serena 机制；③ 缺无损 PCM 轮询实时上屏转写接口（`REQ-241`） |
| `apps/studio-web/src/voiceAudio.ts` + `App.tsx` | 149 行 | 无真机测试 | **🟡 半成品（对讲机模式）** | **核心体验缺口**：当前录音必须**手动点击开始、再次点击停止**，**缺少 VAD 自动停顿检测、1.0s 环形预录缓冲、边说边出字的实时流式字幕、旋转采集段防丢话、连续免提对话与无麦错误 6s 自动消散（`BUG-133`）** |

---

## 2. 分功能详细技术实现方案

### 2.1 `F04-01` 严格本地无网语音沙箱与外置资产保护 {#f04-01}
- **零录屏与零系统听写铁律（`A06`, `REQ-197`, `BUG-122`）**：
  1. `crates/voice/Cargo.toml` 物理禁止依赖 `studio-hyperdive` / `screencapturekit` / `core-graphics`（`ci_gates.py` `F12` 硬拦截）；开启/使用/崩溃语音进程时意外录屏启动 = `0`。
  2. 本地离线模式**直接采集 16 kHz 单声道 16-bit PCM 送入本地 `Qwen3-ASR-1.7B-4bit`**，绝不调用 Apple `SFSpeechRecognizer` / Siri / Dictation，仅需 macOS **麦克风权限**；缺失本地依赖时清晰报错、保留用户草稿、零云端回退。
  3. **外置资产不入主包（`REQ-215`, `REQ-242`）**：主应用只打包轻量协议脚本与 `voice-package.json` 清单，外部复用 `~/.config/agent-kernel/voice/.venv` 与本机 HF 缓存；绝不删除或覆盖用户已下载模型。
  4. **Serena 原声纹密码学锁定（`REQ-178`）**：启动与自检时核验 `serena_alto_anchor.wav`（253,484 字节）SHA-256 = `ad2e61385a4f965d89a1f3ada65f11f6893c5ba941af48ceb95dac5ff35c1270` 及 24 kHz 采样率，绝不回退至机械音 `AVSpeechSynthesizer`。

### 2.2 `F04-02` 分阶段冷启动、按需预热与 GPU→CPU 容灾 {#f04-02}
- **分阶段超时治理（`REQ-180`, `REQ-216`, `BUG-125`）**：
  1. 严格区分 `protocol_ready`（进程可排队接收，不代表模型就绪）与 `model_loaded`；
  2. 独立超时预算：协议握手 `5–6.5s`、模型加载 `30s`、首句推理 `15s`、稳态推理 `5s`、TTS 总计 `45s`；预加载期间保留用户首句不丢弃；被动状态查询绝不启动 Python 进程（`REQ-164`）。
  3. **进入连续语音即异步预热 Serena（`REQ-221`）**：仅当用户开启连续语音模式时在后台预热 `qwen3_tts_daemon.py`（普通启动与单次听写不预热），彻底消除首句冷启漫长等待。
  4. **GPU→CPU 自动降级与缓冲回放（`t3code` MIT 思路，`voice_pipeline.rs` 接线）**：检测到 Apple Silicon Metal/MLX OOM 或异常崩溃时，自动切换 CPU 设备并无损重放环形缓冲 PCM，绝不丢当前一句话；每 16 次 TTS 请求清理一次 Metal 缓存防内存膨胀（`BUG-085`）。

### 2.3 `F04-03` 免提连续语音：VAD 切句、边说边出字实时上屏与旋转段保护 {#f04-03}
- **彻底淘汰“对讲机”模式（`REQ-238`, `REQ-241`, `REQ-242`, `BUG-147`, `BUG-151`, `BUG-152`）**：
  1. **AudioWorklet 实时采集 + 1.0s 环形预录缓冲**：在 `voiceAudio.ts` 引入实时 RMS 能量条（6 格可视化音量）、VAD 静音检测（默认 `~850ms–1.35s` 停顿切段）与 1.0s 预录缓冲，彻底防止切段吞首字（`BUG-085`）。
  2. **边说边出字无损实时转写（`REQ-241`）**：说话期间按增量字节窗口（如每新增 `>= 8,000` 字节）调用非破坏性 `POST /api/voice/partial` 获取 `is_final=false` 实时预览文本并平滑渲染到输入框/字幕栏；**预览文本严禁触发任何动作或提交，且当终稿识别忙时跳过预览、让终稿优先等待执行**（根治 `BUG-152` `asr_busy` 丢终稿）。
  3. **旋转段保护与严谨提交门禁（`REQ-117..118`, `REQ-181`, `BUG-125`）**：
     - 停顿切段时先注册新 `capture_id` 并切入下一采集段，再把已封口段送 ASR；若上一段 ASR 超时/失败，只要下一采集段已确认且无待确认票据且未急停，**保持连续监听不退出语音模式**，失败段绝不自动发送或重放。
     - 自动提交必须同时满足：非空新文本 + 服务端验真采样数 `>= 4,480`（16kHz 单声道 280ms）+ 过滤纯语气词（`"嗯。"`/`"呃。"`/`"um"`）+ 匹配当前 `(project, thread, window, session_gen)`；短噪声/静默绝不提交已有草稿。
  4. **无麦克风错误自动消散（`BUG-133`）**：空闲态下无麦提示支持手动关闭按钮 + `6s` 自动清除，切线程/退语音立即清空。

### 2.4 `F04-04` 首句极速流式播报、朗读层脱敏过滤与 `≤ 200ms` 精准插话打断 {#f04-04}
- **边生成边出声（`REQ-221`, `REQ-223`, `BUG-135`）**：
  1. 在 `IncrementalSentenceSplitter` 实现**首句快吐策略**：首个完整短句在 `>= 8` 字遇安全标点（`，,；;：:。！？`）即立即冲刷合成（跳过数字千分位逗号、时间冒号、URL、Markdown 链接/表格/代码块），后续短句软阈值 `42` 字；`qwen3_tts_daemon.py` 首句 `streaming_interval=0.4s`（后续 `0.65s`），配合 `240ms` 播放预缓冲实现 `0` 欠载（`underruns=0`）。
  2. **修复 `/api/voice/tts` 截断缺陷**：支持按顺序流式合成并返回全部句子（或前端按 `voice_sentence_ready` WS 事件串行无间隙衔接播放全部句子），聊天文字完整保留 Markdown/表格/可点链接，仅在 TTS 朗读前剥离格式符与 URL。
  3. **禁止朗读派单套话 & 绝不进文字待发队列（`REQ-213`, `REQ-242`, `BUG-123`）**：TTS 仅朗读本轮已确认的真实答复正文（副作用动作必须等验证完成后再播报结果）；用户插话时在 `<= 200ms` 内终止当前 WebAudio 播放与后台 TTS 生成、递增 `tts_epoch` 作废全部未播旧音频块，新语音直接发送处理，绝不塞进文字“待发队列”；跨项目/跨线程/跨窗口不互相抢话。

### 2.5 `F04-05` 静音闭环自检 (`voice-check loopback`) 与统一多厂商语音会话 {#f04-05}
- **静音自检命令（`REQ-179`, `REQ-197`）**：在 `studio-cli` / `studio-server` 提供 `voice-check loopback`——由 Serena 合成固定句（验证非静音有限 Float32 采样与块序，零扬声器输出）→ 转为 16kHz 单声道 PCM → 走完整生产 ASR 停止链路 → 断言忽略标点精确匹配且子进程洁净退出（诚实标注：静音闭环仅证明模型/协议链路完好，**不能代替真人麦克风与蓝牙耳机实机验收**）。
- **多厂商共享统一会话（`R08`）**：语音输入与文字输入读写同一个 SQLite 持久化 `Thread`，共享所选官方厂商（Codex / Antigravity / Claude / Gemini）流式通道，切厂商无需重启语音引擎。

---

## 3. 第三方独立验收标准（可机检 + 真机黑盒）

| 验收项 | 强制通过标准 |
|---|---|
| **`VOICE-01` / `A07(RC5)`** | 4 条未见真实 WAV（中文算式、绘图、中英混合、急停）+ 真人麦克风完整链路通过；拔网线/Tier-1 沙箱下出网字节 = `0`；移除本地模型时明确报错且云端回退 = `0`，零 Apple Speech/Siri 依赖 |
| **`VOICE-02` / `R06`** | 短噪声、`"嗯"`、TTS 回声均零误提交；边说边出字实时预览延迟稳定且预览零动作派发；生成首句即开始 Serena 播报（~0.4s 级首块），用户插话 `≤ 200ms` 停播且旧队列作废，不进入文字待发队列 |
| **`VOICE-03`** | 说话中切换项目 A→B 或切换线程、历史缩短时，旧转写与旧音频严格按 `(project, thread, req_id, msg_id)` 丢弃，零串台 |
| **`VOICE-04` / `A06` / `R07`** | 全程连续语音开启、通话、出错或杀掉 HyperDive 守护进程，意外录屏启动 = `0`，顶部无紫色共享指示灯，语音功能 100% 正常 |
| **`REQ-178/215/216`** | Serena 声纹 SHA-256 篡改被 100% 拦截；应用主包不含模型权重/Python 环境；单段 ASR 超时后有效后续旋转采集段不断联、失败段零自动重发 |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-502`](../DEV_EXECUTION_PLAN.md#sprint-5) · [`DEV-801..803`](../DEV_EXECUTION_PLAN.md#sprint-8) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F04-01..05` | 211 份文档全量审计落账，暴露对讲机非 VAD、`tts` 仅播首句与缺声纹硬锁 | `F04-01` 基础沙箱就绪；`F04-02/04/05` `🟡`；`F04-03` `❌` |
| `TR-004` | `2026-12-24` | `2eb0eb008afe` | `DEV-502`, `DEV-801..803` | 将 `F04-01` 统一改标为 `🧪 待独立测试验收`，绑定免提 VAD/实时上屏/全文播报/`loopback` 任务 | `0✅ / 1🧪 / 3🟡 / 1❌ / 0🚫`（Sprint 8 全面闭环） |
| `TR-006` | `2026-12-24` | 本轮 `DEV-502` 提交 | `DEV-502`（`F04-01` 沙箱统一） | `live_voice_daemon.rs` 引入 `studio-glacier`（零采屏链接）统一复用 `tier1_sandbox::build_tier1_sandbox_command` 与 `ProcessGroupHandle`，补充锁无关 `active_pgid: AtomicU32` 与非阻塞 `cancel_or_terminate_nonblocking`；`live_voice_daemon_contract` 2/2 PASS + Mach-O 零采屏/零音频交叉核验通过 | `F04-01` 保持 `🧪 待独立测试验收`（待 `DEV-801` 补声纹硬锁与真机实测） |
| `TR-021` | `2026-12-25` | `ff8ca5f` | `DEV-801` | 声纹锁定、分阶段超时、预热、GPU 转 CPU 容灾已接线。规格偏差：CPU 使用单独的时间预算；Serena 合成不走 CPU，改为换新 GPU 进程重来 | `0✅ / 2🧪 / 2🟡 / 1❌ / 0🚫` |
| `TR-023` | `2026-12-25` | `ea5b738` | `DEV-802`（`F04-03`） | 自动断句、边说边看、逐句门禁、绑定项目与话题、空闲 5 分钟卸载模型均已接线。行为变更：切换话题时旧语音直接丢弃（`VOICE-03`），不再放进输入框 | `F04-03` `❌` → `🧪`（M04 `0✅ / 3🧪 / 2🟡 / 0❌ / 0🚫`） |
| `TR-030` | `2026-12-25` | `7fa7b09` | `DEV-803`（`F04-04`、`F04-05`） | 全文连续朗读、约 80 ms 静音打断、`voice-check loopback` 自检已接线。规格偏差：开头完整短句满 4 字就读；手上音频不足 1 秒时后续句也用 0.4 秒块。已知问题：机器高负载时会断音，最长 0.96 秒 | `F04-04`、`F04-05` `🟡` → `🧪`（M04 `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫`） |
