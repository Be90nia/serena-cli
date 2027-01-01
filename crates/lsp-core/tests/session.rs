//! lsp-core session 集成测试（PLAN Task 6 / ARCHITECTURE §5）。
//!
//! 覆盖：
//! 1. `Session::start` 完成后状态 → `Ready`，可经 `request("textDocument/documentSymbol")` 拿到数组。
//! 2. `Session::shutdown` 走 LSP shutdown 请求 + exit 通知 + 关 stdin + 进程退出（≤7s）。
//! 3. `Session::request` 在 Ready 前到达也会等待就绪门（`initialized_notify`）后返回，
//!    体现「Ready 前调用 → 等门 → 返回响应；Ready 后无延迟」。

use std::time::Duration;

use ls_runtime::process::{Child, LaunchInfo, TransportKind};
use lsp_core::error::CoreError;
use lsp_core::framing::JsonRpc;
use lsp_core::session::{Session, SessionState};
use lsp_types::InitializeParams;
use serde_json::{Value, json};
use std::ffi::OsString;
use tokio::sync::mpsc;

fn launch_mock_ls() -> LaunchInfo {
    let exe: std::path::PathBuf = env!("CARGO_BIN_EXE_mock_ls").into();
    LaunchInfo {
        cmd: vec![OsString::from(exe)],
        cwd: std::env::temp_dir(),
        env: vec![],
        transport: TransportKind::Stdio,
    }
}

/// bd serena-rust-s3u：Session::start 必须注册位置类方法 ContentModified(-32801)
/// 内部重试白名单。mock_ls 对 hover 头 2 次回 -32801；白名单生效时 client 层重试后
/// 成功返回，回归（白名单未注册）时首次 -32801 直接外泄为 CoreError::Rpc → 本用例失败。
#[tokio::test]
async fn session_registers_content_modified_retry_whitelist() {
    let exe: std::path::PathBuf = env!("CARGO_BIN_EXE_mock_ls").into();
    let child = Child::spawn(LaunchInfo {
        cmd: vec![OsString::from(exe)],
        cwd: std::env::temp_dir(),
        env: vec![
            (
                "MOCK_LS_CONTENTMODIFIED_METHODS".into(),
                "textDocument/hover".into(),
            ),
            ("MOCK_LS_CONTENTMODIFIED_FAILS".into(), "2".into()),
        ],
        transport: TransportKind::Stdio,
    })
    .unwrap();
    let session = Session::start(Some(child), dummy_init_params())
        .await
        .expect("Session::start 应成功");

    let hover: Value = session
        .request(
            "textDocument/hover",
            json!({
                "textDocument": {"uri": "file:///mock/main.cpp"},
                "position": {"line": 0, "character": 0}
            }),
            Duration::from_secs(5),
        )
        .await
        .expect("hover 的 -32801 应被白名单内部重试消化，而非外泄");
    assert_eq!(
        hover,
        Value::Null,
        "mock_ls 对非 documentSymbol 回 null 结果"
    );

    session.shutdown().await;
}

fn dummy_init_params() -> InitializeParams {
    // 不填 rootUri/rootPath —— Task 6 仅验证握手通路；workspace caps 由 init_params.rs 提供。
    InitializeParams::default()
}

/// Tracer bullet：start → Ready → 调 documentSymbol 拿到 mock_ls 返回的数组。
#[tokio::test]
async fn session_hits_ready_and_serves_requests() {
    let child = Child::spawn(launch_mock_ls()).unwrap();
    let session = Session::start(Some(child), dummy_init_params())
        .await
        .expect("Session::start 应在 handshake 超时内返回 Ready");

    // 握手后必须是 Ready（不是 Initializing / Failed）。
    assert_eq!(session.state(), SessionState::Ready);

    // 拿到 capabilities 文本 → 能验证 handshake 成功（mock_ls 写死 serverInfo.name="mock_ls"）。
    let caps: Value = session
        .request(
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": "file:///mock/main.cpp"}}),
            Duration::from_secs(5),
        )
        .await
        .expect("Ready 后 documentSymbol 应在 5s 内返回");
    let arr = caps.as_array().expect("documentSymbol 应回数组");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["name"], "mock_main");
    assert_eq!(arr[1]["name"], "mock_helper");

    // 显式 shutdown（shutdown 取 &self，不消耗 Arc）。
    session.shutdown().await;
}

/// shutdown 路径：shutdown 请求 + exit 通知 + 关 stdin + 进程退出（≤7s）。
#[tokio::test]
async fn session_shutdown_terminates_child() {
    let child = Child::spawn(launch_mock_ls()).unwrap();
    let session = Session::start(Some(child), dummy_init_params())
        .await
        .expect("Session::start 应成功");

    let started = std::time::Instant::now();
    session.shutdown().await;
    let elapsed = started.elapsed();

    assert!(
        elapsed <= Duration::from_secs(7),
        "shutdown 总耗时应 ≤7s（2s shutdown 请求 + 5s EOF wait/kill），实际 {elapsed:?}"
    );
}

/// Ready 后请求无延迟（就绪门已放行）。
#[tokio::test]
async fn request_after_ready_completes_quickly() {
    let child = Child::spawn(launch_mock_ls()).unwrap();
    let session = std::sync::Arc::new(
        Session::start(Some(child), dummy_init_params())
            .await
            .expect("Session::start 应成功"),
    );

    // 立即发请求（handshake 同步完成 → Ready 已就位 → 门已放行）。
    let started = std::time::Instant::now();
    let s = session.clone();
    let _: Value = s
        .request("initialize", json!({}), Duration::from_secs(5))
        .await
        .expect("Ready 后 initialize 二次调用应在 5s 内完成（mock_ls 收到任意方法回 null）");
    // Ready 后不应有阻塞延迟 —— 2s 内到 mock_ls 必有回执。
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "Ready 后的请求不应被就绪门阻挡"
    );

    session.shutdown().await;
}

/// 确保 Session::start 失败态（用 ping 这种不发任何 LSP 内容的进程）会回 CoreError，而非 panic。
#[tokio::test]
async fn session_start_failure_returns_core_error() {
    // 长跑哑进程分平台（同 reaps_child；v0.2.0 CI linux 实锤 unix ping -n
    // 语义差异 + v0.4.0 容器实测裸镜像无 ping——unix 统一 sleep 免依赖）。
    let hold_cmd: Vec<OsString> = if cfg!(windows) {
        vec![
            OsString::from("ping"),
            OsString::from("-n"),
            OsString::from("2"),
            OsString::from("127.0.0.1"),
        ]
    } else {
        vec![OsString::from("sleep"), OsString::from("2")]
    };
    let info = LaunchInfo {
        cmd: hold_cmd,
        cwd: std::env::temp_dir(),
        env: vec![],
        transport: TransportKind::Stdio,
    };
    let child = Child::spawn(info).unwrap();
    // Session::start 内部 10s 超时；外层 12s 兜底 —— ping 不会回任何 LSP 帧，必超时。
    let res = tokio::time::timeout(
        Duration::from_secs(12),
        Session::start(Some(child), dummy_init_params()),
    )
    .await
    .expect("Session::start 本身 12s 内必须返回（不能永远挂死）");
    assert!(
        res.is_err(),
        "LS 不响应 initialize 时，Session::start 必须回 CoreError；实际: {res:?}"
    );
    let err = res.err().unwrap();
    assert!(
        matches!(
            err,
            CoreError::Rpc { .. }
                | CoreError::Timeout { .. }
                | CoreError::Terminated { .. }
                | CoreError::Io(_)
        ),
        "start 失败的错误应落在 CoreError 命名集内，实际: {err:?}"
    );
}

/// ↖ mirror: ls.py@dc59a893 — start 中途失败不得遗留已 spawn 的 LS 子进程。
/// 上游在 start() 异常分支显式 stop()；本项目等价机制 = Session::start 失败返回
/// Err → Session（含 Pumps 持有的 Job 句柄）随 Arc 归零 drop → KILL_ON_JOB_CLOSE
/// 内核灭树。本测试证明：握手超时返回 Err 后，仍存活的长跑子进程被立即回收，
/// 而非继续跑满自身寿命。
#[tokio::test]
async fn session_start_failure_reaps_child() {
    // 长跑哑进程分平台（deps.rs:622 同款模式）：Windows ping -n 30；unix
    // **sleep 30**（v0.4.0 CI 两轮实锤：unix ping `-n` 语义不同会把 30 当
    // 主机名 usage 秒死——「spawn 后应存活」断言必炸；sleep 免 ping 依赖，
    // 容器/极简镜像也能跑）。
    let long_run_cmd: Vec<OsString> = if cfg!(windows) {
        vec![
            OsString::from("ping"),
            OsString::from("-n"),
            OsString::from("30"),
            OsString::from("127.0.0.1"),
        ]
    } else {
        vec![OsString::from("sleep"), OsString::from("30")]
    };
    let info = LaunchInfo {
        cmd: long_run_cmd,
        cwd: std::env::temp_dir(),
        env: vec![],
        transport: TransportKind::Stdio,
    };
    let child = Child::spawn(info).unwrap();
    let pid = child.pid.expect("spawn 成功后 pid 应可用");
    assert!(pid_running(pid), "spawn 后子进程应存活, pid={pid}");

    // ping 不回任何 LSP 帧 → 10s 握手超时 → start 返回 Err。
    let res = Session::start(Some(child), dummy_init_params()).await;
    assert!(res.is_err(), "无响应 LS 的 Session::start 必须失败");

    // 失败后子进程必须被回收（job 随 pumps drop 关闭），不能跑满 30s。
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while pid_running(pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "start 失败后子进程仍残留（pid={pid}）：失败路径未回收已 spawn 的 LS"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Windows 侧 tasklist 查 PID 在册（PID eq 过滤后输出含该 pid 即活）。
#[cfg(windows)]
fn pid_running(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .expect("tasklist 可用（Windows 验收环境）");
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

/// unix 侧 STAT 以 Z 开头（SIGKILL 后无人 reap 的僵尸）视为已死。
#[cfg(unix)]
fn pid_running(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps 可用（unix 验收环境）");
    if !out.status.success() {
        return false; // 查无此 pid = 已 reap
    }
    let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

/// 单元测试：状态枚举的 Debug/PartialEq 形态稳定。
#[test]
fn session_state_debug_is_stable() {
    let _ = format!("{:?}", SessionState::Ready);
    let _ = format!("{:?}", SessionState::Initializing);
    let _ = format!("{:?}", SessionState::Failed("x".into()));
    assert_eq!(SessionState::Ready, SessionState::Ready);
    // 防止 idle 警告
    let (_tx, _rx) = mpsc::channel::<JsonRpc>(1);
}

/// P2-b：`force_close` = 移表 + didClose **真发**（mock_ls track 钩子断言 wire 层）；
/// `is_open` 反映 buffers 表状态；表外 force_close 为 no-op。
/// undo 删除 created 文件后靠它让 LS 丢弃文档态（didChange 无从谈起）。
#[tokio::test]
async fn force_close_removes_buffer_and_emits_did_close() {
    let exe: std::path::PathBuf = env!("CARGO_BIN_EXE_mock_ls").into();
    let track = std::env::temp_dir().join(format!("serena-fc-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&track);
    let child = Child::spawn(LaunchInfo {
        cmd: vec![OsString::from(exe)],
        cwd: std::env::temp_dir(),
        env: vec![(
            "MOCK_LS_TRACK_FILE_EVENTS".into(),
            track.to_string_lossy().into_owned(),
        )],
        transport: TransportKind::Stdio,
    })
    .unwrap();
    let session = std::sync::Arc::new(
        Session::start(Some(child), dummy_init_params())
            .await
            .expect("Session::start 应成功"),
    );

    // ensure_open 要求文件在盘上存在（读内容 + stat）。
    let f = std::env::temp_dir().join(format!("serena-fc-doc-{}.txt", std::process::id()));
    std::fs::write(&f, "hello").unwrap();
    let expected_uri = lsp_core::docsync::path_to_uri(&f).unwrap();

    assert!(!session.is_open(&f), "表外 = 未打开");
    let _guard = session.ensure_open(&f).await.expect("ensure_open");
    assert!(session.is_open(&f), "ensure_open 后表内有条目");

    assert!(session.force_close(&f), "表内条目被移除");
    assert!(!session.is_open(&f), "close 后表外");
    assert!(!session.force_close(&f), "表外 force_close = no-op");

    // wire 层断言：LS 侧按序收到 didOpen → didClose，uri 与 path_to_uri 一致
    // （didClose 是 undo 删 created 文件的正确同步动作，不能是 didChange）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let events = loop {
        if let Ok(body) = std::fs::read_to_string(&track)
            && body.lines().count() >= 2
        {
            break body
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).expect("track 行 JSON 合法"))
                .collect::<Vec<_>>();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "track 日志未出现 2 条事件: {:?}",
            std::fs::read_to_string(&track)
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(events[0]["event"], "didOpen");
    assert_eq!(events[0]["uri"], expected_uri.as_str());
    assert_eq!(events[1]["event"], "didClose", "force_close 发 didClose");
    assert_eq!(events[1]["uri"], expected_uri.as_str());

    session.shutdown().await;
    let _ = std::fs::remove_file(&track);
    let _ = std::fs::remove_file(&f);
}
