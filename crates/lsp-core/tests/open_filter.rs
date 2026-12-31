//! session 级 open filter（wave4 §A5；↖ mirror: ls.py@0e3fdc7a
//! `SolidLanguageServer.can_open_in_ls` + `LSPFileBuffer._open_in_ls`）。
//!
//! 覆盖：
//! 1. 首开被拒 → `CoreError::OpenRejected`、不落 buffers、LS 收不到 didOpen。
//! 2. 放行文件照常打开（filter 不误伤）。
//! 3. filter 设置前已开的 buffer 不受影响（复用路径仍 Ok、版本不变）。
//!
//! mock_ls（回放脚本式假 LS）+ `MOCK_LS_TRACK_FILE_EVENTS` 事件日志，非真 LS。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ls_runtime::process::{Child, LaunchInfo, TransportKind};
use lsp_core::error::CoreError;
use lsp_core::session::Session;
use lsp_types::InitializeParams;
use serde_json::Value;
use tempfile::TempDir;
use tokio::time::{Duration, sleep};

fn launch_mock_ls_track(track_log: &Path) -> LaunchInfo {
    let exe: PathBuf = env!("CARGO_BIN_EXE_mock_ls").into();
    LaunchInfo {
        cmd: vec![OsString::from(exe)],
        cwd: std::env::temp_dir(),
        env: vec![(
            "MOCK_LS_TRACK_FILE_EVENTS".into(),
            track_log.to_string_lossy().into_owned(),
        )],
        transport: TransportKind::Stdio,
    }
}

async fn read_track_events(path: &Path) -> Vec<Value> {
    let deadline = sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        if let Ok(s) = tokio::fs::read_to_string(path).await {
            let lines: Vec<Value> = s
                .lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            if !lines.is_empty() || deadline.is_elapsed() {
                return lines;
            }
        }
        if deadline.is_elapsed() {
            return Vec::new();
        }
        sleep(Duration::from_millis(20)).await;
    }
}

/// svelte 主会话 filter 同构判定：`ts` 扩展拒绝并带人读原因，其余放行。
fn ts_only_filter(p: &Path) -> Result<(), String> {
    if p.extension().and_then(|e| e.to_str()) == Some("ts") {
        Err("svelte 主会话拒绝打开 ts 文档".into())
    } else {
        Ok(())
    }
}

/// §A5 验收①：首开被拒 → 显式 `OpenRejected`（path+reason 进文案）、不落 buffers、
/// LS 零 didOpen（禁静默空）；同会话放行文件不受影响。
#[tokio::test]
async fn open_filter_rejects_first_open_keeps_table_clean_and_silent_to_ls() {
    let tmp = TempDir::new().expect("TempDir::new");
    let track_log = tmp.path().join("track.log");
    let ts = tmp.path().join("lib.ts");
    let svelte = tmp.path().join("app.svelte");
    tokio::fs::write(&ts, b"export {};\n")
        .await
        .expect("write ts");
    tokio::fs::write(&svelte, b"<p>hi</p>\n")
        .await
        .expect("write svelte");

    let child = Child::spawn(launch_mock_ls_track(&track_log)).expect("spawn mock_ls");
    let session = Session::start(Some(child), InitializeParams::default())
        .await
        .expect("Session::start Ready");
    session.set_open_filter(Some(Arc::new(ts_only_filter)));

    let err = match session.ensure_open(&ts).await {
        Err(e) => e,
        Ok(_) => panic!("must reject"),
    };
    assert!(
        matches!(err, CoreError::OpenRejected { .. }),
        "got: {err:?}"
    );
    assert!(err.to_string().contains("lib.ts"), "path in message: {err}");
    assert!(
        err.to_string().contains("svelte 主会话拒绝打开"),
        "reason in message: {err}"
    );
    assert!(
        session.content_version_of(&ts).is_none(),
        "rejected file must not enter buffers"
    );

    let _guard = session.ensure_open(&svelte).await.expect("allowed open");
    assert!(session.content_version_of(&svelte).is_some());

    sleep(Duration::from_millis(300)).await;
    let events = read_track_events(&track_log).await;
    let opens: Vec<&Value> = events
        .iter()
        .filter(|e| e.get("event").and_then(Value::as_str) == Some("didOpen"))
        .collect();
    assert_eq!(
        opens.len(),
        1,
        "only the allowed didOpen; events={events:?}"
    );
    assert!(
        opens[0].to_string().contains("app.svelte"),
        "wrong document opened: {:?}",
        opens[0]
    );

    session.shutdown().await;
}

/// §A5 验收②：filter 设置前已开的 buffer（Snap::Present）不受影响 —— 复用路径
/// 仍 Ok、content_version 不变（避免把已同步文档变成半状态）。
#[tokio::test]
async fn open_filter_does_not_affect_already_open_buffers() {
    let tmp = TempDir::new().expect("TempDir::new");
    let track_log = tmp.path().join("track.log");
    let ts = tmp.path().join("lib.ts");
    tokio::fs::write(&ts, b"export {};\n").await.expect("write");

    let child = Child::spawn(launch_mock_ls_track(&track_log)).expect("spawn mock_ls");
    let session = Session::start(Some(child), InitializeParams::default())
        .await
        .expect("Session::start Ready");

    let guard = session.ensure_open(&ts).await.expect("open before filter");
    let version = session.content_version_of(&ts).expect("version tracked");

    session.set_open_filter(Some(Arc::new(ts_only_filter)));
    let guard2 = session.ensure_open(&ts).await.expect("reuse must pass");
    assert_eq!(session.content_version_of(&ts), Some(version));

    drop(guard);
    drop(guard2);
    session.shutdown().await;
}
