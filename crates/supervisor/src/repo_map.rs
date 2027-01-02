//! E: repo-map 全库符号地图（ai-token-features-design §10-E）。
//!
//! bd serena-rust-fj17 降级版：**按文件 + 顶层符号列表全展开，不依赖 refs 计数**。
//! 原简化 PageRank（per-symbol `tool_referencing_symbols` 计数）对 direct_refs=0
//! 的小项目全空，且 `tool_symbol_tree` 的 `session_for` 冷启动失败会把整工具传播成
//! `{budget_bytes:0, top:[], total_symbols:0}`（实测全 7 crate 0 信息响应）。
//!
//! 现算法：主源 = `tool_symbol_tree`（documentSymbol 语法级，3.1 缓存兜底）拉平；
//! LS 层零符号（冷窗口 / 会话失败 / 空缓存）→ 纯文本顶层定义行扫描兜底，保证任何
//! 有源码的项目非空。符号清单本身已足够指示 API 面。
//!
//! 盲测 P2（bd serena-rust-ed3q）：top 截断前按 `heat`（kind 档位，见
//! [`kind_heat`]）降序稳定排序——盲测 TS 实锤 53 符号按文件序裁 20，截剩全是一个
//! 文件的符号；排序后 top N 才是"top"。响应带 `truncated`/`raw_count` 截断标记
//! （与 read-file 的 truncated/total_bytes 同款形态）。
//!
//! 定位：**热度 top-N 视图**（非 symbol-tree 替代）：`top` 是输入符号集按 heat 排序
//! 取前 top_n 的视图；全量符号走 symbol-tree / 逐文件 overview。
//!
//! 盲测 v2（bd serena-rust-9u5y / ADR-0016）：完整性三分离——`truncated` 只断言本
//! 工具 top_n 裁剪；上游 symbol-tree 的 `files_scanned` / `truncated` / `errors`
//! 透传为 [`files_scanned`](RepoMapReport::files_scanned) /
//! [`input_truncated`](RepoMapReport::input_truncated) /
//! [`files_failed`](RepoMapReport::files_failed) + [`errors`](RepoMapReport::errors)，
//! 汇总成 [`input_complete`](RepoMapReport::input_complete)；上游不完整时
//! `truncated:false` 不再冒充完整。`total_symbols` 与上游符号数对账靠
//! [`input_total`](RepoMapReport::input_total)（差值 = 被 kind 过滤的非 API 面符号）。
//!
//! ponytail: heat 是 kind 档位近似（无引用计数）——refs/PageRank 热度等 LS 语义
//! 层稳定后再加回来（fj17 首版曾因冷启动全空被否决）。

use serde::Serialize;

use std::path::Path;

use crate::Supervisor;

/// repo-map 单条：一个符号的定位画像。
#[derive(Debug, Serialize)]
pub struct RepoMapEntry {
    pub name: String,
    pub container: Option<String>,
    pub file: String,
    pub kind: String,
    /// 粗粒度热度档位（3=类型面 / 2=可调用 / 1=成员面，见 [`kind_heat`]）。
    /// 相对序有效，绝对值无语义——消费者凭它理解 top N 的取舍。
    pub heat: u32,
}

/// repo-map 工具响应（热度 top-N 视图 + 完整性三分离，ADR-0016）。
#[derive(Debug, Serialize)]
pub struct RepoMapReport {
    /// 进入 top_n 裁剪前的输入符号条数（== raw_count，不含非 API 面 kind）。
    pub total_symbols: usize,
    pub top: Vec<RepoMapEntry>,
    pub budget_bytes: usize,
    /// 本工具裁剪：top_n 截断发生（total_symbols > top_n）时 true——静默截断
    /// 曾让 agent 误以为看到了全量（TS 实锤 53 裁 20 无标记）。
    /// 参照物 = **本工具拿到的输入符号集**；上游扫描是否完整看 `input_complete` /
    /// `files_scanned` / `files_failed`，两者不可互推。
    pub truncated: bool,
    /// 截断前的全量符号条数（与 read-file 的 total_bytes 同款截断协议字段；
    /// 数值上等于 total_symbols，显式给出免消费者推断）。
    pub raw_count: usize,
    /// 上游扫描是否完整（ADR-0016）。false = 上游调用失败 / 上游元数据缺失 /
    /// 有文件取符号失败（`files_failed > 0`）/ 文件数触 `CANDIDATE_SCAN_LIMIT`
    /// 熔断（`input_truncated`）/ 文本兜底产出符号（LS 零真符号）。只有 true 时
    /// `truncated:false` 才可解读为完整。
    pub input_complete: bool,
    /// 输入符号来源：`"symbol_tree"`（LS documentSymbol 全库树）或 `"text_scan"`
    /// （LS 零真符号 / 上游失败时的顶层定义行兜底）。
    pub input_source: &'static str,
    /// 上游 symbol-tree 报告的已扫描源码文件数（`files_scanned` 透传）。
    pub files_scanned: usize,
    /// 上游 symbol-tree 逐文件取符号失败数（`errors.len()` 透传）。
    pub files_failed: usize,
    /// 上游 symbol-tree 逐文件失败明细原样透传（`{file, error}` / `{error}`）。
    pub errors: Vec<serde_json::Value>,
    /// 上游符号原始条数（symbol-tree `entries[].symbols[]` 全量，含被 kind 过滤
    /// 条目）。对账：`input_source == "symbol_tree"` 时
    /// `input_total - total_symbols` = 被排除的非 API 面 kind 数；
    /// `"text_scan"` 时 `input_total == total_symbols`（文本兜底无 kind 过滤）。
    pub input_total: usize,
    /// 上游文件数熔断：symbol-tree 的 `truncated` 透传（触 max_files）。
    pub input_truncated: bool,
}

/// 文件数保险丝（万级文件目录不拖垮扫描；与 symbol-tree 同量级）。
const CANDIDATE_SCAN_LIMIT: usize = 5000;

/// 批1-D + bd serena-rust-xr4n：repo-map 只计"真符号" kind（API 面），统一使用
/// LSP 3.17 PascalCase 单一词表（与 overview / symbol-tree / completion 同表，
/// 删除旧小写归一 hack）。参数/局部变量（Variable）与文件/字面量/未知码全排除。
const REPO_MAP_SYMBOL_KINDS: &[&str] = &[
    "Function",
    "Method",
    "Class",
    "Struct",
    "Object",
    "Interface",
    "Enum",
    "EnumMember",
    "Module",
    "Namespace",
    "Package",
    "Constant",
    "Constructor",
    "Property",
    "Field",
    "TypeParameter",
];

/// 批1-D：kind 是否为可计入 top 的真符号（仅认 LSP PascalCase 词表，精确匹配；
/// 空 kind / 小写未归一串 / Variable / 字面量 / Other(n) 全排除）。
fn is_real_symbol_kind(kind: &str) -> bool {
    REPO_MAP_SYMBOL_KINDS.contains(&kind)
}

/// 盲测 P2：粗粒度热度档位。类型定义（API 骨架）> 可调用（行为面）> 成员细节。
/// 相对序有效、绝对值无语义；未知 kind 兜底 1（比误判成高热度安全）。
fn kind_heat(kind: &str) -> u32 {
    match kind {
        "Class" | "Struct" | "Interface" | "Enum" | "Object" | "TypeParameter" | "Module"
        | "Namespace" | "Package" => 3,
        "Function" | "Method" | "Constructor" => 2,
        _ => 1,
    }
}

/// 盲测 P2（go 报告）：gopls documentSymbol 方法名 = `(*Type).Method`，而
/// find-symbol 输出消费者直觉形态 `Type.Method`——统一成后者，跨命令阅读免切
/// 心智模型。非 receiver 前缀形态（裸名/尾部括号如 swift `handle(req)`/lua
/// `M.foo`）恒等返回；receiver 含空格/嵌套括号的未知形态保守原样。
fn unify_method_name(name: &str) -> String {
    let Some(rest) = name.strip_prefix('(') else {
        return name.to_string();
    };
    let Some((recv, tail)) = rest.split_once(')') else {
        return name.to_string();
    };
    let Some(method) = tail.strip_prefix('.') else {
        return name.to_string();
    };
    let recv = recv.strip_prefix('*').unwrap_or(recv);
    if recv.is_empty() || method.is_empty() || recv.contains(['(', ' ', '\t']) {
        return name.to_string();
    }
    format!("{recv}.{method}")
}

/// 盲测 P2：heat 降序稳定排序（同分保持文件扫描序）后按 top_n 截断。
/// 返回 (截断结果, 是否发生截断)。
fn rank_and_truncate(mut top: Vec<RepoMapEntry>, top_n: usize) -> (Vec<RepoMapEntry>, bool) {
    top.sort_by(|a, b| b.heat.cmp(&a.heat));
    let truncated = top.len() > top_n;
    top.truncate(top_n);
    (top, truncated)
}

/// repo-map 主入口。`lang = None` → 走 multi-lang 自动探测。
pub async fn build(
    sup: &Supervisor,
    root: &Path,
    lang: Option<&str>,
    top_n: usize,
) -> RepoMapReport {
    // 1) LS documentSymbol 全库树（3.1 缓存兜底）。Err 不再整工具失败——降级路径
    //    接管（fj17：`session_for().await?` 曾把 LS 失败传播成全空响应）。
    let tree = sup
        .tool_symbol_tree(
            root,
            ".",
            lang,
            CANDIDATE_SCAN_LIMIT,
            false,
            None,
            None,
            false,
        )
        .await
        .ok();
    build_report(tree, root, top_n)
}

/// 纯函数核心：symbol-tree 响应（`None` = 上游调用失败）→ 报告（mock JSON 可测）。
fn build_report(tree: Option<serde_json::Value>, root: &Path, top_n: usize) -> RepoMapReport {
    let upstream = tree.as_ref();
    let files_scanned = upstream
        .and_then(|t| t.get("files_scanned"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let input_truncated = upstream
        .and_then(|t| t.get("truncated"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let errors: Vec<serde_json::Value> = upstream
        .and_then(|t| t.get("errors"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    // ADR-0016：上游元数据字段缺一（参照物不在手里）按未知处理，不得断言完整。
    let meta_present = upstream.is_some_and(|t| {
        t.get("files_scanned").and_then(|v| v.as_u64()).is_some()
            && t.get("truncated").and_then(|v| v.as_bool()).is_some()
            && t.get("errors").and_then(|v| v.as_array()).is_some()
    });
    let (mut symbols, upstream_total) = flatten_symbols(upstream);
    let mut input_source = "symbol_tree";
    let mut input_total = upstream_total;
    let mut input_complete = meta_present && !input_truncated && errors.is_empty();
    // 2) LS 层零真符号 → 纯文本顶层定义扫描兜底（保证任何项目非空）。兜底只扫顶层
    //    定义行（非 LS 级符号图）：兜底出符号即输入不算完整。
    if symbols.is_empty() {
        symbols = text_scan_top_level(root);
        input_source = "text_scan";
        input_total = symbols.len();
        if !symbols.is_empty() {
            input_complete = false;
        }
    }
    let total_symbols = symbols.len();
    let (top, truncated) = rank_and_truncate(symbols, top_n);
    let budget_bytes = serde_json::to_vec(&top).map(|v| v.len()).unwrap_or(0);
    let files_failed = errors.len();
    RepoMapReport {
        total_symbols,
        top,
        budget_bytes,
        truncated,
        raw_count: total_symbols,
        input_complete,
        input_source,
        files_scanned,
        files_failed,
        errors,
        input_total,
        input_truncated,
    }
}

/// 拉平 symbol-tree `entries[].symbols[]` 为符号列表（保持文件扫描顺序；children
/// 以 container 标注嵌套，全展开）。返回 `(真符号列表, 原始符号总数)`——后者含
/// 被 kind 过滤的条目，供 `input_total` 对账（ADR-0016）。
fn flatten_symbols(tree: Option<&serde_json::Value>) -> (Vec<RepoMapEntry>, usize) {
    let Some(entries) = tree
        .and_then(|t| t.get("entries"))
        .and_then(|v| v.as_array())
    else {
        return (Vec::new(), 0);
    };
    let mut out = Vec::new();
    let mut raw_total = 0usize;
    for entry in entries {
        let Some(file) = entry.get("file").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(syms) = entry.get("symbols").and_then(|v| v.as_array()) else {
            continue;
        };
        raw_total += syms.len();
        for s in syms {
            let Some(name) = s
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|n| !n.is_empty())
            else {
                continue;
            };
            let kind = s
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            // 批1-D：参数/局部变量等非 API 面 kind 不进符号地图（top_n 截断前排除，
            // 否则白烧字节后才丢）。
            if !is_real_symbol_kind(&kind) {
                continue;
            }
            out.push(RepoMapEntry {
                name: unify_method_name(name),
                container: s
                    .get("container")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                file: file.to_string(),
                kind: kind.clone(),
                heat: kind_heat(&kind),
            });
        }
    }
    (out, raw_total)
}

/// 顶层定义行启发式：零缩进 + 修饰符前缀剥离 + 定义关键字 + 标识符。覆盖
/// rust/py/ts/go/java/c++ 常见形态；缩进行（嵌套项/方法）与注释行不算顶层。
fn top_level_def(line: &str) -> Option<(&'static str, String)> {
    let rest = line.trim_end();
    if rest.starts_with(' ') || rest.starts_with('\t') {
        return None;
    }
    // 带括号形态必须排在裸词前（否则 "pub" 先剥掉 "pub(crate)" 的前缀）。
    const MODIFIERS: [&str; 10] = [
        "pub(crate)",
        "pub(super)",
        "pub",
        "export",
        "default",
        "public",
        "private",
        "protected",
        "async",
        "abstract",
    ];
    let mut rest = rest;
    while let Some(r) = MODIFIERS
        .iter()
        .find_map(|m| rest.strip_prefix(m).and_then(|r| r.strip_prefix(' ')))
    {
        rest = r;
    }
    // LSP 3.17 PascalCase 单一词表（与 documentSymbol / overview 同口径）：
    // trait → Interface、impl → Object、type → TypeParameter。
    const DEFS: [(&str, &str); 12] = [
        ("fn ", "Function"),
        ("func ", "Function"),
        ("fun ", "Function"),
        ("def ", "Function"),
        ("function ", "Function"),
        ("struct ", "Struct"),
        ("class ", "Class"),
        ("interface ", "Interface"),
        ("enum ", "Enum"),
        ("trait ", "Interface"),
        ("impl ", "Object"),
        ("type ", "TypeParameter"),
    ];
    DEFS.iter().find_map(|(kw, kind)| {
        let tail = rest.strip_prefix(kw)?;
        let name: String = tail
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        (!name.is_empty()).then_some((*kind, name))
    })
}

/// LS 层零符号时的纯文本兜底：逐源码文件扫顶层定义行（无 LS 依赖）。
/// 注释行（`/// fn x` / `# def x`）因行首前缀字符不命中关键字，天然跳过。
fn text_scan_top_level(root: &Path) -> Vec<RepoMapEntry> {
    let mut out = Vec::new();
    for entry in crate::fs_tools::filtered_walker(root).build() {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        if crate::resolve_lang_for_file(&rel, None).is_err() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            if let Some((kind, name)) = top_level_def(line) {
                out.push(RepoMapEntry {
                    name,
                    container: None,
                    file: rel.clone(),
                    heat: kind_heat(kind),
                    kind: kind.to_string(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! 真实集成验证需 rust-analyzer + fixtures/rust_demo（项目惯例）。
    //! 见 plan-e-repo-map.md §Task 4。

    use super::*;

    fn rust_demo_root() -> std::path::PathBuf {
        let crate_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        crate_root
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .join("fixtures/rust_demo")
    }

    fn rust_analyzer_available() -> bool {
        let exe = if cfg!(windows) {
            "rust-analyzer.exe"
        } else {
            "rust-analyzer"
        };
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                if dir.join(exe).is_file() {
                    return true;
                }
            }
        }
        false
    }

    /// E: 聚合 top N + budget ≤ 4096（1KB token 预算的 4 倍软上限）。
    /// ponytail: RA cold-start 索引窗口用 busy-retry 而非 sleep（避免 flake；上限 5s）。
    #[tokio::test]
    async fn build_aggregates_top_n_for_rust_demo() {
        if std::env::var_os("SERENA_SKIP_LS_E2E")
            .map(|v| v == "1")
            .unwrap_or(false)
        {
            // 真 LS fixture 测试：CI 门禁外（runner 语义就绪窗口不可控），真机/nightly 覆盖。
            return;
        }
        if !rust_analyzer_available() {
            eprintln!("skipped: rust-analyzer not on PATH");
            return;
        }
        let root = rust_demo_root();
        if !root.exists() {
            eprintln!("skipped: fixtures/rust_demo missing");
            return;
        }
        let sup = crate::Supervisor::direct().await.expect("supervisor");

        // 预热 + busy-retry 直到 total 非零（RA cold-start 索引就绪）。
        let mut report = build(&sup, &root, Some("rust"), 10).await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if report.total_symbols >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            report = build(&sup, &root, Some("rust"), 10).await;
        }

        assert!(
            report.total_symbols >= 2,
            "rust_demo 至少 add/multiply/main 等符号；got {}",
            report.total_symbols
        );
        assert!(report.top.len() <= 10, "top 长度不超过 top_n");
        assert!(
            report.budget_bytes <= 4096,
            "1KB token 预算软上限（4x 安全余量）；got {}",
            report.budget_bytes
        );
    }

    /// E: 不存在的 root → 全空（不 panic、不返 Err）。
    #[tokio::test]
    async fn build_returns_empty_on_error() {
        let sup = crate::Supervisor::direct().await.expect("supervisor");
        let report = build(&sup, Path::new("/nonexistent_xyz_qq"), Some("rust"), 20).await;
        assert_eq!(report.total_symbols, 0);
        assert!(report.top.is_empty());
        assert!(!report.input_complete, "上游失败不得断言完整: {report:?}");
    }

    /// bd serena-rust-9u5y / ADR-0016：上游部分文件取符号失败 → input_complete:false
    /// （truncated 只断言本工具裁剪，不得单独冒充完整）。
    #[test]
    fn partial_upstream_failure_flags_input_complete_false() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let tree = serde_json::json!({
            "dir": ".",
            "files_scanned": 10,
            "truncated": false,
            "entries": [
                {"file": "a.rs", "symbols": [
                    {"name": "alpha", "kind": "Function", "container": null, "uri": "file:///a.rs"},
                ]},
            ],
            "errors": [{"file": "b.rs", "error": "LS_TIMEOUT: documentSymbol timed out"}],
        });
        // top_n=0 强制本工具裁剪：truncated:true 与 input_complete:false 并存不冲突。
        let report = build_report(Some(tree), tmp.path(), 0);
        assert!(report.truncated, "本工具裁剪标记");
        assert!(
            !report.input_complete,
            "上游有失败文件不得断言完整: {report:?}"
        );
        assert_eq!(report.files_scanned, 10);
        assert_eq!(report.files_failed, 1);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.input_source, "symbol_tree");
        assert_eq!((report.total_symbols, report.raw_count), (1, 1));

        // 未裁剪形态：truncated:false 也不得被读成完整（input_complete:false 在场）。
        let tree = serde_json::json!({
            "dir": ".",
            "files_scanned": 2,
            "truncated": false,
            "entries": [{"file": "a.rs", "symbols": [{"name": "alpha", "kind": "Function"}]}],
            "errors": [{"file": "b.rs", "error": "LS_TIMEOUT"}],
        });
        let report = build_report(Some(tree), tmp.path(), 20);
        assert!(!report.truncated);
        assert!(!report.input_complete);
        assert_eq!(report.files_failed, 1);

        // 上游完整性元数据缺失 → 未知，不得断言完整。
        let malformed = serde_json::json!({
            "entries": [{"file": "a.rs", "symbols": [{"name": "alpha", "kind": "Function"}]}],
        });
        let report = build_report(Some(malformed), tmp.path(), 20);
        assert!(
            !report.input_complete,
            "元数据缺失按未知不得断言完整: {report:?}"
        );
    }

    /// ADR-0016：上游完整 → input_complete:true，total_symbols 与上游符号数对账
    /// （input_total 含被 kind 过滤的非 API 面符号）；上游文件数熔断同样归入不完整。
    #[test]
    fn complete_upstream_reconciles_symbol_counts_and_truncation() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let tree = serde_json::json!({
            "dir": ".",
            "files_scanned": 3,
            "truncated": false,
            "entries": [
                {"file": "a.rs", "symbols": [
                    {"name": "alpha", "kind": "Function"},
                    {"name": "beta", "kind": "Struct"},
                ]},
                {"file": "b.py", "symbols": [
                    {"name": "items", "kind": "Variable"},
                ]},
            ],
            "errors": [],
        });
        let report = build_report(Some(tree), tmp.path(), 20);
        assert!(report.input_complete, "{report:?}");
        assert_eq!(report.files_scanned, 3);
        assert_eq!(report.files_failed, 0);
        assert!(report.errors.is_empty());
        assert_eq!(report.input_source, "symbol_tree");
        assert_eq!(report.total_symbols, 2, "Variable kind 被过滤");
        assert_eq!(report.input_total, 3, "上游原始符号总数");
        assert_eq!(
            report.input_total - report.total_symbols,
            1,
            "差值 = 非 API 面 kind 过滤数（对账可解释）"
        );
        assert!(!report.truncated);
        assert!(!report.input_truncated);

        let tree = serde_json::json!({
            "files_scanned": 5000,
            "truncated": true,
            "entries": [{"file": "a.rs", "symbols": [{"name": "alpha", "kind": "Function"}]}],
            "errors": [],
        });
        let report = build_report(Some(tree), tmp.path(), 20);
        assert!(!report.input_complete, "上游熔断不得断言完整: {report:?}");
        assert!(report.input_truncated);
        assert!(!report.truncated);
        assert_eq!(report.files_failed, 0);
    }

    /// ADR-0016：上游调用失败 → 文本兜底仍非空，但 input_complete:false（兜底不是
    /// LS 级完整符号图）；LS 完整扫出零真符号但盘上有定义同样判不完整；空库完整扫描
    /// 才可断言完整。
    #[test]
    fn failed_or_empty_upstream_falls_back_with_input_complete_false() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join("a.rs"), "pub fn alpha() {}\n").expect("write fixture");

        let report = build_report(None, tmp.path(), 20);
        assert_eq!(report.input_source, "text_scan");
        assert!(!report.input_complete, "上游失败不得断言完整: {report:?}");
        assert_eq!(report.total_symbols, 1);
        assert_eq!(report.input_total, 1);
        assert_eq!(report.files_scanned, 0);
        assert_eq!(report.files_failed, 0);

        // 上游 Ok 且自述完整但零符号，盘上有定义 → LS 结果不可信，兜底出符号。
        let empty_tree = serde_json::json!({
            "files_scanned": 1,
            "truncated": false,
            "entries": [],
            "errors": [],
        });
        let report = build_report(Some(empty_tree), tmp.path(), 20);
        assert_eq!(report.input_source, "text_scan");
        assert!(!report.input_complete, "LS 零符号+盘上有定义: {report:?}");
        assert_eq!(report.total_symbols, 1);

        // 空库：上游完整且兜底也零命中 → 唯一可断言完整的兜底形态。
        let empty_dir = tempfile::TempDir::new().expect("tempdir");
        let complete_empty = serde_json::json!({
            "files_scanned": 0,
            "truncated": false,
            "entries": [],
            "errors": [],
        });
        let report = build_report(Some(complete_empty), empty_dir.path(), 20);
        assert!(report.input_complete, "空库完整扫描: {report:?}");
        assert_eq!(report.total_symbols, 0);
        assert_eq!(report.input_total, 0);
    }

    /// fj17：direct_refs=0 小 fixture 非空——LS 层零符号（tree=None）时文本兜底接管。
    #[test]
    fn text_scan_captures_top_level_defs_and_skips_nested() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(
            tmp.path().join("a.rs"),
            "pub fn alpha() {}\n\
             struct Beta;\n\
             fn outer() {\n    fn nested() {}\n}\n\
             // fn documented() {}\n\
             async fn gamma() {}\n\
             pub(crate) fn delta() {}\n\
             use std::fmt;\n",
        )
        .expect("write fixture");
        std::fs::write(tmp.path().join("notes.txt"), "fn not_source() {}\n").expect("write txt");

        let out = text_scan_top_level(tmp.path());
        let names: Vec<&str> = out.iter().map(|e| e.name.as_str()).collect();
        for expected in ["alpha", "Beta", "gamma", "delta"] {
            assert!(names.contains(&expected), "缺 {expected}，实际 {names:?}");
        }
        assert!(!names.contains(&"nested"), "缩进嵌套不算顶层: {names:?}");
        assert!(!names.contains(&"documented"), "注释行不算定义: {names:?}");
        assert!(
            !names.contains(&"not_source"),
            "非源码扩展名不入扫: {names:?}"
        );
        assert!(out.iter().all(|e| e.container.is_none()));
        let alpha = out.iter().find(|e| e.name == "alpha").unwrap();
        assert_eq!(
            (alpha.file.as_str(), alpha.kind.as_str()),
            ("a.rs", "Function")
        );
        assert!(
            out.iter()
                .all(|e| crate::wire_pos::is_valid_symbol_kind(&e.kind)),
            "text_scan 产出的 kind 必须全部属于单一 LSP PascalCase 词表: {out:?}"
        );
    }

    /// flatten：entries[].symbols[] 拉平、空名剔除、tree=None 空；批1-D 非真符号
    /// kind（Variable=pyright 参数/局部变量、字面量、未知码、小写未归一串）不进符号地图。
    #[test]
    fn flatten_symbols_pairs_file_with_symbols() {
        let tree = serde_json::json!({
            "entries": [
                {"file": "a.rs", "symbols": [
                    {"name": "alpha", "kind": "Function", "container": null},
                    {"name": "meth", "kind": "Method", "container": "alpha"},
                ]},
                {"file": "b.rs", "symbols": [{"name": "", "kind": "Other(99)"}]},
                {"file": "c.py", "symbols": [
                    {"name": "items", "kind": "Variable", "container": "parse"},
                    {"name": "self", "kind": "Variable", "container": "parse"},
                ]},
            ]
        });
        let (out, raw_total) = flatten_symbols(Some(&tree));
        assert_eq!(raw_total, 5, "原始符号总数（含空名/非真符号 kind）: {tree}");
        assert_eq!(out.len(), 2, "空名剔除 + 非真符号 kind 过滤: {out:?}");
        assert_eq!(out[0].file, "a.rs");
        assert_eq!(out[0].name, "alpha");
        assert_eq!(out[0].kind, "Function");
        assert!(out[0].container.is_none());
        assert_eq!(out[1].container.as_deref(), Some("alpha"));
        assert_eq!(out[1].kind, "Method");
        assert!(
            out.iter().all(|e| e.name != "items" && e.name != "self"),
            "参数/局部变量（Variable kind）不得入图: {out:?}"
        );
        let (out, raw_total) = flatten_symbols(None);
        assert!(out.is_empty());
        assert_eq!(raw_total, 0);
        let empty = serde_json::json!({"entries": []});
        let (out, raw_total) = flatten_symbols(Some(&empty));
        assert!(out.is_empty());
        assert_eq!(raw_total, 0);
    }

    /// 批1-D + xr4n：真符号 kind 词表仅接受 LSP 3.17 PascalCase 单一词表（旧小写 hack 已删）。
    #[test]
    fn real_symbol_kind_accepts_api_surface_only() {
        for k in [
            "Function",
            "Method",
            "Class",
            "Struct",
            "Object",
            "Interface",
            "Enum",
            "EnumMember",
            "Module",
            "Namespace",
            "Package",
            "Constant",
            "Constructor",
            "Property",
            "Field",
            "TypeParameter",
        ] {
            assert!(
                is_real_symbol_kind(k),
                "LSP PascalCase API 面 kind 应放行: {k}"
            );
        }
        for k in [
            // 旧小写词表已淘汰，不得放行
            "function",
            "struct",
            "trait",
            "impl",
            "enummember",
            "constant",
            "type",
            // 非 API 面噪音 kind
            "Variable",
            "Parameter",
            "File",
            "String",
            "",
            "Other(99)",
            "unknown",
        ] {
            assert!(
                !is_real_symbol_kind(k),
                "非单一词表或噪音 kind 应排除: {k:?}"
            );
        }
    }

    /// 修饰符剥离顺序：带括号形态先于裸词（否则 pub 先剥掉 pub(crate) 前缀）。
    #[test]
    fn top_level_def_strips_parenthesized_modifier_first() {
        let (kind, name) = top_level_def("pub(crate) fn delta() {}").expect("pub(crate) fn");
        assert_eq!((kind, name.as_str()), ("Function", "delta"));
        let (kind, name) = top_level_def("export default class Foo {").expect("export class");
        assert_eq!((kind, name.as_str()), ("Class", "Foo"));
        let (kind, name) = top_level_def("trait Greeter {").expect("trait");
        assert_eq!((kind, name.as_str()), ("Interface", "Greeter"));
        let (kind, name) = top_level_def("impl Cart {").expect("impl");
        assert_eq!((kind, name.as_str()), ("Object", "Cart"));
        let (kind, name) = top_level_def("type UserId = u64;").expect("type");
        assert_eq!((kind, name.as_str()), ("TypeParameter", "UserId"));
        assert!(top_level_def("    fn indented() {}").is_none());
        assert!(top_level_def("use std::fmt;").is_none());
    }

    /// 盲测 P2（go）：gopls `(*Type).Method` 归一成 find-symbol 消费者直觉形态
    /// `Type.Method`；非 receiver 形态恒等（swift 尾括号 / lua 点路径 / 裸名）。
    #[test]
    fn unify_method_name_normalizes_gopls_receiver_form() {
        assert_eq!(unify_method_name("(*Circle).Area"), "Circle.Area");
        assert_eq!(unify_method_name("(Circle).Area"), "Circle.Area");
        // 恒等：非 receiver 前缀形态。
        assert_eq!(unify_method_name("Area"), "Area");
        assert_eq!(unify_method_name("handle(req)"), "handle(req)");
        assert_eq!(unify_method_name("M.foo"), "M.foo");
        assert_eq!(unify_method_name("Triangle.Area"), "Triangle.Area");
        // 未知形态保守原样：receiver 含空格（值 receiver `c *Circle`）或嵌套括号。
        assert_eq!(unify_method_name("(c *Circle).Area"), "(c *Circle).Area");
        assert_eq!(unify_method_name("(*weird (x)).y"), "(*weird (x)).y");
        // 空段不产畸形。
        assert_eq!(unify_method_name("(*).x"), "(*).x");
        assert_eq!(unify_method_name("(Circle)."), "(Circle).");
    }

    /// 盲测 P2：heat 档位相对序（类型面 3 > 可调用 2 > 成员 1；未知兜底 1）。
    #[test]
    fn kind_heat_orders_type_over_callable_over_member() {
        assert!(kind_heat("Class") > kind_heat("Function"));
        assert!(kind_heat("Function") > kind_heat("Field"));
        assert_eq!(kind_heat("Field"), kind_heat("Constant"));
        assert_eq!(kind_heat("Method"), 2);
        assert_eq!(kind_heat("totally-unknown"), 1, "未知 kind 兜底成员档");
    }

    /// 盲测 P2：rank_and_truncate heat 降序 + 同分稳定（文件序）；truncated 语义。
    #[test]
    fn rank_and_truncate_sorts_by_heat_then_keeps_insertion_order() {
        let e = |name: &str, heat: u32| RepoMapEntry {
            name: name.into(),
            container: None,
            file: "f".into(),
            kind: "x".into(),
            heat,
        };
        let (out, truncated) = rank_and_truncate(vec![e("m", 1), e("t", 3), e("f", 2)], 10);
        assert!(!truncated);
        let names: Vec<&str> = out.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["t", "f", "m"], "heat 降序: {names:?}");

        // 同分保持插入序（stable sort——文件扫描序不回退）。
        let (out, _) = rank_and_truncate(vec![e("a", 2), e("b", 2), e("c", 2)], 10);
        let names: Vec<&str> = out.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);

        let (out, truncated) = rank_and_truncate(vec![e("t", 3), e("m", 1)], 1);
        assert!(truncated, "53 裁 20 场景必须带标记");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "t", "截剩高热度");
    }
}
