//! tools-schema 自省导出（GH#13）——宿主（headless agent 基座）直接读 exe 声明的
//! 工具定义自动注册，消灭下游手写映射表漂移。
//!
//! 单一事实源 = clap derive 反射（[`crate::Cli::command`]）；kind / supports_dry_run
//! 复用 `supervisor::undo::WRITE_TOOLS` 谓词（禁第三份写类清单）；shell_cmd 复用
//! 本模块 [`SHELL_TOOLS`]（dispatch 与 builder 同表）。
//!
//! 面的边界：本模块导出的是 **CLI 面**（clap 子命令 schema）；daemon `/tools`
//! wire 面的目录是 `docs/rpc-catalog.json` + `supervisor::catalog` 内嵌源——
//! 两码事，勿互相同步（contract.md §1 双源纪律只管 wire 面）。

use std::any::TypeId;

use clap::{Arg, ArgAction, Command, CommandFactory};
use serde_json::{Value, json};

use supervisor::undo::is_write_tool;

/// shell JSONL 可透传的工具名 = daemon `/tools/{name}` 分发面。
/// 唯一事实源：`dispatch_shell_cmd_with`（main.rs，shell 循环的实际分发点）用本表
/// `contains` 匹配，tools-schema builder 用本表填 `shell_cmd` —— 禁再列第二份副本。
/// `status` / `exit` / `__schema__` 是 shell 协议内建（非 LSP 工具），不在本表。
pub(crate) const SHELL_TOOLS: &[&str] = &[
    "overview",
    "symbol-tree",
    "hover",
    "diagnostics",
    "def",
    "refs",
    "containing-symbol",
    "defining-symbol",
    "signature-help",
    "symbol-body",
    "replace-body",
    "completion",
    "search",
    "find-symbol",
    "find-implementations",
    "rename-symbol",
    "code-action",
    "format",
    "format-range",
    "inlay-hint",
    "document-highlight",
    "folding-range",
    "semantic-tokens",
    "code-lens",
    "document-link",
    "call-hierarchy",
    "type-hierarchy",
    "moniker",
    "workspace-diagnostic",
    "read-file",
    "list-dir",
    "find-file",
    "find-referencing-symbols",
    "find-referencing-code-snippets",
    "replace-text-in-symbol",
    "insert-text-after-symbol",
    "insert-text-before-symbol",
    "delete-text-in-symbol",
    "safe-delete-symbol",
    "insert-at-line",
    "replace-lines",
    "delete-lines",
    // 内容寻址编辑（omp edit 语义，bd serena-rust-294o）。
    "fuzzy-edit",
    // IDE undo/redo（事务版快照栈）+ 新建文件 —— supervisor 侧 tool 层实现。
    "create-text-file",
    "undo",
    "redo",
    // recipe 批1 地基三原子命令。
    "test",
    "diff",
    "find-test",
    // recipe 批4 编排层单入口。
    "recipe",
];

/// resolve_with_alias（main.rs `fn resolve_with_alias`，clap 解析后的 CLI 归一层）
/// 旗标↔旗标拼写别名对 (alias, canonical)。反射看不见该层——手工镜像，仅收
/// 旗标级对；「位置参 ↔ 旗标」类 merge（text/symbol 等）在 args 里已是两个独立
/// 入口，不在此列。漂移守卫：`flag_aliases_exist_in_clap_surface` 断言两侧旗标
/// 都在该工具的 clap 反射面，旗标改名即红。
const FLAG_ALIASES: &[(&str, &[(&str, &str)])] = &[(
    "read-file",
    &[("--start", "--start-line"), ("--end", "--end-line")],
)];

/// shell 模式 args 里直传的正文载荷字段（wire 键名；CLI 侧 --with/--with-file 等
/// 旗标经 tool_request 归一后的终态键）。写类工具无正文直传（delete-lines、
/// rename-symbol 等）不出现在此表 → schema 输出 null。权威锚点（防漂移双保险）：
/// - daemon 侧解析 = supervisor/src/lib.rs `execute_tool` → dispatch_tool 各工具
/// - 参数表键名 = supervisor/src/catalog.rs（守卫测试逐条对账）
/// - CLI 侧归一 = main.rs `tool_request`（--with 落回 new_body / content 等）
const SHELL_BODY_FIELDS: &[(&str, &[&str])] = &[
    ("replace-body", &["new_body"]),
    ("replace-text-in-symbol", &["old_text", "new_text"]),
    ("insert-text-before-symbol", &["text"]),
    ("insert-text-after-symbol", &["text"]),
    ("insert-at-line", &["content"]),
    ("replace-lines", &["content"]),
    ("fuzzy-edit", &["old_string", "new_string"]),
    ("create-text-file", &["content"]),
];

/// 数值参数类型的 TypeId 表（derive 的 Ranged*ValueParser 经 blanket impl 上报
/// Value 泛型类型；与 type_id() 返回的 AnyValueId 判等）。`TypeId::of` 在钉版
/// 1.89 尚非 const fn → 运行期数组，非 const 表。
fn numeric_arg_types() -> [TypeId; 10] {
    [
        TypeId::of::<u8>(),
        TypeId::of::<u16>(),
        TypeId::of::<u32>(),
        TypeId::of::<u64>(),
        TypeId::of::<usize>(),
        TypeId::of::<i8>(),
        TypeId::of::<i16>(),
        TypeId::of::<i32>(),
        TypeId::of::<i64>(),
        TypeId::of::<isize>(),
    ]
}

/// ADR-0016 #6（bd w7ma）：wait-ready 两类 probe 结果值的单源常量（payload 与
/// 词表同源，禁散落字符串字面量）。
pub(crate) const PROBE_ANSWERED_EMPTY: &str = "probe-answered-empty";
pub(crate) const PROBE_TIMEOUT_REASON: &str = "probe_timeout";

/// degraded / wait-ready probe-result 词表单源（ADR-0016 #6）：每个值必须回答
/// 「枚举值 + 触发条件 + 自救动作」——无自救动作的值不进表。`family="degraded"`
/// 值由 supervisor::Degraded 镜像（对账测试锁一致）；`family="probe_result"` 是
/// wait-ready 的另一族（reason / degraded 口径）。
struct DegradedVocabEntry {
    value: &'static str,
    family: &'static str,
    trigger: &'static str,
    self_rescue: &'static str,
    action: &'static str,
}

const DEGRADED_VOCABULARY: &[DegradedVocabEntry] = &[
    DegradedVocabEntry {
        value: "partial",
        family: "degraded",
        trigger: "this find-symbol query: at least one language server timed out or errored while another returned hits — results are incomplete",
        self_rescue: "warm",
        action: "run `wait-ready --stage symbol` or retry after the index warms",
    },
    DegradedVocabEntry {
        value: "semantic-pending",
        family: "degraded",
        trigger: "this query returned empty while its tool family's readiness is not proven: references tools before the semantic layer is proven, or find-symbol/overview while the symbol index is not confirmed (hover/semantic readiness does not cover it); also any query-level timeout/error",
        self_rescue: "warm",
        action: "wait for the tool family stage (`wait-ready --stage def` for references, `wait-ready --stage symbol` for find-symbol/overview), or retry after warming",
    },
    DegradedVocabEntry {
        value: "syntax-only",
        family: "degraded",
        trigger: "workspace/symbol unavailable while indexing — hits merged from the documentSymbol cache layer of specific files (partial, not a full workspace/symbol answer)",
        self_rescue: "warm",
        action: "run `wait-ready --stage semantic` and rerun for the full workspace/symbol result",
    },
    DegradedVocabEntry {
        value: "semantic-only",
        family: "degraded",
        trigger: "references tools found zero references after excluding the definition/query point itself (refs_excluding_self_empty) while the semantic layer is proven ready; orphan files are outside the semantic graph",
        self_rescue: "search",
        action: "verify with `search <name>` (text layer) before treating the impact surface as complete",
    },
    DegradedVocabEntry {
        value: PROBE_ANSWERED_EMPTY,
        family: "probe_result",
        trigger: "wait-ready --stage semantic|def: probes answered successfully and stayed empty for consecutive rounds past the time floor; ready=true means the LS answers, not that semantic content exists",
        self_rescue: "none",
        action: "none — treat semantic emptiness as the language/fixture form (ready is acknowledged); no further wait needed",
    },
    DegradedVocabEntry {
        value: PROBE_TIMEOUT_REASON,
        family: "probe_result",
        trigger: "wait-ready: 3 consecutive probe timeouts (without --wait-until-ready) or the wait budget expired; ready=false",
        self_rescue: "none",
        action: "the probe file may be orphaned (not in the module tree) — switch to a wired file or check mod declarations, then rerun wait-ready",
    },
];

fn degraded_vocabulary_json() -> Value {
    Value::Array(
        DEGRADED_VOCABULARY
            .iter()
            .map(|e| {
                json!({
                    "value": e.value,
                    "family": e.family,
                    "trigger": e.trigger,
                    "self_rescue": e.self_rescue,
                    "action": e.action,
                })
            })
            .collect(),
    )
}

/// tools-schema 顶层文档：`{"name","version","input_line_base","output_line_base",
/// "file_ref_format","lsp_raw_supported","symbol_kind_vocabulary",
/// "completion_kind_vocabulary","shell_supported","degraded_vocabulary","tools"}`。
/// 纯函数（无 daemon、无 IO）—— `tools-schema` 子命令与 shell `__schema__` 内建
/// 共用本 builder，禁两份实现。
pub(crate) fn tools_schema_json() -> Value {
    // build() 先行：derive 的位置参 index（1-based）与 help 子命令/全局参传播
    // 都在 build 期落定——不 build 则 get_index() 恒 None。反射面过滤三类注入物：
    // help 元命令、help 旗标、传播进来的顶层全局旗（per-tool args 只收自家参数）。
    let mut cmd = crate::Cli::command();
    cmd.build();
    // 行为承诺单源 = supervisor catalog；tools-schema 只做透传，禁在此维护第二份词表。
    let catalog = supervisor::catalog::catalog();
    let input_line_base = catalog
        .get("input_line_base")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);
    let output_line_base = catalog
        .get("output_line_base")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);
    let file_ref_format = catalog
        .get("file_ref_format")
        .and_then(|v| v.as_str())
        .unwrap_or("repo-relative-posix");
    let lsp_raw_supported = catalog
        .get("lsp_raw_supported")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let symbol_kind_vocabulary = catalog
        .get("symbol_kind_vocabulary")
        .cloned()
        .unwrap_or_else(|| json!(supervisor::wire_pos::SYMBOL_KIND_VOCABULARY));
    let completion_kind_vocabulary = catalog
        .get("completion_kind_vocabulary")
        .cloned()
        .unwrap_or_else(|| json!(supervisor::wire_pos::COMPLETION_KIND_VOCABULARY));
    let catalog_tools = catalog.get("tools").and_then(|t| t.as_object());
    let tools: Vec<Value> = cmd
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .map(|sub| {
            tool_schema(
                sub,
                catalog_tools.and_then(|tools| tools.get(sub.get_name())),
                input_line_base,
                output_line_base,
                file_ref_format,
            )
        })
        .collect();
    json!({
        "name": cmd.get_name(),
        "version": env!("CARGO_PKG_VERSION"),
        "input_line_base": input_line_base,
        "output_line_base": output_line_base,
        "file_ref_format": file_ref_format,
        "lsp_raw_supported": lsp_raw_supported,
        "symbol_kind_vocabulary": symbol_kind_vocabulary,
        "completion_kind_vocabulary": completion_kind_vocabulary,
        "shell_supported": true,
        "degraded_vocabulary": degraded_vocabulary_json(),
        "tools": tools,
    })
}

/// 单个子命令的 tool 文档。`name` = snake 形态（宿主侧标识符习惯），`cli_name`
/// = clap 派生的 kebab 名（argv 实际拼写）。`shell_cmd` = shell JSONL `cmd` 字段
/// 接受的值（= cli_name；不在 shell 分发表则为 null，如 status/doctor 等管理面）。
fn tool_schema(
    sub: &Command,
    catalog_entry: Option<&Value>,
    default_input_line_base: u64,
    default_output_line_base: u64,
    default_file_ref_format: &str,
) -> Value {
    let cli_name = sub.get_name().to_string();
    let write = is_write_tool(&cli_name);
    let args: Vec<Value> = sub
        .get_arguments()
        .filter(|a| a.get_id().as_str() != "help" && !a.is_global_set())
        .map(arg_schema)
        .collect();

    let mut aliases: Vec<String> = Vec::new();
    // 与 args 同一过滤：help 旗标与传播进来的顶层全局旗不属于工具自身别名面。
    for a in sub
        .get_arguments()
        .filter(|a| a.get_id().as_str() != "help" && !a.is_global_set())
    {
        for l in long_aliases(a) {
            if !aliases.contains(&l) {
                aliases.push(l);
            }
        }
    }
    for (tool, pairs) in FLAG_ALIASES {
        if *tool == cli_name {
            for (alias, canonical) in *pairs {
                for f in [(*alias).to_string(), (*canonical).to_string()] {
                    if !aliases.contains(&f) {
                        aliases.push(f);
                    }
                }
            }
        }
    }

    let body_fields = SHELL_BODY_FIELDS
        .iter()
        .find(|(t, _)| *t == cli_name)
        .map(|(_, fields)| {
            fields
                .iter()
                .map(|f| ((*f).to_string(), json!(f)))
                .collect::<serde_json::Map<String, Value>>()
        });

    let shell_cmd = SHELL_TOOLS
        .contains(&cli_name.as_str())
        .then(|| cli_name.clone());
    let input_line_base = catalog_entry
        .and_then(|e| e.get("input_line_base"))
        .and_then(|v| v.as_u64())
        .unwrap_or(default_input_line_base);
    let output_line_base = catalog_entry
        .and_then(|e| e.get("output_line_base"))
        .and_then(|v| v.as_u64())
        .unwrap_or(default_output_line_base);
    let file_ref_format = catalog_entry
        .and_then(|e| e.get("file_ref_format"))
        .and_then(|v| v.as_str())
        .unwrap_or(default_file_ref_format);
    let mut out = json!({
        "name": cli_name.replace('-', "_"),
        "cli_name": cli_name,
        "shell_cmd": shell_cmd,
        "description": sub.get_about().map(|s| s.to_string()).unwrap_or_default(),
        "kind": if write { "write" } else { "read" },
        "input_line_base": input_line_base,
        "output_line_base": output_line_base,
        "file_ref_format": file_ref_format,
        "args": args,
        "aliases": aliases,
        // stdin 面：CLI 无逐工具 stdin 通道（lint-shell 的 --cmd-stdin 是自家旗，
        // shell 的 stdin 是 JSONL 协议通道本身），恒 false。
        "supports_stdin": false,
        // dry-run 消费面与写类判定同源：supervisor execute_tool 只对 WRITE_TOOLS
        // 工具读 args.dry_run（lib.rs dry_run 门）。
        "supports_dry_run": write,
        "shell_body_fields": body_fields,
    });
    if let Some(behaviors) = catalog_entry.and_then(|e| e.get("behaviors")) {
        out["behaviors"] = behaviors.clone();
    }
    // ADR-0016 #4（bd 0w42）：wait-ready 就绪档位覆盖的工具族（wait-ready 响应
    // 与合成 ready_payload 同源）。
    if cli_name == "wait-ready" {
        out["readiness_coverage"] = crate::readiness_contract_json();
    }
    out
}

/// 单个参数的文档。`position` = clap 位置参 index（1-based）转 0-based，旗标为
/// null；`flag` = long 形态（`--file`），位置参为 null。`default` = 默认值字符串
/// 化（无默认 → null）。`aliases` = long 别名（含 visible 与 hidden，不含 short）。
fn arg_schema(a: &Arg) -> Value {
    let index = a.get_index();
    let defaults: Vec<String> = a
        .get_default_values()
        .iter()
        .map(|v| v.to_string_lossy().into_owned())
        .collect();
    let default = if defaults.is_empty() {
        Value::Null
    } else {
        json!(defaults.join(" "))
    };
    let flag_aliases: Vec<String> = long_aliases(a)
        .into_iter()
        .skip(1) // [0] = long 本体，flag 字段已携带
        .collect();
    json!({
        "name": a.get_id().as_str(),
        "flag": a.get_long().map(|l| format!("--{l}")),
        "position": index.map(|i| i - 1),
        "type": arg_type(a),
        "required": a.is_required_set(),
        "description": a.get_help().map(|s| s.to_string()).unwrap_or_default(),
        "default": default,
        "aliases": flag_aliases,
    })
}

/// 参数的 long 别名全集：[long 本体, visible 别名…, hidden 别名…]；位置参返空。
fn long_aliases(a: &Arg) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(longs) = a.get_long_and_visible_aliases() {
        out.extend(longs.iter().map(|l| format!("--{l}")));
    }
    if let Some(hidden) = a.get_aliases() {
        out.extend(hidden.iter().map(|l| format!("--{l}")));
    }
    out
}

/// 参数类型：旗标 action → bool；数值解析器 → number；其余（String / value_enum /
/// OsString）→ string。类型名取自 ValueParser 的 Value 泛型（clap blanket impl）。
fn arg_type(a: &Arg) -> &'static str {
    match a.get_action() {
        ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count => return "bool",
        _ => {}
    }
    let tid = a.get_value_parser().type_id();
    if numeric_arg_types().iter().any(|t| tid == *t) {
        "number"
    } else if tid == TypeId::of::<bool>() {
        "bool"
    } else {
        "string"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_client;

    fn schema() -> Value {
        tools_schema_json()
    }

    fn find_tool<'a>(v: &'a Value, cli_name: &str) -> &'a Value {
        v["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .find(|t| t["cli_name"] == json!(cli_name))
            .unwrap_or_else(|| panic!("tool {cli_name} missing from schema"))
    }

    fn catalog() -> Value {
        supervisor::catalog::catalog()
    }

    #[test]
    fn kind_samples_write_and_read() {
        let v = schema();
        // 写类权威 = supervisor::undo::WRITE_TOOLS（format/format-range 只返
        // TextEdit 不写盘，不在名单 → read）。
        assert_eq!(find_tool(&v, "replace-body")["kind"], json!("write"));
        assert_eq!(
            find_tool(&v, "replace-body")["supports_dry_run"],
            json!(true)
        );
        assert_eq!(find_tool(&v, "overview")["kind"], json!("read"));
        assert_eq!(find_tool(&v, "overview")["supports_dry_run"], json!(false));
        // undo 改账本但不在 WRITE_TOOLS（自身按事务实现）——权威名单说了算。
        assert_eq!(find_tool(&v, "undo")["kind"], json!("read"));
        assert_eq!(find_tool(&v, "format")["kind"], json!("read"));
    }

    #[test]
    fn read_file_aliases_contain_line_flag_pair() {
        let v = schema();
        let aliases = find_tool(&v, "read-file")["aliases"]
            .as_array()
            .expect("aliases array");
        for want in ["--start", "--start-line", "--end", "--end-line"] {
            assert!(
                aliases.contains(&json!(want)),
                "read-file aliases 缺 {want}: {aliases:?}"
            );
        }
        // 旗标本体也是独立 args 入口（resolve_with_alias 归一层之外的 clap 面）。
        let flags: Vec<&str> = find_tool(&v, "read-file")["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(|a| a["flag"].as_str())
            .collect();
        for want in ["--start", "--start-line", "--end", "--end-line"] {
            assert!(flags.contains(&want), "read-file args 缺旗标 {want}");
        }
    }

    #[test]
    fn positional_args_zero_based_index_and_null_flag() {
        let v = schema();
        let def_args = find_tool(&v, "def")["args"].as_array().expect("args");
        assert_eq!(def_args.len(), 3, "def = file line col 三个位置参");
        for (i, name) in ["file", "line", "col"].iter().enumerate() {
            let a = &def_args[i];
            assert_eq!(a["name"], json!(name), "def 第{i}个位置参");
            assert_eq!(a["position"], json!(i), "0-based position");
            assert_eq!(a["flag"], Value::Null);
            assert!(a["required"].as_bool().unwrap());
        }
        assert_eq!(def_args[1]["type"], json!("number"));
        assert_eq!(def_args[2]["type"], json!("number"));
    }

    #[test]
    fn flag_args_have_null_position_and_kebab_flag() {
        let v = schema();
        let args = find_tool(&v, "read-file")["args"].as_array().expect("args");
        let start_line = args
            .iter()
            .find(|a| a["flag"] == json!("--start-line"))
            .expect("--start-line arg");
        assert_eq!(start_line["name"], json!("start_line"));
        assert_eq!(start_line["position"], Value::Null);
        assert_eq!(start_line["type"], json!("number"));
        assert_eq!(start_line["required"], json!(false));
    }

    #[test]
    fn required_and_default_annotations() {
        let v = schema();
        // 必填：read-file 的位置参 file；非必填：带 default 的 find-symbol --limit。
        let rf_file = find_tool(&v, "read-file")["args"]
            .as_array()
            .expect("args")
            .iter()
            .find(|a| a["name"] == json!("file"))
            .expect("file arg");
        assert_eq!(rf_file["required"], json!(true));
        let limit = find_tool(&v, "find-symbol")["args"]
            .as_array()
            .expect("args")
            .iter()
            .find(|a| a["flag"] == json!("--limit"))
            .expect("--limit arg");
        assert_eq!(limit["required"], json!(false));
        assert_eq!(limit["default"], json!("50"));
        // 无默认 → null（spec 形态）。
        let rf_file_default = &rf_file["default"];
        assert_eq!(rf_file_default, &Value::Null);
    }

    #[test]
    fn builtin_schema_never_lists_itself() {
        let v = schema();
        for t in v["tools"].as_array().expect("tools") {
            assert_ne!(t["cli_name"], json!("__schema__"));
            assert_ne!(t["shell_cmd"], json!("__schema__"));
        }
        assert!(!SHELL_TOOLS.contains(&"__schema__"));
    }

    #[test]
    fn top_level_shape_and_tool_count() {
        let v = schema();
        assert_eq!(v["name"], json!("serena-cli"));
        assert_eq!(v["version"], json!(env!("CARGO_PKG_VERSION")));
        assert_eq!(v["input_line_base"], json!(1));
        assert_eq!(v["output_line_base"], json!(1));
        assert_eq!(v["file_ref_format"], json!("repo-relative-posix"));
        assert_eq!(v["lsp_raw_supported"], json!(false));
        let sym_vocab = v["symbol_kind_vocabulary"]
            .as_array()
            .expect("symbol_kind_vocabulary");
        assert_eq!(sym_vocab.len(), 26);
        assert!(sym_vocab.contains(&json!("Function")));
        assert!(sym_vocab.contains(&json!("Struct")));
        assert!(sym_vocab.contains(&json!("Method")));
        for k in sym_vocab {
            let ks = k.as_str().expect("kind string");
            assert!(
                supervisor::wire_pos::is_valid_symbol_kind(ks),
                "symbol_kind_vocabulary 含非法项: {ks}"
            );
            assert!(
                ks.chars().next().is_some_and(|c| c.is_ascii_uppercase()),
                "symbol_kind_vocabulary 必须为 PascalCase: {ks}"
            );
        }
        let comp_vocab = v["completion_kind_vocabulary"]
            .as_array()
            .expect("completion_kind_vocabulary");
        assert_eq!(comp_vocab.len(), 25);
        assert!(
            v.get("line_base").is_none(),
            "旧顶层单值 line_base 应已拆分为 input_line_base / output_line_base"
        );
        assert_eq!(v["shell_supported"], json!(true));
        let tools = v["tools"].as_array().expect("tools array");
        for t in tools {
            assert_eq!(
                t["input_line_base"],
                json!(1),
                "{} input_line_base",
                t["cli_name"]
            );
            assert_eq!(
                t["output_line_base"],
                json!(1),
                "{} output_line_base",
                t["cli_name"]
            );
            assert_eq!(
                t["file_ref_format"],
                json!("repo-relative-posix"),
                "{} file_ref_format",
                t["cli_name"]
            );
        }
        assert!(!tools.is_empty());
        // 反射完整性：每个 clap 子命令（help 元命令过滤后）恰一文档。
        let mut c = crate::Cli::command();
        c.build();
        let clap_count = c
            .get_subcommands()
            .filter(|s| s.get_name() != "help")
            .count();
        assert_eq!(tools.len(), clap_count);
        assert_eq!(find_tool(&v, "tools-schema")["shell_cmd"], Value::Null);
    }

    #[test]
    fn supports_dry_run_matches_write_kind_for_all_tools() {
        let v = schema();
        for t in v["tools"].as_array().expect("tools") {
            let is_write = t["kind"] == json!("write");
            assert_eq!(
                t["supports_dry_run"],
                json!(is_write),
                "{}: supports_dry_run 必须与 kind 同源",
                t["cli_name"]
            );
            // build() 注入的 --help 旗标不得出现在工具别名面（e2e 实测泄漏后补锁；
            // 本地旗可与全局旗同名——uninstall 自有 --json 属合法，不能按名查全局）。
            let aliases = t["aliases"].as_array().expect("aliases");
            assert!(
                !aliases.contains(&json!("--help")),
                "{}: aliases 混入注入物 --help",
                t["cli_name"]
            );
        }
        // def 纯位置参无旗标：传播过滤后别名面必须全空。
        assert_eq!(
            find_tool(&v, "def")["aliases"].as_array().expect("aliases"),
            &Vec::<Value>::new()
        );
    }

    #[test]
    fn shell_body_fields_samples_and_nulls() {
        let v = schema();
        assert_eq!(
            find_tool(&v, "replace-body")["shell_body_fields"],
            json!({"new_body": "new_body"})
        );
        assert_eq!(
            find_tool(&v, "replace-text-in-symbol")["shell_body_fields"],
            json!({"old_text": "old_text", "new_text": "new_text"})
        );
        // 非写类 / 写类无正文直传 → null。
        assert_eq!(find_tool(&v, "overview")["shell_body_fields"], Value::Null);
        assert_eq!(
            find_tool(&v, "delete-lines")["shell_body_fields"],
            Value::Null
        );
    }

    // ---- 漂移守卫（GH#13 痛点：下游手写映射表漂移）----

    #[test]
    fn shell_dispatchable_tools_exist_in_supervisor_catalog() {
        let v = schema();
        let names = supervisor::catalog::catalog_tool_names();
        for t in v["tools"].as_array().expect("tools") {
            if let Some(cmd) = t["shell_cmd"].as_str() {
                assert!(
                    names.iter().any(|n| n == cmd),
                    "shell_cmd {cmd} 不在 supervisor catalog —— CLI shell 面与 daemon 工具面漂移"
                );
            }
        }
    }

    #[test]
    fn shell_tools_table_fully_represented_in_schema() {
        // dispatch 表 ↔ builder 反射双向锁：改 main.rs 分发或改 clap 枚举漏同步即红。
        let v = schema();
        let dispatched: Vec<&str> = v["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|t| t["shell_cmd"].as_str())
            .collect();
        assert_eq!(
            dispatched.len(),
            SHELL_TOOLS.len(),
            "shell_cmd 数量与 SHELL_TOOLS 不一致"
        );
        for cmd in SHELL_TOOLS {
            assert!(
                dispatched.contains(cmd),
                "SHELL_TOOLS 的 {cmd} 在 schema 里没有 shell_cmd"
            );
        }
    }

    #[test]
    fn shell_body_fields_exist_in_catalog() {
        let cat = catalog();
        for (tool, fields) in SHELL_BODY_FIELDS {
            let args = &cat["tools"][tool]["args"];
            assert!(
                args.is_object(),
                "catalog 缺 {tool} 条目（supervisor 工具面漂移）"
            );
            for f in *fields {
                assert!(
                    args.get(*f).is_some(),
                    "{tool} 的 body 字段 {f} 不在 catalog 参数表（改字段名须同步 SHELL_BODY_FIELDS）"
                );
            }
        }
    }

    #[test]
    fn flag_aliases_exist_in_clap_surface() {
        let v = schema();
        for (tool, pairs) in FLAG_ALIASES {
            let args = find_tool(&v, tool)["args"].as_array().expect("args");
            let flags: Vec<&str> = args.iter().filter_map(|a| a["flag"].as_str()).collect();
            for (alias, canonical) in *pairs {
                assert!(
                    flags.contains(alias),
                    "{tool} 的别名旗标 {alias} 已不在 clap 面（resolve_with_alias/枚举漂移）"
                );
                assert!(
                    flags.contains(canonical),
                    "{tool} 的规范旗标 {canonical} 已不在 clap 面"
                );
            }
        }
    }

    // ---- 文档对账守卫（kx03：SKILL / catalog behaviors / 枚举三源不许漂移）----

    fn skill_md() -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/serena-cli/SKILL.md");
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    fn quick_ref_segments(skill: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut in_section = false;
        for line in skill.lines() {
            if line.starts_with("## ") {
                in_section = line.starts_with("## 命令速查");
                continue;
            }
            if in_section {
                out.extend(line.split('·').map(|s| s.trim().to_string()));
            }
        }
        out
    }

    /// 在命令速查段里找「以 tool 名开头」的命令片段（返回从工具名起算的切片）。
    /// 词边界包含判据（避免短 token 如 `age` 被 `message` 误命中）。
    fn contains_token(hay: &str, token: &str) -> bool {
        hay.match_indices(token).any(|(i, _)| {
            let before = hay[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            let after = hay[i + token.len()..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            before && after
        })
    }

    /// 在命令速查段里找「以 tool 名开头」的命令片段（返回从工具名起算的切片）。
    /// 同行的 undo/redo 共享一行——按 · 切分后各自拥有独立片段，flag 不在本工具
    /// 片段里即判漏（防止 undo 的 --steps 替 redo 顶包）。
    fn segment_for_tool<'a>(segments: &'a [String], tool: &str) -> Option<&'a str> {
        segments.iter().find_map(|seg| {
            let mut from = 0usize;
            while let Some(pos) = seg[from..].find(tool) {
                let start = from + pos;
                let end = start + tool.len();
                let prev_ok = seg[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| matches!(c, ' ' | '|' | '(' | '（'));
                let next_ok = seg[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| matches!(c, '(' | '（' | ' ' | '·'));
                if prev_ok && next_ok {
                    return Some(&seg[start..]);
                }
                from = start + 1;
            }
            None
        })
    }

    #[test]
    fn skill_quickref_covers_catalog_cli_flags() {
        let v = schema();
        let cat = catalog();
        let segments = quick_ref_segments(&skill_md());
        let mut issues: Vec<String> = Vec::new();
        let mut root = crate::Cli::command();
        root.build();
        let global_flags: Vec<String> = root
            .get_arguments()
            .filter(|a| a.is_global_set())
            .filter_map(|a| a.get_long().map(|l| format!("--{l}")))
            .collect();
        for (tool, def) in cat["tools"].as_object().expect("tools") {
            let Some(flags) = def
                .get("behaviors")
                .and_then(|b| b.get("cli_flags"))
                .and_then(|f| f.as_array())
            else {
                continue;
            };
            let tool_flags: Vec<&str> = find_tool(&v, tool)["args"]
                .as_array()
                .expect("args")
                .iter()
                .filter_map(|a| a["flag"].as_str())
                .collect();
            let segment = segment_for_tool(&segments, tool).unwrap_or("");
            for flag in flags {
                let flag = flag.as_str().expect("cli_flags 元素为字符串");
                assert!(
                    tool_flags.contains(&flag) || global_flags.iter().any(|g| g == flag),
                    "{tool}.behaviors.cli_flags 声明 {flag} 但不在 clap 面（tool flags={tool_flags:?}）"
                );
                if segment.is_empty() {
                    issues.push(format!("{tool}: SKILL 命令速查缺 `{tool}` 条目"));
                } else if !segment.contains(flag) {
                    issues.push(format!(
                        "{tool}: SKILL 命令速查条目未记载 {flag}（片段: {segment}）"
                    ));
                }
            }
        }
        assert!(
            issues.is_empty(),
            "catalog cli_flags ↔ SKILL 命令速查对账失配:\n{}",
            issues.join("\n")
        );
    }

    /// ADR-0016 #6（bd w7ma）：tools-schema `degraded_vocabulary` 是词表单源——
    /// 覆盖 supervisor::Degraded 全部枚举值 + wait-ready 的 probe_result 族；
    /// 每值必须有 trigger + action + self_rescue ∈ {warm, search, none}。
    #[test]
    fn degraded_vocabulary_single_source_covers_enum_and_probe_results() {
        use supervisor::Degraded;
        let v = schema();
        let vocab = v["degraded_vocabulary"]
            .as_array()
            .expect("degraded_vocabulary array");
        let mut degraded_vals: Vec<&str> = Vec::new();
        for e in vocab {
            let val = e["value"].as_str().expect("value");
            let family = e["family"].as_str().expect("family");
            assert!(
                family == "degraded" || family == "probe_result",
                "{val}: family 必须是 degraded|probe_result: {family}"
            );
            assert!(
                e["trigger"].as_str().is_some_and(|s| !s.trim().is_empty()),
                "{val}: trigger 必填（触发条件）"
            );
            assert!(
                e["action"].as_str().is_some_and(|s| !s.trim().is_empty()),
                "{val}: action 必填（下一步自救动作）"
            );
            let rescue = e["self_rescue"].as_str().expect("self_rescue");
            assert!(
                ["warm", "search", "none"].contains(&rescue),
                "{val}: self_rescue={rescue} 不在 warm|search|none"
            );
            if family == "degraded" {
                degraded_vals.push(val);
            }
        }
        let enum_vals: Vec<&str> = [
            Degraded::Partial,
            Degraded::SemanticPending,
            Degraded::SyntaxOnly,
            Degraded::SemanticOnly,
        ]
        .iter()
        .map(|d| d.as_str())
        .collect();
        for want in enum_vals {
            assert!(
                degraded_vals.contains(&want),
                "Degraded::{want} 未进 degraded_vocabulary（单源漏项）"
            );
        }
        for probe in [PROBE_ANSWERED_EMPTY, PROBE_TIMEOUT_REASON] {
            assert!(
                vocab
                    .iter()
                    .any(|e| e["value"] == json!(probe) && e["family"] == json!("probe_result")),
                "wait-ready probe_result `{probe}` 未进词表"
            );
        }
        // 词表值不重复。
        let mut seen = std::collections::HashSet::new();
        for e in vocab {
            let val = e["value"].as_str().unwrap();
            assert!(seen.insert(val.to_string()), "词表重复值: {val}");
        }
        // 触发条件/自救动作不是占位符。
        assert!(
            vocab.iter().any(|e| e["value"] == json!("semantic-only")
                && e["self_rescue"] == json!("search")
                && e["action"].as_str().unwrap().contains("search")),
            "semantic-only 自救动作必须是 search 文本层复核"
        );
        assert!(
            vocab
                .iter()
                .any(|e| e["value"] == json!(PROBE_ANSWERED_EMPTY)
                    && e["self_rescue"] == json!("none")),
            "probe-answered-empty 语义=已就绪无需再等（self_rescue none）"
        );
    }

    /// SKILL.md 的 degraded 令牌 ⊆ tools-schema 词表（SKILL ↔ schema 对账）；
    /// catalog 的 *_degraded 行为值同样 ⊆ 词表且 SKILL 有记。
    #[test]
    fn skill_degraded_values_exist_in_tools_schema_vocabulary() {
        let v = schema();
        let known: Vec<String> = v["degraded_vocabulary"]
            .as_array()
            .expect("degraded_vocabulary")
            .iter()
            .filter_map(|e| e["value"].as_str().map(str::to_string))
            .collect();
        let skill = skill_md();
        let mut issues: Vec<String> = Vec::new();
        let mut found = Vec::new();
        for (idx, _) in skill.match_indices("degraded") {
            let rest = &skill[idx + "degraded".len()..];
            let val: String = rest
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '=' | '"' | '\'' | '`')
                })
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            if !val.is_empty() {
                assert!(
                    known.iter().any(|k| k == &val),
                    "SKILL 的 degraded 值 `{val}` 不在 tools-schema 词表 {known:?}"
                );
                found.push(val);
            }
        }
        assert!(!found.is_empty(), "SKILL 应至少有一条 degraded 承诺可对账");
        let cat = catalog();
        let segments = quick_ref_segments(&skill);
        let mut saw_degraded_behavior = 0usize;
        for (tool, def) in cat["tools"].as_object().expect("tools") {
            let Some(beh) = def.get("behaviors").and_then(|b| b.as_object()) else {
                continue;
            };
            for (k, v) in beh {
                if k.ends_with("_degraded") {
                    let val = v.as_str().expect("degraded behavior 必须为字符串");
                    assert!(
                        known.iter().any(|known_val| known_val == val),
                        "{tool}.behaviors.{k}={val} 不在 tools-schema 词表 {known:?}"
                    );
                    if !contains_token(&skill, val) {
                        issues.push(format!("{tool}.behaviors.{k}={val} 未在 SKILL 记明"));
                    }
                    saw_degraded_behavior += 1;
                }
            }
            // 行为承诺字面量必须在 SKILL 命令速查对应条目或全文出现（写门/undo/
            // redo 这类「查不到」失配的自动抓取）。
            if let Some(order) = beh.get("steps_order").and_then(|v| v.as_str())
                && !segments
                    .iter()
                    .any(|s| s.contains(tool) && s.contains(order))
            {
                issues.push(format!(
                    "{tool}.behaviors.steps_order={order} 未在 SKILL 命令速查 `{tool}` 条目记明"
                ));
            }
            if let Some(reason) = beh.get("write_gate_reason").and_then(|v| v.as_str())
                && !contains_token(&skill, reason)
            {
                issues.push(format!(
                    "{tool}.behaviors.write_gate_reason={reason} 未在 SKILL 写门谓词记明"
                ));
            }
            if let Some(branch) = beh.get("redo_branch").and_then(|v| v.as_str())
                && !contains_token(&skill, branch)
            {
                issues.push(format!(
                    "{tool}.behaviors.redo_branch={branch} 未在 SKILL 记明"
                ));
            }
            for key in ["list_branch_fields", "eviction_reasons"] {
                if let Some(items) = beh.get(key).and_then(|v| v.as_array()) {
                    for item in items {
                        let token = item.as_str().expect("behavior 列表元素为字符串");
                        if !contains_token(&skill, token) {
                            issues
                                .push(format!("{tool}.behaviors.{key} 的 {token} 未在 SKILL 记明"));
                        }
                    }
                }
            }
        }
        assert!(
            issues.is_empty(),
            "SKILL 未覆盖 catalog 行为承诺:\n{}",
            issues.join("\n")
        );
        assert!(
            saw_degraded_behavior >= 2,
            "catalog 应至少声明若干 degraded 行为可对账"
        );
    }

    #[test]
    fn skill_error_codes_exist_in_wire_error_code_enum() {
        use daemon::dto::WireErrorCode;
        let codes: Vec<String> = [
            WireErrorCode::BadArgs,
            WireErrorCode::LsNotInstalled,
            WireErrorCode::LsSpawnFailed,
            WireErrorCode::LsNotReady,
            WireErrorCode::LsTerminated,
            WireErrorCode::LsTimeout,
            WireErrorCode::RpcError,
            WireErrorCode::WriteConflict,
            WireErrorCode::Internal,
            WireErrorCode::DaemonDraining,
            WireErrorCode::StaleRead,
            WireErrorCode::AmbiguousSymbol,
        ]
        .iter()
        .map(|c| {
            serde_json::to_value(c)
                .expect("serialize WireErrorCode")
                .as_str()
                .expect("SCREAMING_SNAKE_CASE string")
                .to_string()
        })
        .collect();
        let skill = skill_md();
        let mut checked = 0usize;
        let mut in_code = false;
        for piece in skill.split('`') {
            if !in_code {
                in_code = true;
                continue;
            }
            in_code = false;
            let token = piece.trim();
            let looks_like_code = !token.is_empty()
                && token
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && token.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            if !looks_like_code {
                continue;
            }
            // 环境变量/常量名不是错误码（SERENA_* / MATLAB_* / 写门谓词常量）。
            if token.starts_with("SERENA_")
                || token.starts_with("MATLAB_")
                || token == "WRITE_GATE_PREDICATE"
            {
                continue;
            }
            assert!(
                codes.iter().any(|c| c == token),
                "SKILL 提到的错误码 `{token}` 不在 WireErrorCode 表 {codes:?}"
            );
            checked += 1;
        }
        assert!(checked >= 5, "SKILL 至少提到若干错误码可对账: {checked}");
    }

    /// ADR-0016 #4（bd 0w42）：tools-schema 的 wait-ready 就绪契约声明各档覆盖
    /// 工具族（symbol → find-symbol/overview；semantic → hover/def/refs），
    /// 且与 wait-ready 响应载荷（covers/not_covered）同源。
    #[test]
    fn wait_ready_schema_declares_readiness_coverage_and_not_covered() {
        let v = schema();
        let cov = &find_tool(&v, "wait-ready")["readiness_coverage"];
        assert_eq!(cov["default_stage"], json!("semantic"));
        assert_eq!(
            cov["stages"]["symbol"]["covers"],
            json!(["find-symbol", "overview"])
        );
        assert_eq!(
            cov["stages"]["semantic"]["covers"],
            json!(["hover", "def", "refs"])
        );
        assert_eq!(cov["stages"]["def"]["covers"], json!(["def", "refs"]));
        assert_eq!(
            cov["stages"]["indexing"]["covers"],
            json!(["find-symbol", "overview", "hover", "def", "refs"])
        );
        // 默认档就绪 → 未覆盖族 = 符号索引族（含 not_covered_hint 指引 --stage symbol）。
        let ready = crate::ready_payload(crate::WaitStage::Semantic, None);
        assert_eq!(ready["ready"], json!(true));
        assert_eq!(ready["covers"], json!(["hover", "def", "refs"]));
        assert_eq!(ready["not_covered"], json!(["find-symbol", "overview"]));
        assert!(
            ready["not_covered_hint"]
                .as_str()
                .unwrap()
                .contains("--stage symbol"),
            "not_covered_hint 必须指向自救档: {ready}"
        );
        // advances stage 无未覆盖族 → 省略 hint。
        let symbol = crate::ready_payload(crate::WaitStage::Symbol, None);
        assert_eq!(symbol["not_covered"], json!(["hover", "def", "refs"]));
        let all = crate::ready_payload(crate::WaitStage::Indexing, None);
        assert_eq!(all["not_covered"], json!([]));
        assert!(all.get("not_covered_hint").is_none());
        // empty-ready 载荷 = ready payload + degraded 值。
        let empty = crate::semantic_empty_ready_payload(crate::WaitStage::Semantic);
        assert_eq!(empty["degraded"], json!(PROBE_ANSWERED_EMPTY));
    }

    /// ADR-0016 #5 / bd 0w42：catalog 的 find-symbol 声明 lang 参数与无 lang
    /// 选择策略（语言证据 → 多 LS 并集 / 无证据 BAD_ARGS 要求 --lang），
    /// 与 CLI help 文案一致。
    #[test]
    fn find_symbol_catalog_declares_lang_arg_and_no_lang_strategy() {
        let cat = catalog();
        let fs = &cat["tools"]["find-symbol"];
        assert_eq!(fs["args"]["lang"]["type"], json!("string"));
        let desc = fs["args"]["lang"]["description"].as_str().unwrap();
        assert!(
            desc.contains("language evidence")
                && desc.contains("union")
                && desc.contains("BAD_ARGS")
                && desc.contains("--lang"),
            "lang arg 描述缺策略: {desc}"
        );
        let strategy = fs["behaviors"]["lang_omitted_strategy"].as_str().unwrap();
        assert!(
            strategy.contains("multi-LS union") && strategy.contains("BAD_ARGS"),
            "lang_omitted_strategy: {strategy}"
        );
        assert_eq!(fs["behaviors"]["lang_arg"], json!("lang"));
        // CLI help 同为一条叙事：全局 --lang + find-symbol 子命令 help。
        let mut cmd = crate::Cli::command();
        cmd.build();
        let lang_help = cmd
            .get_arguments()
            .find(|a| a.get_long() == Some("lang"))
            .and_then(|a| a.get_help())
            .map(|h| h.to_string())
            .expect("global --lang help");
        let fs_help = cmd
            .find_subcommand("find-symbol")
            .and_then(|s| s.get_about())
            .map(|h| h.to_string())
            .expect("find-symbol help");
        for (label, text) in [("--lang", lang_help), ("find-symbol", fs_help)] {
            assert!(
                text.contains("语言证据") && text.contains("并集") && text.contains("BAD_ARGS"),
                "{label} help 与 catalog 策略失配: {text}"
            );
        }
        // tools-schema 的 find-symbol 透传 behaviors（单源校验）。
        let v = schema();
        assert_eq!(
            find_tool(&v, "find-symbol")["behaviors"],
            fs["behaviors"],
            "find-symbol behaviors 未透传到 tools-schema"
        );
    }

    #[test]
    fn catalog_behaviors_surface_in_tools_schema() {
        let v = schema();
        let cat = catalog();
        let tools = v["tools"].as_array().expect("tools array");
        let mut checked = 0usize;
        for (name, def) in cat["tools"].as_object().expect("tools") {
            let Some(beh) = def.get("behaviors") else {
                continue;
            };
            let schema_tool = tools
                .iter()
                .find(|t| t["cli_name"] == json!(name))
                .unwrap_or_else(|| panic!("catalog 工具 {name} 不在 tools-schema"));
            assert_eq!(
                &schema_tool["behaviors"], beh,
                "{name}: catalog behaviors 未透传到 tools-schema"
            );
            checked += 1;
        }
        assert!(checked >= 10, "catalog behaviors 条目过少: {checked}");
    }

    #[tokio::test]
    async fn schema_dispatch_builtin_envelope_roundtrip() {
        // __schema__ 走 dispatch_shell_cmd_with 的内建分支：不触碰 daemon（reensure
        // 若被调用必返 Err 暴露），data 载荷 = builder 输出本体。
        let client = http_client();
        let mut base_token = ("http://127.0.0.1:1".to_string(), "tok".to_string());
        let resp = crate::dispatch_shell_cmd_with(
            &client,
            &mut base_token,
            std::path::Path::new("unused-lock"),
            std::path::Path::new("."),
            "__schema__",
            json!({}),
            || async { Err("__schema__ 不得触达 daemon/探活".to_string()) },
        )
        .await;
        let built = schema();
        let data =
            resp.unwrap_or_else(|e| panic!("__schema__ 内建分支应成功（reensure 泄漏? {e}）"));
        assert_eq!(data, built);
        // 响应信封跟随 shell 既有成功形态。
        let line = crate::resp_with_id(&json!(7), Ok(built));
        let parsed: Value = serde_json::from_str(&line).expect("信封是合法 JSON");
        assert_eq!(parsed["id"], json!(7));
        assert_eq!(parsed["ok"], json!(true));
        assert!(parsed["data"]["tools"].is_array());
    }

    #[test]
    fn hierarchy_tool_request_normalizes_one_based_item_to_lsp_zero_based() {
        // 新 wire 形态（prepare 出站）：相对 `file` + PascalCase `kind` + 1-based range，
        // 直接原样喂回 call-hierarchy / type-hierarchy；CLI 不预减坐标（交 supervisor 按
        // project_root 一次还原 file:// uri + 数值 kind + 0-based），避免双重 -1。
        let item_json = json!({
            "name": "Cart",
            "kind": "Class",
            "file": "src/cart.ts",
            "range": { "start": { "line": 3, "character": 1 }, "end": { "line": 5, "character": 2 } },
            "selectionRange": { "start": { "line": 3, "character": 7 }, "end": { "line": 3, "character": 11 } }
        })
        .to_string();
        let mut cmd = Some(crate::Cmd::CallHierarchy {
            op: "incoming".into(),
            file: None,
            line: None,
            col: None,
            item: Some(item_json.clone()),
        });
        let (tool, args) = crate::tool_request(&cmd).expect("call-hierarchy request");
        assert_eq!(tool, "call-hierarchy");
        assert_eq!(args["item"]["file"], json!("src/cart.ts"));
        assert_eq!(args["item"]["kind"], json!("Class"));
        assert_eq!(args["item"]["range"]["start"]["line"], json!(3));
        assert_eq!(args["item"]["range"]["start"]["character"], json!(1));
        assert_eq!(args["item"]["selectionRange"]["start"]["line"], json!(3));
        assert_eq!(
            args["item"]["selectionRange"]["start"]["character"],
            json!(7)
        );

        cmd = Some(crate::Cmd::TypeHierarchy {
            op: "supertypes".into(),
            file: None,
            line: None,
            col: None,
            item: Some(item_json),
        });
        let (tool, args) = crate::tool_request(&cmd).expect("type-hierarchy request");
        assert_eq!(tool, "type-hierarchy");
        assert_eq!(args["item"]["file"], json!("src/cart.ts"));
        assert_eq!(args["item"]["kind"], json!("Class"));
        assert_eq!(args["item"]["range"]["start"]["line"], json!(3));
        assert_eq!(
            args["item"]["selectionRange"]["start"]["character"],
            json!(7)
        );
    }
}
