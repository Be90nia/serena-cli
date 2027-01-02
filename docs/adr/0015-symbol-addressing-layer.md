# 0015 · 符号寻址收敛为单一层 + 披露策略显式化（strict / disclose）

- 状态：Accepted
- 日期：2027-01-02（盲测 v2 架构挖金：bd serena-rust-qfid / g300 / ooc3）
- 对应 ARCHITECTURE：§6.3 / §9 A15
- 反向指针：`crates/supervisor/src/symbol_fallback.rs`（`resolve_exact_multi` / `resolve`）· `crates/supervisor/src/lib.rs`（`find_symbol_range`：11406 / `resolve_symbol_position`：5032 / `tool_symbol_body_with_note`：5294）· `crates/supervisor/src/edit_context.rs`（:166 / :104 静默 (0,0) 回退）
- 来源：`local/blindtest-v2/{scores.md, arch-gold.md}`（盲测 v2 G-A2 / TS `--symbol total` 2 符号列成 4 matches / Rust X5(d) symbol-body 静默取首个 vs 写路径 AMBIGUOUS 拒写）

## 背景

同一能力「按名找到符号」在仓库里有三套独立实现、三套披露纪律：

| 调用点 | 策略 | 披露 |
|---|---|---|
| 写路径 `resolve_exact_multi` | 多候选一律 Ambiguous 拒写 | 结构化 candidates + hint（GH#1/ADR-0013） |
| `--symbol` 读路径 `resolve_symbol_position` | 取首个 | `N matches; using first` note |
| `symbol-body` 读路径 `find_symbol_range` → `symbol_fallback::resolve` | 首个等值命中即返回 | **无** |

严格守卫是后来加在写路径单点的，读路径精确层从未迁移；`resolve` 的精确层与回退层纪律相反。候选聚合还跨缓存表（多 stamp / 多 lang 键并存）无身份去重（TS `--symbol total` 2 符号列 4 matches）。`edit-context` 锚点两处静默 `(0,0)` 回退把错位置发给 refs 再报空。

## 决策

1. **单一寻址层** `(entries, name, pos_hint) -> Resolution { Unique(Symbol) | Ambiguous(Vec<SymbolCandidate>) | NotFound }`，三处调用点共用（写路径、`--symbol` 读路径、`symbol-body` / `edit-context` 锚点），禁止各自实现匹配循环。
2. **披露策略参数**：写路径 = `strict`（多候选拒写，既有 AMBIGUOUS_SYMBOL 语义不变）；读路径 = `disclose`（多候选：响应带 `warning` + 同构 `candidates`，取首个继续，与写路径共用 `SymbolCandidate` 与 1-based 坐标）；**删除 silent 档**（无消费者；不对称的根源）。
3. **候选按身份去重**：身份键 `(file, name, range.start, range.end)`；跨缓存表 / 多 stamp / 多 lang 键合并时去重并记录来源；`total` / `raw_count` 与去重后条目数同源。
4. **`edit-context` 锚点**改由同一寻址层提供；取不到时显式 `null` + 原因（如 `callers_unavailable: anchor_not_resolved`），禁止静默 `(0,0)` 回退；warning 归因按实际原因选词。
5. **唯一命中场景 wire 零变化**（不回归既有精确路径行为）；读路径新增 `warning` / `candidates` 为 additive 字段，不 bump wire 版本。

- **不新增 wire 错误码**：写路径拒写仍用 `AMBIGUOUS_SYMBOL`（12 码表冻结）。
- **非目标**：限定名寻址（`Type::method`）；跨语言解析；`rename-symbol`（位置寻址）。

## 备选与否决

- ①只给 `symbol-body` 补一行 stderr 提示（治标：第三套策略仍在，`--symbol` 与 `symbol-body` 仍不同构）。
- ②读路径也改拒写（打断「先看再说」的探索流；SKILL 对部分读工具已承诺「取首个 + 提示」）。

## 后果

- 正向：纪律一致、候选结构与坐标口径统一、去重可复用、`edit-context` 不再报误导性空 callers。
- 负面：读路径响应新增字段（additive）；三处调用点一次迁移。
- 合规验证：三档策略同输入输出差异单测；唯一命中 wire 零变化；`find_symbol_range` 不再作为独立匹配实现存在。
- 重新审视触发：出现第四种寻址入口（如跨语言符号解析）时。
