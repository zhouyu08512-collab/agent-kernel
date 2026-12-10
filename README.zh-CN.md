[English](./README.md) | **简体中文**

# `agent-kernel` — 零上限关键路径多 Agent 微内核 (v0.5c)

> 完整技术架构分析、设计渊源、三端权限分工、双层 `.md` 规范与演进路线图请见：[ARCHITECTURE.md](./ARCHITECTURE.md)。
>
> 持续需求台账与历史 Bug/改进防复发记录请见：[docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md) 与 [docs/BUGLOG.md](./docs/BUGLOG.md)。

## 开源与商业授权协议（License）

- **个人 / 学术 / 非商业使用完全免费**：本项目源码基于 **[PolyForm Noncommercial License 1.0.0](./LICENSE)** 开放（个人学习、科研、教学与非商业开源项目可免费拉取、修改和自托管使用）。
- **商业项目需提前获取授权**：任何盈利性公司/团队内部研发、外包交付、商业产品或收费 SaaS/托管服务，在使用前必须先获得版权方的书面商业授权，详见 [COMMERCIAL_LICENSE.md](./COMMERCIAL_LICENSE.md)。

---

`agent-kernel` 是一个用 Rust 编写的极薄 Agent 运行时微内核：把**无上限并行探索与多平台算力**完全还给外部 Agent 与模型，把**租约 Fencing、需求/基线级联失效、组合树独立验收与防作弊门禁、Git CAS 合入、物理隔离幂等外部事务、多账号额度路由与防雪崩熔断、以及云端大脑/本地机械手桥接**锁死在强类型内核与事务存储里。

## 核心能力总览（v0.1 → v0.5c）

1. **零上限并发 DAG 调度与真实多会话联动（`src/scheduler.rs`, `src/swarm_runner.rs`, `src/fact_bus.rs`）**
   - `agent-kernel run-swarm` 将 `SwarmScheduler::run_dag` 直接接到真实多平台 CLI 槽位上：依赖就绪子任务不设并发上限，同时拉起多个 Antigravity / Codex / Gemini 会话并行执行，并通过 `FactBus` 实时抢占剪枝。
   - 外置 JSONL Adapter 协议（`adapters/`）与独立会话进程组（`setsid` + `killpg` + `ESRCH` 校验 + 可配 `>=180s` Watchdog），严格剥离生产密钥与跨账号凭证（`env_clear()`）。

2. **开箱即用的便携初始化（`src/setup.rs`）**
   - `agent-kernel setup` 自动探测本机 `codex`、`agy`、`gemini` 与 `GEMINI_API_KEY`，并将默认适配器、角色策略、`SKILL.md` 与 `providers.toml` 释放到 `~/.config/agent-kernel/`（或 Windows `%APPDATA%\agent-kernel` / `$AGENT_KERNEL_HOME`），无需依赖源码目录即可对**任意现有项目或新项目**执行。

3. **原子业务协议、组合树验收与防作弊门禁（`src/domain.rs`, `src/git_workspace.rs`, `src/verifier.rs`）**
   - `lease_epoch` Fencing、`spec_rev` / `base_sha` 级联失效、多切片候选合入统一组合树后运行 `anti-gaming-diff-gate`（拦截越界修改、修改旧测试和新增跳过标签）、真实测试命令以及异构 `SemanticReview`，最后产出交付分支 `ak/<task_id>` 或执行 `fast_forward_cas`。

4. **多平台额度路由与三端权限分工（`src/quota.rs`, `src/router.rs`, `src/cloud_bridge.rs`）**
   - `QuotaLedger`（SQLite WAL `BEGIN IMMEDIATE` / PG `FOR UPDATE` + 心跳续租 + 低水位 P0 预留）、`CapabilityRouter`（`HardFilter` + `CacheAffinity` + `SameVendorPenalty`）、`max_handoffs` 熔断、`<=20s` 短限流原地等待、清理 `index.lock` 后写入独立 `refs/agent-kernel/wip/...` 的安全 `DirtyWip`。

5. **双层 `.md` 规范与数据库真值（`src/scaffold.rs`, `policies/`）**
   - `agent-kernel init-project` 在目标项目生成 4 份极简静态文件（`AGENTS.md`、`docs/repository-map.md`、`contracts/`、`.agent-kernel/roles/`）；运行态全部进数据库，`HANDOFF.md` 与 `AUDIT_REPORT.md` 自动从数据库真值导出。

6. **Apple HIG / Magpie 风格 + Google A2UI v1.0 双语控制台、通用 Skill 与托盘 HUD（`v0.5c`）**
   - **固定双端口异源隔离 + Google A2UI v1.0**：`agent-kernel ui` 默认监听 `http://127.0.0.1:17420/`（自适应深浅色 Apple macOS HIG / Magpie 风格分段控制面板、PWA `manifest.json`、一键 `中文 / EN` 实时切换、`Agent` / `会话` / `用量` / `产物` / `进化` 五大标签与原生 `GET /api/a2ui/surface` 声明式界面流）与 `http://127.0.0.1:17421/`（严格 CSP 只读产物预览）。
   - **证据驱动演化提案（`evolve-propose`）**：基于本地 `<20KB` 脱敏飞行黑匣子聚类输出 `EVOLUTION_PLAN.md` 与 `evolution-proposals.json`，并在控制面板「进化」页实时展示（可选 `--apply-swarm` 派发隔离修复分支，保留人类最终签收门禁）。
   - **通用 Agent Skill 与三平台托盘伴侣 `agent-kernel-hud`**：`agent-kernel setup` 自动释放双语 [SKILL.md](./skills/agent-kernel/SKILL.md)；`apps/hud/` 支持 macOS 菜单栏 / Windows 系统托盘 / Linux AppIndicator，`760×620` 悬浮控制窗与系统级中英文通知。

---

## 快速安装与上手（macOS / Linux / Windows，从 GitHub 拉取后 3 步使用）

```bash
# 1. 拉取源码并安装微内核 CLI（无 GUI 依赖，无头服务器可直接运行）
git clone https://github.com/zhouyu08512-collab/agent-kernel.git
cd agent-kernel
cargo install --path .

# 2. （可选，桌面端）安装跨平台系统托盘悬浮窗伴侣 `agent-kernel-hud`
# Linux 需先安装: libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libxdo-dev pkg-config
cargo install --path apps/hud

# 3. 一次性初始化本机多平台适配、通用 SKILL.md 与账号池配置
agent-kernel setup
# 可选：同时运行 `agent-kernel detect` 查看已检测 CLI；如需覆盖重生成加 `--force`
```

### 对现有项目或新项目开始工作

```bash
cd /path/to/your-project

# 若是全新项目，先 git init；若已有项目，确保工作区干净并忽略运行时产物：
cat <<'EOF' >> .gitignore
.agent-kernel/kernel.db*
.agent-kernel/worktrees/
.agent-kernel/logs/
.agent-kernel/reports/
EOF

# 为项目写入极简双层 .md 规范并提交基线
agent-kernel init-project --repo .
git add -A && git commit -m "chore: init agent-kernel"
```

---

## 两种真实工作模式：`run-live` 与 `run-swarm`

### 模式 1：单切片实现 + 异构审查闭环（`run-live`）

```bash
agent-kernel run-live \
  --repo /path/to/your-project \
  --goal "修复导出接口仅导出当前页的问题，使其按当前筛选全量导出" \
  --impl-slot codex-local \
  --review-slot antigravity-local \
  --test-cmd "pytest" \
  --scope src/export/
```

> 也可以把 `--impl-slot` 和 `--review-slot` 对调，让 Antigravity 主写、Codex 审查；省略 `--test-cmd` 时内核会自动识别 `Cargo.toml` / `package.json` / `go.mod` / `pyproject.toml`。

### 模式 2：一次下单，同时拉起多会话并行（`run-swarm`）

使用 `--slice` 指定多个并发切片（或使用 `--plan swarm.json` / `swarm.toml` 自定义任意依赖 DAG），`SwarmScheduler` 会自动按健康槽位和 `max_concurrency` 并行拉起多个 Antigravity + Codex 会话（同时并发执行只读调研/歧义检查），最后经 `Combiner` 合成并验收：

```bash
agent-kernel run-swarm \
  --repo /path/to/your-project \
  --goal "完成接口重构并补充新模块与文档" \
  --slice "api:实现 backend/api.py 新端点并保持兼容，只修改 backend/api.py" \
  --slice "client:创建 frontend/client.ts 对接新端点，只修改 frontend/client.ts" \
  --include-ambiguity \
  --test-cmd "npm test" \
  --scope backend/api.py --scope frontend/client.ts
```

也支持通过 `--plan plan.json` 指定完整子任务 DAG 与显式槽位绑定（格式示例）：

```json
{
  "subtasks": [
    { "id": "investigate", "kind": "investigate", "description": "梳理现有筛选参数", "needs_worktree": false },
    { "id": "fix-api", "kind": "implement", "description": "实现全量导出", "depends_on": ["investigate"], "needs_worktree": true, "slot": "codex-local" },
    { "id": "add-ui", "kind": "implement", "description": "更新导出按钮状态", "depends_on": ["investigate"], "needs_worktree": true, "slot": "antigravity-local" }
  ]
}
```

---

## 在 Antigravity / Codex 多会话客户端中如何配合

- **在 Antigravity 或 Codex 任意会话中直接驱动**：你可以把新开的 Antigravity/Codex 会话当成总控台，让它调用 `agent-kernel run-live` 或 `agent-kernel run-swarm`。
- **手动多开会话并行也不冲突**：如果你在 Antigravity 里同时开了多个会话处理不同需求，只要它们都通过 `agent-kernel` 调度落盘，内核会为每个子任务分配独立 Git Worktree，并共用目标仓库下的 `.agent-kernel/kernel.db` 做 WAL 事务额度预扣与并发门控。
- **过程与交付物全部可见**：
  - **客户端会话**：[adapters/codex_adapter.sh](./adapters/codex_adapter.sh) 默认不传 `--ephemeral`（仅当 `CODEX_EPHEMERAL=1` 时启用），每次派发给 `codex-local` 的会话都会留在 Codex 客户端的「最近」或对应项目列表；[adapters/agy_adapter.sh](./adapters/agy_adapter.sh) 同样会记录真实的 `agy conversation_id`。
  - **独立交付分支**：默认生成 `ak/<task_id>`（加 `--land-main` 且 Release Gate 全绿时才 CAS 合入主分支）；随时用 `git diff main..ak/<task_id>` 审阅全部合并后的改动。
  - **结构化留痕报告与飞行黑匣子**：每次执行（包括门禁打回时生成 `ak/<task_id>-wip`）都在 `<repo>/.agent-kernel/reports/` 生成 `HANDOFF.md` 与 `AUDIT_REPORT.md`，在 `<repo>/.agent-kernel/telemetry/flight-<task_id>.json` 记录脱敏诊断；运行 `agent-kernel bundle-report --repo <repo>` 可打包 `<20KB` 分享包。
  - **实时过程看板与异源安全预览**：执行期间可用 `agent-kernel watch --repo <repo>` 查看实时进度，或用 `agent-kernel ui --repo <repo>`（默认 `17420` 控制端 / `17421` 隔离预览端）或 `agent-kernel-hud` 托盘伴侣打开窄屏适配的中英双语 Mission Control，一键切换已注册项目、查看 5h/Weekly 额度并操作 Pause / Resume / Inject Note / Accept Current。
  - **真实 5h / Weekly 额度同步与无感升级**：`run-live` / `run-swarm` / `quota --sync` 自动通过 `agy usage` 与 Codex rollout `rate_limits` 同步真实水位与重置时间，老版本 `.agent-kernel/kernel.db` 在升级迁移前自动生成 `.bak-v04-*` 备份并热同步配置。
  - **开启第三平台 Gemini（可选）**：执行 `export GEMINI_API_KEY=...` 后重跑 `agent-kernel setup --force`，即可自动启用 `gemini-cloud`。

## 本地测试与常用辅助命令

```bash
# 查看所有本地工具探测状态 / 自检与自动修复
cargo run -- detect
agent-kernel doctor --repo /path/to/your-project --fix

# 同步并查看真实官方 5h 与 Weekly 剩余额度
agent-kernel quota --db sqlite:///path/to/your-project/.agent-kernel/kernel.db --sync

# 实时终端看板 & 双端口隔离控制/预览面板（支持中英双语）
agent-kernel watch --repo /path/to/your-project
agent-kernel ui --repo /path/to/your-project

# 打包 <20KB 脱敏飞行诊断包 / 聚类摩擦热点 / 自动生成演化提案
agent-kernel bundle-report --repo /path/to/your-project
agent-kernel evolve-analyze --dir /path/to/your-project/.agent-kernel/telemetry
agent-kernel evolve-propose --repo /path/to/your-project

# 使用参考锚点跑多会话并行 Swarm
agent-kernel run-swarm --repo /path/to/your-project --goal "..." --must-have "主流程真实可运行" --ref-image ./ref.png

# 运行内建 DAG + 故障注入 + 交接端到端 Demo 与全部回归测试
cargo run -- demo
cargo test -- --nocapture
```
