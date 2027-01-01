//! A0 / §5-1 主会话 child-exit 监视（bd serena-rust-6q6v）。
//!
//! 场景：launcher（cmd shim / sh wrapper）先在后台拉起孙进程 mock_ls（继承
//! stdin/stdout/stderr 管道），拖 ~2s 后退出。mock_ls 持继承管道应答握手、
//! 会话 Ready；launcher 死后 stdout EOF 永不到达（孙进程还开着写端）。
//!
//! 修复前：主会话无进程监视（stdio.rs 泵以 `..` 解构丢掉 child 字段）→
//! 状态恒 Ready，下个请求挂满工具超时。
//! 修复后：child-exit watcher（take_child + wait）→ 会话立刻 Failed + drain
//! pending，supervisor 三道自愈门（reuse 拒复用 / evict 巡检 / retry evict+重拉）
//! 即刻看见死会话。

use std::time::Duration;

use ls_runtime::process::{Child, LaunchInfo, TransportKind};
use lsp_core::error::CoreError;
use lsp_core::init_params::base_initialize_params;
use lsp_core::session::{Session, SessionState};
use serde_json::{Value, json};

/// mock_ls 可执行文件所在目录（Windows 裸名 `start /b mock_ls.exe` 从 cwd 解析）。
fn mock_ls_dir() -> std::path::PathBuf {
    let exe: std::path::PathBuf = env!("CARGO_BIN_EXE_mock_ls").into();
    exe.parent().expect("mock_ls exe 必有父目录").to_path_buf()
}

/// launcher：后台拉起 mock_ls（孙进程，继承管道），拖 ~2s 后退出。
#[cfg(windows)]
fn launch_wrapper() -> LaunchInfo {
    LaunchInfo {
        cmd: vec![
            "cmd".into(),
            "/C".into(),
            "start /b mock_ls.exe & ping -n 3 127.0.0.1 >nul".into(),
        ],
        cwd: mock_ls_dir(),
        env: vec![],
        transport: TransportKind::Stdio,
    }
}

/// Unix 等价：sh 后台拉起 mock_ls（继承管道 fd）再 sleep ~2s 退出。
/// CI 实锤（bd serena-rust-9sa7 发版批）：dash 对 async list 的 stdin 默认
/// 沉到 /dev/null（POSIX 2.9.3 job-control-disabled 语义，`<&0` 也救不回——
/// dash 在默认赋值前就丢了原 fd0）——先 `exec 3<&0` 把原 stdin 存进 fd3，
/// 后台项显式 `<&3` 还原，mock_ls 才读得到 initialize。
#[cfg(unix)]
fn launch_wrapper() -> LaunchInfo {
    LaunchInfo {
        cmd: vec![
            "sh".into(),
            "-c".into(),
            "exec 3<&0; \"$1\" <&3 & sleep 2".into(),
            "sh".into(),
            mock_ls_dir().join("mock_ls").into_os_string(),
        ],
        cwd: mock_ls_dir(),
        env: vec![],
        transport: TransportKind::Stdio,
    }
}

/// launcher 退出而孙进程持继承管道 → 会话必须立即 Failed + 请求回 Terminated。
#[tokio::test]
async fn launcher_exit_with_grandchild_holding_stdout_marks_session_failed() {
    let child = Child::spawn(launch_wrapper()).expect("spawn launcher");
    // 孙进程 mock_ls 经继承管道应答 initialize —— 握手成功本身就证明管道穿透
    // launcher（孙进程正持着管道），场景成立。
    let session = Session::start(Some(child), base_initialize_params())
        .await
        .expect("孙进程持继承管道应答 initialize，握手应成功");

    // stdout EOF 永不到达（孙进程活着）→ 只有 child-exit watcher 能置 Failed。
    let cause = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let SessionState::Failed(cause) = session.state() {
                break cause;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("launcher 退出后 5s 内 session 应转 Failed（stdout EOF 永不到达）");
    assert!(
        cause.contains("ls process exited"),
        "Failed 根因应来自 child-exit watcher 而非 stdout eof/shutdown: {cause}"
    );

    // 后续请求立刻 Terminated（Failed 快路径 + pending 已 drain），不得 Timeout。
    let res: Result<Value, CoreError> = session
        .request(
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": "file:///mock/main.cpp"}}),
            Duration::from_secs(2),
        )
        .await;
    match res {
        Err(CoreError::Terminated { .. }) => {}
        other => panic!("应回 CoreError::Terminated（非 Timeout）: {other:?}"),
    }
}
