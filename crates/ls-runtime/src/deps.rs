//! 运行时依赖下载器：URL 矩阵 + sha256 校验。
//!
//! PLAN Task 18 落地 MVP：URL 矩阵 + sha256 校验 + 解压 + PATH 回退。
//!
//! MVP 范围（PLAN Task 18 当前阶段）：
//! - 仅 clangd 一个 LS（其他 LS 加时按 `clangd_url_for` 模板复制）
//! - URL 矩阵硬编码 4 个主流平台（Windows x64, Linux x64, macOS x64/aarch64）
//! - 提供 `verify_sha256(bytes, expected)` 给 download 流程调用（**未实现实际下载**）
//! - 提供 `clangd_install_hint()` 给 adapter 错误信息
//!
//! 真实校验走 `std::process::Command` 调系统 `certutil` / `sha256sum` /
//! `shasum -a 256`（ARCH §8 禁第三方依赖，与项目 npm shim 调系统命令风格一致）。
//!
//! Task 22d sha256 真值口径（Phase 4 基建）：
//! - A 类 download 条目 24 条真值已搬到 `crates/ls-registry/servers.toml`，由
//!   `tests/servers_toml_coverage.rs::new_download_entries_parse_with_complete_fields`
//!   闸门校验 64-hex 长度 + 字符集 + url/sha 1:1 配对。锚源见 `local/ls-download-matrix.md`。
//! - rust-analyzer 4 平台已在下面 `rust_analyzer_release_for` 真值填齐（GitHub
//!   API assets[].digest）。
//! - clangd 4 平台仍**占位空串**——LLVM 官方 release 资产**无 SHA256SUMS 旁文件**
//!   （`releases.llvm.org` 不签二级制品），上游 serena
//!   `downloaded_dependency_hashes.json` 也不含 clangd 条目。设计 §2.9：sha 未知 →
//!   拒绝 auto-install，仅 `--allow-unsigned-sha` 人类显式越狱——假 hash 必败校验
//!   更危险（错把 LLVM 资产挂掉就成 P0）。
//! - 后续 LS 加进来时按 `clangd_release_for` 模板复制，sha 真值表见 ls-download-matrix。

/// 平台标识（与 `std::env::consts::OS` 对齐，但显式枚举便于测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Os {
    Windows,
    Linux,
    Macos,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

/// 架构标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn current() -> Self {
        if cfg!(target_arch = "x86_64") {
            Arch::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Arch::Aarch64
        } else {
            Arch::X86_64
        }
    }
}

/// clangd 下载信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClangdRelease {
    pub url: &'static str,
    pub sha256: &'static str,
    pub binary_path: &'static str,
}

/// clangd 版本（写死。MVP 阶段不加 update 流程）。
///
/// bd 1sx5（18.1.5 → 19.1.7）兼容性说明：LLVM 19.1.x 起 Linux/macOS x64 的
/// release 资产换用新式命名 `LLVM-<ver>-<OS>-<ARCH>.tar.xz`（旧式
/// `clang+llvm-<ver>-<triple>` 在这些目标不再发布；Windows x64 仍保留旧式）。
/// 顶层目录 = 包文件名——release/19.x 分支 `.github/workflows/release-binaries.yml`
/// :117 生成 basename、:208 `BOOTSTRAP_CPACK_PACKAGE_FILE_NAME` 用同名打 CPack 包
/// （CPack 顶层目录 = 包名，18.1.5 旧式包同机制先例），bin 路径随之 `<包名>/bin/clangd`。
/// clangd 协议面（documentSymbol 探针 / hover / diagnosticProvider pull）在 19.x
/// 无破坏性变更；sha256 仍留空（见下），首启走 `--allow-unsigned-sha` 越狱或系统包管理器。
#[allow(dead_code)]
const CLANGD_VERSION: &str = "19.1.7";

/// clangd (Os, Arch) → (url, sha256) 矩阵。
///
/// 锚：llvm.org 官方 release 路径 + 上游 solidlsp `language_servers/clangd/clangd.py`
/// 的 `find_clangd` 行为（先 PATH 后下载）。
///
/// sha256 **空串 = 未知**（auto-install-design §2.9：未知 → 拒绝 auto，仅
/// `--allow-unsigned-sha` 越狱）。上游 serena 的 `downloaded_dependency_hashes.json`
/// 不含 clangd 条目（无官方一手来源），故按设计留空——假 hash 必败校验更危险。
pub fn clangd_release_for(os: Os, arch: Arch) -> Option<ClangdRelease> {
    let _ = os; // 矩阵键；当前 4 条目均 x86_64/aarch64 显式列出
    match (os, arch) {
        (Os::Windows, Arch::X86_64) => Some(ClangdRelease {
            url: "https://github.com/llvm/llvm-project/releases/download/llvmorg-19.1.7/clang+llvm-19.1.7-x86_64-pc-windows-msvc.tar.xz",
            sha256: "",
            binary_path: "clang+llvm-19.1.7-x86_64-pc-windows-msvc/bin/clangd.exe",
        }),
        (Os::Linux, Arch::X86_64) => Some(ClangdRelease {
            url: "https://github.com/llvm/llvm-project/releases/download/llvmorg-19.1.7/LLVM-19.1.7-Linux-X64.tar.xz",
            sha256: "",
            binary_path: "LLVM-19.1.7-Linux-X64/bin/clangd",
        }),
        (Os::Macos, Arch::X86_64) => Some(ClangdRelease {
            url: "https://github.com/llvm/llvm-project/releases/download/llvmorg-19.1.7/LLVM-19.1.7-macOS-X64.tar.xz",
            sha256: "",
            binary_path: "LLVM-19.1.7-macOS-X64/bin/clangd",
        }),
        (Os::Macos, Arch::Aarch64) => Some(ClangdRelease {
            url: "https://github.com/llvm/llvm-project/releases/download/llvmorg-19.1.7/LLVM-19.1.7-macOS-ARM64.tar.xz",
            sha256: "",
            binary_path: "LLVM-19.1.7-macOS-ARM64/bin/clangd",
        }),
        (Os::Windows, Arch::Aarch64) | (Os::Linux, Arch::Aarch64) => None,
    }
}

/// rust-analyzer (Os, Arch) → (url, sha256, 压缩形态) 矩阵。
///
/// 真值锚：GitHub API `assets[].digest`（rust-lang/rust-analyzer tag **2026-09-07**，
/// 2026-09-19 查询）——rust-analyzer release 无 SHA256SUMS 文件，API digest 即官方分发锚。
/// 形态：Windows `.zip`；其余 `.gz`（单文件 gzip，非 tar 容器）。
pub fn rust_analyzer_release_for(os: Os, arch: Arch) -> Option<RustAnalyzerRelease> {
    match (os, arch) {
        (Os::Windows, Arch::X86_64) => Some(RustAnalyzerRelease {
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-09-07/rust-analyzer-x86_64-pc-windows-msvc.zip".into(),
            sha256: "cd3dddd580edac199c5e84c6cceb3addea32769c25cb6b597024a200b3359b05".into(),
            archive: crate::install::ArchiveKind::Zip,
            bin_name: "rust-analyzer.exe".into(),
        }),
        (Os::Linux, Arch::X86_64) => Some(RustAnalyzerRelease {
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-09-07/rust-analyzer-x86_64-unknown-linux-gnu.gz".into(),
            sha256: "a3500183aa08bf740c0da6e030ad262d4cfa1c19e7ce195ab5f772bdf9ddfb12".into(),
            archive: crate::install::ArchiveKind::SingleGz,
            bin_name: "rust-analyzer".into(),
        }),
        (Os::Macos, Arch::X86_64) => Some(RustAnalyzerRelease {
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-09-07/rust-analyzer-x86_64-apple-darwin.gz".into(),
            sha256: "41161c05bd7e2396a5cea86a691d37919ec0af331a06bbdc0f323979034f9dad".into(),
            archive: crate::install::ArchiveKind::SingleGz,
            bin_name: "rust-analyzer".into(),
        }),
        (Os::Macos, Arch::Aarch64) => Some(RustAnalyzerRelease {
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-09-07/rust-analyzer-aarch64-apple-darwin.gz".into(),
            sha256: "16e9b2af9db7c0ce015ffe88f85db27669b05c84887a59c737d697d2c5f8d349".into(),
            archive: crate::install::ArchiveKind::SingleGz,
            bin_name: "rust-analyzer".into(),
        }),
        _ => None,
    }
}

/// rust-analyzer release 条目（install.rs 需要的信息平铺）。
pub struct RustAnalyzerRelease {
    pub url: String,
    pub sha256: String,
    pub archive: crate::install::ArchiveKind,
    pub bin_name: String,
}

/// 用户安装失败时的 hint（ARCHITECTURE §6 `ToolError::NotInstalled.hint`）。
pub fn clangd_install_hint() -> &'static str {
    "install clangd 19.1.7 from https://github.com/llvm/llvm-project/releases/tag/llvmorg-19.1.7 \
     or via system package manager (apt: clangd-19, brew: llvm@19, choco: llvm)"
}

/// 验证下载字节的 sha256（hex 格式，64 字符）。
///
/// ponytail: 不引 sha2 crate —— ARCHITECTURE §8 禁第三方依赖。改走
/// `std::process::Command` 调系统工具（`certutil` / `sha256sum` / `shasum -a 256`）。
/// 字节先落临时文件再交给工具；进程退码非 0 或 stdout 找不到 64 hex 行 → Err。
pub fn verify_sha256(bytes: &[u8], expected: &str) -> Result<(), String> {
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid sha256 (expected 64 hex chars): {expected:?}"
        ));
    }
    let actual = sha256_hex(bytes)?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let exp_prefix = &expected[..8];
        let act_prefix = &actual[..8];
        Err(format!(
            "sha256 mismatch: expected {exp_prefix}…, got {act_prefix}… (expected={expected}, actual={actual})"
        ))
    }
}

/// 计算字节流的 sha256（小写 hex），平台分支走系统工具。
///
/// SEC-4（bd i8jh / CWE-377）：临时文件走 `tempfile::NamedTempFile`——随机名 +
/// O_EXCL + Unix 0600，杜绝多用户共享 /tmp 上可预测名（pid 可跨用户观测）被
/// 预置 symlink clobber；drop 即删，含错误路径无残留。
#[cfg_attr(test, allow(dead_code))]
fn sha256_hex(bytes: &[u8]) -> Result<String, String> {
    // certutil（Windows）拒收 0 字节文件（ERROR_FILE_INVALID）—— 公开常量兜底。
    if bytes.is_empty() {
        return Ok("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string());
    }

    let tmp = sha_tempfile(bytes)?.into_temp_path(); // 关句柄保路径（Windows：certutil 与我方句柄共享冲突 = 0x80070020）
    let path = tmp.to_path_buf();
    let output = run_sha256_tool(&path)?;
    drop(tmp); // TempPath drop = 删临时文件
    extract_sha256_hex(&output.stdout)
}

/// SEC-4 单测锚 `sha_tempfile`：随机名 + 属主专用（Unix 0600）+ O_EXCL 的
/// sha256 临时文件。
fn sha_tempfile(bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new().map_err(|e| format!("sha256 tempfile: {e}"))?;
    f.write_all(bytes)
        .and_then(|_| f.flush())
        .map_err(|e| format!("sha256 tempfile write: {e}"))?;
    Ok(f)
}

/// bd serena-rust-4pg9：certutil/shasum/sha256sum 是外部系统工具——并行套件高负载
/// 下偶发瞬时失败（AV 共享冲突 / spawn 抖动）或长时间不退出，曾是 e2e_sha256_real
/// 套件唯一不受控依赖（临时目录 pid+计数唯一、sweep 带 age 阈值，均无竞态）。
/// 调用点统一限时 + 瞬时失败退避重试；「sha256 mismatch」类确定性校验判定在
/// verify_sha256 比对层，本层重试不可能吞掉真校验失败。
const SHA_TOOL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const SHA_TOOL_ATTEMPTS: u32 = 3;

/// 带限时与瞬时错误重试的工具调用（spawn 失败 / 非零退出 / 超时均算瞬时）。
fn run_sha256_tool(path: &std::path::Path) -> Result<std::process::Output, String> {
    let mut last_err = "sha256 tool: no attempt made".to_string();
    for attempt in 0..SHA_TOOL_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50 * 3u64.pow(attempt - 1)));
        }
        match run_with_timeout(sha_tool_command(path), SHA_TOOL_TIMEOUT) {
            Ok(out) if out.status.success() => return Ok(out),
            Ok(out) => {
                last_err = format!(
                    "sha256 tool exit {:?}: stderr={} (attempt {}/{SHA_TOOL_ATTEMPTS})",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).trim(),
                    attempt + 1
                );
            }
            Err(e) => {
                last_err = format!(
                    "sha256 tool run: {e} (attempt {}/{SHA_TOOL_ATTEMPTS})",
                    attempt + 1
                );
            }
        }
    }
    Err(last_err)
}

#[cfg(windows)]
fn sha_tool_command(path: &std::path::Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("certutil");
    cmd.args(["-hashfile", &path.to_string_lossy(), "SHA256"]);
    cmd
}

#[cfg(target_os = "macos")]
fn sha_tool_command(path: &std::path::Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("shasum");
    cmd.args(["-a", "256", &path.to_string_lossy()]);
    cmd
}

#[cfg(all(unix, not(target_os = "macos")))]
fn sha_tool_command(path: &std::path::Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("sha256sum");
    cmd.arg(path.as_os_str());
    cmd
}

/// `Command::output()` 的限时版：spawn 后轮询 `try_wait`，超时 kill 返 TimedOut；
/// 双读线程收 stdout/stderr 防「子进程写满管道卡住 + 主线程等退出」互等死锁。
/// kill 只终止本进程——certutil/shasum/sha256sum 均不生孙进程，EOF 即达。
fn run_with_timeout(
    mut cmd: std::process::Command,
    cap: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    fn drain<R: Read>(mut p: R) -> Vec<u8> {
        let mut v = Vec::new();
        let _ = p.read_to_end(&mut v);
        v
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let out_pipe = child.stdout.take().expect("stdout piped");
    let err_pipe = child.stderr.take().expect("stderr piped");
    let t_out = std::thread::spawn(move || drain(out_pipe));
    let t_err = std::thread::spawn(move || drain(err_pipe));
    let deadline = std::time::Instant::now() + cap;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("sha256 tool did not exit within {cap:?}"),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let stdout = t_out
        .join()
        .map_err(|_| std::io::Error::other("stdout reader panicked"))?;
    let stderr = t_err
        .join()
        .map_err(|_| std::io::Error::other("stderr reader panicked"))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// 从 stdout 抽取第一个 64 hex 字符行。
fn extract_sha256_hex(stdout: &[u8]) -> Result<String, String> {
    for raw in stdout.split(|b| *b == b'\n') {
        let line = match std::str::from_utf8(raw) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        // certutil 输出 hash 独占一行；sha256sum/shasum 是 "<hash>  <filename>"。
        // 统一取行首 64 hex（三种工具的 hash 都顶格开头）。
        if trimmed.len() >= 64 {
            let candidate = &trimmed[..64];
            if candidate.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(candidate.to_ascii_lowercase());
            }
        }
    }
    Err(format!(
        "sha256 tool output missing 64-hex line: {:?}",
        String::from_utf8_lossy(stdout)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_matrix_covers_mainstream_platforms() {
        for os in [Os::Windows, Os::Linux, Os::Macos] {
            let release = clangd_release_for(os, Arch::X86_64).expect("x86_64 must be supported");
            assert!(release.url.starts_with("https://"));
            assert!(release.url.contains(CLANGD_VERSION));
            assert!(release.binary_path.contains("clangd"));
        }
        assert!(clangd_release_for(Os::Macos, Arch::Aarch64).is_some());
        assert!(clangd_release_for(Os::Windows, Arch::Aarch64).is_none());
        assert!(clangd_release_for(Os::Linux, Arch::Aarch64).is_none());
    }

    #[test]
    fn current_platform_has_release() {
        let release = clangd_release_for(Os::current(), Arch::current());
        // Linux-Aarch64 等上游无官方资产的平台矩阵显式 None（本文件头设计）——
        // 原生 arm runner 跑到这里必须跳过而非失败（v0.3.0 CI arm-gnu 剥出）。
        if release.is_none() {
            assert_eq!(Os::current(), Os::Linux, "仅 Linux-Aarch64 允许无资产");
            assert_eq!(Arch::current(), Arch::Aarch64);
            return;
        }
        assert!(release.is_some(), "current platform must have release");
        if let Some(r) = release {
            assert!(r.url.starts_with("https://"));
            // §2.9 语义：空 = 未知（UnsignedRefused 门）；非空必须 64hex。
            assert!(
                r.sha256.is_empty() || r.sha256.len() == 64,
                "sha256 must be empty (unknown) or 64 hex chars"
            );
        }
    }

    #[test]
    fn rust_analyzer_matrix_pins_official_digests() {
        for (os, arch) in [
            (Os::Windows, Arch::X86_64),
            (Os::Linux, Arch::X86_64),
            (Os::Macos, Arch::X86_64),
            (Os::Macos, Arch::Aarch64),
        ] {
            let r = rust_analyzer_release_for(os, arch).expect("4 主流平台必须有条目");
            assert_eq!(
                r.sha256.len(),
                64,
                "rust-analyzer 真值已锚定（GitHub digest）"
            );
            assert!(r.url.contains("2026-09-07"), "版本钉死: {}", r.url);
            assert!(r.url.starts_with("https://github.com/rust-lang/"));
        }
        assert!(rust_analyzer_release_for(Os::Windows, Arch::Aarch64).is_none());
    }

    #[test]
    fn extract_accepts_sha256sum_hash_filename_line() {
        // linux sha256sum / macos shasum 输出 "<hash>  <filename>"——hash 后跟
        // 文件名，不再是 64 字符独占行（v0.2.0 CI linux 实锤）。
        let out = b"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824  /tmp/x.bin\n";
        assert_eq!(
            extract_sha256_hex(out).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn sha256_rejects_non_hex() {
        let err = verify_sha256(b"", "abc123").unwrap_err();
        assert!(err.contains("invalid sha256"));
        let err = verify_sha256(b"", &"g".repeat(64)).unwrap_err();
        assert!(err.contains("invalid sha256"));
    }

    #[test]
    fn sha256_real_hello_vector() {
        // RFC 3174 / NIST FIPS 180-2 已知向量："hello" → 2cf24dba…b9824。
        let expected = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify_sha256(b"hello", expected).is_ok());
    }

    #[test]
    fn sha256_real_empty_bytes() {
        // 空输入的 SHA-256（公开向量）。
        let expected = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(verify_sha256(b"", expected).is_ok());
    }

    #[test]
    fn sha256_mismatch_reports_prefixes() {
        let bad = "0000000000000000000000000000000000000000000000000000000000000000";
        let err = verify_sha256(b"hello", bad).unwrap_err();
        assert!(err.contains("sha256 mismatch"), "msg: {err}");
        // 实际 hash 前 8 字符必须出现，供诊断。
        assert!(
            err.contains("2cf24dba"),
            "expected actual=2cf24dba in msg, got: {err}"
        );
        // expected 前 8 字符也必须出现。
        assert!(err.contains("00000000"), "expected prefix in msg: {err}");
    }

    #[test]
    fn sha256_case_insensitive() {
        // 大写 expected 也应通过（系统工具返小写）。
        let upper = "2CF24DBA5FB0A30E26E83B2AC5B9E29E1B161E5C1FA7425E73043362938B9824";
        assert!(verify_sha256(b"hello", upper).is_ok());
    }

    #[test]
    fn install_hint_mentions_version() {
        let hint = clangd_install_hint();
        assert!(hint.contains("19.1.7"));
        assert!(hint.contains("install"));
    }

    /// bd 1sx5：版本钉单测——CLANGD_VERSION 与矩阵 URL/binary_path 三处同版
    /// （升版只改一处会在此红）。无本机 clangd 也可跑的纯常量断言。
    #[test]
    fn clangd_version_pinned_across_matrix() {
        assert_eq!(CLANGD_VERSION, "19.1.7");
        for (os, arch) in [
            (Os::Windows, Arch::X86_64),
            (Os::Linux, Arch::X86_64),
            (Os::Macos, Arch::X86_64),
            (Os::Macos, Arch::Aarch64),
        ] {
            let r = clangd_release_for(os, arch).expect("4 主流平台必须有条目");
            assert!(
                r.url.contains("llvmorg-19.1.7"),
                "URL 必须钉 19.1.7: {}",
                r.url
            );
            assert!(
                r.binary_path.contains("19.1.7"),
                "binary_path 顶层目录必须含版本（CPack 包名 = 顶层目录）: {}",
                r.binary_path
            );
        }
    }

    #[test]
    fn urls_are_distinct_per_platform() {
        let urls: Vec<&str> = [
            clangd_release_for(Os::Windows, Arch::X86_64),
            clangd_release_for(Os::Linux, Arch::X86_64),
            clangd_release_for(Os::Macos, Arch::X86_64),
            clangd_release_for(Os::Macos, Arch::Aarch64),
        ]
        .iter()
        .map(|r| r.as_ref().expect("supported").url)
        .collect();
        let mut uniq = urls.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), urls.len(), "每个 platform URL 必须唯一");
    }

    /// Task 22d：clangd 4 平台 sha256 必须**全部为空**——这是已知的 known-unknown，
    /// 不是占位假值。设计 §2.9 门：empty → 拒绝 auto-install，仅
    /// `--allow-unsigned-sha` 越狱。锚源 LLVM 官方 release 资产无 SHA256SUMS 旁
    /// 文件（`releases.llvm.org` 不签二级制品），上游 serena 内嵌 hash-DB 也不含
    /// clangd 条目。
    #[test]
    fn clangd_known_unknown_sha256_documented() {
        for (os, arch) in [
            (Os::Windows, Arch::X86_64),
            (Os::Linux, Arch::X86_64),
            (Os::Macos, Arch::X86_64),
            (Os::Macos, Arch::Aarch64),
        ] {
            let r = clangd_release_for(os, arch).expect("4 主流平台必须有条目");
            assert_eq!(
                r.sha256, "",
                "clangd {os:?}/{arch:?} sha256 必须为空（LLVM 官方无 SHA256SUMS 端点，\
                 §2.9 已知 unknown）。若此断言失败 = 有人填了假值，违反 §2.9。",
            );
            assert!(
                r.url.contains("llvm.org-19.1.7") || r.url.contains("llvm-project"),
                "clangd URL 锚必须为 llvm-project 19.1.7"
            );
        }
    }

    /// Task 22d：rust-analyzer 4 平台 sha256 必须是 64-hex 真值（GitHub API digest）。
    /// 若 release 滚动后 digest 变，需重新查询 `gh api .../releases` 并更新。
    #[test]
    fn rust_analyzer_sha256_are_64hex_truth_values() {
        for (os, arch) in [
            (Os::Windows, Arch::X86_64),
            (Os::Linux, Arch::X86_64),
            (Os::Macos, Arch::X86_64),
            (Os::Macos, Arch::Aarch64),
        ] {
            let r = rust_analyzer_release_for(os, arch).expect("4 主流平台必须有条目");
            assert_eq!(r.sha256.len(), 64, "rust-analyzer 真值 64-hex");
            assert!(r.sha256.chars().all(|c| c.is_ascii_hexdigit()));
            // 真值不应是已知假值 000…0（防御 regression 误填零）
            assert!(
                !r.sha256.chars().all(|c| c == '0'),
                "rust-analyzer sha256 不应全 0"
            );
        }
    }

    /// SEC-4（bd i8jh / CWE-377）：sha256 临时文件必须随机名 + 属主专用——
    /// 可预测名（pid 可跨用户观测）+ 0644 + 无 O_EXCL 在多用户共享 /tmp 上
    /// 可被预置 symlink clobber。
    #[test]
    fn sha256_tempfile_unpredictable_and_owner_only() {
        let f = sha_tempfile(b"payload").expect("sha tempfile 建成");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(f.path())
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "临时文件必须属主专用（0600），实际 {:o}",
                mode
            );
        }
        let name = f
            .path()
            .file_name()
            .expect("file_name")
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.contains(&std::process::id().to_string()),
            "SEC-4: 文件名不得含可预测 pid（CWE-377）: {name}"
        );
        assert!(
            !name.starts_with("serena_sha256_"),
            "不得用可预测前缀: {name}"
        );
        // drop 即删，无残留。
        let gone = f.path().to_path_buf();
        drop(f);
        assert!(
            !gone.exists(),
            "NamedTempFile drop 应删除临时文件: {}",
            gone.display()
        );
    }

    /// sha256_hex 端到端锚：临时文件 → 系统工具 → 已知向量（NamedTempFile 与
    /// 系统工具共存的回归锚，Windows = certutil 读共享打开的句柄文件）。
    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"hello").unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    /// bd serena-rust-4pg9：工具卡死必须在 cap 内收敛成 TimedOut（原 .output()
    /// 无限等——e2e_sha256_real「偶发挂」根因形态），且 kill 后读线程靠 EOF 收敛。
    #[test]
    fn run_with_timeout_bounds_a_stuck_tool() {
        // 直起子进程（不经 cmd/sh 包一层）：kill 直达，无孙进程持管道尾部。
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]); // ~29s，远超 500ms cap
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        };
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let cap = std::time::Duration::from_millis(500);
        let t0 = std::time::Instant::now();
        let err = run_with_timeout(cmd, cap).expect_err("stuck tool must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "err: {err}");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(10),
            "必须在 cap 量级收敛，实际 {:?}",
            t0.elapsed()
        );
    }

    /// 正常路径：限时封装等价 `Command::output()`（状态 + 双流齐全）。
    /// 负载风暴下 Windows 任意进程 spawn 均有瞬时初始化失败（实测 cmd 非零退出
    /// ~1/60）——测试主题是收集正确性而非 cmd 生成可靠性，重试 3 次隔离环境
    /// 噪音；断言强度不变（成功 spawn 必须 stdout=ok + status 0）。
    #[test]
    fn run_with_timeout_collects_fast_tool_output() {
        let fresh_cmd = || {
            let mut c = if cfg!(windows) {
                std::process::Command::new("cmd")
            } else {
                std::process::Command::new("sh")
            };
            if cfg!(windows) {
                c.args(["/c", "echo ok"]);
            } else {
                c.args(["-c", "echo ok"]);
            }
            c.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            c
        };
        let mut last = None;
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            match run_with_timeout(fresh_cmd(), std::time::Duration::from_secs(10)) {
                Ok(out) if out.status.success() => {
                    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
                    return;
                }
                other => last = Some(other),
            }
        }
        panic!("3 次尝试均未成功收集工具输出: {last:?}");
    }
}
