//! bd serena-rust-khki（D4-B）：sql 语言两相解析一致性锁。
//!
//! D2 基准报告（local/agent-reports/d2-bench-2026-12-31.md §4）假设「symbol 相与
//! semantic 相各找各的 LS」——实为三个解析面必须对同一文件/语言给出同一决策：
//! CLI wait-ready 探针的 `file_detect`、daemon 工具层 `resolve_lang_for_file`
//! 的首选 `resolve_lang_name`、启动层 `spec_for`/`adapter_for`。任一分裂 =
//! 两相路由分裂。本文件锁四方一致（sql = D2 实锤语言；同构面覆盖全体 T0 语言）。

use std::path::Path;

#[test]
fn sql_language_all_resolution_surfaces_agree() {
    // CLI 探针面：wait-ready --lang 缺省时按探针文件扩展名计算。
    let detected = ls_registry::file_detect::detect_language(Path::new("main.sql"));
    assert_eq!(
        detected.map(|l| l.as_str().to_string()),
        Some("sql".to_string()),
        "CLI 探针必须把 main.sql 识别为 sql"
    );

    // daemon 工具面：resolve_lang_for_file 的首选（external 扩展名匹配兜底前的
    // EXT_TABLE 命中）。symbol 相（overview）与 semantic 相（hover）共用此函数。
    assert_eq!(
        ls_registry::resolve_lang_name(Path::new("main.sql")),
        Some("sql"),
        "daemon 工具层必须把 main.sql 解析为 sql"
    );

    // 启动层：sql 无 T2 adapter（T0 配置驱动），spec_for 命中 [servers.sql]
    // ——两相 session key (root, "sql") 相同 ⇒ 同一 LS 实例（session_for 缓存）。
    assert!(
        ls_registry::adapter_for("sql").is_none(),
        "sql 必须保持 T0 配置驱动（无 T2 让位分裂面）"
    );
    let (id, _spec) =
        ls_registry::config::spec_for("sql").expect("servers.toml 必须含 [servers.sql]");

    // 机器态防线（bd dgky 同款）：本机 ls-use 注册拥有 sql 时 spec_source 翻转
    // 为 external——一致性不变式本身不变（四面仍同指一个决策），默认门断言
    // （sql 归内置同名条目）只在无注册的机器上有效。
    match ls_registry::config::spec_source("sql") {
        Some("external") => assert!(
            ls_registry::adapter_for("sql").is_none(),
            "external 接管 sql 时仍不得引入 T2 分裂面"
        ),
        source => {
            assert_eq!(
                source,
                Some("builtin"),
                "无注册机器上 sql 必须归内置 [servers.sql]"
            );
            assert_eq!(id, "sql", "语言 `sql` 必须解析到同名条目");
        }
    }
}
