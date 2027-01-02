//! bd serena-rust-vqdg：写类工具符号名回退链。
//!
//! 盲测 P1-1：find-symbol 的输出名 / 用户直觉写法喂给写类工具（symbol-body /
//! replace-body / replace-text-in-symbol / edit-context）时 BAD_ARGS——
//! documentSymbol 的 LS 名与 workspace/symbol 输出名形态脱节（Go `Triangle.Area`
//! vs `(*Triangle).Area`、PowerShell `Format-LogLine` vs `function Format-LogLine ()`、
//! bash 裸名 vs `greet()`）。
//!
//! 铁律：**精确名行为零变化**——仅 normalize 后精确匹配失败才启用回退；回退
//! 唯一命中才生效；多命中报歧义列候选；命中解释随响应 warning 透出（禁静默猜）。

use ls_adapters::symbol_quirks;
use lsp_types::{DocumentSymbol, DocumentSymbolResponse, Range};

/// 单个候选符号（解析输入）。
pub(crate) struct Entry {
    /// 匹配键名（lib.rs 侧 = normalize 后 LS 名；edit_tools 侧 = 裸 LS 名，
    /// 与其精确层现状一致）。
    pub name: String,
    pub range: Range,
}

/// 灵活解析结果。
#[derive(Debug)]
pub(crate) enum Resolved {
    /// 精确命中（现状路径，无回退说明）。
    Exact { range: Range },
    /// 回退命中——`note` 说明命中了哪种解释（调用方透出响应 warning）；
    /// `ls_name` = LS 侧真名（body 内定位用，Go 回退场景与用户输入名不同）。
    Fallback {
        range: Range,
        ls_name: String,
        note: String,
    },
    /// 回退多命中——候选描述（LS 名 + 规则），调用方组装歧义错误。
    Ambiguous { candidates: Vec<String> },
    /// 精确与回退都未命中。
    NotFound,
}

/// 候选名生成（输入 = normalize 后的 LS 名）。返回 (候选名, 规则描述)，
/// 不含原名本身（精确层已查）。
fn fallback_candidates(lang: &str, name: &str) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let push = |out: &mut Vec<(String, &'static str)>, cand: String, why: &'static str| {
        if !cand.is_empty() && cand != name && !out.iter().any(|(e, _)| *e == cand) {
            out.push((cand, why));
        }
    };
    // 通用：尾部调用括号剥除（bash `greet()`、PS `function F ()`、`F ()`）。
    // 剥后含 `(` 说明剥错段（C++ `operator()` 类的防御），放弃。
    let trimmed = name.trim_end();
    if let Some(head) = trimmed.strip_suffix("()") {
        let head = head.trim_end();
        if !head.contains('(') {
            push(&mut out, head.to_string(), "call-suffix () stripped");
            if matches!(lang, "powershell" | "bash")
                && let Some(bare) = head.strip_prefix("function ")
            {
                push(
                    &mut out,
                    bare.trim_start().to_string(),
                    "function prefix + () stripped",
                );
            }
        }
    }
    // PowerShell / bash：独立 `function foo` 前缀形态。
    if matches!(lang, "powershell" | "bash")
        && let Some(bare) = trimmed.strip_prefix("function ")
    {
        let bare = bare.trim_start();
        if !bare.is_empty() {
            push(&mut out, bare.to_string(), "function prefix stripped");
        }
    }
    // Go：receiver 剥除 `(*Triangle).Area` / `(Triangle).Area` → `Triangle.Area`
    // （gopls workspace/symbol 输出形态，find-symbol 消费者的直觉写法）。
    if lang == "go"
        && let Some(rest) = name.strip_prefix('(')
        && let Some(sep) = rest.find(").")
    {
        let recv = rest[..sep].trim().trim_start_matches('*').trim();
        let method = rest[sep + 2..].trim();
        if !recv.is_empty() && !method.is_empty() && !recv.contains('(') {
            push(
                &mut out,
                format!("{recv}.{method}"),
                "go receiver prefix stripped",
            );
        }
    }
    out
}

/// documentSymbol 树（Nested/Flat）→ 回退链候选列表。
///
/// `normalize=true`（lib.rs documentSymbol 路径）：名字过 per-LS quirk 归一，
/// 与 `find_symbol_range` 精确键同源；`normalize=false`（edit_tools 路径）：裸
/// LS 名，与其精确层（`walk_nested` 裸等值）同源——两条路径各自的精确行为
/// 零变化，回退层与各自精确层同键生成候选。
pub(crate) fn collect_entries(
    resp: Option<&DocumentSymbolResponse>,
    lang: &str,
    normalize: bool,
) -> Vec<Entry> {
    use lsp_types::DocumentSymbol;
    fn walk(items: &[DocumentSymbol], lang: &str, normalize: bool, out: &mut Vec<Entry>) {
        for it in items {
            let name = if normalize {
                symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
            } else {
                it.name.clone()
            };
            out.push(Entry {
                name,
                range: it.range,
            });
            if let Some(children) = it.children.as_ref() {
                walk(children, lang, normalize, out);
            }
        }
    }
    let mut out = Vec::new();
    match resp {
        Some(DocumentSymbolResponse::Nested(items)) => walk(items, lang, normalize, &mut out),
        Some(DocumentSymbolResponse::Flat(items)) => {
            for it in items {
                let name = if normalize {
                    symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
                } else {
                    it.name.clone()
                };
                out.push(Entry {
                    name,
                    range: it.location.range,
                });
            }
        }
        None => {}
    }
    out
}

/// 灵活解析：精确层（首个等值命中即返回，序与既有 walk 一致）→ 回退层
/// （唯一命中才生效）。
pub(crate) fn resolve(entries: &[Entry], symbol: &str, lang: &str) -> Resolved {
    for e in entries {
        if e.name == symbol {
            return Resolved::Exact { range: e.range };
        }
    }
    // 双向回退：A) LS 名衍生候选 == 用户输入（树内 `(*Triangle).Area` vs 输入
    // `Triangle.Area` / `function F ()` vs 输入 `F`）；B) 用户输入衍生候选 == LS
    // 名（输入 `greet_user()` vs 树内裸名 `greet_user`）。两侧同一规则表，唯一
    // 命中才生效。
    let input_cands = fallback_candidates(lang, symbol);
    let mut hits: Vec<(Range, String, &'static str)> = Vec::new();
    for e in entries {
        let mut why_hit: Option<&'static str> = None;
        for (cand, why) in fallback_candidates(lang, &e.name) {
            if cand == symbol {
                why_hit = Some(why);
                break;
            }
        }
        if why_hit.is_none() {
            for (cand, why) in &input_cands {
                if *cand == e.name {
                    why_hit = Some(why);
                    break;
                }
            }
        }
        if let Some(why) = why_hit {
            hits.push((e.range, e.name.clone(), why));
        }
    }
    match hits.len() {
        0 => Resolved::NotFound,
        1 => {
            let (range, ls_name, why) = hits.remove(0);
            Resolved::Fallback {
                range,
                note: format!(
                    "symbol `{symbol}` not matched exactly; resolved via fallback to `{ls_name}` ({why})"
                ),
                ls_name,
            }
        }
        _ => Resolved::Ambiguous {
            candidates: hits
                .into_iter()
                .map(|(_, name, why)| format!("{name} ({why})"))
                .collect(),
        },
    }
}

/// symbol-body 类工具的返回载体：body 文本 + 回退命中的附加信息
///（精确命中时 ls_name/note 均 None——wire 零变化）。
pub struct SymbolBodyHit {
    pub body: String,
    pub ls_name: Option<String>,
    pub note: Option<String>,
}

// ---------------------------------------------------------------------------
// GitHub Be90nia/serena-cli#1：写类工具裸符号名多候选守卫。
// 替换前行为 = `find_symbol_range`/`find_first` 首个裸等值命中静默生效（同名
// 方法改错也编译通过）。此处收集**全部**同名候选：>1 拒绝（结构化候选清单 +
// 消歧指引），`--line/--col` 坐标可精准命中唯一候选并附 warning。
// ---------------------------------------------------------------------------

/// 单个树内命中（内部形态：range 供写切片，candidate 供 wire 序列化）。
struct ExactHit {
    range: Range,
    cand: crate::SymbolCandidate,
}

/// 精确层多候选解析结果（写类工具守卫；读类 `find_symbol_range` 路径不受影响）。
#[derive(Debug)]
pub(crate) enum ExactResolution {
    /// 唯一命中（可能经位置消歧选出；`warning` = 消歧说明，随响应 warning 透出）。
    Unique {
        range: Range,
        warning: Option<String>,
    },
    /// 多候选且未消歧 / 坐标未命中任何候选 / 坐标横跨多个同尺寸候选——拒绝。
    Ambiguous {
        candidates: Vec<crate::SymbolCandidate>,
        detail: String,
    },
    NotFound,
}

fn range_contains(r: &Range, line: u32, col: u32) -> bool {
    (r.start.line, r.start.character) <= (line, col) && (line, col) <= (r.end.line, r.end.character)
}

fn span_of(r: &Range) -> (u32, u32) {
    (
        r.end.line.saturating_sub(r.start.line),
        r.end.character.saturating_sub(r.start.character),
    )
}

/// 人读候选摘要（message 内联；上限 [`crate::AMBIGUITY_CANDIDATES_SHOWN`] 折叠）。
fn summarize(hits: &[&ExactHit]) -> String {
    let mut parts: Vec<String> = hits
        .iter()
        .take(crate::AMBIGUITY_CANDIDATES_SHOWN)
        .map(|h| {
            let under = if h.cand.container.is_empty() {
                String::new()
            } else {
                format!(" under {}", h.cand.container.join(" › "))
            };
            format!(
                "{}({}) {}:{}-{}:{}{}",
                h.cand.name,
                h.cand.kind,
                h.cand.start_line,
                h.cand.start_col,
                h.cand.end_line,
                h.cand.end_col,
                under
            )
        })
        .collect();
    let extra = hits.len().saturating_sub(crate::AMBIGUITY_CANDIDATES_SHOWN);
    if extra > 0 {
        parts.push(format!("+{extra} more"));
    }
    parts.join("; ")
}

fn to_candidates(hits: &[&ExactHit]) -> Vec<crate::SymbolCandidate> {
    // bd y566②：同坐标候选去重（盲测 total 4 候选写作 30;30;44;44——同名候选
    // 双列），回显一次即可；不同列的真实同行符号（列不同）保留。
    let mut seen = std::collections::HashSet::new();
    hits.iter()
        .map(|h| h.cand.clone())
        .filter(|c| seen.insert((c.name.clone(), c.start_line, c.start_col)))
        .collect()
}

/// 写类工具精确层：收集**全部**同名候选；>1 时拒绝（位置消歧可救），绝不取首个。
/// `normalize` 语义同 [`collect_entries`]（lib.rs documentSymbol 路径 true /
/// edit_tools 裸名路径 false——与各自旧精确层同键，精确行为仅由「首个」变「多候选守卫」）。
/// `pos_hint` = LSP 0-based 消歧坐标（wire args line/col；CLI 已按 1-based 入参 -1）。
pub(crate) fn resolve_exact_multi(
    resp: Option<&DocumentSymbolResponse>,
    symbol: &str,
    lang: &str,
    normalize: bool,
    pos_hint: Option<(u32, u32)>,
) -> ExactResolution {
    fn walk(
        items: &[DocumentSymbol],
        lang: &str,
        normalize: bool,
        container: &[String],
        out: &mut Vec<ExactHit>,
    ) {
        for it in items {
            let name = if normalize {
                symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
            } else {
                it.name.clone()
            };
            out.push(ExactHit {
                range: it.range,
                cand: crate::SymbolCandidate {
                    name,
                    kind: crate::kind_from_lsp(&it.kind).label(),
                    start_line: it.range.start.line + 1,
                    start_col: it.range.start.character + 1,
                    end_line: it.range.end.line + 1,
                    end_col: it.range.end.character + 1,
                    container: container.to_vec(),
                },
            });
            let mut chain = container.to_vec();
            chain.push(it.name.clone());
            if let Some(children) = it.children.as_ref() {
                walk(children, lang, normalize, &chain, out);
            }
        }
    }
    let mut all: Vec<ExactHit> = Vec::new();
    match resp {
        Some(DocumentSymbolResponse::Nested(items)) => walk(items, lang, normalize, &[], &mut all),
        Some(DocumentSymbolResponse::Flat(items)) => {
            for it in items {
                let name = if normalize {
                    symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
                } else {
                    it.name.clone()
                };
                all.push(ExactHit {
                    range: it.location.range,
                    cand: crate::SymbolCandidate {
                        name,
                        kind: crate::kind_from_lsp(&it.kind).label(),
                        start_line: it.location.range.start.line + 1,
                        start_col: it.location.range.start.character + 1,
                        end_line: it.location.range.end.line + 1,
                        end_col: it.location.range.end.character + 1,
                        container: Vec::new(),
                    },
                });
            }
        }
        None => {}
    }

    let matches: Vec<&ExactHit> = all.iter().filter(|h| h.cand.name == symbol).collect();
    let Some(first) = matches.first() else {
        return ExactResolution::NotFound;
    };
    if matches.len() == 1 && pos_hint.is_none() {
        return ExactResolution::Unique {
            range: first.range,
            warning: None,
        };
    }

    let ambiguous = |hits: &[&ExactHit], detail: String| ExactResolution::Ambiguous {
        candidates: to_candidates(hits),
        detail,
    };

    // 位置消歧：坐标须落在候选 range 内（含端点）；命中多个取最小 span（最内层）。
    let contained: Vec<&ExactHit> = match pos_hint {
        None => matches.clone(),
        Some((l, c)) => matches
            .iter()
            .copied()
            .filter(|h| range_contains(&h.range, l, c))
            .collect(),
    };
    if contained.is_empty() {
        let (l, c) = pos_hint.unwrap();
        return ambiguous(
            &matches,
            format!(
                "symbol `{symbol}` has {} candidate(s) but position {}:{} (0-based) is not \
                 inside any of them; candidates: {}; pass --line/--col (1-based, inside the \
                 target symbol) to disambiguate",
                matches.len(),
                l,
                c,
                summarize(&matches)
            ),
        );
    }
    if contained.len() == 1 {
        let hit = contained[0];
        let warning = (matches.len() > 1).then(|| {
            let under = if hit.cand.container.is_empty() {
                String::new()
            } else {
                format!(" ({})", hit.cand.container.join(" › "))
            };
            format!(
                "symbol `{symbol}` matched {} candidates; --line/--col selected {}:{}{} — \
                 verify this is the intended one",
                matches.len(),
                hit.cand.start_line,
                hit.cand.start_col,
                under
            )
        });
        return ExactResolution::Unique {
            range: hit.range,
            warning,
        };
    }
    // contained.len() >= 2：无坐标的裸名多候选一律拒绝（绝不静默收敛——innermost
    // 收敛只在调用方给了消歧坐标时才允许）。
    let Some((l, c)) = pos_hint else {
        return ambiguous(
            &matches,
            format!(
                "symbol `{symbol}` matches {} candidates; pass --line/--col (1-based, \
                 inside the target symbol) to disambiguate; candidates: {}",
                matches.len(),
                summarize(&matches)
            ),
        );
    };
    // 坐标命中的候选 ≥2 = 嵌套同名（外层容器与内层成员同名的稀有形态）：
    // 取最小 span = 最内层；仍并列 → 拒绝。
    let min_span = contained
        .iter()
        .map(|h| span_of(&h.range))
        .min()
        .expect("contained is non-empty");
    let innermost: Vec<&ExactHit> = contained
        .iter()
        .copied()
        .filter(|h| span_of(&h.range) == min_span)
        .collect();
    if innermost.len() == 1 {
        let hit = innermost[0];
        return ExactResolution::Unique {
            range: hit.range,
            warning: Some(format!(
                "symbol `{symbol}` matched {} candidates at {l}:{c} (0-based); the innermost \
                 (smallest) was selected at {}:{} ({}) — verify this is the intended one",
                contained.len(),
                hit.cand.start_line,
                hit.cand.start_col,
                hit.cand.container.join(" › ")
            )),
        };
    }
    ambiguous(
        &matches,
        format!(
            "position {l}:{c} (0-based) spans {} equally-sized `{symbol}` candidates; \
             candidates: {}",
            innermost.len(),
            summarize(&matches)
        ),
    )
}

#[cfg(test)]
mod y566_dedupe_tests {
    use super::*;

    fn cand(name: &str, line: u32, col: u32) -> crate::SymbolCandidate {
        crate::SymbolCandidate {
            name: name.into(),
            kind: "Function".into(),
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: col + 4,
            container: vec![],
        }
    }

    fn hit(c: crate::SymbolCandidate) -> ExactHit {
        ExactHit {
            range: Range {
                start: lsp_types::Position::new(c.start_line, c.start_col),
                end: lsp_types::Position::new(c.end_line, c.end_col),
            },
            cand: c,
        }
    }

    /// bd y566②：同坐标同名候选双列去重（盲测 total 4 候选 30;30;44;44
    /// 形态），不同列的同行真实符号保留。
    #[test]
    fn to_candidates_dedupes_same_coordinate_entries() {
        let hits = vec![
            hit(cand("total", 29, 4)),
            hit(cand("total", 29, 4)),
            hit(cand("total", 43, 4)),
            hit(cand("total", 43, 4)),
            hit(cand("total", 43, 10)),
        ];
        let out = to_candidates(&hits.iter().collect::<Vec<_>>());
        let coords: Vec<(u32, u32)> = out.iter().map(|c| (c.start_line, c.start_col)).collect();
        assert_eq!(
            coords,
            vec![(29, 4), (43, 4), (43, 10)],
            "同坐标去一: {coords:?}"
        );
    }
}

#[cfg(test)]
#[allow(deprecated)] // lsp_types DocumentSymbol/SymbolInformation 仍有 deprecated 字段（构造需全字段）
mod tests {
    use super::*;

    fn range(l: u32) -> Range {
        Range {
            start: lsp_types::Position {
                line: l,
                character: 0,
            },
            end: lsp_types::Position {
                line: l,
                character: 1,
            },
        }
    }

    fn entry(name: &str, l: u32) -> Entry {
        Entry {
            name: name.to_string(),
            range: range(l),
        }
    }

    // ---- 候选生成：Go 双形态 ----

    #[test]
    fn go_pointer_receiver_strips_to_dotted() {
        let c = fallback_candidates("go", "(*Triangle).Area");
        assert_eq!(
            c,
            vec![("Triangle.Area".to_string(), "go receiver prefix stripped")]
        );
    }

    #[test]
    fn go_value_receiver_strips_to_dotted() {
        let c = fallback_candidates("go", "(Triangle).Area");
        assert_eq!(c[0].0, "Triangle.Area");
    }

    #[test]
    fn go_plain_name_has_no_candidates() {
        assert!(fallback_candidates("go", "Triangle.Area").is_empty());
    }

    // ---- 候选生成：PowerShell / Bash ----

    #[test]
    fn powershell_signature_strips_to_bare_name() {
        let c = fallback_candidates("powershell", "function Format-LogLine ()");
        assert!(c.iter().any(|(n, _)| n == "Format-LogLine"));
    }

    #[test]
    fn powershell_bare_call_suffix_strips() {
        let c = fallback_candidates("powershell", "Format-LogLine ()");
        assert!(c.iter().any(|(n, _)| n == "Format-LogLine"));
    }

    #[test]
    fn bash_call_suffix_strips() {
        let c = fallback_candidates("bash", "greet_user()");
        assert_eq!(
            c,
            vec![("greet_user".to_string(), "call-suffix () stripped")]
        );
    }

    #[test]
    fn bash_function_prefix_strips() {
        let c = fallback_candidates("bash", "function greet_user");
        assert!(c.iter().any(|(n, _)| n == "greet_user"));
    }

    // ---- 防误伤 ----

    #[test]
    fn tail_strip_skips_when_head_contains_paren() {
        // `operator()` 剥尾得 `operator` 合理；但 `foo(x)()` 剥尾含 `(` → 放弃。
        assert!(fallback_candidates("bash", "foo(x)()").is_empty());
    }

    #[test]
    fn other_langs_get_no_per_lang_candidates() {
        // rust：无尾部括号形态、无前缀形态 → 无候选（恒等，现状不变）。
        assert!(fallback_candidates("rust", "parse_config").is_empty());
    }

    // ---- resolve：精确层零变化 ----

    #[test]
    fn exact_hit_wins_and_closes_fallback() {
        let es = vec![
            entry("(*Triangle).Area", 1),
            entry("Triangle.Area", 5), // 若走到回退层会歧义；精确层必须直接命中
        ];
        match resolve(&es, "Triangle.Area", "go") {
            Resolved::Exact { range, .. } => assert_eq!(range.start.line, 5),
            other => panic!("expected exact, got {other:?}"),
        }
    }

    #[test]
    fn fallback_unique_hit_resolves_with_note() {
        let es = vec![entry("(*Triangle).Area", 3)];
        match resolve(&es, "Triangle.Area", "go") {
            Resolved::Fallback { range, note, .. } => {
                assert_eq!(range.start.line, 3);
                assert!(note.contains("(*Triangle).Area"), "{note}");
                assert!(note.contains("Triangle.Area"), "{note}");
            }
            other => panic!("expected fallback, got {other:?}"),
        }
    }

    #[test]
    fn fallback_multi_hit_is_ambiguous_with_candidates() {
        // 同文件两个方法都剥出 `Area` —— 用户裸名 `Area` 必须歧义拒猜。
        let es = vec![entry("(*A).Area", 1), entry("(*B).Area", 9)];
        // 注意：`(*A).Area` 的候选是 `A.Area`，裸 `Area` 不在其列 —— 构造真歧义
        // 需要两个符号剥出同名候选：两个 `Area ()`。
        let ps = vec![entry("function Area ()", 1), entry("Area ()", 9)];
        match resolve(&ps, "Area", "powershell") {
            Resolved::Ambiguous { candidates } => {
                assert_eq!(candidates.len(), 2);
                assert!(candidates[0].contains("function Area ()"));
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
        // Go 裸方法名不回退（保守：不生成纯方法名候选）。
        assert!(matches!(resolve(&es, "Area", "go"), Resolved::NotFound));
    }

    #[test]
    fn not_found_when_no_layer_hits() {
        let es = vec![entry("greet()", 2)];
        assert!(matches!(
            resolve(&es, " farewell", "bash"),
            Resolved::NotFound
        ));
    }

    #[test]
    fn direction_b_input_call_suffix_matches_bare_ls_name() {
        // 本机 bash-language-server 形态：树内裸名 `greet_user`，用户按调用形态
        // 输入 `greet_user()` → 输入侧剥 `()` 后唯一命中。
        let es = vec![entry("greet_user", 4), entry("add_numbers", 10)];
        match resolve(&es, "greet_user()", "bash") {
            Resolved::Fallback { range, note, .. } => {
                assert_eq!(range.start.line, 4);
                assert!(note.contains("greet_user"), "{note}");
            }
            other => panic!("expected fallback, got {other:?}"),
        }
    }

    #[test]
    fn direction_b_input_function_prefix_matches_bare_ls_name() {
        let es = vec![entry("Format-LogLine", 1)];
        match resolve(&es, "function Format-LogLine ()", "powershell") {
            Resolved::Fallback { range, .. } => assert_eq!(range.start.line, 1),
            other => panic!("expected fallback, got {other:?}"),
        }
    }

    #[test]
    fn exact_first_occurrence_order_preserved() {
        // 树序首个精确命中（与 find_symbol_range walk 序一致）。
        let es = vec![entry("dup", 7), entry("dup", 2)];
        match resolve(&es, "dup", "rust") {
            Resolved::Exact { range, .. } => assert_eq!(range.start.line, 7),
            other => panic!("expected exact, got {other:?}"),
        }
    }

    // ---- GitHub Be90nia/serena-cli#1：resolve_exact_multi 多候选守卫 ----

    use lsp_types::SymbolKind;

    fn ds(
        name: &str,
        kind: SymbolKind,
        r: Range,
        children: Option<Vec<DocumentSymbol>>,
    ) -> DocumentSymbol {
        DocumentSymbol {
            name: name.into(),
            detail: None,
            kind,
            tags: None,
            range: r,
            selection_range: r,
            children,
            deprecated: None,
        }
    }

    fn rng(sl: u32, sc: u32, el: u32, ec: u32) -> Range {
        Range {
            start: lsp_types::Position::new(sl, sc),
            end: lsp_types::Position::new(el, ec),
        }
    }

    /// issue 复现形态：impl PoolBase::new + impl ThreadPool::new 双同名。
    fn two_new_fixture() -> DocumentSymbolResponse {
        DocumentSymbolResponse::Nested(vec![
            ds("PoolBase", SymbolKind::STRUCT, rng(0, 0, 1, 41), None),
            ds(
                "impl PoolBase",
                SymbolKind::MODULE,
                rng(2, 0, 8, 5),
                Some(vec![
                    ds("new", SymbolKind::METHOD, rng(4, 4, 5, 44), None),
                    ds("resize", SymbolKind::METHOD, rng(6, 4, 6, 40), None),
                ]),
            ),
            ds("ThreadPool", SymbolKind::STRUCT, rng(10, 0, 10, 35), None),
            ds(
                "impl ThreadPool",
                SymbolKind::MODULE,
                rng(11, 0, 16, 5),
                Some(vec![
                    ds("new", SymbolKind::METHOD, rng(13, 4, 13, 42), None),
                    ds("shutdown", SymbolKind::METHOD, rng(15, 4, 15, 42), None),
                ]),
            ),
        ])
    }

    #[test]
    fn multi_candidates_rejected_with_structured_list() {
        let resp = two_new_fixture();
        match resolve_exact_multi(Some(&resp), "new", "rust", false, None) {
            ExactResolution::Ambiguous { candidates, detail } => {
                assert_eq!(candidates.len(), 2);
                // 候选形态：名/kind/起止 1-based 行:列/容器链（documentSymbol 层级）。
                assert_eq!(candidates[0].name, "new");
                assert_eq!(candidates[0].start_line, 5);
                assert_eq!(candidates[0].start_col, 5);
                assert_eq!(candidates[0].container, vec!["impl PoolBase"]);
                assert_eq!(candidates[1].container, vec!["impl ThreadPool"]);
                assert!(detail.contains("--line/--col"), "{detail}");
                assert!(detail.contains("impl PoolBase"), "{detail}");
                assert!(detail.contains("impl ThreadPool"), "{detail}");
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn position_hint_selects_unique_candidate_with_warning() {
        let resp = two_new_fixture();
        // ThreadPool::new 在 fixture 0-based L13（= 1-based 14 行）—— hint 打名字
        // token 处 (13, 8)（0-based，与 wire args line/col 同基线）。
        match resolve_exact_multi(Some(&resp), "new", "rust", false, Some((13, 8))) {
            ExactResolution::Unique { range, warning } => {
                assert_eq!(range.start.line, 13);
                let w = warning.expect("同名候选 >1 经消歧必带 warning");
                assert!(w.contains("2 candidates"), "{w}");
                assert!(w.contains("impl ThreadPool"), "{w}");
            }
            other => panic!("expected unique, got {other:?}"),
        }
    }

    #[test]
    fn position_hint_outside_all_candidates_is_rejected() {
        let resp = two_new_fixture();
        // 坐标落在 resize 内，不在任何 `new` 候选内。
        match resolve_exact_multi(Some(&resp), "new", "rust", false, Some((6, 10))) {
            ExactResolution::Ambiguous { candidates, detail } => {
                assert_eq!(candidates.len(), 2);
                assert!(detail.contains("not inside any"), "{detail}");
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn unique_name_without_hint_has_no_warning() {
        let resp = two_new_fixture();
        match resolve_exact_multi(Some(&resp), "shutdown", "rust", false, None) {
            ExactResolution::Unique { warning, .. } => assert!(warning.is_none()),
            other => panic!("expected unique, got {other:?}"),
        }
    }

    #[test]
    fn single_candidate_outside_hint_position_is_rejected() {
        let resp = two_new_fixture();
        // 唯一候选 shutdown，但坐标指向别处 —— 消歧坐标必须真实命中。
        match resolve_exact_multi(Some(&resp), "shutdown", "rust", false, Some((13, 9))) {
            ExactResolution::Ambiguous { detail, .. } => {
                assert!(detail.contains("not inside any"), "{detail}");
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn not_found_still_signals_fallback_chain() {
        let resp = two_new_fixture();
        assert!(matches!(
            resolve_exact_multi(Some(&resp), "nonexistent", "rust", false, None),
            ExactResolution::NotFound
        ));
        assert!(matches!(
            resolve_exact_multi(None, "new", "rust", false, None),
            ExactResolution::NotFound
        ));
    }

    #[test]
    fn flat_response_candidates_have_empty_container() {
        let resp = DocumentSymbolResponse::Flat(vec![
            lsp_types::SymbolInformation {
                name: "dup".into(),
                kind: SymbolKind::FUNCTION,
                tags: None,
                deprecated: None,
                location: lsp_types::Location {
                    uri: "file:///f.rs".parse().unwrap(),
                    range: rng(2, 0, 3, 1),
                },
                container_name: None,
            },
            lsp_types::SymbolInformation {
                name: "dup".into(),
                kind: SymbolKind::FUNCTION,
                tags: None,
                deprecated: None,
                location: lsp_types::Location {
                    uri: "file:///f.rs".parse().unwrap(),
                    range: rng(8, 0, 9, 1),
                },
                container_name: None,
            },
        ]);
        match resolve_exact_multi(Some(&resp), "dup", "rust", false, None) {
            ExactResolution::Ambiguous { candidates, .. } => {
                assert_eq!(candidates.len(), 2);
                assert!(candidates[0].container.is_empty());
                assert_eq!(candidates[1].start_line, 9);
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }
}
