# 0013 · 第 12 个 wire 错误码 `AMBIGUOUS_SYMBOL` + 写类工具同名符号消歧

- 状态：Accepted
- 日期：2026-11-06（GitHub Be90nia/serena-cli#1）
- 对应 ARCHITECTURE：§6.3 错误码表
- 反向指针：`docs/api/contract.md` §4 + `crates/daemon/src/dto.rs` `WireErrorCode` / `WireError.candidates` + `crates/supervisor/src/symbol_fallback.rs` `resolve_exact_multi` + `crates/cli/src/main.rs`（`--line/--col` 归一与转发）+ catalog 双源（`crates/supervisor/src/catalog.rs` 内嵌 json! / `docs/rpc-catalog.json`）

## 背景

写类符号工具（`replace-body` / `replace-text-in-symbol` / `insert-text-{before,after}-symbol` / `delete-text-in-symbol`）按**裸符号名**寻址。精确层（`edit_tools::find_first` / lib.rs `find_symbol_range`）在 documentSymbol 树中**取首个裸等值命中**并静默写入：同名方法（两个 `impl` 块各一个 `new`）改错目标也编译通过，输出 `applied:true` 零告警——真实事故（udf-frame `skeleton-infra/src/pool.rs`）中结构体字段被同名方法体错替，只能靠人写后逐字回核检出。此前 vqdg 回退链只对「精确零命中后的模糊候选」做歧义拒绝，精确层本身是守卫盲区。

## 决策

1. **多候选拒绝写入**：5 个写工具的精确层统一换 `symbol_fallback::resolve_exact_multi`（单点根修，非逐工具补丁）：收集全部同名候选，>1 时拒绝——绝不取首个 + 静默成功。
2. **新 wire 码** `AMBIGUOUS_SYMBOL`（第 12 个）：`WireErrorCode` 加变体（SCREAMING_SNAKE_CASE → `"AMBIGUOUS_SYMBOL"`）；CLI exit = 2（BAD_ARGS usage 同桶——消歧后重放，非瞬时不可 retryable）。
3. **结构化候选清单**：`WireError` 新增 `candidates: Option<Vec<SymbolCandidate>>`（`skip_serializing_if = "Option::is_none"`，STALE_READ 三要素同款向后兼容语义），条目 = `{name, kind, start_line, start_col, end_line, end_col, container[]}`——1-based 坐标（refs/read-file wire 家族口径）+ documentSymbol 祖先容器链（impl 归属一眼可辨）；`hint` 携带 `--line/--col` 消歧指引。
4. **消歧参数 `--line/--col`**（1-based，与 def/rename-symbol 同口径；CLI 归一 0-based 转发，supervisor 0-based 直收）：坐标落在唯一候选 → 精准写入 + 响应 `warning` 列同名候选数（防「这次刚好对」自欺，P1 要求）；坐标横跨嵌套同名候选 → 取最小 span（最内层）+ warning；坐标不落任何候选 / 只给其一 → 拒写列候选。
5. **`--dry-run` 复用既有全局干跑通道**（execute_tool `scope_dry_run`）：歧义检查先于落盘，dry-run 同样拒写且候选清单照出——预检形态即「这些是候选，我拒绝盲写」。

- **不 bump wire 版本**：错误码枚举增 + 可选字段新增均为 contract.md §2 破坏性矩阵「非破坏」项；必追项 = CHANGELOG Unreleased + 本 ADR。
- **非目标**：路径限定名寻址（`Type::method`）；fuzzy-edit（bd 294o 另账）；读类工具（`symbol-body`/`overview`/`find-symbol` 走 `find_symbol_range` 读路径，语义未动）；`rename-symbol`（已按位置寻址）。

## 后果

- **正向**：同名不再是「不可用」而是「需消歧」；候选清单让 AI/人零往返选定目标；`resolve_exact_multi` 单测覆盖候选形态/消歧/warning/坐标边界/Flat 形态 ×8，dto 形态锁单测防 wire 漂移。
- **代价**：此前依赖「静默取首个」的调用方（本就不该依赖——事故即其后果）在同名场景改收 exit 2；消歧坐标按 documentSymbol 全 range 判定，LS 对 range 语义的既有偏差（如 pyright 尾注释截断已在 pz4q 处理）沿用同源风险。
- **回滚成本**：低（删变体 + 表行 + resolver 换回 find_first；candidates 字段为 optional，无 client 兼容面）。
