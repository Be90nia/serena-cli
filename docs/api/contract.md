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
| `BAD_ARGS` | false | 2（载荷可附**可选判别字段** `reason`：如 `symbol_not_found` 符号不存在 / `position_out_of_range` 位置越界 / `file_already_broken` 写前语法闸 / `not_found` 写类目标文件缺失，缺省省略、既有三键语义不变——bd serena-rust-jjn4，详见 `ARCHITECTURE.md §6.3` 注）；写类失败各码同附可选 `reason` 判别：`WRITE_CONFLICT`/`STALE_READ` → `write_conflict`、`AMBIGUOUS_SYMBOL` → `ambiguous`（omp SOP #1，additive） |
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
- **`selectionRange` in symbol 层响应（bd serena-rust-ee6r，上游 parity）**：overview / symbol-tree / symbol-body / containing-symbol 链的 symbol 条目附 `selectionRange`（标识符起点跨度，camelCase；Nested 形态 = LS 应答原值）——直喂 refs 族用**本字段**坐标而非 `range.start`（后者含 pub/export 修饰列）；Flat/mock 形态该键省略；既有 `range` 字段语义零变化
- **no-change 写语义（bd serena-rust-z1ue）**：写类工具算得的新内容与盘上现内容逐字节相同时**不落盘**——响应 `applied:false` + `no_change:true`（additive），`content_version` 零推进、undo 零新条目、无 `post_write_diagnostics`；`create-text-file` 目标已存在且内容相同 → `created:false` 同口径（内容不同仍参数错）；dry-run 同文 → `would_apply:false` + `no_change:true`
- **CLI 输出可能带 `[warn]` 人读行**（python json.load 直接炸——先 `find('{')` 切再 parse）
- **CLI 本地管理命令 stdout 契约（bd serena-rust-qau3）**：`status` / `stop-all` 的生命周期状态走 stdout JSON（rc 不变）——status 未运行 = `DAEMON_NOT_RUNNING`（本地管理错误族，非 wire 12 码，rc=1）；stop-all = `{"running":false}`（无锁/死锁）或 `{"running":false,"draining":true,"pid":N}`；人读指引迁 stderr `[hint]`
- **project-info.project_root 恒绝对路径（bd serena-rust-mu90）**：`--project .` 等相对值经 dunce::canonicalize 归一（去 `\\?\` UNC），解析失败回退原值
- **`--with-file <PATH>` 路径形状（bd serena-rust-cs6q）**：须 Windows 形（`C:/…`）；MSYS 形 `/c/…` 拒收，stdout BAD_ARGS message + stderr `[hint]` 双通道附指引
- **replace-lines 语义（GH#8 补文档）**：行号 **1-based 含端点**（`end < start` 或越 EOF = 参数错）；`content`（位置参 / `--with`）整体替换区间并**末尾强制补行终止符**——因此**空串 `--with ""` = 区间置成一个空行**（不是删行；删行走 `delete-lines`）；写入行尾跟随宿主主导行尾（CRLF 宿主不漂移 mixed）。写类四命令（replace-body / replace-text-in-symbol / insert-text-{before,after}-symbol）另支持 `--with-file <PATH>`：CLI 层读文件全文当内容传入，与 `--with`/位置参同给 = `BAD_ARGS`
- **line-edit 按符号寻址落点（wave4 B5r1）**：`insert-text-{before,after}-symbol` / `replace-text-in-symbol` / `delete-text-in-symbol` 的符号定位（documentSymbol）先经 per-LS range quirk 修正（TS 顶层 const/let/var 起点回扩到声明关键字、终点越过尾分号；jedi 装饰器块；nixd binding 尾分号；fortls selectionRange 行首）——插入/替换落点在语句边界而非标识符中间；未覆盖语言零行为
- **insert-at-line past-EOF 追加语义（bd yo16）**：`line == 行数+1` 追加文件尾；宿主末行无终止符时先补一行**宿主主导行尾**分隔，content 起于新行（对齐上游 MIT `insert_text_at_position` 的 past-EOF 补缺失换行行为；旧行为把 content 融进末行且 end position 自相矛盾）；content 已以宿主行尾开头时视为自带分隔，不重复补。content 末尾仍强制补行终止符、行尾跟随宿主主导行尾（与 replace-lines 同 Δ）

## 8. 破坏性变更通告

- 提交 = `git push` 前**必须**确认：
  - 错误码枚举删/改 → 通知所有已知 client + ADR
  - CLI 子命令删 → README deprecation note + deprecation warning 期 ≥1 minor version
  - wire 字段删/类型变 → ADR + 主版本号 bump

## 9. 修订记录

| 日期 | 摘要 |
|---|---|
| 2026-10-12 | 一次性补建（bd `serena-rust-j0hf`）：CLAUDE.md + 九件 constitution + 本文件 + 首批 7 条 ADR + plans/ 落地子计划 + CHANGELOG Unreleased 段 |