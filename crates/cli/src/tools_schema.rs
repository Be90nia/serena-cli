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

/// tools-schema 顶层文档：`{"name","version","line_base","shell_supported","tools"}`。
/// 纯函数（无 daemon、无 IO）——`tools-schema` 子命令与 shell `__schema__` 内建
/// 共用本 builder，禁两份实现。
pub(crate) fn tools_schema_json() -> Value {
    // build() 先行：derive 的位置参 index（1-based）与 help 子命令/全局参传播
    // 都在 build 期落定——不 build 则 get_index() 恒 None。反射面过滤三类注入物：
    // help 元命令、help 旗标、传播进来的顶层全局旗（per-tool args 只收自家参数）。
    let mut cmd = crate::Cli::command();
    cmd.build();
    let tools: Vec<Value> = cmd
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .map(tool_schema)
        .collect();
    json!({
        "name": cmd.get_name(),
        "version": env!("CARGO_PKG_VERSION"),
        "line_base": 1,
        "shell_supported": true,
        "tools": tools,
    })
}

/// 单个子命令的 tool 文档。`name` = snake 形态（宿主侧标识符习惯），`cli_name`
/// = clap 派生的 kebab 名（argv 实际拼写）。`shell_cmd` = shell JSONL `cmd` 字段
/// 接受的值（= cli_name；不在 shell 分发表则为 null，如 status/doctor 等管理面）。
fn tool_schema(sub: &Command) -> Value {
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
    json!({
        "name": cli_name.replace('-', "_"),
        "cli_name": cli_name,
        "shell_cmd": shell_cmd,
        "description": sub.get_about().map(|s| s.to_string()).unwrap_or_default(),
        "kind": if write { "write" } else { "read" },
        "args": args,
        "aliases": aliases,
        // stdin 面：CLI 无逐工具 stdin 通道（lint-shell 的 --cmd-stdin 是自家旗，
        // shell 的 stdin 是 JSONL 协议通道本身），恒 false。
        "supports_stdin": false,
        // dry-run 消费面与写类判定同源：supervisor execute_tool 只对 WRITE_TOOLS
        // 工具读 args.dry_run（lib.rs dry_run 门）。
        "supports_dry_run": write,
        "shell_body_fields": body_fields,
    })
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
        assert_eq!(v["line_base"], json!(1));
        assert_eq!(v["shell_supported"], json!(true));
        let tools = v["tools"].as_array().expect("tools array");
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
}
