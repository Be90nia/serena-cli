# dia · 公开 API 契约入口

> 公开契约起点：所有 CLI / HTTP / wire 契约以本文件为索引，权威内容在 `ARCHITECTURE.md §6.3` 与 `docs/rpc-catalog.json`。
> 本文件**不复述权威内容**，仅指向并标注破坏性变更原则。

## 1. 契约分层

| 层 | 权威 | 角色 |
|---|---|---|
| HTTP wire（daemon ↔ cli） | [`ARCHITECTURE.md §6.3`](../../ARCHITECTURE.md) | 请求/响应包络 + 错误码枚举 + retryable + CLI exit |
| 工具目录 | [`docs/rpc-catalog.json`](../rpc-catalog.json) | CLI 子命令清单 + input/output schema |
| 双源同步 | `crates/supervisor/src/catalog.rs` 内嵌 `json!` | catalog 双源（增 execute_tool 分支必双同步） |

## 2. 契约稳定性（破坏性变更矩阵）

| 改动 | 破坏性 | 必追 |
|---|---|---|
| 错误码枚举增 | 否 | CHANGELOG.md Unreleased + ADR |
| 错误码枚举删/改 | **是** | CHANGELOG + ADR + 通知所有已知 client |
| wire 字段新增 | 否 | — |
| wire 字段删/类型变 | **是** | 同上 |
| CLI 子命令增 | 否 | CHANGELOG + README + catalog 双源 |
| CLI 子命令删 | **是** | CHANGELOG + deprecation warning 期 |
| 子命令选项删/类型变 | 否（同义改）/ **是**（语义改） | CHANGELOG |

## 3. 请求/响应包络（指针）

详见 `ARCHITECTURE.md §6.3`，要点：

- 请求体：`{ "project_root": "D:/proj", "args": { ... } }`
- 成功（HTTP 200）：`{ "ok": true, "data": "...", "format": "text", "~tokens": 17 }`（~tokens 可由 `SERENA_NO_TOKEN_ESTIMATE=1` 抑制）
- 失败（HTTP 200 携带业务失败，传输层错误才用 4xx/5xx）：
  ```json
  { "ok": false,
    "error": {
      "code": "WRITE_CONFLICT",
      "message": "file changed on disk since last sync: src/main.rs",
      "ls": "clangd",
      "retryable": false,
      "hint": "..."
    }
  }
  ```

## 4. 错误码枚举（12 个 + HTTP 保留码）

完整表见 `ARCHITECTURE.md §6.3`：

| error.code | retryable | CLI exit |
|---|---|---|
| `BAD_ARGS` | false | 2（载荷可附**可选判别字段** `reason`：如 `symbol_not_found` 符号不存在 / `position_out_of_range` 位置越界 / `file_already_broken` 写前语法闸 / `not_found` 写类目标文件缺失，缺省省略、既有三键语义不变——bd serena-rust-jjn4，详见 `ARCHITECTURE.md §6.3` 注）；写类失败各码同附可选 `reason` 判别：`WRITE_CONFLICT`/`STALE_READ` → `write_conflict`、`AMBIGUOUS_SYMBOL` → `ambiguous`（omp SOP #1，additive）。**写前语法闸（当前实现，bd kx03）**：符号结构写（`replace-body` / `replace-text-in-symbol` / `insert-text-{before,after}-symbol` / `delete-text-in-symbol` / `safe-delete-symbol`）写前基线诊断**已确认**（pending:false）含 error → 拒写 `BAD_ARGS` reason=`file_already_broken`；pending/降级不拒写；行级三件套与 `rename-symbol` 不设此闸；`diagnostics_errors_new` 只计数不拒写 |
| `LS_NOT_INSTALLED` | false | 1 |
| `LS_SPAWN_FAILED` | true | 5 |
| `LS_NOT_READY` | true | 5 |
| `LS_TERMINATED` | true | 5 |
| `LS_TIMEOUT` | true | 5 |
| `RPC_ERROR` | case | 1 |
| `WRITE_CONFLICT` | false | 1 |
| `INTERNAL` | false | 3 |
| `STALE_READ` | false | 1（bd serena-rust-1282；附 `expected_version`/`current_version`/`changed_since` 三要素 + hint，先重读再重放） |
| `DAEMON_DRAINING` | false | 3（仅 503 body，ADR-0008；CLI ≤5s 窗口自愈） |
| `AMBIGUOUS_SYMBOL` | false | 2（GitHub Be90nia/serena-cli#1 / ADR-0013；裸名写寻址多候选拒写，附 `candidates` 结构化清单 + hint；`--line/--col` 消歧后重放） |

HTTP 保留：`404` 未知工具名、`503` daemon 关停中（CLI 自愈 ≤5s 窗口）、`426` 协议版本不匹配（待 `WIRE_PROTOCOL_VERSION` 协商机制落地，bd `serena-rust-1mnf`）。

## 5. 工具目录（catalog）

- 入口：`docs/rpc-catalog.json`（已构建产物，对外可读）
- 源：`crates/supervisor/src/catalog.rs` 内嵌 `json!`（编译期检查）
- **catalog 双源**纪律：增 `execute_tool` 分支 = 两处同步（教训：undo/redo 战役 agent 漏内嵌源，本地 dev 全绿 + CI 对账测试红）
- **`tools-schema` 豁免**（GH#13）：CLI 自省面（`serena-cli tools-schema` / shell `__schema__`）是 **CLI 第三源**，由 `crates/cli/src/tools_schema.rs` builder 生成，**不进 catalog 双源同步**；方向守卫相反——`tools-schema` 的 `shell_cmd` 集合 ⊆ catalog 分支集合由漂移守卫测试单向锁定（catalog 增分支不强制回写 tools-schema 表，builder 侧手表 `SHELL_TOOLS` 需手动跟进）
- **行为承诺 `behaviors`（bd serena-rust-kx03，additive）**：受承诺约束的 catalog 工具附 `behaviors` 对象（如 `cli_flags` / `zero_refs_degraded` / `zero_refs_unready_degraded` / `ambiguity` / `write_gate_predicate` / `steps_order` / `txn_model` / `txn_id` / `redo_branch` / `list_branch_fields` / `eviction_reasons`）；单源 = `crates/supervisor/src/catalog.rs`，`tools-schema` 逐字段透传（禁第二份行为表）。文档对账测试（`crates/cli/src/tools_schema.rs`）锁三向：catalog `behaviors.cli_flags` ⊆ clap 面且出现在 SKILL 命令速查对应条目；SKILL 的 `degraded` 值 ∈ `supervisor::Degraded`；SKILL 提到的错误码 ∈ `WireErrorCode` 枚举

## 6. 协议版本

- 当前：`WIRE_PROTOCOL_VERSION = 1`
- 协商机制：**未落地**（bd `serena-rust-1mnf`）—— 暂以 HTTP 426 形式预埋
- 客户端必须忽略未知字段（向后兼容）

## 7. 客户端使用要点

- **工具响应分层双轨**：`format` 字段声明 `text` / `json` / `record`，解析客户端按 `format` 路由
- **`pending` in diagnostics**：`diagnostics --wait-gen` 返回 `{items, pending}`，`pending` = 真值判断，详见 README §Reading `pending`；重复空轮降级出口的 `warning` 含「非确认」语义声明 + `--wait-gen` 复核与项目编译器（`cargo check` / `tsc --noEmit`）复核指路（bd serena-rust-hley）
- **`post_write_diagnostics` snapshot**：写工具响应附带诊断快照——**恒为对象形态 `{items, pending}` 或整个键缺席**（bd serena-rust-7ex4：未确认 = `{items:[], pending:true}`，不再压缩为字符串 `"pending"`；确认干净 = 键省略），详见 README 同节
- **`string_literal_hits` 残留扫描（rename-symbol）**：大小写不敏感**子串**匹配（bd serena-rust-as1a，旧词边界口径漏报标识符内子串残留），三档排序——exact-token 真命中恒进窗居前、大小写一致子串按贴身度、大小写变体殿后；截断窗保真（任一档溢出或合并超 `residual_scan_limit` → `string_literal_truncated:true`）
- **零引用救援重锚（refs 族）**：`find-referencing-symbols` / `find-referencing-code-snippets` 首查零引用且喂点落在声明/修饰关键字（pub/fn/class 等语言无关集）时，自动重锚含喂点符号的 `selectionRange.start` 重查一次（bd serena-rust-6ry7：RA documentSymbol `range.start` 指修饰列，overview 坐标直喂不再零引用假象；守卫不过按原样返空，命中路径零新增请求）
- **零引用 degraded 契约（bd d66s / kx03）**：两个 refs 族工具的结果集为空且语义已就绪 → 附 `degraded:"semantic-only"` + warning；语义未就绪 → `semantic-pending`；结果非空不附（含只有定义行 1 条）
- **undo/redo 不变量（bd serena-rust-w2h4，additive）**：`undo --steps N` 弹出方向 newest-first（取 N 最大 active 事务）；`redo --steps N` 按事务时间正序重放（取 N 最小 `undone-*`）；一次写 = 一事务（rename 多文件仍同一事务，编号不连续是事务 id 非位置，单调递增不复用）；新写入清空 redo 链。`undo --list` 附 `redo_branch_cleared_at` / `redo_branch_cleared_txns` / `evictions[{txn_id,reason:age|count|bytes|cleared-by-new-write,cleared_at_txn?}]`（additive），用于解释 tx 号缺口与 redo 链清空
- **`selectionRange` in symbol 层响应（bd serena-rust-ee6r，上游 parity）**：overview / symbol-tree / symbol-body / containing-symbol 链的 symbol 条目附 `selectionRange`（标识符起点跨度，camelCase；Nested 形态 = LS 应答原值）——直喂 refs 族用**本字段**坐标而非 `range.start`（后者含 pub/export 修饰列）；Flat/mock 形态该键省略；既有 `range` 字段语义零变化
- **no-change 写语义（bd serena-rust-z1ue）**：写类工具算得的新内容与盘上现内容逐字节相同时**不落盘**——响应 `applied:false` + `no_change:true`（additive），`content_version` 零推进、undo 零新条目、无 `post_write_diagnostics`；`create-text-file` 目标已存在且内容相同 → `created:false` 同口径（内容不同仍参数错）；dry-run 同文 → `would_apply:false` + `no_change:true`
- **通道归属（bd serena-rust-8db5）**：工具响应 `warning` 字段只在 stdout（机器通道），stderr 不再同文复述；`[warn]` 人读行只来自注册表加载告警（`external-servers.toml`，每配置一次，状态文件 `%APPDATA%\serena\external-servers.warn-state`，env `SERENA_EXTERNAL_WARN_STATE` 覆盖）与 daemon/lazy-spawn 进度等非工具载荷告警——若两流合并，先 `find('{')` 切再 parse；`.txt` 等无 LS 覆盖类型拒写提示改按能力表生成（`no language server covers .<ext> … use ordinary file tools`，不再建议 `--lang`）
- **CLI 本地管理命令 stdout 契约（bd serena-rust-qau3）**：`status` / `stop-all` 的生命周期状态走 stdout JSON（rc 不变）——status 未运行 = `DAEMON_NOT_RUNNING`（本地管理错误族，非 wire 12 码，rc=1）；stop-all = `{"running":false}`（无锁/死锁）或 `{"running":false,"draining":true,"pid":N}`；人读指引迁 stderr `[hint]`
- **project-info.project_root 恒绝对路径（bd serena-rust-mu90）**：`--project .` 等相对值经 dunce::canonicalize 归一（去 `\\?\` UNC），解析失败回退原值
- **`--with-file <PATH>` 路径形状（bd serena-rust-cs6q）**：须 Windows 形（`C:/…`）；MSYS 形 `/c/…` 拒收，stdout BAD_ARGS message + stderr `[hint]` 双通道附指引
- **replace-lines 语义（GH#8 补文档）**：行号 **1-based 含端点**（`end < start` 或越 EOF = 参数错）；`content`（位置参 / `--with`）整体替换区间并**末尾强制补行终止符**——因此**空串 `--with ""` = 区间置成一个空行**（不是删行；删行走 `delete-lines`）；写入行尾跟随宿主主导行尾（CRLF 宿主不漂移 mixed）。写类四命令（replace-body / replace-text-in-symbol / insert-text-{before,after}-symbol）另支持 `--with-file <PATH>`：CLI 层读文件全文当内容传入，与 `--with`/位置参同给 = `BAD_ARGS`
- **line-edit 按符号寻址落点（wave4 B5r1）**：`insert-text-{before,after}-symbol` / `replace-text-in-symbol` / `delete-text-in-symbol` 的符号定位（documentSymbol）先经 per-LS range quirk 修正（TS 顶层 const/let/var 起点回扩到声明关键字、终点越过尾分号；jedi 装饰器块；nixd binding 尾分号；fortls selectionRange 行首）——插入/替换落点在语句边界而非标识符中间；未覆盖语言零行为
- **insert-at-line past-EOF 追加语义（bd yo16）**：`line == 行数+1` 追加文件尾；宿主末行无终止符时先补一行**宿主主导行尾**分隔，content 起于新行（对齐上游 MIT `insert_text_at_position` 的 past-EOF 补缺失换行行为；旧行为把 content 融进末行且 end position 自相矛盾）；content 已以宿主行尾开头时视为自带分隔，不重复补。content 末尾仍强制补行终止符、行尾跟随宿主主导行尾（与 replace-lines 同 Δ）
- **出站成型层：文件标识与 SymbolKind（bd serena-rust-xr4n，ADR-0016#7，BREAKING@0.5.0）**：文件标识主键统一为**相对项目根 POSIX 路径** `file`（出站 `uri`/`targetUri` 移除；URI/绝对路径仅显式 `lsp_raw` 保留，schema 声明 `file_ref_format:"repo-relative-posix"` + `lsp_raw_supported:false`）；SymbolKind 统一 **LSP 3.17 PascalCase** 单一词表（26 项，schema 声明 `symbol_kind_vocabulary`/`completion_kind_vocabulary`；repo-map 小写归一 hack 删除）；`call-hierarchy`/`type-hierarchy` `--item` 消费者把 prepare 输出原样喂回即零适配（supervisor 按 project_root 单次 1→0 还原）；非 SymbolKind 协议枚举（CodeActionKind/FoldingRangeKind/MarkupKind/DocumentHighlightKind）不误伤
- **出站位置基准统一 1-based（bd serena-rust-3exc，ADR-0016#7，BREAKING@0.5.0）**：全部工具出站位置字段（`line`/`character`/`col`/`range`/`selectionRange`/`fromRanges` 等）经 `supervisor::wire_pos` 统一 **1-based**（内部 LSP 0-based 不出站）；`call-hierarchy`/`type-hierarchy` `--item` 入站自动 1→0 归一；唯一保留 0-based：`semantic-tokens.data` 协议 delta 与 `_debug_raw.raw_lsp_response` 原始报文；tools-schema 以 `input_line_base`/`output_line_base`（恒 1）逐命令声明，顶层单值 `line_base` 已移除；消费者手写 `+1` 换算须移除
- **`selectionRange` 坐标基准（bd serena-rust-ee6r + 3exc）**：`selectionRange` 与 `range` 同为 1-based，可直接喂 `refs` / `replace-body --line --col`（零换算）
- **零引用参照物字段（bd serena-rust-w7ma，ADR-0016）**：refs 族响应附 `raw_hits_empty` / `refs_excluding_self_empty` / `refs_excluding_self_count`——`degraded:"semantic-only"` 按**语义零引用**（除定义行自身）判，不再按 raw 命中为空；词表单源 = tools-schema 顶层 `degraded_vocabulary`（value/family/trigger/self_rescue/action；`probe-answered-empty`/`probe_timeout` 归 `probe_result` 族）。
- **wait-ready 就绪契约（bd serena-rust-0w42，ADR-0016）**：就绪出口 stdout JSON 附 `covers`（本档覆盖工具族：symbol→find-symbol/overview；semantic→hover/def/refs）+ `not_covered`（未覆盖族）+ `not_covered_hint`；**就绪≠全部工具族可用**；降级信号绑定本次查询——就绪后本次 workspace/symbol 超时/失败仍附 `degraded`；catalog find-symbol 声明 `lang` 参数与无 lang 选择策略（语言证据→并集，无证据 `BAD_ARGS` 要求 `--lang`）。
- **读路径多候选披露（bd serena-rust-qfid+g300，ADR-0015）**：`symbol-body` / `edit-context` / `find-referencing-code-snippets` / `find-referencing-symbols` 的 `--symbol` 裸名命中多候选时按 `disclose` 策略返回：`warning` + `candidates`（与写路径 `AMBIGUOUS_SYMBOL` 同一 `SymbolCandidate` 结构/1-based 坐标），取首个继续；`symbol-body` 多候选时响应从裸字符串升为 `{items, warning, candidates}` 对象；唯一命中形态不变（wire 零变化）；候选按 `(file, name, range.start, range.end)` 身份去重（跨 docsym 缓存多 stamp/lang 键），`total` 与去重后条目数同源；写路径仍 `strict`——多候选拒写 `AMBIGUOUS_SYMBOL`。
- **edit-context 锚点显式化（bd serena-rust-ooc3）**：锚点（range 缓存未命中 / body 内找不到名字 token）解析失败时 `callers`/`tests`/`doc` 显式为 `null` 并附 `callers_unavailable:"anchor_not_resolved"`（additive，正常路径省略该键）——不再以 `(0,0)` 位置发 refs 查询再报空，warning 归因按真实失败原因（缓存缺失 vs 名字未找到）选词
- **写路径诊断等待与 scope 披露（bd 178e/udcn/6fre）**：写响应顶层 additive 字段 `scope`（`in_compile_scope` / `out_of_scope:gitignored` / `out_of_scope:orphan` / `out_of_scope:artifact` / `unknown`；范围外写法 = 照写 + 显式披露）、`diag_gate`（`verified` | `skipped_no_evidence`）、`diag_wait_ms`、`diag_wait_reason`（`confirmed` / `pull_fallback` / `baseline_timeout` / `push_window_timeout` / `out_of_scope` / `no_diagnostic_provider` / `no_push_evidence` / `dry_run` / `no_change`）；等待预算按「该文件是否可能拿到诊断」自适应（范围外 / 无 diagnosticProvider / 无推送证据 → 短窗 ~0.5s；编译范围内诊断可达保持既有 5s 确认语义）；写门谓词单一事实源 = `WRITE_GATE_PREDICATE`（写前基线确认含 error → 拒写 `BAD_ARGS` reason=`file_already_broken`，写后新增 error 只计数不拒写）

## 8. 破坏性变更通告

- 提交 = `git push` 前**必须**确认：
  - 错误码枚举删/改 → 通知所有已知 client + ADR
  - CLI 子命令删 → README deprecation note + deprecation warning 期 ≥1 minor version
  - wire 字段删/类型变 → ADR + 主版本号 bump

## 9. 修订记录

| 日期 | 摘要 |
|---|---|
| 2026-10-12 | 一次性补建（bd `serena-rust-j0hf`）：CLAUDE.md + 九件 constitution + 本文件 + 首批 7 条 ADR + plans/ 落地子计划 + CHANGELOG Unreleased 段 |
| 2027-01-02 | catalog `behaviors` additive（bd `serena-rust-kx03`）+ undo `--list` 分支状态 `redo_branch_cleared_at`/`evictions`（bd `serena-rust-w2h4`，additive）与写门谓词/SKILL 对齐 |
| 2027-01-02 | 盲测 v2 挖金批：出站位置统一 1-based（BREAKING@0.5.0，bd `serena-rust-3exc`）+ 读路径多候选 disclose（`qfid`/`g300`，ADR-0015）+ 写路径 scope/diag_wait 披露与写门谓词单源（`178e`/`udcn`/`6fre`）+ repo-map 完整性三分离（`9u5y`）+ 零引用参照物/degraded 词表（`w7ma`）+ wait-ready 覆盖族（`0w42`）+ edit-context 锚点显式 null（`ooc3`）+ 诊断通道归属（`8db5`）+ 行为承诺 behaviors（`kx03`）+ undo 分支账目（`w2h4`） |
| 2027-01-02 | 出站成型层：文件标识主键统一相对 POSIX 路径 + SymbolKind 统一 LSP PascalCase 词表（BREAKING@0.5.0，bd `serena-rust-xr4n`）+ hierarchy `--item` 零适配互喂 + `find-symbol --json` 收口修复 |