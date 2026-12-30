//! Task 23 e2e: read_file / list_dir / find_file
//!
//! 纯 fs 工具——不需要 clangd。验证：
//! - read_file 行切片 + 越界检查
//! - list_dir max_depth + 排除 ignore
//! - find_file glob 模式 + path_glob

use std::fs;

use supervisor::fs_tools;

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("serena-t23-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test(flavor = "current_thread")]
async fn read_file_full_returns_all_lines() {
    let d = dir("full");
    let p = d.join("a.txt");
    fs::write(&p, "l1\nl2\nl3\nl4\nl5\n").unwrap();
    let r = fs_tools::read_file(&d, "a.txt", None, None, true, None)
        .await
        .unwrap();
    assert_eq!(r.content, "l1\nl2\nl3\nl4\nl5");
    assert_eq!(r.total_lines, 5);
    assert_eq!(r.start_line, 1);
    assert_eq!(r.end_line, 5);
}

#[tokio::test(flavor = "current_thread")]
async fn read_file_slice_by_line_range() {
    let d = dir("slice");
    let p = d.join("a.txt");
    fs::write(&p, "l1\nl2\nl3\nl4\nl5\n").unwrap();
    let r = fs_tools::read_file(&d, "a.txt", Some(2), Some(4), true, None)
        .await
        .unwrap();
    assert_eq!(r.content, "l2\nl3\nl4");
    assert_eq!(r.start_line, 2);
    assert_eq!(r.end_line, 4);
}

#[tokio::test(flavor = "current_thread")]
async fn read_file_end_line_beyond_eof_clamps() {
    // bd mfxg：默认 clamp —— end_line 超 EOF 收到末行，不再 BAD_ARGS。
    let d = dir("clamp");
    fs::write(d.join("a.txt"), "l1\nl2\n").unwrap();
    let r = fs_tools::read_file(&d, "a.txt", Some(1), Some(99), true, None)
        .await
        .unwrap();
    assert_eq!(r.content, "l1\nl2");
    assert_eq!(r.end_line, 2);
}

#[tokio::test(flavor = "current_thread")]
async fn read_file_no_clamp_keeps_strict_bounds() {
    // bd 66al：--no-clamp 恢复严格越界 BAD_ARGS。
    let d = dir("noclamp");
    fs::write(d.join("a.txt"), "l1\nl2\n").unwrap();
    let err = fs_tools::read_file(&d, "a.txt", Some(1), Some(99), false, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, fs_tools::FsError::BadArgs { .. }),
        "got {err:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn read_file_out_of_range_returns_bad_args() {
    let d = dir("oor");
    fs::write(d.join("a.txt"), "l1\nl2\n").unwrap();
    // start 超 EOF 任何模式下都是 BAD_ARGS。
    let err = fs_tools::read_file(&d, "a.txt", Some(9), None, true, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, fs_tools::FsError::BadArgs { .. }),
        "got {err:?}"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn read_file_escape_root_rejected() {
    let d = dir("escape");
    fs::write(d.join("a.txt"), "x").unwrap();
    // 路径必须解析后落在 root 外（用绝对路径跨 root）。
    let other = std::env::temp_dir().join("serena-t23-other-not-exist");
    let _ = fs::create_dir_all(&other);
    let err = fs_tools::read_file(&d, other.to_str().unwrap(), None, None, true, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, fs_tools::FsError::BadArgs { .. }),
        "expected BadArgs, got {err:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn list_dir_recursive_with_max_depth() {
    let d = dir("list");
    fs::create_dir_all(d.join("a/b/c")).unwrap();
    fs::write(d.join("a/file1.txt"), "x").unwrap();
    fs::write(d.join("a/b/file2.txt"), "x").unwrap();
    fs::write(d.join("a/b/c/file3.txt"), "x").unwrap();
    fs::write(d.join("top.txt"), "x").unwrap();

    // max_depth=1：root + 顶层第一层 = `a/ + top.txt`，不含 a/file1.txt。
    let r = fs_tools::list_dir(&d, ".", Some(1), 100).unwrap();
    let paths: Vec<_> = r.iter().map(|e| e.path.as_str()).collect();

    assert!(paths.contains(&"top.txt"), "got {paths:?}");
    assert!(paths.contains(&"a"), "got {paths:?}");
    assert!(
        !paths.contains(&"a/file1.txt"),
        "depth 1 should NOT include a/file1.txt (depth 2), got {paths:?}"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn list_dir_respects_ignore() {
    let d = dir("ignore");
    fs::create_dir_all(d.join("build")).unwrap();
    fs::write(d.join("build/ignored.txt"), "x").unwrap();
    fs::write(d.join("keep.txt"), "x").unwrap();
    fs::write(d.join(".ignore"), "build/\n").unwrap();

    let r = fs_tools::list_dir(&d, ".", None, 100).unwrap();
    let paths: Vec<_> = r.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"keep.txt"), "got {paths:?}");
    assert!(
        !paths.iter().any(|p| p.starts_with("build/")),
        "build/ should be excluded, got {paths:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_glob_matches_names() {
    let d = dir("find");
    fs::create_dir_all(d.join("src")).unwrap();
    fs::write(d.join("src/main.rs"), "").unwrap();
    fs::write(d.join("src/lib.rs"), "").unwrap();
    fs::write(d.join("src/test.py"), "").unwrap();
    fs::write(d.join("README.md"), "").unwrap();

    // bd 75k3：含通配符的 pattern 按相对路径匹配 —— `*.rs` 不跨目录，src/ 下的
    // 文件不命中。
    let hits =
        fs_tools::find_file(&d, "*.rs", None, 100, &fs_tools::FindFileOptions::default()).unwrap();
    assert_eq!(
        hits.len(),
        0,
        "top-level glob must not cross dirs: {hits:?}"
    );
    // `**/*.rs` 递归任意深度。
    let hits = fs_tools::find_file(
        &d,
        "**/*.rs",
        None,
        100,
        &fs_tools::FindFileOptions::default(),
    )
    .unwrap();
    assert_eq!(hits.len(), 2, "got {hits:?}");
    assert!(hits.iter().any(|p| p.ends_with("main.rs")), "got {hits:?}");
    assert!(hits.iter().any(|p| p.ends_with("lib.rs")), "got {hits:?}");
    // 纯文件名（无通配符）保持任意深度文件名匹配。
    let hits = fs_tools::find_file(
        &d,
        "main.rs",
        None,
        100,
        &fs_tools::FindFileOptions::default(),
    )
    .unwrap();
    assert_eq!(hits.len(), 1, "got {hits:?}");
    // 限定一层目录的 glob。
    let hits = fs_tools::find_file(
        &d,
        "src/*.py",
        None,
        100,
        &fs_tools::FindFileOptions::default(),
    )
    .unwrap();
    assert_eq!(hits.len(), 1, "got {hits:?}");
    assert!(hits[0].ends_with("src/test.py"), "got {hits:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_top_level_glob_matches_root_files() {
    let d = dir("find-top");
    fs::create_dir_all(d.join("src")).unwrap();
    fs::write(d.join("top.rs"), "").unwrap();
    fs::write(d.join("src/nested.rs"), "").unwrap();

    let hits =
        fs_tools::find_file(&d, "*.rs", None, 100, &fs_tools::FindFileOptions::default()).unwrap();
    assert_eq!(hits.len(), 1, "got {hits:?}");
    assert_eq!(hits[0], "top.rs");
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_invalid_glob_returns_glob_err() {
    let d = dir("find-bad");
    let err = fs_tools::find_file(
        &d,
        "[invalid",
        None,
        100,
        &fs_tools::FindFileOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, fs_tools::FsError::Glob { .. }), "got {err:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_respects_max_results() {
    let d = dir("cap");
    for i in 0..10 {
        fs::write(d.join(format!("f{i}.txt")), "").unwrap();
    }
    let hits =
        fs_tools::find_file(&d, "*.txt", None, 3, &fs_tools::FindFileOptions::default()).unwrap();
    assert_eq!(hits.len(), 3, "should cap at 3, got {hits:?}");
}

#[test]
fn should_ignore_builtin_dirs() {
    for name in [
        "node_modules",
        "target",
        "venv",
        ".venv",
        ".git",
        "__pycache__",
        "dist",
        "build",
        ".mypy_cache",
    ] {
        assert!(fs_tools::should_ignore(name), "{name} should be ignored");
    }
    for name in ["src", "main.rs", "output", "coverage-report", ".github"] {
        assert!(
            !fs_tools::should_ignore(name),
            "{name} should NOT be ignored"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn list_dir_skips_builtin_ignore_dirs() {
    let d = dir("ignore33-list");
    fs::create_dir_all(d.join("node_modules/pkg")).unwrap();
    fs::write(d.join("node_modules/pkg/index.js"), "x").unwrap();
    fs::write(d.join("keep.txt"), "x").unwrap();

    let r = fs_tools::list_dir(&d, ".", None, 100).unwrap();
    let paths: Vec<_> = r.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"keep.txt"), "got {paths:?}");
    assert!(
        !paths.iter().any(|p| p.starts_with("node_modules")),
        "node_modules should be excluded, got {paths:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_skips_builtin_ignore_dirs() {
    let d = dir("ignore33-find");
    fs::create_dir_all(d.join("target/debug")).unwrap();
    fs::create_dir_all(d.join("src")).unwrap();
    fs::write(d.join("target/debug/foo.rs"), "x").unwrap();
    fs::write(d.join("src/foo.rs"), "x").unwrap();

    let hits = fs_tools::find_file(
        &d,
        "foo.rs",
        None,
        100,
        &fs_tools::FindFileOptions::default(),
    )
    .unwrap();
    assert_eq!(hits.len(), 1, "only src/foo.rs expected, got {hits:?}");
    assert!(
        hits[0].replace('\\', "/").contains("src/foo.rs"),
        "got {hits:?}"
    );
}
// ---- bd serena-rust-v4tg：find-file 三旗（hidden / no_ignore / type）----

#[tokio::test(flavor = "current_thread")]
async fn find_file_hidden_flag_includes_dotfiles() {
    let d = dir("find-hidden");
    fs::write(d.join(".probe.rs"), "").unwrap();
    fs::write(d.join("visible.rs"), "").unwrap();
    // 内置 ignore 表项（.git）即使 --hidden 也不进结果（防 hidden 全关的根因回归）。
    fs::create_dir_all(d.join(".git/objects")).unwrap();
    fs::write(d.join(".git/objects/leak.rs"), "").unwrap();

    let hits =
        fs_tools::find_file(&d, "*.rs", None, 100, &fs_tools::FindFileOptions::default()).unwrap();
    assert_eq!(
        hits,
        vec!["visible.rs".to_string()],
        "default must stay hidden-excluded, got {hits:?}"
    );

    let opts = fs_tools::FindFileOptions {
        hidden: true,
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*.rs", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&".probe.rs".to_string()),
        "--hidden must surface dotfiles, got {hits:?}"
    );
    assert!(
        !hits.iter().any(|p| p.starts_with(".git/")),
        ".git/ must stay excluded even with --hidden, got {hits:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_no_ignore_flag_bypasses_ignore_rules() {
    let d = dir("find-noignore");
    fs::write(d.join("ignored.rs"), "").unwrap();
    fs::write(d.join("keep.rs"), "").unwrap();
    // 既有先例（list_dir_respects_ignore）：tempdir 非真 git 仓，.gitignore 吃
    // require_git 门不生效，fixture 用 .ignore。
    fs::write(d.join(".ignore"), "ignored.rs\n").unwrap();
    fs::write(d.join(".hidden.rs"), "").unwrap();

    let hits =
        fs_tools::find_file(&d, "*.rs", None, 100, &fs_tools::FindFileOptions::default()).unwrap();
    assert!(
        hits.contains(&"keep.rs".to_string()) && !hits.contains(&"ignored.rs".to_string()),
        "default must respect .ignore, got {hits:?}"
    );
    assert!(
        !hits.contains(&".hidden.rs".to_string()),
        "default must stay hidden-excluded, got {hits:?}"
    );

    // --no-ignore：.ignore 绕过；hidden 仍排除（对齐 search 同名旗语义）。
    let opts = fs_tools::FindFileOptions {
        no_ignore: true,
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*.rs", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&"ignored.rs".to_string()),
        "--no-ignore must bypass .ignore, got {hits:?}"
    );
    assert!(
        !hits.contains(&".hidden.rs".to_string()),
        "--no-ignore alone must keep hidden excluded, got {hits:?}"
    );

    // 两旗叠加：两者都进。
    let opts = fs_tools::FindFileOptions {
        hidden: true,
        no_ignore: true,
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*.rs", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&".hidden.rs".to_string()) && hits.contains(&"ignored.rs".to_string()),
        "combined flags must surface both, got {hits:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn find_file_type_filter_multi_value_or() {
    let d = dir("find-type");
    fs::write(d.join("a.rs"), "").unwrap();
    fs::write(d.join("D.RS"), "").unwrap();
    fs::write(d.join("b.py"), "").unwrap();
    fs::write(d.join("c.txt"), "").unwrap();

    let opts = fs_tools::FindFileOptions {
        types: vec!["rs".into()],
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&"a.rs".to_string()) && hits.contains(&"D.RS".to_string()),
        "ext filter is case-insensitive, got {hits:?}"
    );
    assert!(
        !hits.contains(&"b.py".to_string()) && !hits.contains(&"c.txt".to_string()),
        "non-matching extensions filtered out, got {hits:?}"
    );

    // 可重复给，多值 OR（对齐 search --path 多值先例）。
    let opts = fs_tools::FindFileOptions {
        types: vec!["rs".into(), "py".into()],
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&"b.py".to_string()) && hits.contains(&"a.rs".to_string()),
        "multi-value OR, got {hits:?}"
    );
    assert!(!hits.contains(&"c.txt".to_string()), "got {hits:?}");

    // 容忍前导点。
    let opts = fs_tools::FindFileOptions {
        types: vec![".rs".into()],
        ..Default::default()
    };
    let hits = fs_tools::find_file(&d, "*", None, 100, &opts).unwrap();
    assert!(
        hits.contains(&"a.rs".to_string()),
        "leading dot tolerated, got {hits:?}"
    );
}
