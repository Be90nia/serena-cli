# 0016 · 完整性 / 就绪 / 空结果类断言必须声明参照物

- 状态：Accepted
- 日期：2027-01-02（盲测 v2 架构挖金：bd serena-rust-9u5y / 0w42 / w7ma / 3exc）
- 对应 ARCHITECTURE：§6.3 / §9 A16
- 反向指针：`crates/supervisor/src/repo_map.rs`（:126-163 只 flatten entries，丢 files_scanned / truncated / errors）· `crates/cli/src/main.rs`（`WaitStage` :1510 / symbol 档探针 :2406）· `crates/supervisor/src/lib.rs`（`index_warming_warnings` / degraded 枚举 :8364）· `crates/cli/src/tools_schema.rs`（顶层 `line_base:1` 单值）
- 来源：`local/blindtest-v2/{scores.md, arch-gold.md}`（Rust R2 repo-map `truncated:false, raw_count:12` vs symbol-tree 807；TS T1 wait-ready 后 find-symbol 空；TS X3 `range.line` 0-based）；G-A4 / G-B1 / G-B2

## 背景

四处独立证据指向同一模式——「空 / 就绪 / 完整」类字段都是相对**本工具输入或会话历史**算的，不是相对消费者关心的真值：

1. **完整**：`repo_map::build` 取 `tool_symbol_tree` 返回值后只 flatten `entries[].symbols[]`，丢弃 `files_scanned / truncated / errors`；`truncated` 只对「自己拿到的这批」算（`top.len() > top_n`）。冷索引或部分文件失败时以 `truncated:false` 断言一个残缺全域（Rust R2：12 vs 807）。
2. **就绪**：`wait-ready` 默认档 `semantic` 探 hover，仅 `--stage symbol` 才探 find-symbol——「ready」不蕴含 find-symbol 可用，而设计已知该差异却未默认声明覆盖范围。
3. **降级信号被就绪证明关闭**：`degraded` 依赖 `index_warming_warnings(root)` 的暖机窗口；`wait-ready` 成功后窗口关闭 → 信号消失。信号有无取决于此前是否跑过就绪证明，而非本次查询是否可信（TS G-B1 时序差）。
4. **零引用**：`let empty = hits.is_empty()`（raw 命中为空）才标 degraded，而「只剩定义行」时 `empty=false` → 不标；SKILL 承诺按语义零引用写（TS C5③）。`degraded` 词表 4 值 3 生产者无契约。

**断言错误的代价高于不断言**：`truncated:false` 比缺字段更贵。

## 决策

1. 所有 `truncated` / `ready` / `empty` / `degraded` 类字段必须能回答「相对什么」：声明参照物（本工具裁剪 / 输入完整 / 上游扫描 / 本次查询）。
2. 参照物不在本工具手里时，**透传上游完整性元数据**（`files_scanned` / `files_failed` / `errors` / `input_complete`）或**降级为「未知」**，**禁止以 `false` 断言**。
3. **repo-map 完整性三分离**：`truncated`（本工具裁剪）/ `input_complete`（上游扫描完整）/ `files_scanned` + `files_failed`（errors 透出）；上游不完整时 `truncated` 不得单独作为完整性判据；`total_symbols` 与 symbol-tree 符号数可对账（差值可解释）；自述措辞对齐「热度 top-N 视图」（heat 语义进 wire 文档）。
4. **就绪契约显式化**：`wait-ready` 响应 / tools-schema 声明本档覆盖的工具族（symbol 档 -> find-symbol/overview；semantic 档 -> hover/def/refs）；默认档就绪时对未覆盖族附 `not_covered` 提示。
5. **降级信号绑定本次查询**，不绑会话历史：本次 workspace/symbol 超时/失败即附 `degraded`，不管此前是否已判就绪。
6. **`degraded` 词表单源**：枚举值 + 触发条件 + 自救动作（warm / search 复核 / 无）进 tools-schema；wait-ready 的 `reason` 收编或明确为另一族（`probe_result`）；区分 `raw_hits_empty` 与 `refs_excluding_self_empty`，`degraded` 按后者判并给出去重后计数。
7. **出站位置基准单源**：LSP 0-based 在出站前统一转换（1-based，与入参同基准）；`line_base` 拆 `input_line_base` / `output_line_base` 或逐命令声明；加 fitness function 遍历 tools-schema 声明命令族断言输出位置同基准（可被另一命令直接消费）。需保留原始 LSP 形态的命令显式声明 `lsp_raw:true`。

- **非目标**：本轮不做「wire 词汇表三件全量成型层」（bd serena-rust-xr4n，另行拍板立项）；不改既有错误码。

## 后果

- 正向：消费者可判断「空 / 就绪 / 完整」值是否可信；输出位置可直接互喂；词表可对账。
- 负面：wire 字段增加（additive，`input_complete` 等）；`range.line` 出站基准变 1-based = **破坏性变更**（CHANGELOG + contract + 下一 minor version 标注）；上游元数据透传需逐工具改造。
- 合规验证：repo-map `total_symbols` 与 symbol-tree 符号数对账；`wait-ready` 成功后立刻 find-symbol 空仍带 degraded；仅定义行命中时 cqns 附 `semantic-only`；三档 fixture 已知物理行号互喂零换算。
- 重新审视触发：新增就绪档位或新的「空结果」语义时。
