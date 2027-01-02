//! 出站成型层（ADR-0016 #7 / bd serena-rust-3exc + bd serena-rust-xr4n）。
//!
//! 内部 LSP 协议与 Rust 内存结构（`SymbolHit` / `Location` / `lsp_types::Range` /
//! `Position` / `FoldingRange` / `SymbolKind` 数值码等）一律保持 LSP 原值（**0-based**、
//! `file://` URI、数值 kind）；所有对外 wire 响应在 `dispatch_tool` 出站前统一经
//! [`normalize_output_positions`] 原地成型为：
//! 1. **位置基准 1-based**：`line` / `character` / `col` / `range` / `selectionRange` /
//!    `fromRanges` / `position` / `startLine` / `endLine` / `startChar` 与 CLI 入参、
//!    行级编辑、`read-file`、`search` 同基准，消除跨命令坐标换算。
//! 2. **SymbolKind 单一词表**：全部符号类 `kind` 统一为 LSP 3.17 **PascalCase**
//!    （[`SYMBOL_KIND_VOCABULARY`] / `Other(n)`）；内部 LSP 整数码不出站，仅入站
//!    hierarchy 互喂时由 [`lsp_symbol_kind_to_u32`] 还原。
//! 3. **文件标识主键 = 相对项目根路径（正斜杠 `/`）**：`file` / `uri` / `target` /
//!    `loc` / `changes` key / `documentChanges` key / 紧凑位置串全部归一为相对项目根路径；
//!    `file://` URI 与绝对路径仅在显式 `lsp_raw`（保留）时出现。
//!
//! 入站互喂（`call-hierarchy` / `type-hierarchy` 的 `--item` 参数）：消费者把
//! `prepare` 阶段输出的 1-based + 相对 `file` + PascalCase `kind` item 原样回传给
//! `incoming` / `outgoing` / `supertypes` / `subtypes` 时，经
//! [`normalize_hierarchy_item_inbound_with_root`] 还原回 LSP 0-based + `file://` URI +
//! 数值 `kind` 再转发给 LS。
//!
//! 唯一保留 0-based 与原始 URI 的诊断出口是 `_debug_raw=true` 附带的 `raw_lsp_response`
//! 字符串快照（原始 LSP 报文截断），本层跳过该键不改写原始报文。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// 出站 SymbolKind 单一词表：LSP 3.17 §SymbolKind 1..=26 的标准 PascalCase 名称。
///
/// 全仓符号类出站（`overview` / `symbol-tree` / `find-symbol` / `containing-symbol` /
/// `defining-symbol` / `completion` / `repo-map` / `call-hierarchy` / `type-hierarchy` /
/// `inlay-hint` / `candidates` / `recipe`）共用此词表；表外未知数值码统一编码为
/// `"Other(n)"`。
pub const SYMBOL_KIND_VOCABULARY: &[&str] = &[
    "File",
    "Module",
    "Namespace",
    "Package",
    "Class",
    "Method",
    "Property",
    "Field",
    "Constructor",
    "Enum",
    "Interface",
    "Function",
    "Variable",
    "Constant",
    "String",
    "Number",
    "Boolean",
    "Array",
    "Object",
    "Key",
    "Null",
    "EnumMember",
    "Struct",
    "Event",
    "Operator",
    "TypeParameter",
];

/// LSP 3.17 §CompletionItemKind 1..=25 的 PascalCase 名称（与 [`SYMBOL_KIND_VOCABULARY`]
/// 同风格，`EnumMember` 与 `TypeParameter` 对齐，25 项无独立 `Struct` 时 `22` 对应 `Struct`）。
pub const COMPLETION_KIND_VOCABULARY: &[&str] = &[
    "Text",
    "Method",
    "Function",
    "Constructor",
    "Field",
    "Variable",
    "Class",
    "Interface",
    "Module",
    "Property",
    "Unit",
    "Value",
    "Enum",
    "Keyword",
    "Snippet",
    "Color",
    "File",
    "Reference",
    "Folder",
    "EnumMember",
    "Constant",
    "Struct",
    "Event",
    "Operator",
    "TypeParameter",
];

/// 判断 `kind` 字符串是否属于单一 SymbolKind 词表（26 个 LSP PascalCase 名称或
/// `"Other(n)"` 表外码）。
pub fn is_valid_symbol_kind(kind: &str) -> bool {
    if SYMBOL_KIND_VOCABULARY.contains(&kind) {
        return true;
    }
    let Some(inner) = kind
        .strip_prefix("Other(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit())
}

/// LSP 3.17 SymbolKind 线号（1..=26）→ 单一词表 PascalCase 名；表外号 → `"Other(n)"`。
pub fn lsp_symbol_kind_to_name(code: u64) -> String {
    match code {
        1..=26 => SYMBOL_KIND_VOCABULARY[(code - 1) as usize].to_string(),
        other => format!("Other({other})"),
    }
}

/// 已知小写/snake_case 别名（历史 completion kind / repo-map text_scan / LSP 别名）→
/// 单一词表 PascalCase 名；已在词表或无法映射返回 `None`。
pub fn normalize_symbol_kind_str(raw: &str) -> Option<&'static str> {
    if let Some(&exact) = SYMBOL_KIND_VOCABULARY.iter().find(|&&k| k == raw) {
        return Some(exact);
    }
    match raw.to_ascii_lowercase().as_str() {
        "file" => Some("File"),
        "module" | "mod" => Some("Module"),
        "namespace" => Some("Namespace"),
        "package" => Some("Package"),
        "class" => Some("Class"),
        "method" => Some("Method"),
        "property" => Some("Property"),
        "field" => Some("Field"),
        "constructor" => Some("Constructor"),
        "enum" => Some("Enum"),
        "interface" | "trait" => Some("Interface"),
        "function" | "fn" => Some("Function"),
        "variable" | "var" => Some("Variable"),
        "constant" | "const" => Some("Constant"),
        "string" => Some("String"),
        "number" => Some("Number"),
        "boolean" | "bool" => Some("Boolean"),
        "array" => Some("Array"),
        "object" | "impl" => Some("Object"),
        "key" => Some("Key"),
        "null" => Some("Null"),
        "enummember" | "enum_member" => Some("EnumMember"),
        "struct" => Some("Struct"),
        "event" => Some("Event"),
        "operator" => Some("Operator"),
        "typeparameter" | "type_parameter" | "type" => Some("TypeParameter"),
        // CompletionItemKind 扩展名（与 LSP PascalCase 同风格）。
        "text" => Some("Text"),
        "unit" => Some("Unit"),
        "value" => Some("Value"),
        "keyword" => Some("Keyword"),
        "snippet" => Some("Snippet"),
        "color" => Some("Color"),
        "reference" => Some("Reference"),
        "folder" => Some("Folder"),
        "other" => Some("Other(0)"),
        _ => None,
    }
}

/// 将单个符号类 `kind` JSON 值原地规范到单一 PascalCase 词表：
/// - 字符串：通过 [`normalize_symbol_kind_str`] 映射到 PascalCase（无法映射保持原串交 fitness 暴露）；
/// - 非负整数（LSP raw wire code）：通过 [`lsp_symbol_kind_to_name`] 映射。
fn normalize_kind_field(obj: &mut Map<String, Value>) {
    let mapped = match obj.get("kind") {
        Some(Value::String(s)) => {
            normalize_symbol_kind_str(s).map(|canon| Value::String(canon.to_string()))
        }
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|code| Value::String(lsp_symbol_kind_to_name(code))),
        _ => None,
    };
    if let Some(v) = mapped {
        obj.insert("kind".to_string(), v);
    }
}

/// LSP 3.17 SymbolKind 线号（1..=26）供 hierarchy 入站互喂使用。
pub fn lsp_symbol_kind_to_u32(kind: &Value) -> Option<u32> {
    if let Some(n) = kind.as_u64() {
        return u32::try_from(n).ok().filter(|&c| c >= 1);
    }
    let s = kind.as_str()?;
    if let Some(idx) = SYMBOL_KIND_VOCABULARY.iter().position(|&k| k == s) {
        return Some((idx + 1) as u32);
    }
    if let Some(idx) = COMPLETION_KIND_VOCABULARY.iter().position(|&k| k == s) {
        return Some((idx + 1) as u32);
    }
    if let Some(canon) = normalize_symbol_kind_str(s) {
        if let Some(idx) = SYMBOL_KIND_VOCABULARY.iter().position(|&k| k == canon) {
            return Some((idx + 1) as u32);
        }
        if let Some(idx) = COMPLETION_KIND_VOCABULARY.iter().position(|&k| k == canon) {
            return Some((idx + 1) as u32);
        }
    }
    if let Some(inner) = s.strip_prefix("Other(").and_then(|x| x.strip_suffix(')'))
        && let Ok(n) = inner.parse::<u32>()
        && n >= 1
    {
        return Some(n);
    }
    None
}

/// 将文件标识（`file://` URI、绝对路径、含反斜杠或 `./` 前缀路径）归一化为
/// 相对 `root` 的正斜杠路径（Windows 大小写不敏感 + 盘符/8.3 canonicalize 容错）。
///
/// - `root == None`：只做斜杠归一与剥 `./`（不猜测根）；
/// - `file://` URI：先走 `crate::uri_to_path` 解码再按 `root` 剥前缀；非 `file://`
///   scheme（如 `untitled:` / `https://`）原样保留不丢信息；
/// - 项目外绝对路径（如标准库/外部依赖定义）：剥前缀失败保留正斜杠绝对路径（不截断目录名）。
pub fn uri_or_path_to_rel_file(raw: &str, root: Option<&Path>) -> String {
    if raw.starts_with("file://")
        && let Some(path) = crate::uri_to_path(raw)
    {
        return path_buf_to_rel_file(&path, root);
    }
    let slash = raw.replace('\\', "/");
    // 非 file:// scheme（如 untitled: / https:// / jdt:）原样保留。
    if has_non_file_scheme(&slash) {
        return raw.to_string();
    }
    let path = Path::new(&slash);
    if path.is_absolute() || slash.starts_with('/') {
        return path_buf_to_rel_file(path, root);
    }
    slash.trim_start_matches("./").to_string()
}

fn path_buf_to_rel_file(path: &Path, root: Option<&Path>) -> String {
    let slash_path = path.to_string_lossy().replace('\\', "/");
    let Some(root) = root else {
        return slash_path;
    };
    if let Ok(rel) = path.strip_prefix(root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if let Ok(rel) = path.strip_prefix(&canon_root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    // Windows 盘符/目录大小写漂移（如 LS 返回 `c:/users/...` 而 root 是 `C:\Users\...`）
    // 及 8.3 短名（canonicalize 存在路径对齐真实大小写）兜底。
    #[cfg(windows)]
    {
        let canon_path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Ok(rel) = canon_path.strip_prefix(&canon_root) {
            return rel.to_string_lossy().replace('\\', "/");
        }
        if let Some(rel) = strip_prefix_ascii_ci(&canon_root, path) {
            return rel;
        }
        if let Some(rel) = strip_prefix_ascii_ci(&canon_root, &canon_path) {
            return rel;
        }
        if let Some(rel) = strip_prefix_ascii_ci(root, path) {
            return rel;
        }
    }
    slash_path
}

#[cfg(windows)]
fn strip_prefix_ascii_ci(root: &Path, path: &Path) -> Option<String> {
    let r = root.to_string_lossy().replace('\\', "/");
    let p = path.to_string_lossy().replace('\\', "/");
    let r_trim = r.trim_end_matches('/');
    if p.len() <= r_trim.len() {
        return None;
    }
    if p.is_char_boundary(r_trim.len())
        && p[..r_trim.len()].eq_ignore_ascii_case(r_trim)
        && p.as_bytes()[r_trim.len()] == b'/'
    {
        return Some(p[r_trim.len() + 1..].to_string());
    }
    None
}

fn has_non_file_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    // 排除 Windows 单字母盘符 `C:/...`。
    scheme.len() > 1
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// 相对路径 → 绝对 `file://` URI（供 hierarchy 入站互喂重建 LS 所需的 `uri`）。
pub fn rel_file_to_file_uri(file: &str, root: Option<&Path>) -> String {
    if file.starts_with("file://") {
        return crate::normalize_file_uri(file);
    }
    if has_non_file_scheme(file) {
        return file.to_string();
    }
    let p = Path::new(file);
    let abs: PathBuf = if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(r) = root {
        r.join(p)
    } else {
        p.to_path_buf()
    };
    let slash = abs.to_string_lossy().replace('\\', "/");
    if slash.starts_with('/') {
        format!("file://{slash}")
    } else {
        format!("file:///{slash}")
    }
}

/// 紧凑位置串 `"path:line:col"` 成型：将前缀路径归一化为相对项目根路径（正斜杠），
/// 坐标保持 1-based。兼容 Windows 盘符 `D:/foo/a.rs:19:5`（`rsplitn(3, ':')` 拆末两段）。
pub fn normalize_compact_loc_str(loc: &str, root: Option<&Path>) -> String {
    let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
    if parts.len() == 3 && parts[0].parse::<u64>().is_ok() && parts[1].parse::<u64>().is_ok() {
        let file = uri_or_path_to_rel_file(parts[2], root);
        return format!("{file}:{}:{}", parts[1], parts[0]);
    }
    uri_or_path_to_rel_file(loc, root)
}

fn normalize_loc_field(obj: &mut Map<String, Value>, key: &str, root: Option<&Path>) {
    let updated = obj
        .get(key)
        .and_then(Value::as_str)
        .map(|s| Value::String(normalize_compact_loc_str(s, root)));
    if let Some(v) = updated {
        obj.insert(key.to_string(), v);
    }
}

/// 把对象里的 `uri`（及可选的 `targetUri`）原地替换为相对路径主键 `file`
/// （`targetUri` → `target_file`），确保出站不以 `uri` 键泄漏 `file://` URI。
fn replace_uri_with_file(
    obj: &mut Map<String, Value>,
    uri_key: &str,
    file_key: &str,
    root: Option<&Path>,
) {
    if let Some(uri_val) = obj.remove(uri_key) {
        let rel = uri_val
            .as_str()
            .map(|s| uri_or_path_to_rel_file(s, root))
            .unwrap_or_default();
        obj.insert(file_key.to_string(), Value::String(rel));
    }
}

/// 出站统一成型入口：一次原地完成位置 1-based 归一、SymbolKind 单一词表归一、
/// 文件标识相对项目根路径归一（零多余 clone）。
///
/// `root = None` 时跳过基于项目根的前缀剥离（仅做斜杠与 `./` 归一），纯单测可直接传入
/// `Some(Path::new("D:/fixture"))` 验证跨盘符与 Windows 大小写归一。
pub fn normalize_output_positions(tool: &str, value: &mut Value) {
    normalize_output_for_root(tool, value, None);
}

/// 带项目根路径的出站统一成型入口（`dispatch_tool` 生产出口调用）。
pub fn normalize_output_for_root(tool: &str, value: &mut Value, root: Option<&Path>) {
    match tool {
        "overview" => normalize_overview_value(value, root),
        "symbol-tree" => normalize_symbol_tree_value(value, root),
        "find-symbol" => normalize_find_symbol_value(value, root),
        "hover" => {
            if let Some(obj) = value.as_object_mut() {
                normalize_range_field(obj, "range", Direction::ToOneBased);
            }
        }
        "containing-symbol" => normalize_array_or_items(value, |item| {
            normalize_symbol_hit_value(item, root);
        }),
        "defining-symbol" => normalize_defining_symbol_value(value, root),
        "def" | "refs" | "find-implementations" => normalize_locations_envelope_value(value, root),
        "completion" => normalize_completion_value(value),
        "code-action" => normalize_array_or_items(value, |item| {
            normalize_code_action_value(item, root);
        }),
        "format" | "format-range" => normalize_text_edits_value(value),
        "inlay-hint" => normalize_array_or_items(value, normalize_inlay_hint_value),
        "document-highlight" | "code-lens" => {
            normalize_array_or_items(value, |item| {
                normalize_range_field_mut(item, "range", Direction::ToOneBased);
            });
        }
        "document-link" => normalize_array_or_items(value, |item| {
            normalize_document_link_value(item, root);
        }),
        "folding-range" => normalize_array_or_items(value, normalize_folding_range_value),
        "semantic-tokens" => normalize_semantic_tokens_value(value),
        "call-hierarchy" => normalize_array_or_items(value, |item| {
            normalize_call_hierarchy_value(item, root);
        }),
        "type-hierarchy" => normalize_array_or_items(value, |item| {
            normalize_hierarchy_item_outbound(item, root);
        }),
        "workspace-diagnostic" => normalize_array_or_items(value, |item| {
            normalize_diagnostic_value(item, root);
        }),
        "signature-help" => {
            if let Some(obj) = value.as_object_mut() {
                normalize_range_field(obj, "range", Direction::ToOneBased);
            }
        }
        "find-referencing-symbols" | "find-referencing-code-snippets" => {
            normalize_referencing_value(value, root);
        }
        "search" => normalize_search_value(value, root),
        "symbol-body" | "edit-context" => normalize_file_and_candidates_in_value(value, root),
        "repo-map" => normalize_repo_map_value(value, root),
        "warm" => normalize_warm_value(value, root),
        "recipe" => normalize_recipe_value(value, root),
        _ => {}
    }
}

/// 入站互喂：`call-hierarchy` / `type-hierarchy` 接收消费者回传的 `item`（来自
/// `prepare` 的 1-based + 相对 `file` + PascalCase `kind` wire 形态，或旧式 `uri`），
/// 将坐标归一化回 LSP 0-based（`saturating_sub(1)` 防下溢）、`file` 还原为 `uri`
/// （`file://`）、`kind` 还原为 LSP 数值码。非对象原样返回交下游报错。
pub fn normalize_hierarchy_item_inbound(mut item: Value) -> Value {
    normalize_hierarchy_item_inbound_with_root(&mut item, None);
    item
}

/// 带项目根的 hierarchy item 入站互喂（`dispatch_tool` 与 CLI `tool_request` 共用）。
pub fn normalize_hierarchy_item_inbound_with_root(item: &mut Value, root: Option<&Path>) {
    normalize_hierarchy_item_inbound_inner(item, root);
}

#[derive(Clone, Copy)]
enum Direction {
    ToOneBased,
    ToZeroBased,
}

impl Direction {
    fn apply(self, n: u64) -> u64 {
        match self {
            Self::ToOneBased => n.saturating_add(1),
            Self::ToZeroBased => n.saturating_sub(1),
        }
    }
}

// ============================================================================
// 底层 0-based ↔ 1-based 原语（原地 JSON 改写，零 clone）
// ============================================================================

fn bump_pos_obj(obj: &mut Map<String, Value>, dir: Direction) {
    for key in ["line", "character"] {
        if let Some(n) = obj.get(key).and_then(Value::as_u64) {
            obj.insert(key.to_string(), Value::from(dir.apply(n)));
        }
    }
}

fn bump_range_value(range: &mut Value, dir: Direction) {
    let Some(obj) = range.as_object_mut() else {
        return;
    };
    if let Some(start) = obj.get_mut("start").and_then(Value::as_object_mut) {
        bump_pos_obj(start, dir);
    }
    if let Some(end) = obj.get_mut("end").and_then(Value::as_object_mut) {
        bump_pos_obj(end, dir);
    }
}

fn normalize_range_field(obj: &mut Map<String, Value>, key: &str, dir: Direction) {
    if let Some(range) = obj.get_mut(key) {
        bump_range_value(range, dir);
    }
}

fn normalize_range_field_mut(val: &mut Value, key: &str, dir: Direction) {
    if let Some(obj) = val.as_object_mut() {
        normalize_range_field(obj, key, dir);
    }
}

fn normalize_range_array_field(obj: &mut Map<String, Value>, key: &str, dir: Direction) {
    if let Some(arr) = obj.get_mut(key).and_then(Value::as_array_mut) {
        for item in arr {
            bump_range_value(item, dir);
        }
    }
}

fn normalize_array_or_items<F: FnMut(&mut Value)>(value: &mut Value, mut f: F) {
    match value {
        Value::Array(arr) => {
            for item in arr {
                f(item);
            }
        }
        Value::Object(obj) => {
            if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
                for item in items {
                    f(item);
                }
            }
        }
        _ => {}
    }
}

// ============================================================================
// 逐工具出站归一化
// ============================================================================

fn normalize_overview_value(value: &mut Value, root: Option<&Path>) {
    match value {
        Value::Array(arr) => {
            for hit in arr {
                normalize_symbol_hit_value(hit, root);
            }
        }
        Value::Object(obj) => {
            for key in ["symbols", "items"] {
                if let Some(arr) = obj.get_mut(key).and_then(Value::as_array_mut) {
                    for hit in arr {
                        normalize_symbol_hit_value(hit, root);
                    }
                }
            }
            normalize_candidates_field(obj, root);
        }
        _ => {}
    }
}

fn normalize_symbol_tree_value(value: &mut Value, root: Option<&Path>) {
    let Some(root_obj) = value.as_object_mut() else {
        return;
    };
    normalize_file_field(root_obj, "dir", root);
    if let Some(errors) = root_obj.get_mut("errors").and_then(Value::as_array_mut) {
        for err in errors {
            if let Some(eo) = err.as_object_mut() {
                normalize_file_field(eo, "file", root);
            }
        }
    }
    let Some(entries) = root_obj.get_mut("entries").and_then(Value::as_array_mut) else {
        return;
    };
    for entry in entries {
        let Some(eo) = entry.as_object_mut() else {
            continue;
        };
        normalize_file_field(eo, "file", root);
        if let Some(symbols) = eo.get_mut("symbols").and_then(Value::as_array_mut) {
            for hit in symbols {
                normalize_symbol_hit_value(hit, root);
            }
        }
    }
}

fn normalize_find_symbol_value(value: &mut Value, root: Option<&Path>) {
    // 兼容裸数组形态（防旧调用路径直传 `Vec<SymbolHit>` 时绕过成型层）。
    if value.is_array() {
        let arr = std::mem::take(value);
        *value = serde_json::json!({ "compact": false, "items": arr });
    }
    let Some(root_obj) = value.as_object_mut() else {
        return;
    };
    normalize_candidates_field(root_obj, root);
    let Some(items) = root_obj.get_mut("items").and_then(Value::as_array_mut) else {
        return;
    };
    for item in items {
        if item.is_object() {
            normalize_symbol_hit_value(item, root);
        } else if let Some(pair) = item.as_array_mut()
            && pair.len() >= 2
            && let Some(loc) = pair[1].as_str()
        {
            pair[1] = Value::String(normalize_compact_loc_str(loc, root));
        } else if let Some(brief) = item.as_str() {
            // brief 形态：`"<name> <path>:<line>:<col>"`（最后一个空格分 name 与 loc）。
            if let Some((name, loc)) = brief.rsplit_once(' ') {
                *item = Value::String(format!("{name} {}", normalize_compact_loc_str(loc, root)));
            }
        }
    }
}

fn normalize_symbol_hit_value(hit: &mut Value, root: Option<&Path>) {
    let Some(obj) = hit.as_object_mut() else {
        return;
    };
    normalize_kind_field(obj);
    normalize_file_field(obj, "file", root);
    replace_uri_with_file(obj, "uri", "file", root);
    normalize_range_field(obj, "range", Direction::ToOneBased);
    normalize_range_field(obj, "selectionRange", Direction::ToOneBased);
}

fn normalize_defining_symbol_value(value: &mut Value, root: Option<&Path>) {
    normalize_array_or_items(value, |item| {
        let Some(obj) = item.as_object_mut() else {
            return;
        };
        if let Some(src) = obj.get_mut("source").and_then(Value::as_object_mut) {
            normalize_file_field(src, "file", root);
            bump_pos_obj(src, Direction::ToOneBased);
            // DefiningSymbolLocation 用 `col` 而非 `character`。
            if let Some(c) = src.get("col").and_then(Value::as_u64) {
                src.insert("col".to_string(), Value::from(c.saturating_add(1)));
            }
        }
        if let Some(sym) = obj.get_mut("symbol").and_then(Value::as_object_mut) {
            normalize_kind_field(sym);
            normalize_range_field(sym, "range", Direction::ToOneBased);
        }
    });
}

fn normalize_locations_envelope_value(value: &mut Value, root: Option<&Path>) {
    let Some(items) = value
        .as_object_mut()
        .and_then(|o| o.get_mut("items"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for item in items {
        if let Some(s) = item.as_str() {
            *item = Value::String(normalize_compact_loc_str(s, root));
            continue;
        }
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        replace_uri_with_file(obj, "uri", "file", root);
        replace_uri_with_file(obj, "targetUri", "file", root);
        normalize_range_field(obj, "range", Direction::ToOneBased);
        normalize_range_field(obj, "targetRange", Direction::ToOneBased);
        normalize_range_field(obj, "targetSelectionRange", Direction::ToOneBased);
    }
}

fn normalize_completion_value(value: &mut Value) {
    let Some(items) = value
        .as_object_mut()
        .and_then(|o| o.get_mut("items"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for item in items {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        normalize_kind_field(obj);
        // compact 形态下 `edits` 已是 `[["L1:1", "..."]]`（1-based）；
        // 仅非 compact 形态存在 `additional_text_edits` / `additionalTextEdits` / `textEdit`。
        if let Some(edits) = obj.get_mut("additional_text_edits") {
            normalize_text_edits_value(edits);
        }
        if let Some(edits) = obj.get_mut("additionalTextEdits") {
            normalize_text_edits_value(edits);
        }
        if let Some(te) = obj.get_mut("textEdit").and_then(Value::as_object_mut) {
            normalize_range_field(te, "range", Direction::ToOneBased);
        }
    }
}

fn normalize_diagnostic_value(d: &mut Value, root: Option<&Path>) {
    let Some(obj) = d.as_object_mut() else {
        return;
    };
    normalize_range_field(obj, "range", Direction::ToOneBased);
    if let Some(rel) = obj
        .get_mut("relatedInformation")
        .and_then(Value::as_array_mut)
    {
        for info in rel {
            if let Some(loc) = info
                .as_object_mut()
                .and_then(|o| o.get_mut("location"))
                .and_then(Value::as_object_mut)
            {
                replace_uri_with_file(loc, "uri", "file", root);
                normalize_range_field(loc, "range", Direction::ToOneBased);
            }
        }
    }
}

fn normalize_text_edits_value(val: &mut Value) {
    let Some(arr) = val.as_array_mut() else {
        return;
    };
    for item in arr {
        normalize_range_field_mut(item, "range", Direction::ToOneBased);
    }
}

fn normalize_code_action_value(item: &mut Value, root: Option<&Path>) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    if let Some(diags) = obj.get_mut("diagnostics").and_then(Value::as_array_mut) {
        for d in diags {
            normalize_diagnostic_value(d, root);
        }
    }
    if let Some(edit) = obj.get_mut("edit").and_then(Value::as_object_mut) {
        if let Some(changes) = edit.get_mut("changes").and_then(Value::as_object_mut) {
            let old_map = std::mem::take(changes);
            let mut new_map = Map::with_capacity(old_map.len());
            for (k, mut edits) in old_map {
                normalize_text_edits_value(&mut edits);
                new_map.insert(uri_or_path_to_rel_file(&k, root), edits);
            }
            *changes = new_map;
        }
        if let Some(doc_changes) = edit
            .get_mut("documentChanges")
            .and_then(Value::as_array_mut)
        {
            for dc in doc_changes {
                let Some(dco) = dc.as_object_mut() else {
                    continue;
                };
                replace_uri_with_file(dco, "uri", "file", root);
                if let Some(td) = dco.get_mut("textDocument").and_then(Value::as_object_mut) {
                    replace_uri_with_file(td, "uri", "file", root);
                }
                if let Some(edits) = dco.get_mut("edits").and_then(Value::as_array_mut) {
                    for e in edits {
                        if let Some(eo) = e.as_object_mut() {
                            normalize_range_field(eo, "range", Direction::ToOneBased);
                            if let Some(te) = eo.get_mut("textEdit").and_then(Value::as_object_mut)
                            {
                                normalize_range_field(te, "range", Direction::ToOneBased);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn normalize_inlay_hint_value(item: &mut Value) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    // 仅数字 kind（LSP InlayHintKind）映射为 PascalCase；字符串 label 不误伤。
    normalize_kind_field(obj);
    if let Some(pos) = obj.get_mut("position").and_then(Value::as_object_mut) {
        bump_pos_obj(pos, Direction::ToOneBased);
    }
    if let Some(edits) = obj.get_mut("textEdits") {
        normalize_text_edits_value(edits);
    }
}

fn normalize_document_link_value(item: &mut Value, root: Option<&Path>) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    normalize_range_field(obj, "range", Direction::ToOneBased);
    if let Some(target) = obj.get("target").and_then(Value::as_str) {
        let rel = uri_or_path_to_rel_file(target, root);
        obj.insert("target".to_string(), Value::String(rel));
    }
}

fn normalize_folding_range_value(item: &mut Value) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    for key in ["startLine", "endLine", "startCharacter", "endCharacter"] {
        if let Some(n) = obj.get(key).and_then(Value::as_u64) {
            obj.insert(key.to_string(), Value::from(n.saturating_add(1)));
        }
    }
}

fn normalize_semantic_tokens_value(value: &mut Value) {
    // LSP 协议原生 `data` 数组是 delta 编码，保持原样；解析后的 `tokens[]` 全部 1-based。
    let Some(tokens) = value
        .as_object_mut()
        .and_then(|o| o.get_mut("tokens"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for item in tokens {
        if let Some(obj) = item.as_object_mut() {
            for key in ["line", "startChar", "start_char"] {
                if let Some(n) = obj.get(key).and_then(Value::as_u64) {
                    obj.insert(key.to_string(), Value::from(n.saturating_add(1)));
                }
            }
        }
    }
}

fn normalize_hierarchy_item(item: &mut Value, dir: Direction) {
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    normalize_range_field(obj, "range", dir);
    normalize_range_field(obj, "selectionRange", dir);
    normalize_range_field(obj, "selection_range", dir);
    normalize_range_array_field(obj, "fromRanges", dir);
    normalize_range_array_field(obj, "from_ranges", dir);
}

fn normalize_hierarchy_item_outbound(item: &mut Value, root: Option<&Path>) {
    normalize_hierarchy_item(item, Direction::ToOneBased);
    if let Some(obj) = item.as_object_mut() {
        normalize_kind_field(obj);
        normalize_file_field(obj, "file", root);
        replace_uri_with_file(obj, "uri", "file", root);
    }
}

fn normalize_hierarchy_item_inbound_inner(item: &mut Value, root: Option<&Path>) {
    normalize_hierarchy_item(item, Direction::ToZeroBased);
    let Some(obj) = item.as_object_mut() else {
        return;
    };
    // 相对路径 `file` 还原回 LSP 所需的 `uri`（`file://`）；若已是 `uri` 则规范盘符。
    if let Some(file_val) = obj.remove("file") {
        let uri_val = match file_val.as_str() {
            Some(s) => Value::String(rel_file_to_file_uri(s, root)),
            None => file_val,
        };
        obj.entry("uri".to_string()).or_insert(uri_val);
    } else if let Some(uri_str) = obj.get("uri").and_then(Value::as_str) {
        let normalized = crate::normalize_file_uri(uri_str);
        if normalized != uri_str {
            obj.insert("uri".to_string(), Value::String(normalized));
        }
    }
    // PascalCase kind 字符串还原回 LSP 数值码（`lsp_types::SymbolKind` 反序列化需要整数）。
    if let Some(code) = obj.get("kind").and_then(lsp_symbol_kind_to_u32) {
        obj.insert("kind".to_string(), Value::from(code));
    }
}

fn normalize_call_hierarchy_value(item: &mut Value, root: Option<&Path>) {
    normalize_hierarchy_item_outbound(item, root);
    // IncomingCall: { from: CallHierarchyItem, fromRanges }
    // OutgoingCall: { to: CallHierarchyItem, fromRanges }
    // 注意 fromRanges 已在上方 normalize_hierarchy_item_outbound 处理，此处只递归 from/to。
    if let Some(obj) = item.as_object_mut() {
        for nested in ["from", "to"] {
            if let Some(n) = obj.get_mut(nested) {
                normalize_hierarchy_item_outbound(n, root);
            }
        }
    }
}

fn normalize_file_field(obj: &mut Map<String, Value>, key: &str, root: Option<&Path>) {
    let updated = obj
        .get(key)
        .and_then(Value::as_str)
        .map(|s| Value::String(uri_or_path_to_rel_file(s, root)));
    if let Some(v) = updated {
        obj.insert(key.to_string(), v);
    }
}

fn normalize_candidates_field(obj: &mut Map<String, Value>, root: Option<&Path>) {
    if let Some(cands) = obj.get_mut("candidates").and_then(Value::as_array_mut) {
        for cand in cands {
            if let Some(co) = cand.as_object_mut() {
                // SymbolCandidate：仅当存在 `name` 时才视为符号候选（避免误碰非符号对象）。
                if co.contains_key("name") {
                    normalize_kind_field(co);
                    normalize_file_field(co, "file", root);
                }
            }
        }
    }
}

fn normalize_referencing_value(value: &mut Value, root: Option<&Path>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    normalize_candidates_field(obj, root);
    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(io) = item.as_object_mut() {
                normalize_file_field(io, "file", root);
                normalize_loc_field(io, "loc", root);
                normalize_kind_field(io);
            }
        }
    }
    if let Some(groups) = obj.get_mut("groups").and_then(Value::as_array_mut) {
        for g in groups {
            if let Some(go) = g.as_object_mut() {
                normalize_file_field(go, "file", root);
                if let Some(samples) = go.get_mut("samples").and_then(Value::as_array_mut) {
                    for s in samples {
                        if let Some(so) = s.as_object_mut() {
                            normalize_file_field(so, "file", root);
                        }
                    }
                }
            }
        }
    }
}

fn normalize_search_value(value: &mut Value, root: Option<&Path>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    if let Some(hits) = obj.get_mut("hits").and_then(Value::as_array_mut) {
        for h in hits {
            if let Some(ho) = h.as_object_mut() {
                normalize_file_field(ho, "file", root);
            }
        }
    }
    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(s) = item.as_str() {
                // brief 形态：`"<file>:<line>:<col>: <text>"`
                if let Some((loc, text)) = s.split_once(": ") {
                    *item =
                        Value::String(format!("{}: {text}", normalize_compact_loc_str(loc, root)));
                }
            }
        }
    }
}

fn normalize_file_and_candidates_in_value(value: &mut Value, root: Option<&Path>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    normalize_file_field(obj, "file", root);
    normalize_candidates_field(obj, root);
    for list_key in ["callers", "tests"] {
        if let Some(arr) = obj.get_mut(list_key).and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(io) = item.as_object_mut() {
                    normalize_file_field(io, "file", root);
                }
            }
        }
    }
}

fn normalize_repo_map_value(value: &mut Value, root: Option<&Path>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    if let Some(top) = obj.get_mut("top").and_then(Value::as_array_mut) {
        for entry in top {
            if let Some(eo) = entry.as_object_mut() {
                normalize_file_field(eo, "file", root);
                normalize_kind_field(eo);
            }
        }
    }
    if let Some(errors) = obj.get_mut("errors").and_then(Value::as_array_mut) {
        for err in errors {
            if let Some(eo) = err.as_object_mut() {
                normalize_file_field(eo, "file", root);
            }
        }
    }
}

fn normalize_warm_value(value: &mut Value, root: Option<&Path>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    // 仅归一 `probe_file`（文件标识）；`project` 是项目根目录绝对路径，不动。
    normalize_file_field(obj, "probe_file", root);
}

fn normalize_recipe_value(value: &mut Value, root: Option<&Path>) {
    normalize_shape_recursive(value, root, 0);
}

/// 递归成型 `recipe` 聚合信封（`ct_tldr` / `ct_impact` / `ct_pick` / `ct_goto_callers` /
/// `ct_define_feature` / `ct_review_diff` 等嵌套结构）：只处理已知位置/符号 kind/文件键。
fn normalize_shape_recursive(value: &mut Value, root: Option<&Path>, depth: usize) {
    if depth > 8 {
        return;
    }
    match value {
        Value::Array(arr) => {
            for item in arr {
                normalize_shape_recursive(item, root, depth + 1);
            }
        }
        Value::Object(obj) => {
            let is_symbol_like = obj.contains_key("name")
                && (obj.contains_key("range")
                    || obj.contains_key("selectionRange")
                    || obj.contains_key("line")
                    || obj.contains_key("start_line"));
            if is_symbol_like {
                normalize_kind_field(obj);
            }
            normalize_file_field(obj, "file", root);
            replace_uri_with_file(obj, "uri", "file", root);
            normalize_loc_field(obj, "loc", root);
            normalize_range_field(obj, "range", Direction::ToOneBased);
            normalize_range_field(obj, "selectionRange", Direction::ToOneBased);
            normalize_candidates_field(obj, root);
            for (k, v) in obj.iter_mut() {
                if k == "raw_lsp_response" {
                    continue;
                }
                normalize_shape_recursive(v, root, depth + 1);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_overview_symbol_tree_and_selection_range() {
        let mut ov = json!([
            {
                "name": "Cart",
                "kind": "Class",
                "uri": "file:///D:/p/cart.ts",
                "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 10, "character": 1 } },
                "selectionRange": { "start": { "line": 2, "character": 6 }, "end": { "line": 2, "character": 10 } }
            }
        ]);
        normalize_output_positions("overview", &mut ov);
        assert_eq!(ov[0]["range"]["start"]["line"], json!(3));
        assert_eq!(ov[0]["range"]["start"]["character"], json!(1));
        assert_eq!(ov[0]["range"]["end"]["line"], json!(11));
        assert_eq!(ov[0]["range"]["end"]["character"], json!(2));
        assert_eq!(ov[0]["selectionRange"]["start"]["line"], json!(3));
        assert_eq!(ov[0]["selectionRange"]["start"]["character"], json!(7));

        let mut tree = json!({
            "dir": ".",
            "files_scanned": 1,
            "truncated": false,
            "entries": [{
                "file": "cart.ts",
                "symbols": [{
                    "name": "Cart",
                    "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 10, "character": 1 } },
                    "selectionRange": { "start": { "line": 2, "character": 6 }, "end": { "line": 2, "character": 10 } }
                }]
            }],
            "errors": []
        });
        normalize_output_positions("symbol-tree", &mut tree);
        assert_eq!(
            tree["entries"][0]["symbols"][0]["range"]["start"]["line"],
            json!(3)
        );
        assert_eq!(
            tree["entries"][0]["symbols"][0]["selectionRange"]["start"]["line"],
            json!(3)
        );
    }

    #[test]
    fn normalizes_hierarchy_outbound_and_inbound_roundtrip() {
        let root = Path::new("D:/p");
        let mut prep = json!([{
            "name": "calc",
            "kind": 12,
            "uri": "file:///D:/p/a.rs",
            "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 4, "character": 1 } },
            "selectionRange": { "start": { "line": 2, "character": 3 }, "end": { "line": 2, "character": 7 } }
        }]);
        normalize_output_for_root("call-hierarchy", &mut prep, Some(root));
        assert_eq!(prep[0]["kind"], json!("Function"));
        assert!(prep[0].get("uri").is_none(), "出站不得泄漏 uri: {prep}");
        assert_eq!(prep[0]["file"], json!("a.rs"));
        assert_eq!(prep[0]["range"]["start"]["line"], json!(3));
        assert_eq!(prep[0]["selectionRange"]["start"]["character"], json!(4));

        let inbound = normalize_hierarchy_item_inbound(prep[0].clone());
        assert_eq!(inbound["kind"], json!(12));
        assert!(inbound.get("file").is_none());
        assert_eq!(inbound["uri"], json!("file:///a.rs"));
        assert_eq!(inbound["range"]["start"]["line"], json!(2));
        assert_eq!(inbound["range"]["start"]["character"], json!(0));
        assert_eq!(inbound["selectionRange"]["start"]["line"], json!(2));
        assert_eq!(inbound["selectionRange"]["start"]["character"], json!(3));

        let mut inbound_with_root = prep[0].clone();
        normalize_hierarchy_item_inbound_with_root(&mut inbound_with_root, Some(root));
        assert_eq!(inbound_with_root["uri"], json!("file:///D:/p/a.rs"));
        assert_eq!(inbound_with_root["kind"], json!(12));

        let mut incoming = json!([{
            "from": {
                "name": "main",
                "kind": 12,
                "uri": "file:///D:/p/main.rs",
                "range": { "start": { "line": 8, "character": 0 }, "end": { "line": 12, "character": 1 } },
                "selectionRange": { "start": { "line": 8, "character": 3 }, "end": { "line": 8, "character": 7 } }
            },
            "fromRanges": [{ "start": { "line": 9, "character": 4 }, "end": { "line": 9, "character": 8 } }]
        }]);
        normalize_output_for_root("call-hierarchy", &mut incoming, Some(root));
        assert_eq!(incoming[0]["from"]["kind"], json!("Function"));
        assert!(incoming[0]["from"].get("uri").is_none());
        assert_eq!(incoming[0]["from"]["file"], json!("main.rs"));
        assert_eq!(incoming[0]["from"]["range"]["start"]["line"], json!(9));
        assert_eq!(incoming[0]["fromRanges"][0]["start"]["line"], json!(10));
        assert_eq!(incoming[0]["fromRanges"][0]["start"]["character"], json!(5));
    }

    #[test]
    fn normalizes_symbol_kind_and_relative_file_across_shapes() {
        let root = Path::new("D:/fixture");
        let mut ov = json!([{
            "name": "Cart",
            "kind": "Class",
            "uri": "file:///d%3A/fixture/src/cart.ts",
            "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 5, "character": 1 } }
        }]);
        normalize_output_for_root("overview", &mut ov, Some(root));
        assert!(ov[0].get("uri").is_none());
        assert_eq!(ov[0]["file"], json!("src/cart.ts"));
        assert_eq!(ov[0]["kind"], json!("Class"));

        // completion kind 小写 → LSP PascalCase
        let mut comp = json!({
            "compact": true,
            "items": [{ "label": "total", "kind": "function" }, { "label": "E", "kind": "enum_member" }, { "label": "x", "kind": "other" }],
            "raw_count": 3
        });
        normalize_output_for_root("completion", &mut comp, Some(root));
        assert_eq!(comp["items"][0]["kind"], json!("Function"));
        assert_eq!(comp["items"][1]["kind"], json!("EnumMember"));
        assert_eq!(comp["items"][2]["kind"], json!("Other(0)"));

        // refs compact / find-symbol compact 剥 root 前缀（Windows 盘符含冒号）
        let mut refs = json!({
            "compact": true,
            "items": ["D:/fixture/src/lib.rs:19:5", "file:///d%3A/fixture/src/report.rs:6:55"],
            "raw_count": 2
        });
        normalize_output_for_root("refs", &mut refs, Some(root));
        assert_eq!(refs["items"][0], json!("src/lib.rs:19:5"));
        assert_eq!(refs["items"][1], json!("src/report.rs:6:55"));

        let mut fs = json!({
            "compact": true,
            "items": [["apply_tax", "D:/fixture/src/pricing.rs:7:8"]],
            "raw_count": 1
        });
        normalize_output_for_root("find-symbol", &mut fs, Some(root));
        assert_eq!(fs["items"][0][1], json!("src/pricing.rs:7:8"));

        // code-action edit.changes key & documentChanges uri 归一
        let mut ca = json!([{
            "title": "Fix",
            "kind": "quickfix",
            "diagnostics": [{
                "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 4 } },
                "relatedInformation": [{
                    "location": {
                        "uri": "file:///D:/fixture/src/a.rs",
                        "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 3 } }
                    },
                    "message": "see"
                }]
            }],
            "edit": {
                "changes": {
                    "file:///d%3A/fixture/src/a.rs": [{
                        "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 4 } },
                        "newText": "fixed"
                    }]
                }
            }
        }]);
        normalize_output_for_root("code-action", &mut ca, Some(root));
        assert_eq!(
            ca[0]["kind"],
            json!("quickfix"),
            "CodeActionKind 不属 SymbolKind 不得误改"
        );
        assert_eq!(
            ca[0]["diagnostics"][0]["relatedInformation"][0]["location"]["file"],
            json!("src/a.rs")
        );
        assert!(
            ca[0]["diagnostics"][0]["relatedInformation"][0]["location"]
                .get("uri")
                .is_none()
        );
        assert!(ca[0]["edit"]["changes"].get("src/a.rs").is_some());
        assert!(
            ca[0]["edit"]["changes"]
                .get("file:///d%3A/fixture/src/a.rs")
                .is_none()
        );

        // SymbolKind vocabulary 26 项全有效 + Other(n)
        assert_eq!(SYMBOL_KIND_VOCABULARY.len(), 26);
        for k in SYMBOL_KIND_VOCABULARY {
            assert!(is_valid_symbol_kind(k), "{k}");
        }
        assert!(is_valid_symbol_kind("Other(27)"));
        assert!(!is_valid_symbol_kind("function"));
        assert!(!is_valid_symbol_kind("struct"));
        assert!(!is_valid_symbol_kind("impl"));
        assert!(!is_valid_symbol_kind(""));
    }

    #[test]
    fn leaves_already_one_based_and_handles_zero_underflow() {
        let mut diag = json!({ "items": ["[error] L1:1 E0308: msg"], "pending": false });
        let before = diag.clone();
        normalize_output_positions("diagnostics", &mut diag);
        assert_eq!(diag, before);

        let inbound_zero = normalize_hierarchy_item_inbound(json!({
            "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }
        }));
        assert_eq!(inbound_zero["range"]["start"]["line"], json!(0));
    }
}
