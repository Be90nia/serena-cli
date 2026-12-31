# Upstream Wave-4 Implementation Plan（oraios/serena `abb0a0f0` → `8fbaa08f`）

> **For agentic workers:** 按 AGENTS.md 自有体系（工作流 0-6.5 + 路由表 + task 批派）逐切片实施本计划。Steps use checkbox (`- [ ]`) syntax for tracking.
> 执行者 = `fullstack-engineer-glm`（GLM-5.3-flash）。PM 派单时逐切片复制本文件对应「派单契约」块。

**Goal:** 把 `local/upstream-sync-2026-12-31.md` 的 Top-10（§5-1..§5-10）+ 锚卫生（§3.4 a-d）+ GPL 锚合规复核，转成可执行切片；全部落地后执行「装齐 → 全量冷启动基准 → 归因 → 优化 → 清理」五步基准战役。

**Architecture:** 三车道串行 + 一条无 crate 改动自由车道。Lane A（底座：lsp-core / ls-runtime / ls-registry / ls-adapters）内部**严格串行**（同 crate 多切片会「一红全红」）；Lane B（supervisor）内部**严格串行**（`crates/supervisor/src/lib.rs` 18k 行是历史串行瓶颈）；Lane C（只读上游 / 脚本 / 文档）全程可并行。每波最多 1 个 Lane A 切片 + 1 个 Lane B 切片 + 任意 Lane C 切片。基准战役（D1-D5）在全部代码切片落地后串行执行。

**Tech Stack:** Rust 1.89（edition 2024）/ 7-crate workspace / `lsp-types` + `tokio` / `thiserror`（库）+ `anyhow`（ls-adapters 内部 + daemon/cli）/ `tracing` / Python 3（`scripts/*.py`，stdlib only）/ `serena-cli`（自举检索与真机验收）。

**Spec:** `local/upstream-sync-2026-12-31.md`（617 行侦察报告：§2 逐项变更、§3 锚对账、§3.4 锚卫生 4 类、§5 Top-10、§6 声明节）。本计划头部即执行 spec；报告与代码事实冲突时**以代码为准**（见 §0.5 修正表）。

## Global Constraints

每条约束逐字来自 `CLAUDE.md` / `docs/constitution.md` / `ARCHITECTURE.md`，**每个切片的隐含要求都包含本节**：

- 工具链：`rust-toolchain.toml` `channel = "1.89"`；`rustfmt.toml` `edition = "2024"`。
- 门禁四命令（PM 在**波次末**跑全量；切片自验只跑 `-p <crate>` 域）：
  `cargo fmt --check` · `cargo clippy --workspace --all-targets -- -D warnings` · `cargo test --workspace` · `cargo tree -p lsp-core`（不得含 ls-adapters/ls-registry）+ `cargo tree -p supervisor`（不得含 axum）。
- 错误分层：`lsp-core` / `ls-runtime` / `supervisor` 一律 `thiserror` 具名类型；`anyhow` 仅 `ls-adapters` 内部 + `daemon` / `cli`；**禁止 `anyhow` 越界进入 `lsp-core`**（constitution §3.1）。
- 依赖政策：**不引入** `dashmap` / `parking_lot` / `async-lsp` / `tower-lsp`（ARCHITECTURE §8）。升依赖 = 改 `Cargo.toml` + 同步 toolchain。
- 追溯约定：抄译必注释 `↖ mirror: <上游文件>@<引入该行为的 commit sha> <符号>`；改进标 `Δ`。**新锚一律写引入该行为的 commit sha，不写基线 sha**（例：`ls_process.py@852d803e`）。
- **GPL 红线（本计划所有切片，含 C1）**：只读 `src/solidlsp/`（MIT）；`src/serena/`（GPL-3.0-or-later）**禁读禁参考**，仅允许 commit 标题 / 文件名级事实感知。上游 bare 仓 `D:/Temp-serena/upstream-abb0.git`（只读），读 diff 一律路径限定：`git -C D:/Temp-serena/upstream-abb0.git show <sha> -- src/solidlsp/...`。
- 并发与锁：新增同步原语必须登记 `docs/constitution.md §7.1` 全量登记表 + `ARCHITECTURE.md §3.4`；锁序总纲 = 全局写门 `WRITE_GATE` 最外层；其余 std `Mutex`/`Atomic` 一律叶锁（临界区无 `.await`、锁内不获第二把锁）。**Arc 环纪律**：handler / watcher 闭包一律持 `Weak<Session>`（P2-y5u / y5u 教训）。
- 平台：Windows 优先；bash 用 `D:/Program Files/Git/bin/bash.exe`（PATH 上的 `bash.exe` 是 WSL stub）；`serena-cli` 用绝对路径 `D:/Project/serena-rust/target/release/serena-cli.exe`。
- 验收链（凡真机 / 二进制相关）：`serena-cli stop-all` → `cargo build`（debug）→ 首条命令（lazy-spawn 新 daemon）→ 断言 → 收尾 `stop-all`。**同仓 daemon 独占**：任一时刻只有一个切片跑真机 e2e；e2e 失败先重跑一次再定性。
- 切片边界：只改本切片 `owned files`；**CHANGELOG.md / `docs/rpc-catalog.json` / `crates/supervisor/src/catalog.rs` 由 PM 在波次末统一落**（切片把要追加的条目文本写进回执，禁自行改这三个文件，除非契约显式授权）。
- 沉淀：每切片回执**必含「工具体验反馈」段**（serena-rust 内部派活制度，2026-10-13 拍板）；格式 `- [命令/场景]: [现象] | [期望] | [严重度: 阻塞/降级/小坑/纯观测]`，用 grep/read 替代 serena-cli 时必须说明原因。

---

## 0. 范围、修正与所有权

### 0.1 范围表（报告条目 → 切片 → 状态）

| 报告条目 | 主题 | 切片 | 规模 | 状态 |
|---|---|---|---|---|
| §5-1 | LS launcher 已死但子孙持管道 → 会话永挂（P0） | **A0** | M | 计划内 |
| §5-2 | rename 缺跨文件就绪等待 → 静默半改（P0） | **B1** | S | 计划内 |
| §5-3 | typeHierarchy：声明点缺失 + -32601 + 仓库边界过滤（P0） | **A1**（声明点）+ **B2**（三工具） | S + M | 计划内 |
| §5-4 | svelte：TS/JS 必须挡在 svelteserver 之外（P0，推翻 wave3 镜像） | **A5** | L | 计划内（含 ADR） |
| §5-5 | clangd references 静默截断 1000 + 日志噪声（P0） | **A4** | S | 计划内 |
| §5-6 | find-implementations 在 hybrid 语言静默空（P0） | **A3**（委派）+ **B3**（路由/门） | M + S/M | 计划内 |
| §5-7 | 无扩展名脚本 shebang 路由（含我方 2 处解析 bug）（P1） | **A6** | S | 计划内 |
| §5-8 | 符号缓存：删文件 prune + Windows 分隔符归一（P1） | **B4** | M | 计划内 |
| §5-9 | 符号 range 修正必须覆盖替换/插入语义（P1） | **A2**（纯函数）+ **B5**（应用点） | M + M | 计划内 |
| §5-10 | php 默认门在 Windows 落在上游判定不可用的服务器（P0） | **A7** | M | 计划内（**拍板门**） |
| §3.4(a) | 7 条锚指向 GPL 区文件 | **C1**（复核）+ **B6**（改写） | S + S | 计划内 |
| §3.4(b) | 5 条锚文件名在任何 sha 都不存在 | **A7** | S | 计划内 |
| §3.4(c) | wave3 新锚已被 `0e3fdc7a` 推翻 | **A5** | — | 随 §5-4 |
| §3.4(d) | 版本/形态锚待推进（pyrefly / bsl / phpactor / ruby） | **A7** | S | 计划内（bsl 升级 = 拍板项） |
| §4.1 | GraphQL 新门（实验性） | — | — | **非目标**（无 config 全空，本轮不建门） |
| §2 其余 P1/P2 | subprocess 灭树 / jdtls settings / tsgo 声明点 / elixir `cmd /d /c` / astro `is_file()` / `.erb` | — | — | 见 §8 拍板/延后清单 |
| 基准战役 | 全 LSP 冷启动（装齐→测→归因→优化→清理） | **D1-D5** | L | 计划内 |

### 0.2 切片总表

| id | 车道 | 内容 | owned files（唯一 owner） | 规模 | 依赖 | VERIFY-A（可执行） |
|---|---|---|---|---|---|---|
| C1 | C | GPL 锚复核（只读上游 MIT 侧，产出裁决表） | `local/gpl-anchor-verdict.md`（新） | S | None | 裁决表 7 行齐 + `git -C D:/Temp-serena/upstream-abb0.git show <sha> -- src/solidlsp/ls_utils.py` 退出 0 |
| C2 | C | 冷启动基准脚本 + fixture 生成器 | `scripts/bench_coldstart.py`（新）、`scripts/bench_fixtures.py`（新） | M | None | `python scripts/bench_coldstart.py --selftest` 退出 0 |
| C3 | C | 锚基线推进 + 报告指针（docs only） | `CLAUDE.md`、`ARCHITECTURE.md`、`PLAN.md` | S | C1 | 三文件含 `8fbaa08f` 且 `git diff --stat` 只含这三个文件 |
| A0 | A | §5-1 主会话 child-exit 监视 | `crates/lsp-core/src/session.rs`、`crates/ls-runtime/src/process.rs`（仅注释） | M | None | `cargo test -p lsp-core child_exit` 全绿 |
| A1 | A | §5-3 前置：base caps 补 `typeHierarchy` | `crates/lsp-core/src/init_params.rs` | S | None | `cargo test -p lsp-core type_hierarchy_capability` 全绿 |
| A2 | A | §5-9 前置：3 个 range quirk 纯函数 + 统一分派 | `crates/ls-adapters/src/symbol_quirks.rs` | M | None | `cargo test -p ls-adapters symbol_quirks` 全绿 |
| A3 | A | §5-6 前置：vue implementation 委派（含 spike） | `crates/ls-adapters/src/vue.rs` | M | None | `cargo test -p ls-adapters vue` 全绿 + spike 证据落 `local/` |
| A4 | A | §5-5 clangd `--limit-references=0`（+`--log=error` 决策） | `crates/ls-adapters/src/clangd.rs` | S | None | `cargo test -p ls-adapters clangd` 全绿 |
| A5 | A | §5-4 svelte TS/JS 隔离（open filter）+ wave3 锚作废 + ADR | `crates/ls-adapters/src/svelte.rs`、`crates/lsp-core/src/session.rs`、`crates/lsp-core/src/docsync.rs`、`docs/adr/0014-session-open-filter.md`（新） | L | A0（`session.rs` owner 移交） | `cargo test -p lsp-core open_filter` + `cargo test -p ls-adapters svelte` 全绿 |
| A6 | A | §5-7 shebang 重写 | `crates/ls-registry/src/file_detect.rs` | S | None | `cargo test -p ls-registry file_detect` 全绿 |
| A7 | A | §5-10 php Windows 默认门 + §3.4(b) 5 锚 + §3.4(d) 版本/事实注释 | `crates/ls-registry/servers.toml`、`crates/ls-registry/src/config.rs`、`crates/ls-adapters/src/pyrefly_server.rs`、`crates/ls-adapters/src/lib.rs` | M | 拍板 P3/P5/P6 | `cargo test -p ls-registry` + `cargo test -p ls-adapters` 全绿 |
| B1 | B | §5-2 rename 跨文件就绪等待 | `crates/supervisor/src/lib.rs` | S | None | 静态断言 + `cargo test -p supervisor` 全绿 |
| B2 | B | §5-3 后半：type-hierarchy 三工具（-32601 / 仓库外过滤 / 去重） | `crates/supervisor/src/lib.rs` | M | A1 | `cargo test -p supervisor type_hierarchy` 全绿 |
| B3 | B | §5-6 后半：implementations 伴生路由 + `supports_implementation` 门 | `crates/supervisor/src/lib.rs`、`crates/supervisor/src/ref_tools.rs` | S/M | A3 | `cargo test -p supervisor find_implementations` 全绿 |
| B4 | B | §5-8 符号缓存 prune + 相对路径分隔符归一 | `crates/supervisor/src/lib.rs` | M | None | `cargo test -p supervisor symbol_cache` 全绿 |
| B5 | B | §5-9 后半：quirk 应用点（7 处 documentSymbol 消费点） | `crates/supervisor/src/lib.rs`、`crates/supervisor/src/edit_tools.rs` | M | A2 | `cargo test -p supervisor range_quirk` 全绿 |
| B6 | B | §3.4(a) 7 条 GPL 锚改写（按 C1 裁决） | `crates/supervisor/src/lib.rs`（4 处注释）、`crates/supervisor/src/edit_tools.rs`（3 处注释） | S | C1 | 锚文本断言 + `cargo test -p supervisor` 全绿 |
| D1 | E | 装齐缺失 LS 到 `D:\ls-tools`（可回滚账本） | `local/ls-tools-install-ledger.md`（新）、`D:\ls-tools\**`（环境） | M | 全部代码切片 | `serena-cli doctor --json` 新增条目 `status=ok` 且基线 24 条零回退 |
| D2 | E | 全量冷启动基准（N=3 × 分相） | `local/bench-coldstart-<date>.{json,md}`（新） | M | D1 | 结果表覆盖全部可测语言，每语言 3 轮或 DNF/SKIP 原因 |
| D3 | E | 归因分析 + 优化候选清单 | `local/bench-attribution-<date>.md`（新） | S | D2 | 每个不达标语言有归因分类 + 证据行号 |
| D4 | E | 优化切片（动态派单，模板见 §5.4） | 按候选落点（走 Lane A/B 所有权规则） | M/L | D3 | 复测同语言 3 轮，中位数下降且无功能回退 |
| D5 | E | 清理 + doctor 对账回基线 | `local/doctor-after-cleanup.json`（新） | S | D4 | 与 `local/doctor-installed.json` 逐 id 对账一致 |

### 0.3 文件所有权矩阵（零重叠校验）

| 文件 | owner | 备注 |
|---|---|---|
| `crates/lsp-core/src/session.rs` | **A0 → A5**（串行移交） | A0 在 W1 提交后 owner 移交 A5（W7）；两切片不得同波 |
| `crates/lsp-core/src/docsync.rs` | A5 | |
| `crates/lsp-core/src/init_params.rs` | A1 | |
| `crates/ls-runtime/src/process.rs` | A0 | 仅注释；不改 `ChildHandle` 字段 |
| `crates/ls-adapters/src/symbol_quirks.rs` | A2 | |
| `crates/ls-adapters/src/vue.rs` | A3 | |
| `crates/ls-adapters/src/clangd.rs` | A4 | |
| `crates/ls-adapters/src/svelte.rs` | A5 | |
| `crates/ls-adapters/src/pyrefly_server.rs` | A7 | |
| `crates/ls-adapters/src/lib.rs` | A7 | 5 条锚 + `Php` 注释；**禁改 trait 签名** |
| `crates/ls-registry/src/file_detect.rs` | A6 | |
| `crates/ls-registry/src/config.rs` | A7 | |
| `crates/ls-registry/servers.toml` | A7 | 全计划**唯一** servers.toml owner |
| `crates/supervisor/src/lib.rs` | **B1→B2→B5→B3→B4→B6**（每波恰好一个 owner） | 顺序即波次；同波出现两个 B 切片 = 计划违规 |
| `crates/supervisor/src/edit_tools.rs` | **B5 → B6**（串行移交） | B5 在 W4、B6 在 W7 |
| `crates/supervisor/src/ref_tools.rs` | B3 | 只允许 additive；不得改 `drop_self_reference` 语义 |
| `docs/adr/0014-session-open-filter.md` | A5 | 新建 |
| `CHANGELOG.md` / `docs/rpc-catalog.json` / `crates/supervisor/src/catalog.rs` | **PM（波次末）** | 切片把条目文本放回执；例外见 B2（若改 wire 形态） |
| `scripts/bench_coldstart.py` / `scripts/bench_fixtures.py` | C2 | |
| `CLAUDE.md` / `ARCHITECTURE.md` / `PLAN.md` | C3 | |
| `local/**` | 各切片自建文件（文件名带切片 id） | 禁覆盖他人报告 |

### 0.4 波次依赖图

```
W1:  C1 ∥ C2 ∥ A0                     (A0 = lsp-core session.rs；C 车道无 crate 改动)
W2:  A1 ∥ B1                          (B1 无依赖；A0 已绿)
W3:  A2 ∥ B2                          (B2 ← A1)
W4:  A3 ∥ B5                          (B5 ← A2)
W5:  A4 ∥ B3                          (B3 ← A3)
W6:  A6 ∥ B4
W7:  A5 ∥ B6                          (B6 ← C1；A5 ← A0 的 session.rs owner 移交)
W8:  A7 ∥ C3                          (两者都是拍板门；PM 先拍板再派)
W9+: D1 → D2 → D3 → D4(动态) → D5     (基准战役，串行；期间禁其它真机 e2e)
```

- **预计轮次**：代码 8 波 + 基准 5 步（+ D4 优化切片轮次，取决于 D3 候选数）。
- **跨车道规则**：Lane B 切片的 `cargo test -p supervisor` 会编译 Lane A crate 的**工作树**；若 Lane A 切片处于红灯中间态，B 切片构建失败 → **先重跑/等 A 提交**再定性，不得改他人文件「修好」。Lane A 切片**必须**在每次提交前保持本 crate 绿（fmt/clippy/test `-p`）。
- **构建锁**：`target/` 目录锁会让两车道 `cargo` 排队（不报错只等待）——预期现象，勿误判挂死。

### 0.5 报告 vs 代码事实的 5 处修正（**执行者以此为准**）

| # | 报告说法 | 代码事实（本轮实测） | 对计划的影响 |
|---|---|---|---|
| 1 | §5-6：「`fn supports_implementation` 14 处，**vue / svelte / typescript / vts 均无**」 | 实际 `vue.rs:464`（`true`，注释称 Volar hybrid 转发 tsserver）、`svelte.rs:445`（`false`）、`typescript.rs:160`（`true`）**都已实现**；`sass.rs:222` / `ty_server.rs:115` 也有。真正缺的是**消费侧**：`supports_implementation` 在 `crates/supervisor` / `cli` / `daemon` **零命中**，`tool_find_implementations`（`lib.rs:4502-4528`）既不查门也不走伴生路由 | A3 只做 vue 委派 spike + 委派；B3 的核心是**消费侧接线**（门 + `semantic_session_for_file` 路由），不是补 trait impl |
| 2 | §5-1：建议「给主会话加独立 child-exit 监视 task（`take_child` + `wait()`）」并暗示要动 supervisor | `transport/stdio.rs` 的 `pump`（≈L59）/ `pump_with_priority`（≈L367）以 `ChildHandle { stdin, stdout, stderr, tree, .. }` 解构——**`child` 字段被 `..` 静默丢弃**，主会话确实无监视。但 supervisor 三道自愈门已就绪且**只认 `SessionState::Failed`**：`request()`（`session.rs` ≈L940）在 Failed 时直接回 `CoreError::Terminated`、`with_session_retry`（`lib.rs:1248`）遇 Terminated evict+重试、`reuse_allowed`（≈L1305）拒复用 Failed、`evict_failed_instances`（≈L1212）巡检驱逐 | **§5-1 修复可完全落在 `lsp-core/src/session.rs`**（`start_named` 里先 `take_child()` 再交泵 + watcher task），**无需改 `supervisor/src/lib.rs`** → 省掉一个 lib.rs 切片 |
| 3 | §5-4：「其它工具（find-symbol / hover / diagnostics / replace-body）仍会把 .ts didOpen 到主 svelte 会话」 | `.ts/.tsx` 在 `EXT_TABLE`（`ls-registry/src/lib.rs:64-65`）归 **TypeScript**；`resolve_lang_for_file`（`supervisor/src/lib.rs:8453`）按扩展名解析 → **只有显式 `--lang svelte` 时** ts/js 才会落到主 svelte 会话。references 侧已纯伴生路由（`ref_tools.rs:236-270`） | 影响面比报告描述小。A5 最小完整 = **主会话 open filter + 显式失败（禁静默空）**，不做「全工具伴生路由」（那需要改 lib.rs 十几处调用点）；后者列为拍板项 P1 |
| 4 | §5-9：建议「三处按上游机制各加一个纯函数 quirk」 | `symbol_quirks::normalize_symbol_name`（`symbol_quirks.rs:28`）在 supervisor **零调用点**（只有单测）；唯一被调用的是 `fix_fortls_selection_ranges`（`lib.rs:6034`，仅 safe-delete 一处）。**不存在统一的 documentSymbol build 钩子**——`textDocument/documentSymbol` 在 supervisor 有 10+ 消费点（`lib.rs:3633/3909/3977/4388/5091/5344/6023`、`edit_tools.rs:70`、`ref_tools.rs:148`、`warm.rs:116`） | A2 交付**统一分派入口** `fix_symbol_ranges(lang, symbols, content)`；B5 负责在 **7 个「范围被消费/外露」的站点**接线（清单见 B5 契约），`ref_tools.rs:148` / `warm.rs:116` 明确不接（只需名字/包含关系） |
| 5 | §5-10：建议「Windows 上把 `php` 默认路由切 intelephense」 | 无平台条件路由机制：`config.rs::table_hit`（≈L246）按 `id` 或 `languages[]` 匹配，且 **`table.servers` 是 HashMap → `.find()` 命中顺序不确定**（多条目同 `languages` 会非确定）；`lsp_language_id("intelephense") → "php"`（`ls-registry/src/lib.rs:565`）已就绪；缓存根固定 `{LOCALAPPDATA}/serena/ls`（`default_cache_root()`，无 env 覆盖） | A7 **禁止**给 intelephense 条目加 `languages = ["php"]`（会引入非确定命中）；改为在 `table_hit` 之前加**显式平台别名函数**（见 A7 契约）。属拍板项 P3 |

---

## 0.6 PM 补丁记录（momus 终审后，2026-12-31——以下覆盖前文对应处）

1. **§0.5 #4 事实修正（momus 实证）**：`normalize_symbol_name` 并非 supervisor 零调用——实有 **~11 处生产调用**（`lib.rs:6879` flatten_symbols 等 + `symbol_fallback.rs` 4 处）。设计结论不变：A2 仍交付统一分派入口 `fix_symbol_ranges`，B5 仍按其契约的 7 站点清单接线；执行者开工时以**自己的 grep 结果**为准（行号会漂移），不信本表行号。
2. **P2 落点拍板**：`OpenRejected → BadArgs` wire 映射**并入 B6 契约**（W7 唯一 lib.rs owner，加一步：映射 + 单测，六处联动）；**A5 移至 W7** 与 B6 同波合入（P2 硬约束）。W6 的 A 槽顺延 A6，Lane A 串行不受影响。
3. **A6 净提升修正**：既有 `file_detect.rs:66-67` 的 node/deno/bun shebang→TS 路由**保留为 Δ**（禁静默删除——净提升不回退铁律）；A6 契约的非目标句「node/deno 等未声明解释器一律 None」按本条覆盖，且 A6 的 CHANGELOG 条目必须申报「保留既有 node/deno/bun 路由」。
4. **所有权矩阵补行**：`crates/lsp-core/src/error.rs` → A0 owner（OpenRejected/Terminated 变体若需扩展）；`crates/ls-adapters/tests/clangd.rs` → A4 owner。
5. **A0 VERIFY-B 补 PID 定位法**：`powershell "Get-CimInstance Win32_Process -Filter \"ParentProcessId=<daemonPid>\"" | Select ProcessId,Name` 找 LS 子进程 → 杀子进程 → 断言会话 Failed/自愈。禁用 tasklist 猜名。
6. **D2 补映射表**：基准脚本必须内置 doctor-id → bench-lang 映射表（如 `typescript-language-server`→ts、`vscode-json-language-server`→json），以 `local/doctor-installed.json` 的 id 为键；缺映射 = DNF 并记录。
7. **C2 fixture 修正**：svelte fixture 必须真实 svelte 形态（`.svelte` 文件含 `<script>`/markup），禁「同 vue 形态」占位。

---

## 1. Lane C 切片契约（无 crate 改动，全程可并行）

### C1 · GPL 锚复核（合规，只读）

**目标**：对 7 条指向 GPL 区文件的锚逐条对拍上游 **MIT 侧** `src/solidlsp/ls_utils.py` 原语，产出裁决表；**全程不读 `src/serena/` 任何文件内容**。

**上下文**
- 7 条锚（报告 §3.4(a)）：`crates/supervisor/src/edit_tools.rs:593 / 653 / 704`（`file_tools.py@43ae021 InsertAtLineTool / .apply / ReplaceLinesTool.apply`）、`crates/supervisor/src/lib.rs:5995`（`symbol_tools.py@43ae021 SafeDeleteSymbol`）、`lib.rs:6149 / 6215 / 6245`（`file_tools.py@43ae021 InsertAtLineTool / ReplaceLinesTool / DeleteLinesTool`）。
- 我方已有 MIT 侧锚先例：`edit_tools.rs` 的 `end_line_col` 注释 `↖ mirror: ls_utils.py@9554456 insert_text_at_position`。
- 上游 bare 仓：`D:/Temp-serena/upstream-abb0.git`（wave3 留下，本轮 `ls-remote` 已确认 tip = `8fbaa08f`）。
- 踩坑：① `git show <sha> -- src/solidlsp/...` **必须带路径限定**（否则会打印 GPL 区 diff）；② 判「文件是否存在」用 `git ls-tree -r <sha> --name-only | grep -x src/solidlsp/ls_utils.py`，不要靠记忆；③ 不要用 GitHub API（60/h 限流）。

**实施步骤**
- [ ] Step 1：对三个基线 sha（`43ae0211` / `7a296833` / `8fbaa08f`）各跑一次 `git -C D:/Temp-serena/upstream-abb0.git ls-tree -r <sha> --name-only -- src/solidlsp | grep -E "ls_utils\.py|file_tools\.py|symbol_tools\.py"`，把输出贴进裁决表「上游路径归属」列（预期：`ls_utils.py` 在 `src/solidlsp/`；`file_tools.py` / `symbol_tools.py` 只在 `src/serena/tools/`）。
- [ ] Step 2：`git -C D:/Temp-serena/upstream-abb0.git show 8fbaa08f:src/solidlsp/ls_utils.py` 读全文（MIT），列出与「行级插入 / 行级替换 / 行级删除 / 符号安全删除」语义相关的**全部**原语（函数名 + 行号 + 语义摘要）。
- [ ] Step 3：读我方 7 处实现（`edit_tools.rs` 的 `apply_insert_at_line` / `apply_delete_lines` / `apply_replace_lines` / `end_line_col`；`lib.rs` 的 `tool_safe_delete_symbol` / `tool_insert_at_line` / `tool_replace_lines` / `tool_delete_lines`），逐条判定与 MIT 原语的语义关系：`等价` / `部分（列出差异）` / `无对应物`。
- [ ] Step 4：写 `local/gpl-anchor-verdict.md`，表头固定：`我方位置 | 现锚 | MIT 侧对应物（文件@sha + 符号 + 行号） | 语义覆盖度 | 裁决 | 依据`。裁决取值只有三种：
  - `改锚` —— MIT 侧有等价/部分对应物 → 给出建议锚文本（`<文件>@<sha> <符号>`，sha 用 Step 2 读到的那次提交）；
  - `Δ 自有设计（无 MIT 对应物）` —— MIT 侧无对应原语（**safe-delete 高度可能落此**）→ 锚改为 `Δ` 标注 + 在表里写「需 PM 法务复核」；
  - `语义越界需重写` —— 我方实现与 MIT 原语语义冲突 → 单列，**不在本切片改码**，交 PM 决定是否新立切片。
- [ ] Step 5：自检：裁决表 7 行齐；全文**零**处引用 `src/serena/` 文件内容（只允许路径名与 commit 标题）。

**验收**
- VERIFY-A（幂等）：`git -C D:/Temp-serena/upstream-abb0.git show 8fbaa08f:src/solidlsp/ls_utils.py | head -1` 退出 0；`grep -c "^| \`crates/" local/gpl-anchor-verdict.md` ≥ 7。
- VERIFY-B：`grep -rn "src/serena/" local/gpl-anchor-verdict.md` 只允许出现在「路径归属」说明行，且不含任何代码片段。

**非目标**：不改任何锚（改写归 B6）；不读 GPL 内容；不做法律判断（只给事实 + 裁决建议）。

**出处**：`local/upstream-sync-2026-12-31.md` §3.4(a) + §6 声明节；`CLAUDE.md` §1「复刻范围」。

**环境**：只读上游 bare 仓 + 本仓 `read`/`grep`；无需 daemon，无需 build。

**规范引用**：`CLAUDE.md` §1（GPL 禁读）、§3.2（追溯约定）；`docs/constitution.md` §9（文档树）。

**输出格式**：首行结论（7 条中改锚 N / Δ N / 越界 N）+ `VERDICT: PASS|CONDITIONAL|FAIL`；裁决表路径；side-effects 三态；**工具体验反馈段（必填）**。

---

### C2 · 冷启动基准脚本 + fixture 生成器

**目标**：交付幂等、可重跑的基准工具（脚本本体 + fixture 生成器），**本切片不跑基准**（跑归 D2）。

**上下文**
- 已知坑（memory + 报告）：fixture **必须放 workspace 外**（workspace 内散文件语义层静默返空；cargo fixture 放本仓 workspace 内会因 `cargo metadata` 失败导致语义层全死）→ fixture 落 `%TEMP%\serena-bench\<lang>\`。
- `wait-ready` 档位（`crates/cli/src/main.rs:1467-1480`）：`symbol` = overview 首符号非空；`semantic` = hover contents 非空（默认）；`def` = def 非空；`indexing` = RA Indexing progress end 屏障。超时 exit 4；探针单次调用上限 `PROBE_CALL_TIMEOUT = 15s`（`main.rs:1519`）；连续 3 次探针超时触发 `probe_timeout` 早降级（可用 `--wait-until-ready` 抑制，`main.rs:1578`）→ **基准必须带 `--wait-until-ready`**，否则慢 LS 会被早降级误判。
- `status` / `project-info` **永不 lazy-spawn**（help 明写）→ 不能用来测 daemon 冷启动；用 `list-dir <fixture>`（fs 工具，不拉 LS）测 P1。
- daemon 日志：`SERENA_DAEMON_LOG=<path>`（constitution §5.2）+ `RUST_LOG=info` → 归因（D3）要读。
- 踩坑：① bash 用 `D:/Program Files/Git/bin/bash.exe`；② `serena-cli` 用绝对路径；③ 每轮必须 `stop-all` 起手（否则测的是热 daemon）；④ Python 只用 stdlib（项目 `scripts/*.py` 有 `pyrefly.toml` 校验，禁引第三方）。

**实施步骤**
- [ ] Step 1：写 `scripts/bench_fixtures.py` —— 生成 `%TEMP%\serena-bench\<lang>\` 最小工程。**每语言 fixture 必须含**：1 个类型声明 + 1 个函数 + 1 处**跨文件**引用 + 入口文件被 wire（避免 `wait-ready` 的「orphan file」假阴性，`main.rs:1524`）。语言矩阵（文件清单逐语言写死，禁「类似」）：
  - `rust`：`Cargo.toml`（`[package] name="benchapp" edition="2021"`，**无 workspace 段**）+ `src/lib.rs`（`pub struct Widget; impl Widget { pub fn run(&self) -> u32 { helper() } }`）+ `src/helper.rs`（`pub fn helper() -> u32 { 1 }`）+ `src/main.rs`（`use benchapp::Widget; fn main(){ Widget.run(); }`）+ `mod helper;` 在 lib.rs。
  - `typescript`：`package.json`（`{"name":"benchapp","private":true}`）+ `tsconfig.json`（`{"compilerOptions":{"strict":true,"module":"commonjs","target":"es2020"},"include":["src"]}`）+ `src/index.ts`（`export interface Shape { area(): number }` + `export function make(): Shape { return new Box(2) }`）+ `src/box.ts`（`import { Shape } from "./index"; export class Box implements Shape { constructor(private s:number){} area(){ return this.s*this.s } }`）。
  - `javascript`：同上但 `.js` + `// @ts-check`。
  - `python`：`pyproject.toml`（`[project] name="benchapp" version="0.1.0"`）+ `benchapp/__init__.py`（`from .core import Widget`）+ `benchapp/core.py`（`class Widget:\n    def run(self) -> int:\n        return helper()`）+ `benchapp/helper.py`（`def helper() -> int:\n    return 1`）+ `main.py`（`from benchapp import Widget\nprint(Widget().run())`）。
  - `go`：`go.mod`（`module benchapp\ngo 1.21`）+ `main.go`（`package main` + `type Widget struct{}` + `func (w Widget) Run() int { return helper() }` + `func main(){ _ = Widget{}.Run() }`）+ `helper.go`（`package main\nfunc helper() int { return 1 }`）。
  - `java`：`pom.xml`（最小 maven，无依赖）+ `src/main/java/bench/App.java`（`package bench; public class App { public static void main(String[] a){ new Widget().run(); } }`）+ `src/main/java/bench/Widget.java`（`package bench; public class Widget { public int run(){ return helper(); } private int helper(){ return 1; } }`）。
  - `csharp`：`benchapp.csproj`（`<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework><Nullable>enable</Nullable></PropertyGroup></Project>`）+ `Program.cs`（`class Program { static void Main() { var w = new Widget(); System.Console.WriteLine(w.Run()); } }`）+ `Widget.cs`（`class Widget { public int Run() => Helper(); private int Helper() => 1; }`）。
  - `c` / `cpp`：`main.cpp`（`struct Widget { int run(); }; int Widget::run(){ return helper(); } int main(){ return Widget{}.run(); }`）+ `helper.hpp`（`int helper();`）+ `helper.cpp`（`int helper(){ return 1; }`）+ `compile_commands.json`（一条 `{"directory":"<fixture>","command":"c++ -std=c++17 -c main.cpp","file":"main.cpp"}`）。
  - `bash`：`main.sh`（`#!/usr/bin/env bash` + `source ./lib.sh` + `main`）+ `lib.sh`（`helper() { echo 1; }`）。
  - `json`：`data.json`（`{"widget":{"run":1}}`）+ `schema.json`。
  - `powershell`：`main.ps1`（`. ./lib.ps1` + `Invoke-Widget`）+ `lib.ps1`（`function Invoke-Widget { 1 }`）。
  - `vue`：`package.json` + `tsconfig.json` + `src/App.vue`（`<script setup lang="ts">import { make } from "./lib"; const s = make(); </script><template><div>{{ s }}</div></template>`）+ `src/lib.ts`。
  - `svelte`：`package.json` + `tsconfig.json` + `src/App.svelte` + `src/lib.ts`（同 vue 形态）。
  - `astro`：`package.json` + `src/pages/index.astro` + `src/lib.ts`。
  - 其余语言按下表（**每格都要写出实际文件内容，禁占位**；探针文件 = 「探针」列）：

    | lang | 文件 | 探针 | 必须包含的构造（保证 symbol + semantic 两档探针都有信号） |
    |---|---|---|---|
    | `yaml` | `main.yaml`, `lib.yaml` | `main.yaml` | 顶层 map + 嵌套 map + 锚点/别名（`&a` / `*a`）+ 注释声明对 `lib.yaml` 的引用（YAML LS 无跨文件语义） |
    | `html` | `index.html`, `lib.html` | `index.html` | `<div id="app">` + `<script src="lib.html">` + 一个 `<custom-element>` |
    | `css` | `main.css`, `lib.css` | `main.css` | `@import "lib.css";` + `.a .b { color: red }` + 一个 `@media` 块 |
    | `sass` | `main.scss`, `_lib.scss` | `main.scss` | `@use "lib";` + `.a { .b { color: red } }` 嵌套 |
    | `sql` | `main.sql`, `lib.sql` | `main.sql` | `CREATE TABLE t (id INT);` + `CREATE VIEW v AS SELECT * FROM t;`（pgsql/mysql 变体门共用） |
    | `docker` | `Dockerfile`, `lib.Dockerfile` | `Dockerfile` | `FROM alpine` + `COPY lib.Dockerfile /x` + `RUN echo hi` |
    | `markdown` | `README.md`, `lib.md` | `README.md` | `# Title` + `## Section` + `[link](lib.md)` + 一个 fenced code block |
    | `kotlin` | `Main.kt`, `Lib.kt` | `Main.kt` | `class Widget { fun run(): Int = helper() }` + `fun main() { println(Widget().run()) }`；`Lib.kt` = `fun helper(): Int = 1` |
    | `nextflow` | `main.nf`, `lib.nf` | `main.nf` | `process FOO { ... }` + `workflow { FOO() }` + `include { BAR } from './lib.nf'` |
    | `php` / `intelephense` | `index.php`, `lib.php` | `index.php` | `<?php class Widget { public function run(): int { return helper(); } }` + `require __DIR__ . '/lib.php';`；`lib.php` = `function helper(): int { return 1; }` |
    | `lua` | `main.lua`, `lib.lua` | `main.lua` | `local M = require("lib")` + `local Widget = {}` + `function Widget.run() return M.helper() end` + `return Widget` |
    | `toml` | `main.toml`, `lib.toml` | `main.toml` | `[package]` + `[dependencies]` + 一个 `[[bin]]` 数组表 |
    | `terraform` | `main.tf`, `lib.tf` | `main.tf` | `resource "null_resource" "a" {}` + `module "m" { source = "./lib.tf" }` |
    | `cue` | `main.cue`, `lib.cue`, `cue.mod/module.cue` | `main.cue` | `package main` + `import "lib"` + `#Widget: { run: int }` + `w: #Widget & { run: lib.helper }` |
    | `ansible` | `main.yml`, `roles/lib/tasks/main.yml` | `main.yml` | `- hosts: all` + `roles: [lib]` + `tasks: [{ debug: { msg: hi } }]` |
    | `regal` | `main.rego`, `lib.rego` | `main.rego` | `package bench` + `import data.lib` + `allow { lib.helper }` |
    | `deno` | `main.ts`, `lib.ts`, `deno.json` | `main.ts` | 同 typescript fixture + `deno.json` `{"imports":{}}`（`--lang deno` 显式路由） |
    | `zls` | `main.zig`, `lib.zig` | `main.zig` | `const std = @import("std");` + `const helper = @import("lib.zig").helper;` + `pub fn main() void { _ = helper(); }` |
    | `gleam` | `main.gleam`, `lib.gleam` | `main.gleam` | `import lib` + `pub type Widget { Widget }` + `pub fn run() -> Int { lib.helper() }` |
    | `dart` | `main.dart`, `lib.dart`, `pubspec.yaml` | `main.dart` | `import 'lib.dart';` + `class Widget { int run() => helper(); }` + `void main() { print(Widget().run()); }` |
    | `metals` | `build.sbt`, `src/main/scala/Main.scala`, `src/main/scala/Lib.scala` | `Main.scala` | `object Main { def main(args: Array[String]): Unit = println(new Widget().run) }` + `class Widget { def run: Int = Lib.helper }` |
    | `lean` | `Main.lean`, `Lib.lean`, `lakefile.lean` | `Main.lean` | `import Lib` + `def run : Nat := Lib.helper` + `def main : IO Unit := IO.println (toString run)` |
    | `haskell` | `Main.hs`, `Lib.hs`, `app.cabal` | `Main.hs` | `module Main where` + `import Lib` + `main :: IO ()` + `main = print (helper 1)` |
    | `erlang` | `main.erl`, `lib.erl`, `rebar.config` | `main.erl` | `-module(main).` + `-export([run/0]).` + `run() -> lib:helper().` |
    | `crystal` | `main.cr`, `lib.cr` | `main.cr` | `require "./lib"` + `class Widget; def run; Lib.helper; end; end` |
    | `ocaml` | `main.ml`, `lib.ml`, `dune-project` | `main.ml` | `let () = print_int (Lib.helper ())` + `lib.ml` = `let helper () = 1` |
    | `qml` | `main.qml`, `lib.qml` | `main.qml` | `import QtQuick 2.15` + `Item { Component.onCompleted: Lib.helper() }` |
    | `swift` | `main.swift`, `lib.swift` | `main.swift` | `import Foundation` + `struct Widget { func run() -> Int { return helper() } }`（macOS only；Windows 标 NOT-INSTALLABLE） |

    **通用硬规则**：① 每语言 fixture 独立目录（`%TEMP%\serena-bench\<lang>\`），互不共享文件；② 探针文件必须被入口引用（避免 `wait-ready` 的 orphan-file 假阴性）；③ 跨文件引用必须是**真实代码引用**，注释型引用仅用于无跨文件语义的语言（yaml/docker/markdown）；④ 写完每个 fixture 后跑 `python scripts/bench_fixtures.py --print-tree --langs <lang>` 自检文件清单与预期一致。

- [ ] Step 2：写 `scripts/bench_coldstart.py`，CLI 面固定：
  `python scripts/bench_coldstart.py --langs <comma|all> --rounds 3 --timeout 180 --out local/bench-coldstart-<date> [--make-fixtures] [--keep-fixtures] [--selftest]`
  - `--selftest`：只生成 1 个 fixture（rust）+ 跑 1 轮 + 断言 JSON schema，退出 0（**C2 的 VERIFY-A 靠它**）。
  - 每轮流程（串行，**每语言每轮独占 daemon**）：
    1. `serena-cli stop-all`（忽略 "not running"）
    2. `t0 = now` → `serena-cli list-dir <fixture> --project <fixture>` → `t1`（**P1 = daemon spawn + HTTP + fs 工具**；断言 exit 0）
    3. `serena-cli wait-ready --stage symbol --file <probe> --project <fixture> --timeout <T> --wait-until-ready` → `t2`（**P2 = LS spawn + initialize 握手 + 首个 documentSymbol 非空**）
    4. `serena-cli wait-ready --stage semantic --file <probe> --project <fixture> --timeout <T> --wait-until-ready` → `t3`（**P3 = 类型分析层**）
    5. 可选 `--stage def` → `t4`（**P4**，默认关，`--with-def` 开）
    6. 记录 `P1=t1-t0, P2=t2-t1, P3=t3-t2, total=t3-t0`；exit 4 → `DNF`（记 `dnf_stage`）；`LS_NOT_INSTALLED` → `SKIP`（记原因）；其它非 0 → `ERROR`（记 stderr 前 400 字符）。
  - 每语言 env：`RUST_LOG=info`、`SERENA_DAEMON_LOG=%TEMP%\serena-bench\logs\<lang>-r<k>.log`、`SERENA_HANDSHAKE_TIMEOUT_SECS` **不覆盖**（记录默认值 30 供归因）。
  - 输出：`local/bench-coldstart-<date>.json`（`{lang, rounds:[{p1,p2,p3,total,exit,stage,stderr}], median:{...}, verdict, skip_reason}`）+ `local/bench-coldstart-<date>.md`（表：语言 / 轮次 / P1 / P2 / P3 / 总 / 中位数 / 判定 / 备注）。
  - 判定阈值**从常量读**（`PASS_TOTAL_S = 30`、`PASS_TOTAL_S_HEAVY = 120`、`HEAVY_LANGS = {"java","csharp","metals"}`），顶部注释写「阈值由 PM 拍板（计划 §5.2），改这里即可」。
  - 稳定性：3 轮 `max/min > 2` → `verdict = "unstable"`（不判达标，PM 决定补轮次）。
- [ ] Step 3：`--selftest` 跑通（rust，1 轮），贴真实输出到回执。
- [ ] Step 4：提交（`git add scripts/bench_coldstart.py scripts/bench_fixtures.py`）。

**验收**
- VERIFY-A（幂等）：`python scripts/bench_coldstart.py --selftest` → 退出 0，stdout 末行含 `selftest: OK`；`python -c "import ast,sys; ast.parse(open('scripts/bench_coldstart.py').read())"` 退出 0。
- VERIFY-B：`python scripts/bench_fixtures.py --langs rust,typescript --print-tree` 打印的路径**全部**在 `%TEMP%\serena-bench\` 下，且 `git status --short` 只含两个新脚本（fixture 不进仓库）。

**非目标**：不跑全量基准（D2）；不装任何 LS（D1）；不改 `scripts/smoke_*`；不引入第三方 Python 依赖。

**出处**：`local/upstream-sync-2026-12-31.md` §6 未覆盖项 4（我方未跑真 LS 冒烟）；`docs/constitution.md` §5.2（env 清单）、§6（测试策略）；PM 2026-12-31 DM（24 已装 / 19 缺失 + 装齐指令）。

**环境**：Python 3.14（`python` 在 PATH）；`serena-cli` 绝对路径；`%TEMP%` 可写；**跑 `--selftest` 会 lazy-spawn daemon，收尾必须 `stop-all`**。

**规范引用**：`CLAUDE.md` §3.8（测试策略）、§3.9（daemon 治理）；`docs/constitution.md` §1.3（脚本命名 `scripts/<topic>_<name>.py`）、§5.2、§6.2。

**输出格式**：首行结论 + `VERDICT`；脚本路径；`--selftest` 真实输出；fixture 树样例；side-effects 三态；**工具体验反馈段（必填）**。

---

### C3 · 锚基线推进（docs only，**拍板门 P7**）

**目标**：把上游基线从 `abb0a0f0` 推进到 `8fbaa08f`，并记录本轮锚对账结论。

**上下文**：`CLAUDE.md` §1 写「上游基线 oraios/serena@`7a296833`」，`ARCHITECTURE.md` 卷首记多锚并存（`@43ae021` / `@c4dc91a7` / `@7a296833`），wave3 已用 `@abb0a0f0`（`local/upstream-sync-2026-10-26.md`）。报告 §3.2 已完成 157 条 `file@sha` 锚的上游演化对账（结论：ls.py / ls_config.py / ls_process.py / typescript / pyrefly / clangd / astro / al / bsl / elixir / nixd / qml / vue 这 13 个上游文件在本轮有变更 = 我方旧锚已老化）。

**实施步骤**
- [ ] Step 1：`CLAUDE.md` §1「上游基线」行改为 `oraios/serena@8fbaa08f`（2026-12-28，wave4 同步），并追加一行「wave4 报告：`local/upstream-sync-2026-12-31.md`；计划：`docs/plans/upstream-wave4-plan.md`」。
- [ ] Step 2：`ARCHITECTURE.md` 卷首多锚段追加 `@8fbaa08f`（2026-12-31 wave4）+ 一句「本轮未抄译的上游变更清单见 `local/upstream-sync-2026-12-31.md` §2」。
- [ ] Step 3：`PLAN.md` §上游追溯行追加「wave4 起新锚写引入行为的 commit sha，不写基线 sha」。
- [ ] Step 4：`git diff --stat` 确认只含这三个文件。

**验收**
- VERIFY-A：`grep -c "8fbaa08f" CLAUDE.md ARCHITECTURE.md PLAN.md` 三处均 ≥1；`git status --short` 只含这三个文件。
- VERIFY-B：`grep -rn "abb0a0f0" CLAUDE.md ARCHITECTURE.md` 仍保留历史锚说明（多锚并存，不删旧锚）。

**非目标**：不补 102 条无 `file@sha` 的锚（报告 §3.3 建议「下轮锚换代时补齐」，本轮不做，拍板项 P8）；不改任何代码注释里的锚（归 A7/B6）。

**出处**：报告 §3.2/§3.3；`CLAUDE.md` §3.2（同步轮纪律）。

**环境**：纯文档；无需 build / daemon。

**规范引用**：`CLAUDE.md` §3.7（文档与变更）、§3.2；`docs/constitution.md` §9。

**输出格式**：首行结论 + `VERDICT`；三文件 diff 摘要；side-effects；**工具体验反馈段（必填）**。

---

## 2. Lane A 切片契约（底座车道，**内部严格串行**）

### A0 · §5-1 主会话 child-exit 监视（P0）

**目标**：主会话不再只靠 stdout EOF 判死——launcher（uvx / npm shim / tsls）退出而子孙持管道时，会话立即转 `Failed` + drain pending，让 supervisor 三道自愈门看见死会话，替代「下个请求挂到工具超时」。

**上下文**
- 上游 `852d803e`（`src/solidlsp/ls_process.py`）：`is_running()` 由读 `returncode` 改 `poll()`；根因「stderr reader 只在行间 poll，子进程持继承管道不关 → `is_running()` 恒 True → 不重启 → 下个请求挂到工具超时」。
- 我方落点（**开工必须 read 复核**）：
  - `crates/lsp-core/src/session.rs` `start_named`（≈L490-560）：`child: Option<ChildHandle>` → `pump*` 三分支；`on_eof` 闭包（≈L527-546）已把 `abort_all()` + `stdout_eof.notify_waiters()` + 置 `Failed("stdout eof: LS process exited")` 三件事做完，经 `eof_state_slot: Arc<Mutex<Option<Weak<Session>>>>` 延迟绑定。
  - `crates/ls-runtime/src/process.rs` `ChildHandle`（≈L187-205）：`child: Option<tokio::process::Child>` + `take_child()`（≈L196）；伴生会话已在用（`angular.rs:372` / `astro.rs:310` / `svelte.rs:360` / `vue.rs:384`）。
  - `crates/lsp-core/src/transport/stdio.rs`：`pump`（≈L59）与 `pump_with_priority`（≈L367）均 `let ChildHandle { stdin, stdout, stderr, tree, .. } = child;` → **`child` 字段被丢弃 = 主会话无进程监视（bug 根因）**。
- 关键机制已就绪，**不要重写**：`Session::request()`（≈L940）在 `Failed` 态直接回 `CoreError::Terminated`；supervisor `with_session_retry`（`lib.rs:1248`）遇 Terminated → evict + 重试一次；`reuse_allowed`（≈L1305）拒复用 Failed；`evict_failed_instances`（≈L1212）巡检驱逐。
- 踩坑：① watcher 闭包**必须持 `Weak<Session>`**（Arc 环教训 P2-y5u：`session → client → handlers → session` 会让 Job 句柄永不释放）；② 只在 `state ∈ {Ready, Initializing}` 时改 `Failed`（`shutdown()` 末尾自己会置 `Failed("shutdown")`，勿互相覆盖成噪声）；③ `take_child()` 必须在交给泵**之前**（泵按值消费 `ChildHandle`）。

**实施步骤（TDD）**
- [ ] Step 1（红）：在 `crates/lsp-core/tests/` 新增 `child_exit.rs`（或复用既有 `tests/session.rs` 夹具），写测试 `launcher_exit_with_grandchild_holding_stdout_marks_session_failed`：
  - 构造「launcher 立即退出、孙进程继承 stdout/stderr 并保持存活」的子进程（**先 read `crates/lsp-core/tests/` 与 `crates/ls-runtime/tests/spawn.rs:87` 找现成 fake/mock helper**；Windows 用 `cmd /c start /b` 或一个 `powershell -Command "Start-Process ..."` 包一层；Unix 用 `sh -c 'sleep 30 & exit 0'`）。
  - `Session::start(Some(handle), base_initialize_params())` —— 若握手本身会失败（launcher 已退、无 initialize 应答），则改为「先正常握手（用 mock_ls），再让 launcher 退出」的形态：即 spawn 一个 **wrapper**，wrapper 先 exec mock_ls 形态应答 initialize，测试再 kill wrapper 只留孙进程持管道。**若该形态在本平台构造不出来，测试退化为「child 退出但 stdout 未 EOF」的单测：直接 `handle.take_child()` 后手动 `child.start_kill()` 且不关管道**（用 `tokio::process::Command` 的 `stdout(Stdio::piped())` + 孙进程 dup 管道实现），并在回执写明退化原因。
  - 断言：`tokio::time::timeout(Duration::from_secs(5), 轮询 session.state())` 内变成 `SessionState::Failed(_)`，且 `session.request::<Value>("textDocument/documentSymbol", json!({...}), Duration::from_secs(2))` 返回 `Err(CoreError::Terminated { .. })`（**不是 Timeout**）。
- [ ] Step 2（红）：`cargo test -p lsp-core child_exit` → 期望 FAIL（当前会挂到 2s 超时或恒 Ready）。
- [ ] Step 3（绿）：在 `start_named` 里，**在构造 `pumps` 之前**：
  ```rust
  // ↖ mirror: ls_process.py@852d803e —— 存活判定不能只靠 stdout EOF：
  // launcher（uvx / npm shim / tsls）退出而子孙持继承管道时 EOF 永不到达。
  let mut child_slot = child;
  let watch_child = child_slot.as_mut().and_then(|h| h.take_child());
  ```
  然后在 `session` 构造 + `eof_state_slot` 绑定**之后**，若 `Some(mut c) = watch_child`，`tokio::spawn` 一个 watcher：
  ```rust
  let weak = Arc::downgrade(&session);
  let client_for_watch = session.client.clone();
  let eof_for_watch = session.stdout_eof.clone();
  tokio::spawn(async move {
      let status = c.wait().await;               // 只等进程退，不碰管道
      let Some(s) = weak.upgrade() else { return };   // session 已 drop → 任务退出
      client_for_watch.abort_all();               // drain pending：让在飞请求立刻失败而非挂到超时
      eof_for_watch.notify_waiters();             // 让 shutdown 的 EOF 门立刻放行
      let mut state = s.state.lock().unwrap();
      if matches!(*state, SessionState::Ready | SessionState::Initializing) {
          *state = SessionState::Failed(format!(
              "ls process exited: {status:?} (launcher may have died while descendants hold stdio)"
          ));
      }
  });
  ```
  - **不**在 watcher 里 `pumps.kill()`（灭树仍由 evict / shutdown / drop 路径负责，避免与 `shutdown()` 双杀竞态）——这是与上游 `stop()`「未运行也灭树」的显式 `Δ`，写进 `process.rs` 的 `take_child` 注释。
  - `process.rs` 只改注释（说明主会话现在也会 `take_child`）。
- [ ] Step 4（绿）：`cargo test -p lsp-core child_exit` → PASS；再跑 `cargo test -p lsp-core`（全 crate，**必须零回归**：`docsync.rs` / `progress_*` / `record_replay` / `shutdown_timing` 都在跑 `Session::start`）。
- [ ] Step 5：`cargo fmt -p lsp-core -- --check` + `cargo clippy -p lsp-core --all-targets -- -D warnings`。
- [ ] Step 6：提交 `git add crates/lsp-core/src/session.rs crates/lsp-core/tests/child_exit.rs crates/ls-runtime/src/process.rs`。

**验收**
- VERIFY-A（幂等）：`cargo test -p lsp-core` 全绿且输出含 `child_exit` 测试名；`cargo clippy -p lsp-core --all-targets -- -D warnings` 退出 0。
- VERIFY-B（真机，波次末由 PM 或 e2e 切片跑，**需 daemon 独占**）：
  `serena-cli stop-all` → `cargo build` → 起一个 node 系 LS 会话（`serena-cli warm typescript --project <fixture>`）→ 用 `taskkill /PID <tsls pid> /T` 之外的**只杀 launcher** 形态（`taskkill /PID <launcher> /F` 不带 `/T`）→ 下一条 `serena-cli overview <file> --project <fixture>` 必须在 **≤10s** 内返回 `ok:false` + `LS_TERMINATED`/自愈重拉，**不得挂满 30s 工具超时**。

**非目标**：不改 supervisor（自愈门已就绪）；不改 `Session::shutdown` 的「shutdown 握手」次序（上游 `_stop()` 跳过已退进程的握手这一条**本轮不做**，避免动关停时序）；不改伴生会话的既有 watcher（`svelte.rs` / `vue.rs` / `astro.rs` / `angular.rs` 已有 `try_wait` 轮询）。

**出处**：报告 §5-1；上游 `852d803e`；我方 `session.rs` / `stdio.rs` / `process.rs` 行号见上下文。

**环境**：`cargo`（1.89）；测试需能 spawn 子进程（Windows 无沙箱限制）；**不需 daemon**。

**规范引用**：`CLAUDE.md` §3.3（thiserror 边界）、§3.4（门禁）；`docs/constitution.md` §3.1、§7.1（新增 task 不引入新同步原语；若引入必须登记）；`ARCHITECTURE.md` §3.4（锁表）、§5（状态机）；rules `rust-concurrency`（Arc 环 / 锁纪律）。

**输出格式**：首行结论 + `VERDICT`；`cargo test -p lsp-core` 真实尾部输出；watcher 代码落点行号；退化说明（若测试形态退化）；side-effects 三态；**工具体验反馈段（必填）**。

---

### A1 · §5-3 前置：base capabilities 补 `typeHierarchy`（P0 声明点）

**目标**：让所有会话的 `initialize` 声明 `textDocument.typeHierarchy`，否则支持该能力的 LS 整条静默（`0vj1`「机制存在≠接线生效」的第三次变体）。

**上下文**
- 上游 `4484201f`：pyright / pyrefly / ty / typescript 四家 initialize 补 `"typeHierarchy": {"dynamicRegistration": True}`。
- 我方落点：`crates/lsp-core/src/init_params.rs` `base_initialize_params()`（≈L66-105）——`TextDocumentClientCapabilities` 目前只声明 `document_symbol` + `publish_diagnostics`；`window.work_done_progress`（`WORK_DONE_PROGRESS` 常量，≈L53）是同源模式的先例。
- 覆盖性：`with_base()`（≈L118）只在调用方 caps 全默认时套 base → **必须 grep 所有整体替换 `capabilities` 的 adapter**（`initialize_patches` 里 `caps.text_document.get_or_insert(...)` 形态是安全的；`base.capabilities = ...` 整体赋值会丢声明）。
- 踩坑：① `lsp_types` 版本是否含 `TypeHierarchyClientCapabilities` 需先确认（`cargo tree -p lsp-core | grep lsp-types` + 查 `lsp_types::TypeHierarchyClientCapabilities`）；若该版本无此类型，改用 `serde_json` 补丁把声明塞进 `initialize` params（与 `init_params` 现有风格一致地走 typed 优先）；② 不要顺手声明 `typeDefinition` / `implementation` 等未使用能力（避免过度声明误导 LS，文件头注释已明写「workspace 能力保持最小集」）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/lsp-core/src/init_params.rs` 的 `#[cfg(test)]`（若无则新建 `mod tests`）加：
  ```rust
  #[test]
  fn base_declares_type_hierarchy_capability() {
      let p = base_initialize_params();
      let caps = serde_json::to_value(&p.capabilities).unwrap();
      let th = &caps["textDocument"]["typeHierarchy"];
      assert!(!th.is_null(), "textDocument.typeHierarchy 必须声明（0vj1 缺声明点教训）");
      assert_eq!(th["dynamicRegistration"], serde_json::json!(true));
  }
  ```
- [ ] Step 2（红）：`cargo test -p lsp-core type_hierarchy_capability` → FAIL。
- [ ] Step 3（绿）：在 `TextDocumentClientCapabilities { .. }` 里加 `type_hierarchy: Some(TypeHierarchyClientCapabilities { dynamic_registration: Some(true), ..Default::default() })`（类型名以实际 `lsp-types` 为准），并在该 struct 上方加注释：
  ```rust
  // ↖ mirror: ls.py@4484201f —— 客户端不声明 typeHierarchy，支持该能力的 LS 整条静默
  // （0vj1「机制存在≠接线生效」第三例：注册点/消费点齐、声明点缺）。
  ```
- [ ] Step 4（绿）：`cargo test -p lsp-core` 全绿。
- [ ] Step 5：grep 复核：`grep -rn "capabilities = " crates/ls-adapters/src crates/supervisor/src | grep -v "get_or_insert"` → 若有整体赋值且会丢 base 声明，在回执列出（**本切片不改 adapter**，只报告）。
- [ ] Step 6：`cargo fmt -p lsp-core -- --check` + `cargo clippy -p lsp-core --all-targets -- -D warnings`；提交。

**验收**
- VERIFY-A：`cargo test -p lsp-core type_hierarchy_capability` PASS（1 passed）；`cargo test -p lsp-core` 全绿。
- VERIFY-B（静态）：`serena-cli search "type_hierarchy" --project D:/Project/serena-rust` 命中 `crates/lsp-core/src/init_params.rs`（此前 0 命中）。

**非目标**：不改 supervisor 的三个 type-hierarchy 工具（B2）；不改任何 adapter 的 `initialize_patches`。

**出处**：报告 §5-3；上游 `4484201f`；`init_params.rs` 行号见上下文。

**环境**：`cargo`；无 daemon。

**规范引用**：`CLAUDE.md` §3.3；`docs/constitution.md` §3.1、§6.4（机制存在≠接线生效）；`ARCHITECTURE.md` §3.2（能力声明）。

**输出格式**：首行结论 + `VERDICT`；测试真实输出；adapter 整体赋值复核结果；side-effects；**工具体验反馈段（必填）**。

---

### A2 · §5-9 前置：3 个符号 range quirk 纯函数 + 统一分派（P1）

**目标**：交付 TS / jedi / nixd 三个「符号 range 修正」纯函数与统一分派入口 `fix_symbol_ranges(lang, symbols, content)`，单测锁字面量；**不在本切片接线**（接线归 B5）。

**上下文**
- 上游三处：
  - `fe17776f`（typescript）：tsserver 对顶层 `const/let/var` 的 range **从标识符开始**（不含 `export` 与关键字）→ `replace_symbol_body` 丢前缀 → `export const export const twice = ...`（非法语法却返回 OK，#1956）；修法＝起点回扩到关键字、终点扩过尾分号；缓存 fingerprint 1→3。
  - `b393cbc7` + `fd473197`（jedi）：range 从 `def`/`class` 行起，**装饰器不在 range 内** → `insert_before_symbol` 插到装饰器与定义之间；修法＝AST 找装饰器首行把起点前移，且必须落在 `_build_document_symbols_from_raw_symbols`（缓存写入之前）。
  - `09b14b9b`（nixd）：binding 的 range 放在属性路径末段 → `replace_symbol_body` 删掉 binding 尾分号（#2257）；修法＝正则识别 `name <空白/注释> =`（原子组防注释回溯爆炸）+ UTF-16 列换算把 range 扩到语句尾。
- 我方落点：`crates/ls-adapters/src/symbol_quirks.rs` —— 已有 per-LS 修正挂点与**读源行重解析**范式（`fix_fortls_selection_ranges`，≈L140，含 `char_column` UTF-16 换算 ≈L170）；`normalize_symbol_name`（≈L28）目前 supervisor 零调用。
- 缓存版本位：我方 `SymbolCacheKey` 含 `(mtime, size)`（`supervisor/src/lib.rs:480`）→ **无需 fingerprint 版本位**（fortran 先例注释已如此说明）。
- 踩坑：① 修正必须**幂等**（已修正的 range 再跑一次不能回退/越界）；② 只在 `DocumentSymbolResponse::Nested` 形态动手（`Flat` 形态无 children/range 语义差异）；③ UTF-16 列换算复用既有 `char_column`，不要新写；④ nixd 正则必须用原子组/ possessive 或手动扫描，**禁 `.*` 回溯**（上游踩过注释回溯爆炸）。

**实施步骤（TDD）**
- [ ] Step 1（红）：在 `symbol_quirks.rs` 的 `#[cfg(test)] mod tests` 加三组字面量测试（每组至少 2 例：命中 / 不命中保持原样）：
  ```rust
  #[test]
  fn ts_top_level_const_range_covers_export_keyword_and_semicolon() {
      let src = "export const twice = 1;\n";
      // tsserver 给的 range：从标识符 `twice` 开始、到 `1` 结束（不含 export/const 与尾分号）
      let mut syms = vec![mk_symbol("twice", SymbolKind::VARIABLE, (0, 13), (0, 23))];
      fix_typescript_declaration_ranges(&mut syms, src);
      assert_eq!(syms[0].range.start, pos(0, 0));   // 回扩到 `export`
      assert_eq!(syms[0].range.end, pos(0, 24));   // 扩过尾分号
  }
  #[test]
  fn ts_range_fix_is_idempotent_and_ignores_non_declarations() { /* 函数/类符号原样 */ }
  #[test]
  fn jedi_decorator_range_starts_at_first_decorator_line() { /* @decorator\n@other\ndef f(): ... */ }
  #[test]
  fn nixd_binding_range_extends_past_trailing_semicolon() { /* let name = value; */ }
  #[test]
  fn nixd_ignores_commented_equals_and_does_not_backtrack() { /* `name # = fake\n = real;` */ }
  ```
  （`mk_symbol` / `pos` 用测试内 helper 构造 `lsp_types::DocumentSymbol`；若文件里已有 helper 就复用，禁重复造。）
- [ ] Step 2（红）：`cargo test -p ls-adapters symbol_quirks` → FAIL（函数未定义）。
- [ ] Step 3（绿）：实现三个 `pub fn`（签名固定，B5 依赖）：
  ```rust
  /// TS 顶层 const/let/var：range 起点回扩到 `export`/声明关键字，终点扩过尾分号。
  /// ↖ mirror: typescript_language_server.py@fe17776f（#1956）
  pub fn fix_typescript_declaration_ranges(symbols: &mut [DocumentSymbol], content: &str);

  /// jedi：把 range 起点前移到首个装饰器行（装饰器不在 range 内会让 insert-before 插错位置）。
  /// ↖ mirror: jedi_language_server.py@b393cbc7 + @fd473197（修正必须落在缓存写入之前）
  pub fn fix_jedi_decorator_ranges(symbols: &mut [DocumentSymbol], content: &str);

  /// nixd：binding 的 range 扩到语句尾（`name <空白/注释> = ...;`），含 UTF-16 列换算。
  /// ↖ mirror: nixd_ls.py@09b14b9b（#2257）
  pub fn fix_nixd_binding_ranges(symbols: &mut [DocumentSymbol], content: &str);

  /// 统一分派（supervisor 唯一入口）：按内部语言名派发；未覆盖语言恒等（零行为）。
  pub fn fix_symbol_ranges(lang: &str, symbols: &mut [DocumentSymbol], content: &str) {
      match lang {
          "typescript" | "typescript_ls" | "javascript" => fix_typescript_declaration_ranges(symbols, content),
          "jedi" => fix_jedi_decorator_ranges(symbols, content),
          "nix" | "nixd" => fix_nixd_binding_ranges(symbols, content),
          "fortran" => fix_fortls_selection_ranges(symbols, content),  // 既有，勿重复实现
          _ => {}
      }
  }
  ```
  - 递归处理 `children`（`fix_fortls_selection_ranges` 的 `fix_all` 已有同构递归范式，复用其遍历骨架，**不要复制粘贴三份**）。
  - 语言名口径：`session.language_id()` / `resolve_lang_for_file` 形态（`"typescript"` / `"jedi"` / `"nix"`）；jedi 与 nixd 在我方分别是 T2 变体门与 T0 条目（`LanguageId::Nix`），**分派键必须与 `ls_registry::lsp_language_id` / `adapter_for` 的实际取值一致** —— 开工先 read `ls-registry/src/lib.rs` 的 `lsp_language_id` 与 `adapter_for` 确认（`"nix"` vs `"nixd"`）。
- [ ] Step 4（绿）：`cargo test -p ls-adapters symbol_quirks` PASS；`cargo test -p ls-adapters` 全绿（零回归）。
- [ ] Step 5：`cargo fmt -p ls-adapters -- --check` + `cargo clippy -p ls-adapters --all-targets -- -D warnings`；提交。

**验收**
- VERIFY-A：`cargo test -p ls-adapters symbol_quirks` 全绿（≥5 个新测试名出现在输出）；`cargo test -p ls-adapters` 全绿。
- VERIFY-B（静态）：`serena-cli search "fix_symbol_ranges" --project D:/Project/serena-rust` 命中 `symbol_quirks.rs`（且 supervisor 侧命中数 = 0，证明本切片未越界接线）。

**非目标**：不改 supervisor / edit_tools（B5）；不改 `normalize_symbol_name` 既有行为；不加 TS 之外的 JS 专属 quirk（JS 复用 TS 函数即可）；不实现 fingerprint 版本位。

**出处**：报告 §5-9；上游 `fe17776f` / `b393cbc7` / `fd473197` / `09b14b9b`。

**环境**：`cargo`；无 daemon；无需真 LS（纯函数 + 字面量单测）。

**规范引用**：`CLAUDE.md` §3.2（mirror 锚）、§3.3、§3.4；`docs/constitution.md` §6.1；rules `rust-pitfalls`（UTF-16 / 字节偏移）。

**输出格式**：首行结论 + `VERDICT`；测试真实输出；三函数签名与分派键实测值；side-effects；**工具体验反馈段（必填）**。

---

### A3 · §5-6 前置：vue implementation 委派（含 spike）（P0）

**目标**：确定 vue 主会话（Volar hybrid）是否应答 `textDocument/implementation`；若不应答，按上游 `addcff04` 委派伴生 TS 会话。

**上下文**
- 上游 `addcff04`（`vue_language_server.py`）：新增 `supports_implementation_request() -> True` + `request_implementation` **委派伴生 TS 会话**（`with self._ts_server.open_file(...)` → `self._ts_server.request_implementation(...)`），与既有 definition/rename 委派同形。
- 我方现状：`crates/ls-adapters/src/vue.rs` —— `supports_implementation()`（≈L464）返回 `true`，注释称「hybrid 模式下 Volar 将 implementation 转发 tsserver（3.x 全转发形态）」**但未经验证**；伴生会话句柄在 `COMPANION`（≈L100）+ `semantic_session(root)`（≈L354）；`on_session_ready`（≈L364-450）已起伴生 + 桥接 `tsserver/request`。
- 决策规则（**必须按此裁决，禁拍脑袋**）：
  1. **spike**：装/用已装 vue 门（基线 24 已含 `vue-language-server`），在 `%TEMP%` 造 vue fixture（用 C2 的 `scripts/bench_fixtures.py --langs vue`，若 C2 未落地则手写等价最小工程），跑 `serena-cli find-implementations <App.vue> <line> <col> --project <fixture>`，**同时开 `SERENA_RECORD=<tmp>.jsonl`** 录帧。
  2. 若主会话**返回非空实现** → 保留现状，只把 `supports_implementation()` 的注释改成「实测：主会话经 tsserver 桥应答（证据：<record 文件>）」，**不改行为**。
  3. 若主会话**返回空 / -32601 / 报错** → 实现委派：`supports_implementation()` 保持 `true`（能力由伴生提供），新增 trait 覆写或复用 `semantic_session` 让 supervisor 路由（**B3 负责消费侧**）；本切片在 `vue.rs` 内提供「委派实现」能力：
     ```rust
     /// ↖ mirror: vue_language_server.py@addcff04 —— 主 LS 不实现 implementation，
     /// 委派伴生 TS 会话（与 definition/rename 委派同形）。
     fn supports_implementation(&self) -> bool { true }
     ```
     并在 `semantic_session` 之外**新增**一个供 supervisor 调用的委派入口（若 B3 决定纯靠 `semantic_session_for_file` 路由即可，则本切片只需保证伴生会话对 `.vue` 文件的 `ensure_open` + languageId 正确——`LANGUAGE_IDS`（≈L71）已含 `("vue","vue")`，伴生侧已 `set_language_id_for_extensions(LANGUAGE_IDS)`）。
  4. **两种裁决都要把证据（record 文件路径 + 命令 + 输出）写进 `local/a3-vue-implementation-spike.md`**。
- 踩坑：① 真机 spike 会 lazy-spawn daemon → 收尾 `stop-all`；② 帧录制 `SERENA_RECORD` 需在**首条命令前**设 env（daemon 继承进程环境）；③ vue fixture 需要 `npm install`？—— 我方 vue 适配器从 serena 缓存装三包（`CACHE_ID="vue"` / `CACHE_VERSION="3.1.5"`），fixture 只需 `package.json` + `tsconfig.json` + `.vue`/`.ts` 源文件，**不要在 fixture 里 npm install**（会把索引拖成分钟级并污染基准）。

**实施步骤**
- [ ] Step 1：read `vue.rs` 全文（600 行）确认 `COMPANION` / `semantic_session` / `bridge_tsserver_requests` 现状。
- [ ] Step 2：跑 spike（上面的决策规则 1），落 `local/a3-vue-implementation-spike.md`。
- [ ] Step 3：按裁决改 `vue.rs`（可能零改动）+ 补/改单测（例如 `supports_implementation_is_true` 已有则保留；若委派，新增一个纯函数级单测锁「委派目标 = 伴生会话」的可测部分，或在回执说明为何不可单测）。
- [ ] Step 4：`cargo test -p ls-adapters vue` + `cargo clippy -p ls-adapters --all-targets -- -D warnings` 全绿；提交（含 spike 报告）。

**验收**
- VERIFY-A：`cargo test -p ls-adapters` 全绿；`local/a3-vue-implementation-spike.md` 存在且含「命令 + 真实输出 + record 路径 + 裁决」。
- VERIFY-B（真机复现，幂等）：`serena-cli stop-all` → 重跑 spike 命令 → 结论与报告一致（委派后 `find-implementations` 返回非空）。

**非目标**：不改 supervisor（B3）；不改 svelte / astro / angular 的 implementation 行为（angular 已有 `supports_implementation` + `session_for_file` 路由）；不升级 vue 包版本。

**出处**：报告 §5-6 + §0.5 修正 #1；上游 `addcff04`。

**环境**：需 daemon（独占）；`vue-language-server` 已在基线 24 内；fixture 在 `%TEMP%`。

**规范引用**：`CLAUDE.md` §3.8、§3.9；`docs/constitution.md` §6.4；`ARCHITECTURE.md` §4.1（trait 15 方法，签名以 `ls-adapters/src/lib.rs` 为准）。

**输出格式**：首行结论（含裁决：保留 / 委派）+ `VERDICT`；spike 证据；改动落点；side-effects；**工具体验反馈段（必填）**。

---

### A4 · §5-5 clangd references 静默截断解除（P0）

**目标**：clangd 启动参数加 `--limit-references=0`（解除默认 1000 条静默截断）；`--log=error` 按噪声实测决定。

**上下文**
- 上游 `0e253442`：`--limit-references=0`（clangd 默认 references 静默截断 1000；用户已设 limit 时不重复加，LLVM<15 拒绝重复选项）；`0994bb75`：默认 `--log=error`（除非用户设了 log 或 Serena 开 debug）。
- 我方落点：`crates/ls-adapters/src/clangd.rs` `launch_info`（≈L72-100）：`cmd = vec![exe, "--background-index", "--limit-results=500"]`（**无** `--limit-references`、**无** `--log`）。`--limit-results=500` 是我方自选的 workspace/symbol 上限，与 references 无关，**不要动**。
- 我方无 `ls_extra_args` 用户覆盖面 → **不需要**上游的 `_user_sets_option` 去重逻辑（YAGNI）。
- stderr 现状：`transport/stdio.rs`（≈L152-165）逐行 `BufReader::lines()` 进 tracing（已去行尾）→ clangd 每请求一行日志会刷 stderr 泵。
- 踩坑：① 参数顺序无所谓但**必须保留** `--compile-commands-dir=` 追加逻辑（≈L88-95）；② `--log=error` 会**减少**排障信息 → 若加，必须在适配器 doc 注释写明「排障时用 `RUST_LOG=debug` + 临时移除该参数」，并在回执附噪声实测证据（前后 stderr 行数对比）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/ls-adapters/tests/clangd.rs`（已存在，含 `supports_implementation_is_true`）加：
  ```rust
  #[test]
  fn launch_args_disable_reference_limit() {
      // 只断言参数集合，不 spawn（launch_info 需 PATH 上有 clangd；本机基线已装）
      let args = clangd_launch_args_for_test();   // 若无纯函数，先在 clangd.rs 抽出 `fn base_args(exe) -> Vec<OsString>`
      assert!(args.iter().any(|a| a == "--limit-references=0"));
      assert!(args.iter().any(|a| a == "--background-index"));
      assert!(args.iter().any(|a| a == "--limit-results=500"), "既有上限不得被顺手删掉");
  }
  ```
  （若 `launch_info` 无法在不 spawn 的前提下取参，**先在 `clangd.rs` 抽一个纯函数 `fn base_launch_args(exe: OsString) -> Vec<OsString>`**，`launch_info` 调它 —— 这是本切片允许的小重构。）
- [ ] Step 2（红）：`cargo test -p ls-adapters clangd` → FAIL。
- [ ] Step 3（绿）：`base_launch_args` 里加 `"--limit-references=0".into()`，注释：
  ```rust
  // ↖ mirror: clangd_language_server.py@0e253442 —— clangd 默认把 references 静默截断到
  // 1000 条（无任何 warning）；显式解除。Δ 我方无 ls_extra_args 用户面，不做去重。
  ```
- [ ] Step 4：`--log=error` 决策：跑一次真机（`serena-cli stop-all` → `warm cpp --project <fixture>` → `refs` 一次 → 统计 daemon log / stderr 行数），**若 stderr 行数 > 50/请求** 则加 `--log=error`（+ 注释 `↖ mirror: clangd_language_server.py@0994bb75`），否则不加并在回执写「噪声可接受，未加」。两种结论都要贴证据。
- [ ] Step 5：`cargo test -p ls-adapters` 全绿 + fmt/clippy；提交。

**验收**
- VERIFY-A：`cargo test -p ls-adapters clangd` PASS；`serena-cli search "limit-references" --project D:/Project/serena-rust` 命中 `clangd.rs`（此前 0 命中）。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → 在**引用数 > 1000** 的合成 fixture 上跑 `refs`（fixture 生成：`main.cpp` 里 1200 个 `w();` 调用 + `void w(){}`）→ 断言返回条数 ≥ 1200（改前 ≤ 1000）。fixture 放 `%TEMP%`，用 `compile_commands.json`。

**非目标**：不改 `--limit-results=500`；不动其它适配器启动参数；不加 `_user_sets_option` 通用化。

**出处**：报告 §5-5；上游 `0e253442` + `0994bb75`。

**环境**：`cargo`；VERIFY-B 需 daemon + clangd（基线已装）。

**规范引用**：`CLAUDE.md` §3.4、§3.8；`docs/constitution.md` §4.4（LS stderr 隔离）、§6.2。

**输出格式**：首行结论（含 `--log=error` 裁决）+ `VERDICT`；测试输出；噪声实测数据；side-effects；**工具体验反馈段（必填）**。

---

### A5 · §5-4 svelte TS/JS 隔离（P0，**推翻 wave3 镜像**，本波最大切片）

**目标**：主 svelteserver 会话**永不 didOpen ts/js 文档**（会 invalidate 其 export snapshot），并让被拒的调用**显式失败**（禁静默空）；wave3 刚落地的 `MAIN_LANGUAGE_IDS` 锚标注为「已被 `0e3fdc7a` 取代」。

**上下文**
- 上游 `0e3fdc7a`（`svelte_language_server.py` + `ls.py`）：新增钩子 `SolidLanguageServer.can_open_in_ls(buffer)`（基类 True）+ `LSPFileBuffer._open_in_ls` 前置检查；svelte 覆写 `return not _is_ts_file(buffer.uri)`；TS/JS 的 references 改为「伴生 TS + `$/getFileReferences` 文件级」两路，不再走主会话符号级引用。
- 我方落点：
  - `crates/ls-adapters/src/svelte.rs`：`MAIN_LANGUAGE_IDS`（≈L104-113，主会话 ts/tsx/mts/cts/js/jsx/mjs/cjs → languageId 表）+ `on_session_ready` 里 `session.set_language_id_for_extensions(MAIN_LANGUAGE_IDS)`（≈L378）+ 伴生表 `COMPANION_LANGUAGE_IDS`（≈L88）+ 单测 `svelte_tsx_jsx_use_react_language_ids_in_both_sessions`（≈L490-500）+ `supports_implementation()=false`（≈L445）+ `semantic_session`（≈L330）。
  - `crates/lsp-core/src/session.rs`：`set_language_id_for_extensions`（≈L876）+ `language_id_for`（≈L891）+ 字段 `language_by_ext`（≈L430）。
  - `crates/lsp-core/src/docsync.rs`：`ensure_open`（≈L159）—— `Snap::Missing` 分支发 `didOpen`（≈L228-250）。
- **影响面事实（§0.5 修正 #3）**：`.ts` 默认路由是 TypeScript；只有显式 `--lang svelte` 时 ts/js 才落到主 svelte 会话。references 已纯伴生路由。
- 设计（**本切片交付的机制**）：
  1. `lsp-core` 新增 **session 级 open filter**：
     ```rust
     /// didOpen 前置判定：返回 false = 本会话拒绝打开该文档（不 didOpen、不进 buffers）。
     /// ↖ mirror: ls.py@0e3fdc7a `SolidLanguageServer.can_open_in_ls` + `LSPFileBuffer._open_in_ls`
     pub fn set_open_filter(&self, f: Option<Arc<dyn Fn(&Path) -> bool + Send + Sync>>);
     ```
     存 `Mutex<Option<Arc<dyn Fn(&Path)->bool + Send + Sync>>>`（**叶锁**：临界区只 clone Arc，不 await）。
  2. `docsync::ensure_open` 在 `Snap::Missing`（首次）分支**发 didOpen 之前**查 filter：拒绝 → 返回**新错误变体** `CoreError::OpenRejected { path, reason }`（`thiserror`，`crates/lsp-core/src/error.rs`）—— **不**插 buffer、**不**发 didOpen、**不** panic。已打开的 buffer（`Snap::Present`）**不**受 filter 影响（避免把已同步文档变成半状态）。
  3. `svelte.rs`：`on_session_ready` 里**删除** `session.set_language_id_for_extensions(MAIN_LANGUAGE_IDS)`，改为
     ```rust
     session.set_open_filter(Some(Arc::new(|p: &Path| !is_ts_like_path(p))));
     ```
     `MAIN_LANGUAGE_IDS` 常量**保留但标注作废**（或删除 + 单测改写）——按「删除优先」原则：**删除常量 + 改写单测**（`svelte_tsx_jsx_use_react_language_ids_in_both_sessions` 只保留伴生表断言），并在 `svelte.rs` 头注释的 Δ 段追加：
     ```rust
     //! - `MAIN_LANGUAGE_IDS`（wave3 镜像 @abb0a0f0 + @0a86d3ec）**已被上游 0e3fdc7a 取代**：
     //!   主 svelteserver 不得打开 ts/js 文档（会 invalidate export snapshot），改为 open filter 拒绝。
     ```
  4. **wire 决策（拍板项 P2）**：`CoreError::OpenRejected` 在 supervisor 的 wire 映射 —— 建议复用 `BAD_ARGS`（非 retryable，文案指路「用 `--lang typescript` 或走伴生会话」）。**本切片只加 `CoreError` 变体 + lsp-core 行为**；supervisor 侧映射若需新增，按 B 车道另派（默认：现有 `ToolError::Core` 兜底会把它变成 `INTERNAL`——**不可接受**，故本切片必须在回执写明「supervisor 映射待 B 车道补」，PM 决定是并入 B3 还是新立切片）。
  5. **ADR**：新建 `docs/adr/0014-session-open-filter.md`（背景 = 上游 `can_open_in_ls`；决策 = session 级 filter + `OpenRejected` 错误；后果 = 未映射 wire 前会落 INTERNAL，故必须同波补映射；备选 = 全工具伴生路由（成本高，见拍板 P1））。
- 踩坑：① filter 闭包**不得持 `Arc<Session>`**（Arc 环）；② `ensure_open` 是乐观读协议（锁内快照 → 锁外读盘 → 锁内复查），filter 检查必须放在**锁内落账之前**且不引入 await；③ `evict_lru_idle_locked` / `FILE_BUFFER_CAPACITY` 逻辑不受影响；④ 伴生会话**不**设 filter（它就该吃 ts/js + svelte）；⑤ 别把 `.svelte` 自身误判成 ts-like（`is_ts_like_path` 只认 `ts/tsx/mts/cts/js/jsx/mjs/cjs`，与 `ref_tools.rs:250-262` 的 `is_ts_like` 同源 —— 复用同一判定，禁复制第二份）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/lsp-core/tests/` 加 `open_filter.rs`：
  ```rust
  #[tokio::test]
  async fn open_filter_rejects_first_open_and_keeps_buffer_table_clean() {
      let session = /* 复用 tests/docsync.rs 的 mock_ls 起会话形态 */;
      session.set_open_filter(Some(Arc::new(|p| p.extension().is_none_or(|e| e != "ts"))));
      let err = session.ensure_open(&ts_file).await.unwrap_err();
      assert!(matches!(err, CoreError::OpenRejected { .. }));
      // 拒绝后 buffers 表里没有该 uri（用 session.content_version_of(&ts_file) == None 断言）
      assert!(session.content_version_of(&ts_file).is_none());
      // 非 ts 文件照常打开
      assert!(session.ensure_open(&svelte_file).await.is_ok());
  }
  #[tokio::test]
  async fn open_filter_does_not_affect_already_open_buffers() { /* 先打开再设 filter → 仍可复用 */ }
  ```
- [ ] Step 2（红）：`cargo test -p lsp-core open_filter` → FAIL。
- [ ] Step 3（绿）：实现 `set_open_filter` + `ensure_open` 检查 + `CoreError::OpenRejected`（`error.rs`，`thiserror`，`#[error("...")]` 文案含 path 与 reason）。
- [ ] Step 4（绿）：`cargo test -p lsp-core` 全绿（**零回归**：`docsync.rs` 9 个测试都在跑 `ensure_open`）。
- [ ] Step 5：`svelte.rs` 改写（删 `MAIN_LANGUAGE_IDS` + 设 filter + 头注释 + 单测改写）；`cargo test -p ls-adapters svelte` 全绿。
- [ ] Step 6：写 `docs/adr/0014-session-open-filter.md`。
- [ ] Step 7：`cargo fmt` / `cargo clippy -p lsp-core -p ls-adapters --all-targets -- -D warnings`；提交。

**验收**
- VERIFY-A：`cargo test -p lsp-core` 全绿且含 `open_filter`；`cargo test -p ls-adapters` 全绿；`serena-cli search "MAIN_LANGUAGE_IDS" --project D:/Project/serena-rust` 命中数 = 0（常量已删）。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → 在 svelte fixture 上：
  1. `serena-cli overview src/App.svelte --project <f>` → ok（.svelte 正常）；
  2. `serena-cli overview src/lib.ts --project <f> --lang svelte` → **必须 `ok:false`** 且错误文案含「svelte 主会话拒绝打开 ts/js」+ 指路（**不得**静默返空数组）；
  3. `serena-cli refs src/lib.ts <line> <col> --project <f> --lang svelte` → 走伴生，**返回非空**（伴生路由未受影响）。

**非目标**：不做「全工具伴生路由」（拍板 P1）；不抄 `$/getFileReferences` / `$/getComponentReferences`（`svelte.rs` 头注释已记为 Δ 未抄项，保持）；不改 `supports_implementation`；不改 astro/vue/angular。

**出处**：报告 §5-4 + §3.4(c)；上游 `0e3fdc7a`；§0.5 修正 #3。

**环境**：`cargo`；VERIFY-B 需 daemon（独占）+ svelte 门（基线 24 已装）。

**规范引用**：`CLAUDE.md` §3.2（锚作废标注）、§3.3（thiserror 新变体）、§3.7（ADR）；`docs/constitution.md` §3.1、§7.1（**新增 `Mutex<Option<Arc<dyn Fn>>>` 必须登记 §7.1 表**）；`ARCHITECTURE.md` §3.4、§5；ADR-0002（adapter trait）。

**输出格式**：首行结论 + `VERDICT`；测试真实输出；`CoreError::OpenRejected` 落点；**wire 映射待办声明**；ADR 路径；side-effects；**工具体验反馈段（必填）**。

---

### A6 · §5-7 shebang 路由重写（P1）

**目标**：`by_shebang` 按上游语义重写（修我方两处解析 bug），无扩展名脚本按解释器正确路由。

**上下文**
- 上游 `5eb24d66`（`ls_config.py`）：`FilenameMatcher` 拆 `is_relevant_filename`（只看名字，永不读盘）/ `is_relevant_file`（可读盘）；新增 `shebang_interpreters`：`env`/`-S`/`VAR=val` 过滤、解释器去版本后缀（`python3.12`→`python`）、mtime 缓存判定；python / ruby(×2) / perl / shell 五处 matcher 声明解释器。
- 我方落点：`crates/ls-registry/src/file_detect.rs` `by_shebang`（≈L45-67）+ `detect_language`（≈L90-100，读首行）。
- 我方两处 bug（报告 §5-7）：① 取**最后一个** token（`tokens.next_back()`）→ `#!/usr/bin/env -S python3 -u` 得到 `-u` → None；② 版本剥离只 `trim_end_matches(数字)` → `python3.12` → `python3.` → 不命中；③ `ruby` / `perl` 显式返 None。
- 踩坑：① **不要**把「发现侧」（`supervisor/src/lang_evidence.rs` 的 `scan_root` / repo-map / symbol-tree 只认扩展名）接进来 —— 那是另一个切片级改动（会改 repo-map 扫描成本），本轮不做（见非目标）；② 只读首行且 ≤256 字节（防大文件 IO）；③ 不加 mtime 缓存（YAGNI：仅无扩展名文件才读盘，量级可忽略；若 D2 基准显示 IO 热点再加）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`file_detect.rs` 的 `mod tests` 加：
  ```rust
  #[test]
  fn shebang_env_s_and_assignments_resolve_interpreter() {
      assert_eq!(by_shebang("#!/usr/bin/env -S python3 -u"), Some(LanguageId::Python));
      assert_eq!(by_shebang("#!/usr/bin/env FOO=1 python3"), Some(LanguageId::Python));
      assert_eq!(by_shebang("#!/usr/bin/python3.12"), Some(LanguageId::Python));
      assert_eq!(by_shebang("#!/bin/bash"), Some(LanguageId::Bash));
      assert_eq!(by_shebang("#!/usr/bin/env ruby"), Some(LanguageId::Ruby));
      assert_eq!(by_shebang("#!/usr/bin/perl"), Some(LanguageId::Perl));
  }
  #[test]
  fn shebang_unknown_and_malformed_stay_none() {
      assert_eq!(by_shebang("#!/usr/bin/env -S"), None);
      assert_eq!(by_shebang("#!"), None);
      assert_eq!(by_shebang("#!/usr/bin/env node"), None);   // 未声明解释器 → 不猜
  }
  #[test]
  fn version_suffix_strip_does_not_eat_dotted_names() {
      assert_eq!(by_shebang("#!/usr/bin/env node.js"), None);  // 尾部非数字/点 → 不剥
  }
  ```
  （`LanguageId::Ruby` / `Perl` 是否存在以 `ls-adapters/src/lib.rs` 枚举为准 —— 开工先 read 确认；若无 `Perl` 变体则该断言改为 `None` 并在回执说明。）
- [ ] Step 2（红）：`cargo test -p ls-registry file_detect` → FAIL。
- [ ] Step 3（绿）：重写 `by_shebang`：
  ```rust
  /// ↖ mirror: ls_config.py@5eb24d66 —— 解释器 = `env` 之后第一个既非选项（非 `-` 开头）
  /// 也非赋值（不含 `=`）的 token；basename 后剥 `.exe/.bat/.cmd` 与尾部 `[0-9.]+`。
  fn by_shebang(hebang: &str) -> Option<LanguageId> {
      let line = hebang.trim_start_matches("#!").trim();
      let mut tokens = line.split_whitespace();
      let first = tokens.next()?;
      let interp_raw = if basename(first) == "env" {
          tokens.find(|t| !t.starts_with('-') && !t.contains('='))?
      } else {
          first
      };
      let base = basename(interp_raw);
      let base = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".bat"))
          .or_else(|| base.strip_suffix(".cmd")).unwrap_or(base);
      let interp = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
      match interp { "python" | "pypy" => Some(LanguageId::Python), "ruby" => Some(LanguageId::Ruby),
                     "perl" => Some(LanguageId::Perl), "sh" | "bash" | "zsh" => Some(LanguageId::Bash),
                     _ => None }
  }
  ```
  （`basename` = `rsplit(['/', '\\']).next()`；保留既有 `.exe/.bat/.cmd` 剥离。）
- [ ] Step 4（绿）：`cargo test -p ls-registry` 全绿。
- [ ] Step 5：确认 `detect_language` 只读首行 ≤256B（若当前 `read_to_string` 全文 → 改为 `File::open + take(256)` 读首行）；fmt/clippy；提交。

**验收**
- VERIFY-A：`cargo test -p ls-registry file_detect` 全绿（新测试名出现）；`cargo test -p ls-registry` 全绿。
- VERIFY-B（真机，幂等）：`%TEMP%` 造两个无扩展名脚本 `tool`（`#!/usr/bin/env -S python3 -u` + `def f(): return 1`）与 `tool2`（`#!/bin/bash` + `f() { echo 1; }`）→ `serena-cli overview tool --project <dir>` 返回 Python 符号（**改前会 BAD_ARGS/unsupported**）；`overview tool2` 返回 bash 符号。

**非目标**：不改发现侧（`lang_evidence::scan_root` / repo-map / symbol-tree）；不加 mtime 缓存；不新增语言门（node/deno 等未声明解释器一律 None）；不改 `by_filename`。

**出处**：报告 §5-7；上游 `5eb24d66`。

**环境**：`cargo`；VERIFY-B 需 daemon + python/bash 门（基线已装）。

**规范引用**：`CLAUDE.md` §3.4；`docs/constitution.md` §1.3、§6.1。

**输出格式**：首行结论 + `VERDICT`；测试真实输出；`detect_language` 是否已限 256B 的复核结果；side-effects；**工具体验反馈段（必填）**。

---

### A7 · §5-10 php Windows 默认门 + §3.4(b) 5 锚 + §3.4(d) 版本/事实注释（**拍板门 P3/P5/P6**）

**目标**：Windows 上 `php` 默认门不再落在上游判定不可用的 Phpactor；顺带修 5 条不存在的锚文件名、推进 pyrefly 版本 pin、记录 bsl/phpactor/ruby 的上游事实。

**上下文**
- 上游 `fd91b165`（`phpactor.py` docstring，**MIT 区可读**）：「On Windows, Phpactor's indexer does not deliver: it announces "Indexing workspace" and then makes no progress at all (measured on the Windows CI runners: no progress report and an empty index 600s in, where the same workspace takes ~9s elsewhere). Cross-file queries there return nothing once `indexing_timeout` expires … Prefer Intelephense or PHPantom on Windows.」
- 我方现状：
  - `crates/ls-adapters/src/lib.rs`：`LanguageId::Php` doc（≈L149-157，明写「语言路由 `php` 归 phpactor」）、`from_str_opt`（≈L418-420，`"php" | "intelephense" => Some(Self::Php)`）、5 条待修锚（≈L170 `sourcekit_ls.py`→`sourcekit_lsp.py`；≈L258 `clojure_language_server.py`→`clojure_lsp.py`；≈L271 `systemverilog.py`→`systemverilog_server.py`；≈L273 `latex_language_server.py`→`texlab_language_server.py`；≈L281 `hlsl.py`→`hlsl_language_server.py`）。
  - `crates/ls-registry/src/config.rs`：`table_hit`（≈L246-259，**HashMap `.find()` → 多条目同 `languages` 时命中顺序不确定**）、`merged_hit`（≈L285）、`spec_for`（≈L301）。
  - `crates/ls-registry/src/lib.rs`：`lsp_language_id`（≈L565，`"intelephense" => "php"` 已就绪）、`adapter_for`（≈L392，`LanguageId::Php => return None` → 走 `ensure_launch`）。
  - `crates/ls-registry/servers.toml`：`[servers.phpactor]`（≈L918-937，含 5 平台 URL + sha256）、`[servers.intelephense]`（≈L1198-1207，`languages = ["intelephense"]`）、`[servers.phpantom]`（≈L946）、`[servers.devsense_php]`（≈L1209）、`[servers.bsl]`（≈L360-379，`version = "0.29.0"` + 5 平台 sha256）、`[servers.ruby_lsp]`（≈L1514-1521，`extensions = [".rb"]`）、`[servers.python_pyrefly]`（**开工 grep 确认是否有 uvx version pin**）。
  - `crates/ls-adapters/src/pyrefly_server.rs`：`PYREFLY_VERSION = "1.2.0"`（≈L50）。
- **拍板 P3（默认动作）**：在 `config.rs` 的 `table_hit` **之前**加显式平台别名（**禁**给 intelephense 加 `languages=["php"]`）：
  ```rust
  /// Windows 上 `php` 默认门改指 intelephense。
  /// ↖ mirror: phpactor.py@fd91b165 —— Windows 上 Phpactor indexer 不出进度、600s 仍空索引，
  /// 跨文件查询全空；上游建议 Windows 用 Intelephense / PHPantom。
  /// Δ 仅改语言名 → 条目 id 的默认解析；`--lang phpactor` / `ls-use phpactor <path>` 显式路由不变。
  fn platform_lang_alias(lang_or_id: &str) -> Option<&'static str> {
      if cfg!(windows) && lang_or_id.eq_ignore_ascii_case("php") { Some("intelephense") } else { None }
  }
  ```
  在 `table_hit` / `merged_hit` 入口先 `let key = platform_lang_alias(lang_or_id).unwrap_or(lang_or_id);`。**必须**同时验证：`spec_source("php")`、`spec_for("php")`、`ensure_launch("php", ...)`、`doctor`/`install`/`ls-list` 的显示口径一致（否则 doctor 报 phpactor ok 但实际拉 intelephense）。备选（PM 可改选）：全平台切 intelephense / 只加 doctor 警告不改路由。
- **拍板 P5（bsl）**：默认**不升级**（`0.29.0` → `1.0.7` 需重算 5 平台 sha256 + 上游改用 hash DB + 新增 allowed_hosts），只在 `[servers.bsl]` 加注释记录上游事实与升级前置。
- **拍板 P6（ruby `.erb`）**：默认**不收** `.erb`（我方 `.erb` 不路由；收则需 `extensions` + `lsp_language_id` erb 映射），只加注释指向 `7a2d4fb4`。
- 踩坑：① servers.toml 是**编译期内嵌**（`include_str!`）→ 改完必须 `cargo build` 才生效，且**所有** `ls-registry` 单测会重新解析；② 改 `languages` 会影响 `servers_toml_coverage.rs` 的对账测试（`crates/ls-registry/tests/servers_toml_coverage.rs`）→ 若改条目字段必须同步该测试；③ pyrefly 版本在**两处**（Rust const + servers.toml uvx 段，若存在）必须同改，否则 `install` 装的版本与 adapter 启动的版本不一致。

**实施步骤**
- [ ] Step 1：read `config.rs` 的 `table_hit` / `merged_hit` / `spec_for` / `ensure_launch` + `ls-registry/src/lib.rs` 的 `adapter_for` / `lsp_language_id` + `tests/servers_toml_coverage.rs`，确认别名注入点与对账测试面。
- [ ] Step 2：加 `platform_lang_alias` + 注入；补单测：
  ```rust
  #[test]
  fn windows_php_default_resolves_to_intelephense() {
      let (id, _) = spec_for("php").expect("php 必须可解析");
      if cfg!(windows) { assert_eq!(id, "intelephense"); } else { assert_eq!(id, "phpactor"); }
      assert_eq!(spec_for("phpactor").map(|(i, _)| i), Some("phpactor"), "显式 id 路由不变");
  }
  ```
  （`spec_for` 走 merged 表，测试需考虑 external 表为空；按现有测试的写法对齐。）
- [ ] Step 3：修 5 条锚（`ls-adapters/src/lib.rs`）—— 只改注释文本，**逐条 read 复核行号**；新锚文本用报告 §3.4(b) 给出的真实文件名 + 保留原 sha。
- [ ] Step 4：pyrefly `1.2.0` → `1.5.3`（`pyrefly_server.rs:50` + servers.toml 对应 uvx 段，若存在），注释 `↖ mirror: pyrefly_server.py@4ae5e870`。
- [ ] Step 5：servers.toml 加三段事实注释（phpactor Windows 不可用 / bsl 上游已 1.0.7 + 升级前置 / ruby `.erb` 上游 `7a2d4fb4` 未收）。
- [ ] Step 6：`cargo test -p ls-registry` + `cargo test -p ls-adapters` 全绿；fmt/clippy；提交。

**验收**
- VERIFY-A：`cargo test -p ls-registry` 全绿（含新 `windows_php_default_resolves_to_intelephense`）；`cargo test -p ls-adapters` 全绿；`serena-cli search "sourcekit_ls.py" --project D:/Project/serena-rust` 命中数 = 0（5 条坏锚全清）。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → `serena-cli doctor --json` 中 php 相关条目来源显示 intelephense（Windows）；`serena-cli ls-list` 显示 `phpactor` 仍可按 id 显式路由。

**非目标**：不升级 bsl（拍板 P5）；不收 `.erb`（拍板 P6）；不改 `EXT_TABLE`；不动 trait 签名；不装 intelephense（装归 D1）。

**出处**：报告 §5-10 + §3.4(b)(d)；上游 `fd91b165` / `4ae5e870` / `97bf527a` / `7a2d4fb4`；§0.5 修正 #5。

**环境**：`cargo`；VERIFY-B 需 daemon；intelephense 可能未装（基线 19 缺失含 intelephense）→ VERIFY-B 只断言路由/来源，不要求 LS 真能启动（未装时 doctor 报 miss 属预期）。

**规范引用**：`CLAUDE.md` §3.2（锚）、§3.5（依赖/配置）、§3.7；`docs/constitution.md` §5.1（配置分层）、§5.2（env 清单：新增 env 必须改表）、§6.1；ADR-0009（配置三层）。

**输出格式**：首行结论（含 P3/P5/P6 实际采用的拍板值）+ `VERDICT`；测试输出；5 条锚改前改后对照；side-effects；**工具体验反馈段（必填）**。

---

## 3. Lane B 切片契约（supervisor 车道，**每波恰好一个 owner**）

> 所有 B 切片共享 `crates/supervisor/src/lib.rs`（18341 行）。**开工第一件事**：`read` 本切片契约点名的行号区间（行号会随前序 B 切片漂移），用 `serena-cli search` 重新定位符号，**不要相信旧行号**。

### B1 · §5-2 rename 跨文件就绪等待（P0）

**目标**：`rename-symbol` 在 `ensure_open` 之后、`prepareRename`/`rename` 之前插入跨文件索引等待（与 references 同等对待），消除「项目加载期由 syntax server 应答 → 只改定义处仍报成功」的静默半改。

**上下文**
- 上游 `40911d1a`（`ls.py`，+4 行）：`request_rename_symbol_edit` 补 `_pre_open_for_cross_file_references()` + `_wait_for_cross_file_references_if_needed()`；commit 正文「a rename edits every reference, so it needs the same cross-file readiness as a references request」。
- 我方落点：`crates/supervisor/src/lib.rs` `tool_rename_symbol`（≈L5707-5790）：已有 `adapter.wait_for_index(&session, &path, INDEX_WAIT_TIMEOUT)`（通用索引等待，超时 warn 放行，≈L5735-5750）但**未调** `wait_for_cross_file_index`；references 侧先例在 `ref_tools.rs:96-105`（`adapter.wait_for_cross_file_index(session).await` + `adapter.pre_references(session, file).await`）。
- trait 签名：`ls-adapters/src/lib.rs:933` `async fn wait_for_cross_file_index(&self, _session: &std::sync::Arc<lsp_core::session::Session>)`（默认空实现；typescript / svelte / astro / angular / scala 覆写）。`tool_rename_symbol` 里 `session` 是 `Arc<Session>` ✓。
- 已有事后对账（`string_literal_hits` 文本层残留扫描，bd d66s）**保留** —— 那是检测，本切片加的是预防。
- 踩坑：① **只加 `wait_for_cross_file_index`，不加 `pre_references`**（后者是 references 专属钩子，nextflow 的 workspace flush 语义与 rename 无关；扩散到写路径属越界）；② TS 家族的实现会先查 `ts_crash::take_crash` 并可能 `session.shutdown()` → rename 随后会在死会话上失败（**可见失败，正确行为**，不要吞）；③ 等待失败/超时不阻断（trait 契约已是 warn 后放行）。

**实施步骤**
- [ ] Step 1：read `tool_rename_symbol` 全函数（≈L5707-5800）+ `ref_tools.rs:80-125`（`fetch_references` 的位次）。
- [ ] Step 2：在 `wait_for_index` 块之后、`write_gate::acquire("rename-symbol")` 之前插入：
  ```rust
  // ↖ mirror: ls.py@40911d1a —— rename 改的是「所有引用」，必须与 references 同等对待跨文件
  // 就绪；否则项目加载期由 syntax server 应答（只知已打开文件）→ 只改定义处仍报成功。
  // 位次：ensure_open 之后、prepareRename/rename 之前（同 references）。
  if let Some(adapter) = ls_registry::adapter_for(lang.as_str()) {
      adapter.wait_for_cross_file_index(&session).await;
  }
  ```
- [ ] Step 3：加一个**可测的静态护栏**（`crates/supervisor/tests/` 新文件 `rename_cross_file_wait.rs`）：用 `include_str!("../src/lib.rs")` + 文本断言会过脆 —— 改为**行为单测**更稳：若 supervisor 已有可注入 adapter 的测试夹具（先 grep `tests/` 里 `pre_references_wiring.rs` 的做法，`crates/supervisor/tests/pre_references_wiring.rs:104` 有 `pre_references_flush_precedes_references_request`）→ **照它的形态**写 `rename_waits_for_cross_file_index_before_prepare_rename`；若该夹具只覆盖 references，则在回执说明并降级为「静态断言 + 波次真机 e2e」。
- [ ] Step 4：`cargo test -p supervisor` 全绿；fmt/clippy（`-p supervisor`）；提交。

**验收**
- VERIFY-A：`cargo test -p supervisor` 全绿；`serena-cli search "wait_for_cross_file_index" --project D:/Project/serena-rust` 在 `crates/supervisor/src/lib.rs` 的命中数 **≥2**（references 之外新增 rename 一处）。
- VERIFY-B（真机，幂等，需 daemon 独占）：`serena-cli stop-all` → `cargo build` → TS fixture（C2 的 `typescript` fixture：跨文件 `Shape`/`Box`）→ **冷启动后立即**（不等语义就绪）`serena-cli rename-symbol src/box.ts <line> <col> --to Box2 --project <f>` → 断言：(a) 返回 ok；(b) `serena-cli search "Box" --project <f>` 在 `src/index.ts` 中**零残留**（跨文件引用被改）；(c) 改前对照：临时 `git stash`/回滚后用旧二进制复现「只改定义处」现象（**可选**，PM 决定是否要求对照）。

**非目标**：不加 `pre_references`；不改 `wait_for_index` 现有逻辑；不改 `string_literal_hits` 对账；不改 rename 错误分类（`rename_error_reclassified`）。

**出处**：报告 §5-2；上游 `40911d1a`。

**环境**：`cargo`；VERIFY-B 需 daemon + typescript 门。

**规范引用**：`CLAUDE.md` §3.3、§3.4、§3.8；`docs/constitution.md` §6.4、§7.1；ADR-0004（写门）、ADR-0013（歧义符号）。

**输出格式**：首行结论 + `VERDICT`；改动落点行号；测试真实输出；VERIFY-B 真实输出；side-effects；**工具体验反馈段（必填）**。

---

### B2 · §5-3 后半：type-hierarchy 三工具（P0）

**目标**：`type-hierarchy` 的 prepare/supertypes/subtypes 三件套：① `-32601 MethodNotFound` 不再裸穿成 `Rpc` 错误；② supertypes/subtypes 结果过滤**仓库外条目**（标准库/已装包；Windows 跨盘不能抛）与 ignore 路径；③ 按 `(path,line,col,kind)` 去重。

**上下文**
- 上游 `4484201f`：`MethodNotFound(-32601)` → 视为「这里没有层级」返空（`log.info` 而非 raise）；过滤仓库外条目（`Path(abs).is_relative_to(repository_root)` + `os.path.isfile`；Windows 跨盘 `commonpath` 会抛 → 上游用 `is_relative_to`）；按 (path,line,col,kind) 去重。
- 我方落点：`crates/supervisor/src/lib.rs` `tool_type_hierarchy_prepare`（≈L2889）/ `tool_type_hierarchy_supertypes`（≈L2916）/ `tool_type_hierarchy_subtypes`（≈L2935）—— 三个都是原始透传（`session.request(...)` → `parse_lsp_items(raw, "type-hierarchy:*")`），**无 -32601 处理、无过滤、无去重**；dispatch 在 ≈L9455/9469。
- 先例：`tool_workspace_diagnostic`（≈L3030-3045）把 `-32601` 转 `ToolError::BadArgs` 带指路文案；`parse_lsp_items` 返回 `(parsed, _degraded)`（当前 `_degraded` 被丢弃）。
- **wire 约束（拍板项 P4）**：三个工具当前返回 `Vec<TypeHierarchyItem>`（裸数组）→ **无法携带 `degraded`/`warning` 字段**。默认动作（最小、不动 wire）：
  - `-32601` → `ToolError::BadArgs { detail: "type-hierarchy: LS `<lang>` does not implement typeHierarchy (MethodNotFound); no hierarchy known here" }`（对齐 workspace-diagnostic 先例，**不**静默返空 —— 空数组无法区分「无层级」与「不支持」）；
  - 仓库外条目 → **静默过滤**（正确性修复，不进 wire）；
  - 去重 → 静默。
  - 若 PM 选「返空 + degraded 标注」：需把返回改成对象形态（`{items, degraded, warning}`）→ **wire 变更** → 必须同步 `docs/rpc-catalog.json` + `crates/supervisor/src/catalog.rs`（双源）+ `docs/api/contract.md` + CHANGELOG（PM 落）。
- 过滤实现要点：
  - root 用 `dunce::canonicalize(root)`；条目 uri → `uri_to_path`（既有 helper，percent-decode）→ `strip_prefix(canon_root)` 失败即**仓库外**（**不要**用 `commonpath`，Windows 跨盘会抛）。
  - ignore 路径：复用既有 ignore 判定（开工 grep `ignore` crate 用法 / `filtered_walker` / `path_guard`，**不要新引依赖**；若只有目录级 walker 无单文件判定，则本轮只做「仓库外 + 非文件」两条，ignore 过滤列为已知边界写进回执）。
  - `supertypes/subtypes` 当前用 `resolve_lang_for_file(file_path_from_uri(item_str))` 决定 lang —— 仓库外 item 会在这里就 `BadArgs`；过滤必须发生在**解析 lang 之前**（否则仓库外条目仍会报错）。
- 踩坑：① `TypeHierarchyItem` 的 `uri` 是 `lsp_types::Uri`；② 去重键用 `(uri 归一小写, range.start.line, range.start.character, kind)`（Windows uri 大小写双重身份教训）；③ 不要给 `prepare` 加仓库外过滤（prepare 的输出是后续调用的**输入**，过滤会打断链路）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/supervisor/tests/type_hierarchy.rs`（新）写三个纯函数级测试（把过滤/去重抽成可测纯函数）：
  ```rust
  #[test] fn out_of_repo_items_are_filtered_including_other_drive() { /* root=D:/proj, item=E:/sdk/x.rs + /usr/lib/y.rs → 空 */ }
  #[test] fn duplicate_items_collapse_by_path_line_col_kind() { /* 同一条目出现两次 → 1 */ }
  #[test] fn in_repo_items_survive() { /* root 内条目保留 */ }
  ```
  + 一个 `-32601` 映射测试（若 `ToolError` 可直接构造 `CoreError::Rpc{code:-32601,..}` 走映射函数 → 断言 `BadArgs` 文案含 `MethodNotFound`）。
- [ ] Step 2（红）：`cargo test -p supervisor type_hierarchy` → FAIL。
- [ ] Step 3（绿）：在 `lib.rs` 抽两个纯函数（放 `tools/` 或 `lib.rs` 私有区）：
  ```rust
  /// type-hierarchy 结果过滤：仓库外 / 非文件条目丢弃 + (uri,line,col,kind) 去重。
  /// ↖ mirror: ls.py@4484201f（Windows 跨盘用 strip_prefix 判空，不用 commonpath）
  fn filter_type_hierarchy_items(root: &Path, items: Vec<lsp_types::TypeHierarchyItem>) -> Vec<lsp_types::TypeHierarchyItem>;
  /// -32601 → BadArgs（LS 不实现 typeHierarchy = 「这里没有层级」）。
  fn map_type_hierarchy_err(lang: &str, e: CoreError) -> ToolError;
  ```
  三工具接入：`supertypes`/`subtypes` 在 `resolve_lang_for_file` **之前**先 `filter_...`（用 item 的 uri 集合），`session.request` 的 `map_err(|e| map_type_hierarchy_err(lang, e))`。
- [ ] Step 4（绿）：`cargo test -p supervisor` 全绿。
- [ ] Step 5：fmt/clippy（`-p supervisor`）；提交。**CHANGELOG 条目文本写进回执**（PM 落）。

**验收**
- VERIFY-A：`cargo test -p supervisor type_hierarchy` 全绿（≥4 新测试）；`cargo test -p supervisor` 全绿。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → ① 对**不支持** typeHierarchy 的 LS（如 `bash` / `json`）跑 `serena-cli type-hierarchy <file> <line> <col> --project <f>` → 断言 `ok:false` + 文案含 `MethodNotFound`（**不是**裸 `rpc error -32601`）；② 对 rust fixture 的 `Widget` 跑 supertypes/subtypes → 断言结果**不含** `file:///rustc/...` / 其它盘路径条目。

**非目标**：不改 `prepare` 的过滤；不改 base capabilities（A1）；不改 wire 形态（除非 P4 改选）；不加 ignore 单文件判定依赖。

**出处**：报告 §5-3；上游 `4484201f`。

**环境**：`cargo`；VERIFY-B 需 daemon + rust/bash 门。

**规范引用**：`CLAUDE.md` §3.3、§3.6（wire 错误码）、§3.7；`docs/constitution.md` §2.1（契约双源）、§2.2（wire 稳定性）、§3.1；ADR-0005（HTTP 200 + ok:false）。

**输出格式**：首行结论（含 P4 采用值）+ `VERDICT`；测试输出；VERIFY-B 真实输出；CHANGELOG 条目文本；side-effects；**工具体验反馈段（必填）**。

---

### B3 · §5-6 后半：find-implementations 伴生路由 + `supports_implementation` 门（P0）

**目标**：`find-implementations` 与 references 走同一 per-file 语义路由（ts/js → 伴生），并在 LS 明确不支持时给出可操作错误而非裸 `-32601`。

**上下文**
- 现状（§0.5 修正 #1）：`tool_find_implementations`（`lib.rs`≈L4502-4528）直发**主会话** `textDocument/implementation`，无 `semantic_session_for_file`、无 `supports_implementation` 门；`supports_implementation` 在 supervisor/cli/daemon **零消费**。trait 实现已存在（`vue.rs:464` true / `svelte.rs:445` false / `typescript.rs:160` true / 14+ 家）。
- references 先例：`tool_refs_with_degrade`（≈L4557-4570）用 `self.semantic_session_for_file(root, file, lang.as_str()).await?`（`lib.rs:2423` 的 async 方法，内部走 `adapter.session_for_file(root, path, "textDocument/references")` + ts/js 伴生判断）；`ref_tools.rs:236-270` 是同名的**自由函数**版本（`semantic_session_for_file(session, root, file)`）。
- 决策规则（**固定**）：
  1. 先按 references 同款路由：`let session = self.semantic_session_for_file(root, file, lang.as_str()).await?;`（ts/js → 伴生；angular `.html` → `session_for_file` 需传方法名 `"textDocument/implementation"`，故**必须**让 `semantic_session_for_file` 接受 method 参数或在 B3 内新写一个 `semantic_session_for_method(root, file, lang, "textDocument/implementation")` —— **不要**复用硬编码 `"textDocument/references"` 的路径）。
  2. 路由后仍拿不到伴生且 `adapter.supports_implementation() == false` → `ToolError::BadArgs { detail: "find-implementations: LS `<id>` does not support textDocument/implementation; ..." }`（**不**发请求、**不**静默空）。
  3. 其它情况照发；若 LS 仍回 `-32601` → 同样转 `BadArgs`（复用 B2 的 `map_*_err` 形态，**DRY：抽一个通用 `map_method_not_found(lang, method, e)`**，B2/B3 共用 —— 若 B2 已落地则直接复用其函数；若 B3 先落地则由 B3 抽，B2 复用）。
- 踩坑：① `semantic_session_for_file`（lib.rs 方法）签名当前是 `(root, file, lang)` 且内部方法名硬编码 → 改签名前先 grep 全部调用点（`tool_refs_with_degrade` + `ref_tools.rs` 自由函数版是另一套，别混）；② 伴生会话的 `ensure_open` + `offset_encoding` 与主会话不同 → `lsp_position_from_byte(&path, file, line, col, session.offset_encoding())` 必须用**路由后**的 session（现有代码已是这个形态，保持）；③ 门放在**路由之后**（伴生 TS 支持 implementation，主 LS 不支持也无所谓）。

**实施步骤（TDD）**
- [ ] Step 1：read `tool_find_implementations`（≈L4502-4528）+ `semantic_session_for_file`（≈L2423-2475）+ `semantic_session_or_main`（≈L2475）+ `ref_tools.rs:236-270`。
- [ ] Step 2（红）：`crates/supervisor/tests/find_implementations.rs`（新）：
  ```rust
  #[test] fn unsupported_ls_returns_actionable_bad_args() { /* 构造 supports_implementation()==false 的场景 → BadArgs 文案含 does not support */ }
  #[test] fn ts_like_file_routes_to_companion() { /* 若有可注入 adapter 的夹具（照 pre_references_wiring.rs 形态） */ }
  ```
  若无法在不拉真 LS 的前提下注入 adapter，降级为「纯函数抽取 + 单测」：把「选会话 + 门判定」抽成
  ```rust
  fn implementation_gate(adapter: Option<&dyn LanguageServerAdapter>, has_companion: bool) -> Result<(), ToolError>
  ```
  单测它，`tool_find_implementations` 调它。回执说明取舍。
- [ ] Step 3（绿）：改 `tool_find_implementations`（路由 + 门 + `-32601` 映射）。
- [ ] Step 4：`cargo test -p supervisor` 全绿；fmt/clippy；提交 + CHANGELOG 文本进回执。

**验收**
- VERIFY-A：`cargo test -p supervisor find_implementations` 全绿；`serena-cli search "supports_implementation" --project D:/Project/serena-rust` 在 `crates/supervisor/src` 命中数 **≥1**（此前 0）。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → ① svelte fixture：`find-implementations src/lib.ts <line> <col> --project <f> --lang svelte` → 走伴生，**非空**；② bash fixture：`find-implementations main.sh 1 1 --project <f>` → `ok:false` + 可操作文案（不是裸 rpc error）。

**非目标**：不改 trait 定义（A 车道）；不改 references 路由；不改 `drop_self_reference`。

**出处**：报告 §5-6；§0.5 修正 #1；上游 `addcff04`（A3 已落地委派）。

**环境**：`cargo`；VERIFY-B 需 daemon + svelte/bash 门。

**规范引用**：`CLAUDE.md` §3.3、§3.6；`docs/constitution.md` §2.2、§3.1、§6.4；ADR-0002（adapter trait）。

**输出格式**：首行结论 + `VERDICT`；路由/门实现落点；测试输出；VERIFY-B 输出；CHANGELOG 文本；side-effects；**工具体验反馈段（必填）**。

---

### B4 · §5-8 符号缓存 prune + 相对路径分隔符归一（P1）

**目标**：全树遍历后清掉磁盘上已消失的符号缓存条目；缓存键的相对路径统一 `/` 分隔（Windows 侧 `a\b` 与 `a/b` 不再是两个键）。

**上下文**
- 上游 `3d1d7aaf`（`RelativePathCache.prune_stale_entries(valid_relative_paths)` + `request_full_symbol_tree` 遍历后 prune）/ `ed5c2b6a`（`_normalise_relative_path`：`os.sep` → `/`，含 load 时对旧键重写）。
- 我方落点：
  - `crates/supervisor/src/lib.rs`：`SymbolCacheKey = (PathBuf, String, Option<(SystemTime, u64)>, Option<String>)`（≈L480）、`doc_symbol_cache_key`（≈L508）、`find_symbol_cache_key`（≈L530，`ws?{query}` 前缀）、`symbol_cache_put_impl`（≈L591，容量闸门 + **空集跳过**）、`reconcile_symbol_cache_for_file`（P2-18h miss 路径对账）、`walk_root_signal` 注释「删除文件不推进 max —— 残留已知边界，重启 daemon 兜底」（≈L616）、`tool_symbol_tree`（≈L3650+，逐文件走 `tool_overview`）、`repo_map.rs`（主源 = `tool_symbol_tree`）。
  - `ref_tools.rs:347-361` `drop_self_reference` 的 `norm` 闭包（`to_string_lossy().to_lowercase().replace('\\', "/")`）是既有的归一范式。
- 设计要点：
  - **只归一 `file` 位（相对路径）**：`\` → `/`（全平台）；lowercase **仅 `cfg!(windows)`**（Linux 大小写敏感，lowercase 会撞键）。**root 位保持 canonical 真实大小写**（Windows 路径大小写双重身份教训：Key 保留真实大小写，身份归一下沉到比较）。
  - **prune 只在全量遍历未截断时执行**：`tool_symbol_tree` 有 `max_files` 保险丝（默认 200）与 `truncated` 标记 → `truncated == true` 时**必须跳过 prune**（否则会清掉未扫描文件的缓存 = 灾难性回归）。
  - prune 按 `(root, file)` 前缀匹配（key 含 mtime，不能按完整 key）：`cache.retain(|(r, f, _, _), _| !(same_root(r) && !discovered.contains(&normalise(f))))`；`same_root` 用既有 `key_root_identity`（≈L1195 用过）。
  - `find_symbol_cache_key` 的 `ws?{query}` 键**不参与** prune（无文件锚点）。
  - 更新 ≈L616 的「残留已知边界」注释（prune 后该边界仅在 `truncated` 场景残留）。
- 踩坑：① prune 与并发写：缓存是 `Mutex<HashMap>`，retain 在锁内做（微秒级，条目数有 `SYMBOL_CACHE_MAX_ENTRIES` 上限）——**不要**在锁内 stat 磁盘；② `discovered` 集合必须是**实际成功取到符号**的文件集（含空符号文件也算「存在」），不是「扫描到的候选集」；③ 归一后旧键（`a\b`）会自然失效（miss 重建），无需迁移逻辑（内存态缓存，重启即失）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/supervisor/tests/symbol_cache_prune.rs`（新；若已有 `symbol_cache*` 测试文件则加进去）：
  ```rust
  #[test] fn prune_removes_entries_for_deleted_files_only() { /* 造 3 条 (root,file) 缓存 → prune(discovered={a,b}) → c 消失，a/b 保留 */ }
  #[test] fn prune_is_noop_when_truncated() { /* truncated=true → 全部保留 */ }
  #[test] fn relative_path_key_normalises_backslash_and_windows_case() { /* doc_symbol_cache_key(root,"a\\b.rs",None) 与 ("a/b.rs",None) 在 windows 上同键；linux 上仅分隔符归一 */ }
  ```
  （测试需能构造 `Supervisor` 或直接测纯函数 —— 把 prune/归一抽成**自由函数** `fn prune_symbol_cache(cache: &mut HashMap<SymbolCacheKey, Vec<SymbolHit>>, root: &Path, discovered: &HashSet<String>)` 与 `fn normalise_rel_path(p: &str) -> String`，单测直接测它们。）
- [ ] Step 2（红）：`cargo test -p supervisor symbol_cache` → FAIL。
- [ ] Step 3（绿）：实现两个自由函数 + 在 `doc_symbol_cache_key` 用 `normalise_rel_path` + 在 `tool_symbol_tree`（未截断时）与 `repo_map` 遍历收尾处调 prune。
- [ ] Step 4（绿）：`cargo test -p supervisor` 全绿（**注意**既有缓存相关测试的键形态断言可能要跟着改 —— 允许改测试，但**禁止**放宽断言）。
- [ ] Step 5：fmt/clippy；提交 + CHANGELOG 文本进回执。

**验收**
- VERIFY-A：`cargo test -p supervisor symbol_cache` 全绿；`cargo test -p supervisor` 全绿。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → 造 fixture（3 个 `.ts` 文件互相引用）→ `serena-cli symbol-tree . --project <f>`（建缓存）→ 删掉 `c.ts` → 再 `symbol-tree .` → 断言响应中**不含** `c.ts` 的陈旧符号（改前会残留）；再 `serena-cli status`/invocation 日志确认无异常。

**非目标**：不做缓存落盘/迁移；不改 `find_symbol_cache_key` 的 `ws?` 语义；不改容量闸门（全清策略）；不引入 LRU。

**出处**：报告 §5-8；上游 `3d1d7aaf` / `ed5c2b6a`。

**环境**：`cargo`；VERIFY-B 需 daemon + typescript 门。

**规范引用**：`CLAUDE.md` §3.3、§3.4；`docs/constitution.md` §7.1（`symbol_cache` 已在表内，无需新增）、§6.1。

**输出格式**：首行结论 + `VERDICT`；两个自由函数签名；测试输出；VERIFY-B 输出；CHANGELOG 文本；side-effects；**工具体验反馈段（必填）**。

---

### B5 · §5-9 后半：range quirk 应用点（P1）

**目标**：把 A2 交付的 `symbol_quirks::fix_symbol_ranges(lang, symbols, content)` 接到**范围被消费/外露**的 7 个 documentSymbol 站点，使 TS const/let/var、jedi 装饰器、nixd 分号修正真正生效（且落在缓存写入之前）。

**上下文**
- A2 交付：`ls_adapters::symbol_quirks::fix_symbol_ranges(lang: &str, symbols: &mut [DocumentSymbol], content: &str)`（未覆盖语言恒等）。
- 7 个接线点（**开工逐个 read 复核行号**）：
  1. `lib.rs` `tool_overview_inner`（≈L3633）—— 缓存**写入前**（`tool_overview` 在外层 `symbol_cache_put`）；`flatten_symbols(resp, &uri, lang_str)` 之前对 `DocumentSymbolResponse::Nested(items)` 调 quirk。
  2. `lib.rs` `tool_containing_symbol`（≈L3909）—— `collect_containing_hits` 之前。
  3. `lib.rs` `tool_defining_symbol`（≈L3977）—— 同上。
  4. `lib.rs` `tool_symbol_body`（≈L5091）—— `find_symbol_range` / `symbol_fallback::collect_entries` 之前。
  5. `lib.rs` `tool_replace_body`（≈L5344，写门内）—— `symbol_fallback::resolve_exact_multi` 之前。
  6. `lib.rs` `tool_safe_delete_symbol`（≈L6023）—— 已有 fortran 特判（≈L6030-6036），**替换为统一分派**（DRY，勿留两套）。
  7. `edit_tools.rs` `locate_symbol`（≈L70）—— insert-text-before/after、replace-text-in-symbol、delete-text-in-symbol 共用。
- **不接**（只需名字/包含关系，修正无意义且徒增 IO）：`ref_tools.rs:148`（外层符号反查）、`warm.rs:116`（就绪探针）、`lib.rs:4388`（开工确认是什么；若是探针/预热则不接）。
- 读盘成本：quirk 需要源文件内容 → `std::fs::read_to_string(&path)`（safe-delete 已有先例：读盘失败 best-effort 放行）。**只在 lang 命中分派表时才读盘**（避免给所有 overview 加 IO）→ 需要一个 `symbol_quirks::needs_range_fix(lang) -> bool` 纯函数（A2 未交付则本切片在 `symbol_quirks.rs` 补一个 —— 但那是 A2 的文件！**冲突** → 规则：本切片若需该函数，写进 `lib.rs` 私有 helper `fn lang_needs_range_fix(lang: &str) -> bool { matches!(lang, "typescript"|"typescript_ls"|"javascript"|"jedi"|"nix"|"nixd"|"fortran") }`，并在回执提示 A2 可在下一轮把它下沉）。
- 踩坑：① 写门内的站点（5/6/7）**必须**在锁内、fresh documentSymbol 之后立刻应用（杜绝过期 range）；② 缓存写入前应用（站点 1）—— 否则缓存会持续返回未修正 range（上游 `fd473197` 的教训）；③ `DocumentSymbolResponse::Flat` 形态跳过；④ 读盘失败 → 原样放行（best-effort，同 fortran 先例）。

**实施步骤（TDD）**
- [ ] Step 1（红）：`crates/supervisor/tests/range_quirk.rs`（新）：对 `tool_replace_body` 的**纯函数切片**做单测 —— 若 `symbol_fallback::resolve_exact_multi` 可直接喂 `DocumentSymbolResponse`，则测「喂入 TS const 符号（未修正 range）→ 经 quirk → 解析出的 range 覆盖 `export const` 与尾分号」。若不便，测 `lang_needs_range_fix` + 一个「quirk 应用前后 `replace_body` 计算出的新文本」纯函数（把 body 切片计算抽成可测函数）。
- [ ] Step 2（红）：`cargo test -p supervisor range_quirk` → FAIL。
- [ ] Step 3（绿）：加私有 helper 并在 7 处接入：
  ```rust
  /// documentSymbol 响应经 per-LS range quirk 修正（写门/缓存写入前应用）。
  /// ↖ mirror: ls.py@fd473197 —— range 修正必须落在缓存写入之前，否则缓存持续返回未修正 range。
  fn apply_symbol_range_quirks(lang: &str, path: &Path, resp: &mut Option<DocumentSymbolResponse>) {
      if !lang_needs_range_fix(lang) { return; }
      let Some(DocumentSymbolResponse::Nested(items)) = resp.as_mut() else { return };
      let Ok(content) = std::fs::read_to_string(path) else { return };  // best-effort
      ls_adapters::symbol_quirks::fix_symbol_ranges(lang, items, &content);
  }
  ```
  站点 6 把既有 fortran 特判替换成这个调用。
- [ ] Step 4（绿）：`cargo test -p supervisor` 全绿（**注意** `crates/supervisor/tests/line_edit.rs` 锁定 safe-delete 的错误码与形态 —— 不得改其断言）。
- [ ] Step 5：fmt/clippy；提交 + CHANGELOG 文本进回执。

**验收**
- VERIFY-A：`cargo test -p supervisor range_quirk` 全绿；`cargo test -p supervisor` 全绿；`serena-cli search "fix_symbol_ranges" --project D:/Project/serena-rust` 在 `crates/supervisor/src` 命中数 ≥7（含 edit_tools.rs）。
- VERIFY-B（真机，幂等）：`serena-cli stop-all` → `cargo build` → TS fixture 里写 `export const twice = 1;` → `serena-cli replace-body src/index.ts twice --with "export const twice = 2;" --project <f>` → 断言：(a) 返回 ok；(b) 读回文件**没有** `export const export const`（#1956 症状）；(c) `serena-cli diagnostics src/index.ts --project <f>` 无语法错误。

**非目标**：不改 quirk 纯函数（A2）；不改 `symbol_fallback` 解析规则；不接 ref_tools/warm；不改缓存键（B4）。

**出处**：报告 §5-9 + §0.5 修正 #4；上游 `fe17776f` / `b393cbc7` / `fd473197` / `09b14b9b`。

**环境**：`cargo`；VERIFY-B 需 daemon + typescript 门。

**规范引用**：`CLAUDE.md` §3.3、§3.4；`docs/constitution.md` §6.1、§7.1；ADR-0004（写门）、ADR-0013（歧义符号守卫不得削弱）。

**输出格式**：首行结论 + `VERDICT`；7 处落点行号；测试输出；VERIFY-B 真实输出（含读回文件片段）；CHANGELOG 文本；side-effects；**工具体验反馈段（必填）**。

---

### B6 · §3.4(a) 7 条 GPL 锚改写（依赖 C1 裁决）

**目标**：按 `local/gpl-anchor-verdict.md` 的裁决，把 7 条指向 GPL 区文件的锚改成 MIT 侧锚或 `Δ` 标注；**只改注释**。

**上下文**
- 7 条锚位置：`edit_tools.rs:593 / 653 / 704`；`lib.rs:5995 / 6149 / 6215 / 6245`（行号会漂移 → 用 `serena-cli search "file_tools.py"` / `"symbol_tools.py"` 重新定位）。
- C1 裁决表已给出每条的「建议锚文本」或「Δ 自有设计（无 MIT 对应物）」。
- 已有 MIT 侧锚先例：`edit_tools.rs` 的 `end_line_col` → `↖ mirror: ls_utils.py@9554456 insert_text_at_position`。
- 踩坑：① **只改注释行**，不改任何代码（`git diff` 必须只有注释行）；② 锚文本里的 sha 用 C1 裁决表给出的那个（引入该行为的 commit sha），不要用基线 sha；③ 若裁决为「语义越界需重写」→ **本切片不动**，在回执上报 PM 另立切片。

**实施步骤**
- [ ] Step 1：读 `local/gpl-anchor-verdict.md`，列出 7 条的目标锚文本。
- [ ] Step 2：逐条改注释（`edit` 工具内容寻址，禁行号盲改）。
- [ ] Step 3：`git diff --stat` 确认只含 2 个文件且全是注释行（`git diff -U0 | grep -E "^[+-]" | grep -v "^[+-][+-]" | grep -v "mirror:"` 应为空）。
- [ ] Step 4：`cargo test -p supervisor` 全绿（注释改动不应影响，但**必须**跑，防 doc-test 断裂）；提交。

**验收**
- VERIFY-A：`serena-cli search "file_tools.py" --project D:/Project/serena-rust` 命中数 = 0；`serena-cli search "symbol_tools.py" --project D:/Project/serena-rust` 命中数 = 0；`cargo test -p supervisor` 全绿。
- VERIFY-B：`git diff HEAD~1 --stat` 只含 `crates/supervisor/src/{lib.rs,edit_tools.rs}` 且 `git diff HEAD~1 -U0 | grep -c "^[+-][^+-]"` 等于改动注释行数（无代码行）。

**非目标**：不改代码；不读 GPL 内容；不做法律判断。

**出处**：报告 §3.4(a)；C1 裁决表。

**环境**：`cargo`；无 daemon。

**规范引用**：`CLAUDE.md` §1（GPL 禁读）、§3.2（追溯约定）、§3.7。

**输出格式**：首行结论 + `VERDICT`；7 条改前/改后对照表；`git diff --stat`；side-effects；**工具体验反馈段（必填）**。

---

## 4. 波次验收（PM 在每波末执行）

每波末由 PM 串行执行（**禁与切片并行**）：

```bash
# 1) 门禁四命令（全量）
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -p lsp-core | grep -E "ls-adapters|ls-registry" && echo "VIOLATION" || echo "lsp-core 分层 OK"
cargo tree -p supervisor | grep -E "^axum" && echo "VIOLATION" || echo "supervisor 分层 OK"

# 2) 二进制身份三查（CLAUDE.md §3.9）
serena-cli stop-all
cargo build            # debug；Release 验收另走 cargo build --release + ./target/release/serena-cli.exe --help
Get-Command serena-cli | Select-Object Source   # PATH 上安装版可能仍是旧版 → 验收一律用绝对路径

# 3) 本波真机 e2e 清单（每波 ≤3 条，取自各切片 VERIFY-B）
# 4) CHANGELOG Unreleased 追加（用各切片回执里的条目文本）+ catalog 双源对账（若本波改了 wire）
# 5) 收尾 serena-cli stop-all
```

**波次 e2e 归属**：W1=A0 的 VERIFY-B；W2=B1；W3=B2；W4=B5；W5=B3 + A4；W6=B4 + A6；W7=A5 + B6（纯静态）；W8=A7。

---

## 5. 冷启动基准战役（D1-D5，全部代码切片落地后串行）

### 5.1 基线事实（PM 2026-12-31 实测，落 `local/doctor-installed.json`）

- **已装 24（可测）**：rust-analyzer · clangd · pyright · gopls · typescript-language-server · jdtls · csharp-ls · bash-language-server · vscode-json · vue-language-server · astro-ls · docker-langserver · yaml · vscode-html · vscode-css · sql · pgls · sqls-mysql · kotlin · marksman · powershell · nextflow · svelteserver · some-sass
- **缺失 19（本轮要装）**：metals · sourcekit-lsp · haskell · erlang_ls · crystalline · ocamllsp · gleam · qmlls · lean · dart · toml · terraform · cue · ansible · regal · deno · intelephense · lua · zls
- **运行时（doctor 已 ok）**：node v26.0.0 · npm 11.12.1 · uv/uvx 0.11.12 · dotnet 8.0.428 · java openjdk 25.0.4.1 · go · cargo 1.89.0 · rustup 1.29.0 · python 3.14.6；**gem 未装**（ruby 门不可用）。

### 5.2 达标判据（**建议值，PM 拍板 P9**）

| 档 | 判据 | 理由（锚点） |
|---|---|---|
| **达标** | 小 fixture 上 `total = P1+P2+P3 ≤ 30s` | `SERENA_HANDSHAKE_TIMEOUT_SECS` 默认 **30s**（握手上限，`constitution §5.2`）；小 fixture 首索引不应撞上限。node 系历史曾因 npm shim→node→tree-sitter WASM 首载超 10s（memory），30s 是「握手不撞上限 + 首索引完成」的合理线 |
| **达标（重索引型）** | `java` / `csharp` / `metals`：`total ≤ 120s` | 其 adapter `ready_probe_budget` 已是 90s（jdtls）/ 60s（csharp-ls）；`wait-ready` 默认上限 120s；把通用 30s 套上去会把「设计如此」误判成回归 |
| **观察** | `30s < total ≤ 120s`（非重索引型） | 记录归因，不阻塞；但连续两轮观察档必须在 D3 出归因 |
| **不达标** | `total > 120s` 或 DNF（超时 180s） | 进 D4 优化循环 |
| **不稳定** | 3 轮 `max/min > 2` | 不判达标；补轮次到 5（`--rounds 5`）后重判 |
| **SKIP / NOT-INSTALLABLE** | LS 未装且不可装 | 不计入达标率分母，**必须**写原因与证据 |

- 判定用**中位数**（3 轮），同时报告全部轮次。
- 分相定义：**P1** = daemon spawn（`list-dir` 返回）；**P2** = LS spawn + `initialize` 握手 + 首个 `documentSymbol` 非空（`--stage symbol`）；**P3** = 类型分析层（`--stage semantic`，hover contents 非空）；**P4**（可选）= `--stage def`。
- 归因信号：`P1 > 5s` → daemon 侧；`P2 > 30s` → 握手/首索引撞上限；`P3 ≫ P2` → 类型分析/后台索引；`P2` 正常但 `total` 超标 → 探针预算（`ready_probe_budget` / `PROBE_CALL_TIMEOUT=15s` / `probe_timeout` 早降级）。

### 5.3 D1 · 装齐缺失 LS（环境变更，**可回滚**）

**目标**：把 19 个缺失 LS 装到 `D:\ls-tools\<id>\`，注册进 `external-servers.toml`（或 PATH），并写**逐条可回滚账本**。

**上下文 / 硬规则**
- **版本一律取 `crates/ls-registry/servers.toml` 对应条目**（npm 包名+版本 / download URL+sha256 / bin_rel），**禁自造版本**。
- 落地根：`D:\ls-tools\<id>\`（用户指定 D 盘）。serena 缓存根固定 `{LOCALAPPDATA}/serena/ls`（`default_cache_root()`，**无 env 覆盖**）→ 因此**不要**用 `serena-cli install <id>`（会落 C 盘）；改用「手动装到 D 盘 + `serena-cli ls-use <id> <path>` 注册」。
- 三类装法（逐条写进账本）：
  1. **npm 型**（intelephense / ansible / deno 若走 npm）：`npm install --prefix D:\ls-tools\<id> <pkg>@<ver>` → 二进制 `D:\ls-tools\<id>\node_modules\.bin\<bin_rel>.cmd` → `serena-cli ls-use <id> D:\ls-tools\<id>\node_modules\.bin\<bin_rel>.cmd --restart-daemon`。
  2. **download 型**（toml/taplo · terraform · cue · regal · lua · zls · dart）：从 servers.toml 的 `url_per_platform["windows-x86_64"]` 下载到 `D:\ls-tools\<id>\` → `certutil -hashfile <file> SHA256` **对账 servers.toml 的 `sha256_per_platform`**（不一致 = 停手，上报）→ 解压（按 `archive` / `strip_components` / `bin_path`）→ `serena-cli ls-use <id> <bin>.exe --restart-daemon`。
  3. **path_only 型**（haskell · erlang_ls · crystalline · ocamllsp · gleam · qmlls · lean · metals · sourcekit-lsp）：官方发行包装到 `D:\ls-tools\<id>\` → `ls-use` 注册（`ls-use` 会继承内置条目的启动参数）。
- **NOT-INSTALLABLE 判据**（满足任一 → 标 NOT-INSTALLABLE + 原因 + 证据，仍 SKIP）：① 无 Windows 发行（sourcekit-lsp = Xcode/macOS）；② 需完整 SDK 且单条安装 > 30 分钟或 > 2GB（qmlls 需 Qt SDK；haskell 需 GHC；erlang_ls 需 Erlang/OTP；crystalline 需 Crystal；ocamllsp 需 opam/OCaml）；③ 需交互式安装器 / 管理员权限且不可脚本化。
- **建议分类（执行者逐条验证后以实测为准）**：可装 = toml · terraform · cue · regal · lua · zls · intelephense · ansible · deno · gleam · dart（SDK zip ~200MB）· metals（coursier + 已有 JVM）· lean（elan，**PM 拍板是否装**）；NOT-INSTALLABLE = sourcekit-lsp · qmlls · haskell · erlang_ls · crystalline · ocamllsp。
- 账本 `local/ls-tools-install-ledger.md` 每条一行：`id | 类型 | 安装命令（可复制） | 落地路径 | sha256 对账结果 | 注册命令 | 回滚命令 | 状态(OK/NOT-INSTALLABLE/FAILED)`。
- 踩坑：① `ls-use` 注册**在 daemon 重启后生效**（help 明写）→ 每批装完跑 `serena-cli stop-all`；② `ls-use` 校验二进制「存在 + 可执行」（Windows 只认 `.exe/.cmd/.bat`）；③ uvx 型（若有）用进程级 `UV_CACHE_DIR=D:\ls-tools\uv-cache` 而非改全局；④ **禁动原有 24**（账本只登记本轮新增；`ls-use --remove` 只对本轮注册的 id 执行）。

**实施步骤**
- [ ] Step 1：`serena-cli doctor --json > local/doctor-before-install.json`（与 `local/doctor-installed.json` 对账，确认起点一致）。
- [ ] Step 2：对 19 个 id 逐条 read `servers.toml` 条目，判定类型与装法，写进账本（先写全表，再执行）。
- [ ] Step 3：按类型执行安装（每装完一条立刻 `serena-cli ls-list` / `doctor --json` 复核该 id）。
- [ ] Step 4：全部装完（或标 NOT-INSTALLABLE）→ `serena-cli stop-all` → `serena-cli doctor --json > local/doctor-after-install.json`。
- [ ] Step 5：写 `local/ls-tools-install-ledger.md` 完整版（含回滚命令）。

**验收**
- VERIFY-A：`serena-cli doctor --json` 中本轮新装的 id `status == "ok"`；**基线 24 条 status 全部仍为 ok（零回退）**；`local/ls-tools-install-ledger.md` 行数 = 19。
- VERIFY-B：`D:\ls-tools\` 下每个目录都能在账本里找到对应行；`serena-cli ls-use --list` 的 external 条目集合 == 账本中「已注册」集合。

**非目标**：不改 `servers.toml`（那是 A7）；不升级已有 24 的版本；不装 GraphQL / tsgo / emmylua 等未在 19 清单内的门。

**出处**：PM 2026-12-31 DM（装齐指令 + D 盘要求）；`local/doctor-installed.json`；`servers.toml`。

**环境**：**这是环境变更**（装软件）——每条命令必须可回滚且写进账本；网络可达 github.com / npm registry；无需 build。

**规范引用**：`CLAUDE.md` §3.5（依赖政策）、§3.9；`docs/constitution.md` §5.1（配置分层：external-servers.toml 最高优先）、§5.3（凭据/路径不入库）。

**输出格式**：首行结论（装成 N / NOT-INSTALLABLE M / 失败 K）+ `VERDICT`；账本路径；doctor 前后 diff；side-effects 三态（**必须**列全部落地路径）；**工具体验反馈段（必填）**。

---

### 5.4 D2 · 全量基准执行

**目标**：用 C2 的脚本对「24 已装 + D1 新装」全量跑 N=3 轮分相基准，产出结果表。

**实施步骤**
- [ ] Step 1：确认 C2 脚本 `--selftest` 仍通过；`python scripts/bench_fixtures.py --langs all`（生成全部 fixture 到 `%TEMP%\serena-bench\`）。
- [ ] Step 2：`python scripts/bench_coldstart.py --langs all --rounds 3 --timeout 180 --out local/bench-coldstart-<date>`（**独占 daemon**，预计总时长 = 语言数 × 3 × (P1+P2+P3+stop-all) ，最坏 ~40 语言 × 3 × 180s ≈ 6h；建议分批 `--langs a,b,c` 跑并落多个 json，最后合并）。
- [ ] Step 3：对 `verdict == "unstable"` 的语言补跑 `--rounds 5`。
- [ ] Step 4：产出 `local/bench-coldstart-<date>.md`（表：语言 / 轮次 / P1 / P2 / P3 / total / 中位数 / 判定 / 备注）。
- [ ] Step 5：收尾 `serena-cli stop-all`；清理 `%TEMP%\serena-bench\logs` 之外的大文件（fixture 保留供 D4 复测）。

**验收**
- VERIFY-A：结果表覆盖 `local/doctor-after-install.json` 中所有 `status=ok` 的 LS（每个都有 3 轮数据或 DNF/SKIP 原因）；JSON 可被 `python -c "import json;json.load(open(...))"` 解析。
- VERIFY-B：随机抽 2 个语言手工复跑 1 轮（`--langs <x> --rounds 1`），中位数偏差 ≤ 30%（超了说明环境噪声大，需在 D3 标注）。

**非目标**：不做优化（D4）；不改阈值（改阈值 = 改 C2 常量 + 重跑，属 PM 拍板）。

---

### 5.5 D3 · 归因分析（不写代码）

**目标**：对每个「观察 / 不达标 / 不稳定」语言给出归因分类 + 证据 + 优化候选。

**归因四类 + 证据要求**

| 分类 | 判据 | 证据 |
|---|---|---|
| 我方代码 | P1 大 / P2 撞 30s 握手上限 / 探针预算截断 / npm shim 链 | daemon log（`SERENA_DAEMON_LOG`）中的 spawn/handshake/ready 时间戳；`PROBE_CALL_TIMEOUT=15s` 与 `probe_timeout` 是否出现；`ready_probe_budget` 值 |
| LS 自身首索引 | P2/P3 大但握手正常 | 帧录制（`SERENA_RECORD`）或 daemon log 的 `$/progress` 快照 |
| 环境 | node/JVM/dotnet 冷启动、杀软、磁盘 | 同一 LS 二次运行（热）耗时对比；`doctor` 运行时版本 |
| fixture 形态 | build 文件触发全量索引（jdtls/maven、metals/sbt） | 与「无 build 文件」变体对比跑 1 轮 |

**优化候选池（已知落点，D4 按 D3 证据择一或多项）**

| 候选 | 落点 | 车道 |
|---|---|---|
| 握手上限自适应（per-adapter / 按 LS 类型） | `crates/lsp-core/src/session.rs` `handshake_timeout()` | A |
| `ready_probe_budget` / `write_probe_budget` 调优 | 各 `crates/ls-adapters/src/*.rs` | A |
| `on_session_ready` 探针非阻塞化（不挡首工具） | 各 adapter `on_session_ready` | A |
| npm `.cmd` shim → `node <entry js>` 直跑（bash/json/css/html/powershell 尚未直跑） | 对应 adapter `launch_info` | A |
| daemon 冷启动（lazy-spawn）开销 | `crates/daemon` / `crates/cli` | B（+daemon/cli 车道，PM 另派） |
| `wait_for_index` 探针循环（rename 路径） | `ls-adapters/src/lib.rs` 默认实现 | A |
| 首索引等待策略（`wait_indexing_*` 预算） | `session.rs` + typescript/svelte/astro adapter | A |

**验收**：VERIFY-A = `local/bench-attribution-<date>.md` 中每个非达标语言都有「分类 + 证据行号/日志片段 + 候选」；VERIFY-B = 候选清单每条都写明「预期收益（哪个相降多少）+ 风险 + 落点文件」。

---

### 5.6 D4 · 优化切片（动态派单）

**模板**：每条候选一个切片，契约八件套同 §2/§3，**额外要求**：
- 必含「复测对比」：优化前后同语言 3 轮中位数（`--langs <x> --rounds 3`），贴真实数据。
- 必含「零功能回退」：`cargo test --workspace` 全绿 + 该语言的一条功能 e2e（`overview` / `refs` / `replace-body` 至少一条）。
- 走 Lane A/B 所有权规则（同一波不与其它同车道切片并行）。
- 达标即停：某语言中位数进入达标档后**不再**追加优化（避免过度工程）。

### 5.7 D5 · 清理 + 对账回基线

**目标**：卸载本轮临时装的全部 LS，doctor 回到 24 基线。

**实施步骤**
- [ ] Step 1：按 `local/ls-tools-install-ledger.md` **逆序**执行回滚命令：`serena-cli ls-use --remove <id> --restart-daemon` → `npm uninstall --prefix D:\ls-tools\<id>`（或直接 `rmdir /s /q D:\ls-tools\<id>`）→ 最后 `rmdir /s /q D:\ls-tools`（若空）。
- [ ] Step 2：**禁删原有 24** —— 回滚前先 `serena-cli ls-use --list` 快照，回滚后 diff，确认只少了本轮注册的 id。
- [ ] Step 3：`serena-cli stop-all` → `serena-cli doctor --json > local/doctor-after-cleanup.json`。
- [ ] Step 4：对账脚本（内联 python，stdlib）：逐 `id` 比较 `local/doctor-installed.json` 与 `local/doctor-after-cleanup.json` 的 `status`（+ `detail` 关键字段），差异逐条解释。
- [ ] Step 5：`%TEMP%\serena-bench\` 清理（保留 `local/bench-*` 结果文件）。

**验收**
- VERIFY-A：对账脚本输出 `diff = 0`（或每条差异都有书面解释，如「本轮新增又已移除的 id 不在基线里」）；`Test-Path D:\ls-tools` 为 False 或目录为空。
- VERIFY-B：`serena-cli ls-use --list` 的 external 条目集合与 D1 之前的快照一致（空集或原有集合）。

**非目标**：不卸载原有 24；不动 `servers.toml`；不删 `local/` 下的结果与账本（证据归档）。

---

## 6. 风险登记

| 切片 | 失败模式 | 分类 | 回退策略 |
|---|---|---|---|
| A0 | watcher 持强 Arc → session 永不 drop → Job 句柄不关 → 进程泄漏 | **fatal**（资源泄漏） | 单测加「drop session 后 watcher 退出」断言（`weak.upgrade()` 失败路径）；若无法构造，退回「watcher 持 Weak + 显式 `JoinHandle` 存 `pumps`」并登记 §7.1 |
| A0 | watcher 与 `on_eof` / `shutdown` 竞态写 state | recoverable | 只在 `Ready\|Initializing` 时改；`shutdown` 已置 `Failed("shutdown")` 时跳过；加并发单测（`tokio::join!` 触发两条路径） |
| A0 | 测试无法构造「launcher 死 + 孙进程持管道」 | recoverable | 退化为「child 被 kill 但管道未关」最小复现；回执写明退化 + 原因；VERIFY-B 真机兜底 |
| A1 | `lsp-types` 版本无 `TypeHierarchyClientCapabilities` | recoverable | 改用 `serde_json` 补丁注入 capabilities（typed 优先，json 兜底）；不改依赖版本 |
| A1 | 某 adapter 整体替换 `capabilities` → 声明丢失 | recoverable | Step 5 grep 复核后在回执列出；若存在，PM 派 A 车道补丁切片（不越界改） |
| A2 | nixd 正则回溯爆炸（大注释块） | recoverable | 手写扫描（不引 regex 依赖）/ 原子组；单测含「注释里含 `=`」用例 |
| A2 | 分派键与实际 `language_id()` 不符（`nix` vs `nixd`） | recoverable | 开工 read `lsp_language_id` / `adapter_for` 实测；分派表用实测值；单测锁键 |
| A3 | spike 结论摇摆（主会话时灵时不灵） | recoverable | 3 次复跑 + 帧录制；若仍摇摆 → 按「委派伴生」实现（更保守，且与上游一致） |
| A4 | `--log=error` 掩盖排障信息 | recoverable | 默认**不加**（除非噪声实测 > 50 行/请求）；加则必须写「排障时临时移除」注释 |
| A4 | VERIFY-B 的 1200 引用 fixture 触发 clangd 索引超时 | recoverable | fixture 放 `%TEMP%` + `compile_commands.json`；必要时 `--index-timeout` 加大；失败先重跑 |
| A5 | `OpenRejected` 未映射 wire → 落 `INTERNAL`（不可操作） | **fatal**（用户体验） | 本切片回执**必须**声明「supervisor 映射待补」；PM 同波派 B 车道映射切片（复用 `ToolError::BadArgs`）；若 PM 不派 → A5 不得单独合入 |
| A5 | filter 误拒 `.svelte` 自身 / 伴生会话被误设 filter | fatal（功能回退） | `is_ts_like_path` 复用 `ref_tools.rs` 同一判定（单测锁 8 个扩展名）；只对**主**会话设 filter（单测断言伴生无 filter） |
| A5 | 已打开 buffer 被 filter 影响 → 半状态 | recoverable | 明确「只拦首次打开（`Snap::Missing`）」+ 单测 `open_filter_does_not_affect_already_open_buffers` |
| A6 | 收 ruby/perl 解释器 → 未装 LS 的门报 `LS_NOT_INSTALLED`（新错误面） | recoverable | 回执写明；这是「正确路由 + 未装」的可见失败，非静默；D1 不装 ruby（gem 未装）→ 保持 SKIP |
| A6 | `detect_language` 读全文 → 大文件 IO | recoverable | 限首行 ≤256B（Step 5）；`lang_evidence` 侧不受影响（非目标） |
| A7 | 别名注入导致 `doctor` / `install` / `ls-list` 口径不一致 | **fatal**（误导用户） | VERIFY-A/B 显式对账三处显示；不一致则本切片不得合入 |
| A7 | 改 servers.toml 触发 `servers_toml_coverage.rs` 对账测试红 | recoverable | 同步改测试（不放宽断言）；或只加注释不改字段（bsl/ruby 默认走这条） |
| A7 | pyrefly 两处版本不同步（const vs servers.toml） | recoverable | Step 4 强制两处同改 + 单测/回执贴两处值 |
| B1 | `wait_for_cross_file_index` 触发 `ts_crash` → `session.shutdown()` → rename 在死会话上失败 | recoverable（可见失败） | 属正确行为（crash 后跨文件查询恒空伪装成功）；不改；e2e 断言错误可见 |
| B2 | 过滤发生在 `resolve_lang_for_file` 之前会漏 lang 解析 | fatal（功能错） | 单测覆盖「仓库外 item 不再触发 BadArgs」；实现顺序固定：先 filter 再 resolve |
| B2 | 拍板 P4 改「返空 + degraded」→ wire 变更 | recoverable | 默认走 BadArgs（不动 wire）；改选则必须同步 catalog 双源 + contract + CHANGELOG（PM） |
| B3 | `semantic_session_for_file` 改签名漏改调用点 | fatal（编译/行为错） | 开工 grep 全部调用点；新写 `semantic_session_for_method` 而非改旧签名（**默认方案**） |
| B3 | `supports_implementation` 门误伤（某 LS 声明 false 但实际支持） | recoverable | 门只拦「明确 false 且无伴生」；`-32601` 兜底映射同文案；e2e 覆盖 svelte/bash |
| B4 | prune 在 `truncated` 场景误清缓存 | **fatal**（性能/正确性回退） | 硬规则：`truncated == true` → 跳过 prune；单测 `prune_is_noop_when_truncated` |
| B4 | 相对路径 lowercase 在 Linux 撞键 | fatal（跨平台） | lowercase 仅 `cfg!(windows)`；单测双平台断言 |
| B5 | 7 处接线漏一处 → 缓存/写路径行为不一致 | recoverable | VERIFY-A 用 `serena-cli search fix_symbol_ranges` 命中数 ≥7 机械校验 |
| B5 | 读盘 IO 拖慢 overview | recoverable | `lang_needs_range_fix` 白名单门（未覆盖语言零 IO）；若基准（D2）显示回退 → 改为「仅写路径接线」 |
| B6 | 误改代码行 | recoverable | `git diff -U0` 机械校验「只有注释行」；`cargo test -p supervisor` 兜底 |
| C1 | 读上游时误触 GPL 区 | **fatal**（合规） | 所有 `git show` 必须带 `-- src/solidlsp/...`；VERIFY-B grep 校验裁决表无 GPL 代码片段 |
| C2 | 脚本在 Windows 上把 fixture 落进 workspace | fatal（语义层全死） | 强制 `%TEMP%\serena-bench\`；VERIFY-B 断言路径前缀 |
| C2 | `--wait-until-ready` 漏加 → 慢 LS 被早降级误判 | recoverable | 脚本内硬编码该旗标；`--selftest` 断言命令行含它 |
| D1 | 装 LS 污染系统 / 误删原有 24 | **fatal**（环境） | 全部落 `D:\ls-tools\`；账本逐条回滚命令；D5 前后 doctor 对账；**禁** `npm -g` / 改系统 PATH |
| D1 | sha256 对不上（上游重发资产） | recoverable | 立即停手 + 上报，不强行安装 |
| D2 | 基准期间其它切片跑 daemon → 数据污染 | fatal（数据无效） | D 阶段独占；PM 在 D 阶段不派真机切片 |
| D2 | 6h+ 长跑中途崩溃 | recoverable | 分批 `--langs` + 多个 json；脚本幂等可重跑（已完成的语言可 `--skip-existing`） |
| D4 | 优化引入功能回退 | fatal | 每条优化必带「零功能回退」验收（`cargo test --workspace` + 1 条功能 e2e）；不达标即 revert |
| D5 | 回滚漏项 → 残留 LS | recoverable | 账本逆序 + `ls-use --list` 快照 diff + doctor 对账 |

---

## 7. CHANGELOG / catalog / ADR / contract 同步点

| 切片 | CHANGELOG Unreleased | catalog 双源 | contract.md | ADR |
|---|---|---|---|---|
| A0 | ✅「主会话 child-exit 监视：launcher 死而子孙持管道时会话立即 Failed（不再挂到工具超时）」 | ❌ | ❌ | ❌（实现细节，非架构决策） |
| A1 | ✅「initialize 声明 `textDocument.typeHierarchy`」 | ❌ | ❌ | ❌ |
| A2 | ❌（纯函数，无对外行为） | ❌ | ❌ | ❌ |
| A3 | ✅（若委派）「vue implementation 委派伴生 TS 会话」 | ❌ | ❌ | ❌ |
| A4 | ✅「clangd 启动加 `--limit-references=0`：references 不再静默截断 1000」 | ❌ | ❌ | ❌ |
| A5 | ✅「svelte 主会话拒绝打开 ts/js 文档（open filter）；`--lang svelte` 下 ts/js 工具调用显式报错」+ `CoreError::OpenRejected` | ❌ | ✅（新错误语义 + wire 映射） | ✅ **ADR-0014** |
| A6 | ✅「无扩展名脚本 shebang 路由修正（`env -S` / `VAR=val` / `python3.12`）」 | ❌ | ❌ | ❌ |
| A7 | ✅「Windows 上 `php` 默认门改 intelephense（上游判定 Phpactor indexer 在 Windows 不可用）」（**用户可感知行为变更，必须显式记**） | ❌ | ❌ | ⚠️ 若选「平台别名」机制 → 建议 ADR-0015（配置分层新增平台维度） |
| B1 | ✅「rename 前等跨文件索引（消除静默半改）」 | ❌ | ❌ | ❌ |
| B2 | ✅「type-hierarchy：LS 不实现时给可操作错误；过滤仓库外条目；去重」 | ⚠️ 仅当 P4 改 wire 形态 | ⚠️ 同左 | ❌ |
| B3 | ✅「find-implementations 走伴生语义路由 + `supports_implementation` 门」 | ❌ | ❌ | ❌ |
| B4 | ✅「符号缓存：全树遍历后 prune 已删文件条目；相对路径键归一」 | ❌ | ❌ | ❌ |
| B5 | ✅「TS const/let/var、jedi 装饰器、nixd 分号的符号 range 修正（replace-body / insert-before 不再产出非法语法）」 | ❌ | ❌ | ❌ |
| B6 | ❌（注释） | ❌ | ❌ | ❌ |
| C1/C2/C3 | ❌ | ❌ | ❌ | ❌ |
| D1-D5 | ✅（若 D4 落地优化）「冷启动优化：<具体项>」 | ❌ | ❌ | ⚠️ 若新增生产 env → 改 `constitution §5.2` 表 |

**catalog 双源规则**（`crates/supervisor/src/catalog.rs` 内嵌 `json!` + `docs/rpc-catalog.json`）：本计划**默认不新增/不改工具 schema** → 双源零改动。**唯一例外**是 B2 若 PM 选「返空 + degraded」形态 → 那时必须两处同步 + 跑对账测试（`catalog_matches_execute_tool_branches`）。

---

## 8. 拍板项清单（PM 逐条裁决后派单）

| # | 事项 | 默认动作（PM 不改则按此执行） | 影响切片 |
|---|---|---|---|
| P1 | §5-4 范围：只做 open filter，还是把 svelte 项目内 ts/js 的**全部**工具路由到伴生？ | **只做 open filter + 显式错误**（全工具路由需改 lib.rs 十几处调用点，风险与收益不匹配） | A5 |
| P2 | `CoreError::OpenRejected` 的 wire 映射 | 复用 `BAD_ARGS`（非 retryable，文案指路 `--lang typescript` / 伴生）；**A5 必须与映射切片同波合入** | A5 + B 车道补丁 |
| P3 | php Windows 默认门方案 | **平台别名 → intelephense**（`table_hit` 前注入；显式 `--lang phpactor` 不变） | A7 |
| P4 | type-hierarchy `-32601` 出口 | **转 `BadArgs` 可操作文案**（不动 wire）；「返空 + degraded」需另拍 | B2 |
| P5 | bsl `0.29.0` → `1.0.7` 升级 | **不升级**（需重算 5 平台 sha256 + 上游换 hash DB），只加事实注释 | A7 |
| P6 | ruby `.erb` 收不收 | **不收**（只加注释指向 `7a2d4fb4`） | A7 |
| P7 | 上游基线推进到 `8fbaa08f` | **推进**（docs only） | C3 |
| P8 | 102 条无 `file@sha` 的锚补齐 | **本轮不做**（报告建议下轮锚换代时补） | — |
| P9 | 基准达标阈值 | **通用 ≤30s；java/csharp/metals ≤120s；DNF=不达标；中位数判定；`max/min>2` 标 unstable** | C2/D2 |
| P10 | D1 安装范围（重工具） | 可装：toml/terraform/cue/regal/lua/zls/intelephense/ansible/deno/gleam/dart/metals；**lean 待拍板**（elan 工具链）；NOT-INSTALLABLE：sourcekit-lsp/qmlls/haskell/erlang_ls/crystalline/ocamllsp | D1 |
| P11 | C1 裁决中「无 MIT 对应物」的锚（如 safe-delete） | 改 `Δ` 标注 + **提请法务复核**（本计划不做法律判断） | B6 |
| P12 | GraphQL 新门 / tsgo / emmylua / BSL 升级 / jdtls settings / subprocess 灭树 / elixir `cmd /d /c` / astro `is_file()` / `.erb` | **本轮全部不做**（记入下轮候选） | — |

---

## 9. 自检（写完计划后自查）

**1. Spec 覆盖**（报告条目 → 任务）
- §5-1 → A0 ✅；§5-2 → B1 ✅；§5-3 → A1+B2 ✅；§5-4 → A5 ✅；§5-5 → A4 ✅；§5-6 → A3+B3 ✅；§5-7 → A6 ✅；§5-8 → B4 ✅；§5-9 → A2+B5 ✅；§5-10 → A7 ✅
- §3.4(a) → C1+B6 ✅；§3.4(b) → A7 ✅；§3.4(c) → A5 ✅；§3.4(d) → A7 ✅
- §4.1（GraphQL）→ 明确非目标 ✅；§2 其余 P1/P2 → §8 P12 明确延后 ✅
- PM 基准五步 → D1-D5 ✅（含安装可回滚、达标判据、优化循环、清理对账）

**2. 占位符扫描**：全文无 TBD / TODO / 「类似处理」/「适当处理」。每切片含：owned files、落点 file:line（标注「开工 read 复核」）、实施步骤（含代码骨架或精确改法）、VERIFY-A/B（可执行命令 + 期望输出）、非目标、出处、环境、规范引用、输出格式。**已知取舍**：A0 的测试形态与 B1/B3 的单测形态存在「若无法构造则降级」的分支 —— 每个分支都写了具体降级方案与回执要求，不是占位。

**3. 类型/命名一致性**：
- `fix_symbol_ranges(lang: &str, symbols: &mut [DocumentSymbol], content: &str)`（A2 产出）↔ B5 消费 ✅
- `CoreError::OpenRejected { path, reason }`（A5 产出）↔ §7/§8 P2 映射 ✅
- `platform_lang_alias(lang_or_id: &str) -> Option<&'static str>`（A7 产出）↔ A7 单测 ✅
- `wait_for_cross_file_index(&self, &Arc<Session>)`（既有 trait）↔ B1 调用 ✅
- `apply_symbol_range_quirks(lang, path, resp)` + `lang_needs_range_fix(lang)`（B5 产出，B5 内部）✅
- `filter_type_hierarchy_items(root, items)` + `map_type_hierarchy_err(lang, e)`（B2 产出；B3 复用其 `map_*` 形态，DRY 规则已写明谁先落地谁抽）✅

**4. 依赖顺序**：A0 → A5（`session.rs` owner 移交，W1→W7）✅；A1 → B2（W2→W3）✅；A2 → B5（W3→W4）✅；A3 → B3（W4→W5）✅；C1 → B6（W1→W7）✅；C2 → D2 ✅；D1 → D2 → D3 → D4 → D5 ✅；全部代码切片 → D1 ✅。无环。

**5. 文件所有权零重叠**：见 §0.3 矩阵；唯一「同文件两切片」是 `lsp-core/src/session.rs`（A0→A5）与 `supervisor/src/edit_tools.rs`（B5→B6）与 `supervisor/src/lib.rs`（B1→B2→B5→B3→B4→B6）—— **三处都已显式声明串行 + owner 移交波次**，符合「同文件两切片 = FAIL，除非显式串行且声明 owner 移交」。

**6. 规模对账（vs 报告 §5 粗估）**

| 报告条目 | 报告粗估 | 本计划 | 偏离说明 |
|---|---|---|---|
| §5-1 | M | A0 = M | 一致（且省掉报告暗示的 supervisor 接线，见 §0.5 修正 #2） |
| §5-2 | S | B1 = S | 一致 |
| §5-3 | M | A1(S) + B2(M) = M+ | 拆成「声明点」+「工具」两切片（跨 crate，必须分属两车道） |
| §5-4 | M | A5 = **L** | 上调：需新跨 crate 机制（open filter + 新 CoreError 变体 + ADR + wire 映射待办），报告未计入机制成本 |
| §5-5 | S | A4 = S | 一致 |
| §5-6 | S/M | A3(M) + B3(S/M) | 上调：报告漏了「消费侧零接线」这一半（§0.5 修正 #1） |
| §5-7 | S | A6 = S | 一致（发现侧接线明确列为非目标） |
| §5-8 | S/M | B4 = M | 一致（prune 的 `truncated` 护栏是报告未提的正确性前提） |
| §5-9 | M | A2(M) + B5(M) | 上调：报告假设有统一 build 钩子，实际需 7 处接线（§0.5 修正 #4） |
| §5-10 | S | A7 = M | 上调：无平台条件路由机制 + 需三处显示口径一致（§0.5 修正 #5） |

---

## 10. 与既有代码的接线点速查（执行者开工第一站）

| 主题 | 接线点 |
|---|---|
| 会话状态 / 自愈 | `crates/lsp-core/src/session.rs`（`SessionState`、`start_named`、`on_eof`、`request`、`shutdown`）· `crates/supervisor/src/lib.rs`（`session_for`、`with_session_retry`、`evict`、`evict_failed_instances`、`reuse_allowed`、`launch_exe_valid`） |
| 进程 / 树治理 | `crates/ls-runtime/src/process.rs`（`ChildHandle`、`take_child`、`ProcessTreeGuard`）· `crates/lsp-core/src/transport/stdio.rs`（`pump` / `pump_with_priority` / `record_*` / `replay_*`） |
| 能力声明 | `crates/lsp-core/src/init_params.rs`（`base_initialize_params`、`with_base`、`RETRY_ON_CONTENT_MODIFIED`、`WORK_DONE_PROGRESS`） |
| adapter trait | `crates/ls-adapters/src/lib.rs`（15 方法：`supports_implementation` / `semantic_session` / `session_for_file` / `wait_for_cross_file_index` / `pre_references` / `ready_probe_budget` / `write_probe_budget` / `on_session_ready`） |
| 语言路由 | `crates/ls-registry/src/lib.rs`（`EXT_TABLE`、`resolve`、`resolve_lang_name`、`adapter_for`、`lsp_language_id`）· `crates/ls-registry/src/config.rs`（`table_hit`、`merged_hit`、`spec_for`、`ensure_launch`、`dirs_cache_root`）· `crates/ls-registry/src/file_detect.rs`（`by_filename`、`by_shebang`、`detect_language`） |
| 符号 / 缓存 | `crates/supervisor/src/lib.rs`（`SymbolCacheKey`、`doc_symbol_cache_key`、`find_symbol_cache_key`、`symbol_cache_put_impl`、`reconcile_symbol_cache_for_file`、`flatten_symbols`、`find_symbol_node`、`find_symbol_range`）· `crates/supervisor/src/symbol_fallback.rs` · `crates/ls-adapters/src/symbol_quirks.rs` |
| 写路径 | `crates/supervisor/src/write_gate.rs`（`WRITE_GATE`）· `crates/supervisor/src/edit_tools.rs`（`locate_symbol`、`apply_insert_at_line` / `apply_delete_lines` / `apply_replace_lines`、`commit_change`）· `crates/supervisor/src/undo` |
| 降级 / wire | `crates/supervisor/src/lib.rs`（`Degraded`、`attach_degraded`、`attach_warning`、`parse_lsp_items`）· `docs/api/contract.md` · `ARCHITECTURE.md §6.3` |
| 基准 / 就绪 | `crates/cli/src/main.rs`（`WaitStage`、`wait_ready_timeout_secs`、`wait_ready_backoff`、`PROBE_CALL_TIMEOUT`、`probe_timeout_payload`、`cmd_wait_ready`）· `crates/supervisor/src/warm.rs` |
| 上游 | `D:/Temp-serena/upstream-abb0.git`（只读；`git show <sha> -- src/solidlsp/...`；`git ls-tree -r <sha> --name-only -- src/solidlsp`） |
