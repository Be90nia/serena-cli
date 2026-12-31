//! wave4 B2：type-hierarchy 三工具消费侧纯函数回归（bd serena-rust-l7hb）。
//!
//! 覆盖：仓库外过滤（含跨盘）、非文件/ignore 命名过滤、(uri,line,col,kind) 去重、
//! `-32601` → BadArgs 可操作文案。纯单测：无 LS、无 tokio（真 LS e2e 归
//! scripts/smoke_*，栈悬崖另案；bd serena-rust-6q6v）。

use std::path::{Path, PathBuf};
use std::str::FromStr;

use lsp_core::error::CoreError;
use lsp_types::{Position, Range, SymbolKind, TypeHierarchyItem, Uri};
use supervisor::{ToolError, filter_type_hierarchy_items, map_type_hierarchy_err};

fn tmp_repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("serena-b2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn path_to_uri(p: &Path) -> Uri {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    };
    Uri::from_str(&s).unwrap()
}

fn item(path: &Path, line: u32, col: u32) -> TypeHierarchyItem {
    let range = Range {
        start: Position {
            line,
            character: col,
        },
        end: Position {
            line,
            character: col + 3,
        },
    };
    TypeHierarchyItem {
        name: "Widget".into(),
        kind: SymbolKind::CLASS,
        tags: None,
        detail: None,
        uri: path_to_uri(path),
        range,
        selection_range: range,
        data: None,
    }
}

/// 仓库外条目（跨盘 + 系统目录）全过滤——Windows 跨盘走 strip_prefix 判空，
/// 不炸（上游 commonpath 同位 ValueError）。
#[test]
fn out_of_repo_items_are_filtered_including_other_drive() {
    let root = tmp_repo("out-of-repo");
    let items = vec![
        item(Path::new("E:/sdk/other/x.rs"), 0, 0),
        item(Path::new("/usr/lib/python3.12/y.py"), 3, 4),
    ];
    let got = filter_type_hierarchy_items(&root, items);
    assert!(got.is_empty(), "仓库外条目应全过滤，got: {got:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// root 内真实文件条目保留（canonicalize 两侧对齐，短名/大小写环境不误杀）。
#[test]
fn in_repo_items_survive() {
    let root = tmp_repo("in-repo");
    let f = root.join("widget.rs");
    std::fs::write(&f, "pub struct Widget;\n").unwrap();
    let got = filter_type_hierarchy_items(&root, vec![item(&f, 0, 11)]);
    assert_eq!(got.len(), 1, "root 内条目应保留，got: {got:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// 去重键 = (uri 归一小写, line, col, kind)：同键折叠为 1，kind 不同不去重。
#[test]
fn duplicate_items_collapse_by_path_line_col_kind() {
    let root = tmp_repo("dedup");
    let f = root.join("widget.rs");
    std::fs::write(&f, "pub struct Widget;\n").unwrap();
    let got = filter_type_hierarchy_items(&root, vec![item(&f, 0, 11), item(&f, 0, 11)]);
    assert_eq!(
        got.len(),
        1,
        "同 (path,line,col,kind) 应去重为 1，got: {got:?}"
    );
    let mut other_kind = item(&f, 0, 11);
    other_kind.kind = SymbolKind::INTERFACE;
    let got2 = filter_type_hierarchy_items(&root, vec![item(&f, 0, 11), other_kind]);
    assert_eq!(got2.len(), 2, "kind 不同不去重，got: {got2:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// 内置 ignore 命名（target/node_modules/venv…，与 filtered_walker 同表）的
/// 路径组件命中即丢弃。
#[test]
fn ignored_component_names_are_dropped() {
    let root = tmp_repo("ignore-name");
    let f = root.join("target/gen.rs");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, "pub struct Gen;\n").unwrap();
    let got = filter_type_hierarchy_items(&root, vec![item(&f, 0, 11)]);
    assert!(got.is_empty(), "ignore 命名条目应过滤，got: {got:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// `-32601 MethodNotFound` → BadArgs 可操作文案（P4：含 MethodNotFound + 换语言
/// / find-implementations 指路）；其余错误码原样透传不吞。
#[test]
fn method_not_found_maps_to_actionable_bad_args() {
    let err = map_type_hierarchy_err(
        "python",
        CoreError::Rpc {
            code: -32601,
            message: "Unhandled method textDocument/prepareTypeHierarchy".into(),
        },
    );
    let ToolError::BadArgs { detail } = &err else {
        panic!("-32601 应转 BadArgs，got: {err:?}");
    };
    assert!(detail.contains("MethodNotFound"), "{detail}");
    assert!(detail.contains("python"), "{detail}");
    assert!(
        detail.contains("find-implementations"),
        "P4 指路缺失: {detail}"
    );

    let passthrough = map_type_hierarchy_err(
        "python",
        CoreError::Rpc {
            code: -32602,
            message: "invalid params".into(),
        },
    );
    assert!(
        matches!(
            passthrough,
            ToolError::Core(CoreError::Rpc { code: -32602, .. })
        ),
        "非 -32601 应透传，got: {passthrough:?}"
    );
}
