//! 文件 → LanguageId 自动探测（auto-install-design.md Task 31；原「PLAN Task 17」锚位有误，
//! 2026-09-21 文档回写轮已对齐）。
//!
//! 三层 fallback：
//! 1. 文件扩展名（→ LanguageId::from_extension）。
//! 2. 无扩展名时读文件首行的 shebang：`#!/usr/bin/env <lang>` / `#!/<path>/<lang>`。
//! 3. 文件名特殊匹配（Makefile / Dockerfile / .bashrc / .zshrc / ...）。
//!
//! 全部失败 → None。任何 I/O 错（权限 / 多字节路径 / 文件不存在）→ None（**0 panic**）。
//!
//! 放置：本模块放 ls-registry 而非 lsp-core，因为 LanguageId 在 ls-adapters 定义，
//! 而 lsp-core 按 ARCH §1 分层铁律不 import ls-adapters/ls-registry。把探测放在
//! 依赖方向最浅、能用 LanguageId 的位置（ls-registry）即可。

use std::path::Path;

use ls_adapters::LanguageId;

/// 文件名（含 dotfile）→ LanguageId 静态表（小写精确匹配）。
///
/// 仅收录真实会被打 LS 的文件名：bash dotfile 与 Dockerfile（bd 56a，含点后缀变体）。
/// CMakeLists.txt 等无扩展名 build 文件不覆盖（CPP 系 LS 按 build 文件 fallback 探测，
/// 不走本表）。
fn by_filename(name: &str) -> Option<LanguageId> {
    match name {
        // bash 系 dotfile —— shell 脚本，bash-language-server 接管。
        ".bashrc" | ".bash_profile" | ".zshrc" | ".profile" => Some(LanguageId::Bash),
        // Dockerfile 及点后缀变体（Dockerfile.dev / Dockerfile.prod 等，vscode-docker
        // 同款 `Dockerfile*` 惯例；大小写不敏感）。"dockerfile2" 这类无点粘连不命中。
        _ if name.eq_ignore_ascii_case("dockerfile") => Some(LanguageId::Docker),
        _ if name
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case("dockerfile.")) =>
        {
            Some(LanguageId::Docker)
        }
        _ => None,
    }
}

/// 路径/命令末段（兼容 `/` 与 `\` 分隔；rsplit 恒产至少一项）。
fn basename(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// shebang 解释器 → LanguageId。
///
/// ↖ mirror: ls_config.py@5eb24d66 FilenameMatcher.shebang_interpreters —— 解释器 =
/// `env` 之后第一个既非选项（非 `-` 开头）也非赋值（不含 `=`）的 token；basename 后
/// 剥 `.exe/.bat/.cmd` 与尾部 `[0-9.]`（python3 / python3.12 → python）。未声明解释器
/// 一律 None（用户可显式 --lang 覆盖）。
/// Δ `node|nodejs|deno|bun → TypeScript` 为本仓先于该上游提交的既有路由（§0.6-3 净提升
/// 保留，禁静默删除）。
fn by_shebang(hebang: &str) -> Option<LanguageId> {
    // 形如 `#!/usr/bin/env -S python3 -u` / `#!/usr/bin/python3.12` / `#!C:\py\python.exe`。
    let mut tokens = hebang.trim_start_matches("#!").split_whitespace();
    let first = tokens.next()?;
    let interp_raw = if basename(first) == "env" {
        tokens.find(|t| !t.starts_with('-') && !t.contains('='))?
    } else {
        first
    };
    let base = basename(interp_raw);
    let base = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".bat"))
        .or_else(|| base.strip_suffix(".cmd"))
        .unwrap_or(base);
    // 去版本号后缀（含点：python3.12 → python；node.js 尾部非数字不剥）。
    let interp = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    match interp {
        "python" | "pypy" => Some(LanguageId::Python),
        "ruby" => Some(LanguageId::Ruby),
        "perl" => Some(LanguageId::Perl),
        // Δ 保留既有路由（先于上游 5eb24d66 存在）。
        "node" | "nodejs" | "deno" | "bun" => Some(LanguageId::TypeScript),
        // shell 系（bash/POSIX sh/zsh）→ bash-language-server（tree-sitter-bash 解析）。
        "sh" | "bash" | "zsh" => Some(LanguageId::Bash),
        _ => None,
    }
}

/// 主入口：path → LanguageId。0 panic，全部失败返 None。
///
/// - `path` 仅看文件名/扩展名部分（不读盘检查 is_file；多字节路径不 panic）。
/// - 当扩展名为 None 或无命中时，才读 shebang（仅当路径有元数据或直读小缓冲）。
pub fn detect_language(path: &Path) -> Option<LanguageId> {
    let file_name = path.file_name()?.to_str()?;
    // 1. 扩展名
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && let Some(lang) = LanguageId::from_extension(ext)
    {
        return Some(lang);
    }
    // 2. 文件名特殊匹配
    if let Some(lang) = by_filename(file_name) {
        return Some(lang);
    }
    // 3. 无扩展名才试 shebang：读首行（仅前 256 字节）。I/O 错一律 None。
    if path.extension().is_none()
        && let Ok(mut f) = std::fs::File::open(path)
    {
        use std::io::Read;
        let mut buf = [0u8; 256];
        if let Ok(n) = f.read(&mut buf) {
            let head = std::str::from_utf8(&buf[..n]).unwrap_or("");
            if let Some(rest) = head.strip_prefix("#!") {
                // 取首行（截到 \n）
                let first = rest.lines().next().unwrap_or("");
                if let Some(lang) = by_shebang(first) {
                    return Some(lang);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn extension_routes_rs_py_ts_cpp_cs_java_md() {
        assert_eq!(
            detect_language(&PathBuf::from("a.rs")),
            Some(LanguageId::Rust)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.py")),
            Some(LanguageId::Python)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.ts")),
            Some(LanguageId::TypeScript)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.tsx")),
            Some(LanguageId::TypeScript)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.cpp")),
            Some(LanguageId::Cpp)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.cs")),
            Some(LanguageId::CSharp)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.java")),
            Some(LanguageId::Java)
        );
        assert_eq!(
            detect_language(&PathBuf::from("a.md")),
            Some(LanguageId::Markdown)
        );
    }

    #[test]
    fn extension_is_case_insensitive() {
        assert_eq!(
            detect_language(&PathBuf::from("Foo.CPP")),
            Some(LanguageId::Cpp)
        );
        assert_eq!(
            detect_language(&PathBuf::from("X.PY")),
            Some(LanguageId::Python)
        );
    }

    #[test]
    fn unknown_extension_returns_none_without_panic() {
        // 多字节路径也不应炸；这里只验 None。（曾用 a.lua 当未知扩展名样本，
        // W3 批收编 lua 后换 a.zzz——语义不变：真未知扩展名返回 None。）
        assert_eq!(detect_language(&PathBuf::from("a.zzz")), None);
        assert_eq!(detect_language(&PathBuf::from("a.txt")), None);
        assert_eq!(detect_language(&PathBuf::from("a")), None);
    }

    #[test]
    fn shebang_routes_python_and_node() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("script");
        std::fs::write(&p, "#!/usr/bin/env python\nprint('hi')\n").unwrap();
        assert_eq!(detect_language(&p), Some(LanguageId::Python));
        std::fs::write(&p, "#!/usr/bin/env node\nconsole.log(1)\n").unwrap();
        assert_eq!(detect_language(&p), Some(LanguageId::TypeScript));
    }

    #[test]
    fn shebang_unknown_interpreter_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("script");
        // fish 不在解释器声明清单（perl/ruby 自 5eb24d66 起收编，不再作未知样本）。
        std::fs::write(&p, "#!/usr/bin/env fish\necho hi\n").unwrap();
        assert_eq!(detect_language(&p), None);
    }

    #[test]
    fn missing_file_with_no_extension_does_not_panic() {
        // 不存在 + 无扩展名 → 走到 shebang 路径 → I/O 错返 None，0 panic。
        let p = PathBuf::from("Z:/nonexistent_path_xyz_12345");
        assert_eq!(detect_language(&p), None);
    }

    /// Wave 1：shell 系扩展名 / dotfile / shebang 全部归 Bash。
    #[test]
    fn wave1_bash_detection() {
        assert_eq!(
            detect_language(&PathBuf::from("deploy.sh")),
            Some(LanguageId::Bash)
        );
        assert_eq!(
            detect_language(&PathBuf::from("build.bash")),
            Some(LanguageId::Bash)
        );
        // dotfile：.bashrc / .zshrc / .profile → 文件名特殊匹配 → Bash。
        assert_eq!(
            detect_language(&PathBuf::from(".bashrc")),
            Some(LanguageId::Bash)
        );
        assert_eq!(
            detect_language(&PathBuf::from(".zshrc")),
            Some(LanguageId::Bash)
        );
        assert_eq!(
            detect_language(&PathBuf::from(".profile")),
            Some(LanguageId::Bash)
        );
        // shebang：`#!/bin/bash`（无扩展名脚本）→ Bash。
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("script");
        std::fs::write(&p, "#!/bin/bash\nset -euo pipefail\n").unwrap();
        assert_eq!(detect_language(&p), Some(LanguageId::Bash));
    }

    /// Wave 1：json / powershell / vue 扩展名。
    #[test]
    fn wave1_json_powershell_vue_detection() {
        assert_eq!(
            detect_language(&PathBuf::from("package.json")),
            Some(LanguageId::Json)
        );
        assert_eq!(
            detect_language(&PathBuf::from("tsconfig.jsonc")),
            Some(LanguageId::Json)
        );
        assert_eq!(
            detect_language(&PathBuf::from("script.ps1")),
            Some(LanguageId::PowerShell)
        );
        assert_eq!(
            detect_language(&PathBuf::from("module.psm1")),
            Some(LanguageId::PowerShell)
        );
        assert_eq!(
            detect_language(&PathBuf::from("manifest.psd1")),
            Some(LanguageId::PowerShell)
        );
        assert_eq!(
            detect_language(&PathBuf::from("App.vue")),
            Some(LanguageId::Vue)
        );
    }

    /// bd 56a 第一批：Dockerfile 文件名变体 + *.dockerfile / *.sql 扩展名。
    #[test]
    fn batch56a_docker_sql_detection() {
        // Dockerfile 主形态（无扩展名 → 文件名探测）。
        assert_eq!(
            detect_language(&PathBuf::from("Dockerfile")),
            Some(LanguageId::Docker)
        );
        // 点后缀变体（vscode-docker `Dockerfile*` 惯例）。
        assert_eq!(
            detect_language(&PathBuf::from("Dockerfile.dev")),
            Some(LanguageId::Docker)
        );
        assert_eq!(
            detect_language(&PathBuf::from("dockerfile.prod")),
            Some(LanguageId::Docker)
        );
        // 大小写不敏感。
        assert_eq!(
            detect_language(&PathBuf::from("DOCKERFILE")),
            Some(LanguageId::Docker)
        );
        // *.dockerfile 扩展名形态。
        assert_eq!(
            detect_language(&PathBuf::from("app.dockerfile")),
            Some(LanguageId::Docker)
        );
        // .sql 扩展名。
        assert_eq!(
            detect_language(&PathBuf::from("schema.sql")),
            Some(LanguageId::Sql)
        );
        // 无点粘连（dockerfile2）不算 Dockerfile 变体；未知扩展名不受牵连。
        assert_eq!(detect_language(&PathBuf::from("dockerfile2")), None);
        assert_eq!(detect_language(&PathBuf::from("readme.dockerfilex")), None);
    }

    /// A6（上游 5eb24d66）：env -S / VAR=val 过滤 + 版本后缀剥离（含点）+ ruby/perl 收编。
    #[test]
    fn shebang_env_s_and_assignments_resolve_interpreter() {
        assert_eq!(
            by_shebang("#!/usr/bin/env -S python3 -u"),
            Some(LanguageId::Python)
        );
        assert_eq!(
            by_shebang("#!/usr/bin/env FOO=1 python3"),
            Some(LanguageId::Python)
        );
        assert_eq!(
            by_shebang("#!/usr/bin/python3.12"),
            Some(LanguageId::Python)
        );
        assert_eq!(by_shebang("#!/bin/bash"), Some(LanguageId::Bash));
        assert_eq!(by_shebang("#!/usr/bin/env ruby"), Some(LanguageId::Ruby));
        assert_eq!(by_shebang("#!/usr/bin/perl"), Some(LanguageId::Perl));
    }

    /// A6：畸形 / 未声明解释器 → None。契约原文的 `env node → None` 断言被 §0.6-3
    /// 覆盖（node→TS 是本仓既有 Δ 路由，见 node_deno_bun_shebang_route_preserved），
    /// 未声明样本换 fish。
    #[test]
    fn shebang_unknown_and_malformed_stay_none() {
        assert_eq!(by_shebang("#!/usr/bin/env -S"), None);
        assert_eq!(by_shebang("#!"), None);
        assert_eq!(by_shebang("#!/usr/bin/env fish"), None);
    }

    /// A6：版本剥离只吃尾部 [0-9.]，不吃名字主体的点（node.js ≠ node）。
    #[test]
    fn version_suffix_strip_does_not_eat_dotted_names() {
        assert_eq!(by_shebang("#!/usr/bin/env node.js"), None);
    }

    /// Δ（§0.6-3 净提升保留）：node/deno/bun shebang → TypeScript 路由先于上游
    /// 5eb24d66 存在，重写不得静默删除。
    #[test]
    fn node_deno_bun_shebang_route_preserved() {
        assert_eq!(
            by_shebang("#!/usr/bin/env node"),
            Some(LanguageId::TypeScript)
        );
        assert_eq!(
            by_shebang("#!/usr/bin/env deno"),
            Some(LanguageId::TypeScript)
        );
        assert_eq!(by_shebang("#!/usr/bin/bun"), Some(LanguageId::TypeScript));
    }
}
