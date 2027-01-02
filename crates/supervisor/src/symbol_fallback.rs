//! bd serena-rust-vqdg：写类工具符号名回退链 + ADR-0015 统一符号寻址层。
//!
//! 盲测 P1-1：find-symbol 的输出名 / 用户直觉写法喂给写类工具（symbol-body /
//! replace-body / replace-text-in-symbol / edit-context）时 BAD_ARGS——
//! documentSymbol 的 LS 名与 workspace/symbol 输出名形态脱节（Go `Triangle.Area`
//! vs `(*Triangle).Area`、PowerShell `Format-LogLine` vs `function Format-LogLine ()`、
//! bash 裸名 vs `greet()`）。
//!
//! ADR-0015：`(entries, name, pos_hint) -> Resolution{Unique | Ambiguous | NotFound}`
//! 单一寻址层，写路径 = strict（多候选拒写），读路径 = disclose（多候选取首个 +
//! warning/candidates 披露），silent 档已删除。候选按身份
//! `(file, name, range.start, range.end)` 去重（跨 docsym 缓存表同源聚合）。
//!
//! 铁律：**精确名行为零变化**——仅 normalize 后精确匹配失败才启用回退；回退
//! 唯一命中才生效；多命中报歧义列候选；命中解释随响应 warning 透出（禁静默猜）。

use ls_adapters::symbol_quirks;
use lsp_core::types::SymbolHit;
use lsp_types::{DocumentSymbol, DocumentSymbolResponse, Range};

/// 单个候选符号（旧解析输入；仅 name+range）。
pub(crate) struct Entry {
    /// 匹配键名（lib.rs 侧 = normalize 后 LS 名；edit_tools 侧 = 裸 LS 名，
    /// 与其精确层现状一致）。
    pub name: String,
    pub range: Range,
}

/// ADR-0015 披露策略：写路径 = Strict（多候选拒写）；读路径 = Disclose（多候选
/// 取首个继续 + warning/candidates 披露）。silent 档已删除（无消费者，是读写
/// 纪律不对称的根源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisclosurePolicy {
    Strict,
    Disclose,
}

/// 统一寻址条目：候选身份需要 file 维度（跨 docsym 缓存表去重），展示需要
/// kind/container（SymbolCandidate wire 形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AddressEntry {
    pub file: String,
    pub name: String,
    pub range: Range,
    pub kind: String,
    pub container: Vec<String>,
}

impl AddressEntry {
    /// 从旧 [`Entry`] 构造（回退链 / 仅 name+range 的调用点）。
    pub(crate) fn from_entry(file: &str, e: &Entry) -> Self {
        Self {
            file: file.to_string(),
            name: e.name.clone(),
            range: e.range,
            kind: String::new(),
            container: Vec::new(),
        }
    }

    /// 从 docsym 缓存 / workspace symbol 命中构造（带 kind 与容器链）。
    pub(crate) fn from_symbol_hit(file: &str, h: &SymbolHit) -> Self {
        Self {
            file: file.to_string(),
            name: h.name.clone(),
            range: h.range,
            kind: h.kind.label(),
            container: h.container.clone().into_iter().collect(),
        }
    }

    /// wire 候选投影（1-based 坐标，与写路径共用 SymbolCandidate）。
    pub(crate) fn to_candidate(&self) -> crate::SymbolCandidate {
        crate::SymbolCandidate {
            name: self.name.clone(),
            kind: self.kind.clone(),
            start_line: self.range.start.line + 1,
            start_col: self.range.start.character + 1,
            end_line: self.range.end.line + 1,
            end_col: self.range.end.character + 1,
            container: self.container.clone(),
        }
    }
}

/// 候选身份键（ADR-0015）：(file, name, range.start, range.end)。
type IdentityKey<'a> = (&'a str, &'a str, u32, u32, u32, u32);

fn identity_key(e: &AddressEntry) -> IdentityKey<'_> {
    (
        &e.file,
        &e.name,
        e.range.start.line,
        e.range.start.character,
        e.range.end.line,
        e.range.end.character,
    )
}

/// disclose 档多候选披露载荷（唯一命中 = None → wire 零变化）。
#[derive(Debug, Clone)]
pub(crate) struct Disclosure {
    /// 去重后候选总数（= hits.len()）。
    pub total: usize,
    /// 去重后候选（保序，首项 = 已选中的首个）。
    pub hits: Vec<AddressEntry>,
}

impl Disclosure {
    pub(crate) fn candidates(&self) -> Vec<crate::SymbolCandidate> {
        self.hits.iter().map(AddressEntry::to_candidate).collect()
    }

    /// 人读候选摘要：`name(kind) file:line`（1-based；--symbol 歧义 note 同款）。
    pub(crate) fn summary_file_line(&self) -> String {
        let mut parts: Vec<String> = self
            .hits
            .iter()
            .take(crate::AMBIGUITY_CANDIDATES_SHOWN)
            .map(|e| {
                format!(
                    "{}({}) {}:{}",
                    e.name,
                    e.kind,
                    e.file,
                    e.range.start.line + 1
                )
            })
            .collect();
        let extra = self.total.saturating_sub(parts.len());
        if extra > 0 {
            parts.push(format!("+{extra} more"));
        }
        parts.join("; ")
    }
}

/// 统一寻址结果（ADR-0015）。
#[derive(Debug)]
pub(crate) enum Resolution {
    /// 唯一命中（含 disclose 档多候选择首）。`warning` = 回退命中说明 / strict
    /// 消歧说明；`disclosure` = disclose 多候选披露。唯一精确命中两者均 None
    /// → wire 零变化。
    Unique {
        hit: AddressEntry,
        warning: Option<String>,
        disclosure: Option<Disclosure>,
    },
    /// 多候选且策略不允许静默继续（strict 拒写 / 消歧失败）。
    Ambiguous {
        candidates: Vec<crate::SymbolCandidate>,
        detail: String,
    },
    NotFound,
}

fn dedupe_matches<'a>(matches: impl IntoIterator<Item = &'a AddressEntry>) -> Vec<AddressEntry> {
    let mut seen: std::collections::HashSet<IdentityKey<'a>> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for e in matches {
        if seen.insert(identity_key(e)) {
            out.push(e.clone());
        }
    }
    out
}

/// 人读候选摘要（strict 拒写 message 内联；上限
/// [`crate::AMBIGUITY_CANDIDATES_SHOWN`] 折叠）。
fn summarize(hits: &[AddressEntry]) -> String {
    let mut parts: Vec<String> = hits
        .iter()
        .take(crate::AMBIGUITY_CANDIDATES_SHOWN)
        .map(|e| {
            let under = if e.container.is_empty() {
                String::new()
            } else {
                format!(" under {}", e.container.join(" › "))
            };
            format!(
                "{}({}) {}:{}-{}:{}{}",
                e.name,
                e.kind,
                e.range.start.line + 1,
                e.range.start.character + 1,
                e.range.end.line + 1,
                e.range.end.character + 1,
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

fn span_of(r: &Range) -> (u32, u32) {
    (
        r.end.line.saturating_sub(r.start.line),
        r.end.character.saturating_sub(r.start.character),
    )
}

fn range_contains(r: &Range, line: u32, col: u32) -> bool {
    (r.start.line, r.start.character) <= (line, col) && (line, col) <= (r.end.line, r.end.character)
}

/// strict 档：多候选拒写（位置消歧可救），绝不取首个。
fn resolve_strict(
    matches: Vec<AddressEntry>,
    symbol: &str,
    pos_hint: Option<(u32, u32)>,
) -> Resolution {
    let ambiguous = |hits: &[AddressEntry], detail: String| Resolution::Ambiguous {
        candidates: hits.iter().map(AddressEntry::to_candidate).collect(),
        detail,
    };
    let contained: Vec<AddressEntry> = match pos_hint {
        None => matches.clone(),
        Some((l, c)) => matches
            .iter()
            .filter(|h| range_contains(&h.range, l, c))
            .cloned()
            .collect(),
    };
    if contained.is_empty() {
        let (l, c) = pos_hint.expect("contained empty only when pos_hint given");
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
        let hit = &contained[0];
        let warning = (matches.len() > 1).then(|| {
            let under = if hit.container.is_empty() {
                String::new()
            } else {
                format!(" ({})", hit.container.join(" › "))
            };
            format!(
                "symbol `{symbol}` matched {} candidates; --line/--col selected {}:{}{} — \
                 verify this is the intended one",
                matches.len(),
                hit.range.start.line + 1,
                hit.range.start.character + 1,
                under
            )
        });
        return Resolution::Unique {
            hit: hit.clone(),
            warning,
            disclosure: None,
        };
    }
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
    let min_span = contained
        .iter()
        .map(|h| span_of(&h.range))
        .min()
        .expect("contained is non-empty");
    let innermost: Vec<&AddressEntry> = contained
        .iter()
        .filter(|h| span_of(&h.range) == min_span)
        .collect();
    if innermost.len() == 1 {
        let hit = innermost[0];
        return Resolution::Unique {
            hit: hit.clone(),
            warning: Some(format!(
                "symbol `{symbol}` matched {} candidates at {l}:{c} (0-based); the innermost \
                 (smallest) was selected at {}:{} ({}) — verify this is the intended one",
                contained.len(),
                hit.range.start.line + 1,
                hit.range.start.character + 1,
                hit.container.join(" › ")
            )),
            disclosure: None,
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

fn resolve_matches(
    matches: Vec<AddressEntry>,
    name: &str,
    policy: DisclosurePolicy,
    pos_hint: Option<(u32, u32)>,
) -> Resolution {
    let Some(first) = matches.first().cloned() else {
        return Resolution::NotFound;
    };
    if matches.len() == 1 && pos_hint.is_none() {
        return Resolution::Unique {
            hit: first,
            warning: None,
            disclosure: None,
        };
    }
    match policy {
        DisclosurePolicy::Disclose => {
            let total = matches.len();
            let disclosure = if total > 1 {
                Some(Disclosure {
                    total,
                    hits: matches,
                })
            } else {
                None
            };
            Resolution::Unique {
                hit: first,
                warning: None,
                disclosure,
            }
        }
        DisclosurePolicy::Strict => resolve_strict(matches, name, pos_hint),
    }
}

/// 精确层统一寻址（ADR-0015 单一寻址层）：同名候选按身份去重 → strict/disclose。
/// 调用方负责按目标确定性预排序 entries（单文件树序 / 多文件 (file,line,col)）。
pub(crate) fn resolve_exact_entries(
    entries: &[AddressEntry],
    name: &str,
    policy: DisclosurePolicy,
    pos_hint: Option<(u32, u32)>,
) -> Resolution {
    let matches = dedupe_matches(entries.iter().filter(|e| e.name == name));
    resolve_matches(matches, name, policy, pos_hint)
}

/// 前缀层统一寻址（--symbol 读路径专属；精确层零命中后启用）。
pub(crate) fn resolve_prefix_entries(
    entries: &[AddressEntry],
    prefix: &str,
    policy: DisclosurePolicy,
) -> Resolution {
    let matches = dedupe_matches(
        entries
            .iter()
            .filter(|e| e.name != prefix && e.name.starts_with(prefix)),
    );
    resolve_matches(matches, prefix, policy, None)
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

/// 语言回退链命中（带 why 说明，按身份去重）。
fn fallback_hits(
    entries: &[AddressEntry],
    symbol: &str,
    lang: &str,
) -> Vec<(AddressEntry, &'static str)> {
    let input_cands = fallback_candidates(lang, symbol);
    let mut out: Vec<(AddressEntry, &'static str)> = Vec::new();
    let mut seen: std::collections::HashSet<IdentityKey<'_>> = std::collections::HashSet::new();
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
        if let Some(why) = why_hit
            && seen.insert(identity_key(e))
        {
            out.push((e.clone(), why));
        }
    }
    out
}

fn fallback_note(symbol: &str, hit: &AddressEntry, why: &str) -> String {
    format!(
        "symbol `{symbol}` not matched exactly; resolved via fallback to `{}` ({why})",
        hit.name
    )
}

fn resolve_fallback(
    entries: &[AddressEntry],
    symbol: &str,
    lang: &str,
    policy: DisclosurePolicy,
) -> Resolution {
    let hits = fallback_hits(entries, symbol, lang);
    let Some((first, why)) = hits.first().cloned() else {
        return Resolution::NotFound;
    };
    let note = fallback_note(symbol, &first, why);
    match policy {
        DisclosurePolicy::Disclose => {
            let total = hits.len();
            let disclosure = (total > 1).then(|| Disclosure {
                total,
                hits: hits.iter().map(|(e, _)| e.clone()).collect(),
            });
            Resolution::Unique {
                hit: first,
                warning: Some(note),
                disclosure,
            }
        }
        DisclosurePolicy::Strict => {
            if hits.len() == 1 {
                Resolution::Unique {
                    hit: first,
                    warning: Some(note),
                    disclosure: None,
                }
            } else {
                Resolution::Ambiguous {
                    candidates: hits.iter().map(|(e, _)| e.to_candidate()).collect(),
                    detail: format!(
                        "symbol `{symbol}` is ambiguous via fallback ({} candidates): {}; \
                         refine the symbol name",
                        hits.len(),
                        hits.iter()
                            .map(|(e, why)| format!("{} ({why})", e.name))
                            .collect::<Vec<_>>()
                            .join("; ")
                    ),
                }
            }
        }
    }
}

/// 完整寻址（精确层 → 语言回退链）：symbol-body / edit-context 等按名读路径
/// 与写路径回退共用。
pub(crate) fn resolve_address(
    entries: &[AddressEntry],
    symbol: &str,
    lang: &str,
    policy: DisclosurePolicy,
    pos_hint: Option<(u32, u32)>,
) -> Resolution {
    match resolve_exact_entries(entries, symbol, policy, pos_hint) {
        Resolution::NotFound => resolve_fallback(entries, symbol, lang, policy),
        other => other,
    }
}

/// 灵活解析结果（兼容旧调用点；新调用点用 [`Resolution`]）。
#[derive(Debug)]
pub(crate) enum Resolved {
    /// 精确命中（现状路径，无回退说明）。
    Exact { range: Range },
    /// 回退命中——`note` 说明命中了哪种解释（调用方透出响应 warning）。
    Fallback { range: Range, note: String },
    /// 回退多命中——候选描述（LS 名 + 规则），调用方组装歧义错误。
    Ambiguous { candidates: Vec<String> },
    /// 精确与回退都未命中。
    NotFound,
}

/// 兼容入口（edit_tools 回退层 / 尚未迁移的 edit_context 调用点）：精确层沿用
/// 旧「首个等值命中即返回」语义（经统一层 disclose 档实现，身份去重后取首）；
/// 零命中 → 回退层（唯一命中生效，多命中 Ambiguous）。新调用点请用
/// [`resolve_address`] / [`resolve_exact_entries`] 显式传披露策略。
pub(crate) fn resolve(entries: &[Entry], symbol: &str, lang: &str) -> Resolved {
    let addr: Vec<AddressEntry> = entries
        .iter()
        .map(|e| AddressEntry::from_entry("", e))
        .collect();
    match resolve_exact_entries(&addr, symbol, DisclosurePolicy::Disclose, None) {
        Resolution::Unique { hit, .. } => Resolved::Exact { range: hit.range },
        Resolution::Ambiguous { .. } => unreachable!("disclose 档不产生 Ambiguous"),
        Resolution::NotFound => {
            match resolve_fallback(&addr, symbol, lang, DisclosurePolicy::Strict) {
                Resolution::Unique { hit, warning, .. } => Resolved::Fallback {
                    range: hit.range,
                    note: warning.unwrap_or_default(),
                },
                Resolution::Ambiguous { candidates, .. } => Resolved::Ambiguous {
                    candidates: candidates.into_iter().map(|c| c.name).collect(),
                },
                Resolution::NotFound => Resolved::NotFound,
            }
        }
    }
}

/// documentSymbol 树（Nested/Flat）→ 回退链候选列表（旧形态：仅 name+range）。
///
/// `normalize=true`（lib.rs documentSymbol 路径）：名字过 per-LS quirk 归一；
/// `normalize=false`（edit_tools 路径）：裸 LS 名，与其精确层同键——回退层与
/// 各自精确层同键生成候选。
pub(crate) fn collect_entries(
    resp: Option<&DocumentSymbolResponse>,
    lang: &str,
    normalize: bool,
) -> Vec<Entry> {
    address_entries_from_response(resp, lang, normalize, "")
        .into_iter()
        .map(|e| Entry {
            name: e.name,
            range: e.range,
        })
        .collect()
}

/// documentSymbol 树（Nested/Flat）→ 统一寻址条目（带 kind / 容器链 / file）。
pub(crate) fn address_entries_from_response(
    resp: Option<&DocumentSymbolResponse>,
    lang: &str,
    normalize: bool,
    file: &str,
) -> Vec<AddressEntry> {
    fn walk(
        items: &[DocumentSymbol],
        lang: &str,
        normalize: bool,
        file: &str,
        container: &[String],
        out: &mut Vec<AddressEntry>,
    ) {
        for it in items {
            let name = if normalize {
                symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
            } else {
                it.name.clone()
            };
            out.push(AddressEntry {
                file: file.to_string(),
                name,
                range: it.range,
                kind: crate::kind_from_lsp(&it.kind).label(),
                container: container.to_vec(),
            });
            if let Some(children) = it.children.as_ref() {
                let mut chain = container.to_vec();
                chain.push(it.name.clone());
                walk(children, lang, normalize, file, &chain, out);
            }
        }
    }
    let mut out = Vec::new();
    match resp {
        Some(DocumentSymbolResponse::Nested(items)) => {
            walk(items, lang, normalize, file, &[], &mut out)
        }
        Some(DocumentSymbolResponse::Flat(items)) => {
            for it in items {
                let name = if normalize {
                    symbol_quirks::normalize_symbol_name(lang, &it.name, it.kind)
                } else {
                    it.name.clone()
                };
                out.push(AddressEntry {
                    file: file.to_string(),
                    name,
                    range: it.location.range,
                    kind: crate::kind_from_lsp(&it.kind).label(),
                    container: Vec::new(),
                });
            }
        }
        None => {}
    }
    out
}

/// docsym 缓存 / workspace symbol 命中 → 统一寻址条目。
pub(crate) fn address_entries_from_hits(file: &str, hits: &[SymbolHit]) -> Vec<AddressEntry> {
    hits.iter()
        .map(|h| AddressEntry::from_symbol_hit(file, h))
        .collect()
}

/// symbol-body 类工具的返回载体：body 文本 + 回退/披露命中的附加信息
///（唯一精确命中时三个附加字段均 None——wire 零变化）。
pub struct SymbolBodyHit {
    pub body: String,
    /// 命中符号的 LSP 全范围（0-based；meta/锚点复用，免二次查缓存）。
    pub range: Range,
    pub ls_name: Option<String>,
    pub note: Option<String>,
    /// disclose 档多候选披露（与写路径共用 SymbolCandidate 结构）。
    pub candidates: Option<Vec<crate::SymbolCandidate>>,
}

// ---------------------------------------------------------------------------
// GitHub Be90nia/serena-cli#1：写类工具裸符号名多候选守卫（strict 档）。
// 替换前行为 = `find_symbol_range`/`find_first` 首个裸等值命中静默生效（同名
// 方法改错也编译通过）。现由统一寻址层收集全部同名候选：>1 拒绝（结构化候选
// 清单 + 消歧指引），`--line/--col` 坐标可精准命中唯一候选并附 warning。
// ---------------------------------------------------------------------------

/// 精确层多候选解析结果（写类工具守卫；strict 档专用）。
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

/// 写类工具精确层（strict 档）：经统一寻址层收集全部同名候选；>1 时拒绝
/// （位置消歧可救），绝不取首个。`normalize` 语义同 [`collect_entries`]。
/// `pos_hint` = LSP 0-based 消歧坐标（wire args line/col；CLI 已按 1-based 入参 -1）。
pub(crate) fn resolve_exact_multi(
    resp: Option<&DocumentSymbolResponse>,
    symbol: &str,
    lang: &str,
    normalize: bool,
    pos_hint: Option<(u32, u32)>,
) -> ExactResolution {
    let entries = address_entries_from_response(resp, lang, normalize, "");
    match resolve_exact_entries(&entries, symbol, DisclosurePolicy::Strict, pos_hint) {
        Resolution::Unique {
            hit,
            warning,
            disclosure: _,
        } => ExactResolution::Unique {
            range: hit.range,
            warning,
        },
        Resolution::Ambiguous { candidates, detail } => {
            ExactResolution::Ambiguous { candidates, detail }
        }
        Resolution::NotFound => ExactResolution::NotFound,
    }
}

#[cfg(test)]
mod y566_dedupe_tests {
    use super::*;

    fn entry(file: &str, name: &str, sl: u32, sc: u32, el: u32, ec: u32) -> AddressEntry {
        AddressEntry {
            file: file.into(),
            name: name.into(),
            range: Range {
                start: lsp_types::Position::new(sl, sc),
                end: lsp_types::Position::new(el, ec),
            },
            kind: "Function".into(),
            container: vec![],
        }
    }

    /// bd y566② + ADR-0015：候选身份去重 `(file, name, range.start, range.end)`
    /// ——跨缓存表同源重复只计一次，不同文件/不同坐标的真实符号保留；strict 与
    /// disclose 同输入同去重计数。
    #[test]
    fn identity_dedupe_across_cache_sources() {
        let entries = vec![
            entry("a.rs", "total", 28, 3, 28, 12),
            entry("a.rs", "total", 28, 3, 28, 12), // 另一缓存表（多 stamp/lang 键）同源
            entry("b.rs", "total", 28, 3, 28, 12), // 不同文件 = 不同身份
            entry("a.rs", "total", 42, 3, 42, 12),
            entry("a.rs", "total", 42, 9, 42, 18),
        ];
        let Resolution::Unique {
            disclosure: Some(d),
            ..
        } = resolve_exact_entries(&entries, "total", DisclosurePolicy::Disclose, None)
        else {
            panic!("expected disclose multi");
        };
        assert_eq!(d.total, 4, "跨表同身份重复只计一次");
        assert_eq!(d.candidates().len(), 4);
        match resolve_exact_entries(&entries, "total", DisclosurePolicy::Strict, None) {
            Resolution::Ambiguous { candidates, detail } => {
                assert_eq!(candidates.len(), 4, "strict 与 disclose 同源同计数");
                assert!(detail.contains("--line/--col"), "{detail}");
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    /// 三档行为同输入差异：strict 拒（Ambiguous）/ disclose 取首个+披露 /
    /// 唯一命中两档均静默（wire 零变化）。
    #[test]
    fn policy_strict_disclose_and_unique_differ_on_same_input() {
        let dup = vec![
            entry("a.rs", "total", 28, 3, 28, 12),
            entry("b.rs", "total", 1, 0, 1, 9),
        ];
        match resolve_exact_entries(&dup, "total", DisclosurePolicy::Strict, None) {
            Resolution::Ambiguous { candidates, .. } => assert_eq!(candidates.len(), 2),
            other => panic!("strict must reject multi: {other:?}"),
        }
        match resolve_exact_entries(&dup, "total", DisclosurePolicy::Disclose, None) {
            Resolution::Unique {
                hit,
                warning,
                disclosure,
            } => {
                assert_eq!(hit.file, "a.rs", "disclose 取调用方给定序首个");
                assert!(warning.is_none());
                let d = disclosure.expect("disclose 必带披露");
                assert_eq!(d.total, 2);
                assert_eq!(d.candidates().len(), 2);
            }
            other => panic!("disclose must continue with first: {other:?}"),
        }
        let unique = vec![entry("a.rs", "total", 28, 3, 28, 12)];
        for policy in [DisclosurePolicy::Strict, DisclosurePolicy::Disclose] {
            match resolve_exact_entries(&unique, "total", policy, None) {
                Resolution::Unique {
                    warning,
                    disclosure,
                    ..
                } => {
                    assert!(warning.is_none());
                    assert!(disclosure.is_none());
                }
                other => panic!("unique hit must stay silent: {other:?}"),
            }
        }
    }

    /// disclose 档回退链多命中同样取首个 + 披露（不拒读）。
    #[test]
    fn fallback_multi_disclose_picks_first_with_disclosure() {
        let entries = vec![
            AddressEntry::from_entry("", &super::tests::entry("function Area ()", 1)),
            AddressEntry::from_entry("", &super::tests::entry("Area ()", 9)),
        ];
        match resolve_address(
            &entries,
            "Area",
            "powershell",
            DisclosurePolicy::Disclose,
            None,
        ) {
            Resolution::Unique {
                hit,
                warning,
                disclosure,
            } => {
                assert_eq!(hit.range.start.line, 1);
                assert!(warning.expect("回退说明").contains("Area"));
                assert_eq!(disclosure.expect("多候选披露").total, 2);
            }
            other => panic!("expected disclose unique, got {other:?}"),
        }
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

    pub(super) fn entry(name: &str, l: u32) -> Entry {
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
        // 树序首个精确命中（与既有 walk 序一致）——legacy resolve 精确层语义。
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

    /// 写路径与读路径共用同一寻址层：同一 entries 输入下三处调用口径一致
    /// （strict 拒 / disclose 取首 + 披露 / 唯一静默）。
    #[test]
    fn address_entries_from_response_dedupes_and_discloses() {
        let resp = two_new_fixture();
        let entries = address_entries_from_response(Some(&resp), "rust", false, "lib.rs");
        match resolve_exact_entries(&entries, "new", DisclosurePolicy::Disclose, None) {
            Resolution::Unique {
                hit, disclosure, ..
            } => {
                assert_eq!(hit.file, "lib.rs");
                assert_eq!(hit.range.start.line, 4);
                let d = disclosure.expect("双 new 必披露");
                assert_eq!(d.total, 2);
                assert_eq!(
                    d.summary_file_line(),
                    "new(Method) lib.rs:5; new(Method) lib.rs:14"
                );
                assert!(d.hits[0].container == vec!["impl PoolBase"]);
            }
            other => panic!("expected disclose unique, got {other:?}"),
        }
    }
}
