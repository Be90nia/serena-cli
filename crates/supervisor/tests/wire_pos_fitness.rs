//! ADR-0016 #7 + bd serena-rust-3exc + bd serena-rust-xr4n 出站成型层 fitness function：
//!
//! 1. **Schema 契约一致性**：验证 `supervisor::catalog::catalog()` 顶层与全部工具的
//!    `input_line_base == 1` / `output_line_base == 1`、`file_ref_format == "repo-relative-posix"`、
//!    `lsp_raw_supported == false`、`symbol_kind_vocabulary`（26 项 LSP PascalCase）与
//!    `completion_kind_vocabulary`（25 项 LSP PascalCase），且无参数描述残余 `"0-based"` 矛盾。
//! 2. **出站位置 1-based 全覆盖**：构造覆盖全部含 LSP 位置字段工具的已知行号（0-based）
//!    fixture，经 `supervisor::wire_pos::normalize_output_for_root` 处理后，递归遍历
//!    所有位置字段断言全部为 **1-based**（`>= 1` 且与已知物理行号严格相等）。
//! 3. **SymbolKind 单一词表全覆盖**：遍历全部符号类工具（含 `overview` / `symbol-tree` /
//!    `find-symbol` / `containing-symbol` / `defining-symbol` / `completion` / `repo-map` /
//!    `call-hierarchy` / `type-hierarchy` / `candidates` / `recipe`），断言全部出站 `kind`
//!    为 LSP 3.17 PascalCase 单一词表（无小写、无 snake_case、无 LSP 整数码泄漏）。
//! 4. **文件标识相对路径主键全覆盖**：遍历全部工具出站载荷（含 `file` / `loc` / compact
//!    位置串 / `find-symbol` pair / `brief` / `edit.changes` key / `documentChanges` /
//!    `document-link.target` / `relatedInformation`），断言无 `uri` / `targetUri` 键、
//!    无 `file://` 前缀、无盘符/绝对路径前缀、无反斜杠。
//! 5. **零换算零适配互喂闭环**：`overview` / `call-hierarchy` / `type-hierarchy` 出站
//!    直接喂入站，经 `normalize_hierarchy_item_inbound_with_root` 还原回原始 LSP
//!    `CallHierarchyItem` / `TypeHierarchyItem`（含 `uri`、`kind` 整数、0-based range）。

use std::path::Path;
use std::str::FromStr;

use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, CodeAction,
    CodeActionKind, CodeLens, Diagnostic, DocumentHighlight, DocumentLink, FoldingRange, Hover,
    HoverContents, InlayHint, InlayHintLabel, Location, MarkupContent, MarkupKind, Position, Range,
    TextEdit, TypeHierarchyItem, WorkspaceEdit,
};
use serde_json::{Value, json};
use supervisor::catalog::catalog;
use supervisor::wire_pos::{
    COMPLETION_KIND_VOCABULARY, SYMBOL_KIND_VOCABULARY, is_valid_symbol_kind,
    normalize_hierarchy_item_inbound_with_root, normalize_output_for_root,
};

/// 递归收集 JSON 值中所有位置数值（`line` / `character` / `startLine` / `endLine` /
/// `startCharacter` / `endCharacter` / `startChar` / `col`），跳过 `raw_lsp_response`
/// （`_debug_raw` 原始 LSP 报文诊断快照）。
fn collect_position_numbers(v: &Value, path: &str, out: &mut Vec<(String, u64)>) {
    match v {
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                collect_position_numbers(item, &format!("{path}[{i}]"), out);
            }
        }
        Value::Object(map) => {
            for (k, val) in map {
                if k == "raw_lsp_response" {
                    continue;
                }
                let next_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                match k.as_str() {
                    "line" | "character" | "startLine" | "endLine" | "startCharacter"
                    | "endCharacter" | "startChar" | "col" | "start_line" | "end_line"
                    | "start_col" | "end_col" => {
                        if let Some(n) = val.as_u64() {
                            out.push((next_path, n));
                        }
                    }
                    _ => collect_position_numbers(val, &next_path, out),
                }
            }
        }
        _ => {}
    }
}

fn assert_all_positions_one_based(tool: &str, v: &Value) {
    let mut found = Vec::new();
    collect_position_numbers(v, "", &mut found);
    assert!(
        !found.is_empty(),
        "{tool}: 预期响应包含至少一个位置字段用于校验，但未找到: {v}"
    );
    for (field_path, n) in &found {
        assert!(
            *n >= 1,
            "{tool}: 位置字段 `{field_path}` = {n} (< 1)，仍为 0-based！payload={v}"
        );
    }
}

fn uri(s: &str) -> lsp_types::Uri {
    lsp_types::Uri::from_str(s).expect("valid uri")
}

fn looks_like_abs_or_uri(s: &str) -> bool {
    if s.starts_with("file://") || s.starts_with('/') || s.starts_with('\\') {
        return true;
    }
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')
}

fn assert_rel_file_str(tool: &str, field_path: &str, s: &str, payload: &Value) {
    assert!(
        !looks_like_abs_or_uri(s),
        "{tool}: 文件标识 `{field_path}` = {s:?} 泄漏了绝对路径或 file:// URI！payload={payload}"
    );
    assert!(
        !s.contains('\\'),
        "{tool}: 文件标识 `{field_path}` = {s:?} 含反斜杠（须 POSIX 正斜杠）！payload={payload}"
    );
}

/// 递归断言出站 JSON 中所有文件标识均为主键 `file` 且为相对项目根路径（无 `uri` /
/// `targetUri` 键、无 `file://` 前缀、无盘符/绝对路径前缀）。
fn assert_all_files_relative(tool: &str, v: &Value) {
    fn walk(tool: &str, v: &Value, path: &str, root_payload: &Value) {
        match v {
            Value::Array(arr) => {
                for (i, item) in arr.iter().enumerate() {
                    walk(tool, item, &format!("{path}[{i}]"), root_payload);
                }
            }
            Value::Object(map) => {
                for (k, val) in map {
                    if k == "raw_lsp_response" {
                        continue;
                    }
                    let next = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    assert!(
                        k != "uri" && k != "targetUri",
                        "{tool}: 出站泄漏了原始 URI 键 `{next}`（应统一为相对路径主键 `file`）: {root_payload}"
                    );
                    match k.as_str() {
                        "file" | "probe_file" | "target" | "loc" => {
                            if let Some(s) = val.as_str() {
                                assert_rel_file_str(tool, &next, s, root_payload);
                            }
                        }
                        "changes" => {
                            if let Some(changes_map) = val.as_object() {
                                for (file_key, _) in changes_map {
                                    assert_rel_file_str(
                                        tool,
                                        &format!("{next}.{file_key}"),
                                        file_key,
                                        root_payload,
                                    );
                                }
                            }
                            walk(tool, val, &next, root_payload);
                        }
                        _ => walk(tool, val, &next, root_payload),
                    }
                }
            }
            Value::String(s) => {
                // 覆盖 compact 字符串项（`"src/a.rs:1:2"`）、brief 串（`"name src/a.rs:1:2"` /
                // `"src/a.rs:1:2: text"`）与 find-symbol 二元组第二项。
                if path.contains("items[") {
                    assert_rel_file_str(tool, path, s, root_payload);
                }
            }
            _ => {}
        }
    }
    walk(tool, v, "", v);
}

/// 递归断言符号类工具出站 JSON 中的所有 `kind` 字段均属于单一 LSP PascalCase 词表
/// （`SYMBOL_KIND_VOCABULARY` 或 `COMPLETION_KIND_VOCABULARY` 或 `"Other(n)"`）。
fn assert_all_symbol_kinds_canonical(tool: &str, v: &Value) {
    fn allowed(kind: &str) -> bool {
        is_valid_symbol_kind(kind) || COMPLETION_KIND_VOCABULARY.contains(&kind)
    }
    fn walk(tool: &str, v: &Value, path: &str, root_payload: &Value) {
        match v {
            Value::Array(arr) => {
                for (i, item) in arr.iter().enumerate() {
                    walk(tool, item, &format!("{path}[{i}]"), root_payload);
                }
            }
            Value::Object(map) => {
                for (k, val) in map {
                    if k == "raw_lsp_response" {
                        continue;
                    }
                    let next = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    if k == "kind" {
                        let s = val.as_str().unwrap_or_else(|| {
                            panic!(
                                "{tool}: `{next}` kind 不是字符串（疑似内部 LSP 数值码泄漏）: {val} in {root_payload}"
                            )
                        });
                        assert!(
                            allowed(s),
                            "{tool}: `{next}` kind={s:?} 不在单一 LSP PascalCase 词表内！payload={root_payload}"
                        );
                        assert!(
                            s.chars().next().is_some_and(|c| c.is_ascii_uppercase()),
                            "{tool}: `{next}` kind={s:?} 非大写开头 PascalCase！payload={root_payload}"
                        );
                    } else {
                        walk(tool, val, &next, root_payload);
                    }
                }
            }
            _ => {}
        }
    }
    walk(tool, v, "", v);
}

/// 已知 LSP 0-based 输入（物理行 3 → 0-based line=2，物理列 5 → 0-based char=4）：
/// 归一化后全部应为 line=3, char=5，文件标识为相对 `D:/fixture` 路径，SymbolKind 为 PascalCase。
#[test]
fn fitness_all_position_bearing_tools_emit_one_based_for_known_fixture() {
    const LSP_LINE: u32 = 2; // 物理第 3 行
    const LSP_COL: u32 = 4; // 物理第 5 列
    const EXPECTED_LINE: u64 = 3;
    const EXPECTED_COL: u64 = 5;
    let root = Path::new("D:/fixture");

    let r0 = Range::new(
        Position::new(LSP_LINE, LSP_COL),
        Position::new(LSP_LINE, LSP_COL + 4),
    );
    let sample_uri = uri("file:///D:/fixture/src/cart.ts");

    // 1. overview（裸数组 + summary 对象形态）
    let symbol_hit = json!({
        "name": "Cart",
        "kind": "Class",
        "uri": sample_uri.as_str(),
        "range": r0,
        "selectionRange": r0,
    });
    for mut payload in [
        json!([symbol_hit.clone()]),
        json!({ "summary": "1 symbol(s): Class×1", "symbols": [symbol_hit.clone()] }),
    ] {
        normalize_output_for_root("overview", &mut payload, Some(root));
        assert_all_positions_one_based("overview", &payload);
        assert_all_files_relative("overview", &payload);
        assert_all_symbol_kinds_canonical("overview", &payload);
        let target = if payload.is_array() {
            &payload[0]
        } else {
            &payload["symbols"][0]
        };
        assert_eq!(target["file"], json!("src/cart.ts"));
        assert_eq!(target["range"]["start"]["line"], json!(EXPECTED_LINE));
        assert_eq!(target["range"]["start"]["character"], json!(EXPECTED_COL));
        assert_eq!(
            target["selectionRange"]["start"]["line"],
            json!(EXPECTED_LINE)
        );
        assert_eq!(
            target["selectionRange"]["start"]["character"],
            json!(EXPECTED_COL)
        );
    }

    // 2. symbol-tree
    let mut tree = json!({
        "dir": ".",
        "files_scanned": 1,
        "truncated": false,
        "entries": [{ "file": "src/cart.ts", "symbols": [symbol_hit.clone()] }],
        "errors": []
    });
    normalize_output_for_root("symbol-tree", &mut tree, Some(root));
    assert_all_positions_one_based("symbol-tree", &tree);
    assert_all_files_relative("symbol-tree", &tree);
    assert_all_symbol_kinds_canonical("symbol-tree", &tree);
    assert_eq!(
        tree["entries"][0]["symbols"][0]["file"],
        json!("src/cart.ts")
    );
    assert_eq!(
        tree["entries"][0]["symbols"][0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );
    assert_eq!(
        tree["entries"][0]["symbols"][0]["selectionRange"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 3. find-symbol (--json 非 compact 形态；brief/compact 字符串另测)
    let mut find_sym = json!({
        "compact": false,
        "items": [symbol_hit.clone()],
        "raw_count": 1
    });
    normalize_output_for_root("find-symbol", &mut find_sym, Some(root));
    assert_all_positions_one_based("find-symbol", &find_sym);
    assert_all_files_relative("find-symbol", &find_sym);
    assert_all_symbol_kinds_canonical("find-symbol", &find_sym);
    assert_eq!(find_sym["items"][0]["file"], json!("src/cart.ts"));
    assert_eq!(
        find_sym["items"][0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 4. hover
    let mut hover = serde_json::to_value(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: "class Cart".into(),
        }),
        range: Some(r0),
    })
    .unwrap();
    normalize_output_for_root("hover", &mut hover, Some(root));
    assert_all_positions_one_based("hover", &hover);
    assert_all_files_relative("hover", &hover);
    assert_eq!(hover["range"]["start"]["line"], json!(EXPECTED_LINE));
    assert_eq!(hover["range"]["start"]["character"], json!(EXPECTED_COL));

    // 5. containing-symbol
    let mut containing = json!([symbol_hit.clone()]);
    normalize_output_for_root("containing-symbol", &mut containing, Some(root));
    assert_all_positions_one_based("containing-symbol", &containing);
    assert_all_files_relative("containing-symbol", &containing);
    assert_all_symbol_kinds_canonical("containing-symbol", &containing);
    assert_eq!(containing[0]["file"], json!("src/cart.ts"));
    assert_eq!(
        containing[0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 6. defining-symbol
    let mut defining = serde_json::to_value(vec![supervisor::DefiningSymbolHit {
        source: supervisor::DefiningSymbolLocation {
            file: "src/cart.ts".into(),
            line: LSP_LINE,
            col: LSP_COL,
        },
        symbol: supervisor::DefiningSymbolInfo {
            name: "Cart".into(),
            kind: lsp_core::types::SymbolKindTag::Class,
            range: r0,
            body: "class Cart {}".into(),
        },
    }])
    .unwrap();
    normalize_output_for_root("defining-symbol", &mut defining, Some(root));
    assert_all_positions_one_based("defining-symbol", &defining);
    assert_all_files_relative("defining-symbol", &defining);
    assert_all_symbol_kinds_canonical("defining-symbol", &defining);
    assert_eq!(defining[0]["source"]["file"], json!("src/cart.ts"));
    assert_eq!(defining[0]["source"]["line"], json!(EXPECTED_LINE));
    assert_eq!(defining[0]["source"]["col"], json!(EXPECTED_COL));
    assert_eq!(
        defining[0]["symbol"]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 7. def / refs / find-implementations (--json 非 compact Location 形态)
    let loc = Location {
        uri: sample_uri.clone(),
        range: r0,
    };
    for tool in ["def", "refs", "find-implementations"] {
        let mut env = json!({ "compact": false, "items": [loc.clone()] });
        normalize_output_for_root(tool, &mut env, Some(root));
        assert_all_positions_one_based(tool, &env);
        assert_all_files_relative(tool, &env);
        assert_eq!(env["items"][0]["file"], json!("src/cart.ts"));
        assert_eq!(
            env["items"][0]["range"]["start"]["line"],
            json!(EXPECTED_LINE)
        );
        assert_eq!(
            env["items"][0]["range"]["start"]["character"],
            json!(EXPECTED_COL)
        );
    }

    // 8. completion (--json 非 compact 形态含 additional_text_edits；kind 归一为 PascalCase)
    let mut comp = serde_json::to_value(supervisor::CompletionResponse {
        truncated: None,
        items: vec![supervisor::CompletionItemLite {
            label: "Cart".into(),
            kind: "class".into(),
            detail: None,
            insert: Some("Cart".into()),
            doc: None,
            deprecated: false,
            additional_text_edits: vec![TextEdit {
                range: r0,
                new_text: "import { Cart }".into(),
            }],
        }],
    })
    .unwrap();
    normalize_output_for_root("completion", &mut comp, Some(root));
    assert_all_positions_one_based("completion", &comp);
    assert_all_files_relative("completion", &comp);
    assert_all_symbol_kinds_canonical("completion", &comp);
    assert_eq!(comp["items"][0]["kind"], json!("Class"));
    assert_eq!(
        comp["items"][0]["additional_text_edits"][0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 9. code-action（diagnostics + relatedInformation + edit.changes）
    let mut ca = serde_json::to_value(vec![CodeAction {
        title: "Fix".into(),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![Diagnostic {
            range: r0,
            related_information: Some(vec![lsp_types::DiagnosticRelatedInformation {
                location: loc.clone(),
                message: "here".into(),
            }]),
            ..Default::default()
        }]),
        edit: Some(WorkspaceEdit {
            changes: Some(
                [(
                    sample_uri.clone(),
                    vec![TextEdit {
                        range: r0,
                        new_text: "x".into(),
                    }],
                )]
                .into(),
            ),
            ..Default::default()
        }),
        ..Default::default()
    }])
    .unwrap();
    normalize_output_for_root("code-action", &mut ca, Some(root));
    assert_all_positions_one_based("code-action", &ca);
    assert_all_files_relative("code-action", &ca);
    assert_eq!(ca[0]["kind"], json!("quickfix"));
    assert_eq!(
        ca[0]["diagnostics"][0]["relatedInformation"][0]["location"]["file"],
        json!("src/cart.ts")
    );
    assert_eq!(
        ca[0]["diagnostics"][0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );
    assert_eq!(
        ca[0]["edit"]["changes"]["src/cart.ts"][0]["range"]["start"]["line"],
        json!(EXPECTED_LINE)
    );

    // 10. format / format-range
    for tool in ["format", "format-range"] {
        let mut edits = serde_json::to_value(vec![TextEdit {
            range: r0,
            new_text: "formatted".into(),
        }])
        .unwrap();
        normalize_output_for_root(tool, &mut edits, Some(root));
        assert_all_positions_one_based(tool, &edits);
        assert_eq!(edits[0]["range"]["start"]["line"], json!(EXPECTED_LINE));
    }

    // 11. inlay-hint
    let mut inlay = serde_json::to_value(vec![InlayHint {
        position: Position::new(LSP_LINE, LSP_COL),
        label: InlayHintLabel::String(": Cart".into()),
        kind: None,
        text_edits: Some(vec![TextEdit {
            range: r0,
            new_text: ": Cart".into(),
        }]),
        tooltip: None,
        padding_left: None,
        padding_right: None,
        data: None,
    }])
    .unwrap();
    normalize_output_for_root("inlay-hint", &mut inlay, Some(root));
    assert_all_positions_one_based("inlay-hint", &inlay);
    assert_eq!(inlay[0]["position"]["line"], json!(EXPECTED_LINE));
    assert_eq!(inlay[0]["position"]["character"], json!(EXPECTED_COL));

    // 12. document-highlight / code-lens / document-link
    let mut dh = serde_json::to_value(vec![DocumentHighlight {
        range: r0,
        kind: None,
    }])
    .unwrap();
    normalize_output_for_root("document-highlight", &mut dh, Some(root));
    assert_all_positions_one_based("document-highlight", &dh);
    assert_eq!(dh[0]["range"]["start"]["line"], json!(EXPECTED_LINE));

    let mut cl = serde_json::to_value(vec![CodeLens {
        range: r0,
        command: None,
        data: None,
    }])
    .unwrap();
    normalize_output_for_root("code-lens", &mut cl, Some(root));
    assert_all_positions_one_based("code-lens", &cl);
    assert_eq!(cl[0]["range"]["start"]["line"], json!(EXPECTED_LINE));

    let mut dl = serde_json::to_value(vec![DocumentLink {
        range: r0,
        target: Some(sample_uri.clone()),
        tooltip: None,
        data: None,
    }])
    .unwrap();
    normalize_output_for_root("document-link", &mut dl, Some(root));
    assert_all_positions_one_based("document-link", &dl);
    assert_all_files_relative("document-link", &dl);
    assert_eq!(dl[0]["target"], json!("src/cart.ts"));
    assert_eq!(dl[0]["range"]["start"]["line"], json!(EXPECTED_LINE));

    // 13. folding-range
    let mut fold = serde_json::to_value(vec![FoldingRange {
        start_line: LSP_LINE,
        start_character: Some(LSP_COL),
        end_line: LSP_LINE + 3,
        end_character: Some(LSP_COL + 1),
        collapsed_text: None,
        kind: None,
    }])
    .unwrap();
    normalize_output_for_root("folding-range", &mut fold, Some(root));
    assert_all_positions_one_based("folding-range", &fold);
    assert_eq!(fold[0]["startLine"], json!(EXPECTED_LINE));
    assert_eq!(fold[0]["endLine"], json!(EXPECTED_LINE + 3));
    assert_eq!(fold[0]["startCharacter"], json!(EXPECTED_COL));
    assert_eq!(fold[0]["endCharacter"], json!(EXPECTED_COL + 1));

    // 14. semantic-tokens（tokens[] 转 1-based；原始 delta data 不变）
    let mut st = serde_json::to_value(supervisor::SemanticTokensFull {
        result_id: Some("v1".into()),
        tokens: vec![supervisor::SemanticTokenEntry {
            line: LSP_LINE,
            start_char: LSP_COL,
            length: 4,
            token_type: 0,
            token_modifiers: 0,
        }],
    })
    .unwrap();
    st["data"] = json!([LSP_LINE, LSP_COL, 4, 0, 0]);
    normalize_output_for_root("semantic-tokens", &mut st, Some(root));
    assert_all_positions_one_based("semantic-tokens", &st);
    assert_eq!(st["tokens"][0]["line"], json!(EXPECTED_LINE));
    assert_eq!(st["tokens"][0]["startChar"], json!(EXPECTED_COL));
    assert_eq!(st["data"], json!([LSP_LINE, LSP_COL, 4, 0, 0]));

    // 15. call-hierarchy（prepare / incoming / outgoing）+ 零适配入站互喂
    let call_item = CallHierarchyItem {
        name: "Cart".into(),
        kind: lsp_types::SymbolKind::CLASS,
        tags: None,
        detail: None,
        uri: sample_uri.clone(),
        range: r0,
        selection_range: r0,
        data: None,
    };
    let mut prep_v = serde_json::to_value(vec![call_item.clone()]).unwrap();
    normalize_output_for_root("call-hierarchy", &mut prep_v, Some(root));
    assert_all_positions_one_based("call-hierarchy(prepare)", &prep_v);
    assert_all_files_relative("call-hierarchy(prepare)", &prep_v);
    assert_all_symbol_kinds_canonical("call-hierarchy(prepare)", &prep_v);
    assert_eq!(prep_v[0]["file"], json!("src/cart.ts"));
    assert_eq!(prep_v[0]["kind"], json!("Class"));
    assert_eq!(prep_v[0]["range"]["start"]["line"], json!(EXPECTED_LINE));

    for mut payload in [
        serde_json::to_value(vec![CallHierarchyIncomingCall {
            from: call_item.clone(),
            from_ranges: vec![r0],
        }])
        .unwrap(),
        serde_json::to_value(vec![CallHierarchyOutgoingCall {
            to: call_item.clone(),
            from_ranges: vec![r0],
        }])
        .unwrap(),
    ] {
        normalize_output_for_root("call-hierarchy", &mut payload, Some(root));
        assert_all_positions_one_based("call-hierarchy(calls)", &payload);
        assert_all_files_relative("call-hierarchy(calls)", &payload);
        assert_all_symbol_kinds_canonical("call-hierarchy(calls)", &payload);
        assert_eq!(
            payload[0]["fromRanges"][0]["start"]["line"],
            json!(EXPECTED_LINE)
        );
    }
    let mut inbound_call = {
        let mut v = serde_json::to_value(vec![call_item.clone()]).unwrap();
        normalize_output_for_root("call-hierarchy", &mut v, Some(root));
        v[0].clone()
    };
    normalize_hierarchy_item_inbound_with_root(&mut inbound_call, Some(root));
    let roundtripped: CallHierarchyItem = serde_json::from_value(inbound_call).unwrap();
    assert_eq!(roundtripped.uri, call_item.uri);
    assert_eq!(roundtripped.kind, call_item.kind);
    assert_eq!(roundtripped.range, r0);
    assert_eq!(roundtripped.selection_range, r0);

    // 16. type-hierarchy + 零适配入站互喂
    let type_item = TypeHierarchyItem {
        name: "Cart".into(),
        kind: lsp_types::SymbolKind::STRUCT,
        tags: None,
        detail: None,
        uri: sample_uri.clone(),
        range: r0,
        selection_range: r0,
        data: None,
    };
    let mut th = serde_json::to_value(vec![type_item.clone()]).unwrap();
    normalize_output_for_root("type-hierarchy", &mut th, Some(root));
    assert_all_positions_one_based("type-hierarchy", &th);
    assert_all_files_relative("type-hierarchy", &th);
    assert_all_symbol_kinds_canonical("type-hierarchy", &th);
    assert_eq!(th[0]["file"], json!("src/cart.ts"));
    assert_eq!(th[0]["kind"], json!("Struct"));
    assert_eq!(th[0]["range"]["start"]["line"], json!(EXPECTED_LINE));
    let mut th_in_val = th[0].clone();
    normalize_hierarchy_item_inbound_with_root(&mut th_in_val, Some(root));
    let th_inbound: TypeHierarchyItem = serde_json::from_value(th_in_val).unwrap();
    assert_eq!(th_inbound.uri, type_item.uri);
    assert_eq!(th_inbound.kind, type_item.kind);
    assert_eq!(th_inbound.range, r0);

    // 17. workspace-diagnostic
    let mut wdiag = serde_json::to_value(vec![Diagnostic {
        range: r0,
        message: "err".into(),
        ..Default::default()
    }])
    .unwrap();
    normalize_output_for_root("workspace-diagnostic", &mut wdiag, Some(root));
    assert_all_positions_one_based("workspace-diagnostic", &wdiag);
    assert_eq!(wdiag[0]["range"]["start"]["line"], json!(EXPECTED_LINE));

    // 18. signature-help（无位置字段时原样透传；带非标准 range 时归一）
    let mut sig = json!({
        "signatures": [],
        "activeSignature": null,
        "activeParameter": null,
        "range": r0,
    });
    normalize_output_for_root("signature-help", &mut sig, Some(root));
    assert_all_positions_one_based("signature-help", &sig);
    assert_eq!(sig["range"]["start"]["line"], json!(EXPECTED_LINE));
}

/// bd serena-rust-xr4n 专项 fitness：
/// 覆盖所有 compact / brief / grouped / candidates / repo-map / search / edit-context /
/// warm / recipe 形态的 SymbolKind 单一词表（PascalCase）与文件标识相对路径主键断言。
#[test]
fn fitness_symbol_kind_vocabulary_and_relative_file_ref_across_compact_and_aggregate_tools() {
    let root = Path::new("D:/fixture");

    // 1. def / refs / find-implementations compact 串形态：剥绝对路径与 file://
    for tool in ["def", "refs", "find-implementations"] {
        let mut env = json!({
            "compact": true,
            "items": [
                "D:/fixture/src/lib.rs:19:5",
                "file:///d%3A/fixture/src/report.rs:6:55",
                "D:\\fixture\\src\\cart.rs:28:12"
            ],
            "raw_count": 3
        });
        normalize_output_for_root(tool, &mut env, Some(root));
        assert_all_files_relative(tool, &env);
        assert_eq!(env["items"][0], json!("src/lib.rs:19:5"));
        assert_eq!(env["items"][1], json!("src/report.rs:6:55"));
        assert_eq!(env["items"][2], json!("src/cart.rs:28:12"));
    }

    // 2. find-symbol compact 二元组 & brief 单串 & candidates
    let mut fs_compact = json!({
        "compact": true,
        "items": [["apply_tax", "D:/fixture/src/pricing.rs:7:8"]],
        "raw_count": 1,
        "candidates": [{
            "name": "total",
            "kind": "method",
            "file": "D:/fixture/src/cart.rs",
            "start_line": 28,
            "start_col": 5,
            "end_line": 35,
            "end_col": 6,
            "container": ["impl Cart"]
        }]
    });
    normalize_output_for_root("find-symbol", &mut fs_compact, Some(root));
    assert_all_files_relative("find-symbol(compact)", &fs_compact);
    assert_all_symbol_kinds_canonical("find-symbol(compact)", &fs_compact);
    assert_eq!(fs_compact["items"][0][1], json!("src/pricing.rs:7:8"));
    assert_eq!(fs_compact["candidates"][0]["kind"], json!("Method"));
    assert_eq!(fs_compact["candidates"][0]["file"], json!("src/cart.rs"));

    let mut fs_brief = json!({
        "items": ["apply_tax D:/fixture/src/pricing.rs:7:8"],
        "raw_count": 1
    });
    normalize_output_for_root("find-symbol", &mut fs_brief, Some(root));
    assert_all_files_relative("find-symbol(brief)", &fs_brief);
    assert_eq!(fs_brief["items"][0], json!("apply_tax src/pricing.rs:7:8"));

    // 3. find-referencing-symbols（compact / non-compact / grouped）+ find-referencing-code-snippets
    let mut ref_sym_c = json!({
        "compact": true,
        "items": [{ "symbol": "render", "loc": "D:/fixture/src/report.rs:6:55" }],
        "raw_count": 1,
        "candidates": [{
            "name": "total",
            "kind": 6,
            "file": "src/cart.rs",
            "start_line": 28,
            "start_col": 5,
            "end_line": 35,
            "end_col": 6,
            "container": ["impl Cart"]
        }]
    });
    normalize_output_for_root("find-referencing-symbols", &mut ref_sym_c, Some(root));
    assert_all_files_relative("find-referencing-symbols(compact)", &ref_sym_c);
    assert_all_symbol_kinds_canonical("find-referencing-symbols(compact)", &ref_sym_c);
    assert_eq!(ref_sym_c["items"][0]["loc"], json!("src/report.rs:6:55"));
    assert_eq!(ref_sym_c["candidates"][0]["kind"], json!("Method"));

    let mut ref_grouped = json!({
        "total": 1,
        "group_count": 1,
        "page": 1,
        "page_size": 20,
        "groups": [{
            "container": "render",
            "file": "D:/fixture/src/report.rs",
            "count": 1,
            "samples": [{ "file": "D:/fixture/src/report.rs", "line": 6, "col": 55, "container_name": "render" }]
        }]
    });
    normalize_output_for_root("find-referencing-symbols", &mut ref_grouped, Some(root));
    assert_all_files_relative("find-referencing-symbols(grouped)", &ref_grouped);
    assert_eq!(ref_grouped["groups"][0]["file"], json!("src/report.rs"));
    assert_eq!(
        ref_grouped["groups"][0]["samples"][0]["file"],
        json!("src/report.rs")
    );

    let mut ref_snip = json!({
        "compact": true,
        "items": [{ "loc": "file:///D:/fixture/src/pricing.rs:7:8", "text": "pub fn apply_tax()", "snippet": "..." }],
        "raw_count": 1
    });
    normalize_output_for_root("find-referencing-code-snippets", &mut ref_snip, Some(root));
    assert_all_files_relative("find-referencing-code-snippets", &ref_snip);
    assert_eq!(ref_snip["items"][0]["loc"], json!("src/pricing.rs:7:8"));

    // 4. search（full hits & brief）
    let mut search_brief = json!({
        "items": ["D:/fixture/src/report.rs:6:55: render()"],
        "raw_count": 1
    });
    normalize_output_for_root("search", &mut search_brief, Some(root));
    assert_all_files_relative("search(brief)", &search_brief);
    assert_eq!(
        search_brief["items"][0],
        json!("src/report.rs:6:55: render()")
    );

    // 5. edit-context & symbol-body --meta
    let mut ec = json!({
        "file": "D:\\fixture\\src\\cart.rs",
        "symbol": "total",
        "callers": [{ "file": "D:/fixture/src/report.rs", "line": 6, "col": 55, "container_name": "render" }],
        "tests": [{ "file": "file:///D:/fixture/tests/cart_test.rs", "line": 8, "col": 21, "container_name": "total_small" }]
    });
    normalize_output_for_root("edit-context", &mut ec, Some(root));
    assert_all_files_relative("edit-context", &ec);
    assert_eq!(ec["file"], json!("src/cart.rs"));
    assert_eq!(ec["callers"][0]["file"], json!("src/report.rs"));
    assert_eq!(ec["tests"][0]["file"], json!("tests/cart_test.rs"));

    // 6. repo-map & warm
    let mut rm = json!({
        "total_symbols": 2,
        "top": [
            { "name": "Cart", "container": null, "file": "D:/fixture/src/cart.rs", "kind": "struct", "heat": 3 },
            { "name": "total", "container": "Cart", "file": "src\\cart.rs", "kind": "Method", "heat": 2 }
        ],
        "errors": [{ "file": "D:\\fixture\\src\\bad.rs", "error": "timeout" }]
    });
    normalize_output_for_root("repo-map", &mut rm, Some(root));
    assert_all_files_relative("repo-map", &rm);
    assert_all_symbol_kinds_canonical("repo-map", &rm);
    assert_eq!(rm["top"][0]["kind"], json!("Struct"));
    assert_eq!(rm["top"][0]["file"], json!("src/cart.rs"));
    assert_eq!(rm["top"][1]["file"], json!("src/cart.rs"));
    assert_eq!(rm["errors"][0]["file"], json!("src/bad.rs"));

    let mut warm = json!({
        "lang": "rust",
        "project": "D:\\fixture",
        "ready": true,
        "probe_file": "D:\\fixture\\src\\lib.rs"
    });
    normalize_output_for_root("warm", &mut warm, Some(root));
    assert_all_files_relative("warm", &warm);
    assert_eq!(warm["probe_file"], json!("src/lib.rs"));
    assert_eq!(
        warm["project"],
        json!("D:\\fixture"),
        "project 仍保留根目录路径"
    );

    // 7. recipe 聚合信封（ct_tldr / ct_impact / ct_pick / ct_goto_callers）
    let mut rec = json!({
        "recipe": "fix-bug",
        "steps": {
            "ct_tldr": {
                "file": "D:/fixture/src/cart.rs",
                "symbols_top": [{ "name": "Cart", "kind": "struct", "line": 3 }]
            },
            "ct_impact": {
                "symbol": "total",
                "definition": { "file": "D:/fixture/src/cart.rs", "line": 28, "col": 12 },
                "refs": [{ "file": "file:///D:/fixture/src/report.rs", "line": 6, "col": 55 }]
            },
            "ct_pick": {
                "candidates": [{ "pick": 1, "name": "total", "kind": 6, "file": "D:/fixture/src/cart.rs", "line": 28, "score": 1 }]
            }
        }
    });
    normalize_output_for_root("recipe", &mut rec, Some(root));
    assert_all_files_relative("recipe", &rec);
    assert_all_symbol_kinds_canonical("recipe", &rec);
    assert_eq!(
        rec["steps"]["ct_tldr"]["symbols_top"][0]["kind"],
        json!("Struct")
    );
    assert_eq!(
        rec["steps"]["ct_impact"]["definition"]["file"],
        json!("src/cart.rs")
    );
    assert_eq!(
        rec["steps"]["ct_pick"]["candidates"][0]["kind"],
        json!("Method")
    );
}

#[test]
fn fitness_catalog_declares_consistent_one_based_input_and_output_without_contradictions() {
    let cat = catalog();
    assert_eq!(cat["input_line_base"], json!(1));
    assert_eq!(cat["output_line_base"], json!(1));
    assert_eq!(cat["file_ref_format"], json!("repo-relative-posix"));
    assert_eq!(cat["lsp_raw_supported"], json!(false));
    let sym_vocab: Vec<&str> = cat["symbol_kind_vocabulary"]
        .as_array()
        .expect("symbol_kind_vocabulary")
        .iter()
        .map(|v| v.as_str().expect("kind str"))
        .collect();
    assert_eq!(sym_vocab, SYMBOL_KIND_VOCABULARY);
    for k in &sym_vocab {
        assert!(
            is_valid_symbol_kind(k),
            "catalog symbol_kind_vocabulary 非法项: {k}"
        );
    }
    let comp_vocab: Vec<&str> = cat["completion_kind_vocabulary"]
        .as_array()
        .expect("completion_kind_vocabulary")
        .iter()
        .map(|v| v.as_str().expect("kind str"))
        .collect();
    assert_eq!(comp_vocab, COMPLETION_KIND_VOCABULARY);

    let tools = cat["tools"].as_object().expect("tools object");
    assert!(tools.len() >= 40);

    for (name, def) in tools {
        let in_base = def
            .get("input_line_base")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let out_base = def
            .get("output_line_base")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let file_fmt = def
            .get("file_ref_format")
            .and_then(Value::as_str)
            .unwrap_or("repo-relative-posix");
        assert_eq!(in_base, 1, "catalog tool `{name}` input_line_base != 1");
        assert_eq!(out_base, 1, "catalog tool `{name}` output_line_base != 1");
        assert_eq!(
            file_fmt, "repo-relative-posix",
            "catalog tool `{name}` file_ref_format != repo-relative-posix"
        );

        if let Some(args) = def.get("args").and_then(Value::as_object) {
            for (arg_name, arg_def) in args {
                if let Some(desc) = arg_def.get("description").and_then(Value::as_str) {
                    assert!(
                        !desc.contains("0-based"),
                        "catalog tool `{name}` arg `{arg_name}` description still claims 0-based: {desc}"
                    );
                }
            }
        }
    }
}
