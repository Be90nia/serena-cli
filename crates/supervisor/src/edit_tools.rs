//! Task 25: 文件编辑四件套（insert / replace / delete 在 symbol 体内）。
//!
//! 设计要点（上游 solidlsp `insert_text_*` / `replace_text_in_symbol` /
//!   `delete_text_in_symbol` 复刻 + 简化）：

//! - **入口统一**：先 documentSymbol 找 symbol range，再在 range 内做编辑；
//! - **走写门（write_gate）**：与 replace-body 串行化，避免并发修改撕裂；
//! - **C3 一致性链路**：盘 hash 对账 → atomic_write → didChange → 失效符号缓存；
//! - **不走 lsp-types::WorkspaceEdit**：直接读盘 + 改 byte + 写盘，绕过 LSP 文本编辑（更快、更可控）；
//! - **`start_line/end_line` 1-based 含端点**，与 find-symbol / read-file 一致。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_core::docsync::path_to_uri_str;
use lsp_core::error::CoreError;

use lsp_core::offsets::{OffsetEncoding, Position as LspPos};
use lsp_core::session::Session;
use lsp_types::{DocumentSymbolResponse, Position};
use serde_json::json;
use thiserror::Error;

use crate::symbol_fallback;
use crate::write_gate;

#[derive(Debug, Error)]
pub enum EditError {
    #[error("bad args: {detail}")]
    BadArgs { detail: String },
    /// 盘上 hash 与 expected_hash 不符（C3 防线 ①）—— 拒写，需重读文件。
    #[error("write conflict on {path}: {reason}")]
    WriteConflict { path: String, reason: String },
    /// 裸符号名多候选拒写（GitHub Be90nia/serena-cli#1）：line_edit_err 映射为
    /// ToolError::AmbiguousSymbol（wire AMBIGUOUS_SYMBOL）。
    #[error("{detail}")]
    AmbiguousSymbol {
        candidates: Vec<crate::SymbolCandidate>,
        detail: String,
    },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("core: {0}")]
    Core(#[from] CoreError),
}

pub type EditResult<T> = std::result::Result<T, EditError>;

/// 在 `root/file` 内定位 `symbol_name`。失败 → BadArgs。
/// 返回 `(range, note)`：精确层 = 多候选守卫（GitHub Be90nia/serena-cli#1：
/// 全部同名候选收集，>1 拒绝/位置消歧，绝不取首个；唯一命中且同名候选 >1 时
/// note = 消歧 warning）；精确零命中 → vqdg 回退链（候选名与精确层同键裸 LS
/// 名生成），唯一命中才生效，note 随响应 warning 透出。
/// `pos_hint` = LSP 0-based 消歧坐标（wire args line/col，CLI 已 -1）。
async fn locate_symbol(
    session: &Arc<Session>,
    file: &Path,
    symbol_name: &str,
    pos_hint: Option<(u32, u32)>,
) -> EditResult<(lsp_types::Range, Option<String>)> {
    let uri = path_to_uri_str(file);
    let params = json!({ "textDocument": { "uri": uri } });
    // bd serena-rust-yxr：写门入口 timeout 改按 adapter 自定（默认 30s；RA 60s /
    // jdtls 90s / csharp-ls 60s / TS/Go 15s），避免 RA 大仓首查 30-90s 撞 30s
    // 硬截断。adapter 缺失回落默认 30s 与历史行为一致。
    let timeout = ls_registry::adapter_for(&session.language_id())
        .map(|a| a.write_probe_budget())
        .unwrap_or(std::time::Duration::from_secs(30));
    let mut resp: Option<DocumentSymbolResponse> = session
        .request("textDocument/documentSymbol", params, timeout)
        .await?;
    let lang = session.language_id();
    // wave4 B5r1：per-LS range quirk 修正（line-edit 按符号寻址的落点含 quirk
    // 修正）——先于 range 解析与返回（↖ mirror: ls.py@fd473197）。守卫同 lib.rs
    // 8 站点：lang 门零 IO / Flat 跳过 / 读盘失败 best-effort 放行。
    crate::apply_symbol_range_quirks(&lang, file, &mut resp);
    let lang = lang.as_str();
    match symbol_fallback::resolve_exact_multi(resp.as_ref(), symbol_name, lang, false, pos_hint) {
        symbol_fallback::ExactResolution::Unique { range, warning } => Ok((range, warning)),
        symbol_fallback::ExactResolution::Ambiguous { candidates, detail } => {
            Err(EditError::AmbiguousSymbol { candidates, detail })
        }
        symbol_fallback::ExactResolution::NotFound => {
            match symbol_fallback::resolve(
                &symbol_fallback::collect_entries(resp.as_ref(), lang, false),
                symbol_name,
                lang,
            ) {
                symbol_fallback::Resolved::Exact { range, .. } => Ok((range, None)),
                symbol_fallback::Resolved::Fallback { range, note, .. } => Ok((range, Some(note))),
                symbol_fallback::Resolved::Ambiguous { candidates } => Err(EditError::BadArgs {
                    detail: format!(
                        "symbol `{symbol_name}` is ambiguous in {}: {}; refine the symbol name",
                        file.display(),
                        candidates.join("; ")
                    ),
                }),
                symbol_fallback::Resolved::NotFound => Err(EditError::BadArgs {
                    detail: format!("symbol `{symbol_name}` not found"),
                }),
            }
        }
    }
}

/// 行尾归一（`\r\n` → `\n`）+ 「归一 byte 偏移 → 原 byte 偏移」映射。
///
/// map 长度 = 归一串长度 + 1；`map[k]` = 归一串第 k 字节对应的原串偏移，
/// `map[归一长度]` = 原串长度（命中区间右端映射回原串用）。
///
/// bd serena-rust-scyg（GH#11）：needle 匹配必须对行尾不敏感——CRLF 宿主配 LF
/// needle（及反向）命中不了，是「行尾不匹配被误报成并发写冲突」的根因。
fn normalize_eol_map(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut map: Vec<usize> = Vec::with_capacity(text.len() + 1);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\r' && chars.peek().is_some_and(|(_, c)| *c == '\n') {
            chars.next(); // CRLF 折成单个 LF
            out.push('\n');
            map.push(i);
            continue;
        }
        // 其余码点整段复制；map 与归一串字节下标一一对应（多字节码点逐字节登记）。
        for k in 0..c.len_utf8() {
            map.push(i + k);
        }
        out.push(c);
    }
    map.push(text.len());
    (out, map)
}

/// 行尾归一（`\r\n` → `\n`），不带偏移映射（needle 侧 / 写入文本侧用）。
fn normalize_eol(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// needle 的行（去首尾空白、丢空行）是否与宿主区域逐行连续对得上。
///
/// 用来区分 needle 失配的两种成因（bd serena-rust-scyg / GH#11）：
/// 行内容对得上但形态（行尾 / 缩进 / 空行）不同 → 调用方 needle 形态错；
/// 行内容也对不上 → 盘上内容确实变了（并发写）。
fn lines_layout_match(body: &str, needle: &str) -> bool {
    let hay: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let pat: Vec<&str> = needle
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    !pat.is_empty() && hay.windows(pat.len()).any(|w| w == pat)
}

/// 插入文本归一（bd serena-rust-scyg GH#11 + serena-rust-5n5z GH#7①）。
///
/// - 缩进：`auto_indent_text` 既有语义不变（第 2..n 行按 host 缩进补齐，首行原样）；
/// - 行尾：内部行尾统一到宿主主导行尾（先折 LF 再展开，防 `\r\r\n`）；
/// - 行内续写（内容以空白开头）= 调用方明示「接在当前行」，不改行结构（既有语义）；
/// - 连行（尾）：插入内容缺尾换行且宿主后续内容不另起一行时补一个宿主行尾——否则
///   插入的注释/代码会与宿主后续 token 连成一行（注释行连行吞后续 token = 零编译错
///   纯丢语义）。宿主后续内容已另起一行时不补（补了只多出空行）。
/// - 连行（头）：插入点在宿主行尾（前文未收行）且内容非行内续写时补一个头换行，让
///   插入块独占一行（否则 `…}// note` 注释与宿主前一行连成一行）。头换行在
///   auto_indent **之前**补 —— 插入块既已独占一行，其首行也应拿到 host 缩进
///   （`auto_indent_text` 自身语义未动：它仍按「第 2..n 行补齐、首行原样」工作）。
///
/// `preceding` / `following` = 插入点前后紧邻的宿主内容。
fn prepare_insert_text(
    text: &str,
    host_eol: &str,
    indent: &str,
    auto_indent: bool,
    preceding: &str,
    following: &str,
) -> String {
    // 先折成 LF 再跑 auto_indent：缩进判定按行首空白，与行尾风格无关。
    let mut lf = normalize_eol(text);
    let inline = lf.starts_with([' ', '\t']);
    // 宿主后续内容仍在当前行（插入点在行中）——此时不拆宿主行结构。
    let following_mid_line = !following.is_empty() && !starts_with_line_break(following);
    // 头换行：宿主前文未收行（插入块会粘在前一行代码上）且内容非行内续写。
    if !inline
        && !lf.is_empty()
        && !preceding.is_empty()
        && !ends_with_line_break(preceding)
        && !following_mid_line
    {
        lf.insert(0, '\n');
    }
    let indented = if auto_indent {
        auto_indent_text(&lf, indent)
    } else {
        lf
    };
    let mut out = indented.replace('\n', host_eol);
    // 尾换行：宿主后续内容不另起一行时补一行尾，防插入内容吞掉宿主后续 token。
    if !inline && !out.is_empty() && !out.ends_with('\n') && following_mid_line {
        out.push_str(host_eol);
    }
    out
}

/// 串是否以行尾字符开头（`\n` 或 `\r`）。
fn starts_with_line_break(s: &str) -> bool {
    s.starts_with('\n') || s.starts_with('\r')
}

/// 串是否以行尾字符结尾（`\n` 或 `\r`）——「内容是否已收行」判据。
fn ends_with_line_break(s: &str) -> bool {
    s.ends_with('\n') || s.ends_with('\r')
}

/// 在 `text` 内 `[range.start, range.end]` 范围内，定位 `needle` 唯一出现处 byte 范围。
/// 返回 (start_byte, end_byte) 在 text 内的绝对 byte offset。
/// 多处命中 → BadArgs 拒改。拍板（bd serena-rust-pz4q）：默认拒改而非 replace-all
/// 或 warning——错误强制 AI 收敛 needle 语义，warning 会被忽略重现「静默改首处」
/// 盲测事故；`--all/--first` 旗需动 crates/cli，本票只收 supervisor 侧。
///
/// bd serena-rust-scyg（GH#11）：匹配与命中计数都按行尾归一口径（`\r\n`/`\r` → `\n`），
/// 故 CRLF 宿主配 LF needle、LF 宿主配 CRLF needle 均命中；计数同口径，否则
/// 「归一后 2 处命中」会被漏计而放行（改错处）。
fn locate_in_range(
    path: &Path,
    text: &str,
    range: lsp_types::Range,
    symbol: &str,
    needle: &str,
    enc: OffsetEncoding,
) -> EditResult<(usize, usize)> {
    let start_byte = lsp_core::offsets::position_to_byte(
        text,
        LspPos {
            line: range.start.line,
            character: range.start.character,
        },
        enc,
    )
    .map_err(|e| EditError::BadArgs {
        detail: format!("range start: {e}"),
    })?;
    let end_byte = lsp_core::offsets::position_to_byte(
        text,
        LspPos {
            line: range.end.line,
            character: range.end.character,
        },
        enc,
    )
    .map_err(|e| EditError::BadArgs {
        detail: format!("range end: {e}"),
    })?;
    // 匹配/统计域扩到 range 首尾行**整行**：pyright 等对函数 range 在语句末尾截断
    // （不含行尾注释），同行注释里的同词命中落在 range 外被漏计（bd serena-rust-pz4q
    // rework：同行双命中静默改首处实测）。行首回退只含缩进空白、行尾推进只含注释，
    // 不会卷入相邻符号。
    let lo = text[..start_byte].rfind('\n').map_or(0, |i| i + 1);
    let hi = text[end_byte..]
        .find('\n')
        .map_or(text.len(), |i| end_byte + i);
    let body = &text[lo..hi];
    // bd serena-rust-scyg（GH#11）：匹配与命中计数同走行尾归一口径（\r\n / \r → \n）
    // ——CRLF 宿主配 LF needle、LF 宿主配 CRLF needle 均命中；计数若不同口径，归一后
    // 才暴露的重复命中会被漏计放行（改错处）。
    let (norm_body, body_map) = normalize_eol_map(body);
    let norm_needle = normalize_eol(needle);
    let hit_count = norm_body.matches(norm_needle.as_str()).count();
    let rel = norm_body.find(norm_needle.as_str()).ok_or_else(|| {
        // bd serena-rust-i4j：needle 在符号体内找不到 ≠ 参数错 —— 符号 range 是
        // 拿门后现解析的，此处失配说明盘上内容已被并发写改掉。报 BAD_ARGS 会
        // 误导 agent 误诊参数、盲目重试；归 WRITE_CONFLICT（重读重试语义）。
        //
        // bd serena-rust-scyg（GH#11）：miss 分支按成因细分 message——旧文案把
        // 「形态不匹配（缩进/空白布局）」与「盘上内容真变了（并发写）」混成一句
        // concurrent write，agent 会误判为并发冲突、走重读/退避/加锁的错误修复路径。
        let reason = if lines_layout_match(body, needle) {
            "needle not found in symbol body: the same lines are present but with different \
             whitespace/line layout (indentation or line endings) — the file content did not \
             change concurrently; re-read the file and pass old_text with the file's exact bytes"
        } else {
            "needle not found in symbol body: the file content differs from the needle — the file \
             changed under a concurrent write; re-read the file and retry"
        };
        EditError::WriteConflict {
            path: path.display().to_string(),
            reason: reason.into(),
        }
    })?;
    if hit_count > 1 {
        return Err(EditError::BadArgs {
            detail: format!(
                "old_text matches {hit_count} times inside symbol `{symbol}` ({}); \
                 refine old_text to match exactly one occurrence",
                path.display()
            ),
        });
    }
    // 归一串偏移 → 原串偏移（CRLF 宿主命中时命中区间含 \r，需一并切掉）。
    let start = body_map[rel];
    let end = body_map[rel + norm_needle.len()];
    Ok((lo + start, lo + end))
}

/// 把 LSP Position 换算为绝对 byte offset。
fn pos_to_byte(text: &str, line: u32, col: u32, enc: OffsetEncoding) -> EditResult<usize> {
    lsp_core::offsets::position_to_byte(
        text,
        LspPos {
            line,
            character: col,
        },
        enc,
    )
    .map_err(|e| EditError::BadArgs {
        detail: format!("position {line}:{col}: {e}"),
    })
}

/// 取 `range.start` 行的行首缩进（空白前缀；空行/顶格返回空串）。
fn line_indent_of(text: &str, line_0based: u32) -> String {
    text.lines()
        .nth(line_0based as usize)
        .map(|l| {
            let ws_end = l.len() - l.trim_start().len();
            l[..ws_end].to_string()
        })
        .unwrap_or_default()
}

/// bd bt3h：auto-indent —— 多行 text 的第 2..n 行按 host 符号缩进补齐（首行原样，
/// 它接在插入点所在行）。已带 host 缩进（或更深）的行、空行不动，避免双重缩进。
fn auto_indent_text(text: &str, indent: &str) -> String {
    if indent.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            if !line.is_empty() && !line.starts_with(indent) {
                out.push_str(indent);
            }
        }
        out.push_str(line);
    }
    out
}

/// 修改文件 + atomic_write + didChange 全量同步（与 replace-body 一致）。
///
/// didChange 走 `session.ensure_open` —— 它按 mtime 检测是否需重发，
/// 并用内部递增的 `content_version`（与 didOpen 起始版本号连续）。
/// root cause：单写门后多个 write 工具各自维护 version 计数器，
/// ls 收到的不是单调递增序列 → 拒响应 / EOF channel。
async fn commit_change(
    session: &Arc<Session>,
    file: &Path,

    #[allow(unused_variables)] root: &Path,
    new_content: &str,
) -> EditResult<()> {
    // undo 收口：快照旧内容 → 原子写 → 入当前事务（符号级三件套与行级三件套
    // 的公共写点）。io::Error 经 EditError::Io 冒泡，错误面与原 atomic_write 一致。
    crate::undo::recorded_write(file, new_content).await?;
    // mtime 推进 → docsync 自动发 version=prev+1 的 didChange 全量。
    let _refreshed = session.ensure_open(file).await?;
    Ok(())
}

/// `replace_text_in_symbol`：在 symbol 体内找 `old_text` 替换为 `new_text`。
/// `pos_hint`：同名符号消歧坐标（LSP 0-based；GitHub Be90nia/serena-cli#1）。
pub async fn replace_text_in_symbol(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    symbol: &str,
    old_text: &str,
    new_text: &str,
    pos_hint: Option<(u32, u32)>,
) -> EditResult<Option<String>> {
    let _gate = write_gate::acquire("replace-text-in-symbol").await?;
    let _guard = session.ensure_open(file).await?;
    let (range, fallback_note) = locate_symbol(session, file, symbol, pos_hint).await?;
    let content = tokio::fs::read_to_string(file).await?;
    let (lo, hi) = locate_in_range(
        file,
        &content,
        range,
        symbol,
        old_text,
        session.offset_encoding(),
    )?;
    // bd serena-rust-scyg（GH#11）：needle 归一后 LF needle 也能命中 CRLF 宿主，
    // 写入侧同步归一到宿主主导行尾——否则替换文本自带 LF 会在 CRLF 宿主里造出
    // mixed 行尾（与 insert-at-line / replace-lines 同一口径）。
    let eol = dominant_eol(&content);
    let new_text = normalize_eol(new_text).replace('\n', eol);
    let mut new_content = String::with_capacity(content.len() + new_text.len());
    new_content.push_str(&content[..lo]);
    new_content.push_str(&new_text);
    new_content.push_str(&content[hi..]);
    commit_change(session, file, root, &new_content).await?;
    Ok(fallback_note)
}

/// `insert_text_after_symbol`：在 symbol 末尾（range.end）插入 text。
/// 返回插入内容末尾的 `(end_line, end_col)`（1-based，col 按字符计）。
/// bd bt3h：`auto_indent=true`（默认）时第 2..n 行按 host 符号起始行缩进补齐。
pub async fn insert_text_after_symbol(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    symbol: &str,
    text: &str,
    auto_indent: bool,
    pos_hint: Option<(u32, u32)>,
) -> EditResult<((u32, u32), Option<String>)> {
    let _gate = write_gate::acquire("insert-text-after-symbol").await?;
    let _guard = session.ensure_open(file).await?;
    let (range, fallback_note) = locate_symbol(session, file, symbol, pos_hint).await?;
    let content = tokio::fs::read_to_string(file).await?;
    // bd bt3h：插入点在符号末尾 —— 新内容层级与 host 符号起始行一致。
    let indent = line_indent_of(&content, range.start.line);
    let end_byte = pos_to_byte(
        &content,
        range.end.line,
        range.end.character,
        session.offset_encoding(),
    )?;
    // bd serena-rust-scyg / serena-rust-5n5z：行尾跟随宿主主导行尾 + 不与宿主后续
    // 内容连行（补尾换行 / 独占一行）。
    let text = prepare_insert_text(
        text,
        dominant_eol(&content),
        &indent,
        auto_indent,
        &content[..end_byte],
        &content[end_byte..],
    );
    let new_content = format!("{}{}{}", &content[..end_byte], text, &content[end_byte..]);
    let (end_line, end_col) = end_line_col(&new_content, end_byte + text.len());
    commit_change(session, file, root, &new_content).await?;
    Ok(((end_line, end_col), fallback_note))
}

/// `insert_text_before_symbol`：在 symbol 开头（range.start）插入 text。
/// bd bt3h：`auto_indent=true`（默认）时第 2..n 行按 host 符号起始行缩进补齐。
pub async fn insert_text_before_symbol(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    symbol: &str,
    text: &str,
    auto_indent: bool,
    pos_hint: Option<(u32, u32)>,
) -> EditResult<((u32, u32), Option<String>)> {
    let _gate = write_gate::acquire("insert-text-before-symbol").await?;
    let _guard = session.ensure_open(file).await?;
    let (range, fallback_note) = locate_symbol(session, file, symbol, pos_hint).await?;
    let content = tokio::fs::read_to_string(file).await?;
    // bd bt3h：插入点在符号起始行前 —— 新内容与 host 符号同层级。
    let indent = line_indent_of(&content, range.start.line);
    let start_byte = pos_to_byte(
        &content,
        range.start.line,
        range.start.character,
        session.offset_encoding(),
    )?;
    // bd serena-rust-scyg / serena-rust-5n5z：行尾跟随宿主主导行尾 + 不与宿主后续
    // 内容连行（补尾换行）——插入内容缺尾换行会把符号首行粘成一行（注释行连行吞
    // 后续 token = 零编译错纯丢语义）。
    let text = prepare_insert_text(
        text,
        dominant_eol(&content),
        &indent,
        auto_indent,
        &content[..start_byte],
        &content[start_byte..],
    );
    let new_content = format!(
        "{}{}{}",
        &content[..start_byte],
        text,
        &content[start_byte..]
    );
    let (end_line, end_col) = end_line_col(&new_content, start_byte + text.len());
    commit_change(session, file, root, &new_content).await?;
    Ok(((end_line, end_col), fallback_note))
}

/// `delete_text_in_symbol`：在 symbol 体内删除 `start_line..end_line` 切片（行号 1-based 含端）。
pub async fn delete_text_in_symbol(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    symbol: &str,
    start_line: u32,
    end_line: u32,
    pos_hint: Option<(u32, u32)>,
) -> EditResult<Option<String>> {
    let _gate = write_gate::acquire("delete-text-in-symbol").await?;
    let _guard = session.ensure_open(file).await?;
    let (range, fallback_note) = locate_symbol(session, file, symbol, pos_hint).await?;
    let content = tokio::fs::read_to_string(file).await?;
    // start_line/end_line 是 1-based；转 0-based 行号。
    let s = (start_line.saturating_sub(1)) as usize;
    let e = (end_line.saturating_sub(1)) as usize;
    let lines: Vec<&str> = content.lines().collect();
    if s >= lines.len() || e >= lines.len() || s > e {
        return Err(EditError::BadArgs {
            detail: format!(
                "invalid line range {start_line}..{end_line} (1..={})",
                lines.len()
            ),
        });
    }
    // 校验范围落在 symbol range 内（line 在 [range.start.line, range.end.line]）。
    if s < range.start.line as usize || e > range.end.line as usize {
        return Err(EditError::BadArgs {
            detail: format!(
                "line range {start_line}..{end_line} outside symbol body {}..{}",
                range.start.line + 1,
                range.end.line + 1
            ),
        });
    }
    // 计算 byte range：s 行开头到 e 行末。
    let mut start_byte = 0usize;
    for (i, l) in lines.iter().enumerate() {
        if i == s {
            break;
        }
        start_byte += l.len() + 1; // +1 for '\n'
    }
    let mut end_byte = start_byte;
    for (i, l) in lines.iter().enumerate().skip(s) {
        if i > e {
            break;
        }
        if i == e {
            end_byte += l.len();
            break;
        }
        end_byte += l.len() + 1;
    }
    let mut new_content = String::with_capacity(content.len());
    new_content.push_str(&content[..start_byte]);
    new_content.push_str(&content[end_byte..]);
    commit_change(session, file, root, &new_content).await?;
    Ok(fallback_note)
}

/// bd ou83：format-on-write —— 把 `textDocument/formatting` 的 TextEdit 落盘。
/// 走写门 + undo 收口（与其它写工具同一公共写点）；edits 按 start 倒序应用避免
/// 偏移漂移。返回应用条数。
pub async fn apply_format_edits(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    mut edits: Vec<lsp_types::TextEdit>,
) -> EditResult<usize> {
    if edits.is_empty() {
        return Ok(0);
    }
    let _gate = write_gate::acquire("format-on-write").await?;
    let _guard = session.ensure_open(file).await?;
    let mut new_content = tokio::fs::read_to_string(file).await?;
    edits.sort_by(|a, b| b.range.start.cmp(&a.range.start));
    for e in &edits {
        let lo = pos_to_byte(
            &new_content,
            e.range.start.line,
            e.range.start.character,
            session.offset_encoding(),
        )?;
        let hi = pos_to_byte(
            &new_content,
            e.range.end.line,
            e.range.end.character,
            session.offset_encoding(),
        )?;
        if lo > hi || hi > new_content.len() {
            return Err(EditError::BadArgs {
                detail: format!("format edit range out of bounds: {:?}", e.range),
            });
        }
        new_content.replace_range(lo..hi, &e.new_text);
    }
    commit_change(session, file, root, &new_content).await?;
    Ok(edits.len())
}

// ============ 行级三件套（全文行级，非符号体内；1-based 含端）============
// ↖ mirror: ls_utils.py@13ac8c5b TextUtils.insert_text_at_position / @cb38f6f8
// TextUtils.delete_text_between_positions（行级坐标原语：插入末位从结果文本反推、删行含端+越
// EOF clamp 收尾）；Δ 1-based 含端、宿主主导行尾、expected_hash 对账、写事务链为自有设计。

/// 每行起始 byte 偏移表：`starts[0]=0`，末尾追加 EOF 锚点 `text.len()`。
/// `"a\nb\n"` → `[0,2,4]`（total=2）；`"a\nb"` → `[0,2,3]`（total=2）；`""` → `[0]`（total=0）。
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    if *starts.last().unwrap_or(&0) != text.len() {
        starts.push(text.len());
    }
    starts
}

fn line_bounds_error(start: u32, end: u32, total: usize) -> EditError {
    EditError::BadArgs {
        detail: format!("line range {start}..{end} out of bounds (1..={total})"),
    }
}

/// 从结果文本反推插入内容末尾的 `(line, col)`（均 1-based，col 按 Unicode 标量字符计）。
///
/// ↖ mirror: ls_utils.py@13ac8c5b insert_text_at_position — 位置必须从插入后的**结果文本**
/// 反推，而非用插入文本自身步进估算：插入落在既有 `\r` 之后的 `\n` 会与之合并成单个
/// `\r\n` 行界，只看插入文本会错位一行。Δ 上游 0-based → 本项目行级工具 1-based 约定。
fn end_line_col(new_text: &str, end_byte: usize) -> (u32, u32) {
    let upto = &new_text[..end_byte];
    let line = (upto.bytes().filter(|&b| b == b'\n').count() + 1).min(u32::MAX as usize) as u32;
    let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
    let col = (upto[line_start..].chars().count() + 1).min(u32::MAX as usize) as u32;
    (line, col)
}

/// 宿主文件主导行尾：`\r\n` 占全部换行过半 → CRLF。空文件无信号 → `\n`。
fn dominant_eol(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count();
    if crlf * 2 > lf { "\r\n" } else { "\n" }
}

/// 在 `line`（1-based）前插入 content（补尾行尾跟随宿主主导行尾），原有行整体下移；
/// `line == total+1` 即追加到文件尾（宿主末行无终止符时先补分隔、内容起于新行；bd yo16）。
/// 返回 `(new_text, end_line, end_col)`：end position = 插入内容末尾（1-based，col 按字符计）。
pub(crate) fn apply_insert_at_line(
    text: &str,
    line: u32,
    content: &str,
) -> EditResult<(String, u32, u32)> {
    let starts = line_starts(text);
    let total = starts.len() - 1;
    if line == 0 || line as usize > total + 1 {
        return Err(line_bounds_error(line, line, total + 1));
    }
    let pos = starts[(line - 1) as usize];
    // 杠精 F5：插入行尾跟随宿主主导行尾——CRLF 文件硬插 \n 会漂移成 mixed 行尾
    // （read-file line_endings 变脏）。内容已有 \r\n 先折平防 \r\r\n，再统一展开。
    // Δ 上游内存文本恒 LF（↖ mirror: ls_utils.py@8fbaa08f FileUtils.read_file 读路径统一换行
    // 为 LF；写路径无 EOL 规范化原语）。本项目读原始字节，插入行尾跟随宿主主导行尾（bd F5）。
    let eol = dominant_eol(text);
    let mut content = content.replace("\r\n", "\n").replace('\n', eol);
    // bd yo16（处置 A，↖ mirror: ls_utils.py@13ac8c5b insert_text_at_position past-EOF 分支
    // "insert at end, adding the missing newline"）：追加且宿主末行无终止符时补一行分隔，
    // 内容起于新行，不再融进末行（旧融合形态 `ax\n` 且 end 自相矛盾）。content 已以宿主
    // 行尾开头 = 自带分隔，不重复补——ct/recipe 内部 EOF 追加调用方 prepend-sep 范式
    // 保持逐字节零变化。空文件无末行（total == 0），不触发。
    let sep = if line as usize == total + 1
        && total > 0
        && !text.ends_with('\n')
        && !content.starts_with(eol)
    {
        eol
    } else {
        ""
    };
    if !content.ends_with(eol) {
        content.push_str(eol);
    }
    let new_text = format!("{}{}{}{}", &text[..pos], sep, content, &text[pos..]);
    let (end_line, end_col) = end_line_col(&new_text, pos + sep.len() + content.len());
    Ok((new_text, end_line, end_col))
}

/// 删除 `[start, end]` 行（1-based 含端）。
pub(crate) fn apply_delete_lines(text: &str, start: u32, end: u32) -> EditResult<String> {
    let starts = line_starts(text);
    let total = starts.len() - 1;
    // 杠精 07u5-7：start>end 是「顺序错」不是「越界」——文案区分两种失败，
    // AI 才能直接换算重试而不是盲目缩范围。
    if start != 0 && end < start {
        return Err(EditError::BadArgs {
            detail: format!(
                "line range {start}..{end}: wrong order — start_line must be <= end_line (both 1-based)"
            ),
        });
    }
    if start == 0 || end as usize > total {
        return Err(line_bounds_error(start, end, total));
    }
    let from = starts[(start - 1) as usize];
    let to = starts[end as usize]; // EOF 锚点：删到末行时自然收尾
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..from]);
    out.push_str(&text[to..]);
    Ok(out)
}

/// 用 content 整体替换 `[start, end]` 行（规范化补尾，行尾跟随宿主主导行尾）。
pub(crate) fn apply_replace_lines(
    text: &str,
    start: u32,
    end: u32,
    content: &str,
) -> EditResult<String> {
    let starts = line_starts(text);
    let total = starts.len() - 1;
    if start == 0 || end < start || end as usize > total {
        return Err(line_bounds_error(start, end, total));
    }
    let from = starts[(start - 1) as usize];
    let to = starts[end as usize];
    // bd yim0：替换行尾跟随宿主主导行尾——CRLF 文件硬写 \n 会漂移成 mixed 行尾
    // （与 insert F5 同类）。内容已有 \r\n 先折平防 \r\r\n，再统一展开。
    // Δ 上游内存文本恒 LF（↖ mirror: ls_utils.py@8fbaa08f FileUtils.read_file 读路径统一换行
    // 为 LF）。本项目读原始字节，替换内容行尾跟随宿主主导行尾（bd yim0）。
    let eol = dominant_eol(text);
    let mut content = content.replace("\r\n", "\n").replace('\n', eol);
    if !content.ends_with(eol) {
        content.push_str(eol);
    }
    Ok(format!("{}{}{}", &text[..from], content, &text[to..]))
}

/// hash 对账（C3 防线 ①）：expected 与盘上全文 hash 不符 → 拒写 WRITE_CONFLICT。
pub(crate) fn verify_hash(expected: Option<&str>, actual: &str, path: &Path) -> EditResult<()> {
    let Some(want) = expected else {
        return Ok(());
    };
    let got = crate::content_hash(actual);
    if got != want {
        return Err(EditError::WriteConflict {
            path: path.display().to_string(),
            reason: format!(
                "content hash mismatch: disk={got} expected={want}; re-read the file first"
            ),
        });
    }
    Ok(())
}

/// 行级写事务公共链路（与 replace-body 一致）：写门 → ensure_open → 读盘 →
/// hash 对账 → 行变换 → atomic_write + didChange 全量。变换产出 `(new_text, T)`，
/// T 供调用方附带返回值（如 insert 的 end position）。
async fn line_edit<T, F>(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    expected_hash: Option<&str>,
    transform: F,
) -> EditResult<T>
where
    F: FnOnce(&str) -> EditResult<(String, T)>,
{
    let _gate = write_gate::acquire("line-edit").await?;
    let _guard = session.ensure_open(file).await?;
    let content = tokio::fs::read_to_string(file).await?;
    verify_hash(expected_hash, &content, file)?;
    let (new_content, extra) = transform(&content)?;
    commit_change(session, file, root, &new_content).await?;
    Ok(extra)
}

/// `insert-at-line`：在 `line`（1-based）前插入，原行下移；`line == total+1` 追加 EOF。
/// 返回插入内容末尾的 `(end_line, end_col)`（1-based）。
pub async fn insert_at_line(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    line: u32,
    content: &str,
    expected_hash: Option<&str>,
) -> EditResult<(u32, u32)> {
    line_edit(session, root, file, expected_hash, |t| {
        apply_insert_at_line(t, line, content)
            .map(|(s, end_line, end_col)| (s, (end_line, end_col)))
    })
    .await
}

/// `replace-lines`：用 content 替换 `[start_line, end_line]`（1-based 含端）。
pub async fn replace_lines(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    start_line: u32,
    end_line: u32,
    content: &str,
    expected_hash: Option<&str>,
) -> EditResult<()> {
    line_edit(session, root, file, expected_hash, |t| {
        apply_replace_lines(t, start_line, end_line, content).map(|s| (s, ()))
    })
    .await
}

/// `delete-lines`：删除 `[start_line, end_line]`（1-based 含端）。
pub async fn delete_lines(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    start_line: u32,
    end_line: u32,
    expected_hash: Option<&str>,
) -> EditResult<()> {
    line_edit(session, root, file, expected_hash, |t| {
        apply_delete_lines(t, start_line, end_line).map(|s| (s, ()))
    })
    .await
}

// ============ fuzzy-edit：文件全域内容寻址唯一性替换（bd serena-rust-294o）============
//
// omp edit 语义吸收（local/research-omp-tools-gap.md §3）：与符号级三件套 / 行级
// 三件套并列的第三种编辑寻址——内容锚。AI 手里是刚读过的文本片段，不想算行号
// 也不想先 find-symbol。唯一命中才改；多命中拒改列候选（bd pz4q 家族）；零命中
// 拒改附空白归一最近候选；replace_all 全部替换。写管线全走行级公共链路
// （写门 → ensure_open → hash 对账 → recorded_write → didChange）。

/// fuzzy-edit 多命中候选 / 最近候选预览的展示条数上限（AMBIGUITY_CANDIDATES_SHOWN
/// 同款防刷屏）。
const FUZZY_HITS_SHOWN: usize = 5;

/// 单处命中：原文 byte span + 1-based (line, col) + 所在行文本（候选文案用）。
struct FuzzyHit {
    start: usize,
    end: usize,
    line: u32,
    col: u32,
    head: String,
}

/// 串内 byte 偏移 → 1-based (line, col)（col 按 Unicode 字符计，与 end_line_col 同口径）。
fn line_col_at(text: &str, byte: usize) -> (u32, u32) {
    let upto = &text[..byte];
    let line = upto.matches('\n').count() + 1;
    let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
    let col = upto[line_start..].chars().count() + 1;
    (line as u32, col as u32)
}

/// byte 偏移所在行的行文本（去行尾换行与尾随空白）。
fn line_text_at(text: &str, byte: usize) -> String {
    let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
    text[start..end].trim_end().to_string()
}

/// 逐行空白归一：trim + 丢空行（与 lines_layout_match 同一 canonical，不另造第二种）。
fn trimmed_nonempty_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

/// 非空行的公共空白前缀（空行不参与）；字节级前缀比较，空白只含空格/tab。
fn common_ws_prefix(text: &str) -> String {
    let mut common = String::new();
    let mut first = true;
    for l in text.split('\n') {
        if l.trim().is_empty() {
            continue;
        }
        let ws = &l[..l.len() - l.trim_start().len()];
        if first {
            common = ws.to_string();
            first = false;
        } else {
            let n = common
                .bytes()
                .zip(ws.bytes())
                .take_while(|(a, b)| a == b && (a == &b' ' || a == &b'\t'))
                .count();
            common.truncate(n);
        }
        if common.is_empty() {
            break;
        }
    }
    common
}

/// 以首个命中宿主行的缩进落位 new_string（omp 语义：模糊匹配用于定位，替换内容按
/// 锚点上下文缩进）。剥掉 new_string 自身公共缩进后重挂 host 缩进，保留相对层级；
/// 空行保持空行；行尾统一宿主主导行尾。输出不带尾行尾——span 外宿主的换行状态原样保留。
fn reindent_replacement(new_lf: &str, host_indent: &str, eol: &str) -> String {
    let common = common_ws_prefix(new_lf);
    let segs: Vec<&str> = new_lf.split('\n').collect();
    let mut out = String::with_capacity(new_lf.len() + host_indent.len());
    for (i, l) in segs.iter().enumerate() {
        // 尾随 \n 的伪空段：span 外宿主换行状态原样保留，不在此补尾行尾。
        // 内部空行是真实内容行，保留为空行。
        if i + 1 == segs.len() && l.is_empty() {
            continue;
        }
        if i > 0 {
            out.push_str(eol);
        }
        if l.trim().is_empty() {
            continue;
        }
        let body = l.strip_prefix(common.as_str()).unwrap_or(l);
        out.push_str(host_indent);
        out.push_str(body);
    }
    out
}

/// 模糊命中窗：归一行序列（trim+丢空行）的连续等窗，原文 byte span（整行内容，
/// 不含末行换行符——宿主该处换行状态原样保留）。窗推进跳过已命中行（与精确层
/// find 逐命中前进同纪律：重叠窗会造成 span 交叠、拼接撕裂）。
fn fuzzy_hit_windows(norm_text: &str, pat: &[&str]) -> Vec<FuzzyHit> {
    let mut hits = Vec::new();
    if pat.is_empty() {
        return hits;
    }
    // (归一后行文本, 行 idx 0-based, 行内容起始 byte, 行内容 byte 长度)
    let mut lines: Vec<(&str, usize, usize, usize)> = Vec::new();
    let mut off = 0usize;
    for (idx, raw) in norm_text.split('\n').enumerate() {
        let t = raw.trim();
        if !t.is_empty() {
            lines.push((t, idx, off, raw.len()));
        }
        off += raw.len() + 1;
    }
    let mut i = 0usize;
    while i + pat.len() <= lines.len() {
        if lines[i..i + pat.len()]
            .iter()
            .zip(pat)
            .all(|((l, ..), p)| *l == *p)
        {
            let first = &lines[i];
            let last = &lines[i + pat.len() - 1];
            hits.push(FuzzyHit {
                start: first.2,
                end: last.2 + last.3,
                line: first.1 as u32 + 1,
                col: 1,
                head: first.0.to_string(),
            });
            i += pat.len();
        } else {
            i += 1;
        }
    }
    hits
}

/// 多命中拒改（bd pz4q 家族：拒改而非 warning——warning 会被忽略重现「静默改首处」
/// 盲测事故）。候选 = 1-based 行:列 + 行文本。
fn multi_hit_error(label: &str, hits: &[FuzzyHit], fuzzy: bool) -> EditError {
    let mut msg = format!(
        "old_string matches {} times in {label}{}; refine old_string or pass replace_all. hits:",
        hits.len(),
        if fuzzy {
            " (whitespace-normalized)"
        } else {
            ""
        },
    );
    for h in hits.iter().take(FUZZY_HITS_SHOWN) {
        msg.push_str(&format!("\n  {}:{}: {}", h.line, h.col, h.head));
    }
    if hits.len() > FUZZY_HITS_SHOWN {
        msg.push_str(&format!("\n  … +{} more", hits.len() - FUZZY_HITS_SHOWN));
    }
    EditError::BadArgs { detail: msg }
}

/// 零命中拒改（bd i4j 家族：WRITE_CONFLICT = 重读重试语义）+ 空白归一最近候选
/// （相似度 = 窗内逐行 trim 相等行数 / pattern 行数，取首个最高分）。
fn miss_error(label: &str, norm_text: &str, norm_old: &str, exact: bool) -> EditError {
    let lines = trimmed_nonempty_lines(norm_text);
    let pat = trimmed_nonempty_lines(norm_old);
    let mode = if exact {
        "strict byte match (exact=true)"
    } else {
        "not even with whitespace normalization"
    };
    let reason = if pat.len() > lines.len() {
        format!(
            "old_string not found in {label} ({mode}); the file has fewer content lines than \
             old_string; re-read the file and retry"
        )
    } else {
        let mut best = (0usize, 0usize);
        for i in 0..=lines.len() - pat.len() {
            let score = lines[i..i + pat.len()]
                .iter()
                .zip(&pat)
                .filter(|(l, p)| *l == *p)
                .count();
            if score > best.1 {
                best = (i, score);
            }
        }
        let preview = lines[best.0..best.0 + pat.len()]
            .iter()
            .take(FUZZY_HITS_SHOWN)
            .copied()
            .collect::<Vec<_>>()
            .join(" | ");
        format!(
            "old_string not found in {label} ({mode}); closest whitespace-normalized match at \
             lines {}..{} ({} of {} lines): {preview}; re-read the file and retry",
            best.0 + 1,
            best.0 + pat.len(),
            best.1,
            pat.len(),
        )
    };
    EditError::WriteConflict {
        path: label.to_string(),
        reason,
    }
}

/// fuzzy-edit 纯函数内核：定位（L1 精确 / L2 空白模糊）+ 唯一性裁决 + 替换。
/// 返回 (新全文, 替换处数)。无 LS 依赖。错误面：
/// - old_string 无非空白内容 → BadArgs；
/// - 多命中且未 replace_all → BadArgs（候选清单，pz4q 家族）；
/// - 零命中 → WriteConflict（重读重试，i4j 家族；附最近候选 + 相似度）。
///
/// 匹配口径：精确层按行尾归一（GH#11 纪律，CRLF/LF 双向互通，计数同口径防漏计）；
/// 模糊层对行首缩进 / 行尾空白 / 空行不敏感（与 lines_layout_match 同一 canonical）。
pub(crate) fn apply_fuzzy_edit(
    label: &str,
    text: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    exact: bool,
) -> EditResult<(String, usize)> {
    if old.trim().is_empty() {
        return Err(EditError::BadArgs {
            detail: "old_string must contain non-whitespace content".into(),
        });
    }
    let eol = dominant_eol(text);
    let (norm_text, map) = normalize_eol_map(text);
    let norm_old = normalize_eol(old);
    let new_lf = normalize_eol(new);

    // ---- L1 精确层：归一口径字节 substring（omp edit 高频形态：逐字节一致）。----
    let mut hits: Vec<FuzzyHit> = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = norm_text[from..].find(norm_old.as_str()) {
        let s = from + rel;
        let e = s + norm_old.len();
        let (line, col) = line_col_at(&norm_text, s);
        hits.push(FuzzyHit {
            start: map[s],
            end: map[e],
            line,
            col,
            head: line_text_at(text, map[s]),
        });
        from = e;
    }
    if !hits.is_empty() {
        if hits.len() > 1 && !replace_all {
            return Err(multi_hit_error(label, &hits, false));
        }
        // 写入侧归一到宿主主导行尾（与 replace-text-in-symbol GH#11 同口径，防 mixed）。
        let replacement = new_lf.replace('\n', eol);
        let mut out = String::with_capacity(text.len());
        let mut last = 0usize;
        for h in &hits {
            out.push_str(&text[last..h.start]);
            out.push_str(&replacement);
            last = h.end;
        }
        out.push_str(&text[last..]);
        return Ok((out, hits.len()));
    }

    // ---- L2 模糊层：整行 trim 归一等窗（--exact 关闭）。----
    if !exact {
        let pat = trimmed_nonempty_lines(&norm_old);
        let fuzzy = fuzzy_hit_windows(&norm_text, &pat);
        if !fuzzy.is_empty() {
            if fuzzy.len() > 1 && !replace_all {
                return Err(multi_hit_error(label, &fuzzy, true));
            }
            // 窗 span 是归一串偏移 → 经 map 映射回原文偏移再切（命中区间含 \r 一并换掉）。
            let mut out = String::with_capacity(text.len());
            let mut last = 0usize;
            for w in &fuzzy {
                let s = map[w.start];
                let e = map[w.end];
                out.push_str(&text[last..s]);
                let ws_len = text[s..].len() - text[s..].trim_start().len();
                let host_indent = &text[s..s + ws_len];
                out.push_str(&reindent_replacement(&new_lf, host_indent, eol));
                last = e;
            }
            out.push_str(&text[last..]);
            return Ok((out, fuzzy.len()));
        }
    }

    // ---- 零命中：拒改 + 最近候选。----
    Err(miss_error(label, &norm_text, &norm_old, exact))
}

/// `fuzzy-edit`：文件全域内容寻址唯一性替换（omp edit 语义吸收，bd serena-rust-294o）。
/// 返回替换处数。走行级写事务公共链路（写门 → ensure_open → hash 对账 →
/// recorded_write → didChange），WRITE_TOOLS 登记 → dry-run / undo / expected_version
/// 白得。
#[allow(clippy::too_many_arguments)]
pub async fn fuzzy_edit(
    session: &Arc<Session>,
    root: &Path,
    file: &Path,
    old_text: &str,
    new_text: &str,
    replace_all: bool,
    exact: bool,
    expected_hash: Option<&str>,
) -> EditResult<usize> {
    let label = file.display().to_string();
    line_edit(session, root, file, expected_hash, |t| {
        apply_fuzzy_edit(&label, t, old_text, new_text, replace_all, exact)
    })
    .await
}

// 抑制未使用 Position 警告（备扩展）。
#[allow(dead_code)]
fn _force_use_position(_p: Position) -> PathBuf {
    PathBuf::new()
}
#[cfg(test)]
mod tests {
    use super::*;

    // --- wave4 B5r1：locate_symbol 接线 quirk 修正（line-edit 落点）---

    /// tsserver #1956 症状形态：`export const twice = 1;` 的 range 从标识符起
    /// （col 13）、止于尾分号前（col 22）。
    #[allow(deprecated)]
    fn ts_const_doc_symbol() -> lsp_types::DocumentSymbol {
        let r = |sl: u32, sc: u32, el: u32, ec: u32| lsp_types::Range {
            start: Position::new(sl, sc),
            end: Position::new(el, ec),
        };
        lsp_types::DocumentSymbol {
            name: "twice".into(),
            detail: None,
            kind: lsp_types::SymbolKind::CONSTANT,
            tags: None,
            range: r(0, 13, 0, 22),
            selection_range: r(0, 13, 0, 18),
            children: None,
            deprecated: None,
        }
    }

    #[test]
    fn locate_quirk_puts_insert_before_point_at_statement_start() {
        // locate_symbol 同款接线（quirk 修正 → resolve_exact_multi(false)）后，
        // insert-text-before 的落点 = 语句行首，不再落在 `export const` 与
        // 标识符之间（该症状 = 插入内容粘进声明关键字中间）。
        let tmp = tempfile::TempDir::new().unwrap();
        let file = tmp.path().join("mod.ts");
        std::fs::write(&file, "export const twice = 1;\n").unwrap();
        let mut resp = Some(DocumentSymbolResponse::Nested(vec![ts_const_doc_symbol()]));
        crate::apply_symbol_range_quirks("typescript", &file, &mut resp);
        let resolved = match symbol_fallback::resolve_exact_multi(
            resp.as_ref(),
            "twice",
            "typescript",
            false,
            None,
        ) {
            symbol_fallback::ExactResolution::Unique { range, .. } => range,
            _ => panic!("unique exact hit expected for single-symbol resp"),
        };
        assert_eq!((resolved.start.line, resolved.start.character), (0, 0));
        assert_eq!((resolved.end.line, resolved.end.character), (0, 23));
    }

    #[test]
    fn locate_quirk_gate_is_noop_for_uncovered_langs() {
        // rust 等未覆盖语言：quirk 门零 IO 恒等——range 原样透传。
        let tmp = tempfile::TempDir::new().unwrap();
        let file = tmp.path().join("m.rs");
        std::fs::write(&file, "const TWICE: u32 = 1;\n").unwrap();
        let mut resp = Some(DocumentSymbolResponse::Nested(vec![ts_const_doc_symbol()]));
        crate::apply_symbol_range_quirks("rust", &file, &mut resp);
        let Some(DocumentSymbolResponse::Nested(items)) = resp else {
            panic!("nested expected");
        };
        assert_eq!(items[0].range.start.character, 13);
        assert_eq!(items[0].range.end.character, 22);
    }

    #[test]
    fn line_starts_anchors() {
        assert_eq!(line_starts("a\nb\n"), vec![0, 2, 4]);
        assert_eq!(line_starts("a\nb"), vec![0, 2, 3]);
        assert_eq!(line_starts(""), vec![0]);
    }

    #[test]
    fn insert_pushes_lines_down_and_appends() {
        // 首行前插入；插入内容以 \n 结尾 → 末尾位置落在下一行行首。
        let (out, l, c) = apply_insert_at_line("int a = 1;\nint b = 2;\n", 1, "// hdr\n").unwrap();
        assert_eq!(out, "// hdr\nint a = 1;\nint b = 2;\n");
        assert_eq!((l, c), (2, 1));
        // 中间插入 + content 缺尾换行自动补；补入的 \n 属插入内容
        // → 尾 = 其后一行行首（原 b 行，新第 3 行）。
        let (out, l, c) =
            apply_insert_at_line("int a = 1;\nint b = 2;\n", 2, "int c = 3;").unwrap();
        assert_eq!(out, "int a = 1;\nint c = 3;\nint b = 2;\n");
        assert_eq!((l, c), (3, 1));
        // total+1 = 追加 EOF；插入内容以 \n 结尾 → 尾 = one-past-EOF 行首
        // （"末尾之后"语义，与该坐标可直接作为下次 insert-at-line 的 line 复用）。
        let (out, l, c) = apply_insert_at_line("int a = 1;\n", 2, "int b = 2;\n").unwrap();
        assert_eq!(out, "int a = 1;\nint b = 2;\n");
        assert_eq!((l, c), (3, 1));
    }

    /// ↖ mirror: ls_utils.py@13ac8c5b（PR #1842）— 插入多行内容后，end position 必须
    /// 等于插入内容在**结果文本**中的末尾；CRLF 文件行界按 `\n` 计，`\r` 不多算一行；
    /// col 按 Unicode 字符计而非字节。
    #[test]
    fn insert_end_position_points_at_insertion_tail() {
        // 多行插入："x\ny\n" 插到原第 2 行前 → 新文本行序 a/x/y/b，尾 \n 已推进
        // → end position = 第 4 行行首（原 b 行），即插入内容末尾之后。
        let (_, l, c) = apply_insert_at_line("a\nb\n", 2, "x\ny\n").unwrap();
        assert_eq!((l, c), (4, 1));
        // CRLF 文件：插入 "c\n" 后尾 = 新第 3 行行首（原 b 行）；行界按 \n 计，
        // 行中 \r 不产生额外行号偏移。
        let (_, l, c) = apply_insert_at_line("a\r\nb\r\n", 2, "c\n").unwrap();
        assert_eq!((l, c), (3, 1));
        // col 按 Unicode 标量字符计而非字节："çé" 4 字节 = 2 字符。
        assert_eq!(end_line_col("a\nçéb", "a\nçé".len()), (2, 3));
    }

    #[test]
    fn insert_out_of_bounds_rejected() {
        let err = apply_insert_at_line("a\nb\n", 4, "x\n").unwrap_err();
        assert!(err.to_string().contains("out of bounds"), "{err}");
        assert!(apply_insert_at_line("a\n", 0, "x\n").is_err());
    }

    #[test]
    fn insert_at_line_follows_crlf_host_line_endings() {
        // 杠精 F5：CRLF 宿主 → 插入行（含缺尾补齐）用 \r\n，文件保持纯 CRLF。
        let (out, _, _) = apply_insert_at_line("a\r\nb\r\n", 2, "c").unwrap();
        assert_eq!(out, "a\r\nc\r\nb\r\n");
        // 内容自带 \n / \r\n 一律归一到宿主行尾（防 \r\r\n 与 mixed）。
        let (out, _, _) = apply_insert_at_line("a\r\nb\r\n", 1, "x\ny\r\n").unwrap();
        assert_eq!(out, "x\r\ny\r\na\r\nb\r\n");
        // LF 宿主行为对称：内容自带 \r\n 折平为 \n。
        let (out, _, _) = apply_insert_at_line("a\nb\n", 1, "x\r\n").unwrap();
        assert_eq!(out, "x\na\nb\n");
    }

    /// bd serena-rust-yo16（处置 A，↖ mirror: ls_utils.py@13ac8c5b past-EOF 分支
    /// "insert at end, adding the missing newline"）：追加到末行无终止符的宿主时补一行
    /// 宿主行尾分隔，内容起于新行——旧融合形态 `ax\n`（内容融进末行 + end (2,1)
    /// 自相矛盾）废除；带尾换行宿主与普通插入分支零变化。
    #[test]
    fn insert_past_eof_appends_on_new_line_when_host_has_no_trailing_newline() {
        // LF 宿主无尾换行：补 \n 分隔 → `a\nx\n`（旧: `ax\n` 融合）。
        let (out, l, c) = apply_insert_at_line("a", 2, "x").unwrap();
        assert_eq!(out, "a\nx\n");
        assert_eq!((l, c), (3, 1));
        // 多行宿主末行无终止符同型。
        let (out, _, _) = apply_insert_at_line("a\nb", 3, "x").unwrap();
        assert_eq!(out, "a\nb\nx\n");
        // content 已以宿主行尾开头 = 自带分隔，不重复补（ct/recipe EOF 追加的
        // prepend-sep 范式输出保持逐字节不变，防双空行）。
        let (out, _, _) = apply_insert_at_line("a", 2, "\nx").unwrap();
        assert_eq!(out, "a\nx\n");
        // 带尾换行宿主（phantom 空行前插入）既有行为零变化，
        // 与无尾换行分支形态收敛一致（同样 `a\nx\n`）。
        let (out, l, c) = apply_insert_at_line("a\n", 2, "x").unwrap();
        assert_eq!(out, "a\nx\n");
        assert_eq!((l, c), (3, 1));
        // CRLF 宿主（bd F5 范式）：分隔符 = \r\n，文件保持纯 CRLF。
        let (out, l, c) = apply_insert_at_line("a\r\nb", 3, "x").unwrap();
        assert_eq!(out, "a\r\nb\r\nx\r\n");
        assert_eq!((l, c), (4, 1));
    }

    #[test]
    fn delete_removes_inclusive_range() {
        assert_eq!(apply_delete_lines("1\n2\n3\n", 2, 2).unwrap(), "1\n3\n");
        assert_eq!(apply_delete_lines("1\n2\n3\n", 1, 3).unwrap(), "");
        // 末行无尾换行也能删干净。
        assert_eq!(apply_delete_lines("1\n2", 2, 2).unwrap(), "1\n");
    }

    #[test]
    fn delete_out_of_bounds_rejected() {
        assert!(
            apply_delete_lines("1\n2\n", 2, 3)
                .unwrap_err()
                .to_string()
                .contains("out of bounds")
        );
        // 杠精 07u5-7：start>end 文案 = 顺序错，不再误报越界。
        assert!(
            apply_delete_lines("1\n2\n", 2, 1)
                .unwrap_err()
                .to_string()
                .contains("wrong order")
        );
        assert!(
            apply_delete_lines("1\n2\n", 0, 1)
                .unwrap_err()
                .to_string()
                .contains("out of bounds")
        );
    }

    #[test]
    fn replace_swaps_range() {
        assert_eq!(
            apply_replace_lines("1\n2\n3\n", 2, 2, "two").unwrap(),
            "1\ntwo\n3\n"
        );
        assert_eq!(
            apply_replace_lines("1\n2\n3\n", 1, 3, "x\ny\n").unwrap(),
            "x\ny\n"
        );
    }

    #[test]
    fn replace_out_of_bounds_rejected() {
        assert!(apply_replace_lines("1\n", 1, 2, "x\n").is_err());
    }

    /// bd serena-rust-yim0：replace-lines 行尾跟随宿主主导行尾（与 insert F5 同类漂移）。
    #[test]
    fn replace_lines_follows_crlf_host_line_endings() {
        // CRLF 宿主：替换内容（含缺尾补齐）用 \r\n，文件保持纯 CRLF。
        assert_eq!(
            apply_replace_lines("1\r\n2\r\n3\r\n", 2, 2, "two").unwrap(),
            "1\r\ntwo\r\n3\r\n"
        );
        // 内容自带 \n / \r\n 一律归一到宿主行尾（防 \r\r\n 与 mixed）。
        assert_eq!(
            apply_replace_lines("1\r\n2\r\n3\r\n", 1, 3, "x\ny\r\n").unwrap(),
            "x\r\ny\r\n"
        );
        // LF 宿主行为对称：内容自带 \r\n 折平为 \n。
        assert_eq!(
            apply_replace_lines("1\n2\n", 1, 1, "x\r\n").unwrap(),
            "x\n2\n"
        );
    }

    /// bd serena-rust-yim0：删除只拼接既有字节、不产新行尾——CRLF 宿主删除后仍纯 CRLF。
    #[test]
    fn delete_lines_preserves_crlf_host_bytes() {
        assert_eq!(
            apply_delete_lines("1\r\n2\r\n3\r\n", 2, 2).unwrap(),
            "1\r\n3\r\n"
        );
        // 删到 EOF：余下前缀字节原样保留。
        assert_eq!(
            apply_delete_lines("1\r\n2\r\n3\r\n", 2, 3).unwrap(),
            "1\r\n"
        );
    }

    #[test]
    fn hash_mismatch_rejects_write() {
        let path = Path::new("demo.cpp");
        verify_hash(None, "anything", path).unwrap(); // 不传 hash = 跳过对账
        let good = crate::content_hash("int a = 1;\n");
        verify_hash(Some(&good), "int a = 1;\n", path).unwrap();
        let err = verify_hash(Some(&good), "int a = 2;\n", path).unwrap_err();
        assert!(
            matches!(err, EditError::WriteConflict { .. }),
            "hash 失配必须拒写，实际: {err}"
        );
    }

    /// bd serena-rust-pz4q：old_text 在符号体内多处命中必须拒改（静默改首处盲测实锤）；
    /// 单命中照旧可替换，零命中保持 WRITE_CONFLICT（bd i4j 语义不变）。
    #[test]
    fn multi_hit_needle_rejected_single_hit_ok() {
        let path = Path::new("calc.py");
        let text = "def divide(x, y):\n    \"\"\"uses x - y.\"\"\"\n    return x - y\n";
        let range = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(2, 16),
        };
        let err = locate_in_range(path, text, range, "divide", "x - y", OffsetEncoding::Utf16)
            .unwrap_err();
        let EditError::BadArgs { detail } = &err else {
            panic!("多命中必须 BadArgs 拒改: {err:?}")
        };
        assert!(detail.contains("2 times"), "detail 必须含命中数: {detail}");

        let text1 = "def divide(x, y):\n    return x - y\n";
        let range1 = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(1, 16),
        };
        let (lo, hi) = locate_in_range(
            path,
            text1,
            range1,
            "divide",
            "x - y",
            OffsetEncoding::Utf16,
        )
        .unwrap();
        assert_eq!(&text1[lo..hi], "x - y");

        let err0 = locate_in_range(
            path,
            text1,
            range1,
            "divide",
            "x * y",
            OffsetEncoding::Utf16,
        )
        .unwrap_err();
        assert!(
            matches!(err0, EditError::WriteConflict { .. }),
            "零命中语义不变: {err0:?}"
        );
    }

    /// bd serena-rust-pz4q rework：pyright 函数 range 在语句末尾截断（不含行尾注释），
    /// 同行注释里的第二处命中必须计入统计域（匹配/统计域扩到 range 首尾行整行）。
    #[test]
    fn same_line_hit_in_trailing_comment_counts() {
        let path = Path::new("twofx.py");
        // range 照 pyright 实测形态：end (1,16) = `    return a - 1` 语句末尾，注释在 range 外。
        let text = "def helper(a):\n    return a - 1  # two hits mention a - 1\n";
        let range = lsp_types::Range {
            start: Position::new(0, 1),
            end: Position::new(1, 16),
        };
        let err = locate_in_range(path, text, range, "helper", "a - 1", OffsetEncoding::Utf16)
            .unwrap_err();
        let EditError::BadArgs { detail } = &err else {
            panic!("行尾注释中的第二处命中必须计入: {err:?}")
        };
        assert!(detail.contains("2 times"), "detail 必须含命中数: {detail}");

        // 对照：唯一命中在语句内（注释无同词）→ 单命中照旧返回语句内切片。
        let text1 = "def helper(a):\n    return a - 1  # halve it\n";
        let (lo, hi) =
            locate_in_range(path, text1, range, "helper", "a - 1", OffsetEncoding::Utf16).unwrap();
        assert_eq!(&text1[lo..hi], "a - 1");
    }

    // ============ bd serena-rust-scyg（GH#11）· serena-rust-5n5z（GH#7①）============

    /// S1①：CRLF 宿主 + LF 拼的 needle 必须命中（GH#11 现象 2：此前必报
    /// WRITE_CONFLICT，agent 误走重读/退避路径）。
    #[test]
    fn needle_matches_crlf_host_with_lf_needle() {
        let path = Path::new("crlf_host.py");
        let text = "def f():\r\n    return x - y\r\n";
        let range = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(1, 16),
        };
        let (lo, hi) = locate_in_range(
            path,
            text,
            range,
            "f",
            "return x - y",
            OffsetEncoding::Utf16,
        )
        .unwrap();
        // 命中的必须是宿主原始字节切片（含 \r），替换时整段换掉。
        assert_eq!(&text[lo..hi], "return x - y");
        // 跨行 needle：命中区间必须含宿主原始 \r\n（否则替换后残留半个行尾）。
        let text2 = "def f():\r\n    x = 1\r\n    return x\r\n";
        let range2 = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(2, 12),
        };
        let (lo2, hi2) = locate_in_range(
            path,
            text2,
            range2,
            "f",
            "x = 1\n    return x",
            OffsetEncoding::Utf16,
        )
        .unwrap();
        assert_eq!(&text2[lo2..hi2], "x = 1\r\n    return x");
    }

    /// S1②：LF 宿主 + CRLF 拼的 needle 同样命中（归一是双侧的：needle 侧的 \r\n
    /// 也折成 \n，否则反向仍打不中）。
    #[test]
    fn needle_matches_lf_host_with_crlf_needle() {
        let path = Path::new("lf_host.py");
        let text = "def f():\n    x = 1\n    return x\n";
        let range = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(2, 12),
        };
        let (lo, hi) = locate_in_range(
            path,
            text,
            range,
            "f",
            "x = 1\r\n    return x",
            OffsetEncoding::Utf16,
        )
        .unwrap();
        assert_eq!(&text[lo..hi], "x = 1\n    return x");
    }

    /// S1③：归一后才暴露的多命中仍拒改——计数与匹配必须同口径，否则「归一后 2 处
    /// 命中」会被漏计放行（改错处）。
    #[test]
    fn needle_multi_hit_after_normalization_still_rejected() {
        let path = Path::new("twohit.py");
        // 同一段两行文本出现两次：第一次 CRLF、第二次 LF。原始字节口径 needle
        // （含 \n）只命中 LF 那 1 处；归一口径命中 2 处 → 必须按 2 处拒改。
        let text = "x = 1\r\ny = 2\r\nx = 1\ny = 2\n";
        let range = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(3, 5),
        };
        let err = locate_in_range(
            path,
            text,
            range,
            "f",
            "x = 1\ny = 2",
            OffsetEncoding::Utf16,
        )
        .unwrap_err();
        let EditError::BadArgs { detail } = &err else {
            panic!("归一后多命中必须 BadArgs 拒改: {err:?}")
        };
        assert!(
            detail.contains("2 times"),
            "detail 必须含归一后命中数: {detail}"
        );
    }

    /// S2④：miss 分支两类 message 必须可区分——「行尾/缩进形态不匹配」（文件没变，
    /// 是 needle 形态错）与「盘上内容真变了（并发写）」分开报，agent 才能走对修复路径。
    #[test]
    fn needle_miss_messages_distinguish_layout_vs_concurrent_change() {
        let path = Path::new("miss.py");
        let range = lsp_types::Range {
            start: Position::new(0, 0),
            end: Position::new(2, 12),
        };
        let text = "def f():\n    x = 1\n    return x\n";
        // (a) 行内容对得上、缩进形态不同（tab vs 4 空格）→ 形态不匹配（文件未并发变更）。
        let err = locate_in_range(
            path,
            text,
            range,
            "f",
            "def f():\n\tx = 1\n    return x",
            OffsetEncoding::Utf16,
        )
        .unwrap_err();
        let EditError::WriteConflict { reason, .. } = &err else {
            panic!("miss 仍走 WriteConflict（不新增 wire 码）: {err:?}")
        };
        assert!(
            reason.contains("whitespace/line layout") && !reason.contains("concurrent write"),
            "形态不匹配文案必须与并发变更区分: {reason}"
        );
        // (b) 内容确实不在盘上 → 并发写文案。
        let err2 = locate_in_range(
            path,
            text,
            range,
            "f",
            "return z - q",
            OffsetEncoding::Utf16,
        )
        .unwrap_err();
        let EditError::WriteConflict {
            reason: reason2, ..
        } = &err2
        else {
            panic!("miss 仍走 WriteConflict: {err2:?}")
        };
        assert!(
            reason2.contains("concurrent write"),
            "真并发文案必须可区分: {reason2}"
        );
        assert_ne!(reason, reason2, "两类 message 必须不同");
    }

    /// S3⑤ / S4：insert-text 行尾跟随宿主主导行尾 + 不与宿主后续内容连行
    /// （GH#7①：注释行连行吞后续 token = 零编译错纯丢语义）。
    #[test]
    fn insert_text_follows_host_eol_and_does_not_join_line() {
        // CRLF 宿主：插入内容行尾跟随宿主（LF → CRLF），缺尾换行且宿主后续内容不另起
        // 一行时补宿主行尾——不与宿主后续 token 连行。
        let out = prepare_insert_text(
            "// note\n// note2",
            "\r\n",
            "    ",
            true,
            "}\r\n",
            "int after = 1;\r\n",
        );
        assert_eq!(out, "// note\r\n    // note2\r\n");
        // 纯 CRLF：不得混入裸 LF。
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "mixed 行尾: {out:?}"
        );
        // LF 宿主：内容自带 \r\n 折平为 \n（防 \r\r\n）。
        let out = prepare_insert_text("// a\r\n// b", "\n", "    ", true, "}\n", "x;\n");
        assert_eq!(out, "// a\n    // b\n");
        // 头换行：宿主前文未收行（插入块会粘在前一行代码上）→ 补头换行使插入块独占一行。
        let out = prepare_insert_text("// tail", "\n", "", true, "int x = 1;", "\nint y = 2;\n");
        assert_eq!(out, "\n// tail");
        // 行内续写（内容以空白开头）= 调用方明示接在当前行 → 不动行结构（既有语义）。
        let out = prepare_insert_text(" // tail", "\n", "", true, "int x = 1;", "\nint y = 2;\n");
        assert_eq!(out, " // tail");
    }

    /// S4⑥：既有 `auto_indent_text` 缩进行为不变（第 2..n 行按 host 缩进补齐，
    /// 首行原样，已带缩进/空行不动）——本次改动只加行尾归一，不动缩进语义。
    #[test]
    fn auto_indent_behavior_unchanged() {
        // 首行原样（它接在插入点所在行），第 2..n 行按 host 缩进补齐。
        assert_eq!(auto_indent_text("a\nb", "    "), "a\n    b");
        // 已带 host 缩进的行不重复缩进；更深缩进不动。
        assert_eq!(auto_indent_text("a\n    b", "    "), "a\n    b");
        assert_eq!(auto_indent_text("a\n        b", "    "), "a\n        b");
        // 空行不动。
        assert_eq!(auto_indent_text("a\n\nb", "    "), "a\n\n    b");
        // host 无缩进时原样返回。
        assert_eq!(auto_indent_text("a\nb", ""), "a\nb");
    }

    // ============ fuzzy-edit（bd serena-rust-294o）============

    /// L1 精确唯一命中：逐字节替换，行内部分命中只换命中切片。
    #[test]
    fn fuzzy_edit_unique_exact_hit_replaces() {
        let text = "fn a() {\n    alpha();\n}\nfn b() {\n    beta();\n}\n";
        let (out, n) =
            apply_fuzzy_edit("f.rs", text, "alpha();", "gamma();", false, false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "fn a() {\n    gamma();\n}\nfn b() {\n    beta();\n}\n");
    }

    /// 精确多命中：拒改 + 候选清单（1-based 行:列 + 行文本）；replace_all 放行并计数。
    #[test]
    fn fuzzy_edit_multi_hit_rejected_with_candidates_replace_all_counts() {
        let text = "let x = 1;\nfn a() { debug(x); }\nfn b() { debug(x); }\n";
        let err = apply_fuzzy_edit("f.rs", text, "debug(x);", "", false, false).unwrap_err();
        let EditError::BadArgs { detail } = &err else {
            panic!("多命中必须 BadArgs 拒改: {err:?}")
        };
        assert!(detail.contains("2 times"), "detail 必须含命中数: {detail}");
        assert!(detail.contains("2:10"), "候选必须含行:列: {detail}");
        assert!(detail.contains("3:10"), "候选必须含两处: {detail}");
        assert!(
            detail.contains("replace_all"),
            "话术必须指路 replace_all: {detail}"
        );
        // 空串 new = 删除命中片段（omp 语义合法）。
        let (out, n) =
            apply_fuzzy_edit("f.rs", text, "debug(x);", "trace(x);", true, false).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            out,
            "let x = 1;\nfn a() { trace(x); }\nfn b() { trace(x); }\n"
        );
    }

    /// 零命中：拒改（WRITE_CONFLICT 家族，i4j 重读重试语义）+ 空白归一最近候选
    /// 含相似度（1/2 = 窗内两行只有一行对上）。
    #[test]
    fn fuzzy_edit_zero_hit_reports_nearest_candidate() {
        let text = "fn a() {\n    alpha(1);\n    beta(2);\n}\n";
        let err = apply_fuzzy_edit("f.rs", text, "alpha(3);\n    beta(2);", "x", false, false)
            .unwrap_err();
        let EditError::WriteConflict { path, reason } = &err else {
            panic!("零命中必须 WriteConflict 拒改: {err:?}")
        };
        assert_eq!(path, "f.rs");
        assert!(reason.contains("closest"), "必须给最近候选: {reason}");
        assert!(reason.contains("lines 2..3"), "候选必须含行区间: {reason}");
        assert!(reason.contains("1 of 2 lines"), "必须含相似度: {reason}");
    }

    /// 模糊层：needle 缩进/行尾空白与宿主不同 → 命中；替换内容按宿主缩进落位。
    /// 落位规则 = 基座对齐 + 相对层级保留（delta 语义）：needle 里 beta 比 alpha
    /// 深 4 格，输出保持深 4 格（host 基座 8 + 4）——needle 的内部结构是调用方
    /// 意图，模糊层只修正基座；「均匀丢基座缩进」的还原场景逐字节复原。
    #[test]
    fn fuzzy_edit_reindents_replacement_to_host_indent() {
        let text = "def f():\n    if x:\n        alpha = 1\n        beta = 2\n";
        let old = "alpha = 1\n    beta = 2\n";
        let new = "alpha = 10\n    beta = 20\n";
        let (out, n) = apply_fuzzy_edit("f.py", text, old, new, false, false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            out,
            "def f():\n    if x:\n        alpha = 10\n            beta = 20\n"
        );
        // 对照：needle/new 同为顶格同层（均匀丢缩进形态）→ 整块还原 host 缩进。
        let old_flat = "alpha = 1\nbeta = 2\n";
        let new_flat = "alpha = 10\nbeta = 20\n";
        let (out2, n2) = apply_fuzzy_edit("f.py", text, old_flat, new_flat, false, false).unwrap();
        assert_eq!(n2, 1);
        assert_eq!(
            out2,
            "def f():\n    if x:\n        alpha = 10\n        beta = 20\n"
        );
    }

    /// 模糊层对空行不敏感（trim+丢空行，与 lines_layout_match 同 canonical）：
    /// needle 无空行、宿主有空行照样命中；替换 span 整行替换且不吞宿主换行。
    #[test]
    fn fuzzy_edit_matches_across_blank_line_differences() {
        let text = "a = 1\n\nb = 2\nc = 3\n";
        let old = "a = 1\nb = 2\n";
        let (out, n) = apply_fuzzy_edit("f.py", text, old, "a = 0\nb = 0\n", false, false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "a = 0\nb = 0\nc = 3\n");
    }

    /// 模糊层多命中同样拒改（候选按窗首行标注，whitespace-normalized 措辞区分层）。
    #[test]
    fn fuzzy_edit_fuzzy_multi_hit_rejected() {
        let text = "fn a():\n    alpha = 1\n    beta = 2\n\nfn b():\n    alpha = 1\n    beta = 2\n";
        let err =
            apply_fuzzy_edit("f.py", text, "alpha = 1\nbeta = 2\n", "x", false, false).unwrap_err();
        let EditError::BadArgs { detail } = &err else {
            panic!("模糊多命中必须 BadArgs 拒改: {err:?}")
        };
        assert!(detail.contains("2 times"), "{detail}");
        assert!(detail.contains("whitespace-normalized"), "{detail}");
    }

    /// CRLF 双向：LF needle 命中 CRLF 宿主（精确层），写入侧归一宿主主导行尾
    /// 文件保持纯 CRLF；模糊层同（GH#11 归一口径 + dominant_eol）。
    #[test]
    fn fuzzy_edit_crlf_host_lf_needle_writes_pure_crlf() {
        let text = "int a = 1;\r\nint b = 2;\r\n";
        let (out, n) =
            apply_fuzzy_edit("f.c", text, "int b = 2;\n", "int b = 9;\n", false, false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(out, "int a = 1;\r\nint b = 9;\r\n");
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "mixed 行尾: {out:?}"
        );
        let text2 = "def f():\r\n    if x:\r\n        alpha = 1\r\n        beta = 2\r\n";
        let (out2, n2) = apply_fuzzy_edit(
            "f2.py",
            text2,
            "alpha = 1\nbeta = 2\n",
            "alpha = 10\nbeta = 20\n",
            false,
            false,
        )
        .unwrap();
        assert_eq!(n2, 1);
        assert_eq!(
            out2,
            "def f():\r\n    if x:\r\n        alpha = 10\r\n        beta = 20\r\n"
        );
    }

    /// --exact：关模糊层——空白差异形态直接拒改；同一 needle 开模糊层则命中。
    #[test]
    fn fuzzy_edit_exact_flag_disables_fuzzy_layer() {
        let text = "def f():\n    alpha = 1\n    beta = 2\n";
        let err =
            apply_fuzzy_edit("f.py", text, "alpha = 1\nbeta = 2\n", "x", false, true).unwrap_err();
        assert!(
            matches!(err, EditError::WriteConflict { .. }),
            "exact=true 模糊层关闭必须拒改: {err:?}"
        );
        let (_, n) =
            apply_fuzzy_edit("f.py", text, "alpha = 1\nbeta = 2\n", "x", false, false).unwrap();
        assert_eq!(n, 1);
    }

    /// 纯空白 old_string = 参数错（无语义可寻址）；replace_all 开着但零命中仍拒改。
    #[test]
    fn fuzzy_edit_blank_old_and_zero_hit_all_rejected() {
        let err = apply_fuzzy_edit("f.rs", "a\n", "\n\n", "x", false, false).unwrap_err();
        assert!(
            matches!(err, EditError::BadArgs { .. }),
            "纯空白 old_string 必须参数错: {err:?}"
        );
        let err = apply_fuzzy_edit("f.rs", "a\nb\n", "zzz", "x", true, false).unwrap_err();
        assert!(
            matches!(err, EditError::WriteConflict { .. }),
            "replace_all 零命中仍拒改（不是静默 0 改）: {err:?}"
        );
    }

    /// WRITE_TOOLS 登记 = dry-run 预览 / WAL undo / expected_version 守卫 / 写后诊断
    /// 四件白得件的共同开关——漏登记则四件全部静默失效。
    #[test]
    fn fuzzy_edit_registered_as_write_tool() {
        assert!(crate::undo::WRITE_TOOLS.contains(&"fuzzy-edit"));
    }
}
