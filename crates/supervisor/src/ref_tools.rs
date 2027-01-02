//! Task 24: 引用查询工具（find_referencing_symbols / find_referencing_code_snippets）。
//!
//! 设计要点（上游 solidlsp `find_referencing_*` 复刻 + 简化）：
//! - **入口统一**：`textDocument/references` 拿 `Location[]`；
//! - **find_referencing_symbols**：每个 ref 反查 `textDocument/documentSymbol` 找**外层
//!   容器**（类/方法/函数名），按 file + 容器聚类去重；
//! - **find_referencing_code_snippets**：每个 ref 取前后 N 行代码片段；
//! - **同 file 的多 ref 共享一次 documentSymbol / read_to_string**（N+1 → 1+1 调用）。
//!
//! ponylabel: 容器推断走 documentSymbol；clangd 对 100+ ref 文件 docSymbol 耗时 ~50ms。
//! ponytail: 升级到 LSP `callHierarchy`（需服务器能力声明，clangd 不支持）。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_core::docsync::path_to_uri_str;
use lsp_core::session::Session;

use crate::uri_to_path;
use crate::word_at_position;

use std::sync::Arc;

use lsp_types::{DocumentSymbol, DocumentSymbolResponse, Location, Position, Range};
use serde::Serialize;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RefError {
    #[error("bad args: {detail}")]
    BadArgs { detail: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("core: {0}")]
    Core(String),
}

pub type RefResult<T> = std::result::Result<T, RefError>;

/// wire JSON 输出统一 1-based（bd serena-rust-avz9）：内部字段保持 LSP 0-based
/// （与 refs 查询/去重/定义点过滤同坐标系），序列化时 +1 —— 与 `compact` 路径
/// （`compact_file_line_col`）、ct 信封、edit-context callers 同一家族口径。
fn ser_line_1based<S: serde::Serializer>(line: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u32(line + 1)
}

/// 同 [`ser_line_1based`]，列号版。
fn ser_col_1based<S: serde::Serializer>(col: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u32(col + 1)
}

/// `find_referencing_symbols` 的单条结果（按 file + 容器聚类）。
/// 内部 `line`/`col` 为 LSP 0-based；wire JSON 序列化为 1-based。
#[derive(Debug, Serialize)]
pub struct RefSymbolHit {
    pub file: String,
    #[serde(serialize_with = "ser_line_1based")]
    pub line: u32,
    #[serde(serialize_with = "ser_col_1based")]
    pub col: u32,
    /// ref 落在哪个外层符号里（类/方法/函数名）。顶层时空字符串。
    pub container_name: String,
}

/// `find_referencing_code_snippets` 的单条结果。
/// 内部 `line`/`col` 为 LSP 0-based；wire JSON 序列化为 1-based。
#[derive(Debug, Serialize)]
pub struct RefSnippetHit {
    pub file: String,
    #[serde(serialize_with = "ser_line_1based")]
    pub line: u32,
    #[serde(serialize_with = "ser_col_1based")]
    pub col: u32,
    /// ref 处单行（trim 末尾换行）。
    pub text: String,
    /// ref 前后 N 行的代码片段（多行用 `\n` 分隔）。
    pub snippet: String,
}

async fn fetch_references(
    session: &Arc<Session>,

    file: &Path,
    line: u32,
    col: u32,
) -> RefResult<(Vec<Location>, Option<String>)> {
    let _guard = session
        .ensure_open(file)
        .await
        .map_err(|e| RefError::Core(format!("ensure_open: {e}")))?;
    // 跨文件引用查询发请求前的 `$/progress` 索引等待（didOpen 之后、request 之前，
    // 位次同上游基类 ReferencesLocationRequest.execute）。
    // ↖ mirror: ls.py@43ae021 `_wait_for_cross_file_references_if_needed`
    //           ↖ mirror: @cf54869a 修订 —— 后续查询也 drain 在飞索引。默认空实现，
    // 仅跟踪 $/progress 的 adapter（typescript-language-server）真正等待；失败/超时
    // 不阻断查询（hook 内部 warn 后放行）。
    if let Some(adapter) = ls_registry::adapter_for(&session.language_id()) {
        adapter.wait_for_cross_file_index(session).await;
        // references 请求前的适配器钩子（audit 竞锁 #2 接线点）：nextflow 的延迟
        // 工作区扫描 flush 在此真实触发——trait 钩子此前全仓零调用点（「机制存在≠
        // 接线生效」第三例），扫描窗口内 references 静默空。默认实现为空，其余
        // 语言零行为。
        adapter.pre_references(session, file).await;
    }
    let (mut locs, raw) = references_once(session, file, Position::new(line, col)).await?;
    // aap4：静默空 + 原始响应非 null = LS 形态漂移疑点（响应有内容但没归一成
    // Location），留 200B 快照供 raw_lsp_response 诊断；正常路径零开销。
    let mut raw_snip = if locs.is_empty() {
        raw.as_ref().filter(|v| !v.is_null()).map(raw_lsp_snippet)
    } else {
        None
    };
    // bd 6ry7：RA documentSymbol 的 range.start 指向 pub/impl 修饰列，overview
    // 坐标直喂 → LS 对关键字 token 返 [] 零引用假象（盲测 G-6）。首查返空才
    // 救援：修饰关键字喂点 → 重锚含它的最深符号 selectionRange.start 重查一次
    //（命中路径零新增请求、零行为变化；守卫不过按原样返空，宁可返空不可错锚）。
    if locs.is_empty()
        && let Some(anchor) = rescue_anchor(session, file, line, col).await
    {
        tracing::debug!(
            line,
            col,
            anchor_line = anchor.line,
            anchor_col = anchor.character,
            "zero refs at declaration-keyword position; re-anchored to selectionRange.start (bd 6ry7)"
        );
        let (rescued, _) = references_once(session, file, anchor).await?;
        if !rescued.is_empty() {
            locs = rescued;
            raw_snip = None;
        }
    }
    Ok((locs, raw_snip))
}

/// 单次 textDocument/references 请求（includeDeclaration:true 固定，调用方按
/// 既有语义过滤）。返回 (归一 Location[], 原始响应)——原始响应供 aap4 静默空
/// 诊断快照。
async fn references_once(
    session: &Arc<Session>,
    file: &Path,
    pos: Position,
) -> RefResult<(Vec<Location>, Option<serde_json::Value>)> {
    let uri = path_to_uri_str(file);
    let params = json!({
        "textDocument": { "uri": uri },
        "position": { "line": pos.line, "character": pos.character },
        "context": { "includeDeclaration": true },
    });
    let raw: Option<serde_json::Value> = session
        .request(
            "textDocument/references",
            params,
            std::time::Duration::from_secs(30),
        )
        .await
        .map_err(|e| RefError::Core(format!("references: {e}")))?;
    let locs = crate::normalize_implementations(raw.as_ref());
    Ok((locs, raw))
}

/// aap4：原始 LSP 响应诊断快照——序列化后截前 200 字符（char 边界截断防劈 UTF-8）。
fn raw_lsp_snippet(v: &serde_json::Value) -> String {
    let s = v.to_string();
    s.chars().take(200).collect()
}

async fn fetch_document_symbols(
    session: &Arc<Session>,
    file: &Path,
) -> RefResult<Vec<DocumentSymbol>> {
    let _guard = session
        .ensure_open(file)
        .await
        .map_err(|e| RefError::Core(format!("ensure_open: {e}")))?;
    let uri = path_to_uri_str(file);
    let params = json!({ "textDocument": { "uri": uri } });
    let resp: Option<DocumentSymbolResponse> = session
        .request(
            "textDocument/documentSymbol",
            params,
            std::time::Duration::from_secs(30),
        )
        .await
        .map_err(|e| RefError::Core(format!("documentSymbol: {e}")))?;
    let mut out = Vec::new();
    match resp {
        Some(DocumentSymbolResponse::Nested(items)) => {
            flatten(&items, &mut out);
        }
        Some(DocumentSymbolResponse::Flat(items)) => {
            for it in items {
                out.push(DocumentSymbol {
                    name: it.name.clone(),
                    detail: None,
                    kind: it.kind,
                    tags: None,
                    #[allow(deprecated)]
                    deprecated: None,
                    range: it.location.range,
                    selection_range: it.location.range,
                    children: None,
                });
            }
        }
        None => {}
    }
    Ok(out)
}

fn flatten(items: &[DocumentSymbol], out: &mut Vec<DocumentSymbol>) {
    for it in items {
        out.push(DocumentSymbol {
            name: it.name.clone(),
            detail: it.detail.clone(),
            kind: it.kind,
            tags: it.tags.clone(),
            #[allow(deprecated)]
            deprecated: it.deprecated,
            range: it.range,

            selection_range: it.selection_range,
            children: None,
        });
        if let Some(children) = &it.children {
            flatten(children, out);
        }
    }
}

fn contains(r: Range, p: Position) -> bool {
    let after_start =
        p.line > r.start.line || (p.line == r.start.line && p.character >= r.start.character);
    let before_end =
        p.line < r.end.line || (p.line == r.end.line && p.character <= r.end.character);
    after_start && before_end
}

fn area(r: Range) -> u64 {
    let h = (r.end.line as i64 - r.start.line as i64).unsigned_abs();
    let w = if h == 0 {
        (r.end.character as i64 - r.start.character as i64).unsigned_abs()
    } else {
        r.end.character as u64
    };
    h.saturating_mul(w)
}

/// 含 pos 的最深符号（range 面积最小者）。
fn find_deepest_containing(symbols: &[DocumentSymbol], pos: Position) -> Option<&DocumentSymbol> {
    let mut best: Option<&DocumentSymbol> = None;
    for sym in symbols {
        if contains(sym.range, pos) {
            let replace = match best {
                None => true,
                Some(b) => area(sym.range) < area(b.range),
            };
            if replace {
                best = Some(sym);
            }
        }
    }
    best
}

fn find_container_name(symbols: &[DocumentSymbol], line: u32, col: u32) -> String {
    find_deepest_containing(symbols, Position::new(line, col))
        .map(|s| s.name.clone())
        .unwrap_or_default()
}

/// bd 6ry7：零引用救援守卫（纯函数，CI 单测）。全部成立才重锚——
/// ① 含喂点的最深符号存在；② 其 selectionRange.start ≠ 喂点（喂点已在标识符上
/// 时首查返空是诚实结果）；③ 喂点 token ∈ 声明/修饰关键字（RA documentSymbol
/// range.start 指修饰列的特征）。宁可返空不可错锚——把容器符号的引用冒充查询
/// 符号的引用比返空更糟。
fn should_rescue(
    symbols: &[DocumentSymbol],
    line_text: Option<&str>,
    pos: Position,
    enc: lsp_core::offsets::OffsetEncoding,
) -> Option<Position> {
    let anchor = find_rescue_symbol(symbols, pos)?.selection_range.start;
    if anchor == pos {
        return None;
    }
    let token = word_at_position(line_text?, pos.character, enc)?;
    DECLARATION_KEYWORDS
        .contains(&token.as_str())
        .then_some(anchor)
}

/// rescue 专用锚点选择：range.start 恰在喂点上的符号最优先（G-6 几何——overview
/// 喂的就是 documentSymbol range.start 修饰列，该符号正是喂点所属；impl 块这类
/// 容器虽 area 更小但 selection 落在类型名上，RA 对其同样可能返空），其余按
/// 最小面积（与 [`find_deepest_containing`] 同口径）。
fn find_rescue_symbol(symbols: &[DocumentSymbol], pos: Position) -> Option<&DocumentSymbol> {
    symbols
        .iter()
        .filter(|s| contains(s.range, pos))
        .min_by_key(|s| (std::cmp::Reverse(s.range.start == pos), area(s.range)))
}

/// 声明/修饰关键字集（语言无关上集，A3 报告 §5.2 拍板——命中即说明喂点落在
/// 声明头部而非标识符上；真标识符撞名的残余风险由守卫②兜底）。
const DECLARATION_KEYWORDS: &[&str] = &[
    "pub",
    "fn",
    "struct",
    "enum",
    "impl",
    "mod",
    "use",
    "trait",
    "type",
    "const",
    "static",
    "let",
    "async",
    "unsafe",
    "extern",
    "export",
    "function",
    "class",
    "def",
    "interface",
    "namespace",
    "public",
    "private",
    "protected",
    "var",
    "val",
];

/// bd 6ry7：救援重锚判定（fetch_references 专用）。documentSymbol 找含喂点的
/// 最深符号 + 喂点 token 是声明/修饰关键字 → Some(selectionRange.start)。
async fn rescue_anchor(
    session: &Arc<Session>,
    file: &Path,
    line: u32,
    col: u32,
) -> Option<Position> {
    // 失败原因留 debug 痕（禁纯静默）：救援失败按原样返空，行为不变。
    let symbols = match fetch_document_symbols(session, file).await {
        Ok(s) => s,
        Err(e) => {
            tracing::debug!(error = %e, "rescue: documentSymbol fetch failed");
            return None;
        }
    };
    let content = match tokio::fs::read_to_string(file).await {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(error = %e, "rescue: source read failed");
            return None;
        }
    };
    let line_text = content.lines().nth(line as usize);
    should_rescue(
        &symbols,
        line_text,
        Position::new(line, col),
        session.offset_encoding(),
    )
}

/// ts/js 系扩展名 → hybrid 伴生语义会话（见 `find_referencing_symbols` 头注释）。
/// 其余情况原会话返回 —— 无 hybrid 伴生 / 非 ts/js 文件时行为与改动前逐字节一致。
fn semantic_session_for_file(
    session: &std::sync::Arc<Session>,
    root: &Path,
    file: &str,
) -> std::sync::Arc<Session> {
    // per-file 重路由优先：angular `.html` references → ngserver 伴生（↖ mirror
    // 上游路由表——ngserver 聚合模板+TS 引用）；未路由走下方 ts/js 伴生判断。
    if let Some(adapter) = ls_registry::adapter_for(&session.language_id())
        && let Some(rerouted) =
            adapter.session_for_file(root, std::path::Path::new(file), "textDocument/references")
    {
        return rerouted;
    }
    let is_ts_like = std::path::Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| {
            matches!(
                e.as_str(),
                "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs"
            )
        });
    if is_ts_like
        && let Some(adapter) = ls_registry::adapter_for(&session.language_id())
        && let Some(companion) = adapter.semantic_session(root)
    {
        return companion;
    }
    std::sync::Arc::clone(session)
}

/// hybrid 双服务器语言 `.宿主` 出发的双查合并是否适用：宿主语言是 astro 且目标是
/// `.astro`，或宿主是 svelte 且目标是 `.svelte`（ts/js 系文件已由
/// `semantic_session_for_file` 纯伴生路由覆盖，不进双查）。
fn hybrid_companion_applicable(language_id: &str, file: &Path) -> bool {
    match language_id {
        "astro" => file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("astro")),
        "svelte" => file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svelte")),
        _ => false,
    }
}

/// 主+伴生两路 `Location` 按 (uri, line, col) 去重合并，主路优先。
/// ↖ mirror: astro_language_server.py@7a296833 `_deduplicate_reference_locations`。
fn merge_reference_locations(primary: Vec<Location>, companion: Vec<Location>) -> Vec<Location> {
    let mut seen = HashSet::with_capacity(primary.len() + companion.len());
    let mut out = Vec::with_capacity(primary.len() + companion.len());
    for loc in primary.into_iter().chain(companion) {
        let key = (
            loc.uri.as_str().to_string(),
            loc.range.start.line,
            loc.range.start.character,
        );
        if seen.insert(key) {
            out.push(loc);
        }
    }
    out
}

/// hybrid 双服务器语言 `.宿主` 出发的 references 主+伴生双查合并：astro `.astro`
/// 主+伴生去重合并（↖ mirror: astro_language_server.py@7a296833 `request_references`
/// `_is_astro_file` 分支）；svelte `.svelte` 同构——伴生 TS LS 挂
/// typescript-svelte-plugin，对 .svelte 消费者持有完整 TS program 图（↖ mirror:
/// svelte_language_server.py@7a296833 `SvelteTypeScriptServer` 类文档；上游另配的
/// `$/getComponentReferences` 增补为增量召回，未抄，见 svelte.rs 头部 Δ 记录）。
/// 伴生缺失/查询失败降级主查结果（上游 try/except 同款，不新增失败模式）；
/// 不适用场景原样返回 primary（其余语言逐字节不变）。
async fn fetch_references_with_hybrid_companion(
    session: &Arc<Session>,
    root: &Path,
    abs_file: &Path,
    line: u32,
    col: u32,
    primary: Vec<Location>,
) -> Vec<Location> {
    if !hybrid_companion_applicable(&session.language_id(), abs_file) {
        return primary;
    }
    let Some(companion) =
        ls_registry::adapter_for(&session.language_id()).and_then(|a| a.semantic_session(root))
    else {
        tracing::warn!(
            root = %root.display(),
            "hybrid companion semantic session unavailable; using primary only"
        );
        return primary;
    };
    match fetch_references(&companion, abs_file, line, col).await {
        Ok((companion_refs, _raw_snip)) => merge_reference_locations(primary, companion_refs),
        Err(e) => {
            tracing::warn!(
                file = %abs_file.display(),
                error = %e,
                "hybrid companion TS references failed; falling back to primary only"
            );
            primary
        }
    }
}

/// bd nl2w：`includeDeclaration:true` 拿回的引用集里含**定义点自身**（查询位置
/// 就是定义名 token）——callers 影响分析会把它误当真 caller。过滤 (查询文件,
/// 查询行) 上的出现位置；文件同判走小写比较（RA 推小写盘符 uri 的双重身份教训）
/// 且分隔符归一（uri_to_path 保留 uri 正斜杠、canonicalize 产反斜杠，不归一则
/// Windows 上 same_file 恒 false → 过滤器静默 no-op）。
fn drop_self_reference(refs: Vec<Location>, abs_file: &Path, line: u32) -> Vec<Location> {
    let norm = |p: &Path| p.to_string_lossy().to_lowercase().replace('\\', "/");
    let self_path = norm(abs_file);
    refs.into_iter()
        .filter(|loc| {
            let same_file = uri_to_path(loc.uri.as_str()).is_some_and(|p| norm(&p) == self_path);
            !(same_file && loc.range.start.line == line)
        })
        .collect()
}

pub async fn find_referencing_symbols(
    session: &Arc<Session>,
    root: &Path,
    file: &str,
    line: u32,
    col: u32,
) -> RefResult<(Vec<RefSymbolHit>, Option<String>)> {
    // hybrid 双服务器语言（astro）的 per-file 路由：ts/js 系文件的引用语义只在伴生
    // TS LS（↖ mirror: astro_language_server.py@7a296833 `request_references` 对
    // `_is_ts_file` 路由伴生；主 astro-ls 对 .ts 文件 references 恒空 —— 真机帧录制
    // 实证）。`.astro` 留主会话查一次，再由 `fetch_references_with_hybrid_companion`
    // 补伴生 TS 侧引用并去重合并（上游 `_is_astro_file` 分支主+伴生双查语义）。
    // 伴生查找用 canon_root：COMPANION 槽的 key 是 `Supervisor::key` 的 canonical
    // 形态，CLI 原始 root 形态不等时 `r == root` 失配 → 伴生永远查不到。
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let session = semantic_session_for_file(session, &canon_root, file);
    let abs_file = canon_root.join(file);
    let (refs, raw_snip) = fetch_references(&session, &abs_file, line, col).await?;
    let refs =
        fetch_references_with_hybrid_companion(&session, &canon_root, &abs_file, line, col, refs)
            .await;
    let refs = drop_self_reference(refs, &abs_file, line);

    let mut by_file: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
    for loc in refs {
        let abs = match uri_to_path(loc.uri.as_str()) {
            Some(p) => p,
            None => continue,
        };
        let rel = abs
            .strip_prefix(&canon_root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        let (line, col) = (loc.range.start.line, loc.range.start.character);
        by_file.entry(rel).or_default().push((line, col));
    }

    let mut out = Vec::new();
    let mut seen: HashSet<(String, String, u32, u32)> = HashSet::new();
    for (rel, positions) in by_file {
        let abs = canon_root.join(&rel);
        // bd 4lw：docSymbol 拉取失败不再静默 → container_name 全空（callers 归属
        // 信息丢失）。位置本身仍输出（引用集不受影响），warn 留痕排障。
        let symbols = match fetch_document_symbols(&session, &abs).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    file = %rel,
                    error = %e,
                    "documentSymbol failed during container attribution (bd 4lw); container_name will be empty"
                );
                Vec::new()
            }
        };
        for (line, col) in positions {
            let container = find_container_name(&symbols, line, col);
            let key = (rel.clone(), container.clone(), line, col);
            if seen.insert(key) {
                out.push(RefSymbolHit {
                    file: rel.clone(),
                    line,
                    col,
                    container_name: container,
                });
            }
        }
    }
    Ok((out, raw_snip))
}

/// 单个分组容器：相同 (container_name, file) 的 refs 聚合。
#[derive(Debug, Serialize)]
pub struct RefGroup {
    /// 外层符号名（类/方法/函数名）。顶层时为空字符串（与 RefSymbolHit 语义一致）。
    pub container: String,
    pub file: String,
    pub count: usize,
    /// 容器下前 3 条 ref 样本（保留完整 RefSymbolHit 字段）。
    pub samples: Vec<RefSymbolHit>,
}

/// `find-referencing-symbols --grouped` 的分组翻页报告。
#[derive(Debug, Serialize)]
pub struct GroupedRefReport {
    /// 原始 ref 总数（未分页）。
    pub total: usize,
    /// 全部 group 数（未分页）。
    pub group_count: usize,
    /// 1-based 当前页号。
    pub page: usize,
    pub page_size: usize,
    pub groups: Vec<RefGroup>,
}

/// 按 (container_name, file) 分桶聚合：每桶保留前 3 条样本，按 BTreeMap 排序保证
/// 跨页顺序稳定；page/page_size 1-based 翻页（page 越界返回空 groups）。
///
/// ponytail: 单次 in-memory 分桶；hits 万级以下足够。再大需要外部 sort。
pub fn group_refs(hits: Vec<RefSymbolHit>, page: usize, page_size: usize) -> GroupedRefReport {
    use std::collections::BTreeMap;
    let total = hits.len();
    let mut buckets: BTreeMap<(String, String), Vec<RefSymbolHit>> = BTreeMap::new();
    for h in hits {
        let key = (h.container_name.clone(), h.file.clone());
        buckets.entry(key).or_default().push(h);
    }
    let all_groups: Vec<RefGroup> = buckets
        .into_iter()
        .map(|((container, file), mut hits)| {
            let count = hits.len();
            hits.truncate(3);
            RefGroup {
                container,
                file,
                count,
                samples: hits,
            }
        })
        .collect();
    let group_count = all_groups.len();
    let start = page.saturating_sub(1).saturating_mul(page_size);
    let groups: Vec<RefGroup> = all_groups.into_iter().skip(start).take(page_size).collect();
    GroupedRefReport {
        total,
        group_count,
        page,
        page_size,
        groups,
    }
}

/// `find_referencing_code_snippets`：引用 + 前后 N 行片段。第二返回值 = `truncated`
/// （bd 8ft：命中数顶到 `max_results` 上限时置位，响应可标 `truncated:true`）；
/// 第三返回值 = aap4 原始 LSP 响应 200B 快照（仅静默空 + 响应非 null 时 Some）。
pub async fn find_referencing_code_snippets(
    session: &Arc<Session>,
    root: &Path,
    file: &str,
    line: u32,
    col: u32,
    context_lines: u32,
    max_results: usize,
) -> RefResult<(Vec<RefSnippetHit>, bool, Option<String>)> {
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let session = semantic_session_for_file(session, &canon_root, file);
    let abs_file = canon_root.join(file);
    let (refs, raw_snip) = fetch_references(&session, &abs_file, line, col).await?;
    let refs =
        fetch_references_with_hybrid_companion(&session, &canon_root, &abs_file, line, col, refs)
            .await;
    // bd serena-rust-gqyp rework 拍板：本工具语义 = 符号**全部**引用点+片段（含定义
    // 点——AI 改码前定义位置是有效上下文）。不做 nl2w 的查询行自引用过滤，否则
    // --symbol（查询点=定义）与位置形式（查询点=调用）各丢对侧端点，两形式条目集
    // 永不相等（PM 同刻对拍 1≠2 实测）；票面验收 = 条目集一致含定义。「callers 不含
    // 定义」语义由 find_referencing_symbols 保留 drop_self_reference 承担。

    let mut cache: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    let mut truncated = false;
    let mut seen: HashSet<(String, u32, u32)> = HashSet::new();
    for loc in refs {
        if out.len() >= max_results {
            truncated = true;
            break;
        }
        let abs = match uri_to_path(loc.uri.as_str()) {
            Some(p) => p,
            None => continue,
        };
        let rel = abs
            .strip_prefix(&canon_root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        let (line, col) = (loc.range.start.line, loc.range.start.character);
        let key = (rel.clone(), line, col);
        if !seen.insert(key) {
            continue;
        }
        let content = match cache.get(&rel) {
            Some(c) => c.clone(),
            None => match tokio::fs::read_to_string(&abs).await {
                Ok(c) => {
                    cache.insert(rel.clone(), c.clone());
                    c
                }
                Err(_) => continue,
            },
        };
        let line_idx = line as usize;
        let lines: Vec<&str> = content.lines().collect();
        if line_idx >= lines.len() {
            continue;
        }
        let text = lines[line_idx].trim_end().to_string();
        let n = context_lines as usize;
        let lo = line_idx.saturating_sub(n);
        let hi = (line_idx + n + 1).min(lines.len());
        let snippet = lines[lo..hi].join("\n");
        out.push(RefSnippetHit {
            file: rel,
            line,
            col,
            text,
            snippet,
        });
    }
    Ok((out, truncated, raw_snip))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn hit(file: &str, container: &str, line: u32, col: u32) -> RefSymbolHit {
        RefSymbolHit {
            file: file.into(),
            line,
            col,
            container_name: container.into(),
        }
    }

    fn dsym(name: &str, r: (u32, u32, u32, u32), sel: (u32, u32, u32, u32)) -> DocumentSymbol {
        DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: lsp_types::SymbolKind::FUNCTION,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: Range {
                start: Position::new(r.0, r.1),
                end: Position::new(r.2, r.3),
            },
            selection_range: Range {
                start: Position::new(sel.0, sel.1),
                end: Position::new(sel.2, sel.3),
            },
            children: None,
        }
    }

    /// bd 6ry7：救援守卫纯函数锁（A3 报告 §1 探针几何 + §5.3 断言集 T1-T7）。
    /// RA = rustup 1.89 实测：documentSymbol range.start 指 pub/impl 修饰列，
    /// selectionRange 指标识符；关键字喂点首查返空 → 重锚 selection 重查。
    #[test]
    fn should_rescue_at_declaration_keyword_feeds() {
        let symbols = vec![
            dsym("greet", (0, 0, 10, 1), (0, 8, 0, 13)),
            dsym("Widget", (1, 4, 3, 5), (1, 15, 1, 21)),
            dsym("impl Widget", (5, 4, 9, 5), (5, 9, 5, 14)),
            dsym("new", (6, 8, 8, 9), (6, 15, 6, 18)),
            dsym("spawn", (14, 0, 16, 1), (14, 7, 14, 12)),
            dsym("main", (18, 0, 21, 1), (18, 3, 18, 7)),
        ];
        let enc = lsp_core::offsets::OffsetEncoding::Utf8;
        // T1/T2/T3：修饰关键字喂点 → 重锚到含它符号的 selection。
        let a = should_rescue(
            &symbols,
            Some("pub fn spawn(id: u32) -> Widget {"),
            Position::new(14, 0),
            enc,
        );
        assert_eq!(a, Some(Position::new(14, 7)), "T1 pub fn spawn: {a:?}");
        let a = should_rescue(
            &symbols,
            Some("    pub struct Widget {"),
            Position::new(1, 4),
            enc,
        );
        assert_eq!(a, Some(Position::new(1, 15)), "T2 pub struct: {a:?}");
        // T4：let 喂点重锚到 main（main 零引用 = 诚实返空路径，不冒容器引用）。
        let a = should_rescue(
            &symbols,
            Some("    let _w = spawn(1);"),
            Position::new(19, 4),
            enc,
        );
        assert_eq!(a, Some(Position::new(18, 3)), "T4 let: {a:?}");
        // T5：喂点已是 selection（标识符上）→ 不救援。
        assert!(
            should_rescue(
                &symbols,
                Some("pub fn spawn(id: u32) -> Widget {"),
                Position::new(14, 7),
                enc
            )
            .is_none(),
            "T5 标识符喂点不救援"
        );
        // 非关键字 token（真标识符/局部变量）→ 不救援。
        assert!(
            should_rescue(
                &symbols,
                Some("    let _w = spawn(1);"),
                Position::new(19, 8),
                enc
            )
            .is_none(),
            "非关键字不救援"
        );
        // T7：无含喂点的符号（符号外）→ 不救援。
        assert!(
            should_rescue(&symbols, Some("}"), Position::new(22, 0), enc).is_none(),
            "T7 符号外不救援"
        );
    }

    /// bd 6ry7：锚点选择——G-6 几何下喂点恰为符号自身 range.start，该符号必须
    /// 胜出（impl 容器 area 更小但 selection 落类型名，RA 对其同样返空）。
    #[test]
    fn find_rescue_symbol_prefers_exact_range_start() {
        let symbols = vec![
            dsym("Cart", (0, 0, 2, 1), (0, 11, 0, 15)),
            dsym("impl Cart", (4, 0, 9, 1), (4, 5, 4, 9)),
            dsym("total", (5, 4, 7, 5), (5, 11, 5, 16)),
        ];
        let s = find_rescue_symbol(&symbols, Position::new(5, 4)).unwrap();
        assert_eq!(s.name, "total", "exact range.start 优先");
        let s = find_rescue_symbol(&symbols, Position::new(5, 0)).unwrap();
        assert_eq!(s.name, "impl Cart", "非精确喂点回落最小面积");
    }
    #[test]
    fn group_refs_aggregates_by_container_and_file() {
        let hits = vec![
            hit("a.rs", "Foo", 1, 0),
            hit("a.rs", "Foo", 2, 0),
            hit("b.rs", "Foo", 3, 0),
            hit("a.rs", "Bar", 4, 0),
            hit("c.rs", "", 5, 0),
        ];
        let r = group_refs(hits, 1, 20);
        assert_eq!(r.total, 5);
        // 4 buckets: (Foo,a), (Foo,b), (Bar,a), (None-as-empty,c)
        assert_eq!(r.group_count, 4);
        // BTreeMap key (String,String) 排序：空串 "" 排在所有非空前 → 第一组
        assert!(r.groups[0].container.is_empty());
        assert_eq!(r.groups[0].file, "c.rs");
        assert_eq!(r.groups[0].count, 1);
        // (Foo, a) 桶：2 条
        let foo_a = r
            .groups
            .iter()
            .find(|g| g.container == "Foo" && g.file == "a.rs")
            .expect("Foo/a bucket");
        assert_eq!(foo_a.count, 2);
    }

    #[test]
    fn group_refs_pagination_works() {
        // 50 个不同 (container,file) → 50 groups；page_size=20 → 20/20/10。
        let mk = || -> Vec<RefSymbolHit> {
            (0..50)
                .map(|i| hit(&format!("f{i}.rs"), &format!("C{i}"), i, 0))
                .collect()
        };
        let p1 = group_refs(mk(), 1, 20);
        let p2 = group_refs(mk(), 2, 20);
        let p3 = group_refs(mk(), 3, 20);
        assert_eq!(p1.group_count, 50);
        assert_eq!(p1.groups.len(), 20);
        assert_eq!(p2.groups.len(), 20);
        assert_eq!(p3.groups.len(), 10);
        // 翻页互不重叠 + 顺序稳定（BTreeMap key 已保序）
        assert_ne!(p1.groups[0].file, p2.groups[0].file);
        assert_ne!(p2.groups[0].file, p3.groups[0].file);
    }

    #[test]
    fn samples_capped_at_three_per_group() {
        let hits: Vec<RefSymbolHit> = (0..10).map(|i| hit("x.rs", "C", i, 0)).collect();
        let r = group_refs(hits, 1, 20);
        assert_eq!(r.group_count, 1);
        assert_eq!(r.groups[0].count, 10);
        assert_eq!(r.groups[0].samples.len(), 3);
        // sample 保留前 3 条
        assert_eq!(r.groups[0].samples[0].line, 0);
        assert_eq!(r.groups[0].samples[1].line, 1);
        assert_eq!(r.groups[0].samples[2].line, 2);
    }

    fn loc(uri: &str, line: u32, col: u32) -> Location {
        Location {
            uri: lsp_types::Uri::from_str(uri).expect("valid uri"),
            range: Range {
                start: Position::new(line, col),
                end: Position::new(line, col),
            },
        }
    }

    #[test]
    fn drop_self_reference_drops_same_file_only_on_query_line() {
        let refs = vec![
            loc("file:///D:/proj/a.rs", 3, 4), // 定义点自身 → 删
            loc("file:///D:/proj/a.rs", 7, 0), // 同文件别处 → 留
            loc("file:///D:/proj/b.rs", 3, 4), // 异文件同行 → 留
        ];
        // query 须与 uri_to_path 派生结果一致：Windows file:///D:/x → D:/x；
        // Unix → /D:/x。裸 "D:/proj/a.rs" 在 Unix 是相对路径恒失配 → 过滤器
        // 静默 no-op（v0.3.0 CI gnu 剥出）。
        let query = if cfg!(windows) {
            "D:/proj/a.rs"
        } else {
            "/D:/proj/a.rs"
        };
        let out = drop_self_reference(refs, Path::new(query), 3);
        let keys: Vec<(String, u32)> = out
            .iter()
            .map(|l| (l.uri.as_str().to_string(), l.range.start.line))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("file:///D:/proj/a.rs".into(), 7),
                ("file:///D:/proj/b.rs".into(), 3)
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn drop_self_reference_matches_backslash_abs_path_against_uri() {
        // A3b #1：canonicalize 产反斜杠 abs_file，uri_to_path 保留 uri 正斜杠——
        // 分隔符不归一则 same_file 恒 false，定义点过滤器在 Windows 静默 no-op。
        let refs = vec![
            loc("file:///D:/proj/a.rs", 3, 4),
            loc("file:///D:/proj/a.rs", 7, 0),
        ];
        let out = drop_self_reference(refs, Path::new(r"D:\proj\a.rs"), 3);
        assert_eq!(out.len(), 1, "反斜杠 abs_file 必须命中正斜杠 uri 的定义点");
        assert_eq!(out[0].range.start.line, 7);
    }

    #[test]
    fn merge_reference_locations_dedupes_overlapping() {
        let primary = vec![loc("file:///w/a.astro", 3, 4), loc("file:///w/b.ts", 5, 6)];
        let companion = vec![
            loc("file:///w/b.ts", 5, 6), // 与 primary 重叠 → 舍弃伴生份
            loc("file:///w/c.ts", 7, 8),
        ];
        let merged = merge_reference_locations(primary, companion);
        let keys: Vec<(String, u32, u32)> = merged
            .iter()
            .map(|l| {
                (
                    l.uri.as_str().to_string(),
                    l.range.start.line,
                    l.range.start.character,
                )
            })
            .collect();
        assert_eq!(
            keys,
            vec![
                ("file:///w/a.astro".into(), 3, 4),
                ("file:///w/b.ts".into(), 5, 6),
                ("file:///w/c.ts".into(), 7, 8),
            ]
        );
    }

    #[test]
    fn merge_reference_locations_companion_missing_degrades_to_primary() {
        let primary = vec![loc("file:///w/a.astro", 3, 4)];
        // 伴生缺失（空）→ 主查结果原样保留，不新增也不丢条目
        let merged = merge_reference_locations(primary, vec![]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].uri.as_str(), "file:///w/a.astro");
        assert_eq!(merged[0].range.start.line, 3);
    }

    #[test]
    fn hybrid_companion_applicable_gates_host_language_and_extension() {
        assert!(hybrid_companion_applicable(
            "astro",
            Path::new("src/pages/index.astro")
        ));
        // 扩展名大小写不敏感（Windows 常见）
        assert!(hybrid_companion_applicable(
            "astro",
            Path::new("src/pages/index.ASTRO")
        ));
        // ts/js 系文件走纯伴生路由，不进双查
        assert!(!hybrid_companion_applicable(
            "astro",
            Path::new("src/utils/fmt.ts")
        ));
        // 非 astro 宿主语言不动
        assert!(!hybrid_companion_applicable(
            "typescript",
            Path::new("src/pages/index.astro")
        ));
        assert!(!hybrid_companion_applicable(
            "rust",
            Path::new("src/lib.rs")
        ));
        // W2 批：svelte 宿主语言 + .svelte 目标文件进双查；.scss/.ts 不进。
        assert!(hybrid_companion_applicable(
            "svelte",
            Path::new("src/routes/about.svelte")
        ));
        assert!(hybrid_companion_applicable(
            "svelte",
            Path::new("App.SVELTE")
        ));
        assert!(!hybrid_companion_applicable(
            "svelte",
            Path::new("style.scss")
        ));
        assert!(!hybrid_companion_applicable(
            "svelte",
            Path::new("src/utils/fmt.ts")
        ));
    }

    #[test]
    fn raw_lsp_snippet_caps_at_200_chars_without_splitting_utf8() {
        let long = serde_json::json!({ "k": "x".repeat(500) });
        let s = raw_lsp_snippet(&long);
        assert_eq!(s.chars().count(), 200, "截到 200 字符");
        assert!(s.starts_with("{\"k\":\"xxx"));
        // 多字节字符不劈（char 边界截断）。
        let wide = serde_json::json!("中文".repeat(300));
        let s = raw_lsp_snippet(&wide);
        assert_eq!(s.chars().count(), 200);
        assert!(std::str::from_utf8(s.as_bytes()).is_ok());
    }

    /// bd serena-rust-avz9：wire JSON 行列 1-based（盲测口径 refs loc 10:16），
    /// 与 compact 路径 / ct 信封 / edit-context callers 同家族；内部字段保持
    /// LSP 0-based（查询/去重/定义点过滤坐标系不变）。
    #[test]
    fn ref_hit_wire_serialization_is_one_based() {
        let hit = RefSymbolHit {
            file: "src/lib.rs".into(),
            line: 9,
            col: 15,
            container_name: "line_total".into(),
        };
        let v = serde_json::to_value(&hit).unwrap();
        assert_eq!(v["line"], 10, "wire 1-based: 0-based 9 → 10");
        assert_eq!(v["col"], 16, "wire 1-based: 0-based 15 → 16");
        assert_eq!(v["container_name"], "line_total");

        let snip = RefSnippetHit {
            file: "src/lib.rs".into(),
            line: 0,
            col: 0,
            text: "let x = 1;".into(),
            snippet: "let x = 1;".into(),
        };
        let v = serde_json::to_value(&snip).unwrap();
        assert_eq!(v["line"], 1, "0-based 0 → wire 1（禁漏 0 假阴性）");
        assert_eq!(v["col"], 1);
    }
}
