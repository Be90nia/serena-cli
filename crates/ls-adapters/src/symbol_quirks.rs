//! per-LS 符号归一 quirk（上游对拍采纳 W3b 批，bd 69e batchA/B/C 五门）。
//!
//! 上游在 solidlsp 符号构建层（`ls.py` `_build_document_symbols_from_raw_symbols`
//! 逐符号调 `_normalize_symbol_name`）做 per-LS 修正；我方对应出口 = supervisor 的
//! documentSymbol 平面化/寻址路径，经 [`normalize_symbol_name`] /
//! [`fix_fortls_selection_ranges`] 按 `LanguageId` 分派（纯函数，supervisor 直调，
//! 不经 adapter trait——五门中四门是 T0 无 adapter 实例）。
//!
//! 覆盖（各带上游行号锚 + 单测）：
//! - erlang：`name/arity` 的 `/` → `#`（`/` 是 Serena name-path 分隔符，保留则符号
//!   永不可寻址）↖ mirror erlang_language_server.py@7a296833 `ARITY_SEPARATOR` L23、
//!   `_normalize_symbol_name` L79（无条件，不分 kind）。
//! - lua：`M.foo`/`mod:fn` → 末段（Function/Method）↖ mirror lua_ls.py@7a296833
//!   `_normalize_symbol_name` L207-220。
//! - swift：剥函数名 `(` 后缀（Function/Method/Constructor）↖ mirror
//!   sourcekit_lsp.py@7a296833 `_normalize_symbol_name` L63-77。
//! - nextflow：声明关键字前缀剥离（复用 [`crate::nextflow::strip_symbol_prefix`]，
//!   ↖ mirror nextflow_language_server.py `_normalize_symbol_name`）。
//! - fortran：fortls selectionRange 行首 bug 修正 ↖ mirror
//!   fortran_language_server.py@7a296833 `_fix_fortls_selection_range` L48-160 +
//!   `_build_document_symbols_from_raw_symbols` 覆写（cache fingerprint v2）。
//! - typescript：const/let/var 声明 range 起点/终点不对称修正（递归全树）↖ mirror
//!   typescript_language_server.py@fe17776f（#1956）。
//! - jedi：装饰器并入装饰函数/类的 range 起点 ↖ mirror jedi_server.py@b393cbc7 +
//!   @fd473197。
//! - nixd：binding range 扩过尾分号（原子注释扫描 + UTF-16 换算）↖ mirror
//!   nixd_ls.py@09b14b9b（#2257）。
//! - 统一分派入口 [`fix_symbol_ranges`]（W3 wave4 A2 交付；消费侧接线归 B5，
//!   必须落在 documentSymbol 缓存写入之前——↖ mirror 上游 build 钩子同约束）。

use lsp_types::{DocumentSymbol, SymbolKind};

/// documentSymbol 名字归一（per-LS quirk 分派；未覆盖语言恒等返回原样）。
///
/// `lang` = 内部语言名（`Session::language_id()` 形态，如 "erlang"）。
pub fn normalize_symbol_name(lang: &str, name: &str, kind: SymbolKind) -> String {
    match lang {
        // ↖ mirror: `symbol["name"].replace("/", ARITY_SEPARATOR)`，ARITY_SEPARATOR
        // = "#"（erlang_language_server.py@7a296833 L23/L79；无条件）。
        "erlang" => name.replace('/', "#"),
        // ↖ mirror: lua_ls.py@7a296833 L207-220（Function/Method 限定；"." 优先于 ":"）。
        "lua" => {
            if !matches!(kind, SymbolKind::FUNCTION | SymbolKind::METHOD) {
                return name.to_string();
            }
            if let Some(pos) = name.rfind('.') {
                return name[pos + 1..].to_string();
            }
            if let Some(pos) = name.rfind(':') {
                return name[pos + 1..].to_string();
            }
            name.to_string()
        }
        // ↖ mirror: sourcekit_lsp.py@7a296833 L63-77（Function/Method/Constructor
        // 限定；首个 "(" 起剥除并去尾空白）。
        "swift" => {
            if !matches!(
                kind,
                SymbolKind::FUNCTION | SymbolKind::METHOD | SymbolKind::CONSTRUCTOR
            ) {
                return name.to_string();
            }
            match name.split_once('(') {
                Some((head, _)) => head.trim_end().to_string(),
                None => name.to_string(),
            }
        }
        // ↖ mirror: nextflow `_normalize_symbol_name` / `_SYMBOL_NAME_PREFIXES`
        //（"process GREET" → "GREET"；实现与单测在 nextflow.rs，此处分派）。
        "nextflow" => crate::nextflow::strip_symbol_prefix(name).to_string(),
        _ => name.to_string(),
    }
}

/// Fortran 构造行的标识符解析结果（行内 byte 偏移 + 长度）。
fn fortran_identifier_at(line: &str) -> Option<(usize, usize)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if !first.is_ascii_alphabetic() && first != '_' {
        return None;
    }
    let word_end = trimmed
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(trimmed.len());
    let keyword = &trimmed[..word_end];

    // 识别顺序 = 上游正则尝试序：type → 标准关键字 → submodule。
    // origin 一律 = 段在原行的绝对起点（tail 后缀链：line.len() - seg.len()），
    // identifier_at_offset 内部再吃段内前导空白。
    let rest = &trimmed[word_end..];
    if keyword.eq_ignore_ascii_case("type") {
        // ↖ mirror type_pattern `^\s*type\s*(?:,.*?)?\s*(?:::)?\s*([a-zA-Z_]\w*)`：
        // 惰性 `,*?` 短匹配使上游在带 `,` 修饰时取 `,` 后第一个标识符（含
        // "extends"/"parameter" 等修饰词——上游注释声称取真名但正则实取首词，
        // mirror 保留同语义）；无 `,` 时跳过可选 `::` 取标识符。
        let after = rest.trim_start();
        if let Some(stripped) = after.strip_prefix(',') {
            return identifier_at_offset(stripped, line.len() - stripped.len());
        }
        let after2 = after.strip_prefix("::").unwrap_or(after);
        identifier_at_offset(after2, line.len() - after2.len())
    } else if matches!(
        keyword.to_ascii_lowercase().as_str(),
        "function" | "subroutine" | "module" | "program" | "interface"
    ) {
        // ↖ mirror standard_pattern：关键字 + `\s+` + 标识符（无空白 = 不匹配）。
        let after = rest.trim_start();
        if after.len() == rest.len() {
            return None; // `\s+` 要求至少一个空白
        }
        identifier_at_offset(after, line.len() - after.len())
    } else if keyword.eq_ignore_ascii_case("submodule") {
        // ↖ mirror submodule_pattern `^\s*submodule\s*\([^)]+\)\s+([a-zA-Z_]\w*)`。
        let after = rest.trim_start();
        let after = after.strip_prefix('(')?;
        let close = after.find(')')?;
        let tail = after[close + 1..].trim_start();
        identifier_at_offset(tail, line.len() - tail.len())
    } else {
        None
    }
}

/// 在 `s` 起始处解析 `[a-zA-Z_]\w*`，偏移换算基于 `origin`（s 在原行内的起点）。
fn identifier_at_offset(s: &str, origin: usize) -> Option<(usize, usize)> {
    let trimmed = s.trim_start();
    let lead = s.len() - trimmed.len();
    let end = trimmed
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(trimmed.len());
    if end == 0 {
        return None;
    }
    let first = trimmed[..1].chars().next()?;
    if !first.is_ascii_alphabetic() && first != '_' {
        return None;
    }
    Some((origin + lead, end))
}

/// 修正 fortls 的 selectionRange 行首 bug（递归全树）。
///
/// ↖ mirror: fortran_language_server.py@7a296833 `_build_document_symbols_from_raw_symbols`
/// 覆写（`fix_symbol_and_children` 递归）+ `_fix_fortls_selection_range`（读
/// selectionRange.start.line 对应源行重解析标识符位置，命中即覆盖；不匹配原样返回）。
/// 上游同步修 `_document_symbols_cache_fingerprint` = v2——我方符号缓存键含文件 mtime，
/// 语义等价无需版本位。
pub fn fix_fortls_selection_ranges(symbols: &mut [DocumentSymbol], content: &str) {
    let lines: Vec<&str> = content.lines().collect();
    for_each_symbol_mut(symbols, &mut |sym| fix_one(sym, &lines));
}

/// 递归遍历骨架（原 fortran `fix_all` 同构范式收编为单一实现，range quirk 共用）。
fn for_each_symbol_mut(symbols: &mut [DocumentSymbol], f: &mut impl FnMut(&mut DocumentSymbol)) {
    for sym in symbols {
        f(sym);
        if let Some(children) = sym.children.as_mut() {
            for_each_symbol_mut(children, f);
        }
    }
}

fn fix_one(sym: &mut DocumentSymbol, lines: &[&str]) {
    let start_line = sym.selection_range.start.line as usize;
    if let Some(line) = lines.get(start_line)
        && let Some((off, len)) = fortran_identifier_at(line)
    {
        sym.selection_range.start.character = char_column(line, off);
        sym.selection_range.end.character = char_column(line, off) + len as u32;
    }
    // children 递归由 [`for_each_symbol_mut`] 统一承担，此处不再自递归。
}

/// byte 偏移 → UTF-16 列（LSP position encoding；Fortran 源码 ASCII 为主，
/// 非 ASCII 行按 utf-16 计与 lsp-core position 编码声明一致）。
fn char_column(line: &str, byte_offset: usize) -> u32 {
    line[..byte_offset]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum()
}

// ---------------------------------------------------------------------------
// W3 wave4 A2：三个符号 range 修正 quirk + 统一分派（纯函数；消费侧接线归 B5，
// 调用必须落在 documentSymbol 缓存写入之前——上游三处均在
// `_build_document_symbols_from_raw_symbols` 内、缓存 fingerprint 同步升版，
// 我方符号缓存键含文件 mtime 语义等价无需版本位）。
// ---------------------------------------------------------------------------

/// 统一分派（supervisor 唯一入口）：按内部语言名派发；未覆盖语言恒等（零行为）。
///
/// `lang` = `resolve_lang_for_file` / `Session::language_id()` 形态。分派键已对拍
/// `ls_registry` 实测（`LanguageId::as_str` + 变体条目/条目 id 显式路由）：
/// - `"typescript"`：.ts/.tsx/.js/.jsx/.mjs/.cjs（EXT_TABLE 全归 TypeScript 门）
/// - `"typescript_ls"` / `"javascript"`：变体条目 id / 显式 override（
///   `LanguageId::from_str_opt` 同门；vtsls 是独立 LS 无此 bug 不在镜内）
/// - `"jedi"`：python 家族变体条目仅 `--lang jedi` 显式路由可达（by-ext .py 恒
///   `"python"` 走 pyright，jedi 专属 bug 不触默认门）
/// - `"nix"`：.nix（`LanguageId::Nix.as_str()`）；`"nixd"`：servers.toml 条目 id
/// - `"fortran"`：既有 fortls selectionRange 修正（复用不重写）
pub fn fix_symbol_ranges(lang: &str, symbols: &mut [DocumentSymbol], content: &str) {
    match lang {
        "typescript" | "typescript_ls" | "javascript" => {
            fix_typescript_declaration_ranges(symbols, content);
        }
        "jedi" => fix_jedi_decorator_ranges(symbols, content),
        "nix" | "nixd" => fix_nixd_binding_ranges(symbols, content),
        "fortran" => fix_fortls_selection_ranges(symbols, content),
        _ => {}
    }
}

/// TS 顶层 const/let/var：range 起点回扩到 `export`/声明关键字，终点扩过尾分号
/// （递归全树）。
///
/// ↖ mirror: typescript_language_server.py@fe17776f（#1956→#1972）
/// `_extend_ts_symbol_range_to_include_leading_keyword` +
/// `_extend_ts_symbol_range_to_include_trailing_semicolon`：tsserver 对
/// const/let/var 声明的 range 从标识符起、止于尾分号之前（function/class 无此不
/// 对称），replace_symbol_body 会丢前缀（`export const` 变 `export const export
/// const` 非法语法却报 OK）或留下双分号。前缀恰为 `\s* [export ]const|let|var \s+`
/// 才回扩（新起点 = 缩进之后）；终点恰在 `;` 之前才 +1。
/// Δ 上游在 build 钩子内同步重建 body——我方 `DocumentSymbol` 无 body 字段，
/// range 即全部语义；上游第 5 轮把分号列改回原始索引是其编辑器按 Python 串索引
/// 取列所致，我方编辑链统一 UTF-16（lsp-core 编码声明），终点列 = UTF-16 列 +1。
/// 幂等：回扩后前缀只剩缩进（不再 fullmatch）；终点越过 `;` 后 `line[end] != ';'`。
pub fn fix_typescript_declaration_ranges(symbols: &mut [DocumentSymbol], content: &str) {
    let lines: Vec<&str> = content.lines().collect();
    let mut cols = Utf16Cols::new(&lines);
    for_each_symbol_mut(symbols, &mut |sym| {
        let sl = sym.range.start.line as usize;
        if let Some(line) = lines.get(sl)
            && let Some(sb) = cols.byte_at(sl, sym.range.start.character)
            && let Some(indent) =
                decl_prefix_indent(&line[..sb], &["export"], &["const", "let", "var"])
        {
            sym.range.start.character = char_column(line, indent);
        }
        let el = sym.range.end.line as usize;
        if let Some(line) = lines.get(el)
            && let Some(eb) = cols.byte_at(el, sym.range.end.character)
            && eb < line.len()
            && line.as_bytes()[eb] == b';'
        {
            sym.range.end.character += 1;
        }
    });
}

/// jedi：把 range 起点前移到首个装饰器行（装饰器不在 range 内会让 insert-before
/// 插到装饰器与定义之间；pyright 本就含装饰器）。递归全树。
///
/// ↖ mirror: jedi_server.py@b393cbc7 + @fd473197（终版按 selectionRange 名字位
/// 匹配、修正落缓存写入之前）：jedi-language-server 的装饰函数/类 range 从
/// def/class 行起。Δ 上游用 Python AST + tokenize 精确定位，我方纯函数读源行重
/// 解析（fortran 先例范式）：selectionRange 必须紧跟 `def`/`class`（含 `async
/// def`）关键字且落在标识符上，装饰器块 = 其上连续 `@` 行（跨括号未闭合的续行、
/// 空行/独立注释行）；找不到 `@` 行不扩展（保守不误扩）。
pub fn fix_jedi_decorator_ranges(symbols: &mut [DocumentSymbol], content: &str) {
    let lines: Vec<&str> = content.lines().collect();
    let mut cols = Utf16Cols::new(&lines);
    for_each_symbol_mut(symbols, &mut |sym| {
        let sl = sym.selection_range.start.line as usize;
        let Some(line) = lines.get(sl) else { return };
        let Some(sb) = cols.byte_at(sl, sym.selection_range.start.character) else {
            return;
        };
        let Some(ch) = line[sb..].chars().next() else {
            return;
        };
        if !(ch.is_alphabetic() || ch == '_') {
            return; // 名字位必须落在标识符上（↖ mirror 上游按名字 token 匹配）
        }
        if decl_prefix_indent(&line[..sb], &["async"], &["def", "class"]).is_none() {
            return;
        }
        let Some(dec) = decorator_block_start(&lines, sl) else {
            return;
        };
        let dec_line = lines[dec];
        let indent = dec_line.len() - dec_line.trim_start().len();
        if (dec as u32) < sym.range.start.line {
            sym.range.start.line = dec as u32;
            sym.range.start.character = char_column(dec_line, indent);
        }
    });
}

/// nixd：binding 的 range 扩到语句尾（含尾分号）。递归全树。
///
/// ↖ mirror: nixd_ls.py@09b14b9b（#2257）：nixd 把 binding 的 range 起点放在属性
/// 路径末段、终点止于 `;` 之前，replace_symbol_body 会删掉尾分号。只扩展 binding
/// ——名字终点到 range 终点之间只有空白/注释再遇 `=`（且非 `==`）；内层表达式
/// （lambda 体、`a + b;` 的尾标识符）不拥有那个 `;`，扩展会让编辑删掉它。
/// 尾匹配用手动扫描实现上游原子组语义（`(?>(?:\s|#[^\n]*|/\*.*?\*/)*)=(?!=)`）：
/// 注释整段消费不回吐，杜绝「注释内的 `=`」假阳性与回溯爆炸——Rust regex 无原子
/// 组，普通正则会原样复刻上游修掉的假阳性。
/// Δ 上游第 5 轮把分号列改回原始索引是其编辑器按 Python 串索引取列；我方编辑链
/// 统一 UTF-16，终点列 = UTF-16 列 +1。幂等：已扩过的终点再查 `line[end] == ';'`
/// 为假（`;;` 连续分号与上游同语义逐个扩）。
pub fn fix_nixd_binding_ranges(symbols: &mut [DocumentSymbol], content: &str) {
    let lines: Vec<&str> = content.lines().collect();
    let mut cols = Utf16Cols::new(&lines);
    for_each_symbol_mut(symbols, &mut |sym| {
        let el = sym.range.end.line as usize;
        if el >= lines.len() || sym.selection_range.end.line > sym.range.end.line {
            return;
        }
        if !is_nix_binding(sym, &lines, &mut cols) {
            return;
        }
        let line = lines[el];
        if let Some(eb) = cols.byte_at(el, sym.range.end.character)
            && eb < line.len()
            && line.as_bytes()[eb] == b';'
        {
            sym.range.end.character += 1;
        }
    });
}

/// binding 判定（↖ mirror `_is_nix_binding`）：nixd 的 selectionRange 覆盖名字
/// 原文（`plain`/`"quoted"`/`${dyn}`），binding = 名字终点到 range 终点之间只有
/// 空白/注释再遇 `=`。看显示名不行——nixd 会剥引号、动态名一律泛化标签。
fn is_nix_binding(sym: &DocumentSymbol, lines: &[&str], cols: &mut Utf16Cols) -> bool {
    let nl = sym.selection_range.end.line as usize;
    let el = sym.range.end.line as usize;
    let Some(name_line) = lines.get(nl) else {
        return false;
    };
    let Some(end_line) = lines.get(el) else {
        return false;
    };
    let Some(nb) = cols.byte_at(nl, sym.selection_range.end.character) else {
        return false;
    };
    let Some(eb) = cols.byte_at(el, sym.range.end.character) else {
        return false;
    };
    let tail = if nl == el {
        if nb > eb {
            return false; // 退化输入按空尾处理（↖ mirror 上游切片得空串同语义）
        }
        name_line[nb..eb].to_string()
    } else {
        let mut t = String::from(&name_line[nb..]);
        for l in &lines[nl + 1..el] {
            t.push('\n');
            t.push_str(l);
        }
        t.push('\n');
        t.push_str(&end_line[..eb]);
        t
    };
    nix_binding_tail(&tail)
}

/// 尾匹配 = 从头连续吞空白/注释后必须恰遇 `=`（下一字符非 `=`，`==` 是比较）。
/// 手动扫描即上游原子组的精确语义：`#` 行注释整段消费（行内 `=` 不外露）、
/// `/*..*/` 块注释必须闭合，线性时间无回溯。
fn nix_binding_tail(tail: &str) -> bool {
    let b = tail.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C => i += 1,
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut j = i + 2;
                i = loop {
                    if j + 1 >= b.len() {
                        return false; // 块注释未闭合（上游 `/\*.*?\*/` 要求终止符）
                    }
                    if b[j] == b'*' && b[j + 1] == b'/' {
                        break j + 2;
                    }
                    j += 1;
                };
            }
            _ => break,
        }
    }
    b.get(i) == Some(&b'=') && b.get(i + 1) != Some(&b'=')
}

/// def/class 行上方的连续装饰器块首行（0-based）；无装饰器 None。候选行依次判：
/// `@` 行即锚；空行/注释行越过（Python 合法出现在装饰器之间）；括号未闭合的
/// 下方块（净开 <0）按多行装饰器续行越过；其余终止（保守不误扩）。
fn decorator_block_start(lines: &[&str], def_line: usize) -> Option<usize> {
    let mut first = None;
    let mut i = def_line;
    while i > 0 {
        let line = lines[i - 1];
        let trimmed = line.trim_start();
        if trimmed.starts_with('@') {
            first = Some(i - 1);
            i -= 1;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i -= 1;
            continue;
        }
        if paren_balance(&lines[i - 1..def_line]) < 0 {
            i -= 1;
            continue;
        }
        break;
    }
    first
}

/// 块内 `(`/`[`/`{` 净开计数（开 - 闭；<0 = 下方有未闭合的闭括号，需向上找开括号）。
fn paren_balance(block: &[&str]) -> i32 {
    let mut n = 0i32;
    for line in block {
        for ch in line.chars() {
            match ch {
                '(' | '[' | '{' => n += 1,
                ')' | ']' | '}' => n -= 1,
                _ => {}
            }
        }
    }
    n
}

/// 行前缀必须恰好是 `\s* [opt \s+]? kw \s+`（↖ mirror 上游正则 fullmatch：
/// typescript `_LEADING_DECL_KEYWORD_RE`；jedi 按名字 token 前锚定）——命中返回
/// 缩进的 byte 长度（回扩新起点 = 缩进之后），否则 None。
fn decl_prefix_indent(prefix: &str, opts: &[&str], kws: &[&str]) -> Option<usize> {
    let indent = prefix.len() - prefix.trim_start().len();
    let mut rest = &prefix[indent..];
    for opt in opts {
        if let Some(after) = rest.strip_prefix(opt) {
            let t = after.trim_start();
            if t.len() == after.len() {
                return None; // `opt` 后必须跟空白，否则整个前缀不成立（`\s+`）
            }
            rest = t;
            break;
        }
    }
    let kw = kws.iter().copied().find(|k| rest.starts_with(*k))?;
    let after = &rest[kw.len()..];
    let tail = after.trim_start();
    if tail.len() == after.len() || !tail.is_empty() {
        return None; // 关键字后 ≥1 空白、且到前缀尾不得再有别的字符（fullmatch）
    }
    Some(indent)
}

/// 单行 UTF-16 单元偏移 ↔ byte 偏移对照表（`units[i]`/`bytes[i]` = 第 i 个 char
/// 的起点偏移，末位 = 行尾）。
struct LineUtf16 {
    units: Vec<u32>,
    bytes: Vec<usize>,
}

/// UTF-16 列 → 行内 byte 偏移的按行缓存换算器（[`char_column`] 的逆）。每符号查
/// 2-3 次，长行（压缩成单行的生成文件）逐符号重建表是上游实锤的 O(n²)
/// （↖ mirror: nixd_ls.py@09b14b9b `_utf16_offsets` 缓存）——按行建表一次、
/// 全树复用，调用结束随本结构丢弃。
struct Utf16Cols<'a> {
    lines: &'a [&'a str],
    tables: Vec<Option<LineUtf16>>,
}

impl<'a> Utf16Cols<'a> {
    fn new(lines: &'a [&'a str]) -> Self {
        Self {
            lines,
            tables: (0..lines.len()).map(|_| None).collect(),
        }
    }

    /// UTF-16 列 → byte 偏移。列越界 clamp 到行尾；列落在增补平面字符中间取其后
    /// （↖ mirror `_utf16_column_to_index` "rounds to after it" 同语义）。
    fn byte_at(&mut self, line_idx: usize, col: u32) -> Option<usize> {
        let line = *self.lines.get(line_idx)?;
        let table = self.tables[line_idx].get_or_insert_with(|| {
            let mut units = Vec::with_capacity(line.len() + 1);
            let mut bytes = Vec::with_capacity(line.len() + 1);
            let mut u = 0u32;
            let mut b = 0usize;
            for ch in line.chars() {
                units.push(u);
                bytes.push(b);
                u += ch.len_utf16() as u32;
                b += ch.len_utf8();
            }
            units.push(u);
            bytes.push(b);
            LineUtf16 { units, bytes }
        });
        let idx = table.units.partition_point(|&x| x < col);
        Some(table.bytes[idx.min(table.units.len() - 1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erlang_replaces_arity_slash() {
        // ↖ mirror erlang_language_server.py@7a296833 L79（无条件，不分 kind）。
        assert_eq!(
            normalize_symbol_name("erlang", "create_user/2", SymbolKind::FUNCTION),
            "create_user#2"
        );
        assert_eq!(
            normalize_symbol_name("erlang", "t()/2", SymbolKind::TYPE_PARAMETER),
            "t()#2"
        );
        assert_eq!(
            normalize_symbol_name("erlang", "plain", SymbolKind::MODULE),
            "plain"
        );
    }

    #[test]
    fn lua_strips_module_prefix_for_functions_only() {
        let f = SymbolKind::FUNCTION;
        let m = SymbolKind::METHOD;
        let v = SymbolKind::VARIABLE;
        // ↖ mirror lua_ls.py@7a296833 L207-220。
        assert_eq!(normalize_symbol_name("lua", "M.foo", f), "foo");
        assert_eq!(normalize_symbol_name("lua", "a.b.c", m), "c");
        assert_eq!(normalize_symbol_name("lua", "mod:fn", f), "fn");
        // 末段语义："." 优先（↖ mirror if "." in original 分支在前——"x.y:z" 实返
        // "y:z"，上游同）。
        assert_eq!(normalize_symbol_name("lua", "x.y:z", f), "y:z");
        // 非 Function/Method 原样。
        assert_eq!(normalize_symbol_name("lua", "M.foo", v), "M.foo");
        // 无分隔符原样。
        assert_eq!(normalize_symbol_name("lua", "plain", f), "plain");
    }

    #[test]
    fn swift_strips_paren_suffix_for_callables_only() {
        let f = SymbolKind::FUNCTION;
        let c = SymbolKind::CONSTRUCTOR;
        let v = SymbolKind::VARIABLE;
        // ↖ mirror sourcekit_lsp.py@7a296833 L63-77。
        assert_eq!(normalize_symbol_name("swift", "handle(req)", f), "handle");
        assert_eq!(normalize_symbol_name("swift", "init()", c), "init");
        // 无 "(" 原样。
        assert_eq!(normalize_symbol_name("swift", "plain", f), "plain");
        // 非 callable kind 原样。
        assert_eq!(
            normalize_symbol_name("swift", "handle(req)", v),
            "handle(req)"
        );
    }

    #[test]
    fn nextflow_dispatches_to_prefix_strip() {
        assert_eq!(
            normalize_symbol_name("nextflow", "process GREET", SymbolKind::FUNCTION),
            "GREET"
        );
    }

    #[test]
    fn unknown_lang_is_identity() {
        assert_eq!(
            normalize_symbol_name("rust", "M.foo", SymbolKind::FUNCTION),
            "M.foo"
        );
    }

    fn sym_with_sel(line: u32, s: u32, e: u32) -> DocumentSymbol {
        DocumentSymbol {
            name: "x".into(),
            detail: None,
            kind: SymbolKind::FUNCTION,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: lsp_types::Range::new(
                lsp_types::Position::new(line, 0),
                lsp_types::Position::new(line + 1, 0),
            ),
            selection_range: lsp_types::Range::new(
                lsp_types::Position::new(line, s),
                lsp_types::Position::new(line, e),
            ),
            children: None,
        }
    }

    #[test]
    fn fortran_fixes_line_start_selection_for_keywords() {
        // ↖ mirror _fix_fortls_selection_range docstring 样例。
        let content =
            "module math_utils\nfunction add_numbers(a, b) result(sum)\nend function\nend module";
        let mut syms = vec![
            sym_with_sel(0, 0, 5), // module 行首锚 → 修到 7..17
            sym_with_sel(1, 0, 3), // function 行首锚 → 修到 9..20
        ];
        fix_fortls_selection_ranges(&mut syms, content);
        assert_eq!(syms[0].selection_range.start.character, 7);
        assert_eq!(syms[0].selection_range.end.character, 17);
        assert_eq!(syms[1].selection_range.start.character, 9);
        assert_eq!(syms[1].selection_range.end.character, 20);
    }

    #[test]
    fn fortran_handles_type_and_submodule_forms() {
        let content =
            "type point\n  real :: x\nend type\ntype :: color\nsubmodule (parent_mod) child_mod";
        let mut syms = vec![
            sym_with_sel(0, 0, 4), // "type point" → point @5..10
            sym_with_sel(3, 0, 4), // "type :: color" → color @8..13
            sym_with_sel(4, 0, 4), // submodule (parent_mod) child_mod → child_mod
        ];
        fix_fortls_selection_ranges(&mut syms, content);
        assert_eq!(syms[0].selection_range.start.character, 5);
        assert_eq!(syms[0].selection_range.end.character, 10);
        assert_eq!(syms[1].selection_range.start.character, 8);
        assert_eq!(syms[2].selection_range.start.character, 23);
        assert_eq!(syms[2].selection_range.end.character, 32);
    }

    #[test]
    fn fortran_leaves_unmatched_lines_alone() {
        // 变量行 / 非构造行不修正（上游 "variables, which don't have this pattern"）。
        let content = "integer :: x\nx = do_something(y)";
        let mut syms = vec![sym_with_sel(0, 3, 4), sym_with_sel(1, 0, 1)];
        fix_fortls_selection_ranges(&mut syms, content);
        assert_eq!(syms[0].selection_range.start.character, 3);
        assert_eq!(syms[1].selection_range.start.character, 0);
    }

    #[test]
    fn fortran_recurses_into_children() {
        // ↖ mirror fix_symbol_and_children 递归。
        let content = "module m\ncontains\n  function f()\n  end function\nend module";
        let inner = sym_with_sel(2, 2, 5);
        let mut outer = sym_with_sel(0, 0, 3);
        outer.children = Some(vec![inner]);
        let mut syms = vec![outer];
        fix_fortls_selection_ranges(&mut syms, content);
        let kids = syms[0].children.as_ref().unwrap();
        assert_eq!(syms[0].selection_range.start.character, 7);
        assert_eq!(kids[0].selection_range.start.character, 11);
    }

    // ---- W3 wave4 A2：三个 range quirk 纯函数（契约固定签名，B5 依赖）----

    fn pos(l: u32, c: u32) -> lsp_types::Position {
        lsp_types::Position::new(l, c)
    }

    fn rng(p: (u32, u32, u32, u32)) -> lsp_types::Range {
        lsp_types::Range::new(pos(p.0, p.1), pos(p.2, p.3))
    }

    /// 全受控符号构造（range 与 selectionRange 独立指定；`sym_with_sel` 把 range
    /// 钉死整行形态，range quirk 用例需要独立控制两端）。
    fn mk_symbol(
        name: &str,
        kind: SymbolKind,
        range: (u32, u32, u32, u32),
        sel: (u32, u32, u32, u32),
    ) -> DocumentSymbol {
        DocumentSymbol {
            name: name.into(),
            detail: None,
            kind,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: rng(range),
            selection_range: rng(sel),
            children: None,
        }
    }

    #[test]
    fn ts_top_level_const_range_covers_export_keyword_and_semicolon() {
        // ↖ mirror fe17776f 提交说明样例：tsserver range 从标识符起、止于尾分号前。
        // （计划草稿样例列偏移 ±1 与上游机制矛盾：end=23 已越行尾、guard 直接放行，
        // 按上游实机制以本源行实算列为准。）
        let src = "export const twice = 1;\n";
        let mut syms = vec![mk_symbol(
            "twice",
            SymbolKind::VARIABLE,
            (0, 13, 0, 22),
            (0, 13, 0, 18),
        )];
        fix_typescript_declaration_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0)); // 回扩到 `export`（缩进为空）
        assert_eq!(syms[0].range.end, pos(0, 23)); // 扩过尾分号
        assert_eq!(syms[0].selection_range.start, pos(0, 13)); // 名字位不动
        // 缩进 + let 无 export：回扩到关键字（不含缩进）。
        let src = "export const twice = 1;\n  let y = 2;\n";
        let mut syms = vec![mk_symbol(
            "y",
            SymbolKind::VARIABLE,
            (1, 6, 1, 11),
            (1, 6, 1, 7),
        )];
        fix_typescript_declaration_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(1, 2));
        assert_eq!(syms[0].range.end, pos(1, 12));
    }

    #[test]
    fn ts_range_fix_is_idempotent_and_ignores_non_declarations() {
        // function/class 的 range 本就含关键字（前缀 fullmatch 不中）→ 原样；
        // 终点收在 `}` 非 `;` → 原样。
        let src = "export function foo() { return 1; }\n";
        let mut syms = vec![mk_symbol(
            "foo",
            SymbolKind::FUNCTION,
            (0, 7, 0, 34),
            (0, 16, 0, 19),
        )];
        fix_typescript_declaration_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 7));
        assert_eq!(syms[0].range.end, pos(0, 34));
        // 幂等：修正后再跑一遍零变化。
        let src = "export const twice = 1;\n";
        let mut syms = vec![mk_symbol(
            "twice",
            SymbolKind::VARIABLE,
            (0, 13, 0, 22),
            (0, 13, 0, 18),
        )];
        fix_typescript_declaration_ranges(&mut syms, src);
        let once = syms[0].clone();
        fix_typescript_declaration_ranges(&mut syms, src);
        assert_eq!(syms[0], once);
        // 递归进 children：嵌套 const 也修正，function 外壳不动。
        let mut outer = mk_symbol("foo", SymbolKind::FUNCTION, (0, 7, 2, 1), (0, 16, 0, 19));
        outer.children = Some(vec![mk_symbol(
            "x",
            SymbolKind::VARIABLE,
            (1, 8, 1, 13),
            (1, 8, 1, 9),
        )]);
        let src = "function foo() {\n  const x = 1;\n}";
        let mut syms = vec![outer];
        fix_typescript_declaration_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 7));
        let kid = &syms[0].children.as_ref().unwrap()[0];
        assert_eq!(kid.range.start, pos(1, 2));
        assert_eq!(kid.range.end, pos(1, 14));
    }

    #[test]
    fn jedi_decorator_range_starts_at_first_decorator_line() {
        let src = "@decorator\n@other\ndef f(): pass\n";
        let mut syms = vec![mk_symbol(
            "f",
            SymbolKind::FUNCTION,
            (2, 0, 2, 14),
            (2, 4, 2, 5),
        )];
        fix_jedi_decorator_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0)); // 首个装饰器行的 `@`
        assert_eq!(syms[0].range.end, pos(2, 14)); // 终点不动
        assert_eq!(syms[0].selection_range.start, pos(2, 4)); // 名字位不动
        // 缩进装饰器（方法级）；class 自身行上无装饰器 → 原样。
        let src = "class C:\n    @property\n    def f(self): pass\n";
        let mut syms = vec![
            mk_symbol("C", SymbolKind::CLASS, (0, 0, 2, 22), (0, 6, 0, 7)),
            mk_symbol("f", SymbolKind::METHOD, (2, 4, 2, 26), (2, 8, 2, 9)),
        ];
        fix_jedi_decorator_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0));
        assert_eq!(syms[1].range.start, pos(1, 4));
        // async def 同门（上游 AST 覆盖 AsyncFunctionDef）。
        let src = "@dec\nasync def g(): pass\n";
        let mut syms = vec![mk_symbol(
            "g",
            SymbolKind::FUNCTION,
            (1, 0, 1, 19),
            (1, 10, 1, 11),
        )];
        fix_jedi_decorator_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0));
    }

    #[test]
    fn jedi_multiline_decorator_block_is_crossed_and_non_defs_unchanged() {
        // 多行装饰器（括号未闭合的续行）跨到 `@` 首行。
        let src = "@deco(\n    arg\n)\ndef f(): pass\n";
        let mut syms = vec![mk_symbol(
            "f",
            SymbolKind::FUNCTION,
            (3, 0, 3, 14),
            (3, 4, 3, 5),
        )];
        fix_jedi_decorator_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0));
        // 名字位不在 def/class 标识符上 → 原样（↖ mirror 上游按名字 token 匹配）。
        let src = "value = 1\n";
        let mut syms = vec![mk_symbol(
            "value",
            SymbolKind::VARIABLE,
            (0, 0, 0, 9),
            (0, 0, 0, 5),
        )];
        fix_jedi_decorator_ranges(&mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0));
    }

    #[test]
    fn nixd_binding_range_extends_past_trailing_semicolon() {
        // binding（名字后只有空白再遇 `=`）且终点恰在 `;` 前 → 扩过 `;`。
        let src = "{\n  name = value;\n}\n";
        let mut syms = vec![mk_symbol(
            "name",
            SymbolKind::VARIABLE,
            (1, 2, 1, 14),
            (1, 2, 1, 6),
        )];
        fix_nixd_binding_ranges(&mut syms, src);
        assert_eq!(syms[0].range.end, pos(1, 15));
        // 内层表达式不拥有 `;`（↖ mirror 上游点名 `a + b;` 的尾标识符）→ 原样。
        let src = "a + b;\n";
        let mut syms = vec![mk_symbol(
            "b",
            SymbolKind::VARIABLE,
            (0, 4, 0, 5),
            (0, 4, 0, 5),
        )];
        fix_nixd_binding_ranges(&mut syms, src);
        assert_eq!(syms[0].range.end, pos(0, 5));
    }

    #[test]
    fn nixd_ignores_commented_equals_and_does_not_backtrack() {
        // 原子组语义：注释整段消费不回吐——尾 ` # = fake\nreal` 无真 `=` → 不扩
        // （非原子正则会从 `#[^\n]*` 回吐出行内 `=` 产生假阳性，上游二/三轮实锤）。
        let src = "name # = fake\nreal;\n";
        let mut syms = vec![mk_symbol(
            "name",
            SymbolKind::VARIABLE,
            (0, 0, 1, 4),
            (0, 0, 0, 4),
        )];
        fix_nixd_binding_ranges(&mut syms, src);
        assert_eq!(syms[0].range.end, pos(1, 4));
        // 名字与 `=` 之间隔行注释仍是 binding（上游 "bindings split from their `=`"）→ 扩。
        let src = "name # bind\n  = real;\n";
        let mut syms = vec![mk_symbol(
            "name",
            SymbolKind::VARIABLE,
            (0, 0, 1, 8),
            (0, 0, 0, 4),
        )];
        fix_nixd_binding_ranges(&mut syms, src);
        assert_eq!(syms[0].range.end, pos(1, 9));
    }

    #[test]
    fn nixd_utf16_columns_round_trip_through_astral_names() {
        // 增补平面名 `"🚀🚀"`（写出形态 6 个 UTF-16 单元）：UTF-16 列 → byte 换算
        // （上游第四轮实锤：列当 Python 索引会把尾部推过 `=` 漏扩）。
        let src = "\"🚀🚀\" = v;\n";
        let mut syms = vec![mk_symbol(
            "🚀🚀",
            SymbolKind::VARIABLE,
            (0, 0, 0, 10),
            (0, 0, 0, 6),
        )];
        fix_nixd_binding_ranges(&mut syms, src);
        assert_eq!(syms[0].range.end, pos(0, 11));
    }

    #[test]
    fn fix_symbol_ranges_dispatches_by_registry_language_names() {
        // 分派键 = ls_registry 实际取值实测（LanguageId::as_str + 变体条目/条目 id
        // 显式路由）；未覆盖语言恒等。
        let src = "export const twice = 1;\n";
        for lang in ["typescript", "typescript_ls", "javascript"] {
            let mut syms = vec![mk_symbol(
                "twice",
                SymbolKind::VARIABLE,
                (0, 13, 0, 22),
                (0, 13, 0, 18),
            )];
            fix_symbol_ranges(lang, &mut syms, src);
            assert_eq!(syms[0].range.start, pos(0, 0), "lang={lang}");
        }
        let src = "@dec\ndef f(): pass\n";
        let mut syms = vec![mk_symbol(
            "f",
            SymbolKind::FUNCTION,
            (1, 0, 1, 14),
            (1, 4, 1, 5),
        )];
        fix_symbol_ranges("jedi", &mut syms, src);
        assert_eq!(syms[0].range.start, pos(0, 0));
        let src = "name = value;\n";
        for lang in ["nix", "nixd"] {
            let mut syms = vec![mk_symbol(
                "name",
                SymbolKind::VARIABLE,
                (0, 0, 0, 12),
                (0, 0, 0, 4),
            )];
            fix_symbol_ranges(lang, &mut syms, src);
            assert_eq!(syms[0].range.end, pos(0, 13), "lang={lang}");
        }
        // fortran 走既有修正（分派复用，不重复实现）。
        let content =
            "module math_utils\nfunction add_numbers(a, b) result(sum)\nend function\nend module";
        let mut syms = vec![sym_with_sel(0, 0, 5)];
        fix_symbol_ranges("fortran", &mut syms, content);
        assert_eq!(syms[0].selection_range.start.character, 7);
        // 未覆盖语言恒等。
        let mut syms = vec![mk_symbol(
            "twice",
            SymbolKind::VARIABLE,
            (0, 13, 0, 22),
            (0, 13, 0, 18),
        )];
        fix_symbol_ranges("rust", &mut syms, "export const twice = 1;\n");
        assert_eq!(syms[0].range.start, pos(0, 13));
    }
}
