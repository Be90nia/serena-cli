//! 常见安装目录探测（PATH 之外的生态落点）。
//!
//! bd serena-rust-yv7z：uv tool / pipx / pip(--user) / `CARGO_HOME` 的默认落点常年
//! 不在 PATH——盲测实录 pyright 落 `%USERPROFILE%\.local\bin`、gopls 落
//! `%GOPATH%\bin`，一律被判「未安装」→ 用户得自己猜绝对路径再 `ls-use`。
//! 命中即直接用（不必用户先注册）；找不到时错误信息给出可粘贴的绝对路径。
//!
//! 与 lib.rs 的 `ecosystem_bin_dirs`（GOPATH/bin · `~/.local/bin` · `~/.cargo/bin`
//! · npm 全局 bin）互补：本模块补 **pipx 落点**、**pip --user / pipx venv 的
//! Python Scripts** 与 **`CARGO_HOME` 覆盖**——三者是生态表漏掉、而 LS 工具真正常驻
//! 的地方。
//!
//! 平台事实（pipx 官方文档）：`PIPX_BIN_DIR` 默认 `~/.local/bin`；`PIPX_HOME`
//! 默认 Windows `%LOCALAPPDATA%\pipx\pipx`、Unix `~/.local/share/pipx`；venv 实体在
//! `$PIPX_HOME/venvs/<pkg>`（Windows `Scripts\`、Unix `bin\`）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// 可执行扩展名形态（与 `which_no_unc` 同款：Windows .exe/.cmd/.bat；Unix 裸文件）。
fn exe_exts() -> &'static [&'static str] {
    if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    }
}

/// 探测输入（env 注入 → 单测可用临时目录构造，禁污染真实环境）。
#[derive(Default)]
pub(crate) struct ProbeEnv {
    pub home: Option<OsString>,
    pub appdata: Option<OsString>,
    pub local_appdata: Option<OsString>,
    pub pipx_bin: Option<OsString>,
    pub pipx_home: Option<OsString>,
    pub cargo_home: Option<OsString>,
}

impl ProbeEnv {
    /// 生产路径：从进程环境读取。
    pub(crate) fn from_env() -> Self {
        Self {
            home: std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")),
            appdata: std::env::var_os("APPDATA"),
            local_appdata: std::env::var_os("LOCALAPPDATA"),
            pipx_bin: std::env::var_os("PIPX_BIN_DIR"),
            pipx_home: std::env::var_os("PIPX_HOME"),
            cargo_home: std::env::var_os("CARGO_HOME"),
        }
    }
}

/// 追加且去重（目录顺序 = 优先级序，保留先出现者）。
fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// 常见安装目录候选（优先级序；纯函数 → env 注入供单测）。
///
/// - pipx：`PIPX_BIN_DIR` → `PIPX_HOME/bin` → Windows `%LOCALAPPDATA%\pipx\bin`
///   / Unix `~/.local/bin`（官方默认落点）。
/// - pipx venv 实体：`$PIPX_HOME/venvs/*/Scripts`（Windows）/ `*/bin`（Unix）——
///   venv 里的真身 exe（shim 只在 PIPX_BIN_DIR）。
/// - Python 脚本目录：`%APPDATA%\Python\Python*\Scripts`（pip --user）与
///   `%LOCALAPPDATA%\Programs\Python\Python*\Scripts`（系统级 pip）——`pip
///   install pyright` 的 `pyright-langserver.exe` 落这里，生态表完全没有。
/// - cargo：`CARGO_HOME/bin`（env 覆盖是常漏的一条；未设时 `~/.cargo/bin` 由
///   lib.rs 的生态表兜底，此处不重复）。
pub(crate) fn common_install_dirs(env: &ProbeEnv) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();

    if let Some(bin) = &env.pipx_bin {
        push_unique(&mut dirs, PathBuf::from(bin));
    } else if let Some(home) = &env.pipx_home {
        push_unique(&mut dirs, PathBuf::from(home).join("bin"));
    } else if let Some(la) = &env.local_appdata {
        if cfg!(windows) {
            push_unique(&mut dirs, PathBuf::from(la).join("pipx").join("bin"));
        }
    } else if let Some(home) = &env.home
        && !cfg!(windows)
    {
        push_unique(&mut dirs, PathBuf::from(home).join(".local").join("bin"));
    }

    if let Some(ch) = &env.cargo_home {
        push_unique(&mut dirs, PathBuf::from(ch).join("bin"));
    }

    for dir in python_script_dirs(env.appdata.as_deref(), env.local_appdata.as_deref()) {
        push_unique(&mut dirs, dir);
    }
    for dir in pipx_venv_dirs(env.pipx_home.as_deref()) {
        push_unique(&mut dirs, dir);
    }

    dirs
}

/// Python 脚本目录（Windows：pip --user / 系统级 pip；Unix 无此形态）。
fn python_script_dirs(
    appdata: Option<&std::ffi::OsStr>,
    local_appdata: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for base in [
        appdata.map(|a| Path::new(a).join("Python")),
        local_appdata.map(|a| Path::new(a).join("Programs").join("Python")),
    ]
    .into_iter()
    .flatten()
    {
        out.extend(versioned_subdirs(&base, "Scripts"));
    }
    out
}

/// pipx venv 实体目录（`$PIPX_HOME/venvs/<pkg>/Scripts|bin`）。
fn pipx_venv_dirs(pipx_home: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let Some(home) = pipx_home else {
        return Vec::new();
    };
    let venvs = Path::new(home).join("venvs");
    let sub = if cfg!(windows) { "Scripts" } else { "bin" };
    versioned_subdirs(&venvs, sub)
}

/// `base` 下形如 `Python3.13` / `pkg-name` 的子目录里的 `<sub>` 目录（仅存在者）。
fn versioned_subdirs(base: &Path, sub: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let target = path.join(sub);
        if target.is_dir() {
            out.push(target);
        }
    }
    out
}

/// 在候选目录里查 `name`，返回全部命中（目录优先级序）。
pub(crate) fn find_in_common_dirs(name: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    let exts = exe_exts();
    let mut hits = Vec::new();
    for dir in dirs {
        for ext in exts {
            let mut candidate = dir.join(name);
            if !ext.is_empty() {
                candidate.set_extension(&ext[1..]);
            }
            if candidate.is_file() {
                hits.push(candidate);
                break;
            }
        }
    }
    hits
}

/// 错误信息用「绝对路径清单」：每个候选目录给一条**预期**的二进制绝对路径
/// （`<dir>/<name><ext>`）——用户按此可直接 `ls-use` 注册自己盘上的那份
/// （`not_installed_error` 把清单接在 hint 后面）。目录不存在也列：那是「装它应该
/// 落在哪」的答案，正是用户自己猜不出来的部分。
pub(crate) fn candidate_paths(dirs: &[PathBuf], name: &str) -> Vec<PathBuf> {
    let exts = exe_exts();
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let mut candidate = dir.join(name);
        if let Some(ext) = exts.first()
            && !ext.is_empty()
        {
            candidate.set_extension(&ext[1..]);
        }
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// 跨 crate 入口：当前进程环境下已知的常见安装目录（绝对路径）。
pub fn searched_dirs() -> Vec<PathBuf> {
    common_install_dirs(&ProbeEnv::from_env())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 纯函数形态：env 注入（临时目录形态的路径）→ 目录清单含 pipx / CARGO_HOME。
    #[test]
    fn common_install_dirs_from_env_injection() {
        let env = ProbeEnv {
            home: Some(std::ffi::OsString::from("H:/home")),
            appdata: Some(std::ffi::OsString::from("A:/AppData")),
            local_appdata: Some(std::ffi::OsString::from("L:/Local")),
            pipx_bin: Some(std::ffi::OsString::from("P:/pipx/bin")),
            pipx_home: None,
            cargo_home: Some(std::ffi::OsString::from("C:/cargo")),
        };
        let dirs = common_install_dirs(&env);
        assert_eq!(dirs[0], PathBuf::from("P:/pipx/bin"));
        assert!(
            dirs.contains(&PathBuf::from("C:/cargo/bin")),
            "CARGO_HOME/bin 必须在列: {dirs:?}"
        );
    }

    /// PIPX_HOME 显式设置 → bin 目录取 `PIPX_HOME/bin`。
    #[test]
    fn pipx_home_env_wins_over_default() {
        let env = ProbeEnv {
            pipx_home: Some(std::ffi::OsString::from("X:/pipxhome")),
            ..Default::default()
        };
        let dirs = common_install_dirs(&env);
        assert_eq!(dirs[0], PathBuf::from("X:/pipxhome/bin"));
    }

    /// 命中判定：临时目录里的假二进制被找到（不依赖真实 PATH）。
    #[test]
    fn find_in_common_dirs_locates_binary_in_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "fake-eco-ls.exe"
        } else {
            "fake-eco-ls"
        };
        std::fs::write(dir.path().join(name), b"#!/bin/sh\n").unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        let hits = find_in_common_dirs("fake-eco-ls", &dirs);
        assert_eq!(hits.len(), 1, "temp 目录内应命中: {hits:?}");
        assert!(hits[0].is_file());
    }

    /// 未命中时也给出预期绝对路径（供错误信息直接粘贴注册）。
    #[test]
    fn candidate_paths_gives_absolute_expected_path() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        let paths = candidate_paths(&dirs, "missing-ls");
        assert_eq!(paths.len(), 1);
        assert!(paths[0].is_absolute(), "必须是绝对路径: {paths:?}");
        assert!(paths[0].to_string_lossy().contains("missing-ls"));
    }

    /// 目录不存在也列路径——用户要的是「装它该落在哪」的答案。
    #[test]
    fn candidate_paths_includes_missing_dirs() {
        let paths = candidate_paths(&[PathBuf::from("Z:/absent/xyz")], "missing-ls");
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert!(paths[0].to_string_lossy().contains("missing-ls"));
    }

    /// pipx venv 实体目录：临时目录造 `venvs/<pkg>/Scripts` → 进清单（Windows 形态）。
    #[test]
    fn pipx_venv_scripts_dir_discovered() {
        if !cfg!(windows) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let scripts = home.path().join("venvs").join("mytool").join("Scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let env = ProbeEnv {
            pipx_home: Some(home.path().as_os_str().to_os_string()),
            ..Default::default()
        };
        let dirs = common_install_dirs(&env);
        assert!(
            dirs.contains(&scripts),
            "pipx venv Scripts 必须在列: {dirs:?}"
        );
    }

    /// pip --user 的 Python Scripts：临时目录造 `Python3.13/Scripts` → 进清单。
    #[test]
    fn python_user_scripts_dir_discovered() {
        if !cfg!(windows) {
            return;
        }
        let appdata = tempfile::tempdir().unwrap();
        let scripts = appdata
            .path()
            .join("Python")
            .join("Python3.13")
            .join("Scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let env = ProbeEnv {
            appdata: Some(appdata.path().as_os_str().to_os_string()),
            ..Default::default()
        };
        let dirs = common_install_dirs(&env);
        assert!(
            dirs.contains(&scripts),
            "pip --user Scripts 必须在列: {dirs:?}"
        );
    }
}
