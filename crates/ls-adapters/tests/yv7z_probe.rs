//! bd serena-rust-yv7z 真机探针（一次性验收脚本，不入版本库）。
//!
//! 目的：证明「常见安装目录里的 LS 能被探测命中并给出可执行路径」——
//! 而不只是改了文案。做法：造一个**不在 PATH** 的假 LS 可执行文件放进
//! 临时目录（模拟 `%USERPROFILE%\.local\bin` / pipx bin dir 形态），
//! 跑真实探测代码（`ls_adapters::which_path`），断言命中且返回绝对路径。
//!
//! 用法：`cargo test -p ls-adapters --test yv7z_probe -- --nocapture`
//! （临时目录由测试自造，无需预置文件。）

use std::path::PathBuf;
use std::sync::Mutex;

/// 两个探针都改进程 env（PATH/APPDATA/PIPX_BIN_DIR）→ 必须串行，否则互相踩。
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 假 LS 落在「模拟常见安装目录」里；不在 PATH 上。
fn fake_ls_in_common_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("pipx").join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let exe = bin_dir.join(if cfg!(windows) {
        "fake-yv7z-ls.exe"
    } else {
        "fake-yv7z-ls"
    });
    std::fs::write(&exe, b"fake-ls-binary").unwrap();
    (dir, exe)
}

/// 假 LS 落在「模拟 pip --user 的 Python Scripts 目录」里；不在 PATH 上
/// （Windows 形态；该目录生态表原本完全没有）。
#[cfg(windows)]
fn fake_ls_in_python_scripts_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("Python").join("Python3.13").join("Scripts");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let exe = bin_dir.join("fake-yv7z-ls.exe");
    std::fs::write(&exe, b"fake-ls-binary").unwrap();
    (dir, exe)
}

#[test]
fn probe_finds_ls_in_common_install_dir_not_on_path() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, exe) = fake_ls_in_common_dir();

    // PATH 指向空目录 → 假 LS 只能靠「常见安装目录」兜底命中。
    let empty_path = dir.path().join("no-such-path-dir");
    std::fs::create_dir_all(&empty_path).unwrap();

    // SAFETY: 单测进程内独占（无并发测试触碰同一 env 键）。
    unsafe {
        std::env::set_var("PATH", &empty_path);
        std::env::set_var("PIPX_BIN_DIR", exe.parent().unwrap());
        std::env::remove_var("PIPX_HOME");
        std::env::remove_var("CARGO_HOME");
    }

    let hit = ls_adapters::which_path("fake-yv7z-ls");
    let searched = ls_adapters::path_probe::searched_dirs();

    unsafe {
        std::env::remove_var("PATH");
        std::env::remove_var("PIPX_BIN_DIR");
    }

    let hit = hit.expect("常见安装目录里的 LS 必须被探测命中");
    assert!(
        hit.is_absolute(),
        "命中路径必须是绝对路径（可直接 ls-use 注册）: {}",
        hit.display()
    );
    assert_eq!(hit, exe, "应命中假 LS 本体");
    assert!(
        searched.iter().any(|d| d == exe.parent().unwrap()),
        "探测目录清单须含该常见安装目录: {searched:?}"
    );
    println!("[yv7z-probe] hit = {}", hit.display());
}

/// pip --user 的 Python Scripts 目录（Windows）——本机实测 pyright 装在
/// `%APPDATA%\Python\Python314\Scripts`，生态表原本漏掉 → 判「未安装」。
#[cfg(windows)]
#[test]
fn probe_finds_ls_in_python_user_scripts_dir() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, exe) = fake_ls_in_python_scripts_dir();
    let empty_path = dir.path().join("no-such-path-dir");
    std::fs::create_dir_all(&empty_path).unwrap();

    // SAFETY: 单测进程内独占（无并发测试触碰同一 env 键）。
    unsafe {
        std::env::set_var("PATH", &empty_path);
        std::env::set_var("APPDATA", dir.path());
        std::env::remove_var("PIPX_BIN_DIR");
        std::env::remove_var("PIPX_HOME");
        std::env::remove_var("CARGO_HOME");
    }

    let hit = ls_adapters::which_path("fake-yv7z-ls");

    unsafe {
        std::env::remove_var("PATH");
        std::env::remove_var("APPDATA");
    }

    let hit = hit.expect("pip --user Scripts 里的 LS 必须被探测命中");
    assert_eq!(hit, exe, "应命中假 LS 本体");
    println!("[yv7z-probe] hit = {}", hit.display());
}

/// 真机证据：本机 `%APPDATA%\Python\Python*\Scripts` 里有**只存在于该目录**的
/// 可执行文件（不在 PATH、不在生态表目录）→ 探测必须能命中它。
/// 无该目录的机器（如 CI）自动跳过，不产生假红。
#[cfg(windows)]
#[test]
fn probe_finds_real_machine_python_scripts_binary() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return;
    };
    let python_root = PathBuf::from(&appdata).join("Python");
    let Ok(entries) = std::fs::read_dir(&python_root) else {
        return;
    };
    // 找只存在于 Scripts 目录的可执行文件（生态目录 `~/.local/bin` 与 PATH 都没有）。
    let mut found = None;
    for entry in entries.flatten() {
        let scripts = entry.path().join("Scripts");
        let Ok(files) = std::fs::read_dir(&scripts) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("exe") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let home_local = std::env::var_os("USERPROFILE")
                .map(|h| {
                    PathBuf::from(h)
                        .join(".local")
                        .join("bin")
                        .join(path.file_name().unwrap_or_default())
                })
                .unwrap_or_default();
            if home_local.exists() {
                continue; // 生态表目录也有 → 不构成新证据
            }
            found = Some((stem.to_string(), path));
            break;
        }
        if found.is_some() {
            break;
        }
    }
    let Some((stem, expected)) = found else {
        println!("[yv7z-probe] 本机无 Python Scripts 独占可执行文件 → 跳过");
        return;
    };
    let hit = ls_adapters::which_path(&stem);
    assert_eq!(
        hit.as_deref(),
        Some(expected.as_path()),
        "本机 Python Scripts 里的 {stem} 必须被探测命中"
    );
    println!("[yv7z-probe] real machine hit = {}", expected.display());
}
