//! Workspace 语言发现（bd serena-rust-qrho / GH#2 P0）——按源文件计数证据定位项目主语言。
//!
//! 旧实现（`walk_root_signal` 的深度 ≤3 扩展名普查）两头都错：
//! - **漏真源码**：`crates/*/src/*.rs` 在深度 4 → 采不到 → rust 根本没进候选集；
//! - **引假语言**：`scripts/smoke_fixtures/*.adb|*.al`、`.md`×N、`.toml`×N、`.json`×N
//!   各自被当成一种语言目标 → 裸 `find-symbol` 拉起 10+ 个 LS（实测 24~37s +
//!   stderr 10.9KB `not installed` 噪音），最终结果恒空（`raw_count:0`）。
//!
//! 新实现：一次全深度扫描按**源文件计数**投票：
//! - 数据/标记类格式（json/toml/yaml/markdown）永不参与候选——它们是数据不是源码；
//! - 供应商/生成目录（node_modules/target/dist/build/vendor/third_party/…）整棵剪掉
//!   ——第三方代码与构建产物不是项目源码；
//! - 主语言 = 计数最多者；显著次要语言（计数 ≥ 主语言的 1/10 且 ≥2 个文件）一并入选；
//! - 每门语言都恰好 1 个文件时：门数 ≤ [`TIE_LIMIT`] = 真多语言项目（如
//!   `fixtures/multi_demo` 的 rs+py+ts+cpp）→ 全部入选（证据相等，不臆断单选）；
//!   门数更多 = 样本矩阵 → 证据不足，不猜（要求 `--lang`）；
//! - 无任何源文件证据 → 空候选 + 可解释 rationale（调用方据此要求 `--lang`，禁静默空）。
//!
//! ponytail: 计数投票而非 manifest 解析表——`Cargo.toml`→rust 之类映射要另维护一张表，
//! 且与 `ls_registry` 的扩展名/LS 注册表重复漂移；文件计数是同一份权威数据里已有的证据。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

/// 扫描深度上限（`crates/*/src/*.rs` 在深度 4；10 层覆盖常见 monorepo 嵌套）。
const MAX_DEPTH: usize = 10;

/// `all`（扩展名普查全集）的深度上限——保持既有实现（depth ≤3）语义不变。
const ALL_MAX_DEPTH: usize = 3;

/// 数据/标记类语言——永不作为项目语言候选（数据不是源码；其 LS 只经 `--lang` 显式到达）。
const NON_SOURCE_LANGS: &[&str] = &["markdown", "yaml", "toml", "json"];

/// 样本/供应商/生成目录名——其内容不参与语言计数（第三方代码与构建产物不是项目源码）。
/// 目录名精确匹配（小写），root 本身不受影响（root 是用户显式指定的项目）。
/// 注：**不**剪 `fixtures/`——多语言仓的真实源码常放在那里（`fixtures/multi_demo`
/// 的 rs+py+ts+cpp），按目录名剪掉会误伤真多语言项目；样本矩阵由计数规则兜底。
const EXCLUDED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "third_party",
    "thirdparty",
    "coverage",
    "__pycache__",
];

/// 显著次要语言的计数门槛分母（计数 ≥ 主语言计数 / 10）。
const SECONDARY_DEN: usize = 10;

/// 显著次要语言的最小计数（单文件不算语言证据）。
const SECONDARY_MIN: usize = 2;

/// 「每门语言都只有 1 个文件」时的并列上限：≤ 此值 = 真多语言项目（全部入选）；
/// 超过 = 样本矩阵（每门一文件）→ 证据不足，不猜。
const TIE_LIMIT: usize = 8;

/// 扫描结果：mtime 信号 + 语言候选（选定集 + 全量集）+ 判定依据。
///
/// `selected` = 证据选出的项目语言（find-symbol 用）；`all` = 全部可识别扩展名
/// （workspace-diagnostic 的「唯一语言」探测沿用既有语义，不受本次收敛影响）。
#[derive(Debug, Default, Clone)]
pub(crate) struct LanguageScan {
    /// 源文件最大 mtime（find-symbol 缓存失效信号）。
    pub(crate) max_mtime: Option<SystemTime>,
    /// 证据选出的项目语言。
    pub(crate) selected: BTreeSet<String>,
    /// 全部可识别语言（原始普查结果）。
    pub(crate) all: BTreeSet<String>,
    /// 判定依据（人读：为何选这些语言 / 为何无候选）。
    pub(crate) rationale: String,
}

/// 扫 root：统计各语言源文件数，按证据选出项目主语言。
///
/// 同步函数，调用方（`root_signal_cached`）包 `spawn_blocking`。
pub(crate) fn scan_root(root: &Path) -> LanguageScan {
    use ignore::WalkBuilder;
    let mut max_mtime: Option<SystemTime> = None;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut all: BTreeSet<String> = BTreeSet::new();
    for entry in WalkBuilder::new(root)
        .standard_filters(true)
        .max_depth(Some(MAX_DEPTH))
        // 样本/供应商/生成目录：整棵子树剪掉（root 自身 depth 0 不剪）。
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_some_and(|t| t.is_dir())
                || !is_excluded_dir(e.file_name())
        })
        .build()
        .flatten()
    {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(lang) = ls_registry::resolve_lang_name(entry.path()) else {
            continue;
        };
        // `all`（扩展名普查全集）保持既有语义：只收深度 ≤3 的文件——它是
        // workspace-diagnostic「唯一语言探测」的输入，改它等于改那个工具的判定面。
        if entry.depth() <= ALL_MAX_DEPTH {
            all.insert(lang.to_string());
        }
        // mtime 信号：只 stat 能被识别的文件（非源码文件变化不该失效符号缓存）。
        // 深度由 3 放开到 10 → 深层源码（`crates/*/src/*.rs`，深度 4）的外部改写
        // 现在也能推进信号（旧实现对它盲 → 外部改写后 find-symbol 命中陈旧缓存）。
        if let Ok(meta) = entry.metadata()
            && let Ok(m) = meta.modified()
        {
            max_mtime = Some(match max_mtime {
                Some(prev) if prev >= m => prev,
                _ => m,
            });
        }
        if NON_SOURCE_LANGS.contains(&lang) {
            continue;
        }
        *counts.entry(lang.to_string()).or_insert(0) += 1;
    }
    let (selected, rationale) = select(&counts);
    LanguageScan {
        max_mtime,
        selected,
        all,
        rationale,
    }
}

/// 目录名是否属于样本/供应商目录（精确匹配，小写比较）。
fn is_excluded_dir(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|n| EXCLUDED_DIRS.contains(&n.to_ascii_lowercase().as_str()))
}

/// 按计数投票选出语言集合（纯函数，便于单测）。
///
/// 返回 `(选中集合, 判定依据)`；选中集合为空 = 无证据（调用方要求 `--lang`）。
fn select(counts: &BTreeMap<String, usize>) -> (BTreeSet<String>, String) {
    let max = counts.values().copied().max().unwrap_or(0);
    if max == 0 {
        return (
            BTreeSet::new(),
            "no source file with a recognized programming language found under root \
             (data/config formats such as json/toml/yaml/markdown carry no symbols and \
             are excluded from language evidence)"
                .into(),
        );
    }
    // 全体并列（每种语言都恰好 1 个源文件）：数量少 = 真多语言项目（如
    // `fixtures/multi_demo` 的 rs+py+ts+cpp 各一文件）→ 全部入选（证据相等，
    // 不臆断单选）；数量多 = 样本矩阵（每门语言一文件的冒烟样本）→ 证据不足，
    // 不猜，要求 `--lang`。
    if max == 1 {
        let mut all: Vec<&String> = counts.keys().collect();
        all.sort();
        if all.len() > TIE_LIMIT {
            return (
                BTreeSet::new(),
                format!(
                    "no dominant language: {} languages have exactly one source file each \
                     (ambiguous — a per-language sample matrix, not a project); \
                     specify --lang <LANG>",
                    all.len()
                ),
            );
        }
        let names: Vec<&str> = all.iter().map(|s| s.as_str()).collect();
        return (
            all.into_iter().cloned().collect(),
            format!(
                "language evidence: {} languages with one source file each (equal evidence) \
                 — all queried: {}",
                counts.len(),
                names.join(", ")
            ),
        );
    }
    // 主语言 + 显著次要语言（计数 ≥ 主语言的 1/10，且 ≥2 个文件）。
    let threshold = (max / SECONDARY_DEN).max(SECONDARY_MIN);
    let mut selected = BTreeSet::new();
    let mut detail = Vec::new();
    for (lang, n) in counts {
        if *n >= threshold {
            selected.insert(lang.clone());
            detail.push(format!("{lang}={n}"));
        }
    }
    let rationale = format!(
        "language evidence by source-file count: {} (threshold >= {threshold} files)",
        detail.join(", ")
    );
    (selected, rationale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn write(dir: &Path, rel: &str) {
        let p: PathBuf = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn single_language_repo_picks_that_language() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.rs");
        write(dir.path(), "src/lib.rs");
        let scan = scan_root(dir.path());
        assert_eq!(scan.selected, BTreeSet::from(["rust".to_string()]));
    }

    #[test]
    fn deep_sources_are_seen() {
        // 深度 4（crates/*/src/*.rs）——旧实现 depth<=3 采不到。
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "crates/supervisor/src/lib.rs");
        let scan = scan_root(dir.path());
        assert_eq!(scan.selected, BTreeSet::from(["rust".to_string()]));
    }

    #[test]
    fn config_and_data_files_are_not_language_evidence() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "README.md");
        write(dir.path(), "Cargo.toml");
        write(dir.path(), ".beads/x.json");
        write(dir.path(), "conf.yaml");
        let scan = scan_root(dir.path());
        assert!(scan.selected.is_empty(), "got {:?}", scan.selected);
        assert!(
            !scan.rationale.is_empty(),
            "no-evidence must carry an explainable rationale"
        );
    }

    #[test]
    fn fixture_noise_languages_do_not_join_candidates() {
        // 旧实现：ada/al 各自进语言集 → 裸 find-symbol 拉起两个不存在的 LS。
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "crates/a/src/lib.rs");
        write(dir.path(), "crates/b/src/main.rs");
        write(dir.path(), "scripts/smoke_fixtures/smoke.adb");
        write(dir.path(), "scripts/smoke_fixtures/smoke.al");
        write(dir.path(), "scripts/smoke_fixtures/app.toml");
        write(dir.path(), "docs/guide.md");
        let scan = scan_root(dir.path());
        assert_eq!(scan.selected, BTreeSet::from(["rust".to_string()]));
    }

    #[test]
    fn sample_directories_do_not_contribute_evidence() {
        // 样本目录整棵剪掉：其语言不进计数（避免「每门一文件」的样本矩阵噪音）。
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.rs");
        write(dir.path(), "src/other.rs");
        write(dir.path(), "fixtures/sample.py");
        write(dir.path(), "fixtures/sample.ts");
        let scan = scan_root(dir.path());
        assert_eq!(scan.selected, BTreeSet::from(["rust".to_string()]));
    }

    #[test]
    fn multi_language_repo_keeps_all_qualified_languages() {
        // 各门文件数相当 → 全部入选（并列即证据充分，不臆断单选）。
        let dir = tempfile::tempdir().unwrap();
        for i in 0..3 {
            write(dir.path(), &format!("a{i}.rs"));
            write(dir.path(), &format!("b{i}.py"));
            write(dir.path(), &format!("c{i}.ts"));
        }
        let scan = scan_root(dir.path());
        assert_eq!(
            scan.selected,
            BTreeSet::from([
                "python".to_string(),
                "rust".to_string(),
                "typescript".to_string()
            ])
        );
    }

    #[test]
    fn single_file_per_language_is_a_multi_language_project() {
        // fixtures/multi_demo 形态：rs+py+ts+cpp 各 1 个文件 → 真多语言，全部入选。
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "hello.rs");
        write(dir.path(), "server.py");
        write(dir.path(), "client.ts");
        write(dir.path(), "util.cpp");
        let scan = scan_root(dir.path());
        assert_eq!(
            scan.selected,
            BTreeSet::from([
                "cpp".to_string(),
                "python".to_string(),
                "rust".to_string(),
                "typescript".to_string()
            ])
        );
    }

    #[test]
    fn sample_matrix_is_not_guessed() {
        // 每门语言恰好 1 个文件、门数超上限 = 样本矩阵 → 不猜，要求 --lang。
        let dir = tempfile::tempdir().unwrap();
        for (i, ext) in ["rs", "py", "ts", "cpp", "go", "cs", "java", "rb", "sh"]
            .iter()
            .enumerate()
        {
            write(dir.path(), &format!("f{i}.{ext}"));
        }
        let scan = scan_root(dir.path());
        assert!(scan.selected.is_empty(), "got {:?}", scan.selected);
        assert!(
            scan.rationale.contains("--lang"),
            "rationale must point at --lang: {}",
            scan.rationale
        );
    }

    #[test]
    fn dominant_language_wins_but_qualified_secondaries_kept() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..10 {
            write(dir.path(), &format!("src/m{i}.rs"));
        }
        write(dir.path(), "script.py");
        write(dir.path(), "notes.py");
        let scan = scan_root(dir.path());
        assert_eq!(
            scan.selected,
            BTreeSet::from(["python".to_string(), "rust".to_string()])
        );
    }

    #[test]
    fn stray_single_file_is_not_language_evidence() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.rs");
        write(dir.path(), "src/other.rs");
        write(dir.path(), "tool.py");
        let scan = scan_root(dir.path());
        assert_eq!(scan.selected, BTreeSet::from(["rust".to_string()]));
    }

    #[test]
    fn rationale_names_evidence() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.rs");
        let scan = scan_root(dir.path());
        assert!(
            scan.rationale.contains("rust"),
            "rationale must state the evidence: {}",
            scan.rationale
        );
    }
}
