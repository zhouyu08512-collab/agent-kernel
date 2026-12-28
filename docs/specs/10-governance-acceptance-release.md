# 模块 10 技术规格书：六职责独立验收体系、原子取证门禁与授权方案 A 受控发布

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 候选在用户本机按既有签名流程构建，校验主应用、胶囊和分发副本。需要单列本机签名、独立验收、Apple 公证、正式安装和发布状态。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 7 (Governance & Acceptance)` + 独立验收岛（`../studio-next-acceptance`、`crates/release`、`scripts/`、`packaging/`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`） · `studio-next-acceptance@56a5cbb67d5a`（`m0b-acceptance-v1`）
> **关联历史需求与缺陷**：`PLAN-003`, `REQ-010`, `REQ-019`, `REQ-090`, `REQ-096`, `REQ-097`（含 `agent-kernel` `PLAN-003` 与 `candidate` 第二阶段双口径）, `REQ-104..107`, `REQ-109`, `REQ-125..127`, `REQ-141..144`, `REQ-154..156`, `REQ-173..174`, `REQ-187..188`, `REQ-201..202`, `REQ-209..210`, `REQ-235`, `BUG-105`, `BUG-113`, `BUG-114`, `BUG-145`；`ADR-007`, `ADR-008`, `ADR-009`, `ADR-013`, `ADR-017`, `ADR-023`
> **关联验收项**：`GATE-01..06`, `SHIP-01..03`, `A08`, `A09`, `A11`, `A12`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有验证状态 | 当前真实状态 | 真实缺口 |
|---|---:|---|---|---|
| `../studio-next-acceptance/` (`run_all_checks.py`, `frozen_rules/`, `src/`) | 独立物理隔离仓 | **12/12 PASS**（含 184 证据异常 + 288 方案 A 组合 + 21 总纲故障注入） | ✅ 工具自测通过（待独立 `D` 复核） | 尚未执行独立异构会话 `D` 的二次代码审阅 |
| `scripts/{verify.sh,git_probe.py,ci_gates.py}` | ~780 行 | `git_probe` 4/4 + `ci_gates` 29/29 植入自测 + 103/103 契约测试全绿 | ✅ 仓内自动化门禁就绪 | `E1` 已由 `DEV-706` 补齐；仍需在 Sprint 5–9 中将前端与服务端实机端到端纳入必跑门禁 |
| `crates/release/src/{release_gate,bundle_verifier,controlled_installer,main}.rs` | 1,236 行 | 6/6 正反例契约 + 隔离 6 场景回滚演练 PASS | ✅ 确定性执行器与演练就绪 | 尚未在真实签名单一 `.app` 候选包上完成 `C/D/E` 真机验证 |
| `packaging/{sign-stable-local,build-candidate-bundle}.sh` | ~180 行 | `sh -n` 逐文件语法通过 | **🟡 待用户选定受信签名证书** | 本机 `security find-identity -v -p codesigning` 当前为 **`0 valid identities found`**，故真实跨版本 TCC 保活（`R02`）与签名信任（`SHIP-02`）尚为 **`UNVERIFIED`** |
| 三类独立判定状态 | 强制诚实锁定 | — | 验收工具 `PASS(自测)` · **候选产品 `UNVERIFIED`** · **发布授权 `CONDITIONS_NOT_MET`** | `/Applications/` 严守零触碰，直至补齐全部未完成产品功能 + 受信签名 + 独立异构 `C/D/E` 跑完 39 主项/46 检查点 |

---

## 2. 分功能详细技术实现方案

### 2.1 `F10-01` 六项工程治理职责与三档风险触发矩阵 (`PLAN-003` / `ADR-009`) {#f10-01}
- **物理写入边界隔离**：
  - **A（架构与规则）**：冻结用例、规格、保留样本摘要与门禁简报；无权改业务源码或签发通过；
  - **M（验收工具维护）**：仅在独立维护副本修复已批工具缺陷，本轮不得兼任 `B` 或 `D`；
  - **B（业务开发）**：仅改白名单业务路径，**物理无权修改 `../studio-next-acceptance/`、历史证据、发布执行器与签名脚本**；连续 2 轮无新证据即停机；绝不自签 `PASS`；
  - **C（独立黑盒测试）**：基于只读签名候选包按冻结规则独立取证，不读开发者结论，仅写新 run 证据目录；
  - **D（独立复核）**：基于原始证据独立重算全量判定（`FAIL > UNVERIFIED > PASS`），绝不信任摘要布尔位；
  - **E（发布核对）**：校验四联摘要、全文件 SHA-256、授权与回滚演练记录，仅签发一次性发布意图给独立受控发布执行器。
- **三档触发组合**：档位 1 常规开发（`B + 异构 C/D`）；档位 2 改门禁/规则（`A + M + D` + 反例自测）；档位 3 正式安装覆盖 `/Applications/`（全套 `A/M/B/C/D/E` + 方案 A 五项硬前提）。

### 2.2 `F10-02` 反作弊、反漏检原子取证测试器与 `E1–E8` 代码化门禁 (`ADR-017` / `ADR-023`) {#f10-02}
- **已锁死的 6 大历史工具漏洞（源自 `acceptance-probes-20261222.md` & `BUG-105/113/114`）**：
  1. **未知/空套件零执行放行（`BUG-113`）**：`git_probe.py` 强制 `tests_ran == 0 → ZERO-RUN`（非零退出），独立判定器逐项核对 `frozen == discovered == executed`；
  2. **同 ID 先败后胜覆盖（`BUG-105`）**：判定器保留首败记录，拒绝用重试覆盖失败；
  3. **Rust `ignored` 用例漏出分母（`BUG-105`）**：按全量已登记 `(crate, binary, full_name)` 计分母，忽略或缺失均判拒；
  4. **Python `bool` 混作 `int`（`BUG-105`）**：所有数值字段强制校验 `type(x) in (int, float)`，拒绝 `True <= 500`；
  5. **多参数 `sh -n adapters/*.sh` 漏检语法错**：强制逐文件循环 `sh -n "$f"`；
  6. **TOCTOU 测试中途脏树**：`git_probe.py` 以 `O_NOFOLLOW` 原字节计算 `wtreeBefore` 与 `wtreeAfter` SHA-256，不一致必判 `STALE`。
- **4 摘要 `Hermetic` 复用边界（修正旧 `verifier.rs:410`）**：确定性离线测试仅在 `(combined_tree_sha, env_lock_hash, oracle_hash, artifact_manifest_sha)` **四项全等**时可复用；真机桌面、语音、并发、权限、安装与回滚**每次必重新取证**。
- **`E1–E8` 自动化门禁（`ci_gates.py`）**：已落地 `E2`（许可/AGPL/CC BY-NC）、`E3`（外发/密钥/音频录屏隔离/`CI=1`/`--skip-verify`/非授权 `unsafe`）、`E4`（单一 `verify.sh`）、`E5`（`SafeRepoPath`）、`E6`（角色/方法包/UTF-8 字节与上下文账单）、`E7`（审查失败硬锁）、`E8`（`ADR-023` 最少必要注释 + 49/49 公开模块实跑正反例契约）；`E1`（6 级字阶、零原生 `<select>`、Hooks 顺序、下拉 Portal、零 emoji，由 `check-ui.mjs` 用 TypeScript 语法树检查）。

### 2.3 `F10-03` 固定本地受信代码签名与跨版本 macOS TCC 保活 (`REQ-235` / `BUG-145`) {#f10-03}
- **问题根因**：macOS 临时 ad-hoc 签名将 TCC 权限绑定到单次构建的 `cdhash`，导致每次覆盖更新软件后辅助功能/录屏/输入监控/事件发送全部失效（系统设置勾选仍亮但实际无权）。
- **合规落地方案（`packaging/sign-stable-local.sh` & `build-candidate-bundle.sh`）**：
  1. 绝不静默篡改用户系统信任库；由用户显式二选一：**① Apple Developer ID / Apple Development 证书（推荐）**，或 **② 用户明示授权创建的专用本地持久化证书（独立 keychain `~/.config/agent-kernel/signing/ak-codesign.keychain-db`，绑定固定 `CFBundleIdentifier` + `certificate leaf = H"<SHA1>"`）**；
  2. 由内而外（inside-out）统一签名 `studio-server`、`studio-hyperdive`、`HyperDive.app` Helper 与主 `.app`；
  3. 动态同步 `CFBundleVersion` 与 `AKReviewCommit == 实际打包提交哈希`（杜绝旧版硬编码 `0.7.0` 缺陷）。

### 2.4 `F10-04` 授权方案 A 五项硬前提、受控安装与原子回滚执行器 (`ADR-007` / `SHIP-01..03`) {#f10-04}
- **五项硬前提（288 种组合仅 1 种放行，由 `crates/release/src/release_gate.rs` 代码锁死）**：
  1. 独立验收工具（`studio-next-acceptance`）判定 = `PASS`；
  2. 同一受信签名候选包完成全部必测 39 主项/46 检查点，候选产品判定 = `PASS`；
  3. 四联核验与 7 项 `ArtifactBundleHashes` SHA-256 逐字节一致（任换 HUD / 前端 / 适配器 / 规则 / 签名 100% 拒绝，`A08`）；
  4. 独立 `E` 完成发布核对并输出有效一次性意图；
  5. 有效发布授权（方案 A 预授权或当次批准）且已验证的回退锚点存在（禁止拿 `CSSMERR_TP_NOT_TRUSTED` 的历史样本 `0.7.29` 充当已验回退包）。
- **受控安装与失败 100% 自动回滚（`controlled_installer.rs`）**：
  - 安装前正常 `⌘Q` 优雅退出旧实例、备份旧应用与配置生成 `before/after/rollback` 三清单；
  - 中途断电、新包启动失败或 SQLite 迁移失败时自动原子恢复旧版应用、脚本、配置与兼容用户数据并复测最小路径（`A09`, `SHIP-03`），绝不遗留半残安装包。
  - **跨平台延后声明**：Windows x86_64 MSVC（`WebView2`）与 Linux x86_64 GNU（`WebKitGTK`）打包及原生实机验证显式延后至 macOS Apple Silicon 正式闭环之后，绝不以交叉编译冒充运行证明。

---

## 3. 第三方独立验收标准（可机检 + 独立 `C/D/E` 实机黑盒）

| 验收项 | 强制通过标准 |
|---|---|
| **`GATE-01..06`** | ① 未批/驳回/过期/旧版意图 0 派发；② `B` 身份篡改规则/证据/触发推广 100% 拒；③ 未知/空/忽略套件非零退；④ 同 ID 先败后胜、bool 充 int、exit 17 带 done 100% 拒；⑤ 26 项原始证据篡改 100% 独立重算检出；⑥ 任换 1 个组件或绕过标志 100% 拦截 |
| **`SHIP-01` / `SHIP-02` / `R02`** | 洁净无源码无个人配置环境拉起签名候选包：校验路径/签名/进程归属/适配器摘要（绝不借用旧后台进程）；连续覆盖安装两个不同内容构建，4 项 macOS TCC（辅助功能/录屏/输入监控/事件发送）100% 保持可用免重授 |
| **`SHIP-03` / `A08` / `A09`** | 隔离演练洁净安装、升级、替换中途断电、启动失败、迁移失败与重复请求幂等 6 场景 100% 通过；任换单组件旧证据 100% 失效；回退后旧版完整可用 |
| **总纲与 4 层语义校验** | 独立验收仓的 `src/hub_integrity.py`（文档/来源/架构 39/46/治理 4 层）+ `tests/test_21_hub_fault_injections.py`（**21/21** 故障注入拦截）全绿；`studio-next-acceptance` `12/12` 全绿 |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-706(E1)`](../DEV_EXECUTION_PLAN.md#sprint-7) · [`DEV-902`, `DEV-903`](../DEV_EXECUTION_PLAN.md#sprint-9) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F10-01..04` | 211 份文档全量审计落账，确认本机缺受信代码签名证书与待补 `E1` AST | `F10-01/02/04` 确定性就绪；`F10-03` `🟡`（待选证书） |
| `TR-004` | `2026-12-24` | 本轮规划提交 | `DEV-706(E1)`, `DEV-902`, `DEV-903` | 将 `F10-01/02/04` 统一改标为 `🧪 待独立测试验收`，建立全仓留痕与用户驳回重梳铁律 | `0✅ / 3🧪 / 1🟡 / 0❌ / 0🚫`（严格禁写 `/Applications/`） |
| `TR-024` | `2026-12-25` | `2f4196c` | `DEV-706(E1)`（`F10-02`） | `ci_gates.py` 调用 `apps/studio-web/scripts/check-ui.mjs`，植入反例 19 → 28；没有执行过 `npm ci` 时直接报错，不跳过 | `F10-02` 保持 `🧪` |
| `TR-039` | `2026-12-25` | `4dd25bf`、`c1750e6` | `DEV-902` ②（`F10-03`） | `packaging/build-app.sh` 组装 `AK Studio Next.app`，内含胶囊，由内到外签名，写入版本号和提交号；应用脱离源码目录可以启动。自建证书必须写明用户同意才会创建。`ci_gates.py` 的 Objective-C 检查加上 `apps`，植入反例 28 → 29 | `F10-03` 保持 `🟡`（证书待选，权限保活未测） |
| `TR-056` | `2026-12-25` | `b35c851`、`0fbd091`、`b9f29ea` | `SN-BUG-051`、`SN-BUG-052`（`F10-04`）、`DEV-902` ①（`F10-03`） | 安装器支持应用包，中途被结束可恢复；用户选定本地证书，两个不同构建的签名要求完全一致。取舍：不改系统信任库，没有公证，不能分发给别人 | `F10-03` 保持 `🟡`（用户 2026-12-25 13:44 确认换包后授权保留；带权限的真实操作未测） |
| `TR-061` | `2026-12-25` | `98f938b`、`4caa9eb` | `F10-04` | 安装时应用还开着，安装器请它自己退出：核对身份后才请求，空闲直接退出，忙碌时在应用里问用户，最多等 30 秒，从不强制结束。取舍：旧版本不认识这个请求，第一次升级仍要手动 ⌘Q；真实窗口里的提示没有看过 | 状态不变 |
| `TR-068` | `2026-12-25` | `4adaccc`、`254c768` | `SKILLS-001`（`F10-02`） | 多会话开发技能和公共命令。合并前由脚本检查：双语言完整验证、台账、每条用户要求有证据或写明未验证。取舍：挡不住存心绕过的 agent，仍需另一个会话验收和用户确认 | 状态不变 |
| `TR-071` | `2026-12-26` | `ee8e584`、`9598e13`、`2698eac` | `BUILD-FAST-001`（`F10-02`、`F10-03`） | 接入 T7 120 GiB APFS 稀疏盘 `/Volumes/AKBuild` 与 `sccache`（本机 `target/` 仅 `24K`），修复 5 个集成测试硬编码 `target/debug` 路径；新增 `ak.sh fast` 按改动范围快查；`ak.sh gate` 第 2 遍默认语言改走 `verify.sh --locale-only`（全量 757 项 Rust 测试 + `ci_gates --verify-repo` + 真值仓，跳过语言无关重复项），并保留 `--full` 选项；打包脚本与冒烟统一读取 `CARGO_TARGET_DIR`。实测 `gate` 726s（原 824s，含首轮 T7 冷编与 `sccache` 预热）全过 | 状态不变 |
| `TR-073` | `2026-12-26` | `dcde52b`、`2968210`、`689a384`、`4f8c654`、`e7ea2b0` | `SKILLS-002`（`F10-02`） | 每项检查只由一个阶段负责：`smoke` 按代码、验收脚本和被测程序的指纹沿用结果，`smoke --app` 测签名包里的程序和界面；`gate` 在后端没变时沿用上次双语言 Rust 结果；`gap` 让没验证的部分一直留在合并记录里；打包另存 `.zip` 供回退。后端改动仍完整跑两种语言 | 状态不变 |
| `TR-074` | `2026-12-26` | `a485904` | `DEV-FIX-LOCAL-SKILLS-001`（`F10-02`） | 补修 `SKILLS-002` 三处隐患：`smoke_key` 纳入 `SMOKE_ONLY`/`SOAK_SECONDS`/`MODEL` 与 `--app` `Contents/Helpers`（防假通过与漏检原生胶囊）；`.studio/skills/` 同步并加入 `NOT_RUST` 与 `verified_commit`；`voice-smoke/harness.mjs` 适配 `STUDIO_WEB_DIR` 与 `CARGO_TARGET_DIR`；同步更新 `USER_ACCEPTANCE_CHECKLIST.md` 模块 05 | 状态不变 |
