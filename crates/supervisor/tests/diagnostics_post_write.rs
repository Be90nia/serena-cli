//! F2 验收：写工具返回值挂 `post_write_diagnostics`（happy path 走真 LS）。
//!
//! 拉真 clangd，故意写错代码触发非空 diagnostics → 调 `replace-lines` 行级写工具
//! → 断言返回值含 `post_write_diagnostics` 字段。
//!
//! 走 `replace-lines` 而非 `replace-body`：前者只需 file/line/content，不依赖符号解析
//! （mock_ls 的符号能力很弱，避开）。clangd 看到非法源码会推 diagnostics 错误。
//!
//! 与 `diagnostics.rs::diagnostics_returns_error_on_bad_code` 共用同一 fixture 模式
//! （类型错误 `const char* = int`）。无 clangd 即 skip（不构成 false failure）。
//!
//! **契约演进（S1 写门消费，bd serena-rust-qyya / GH#9）**：perf-P1-1 的「立返
//! pending + 后台回查」被盲测判为体验税（写后 items 已含 error 仍 applied:true，
//! E0063 累积到 cargo 才暴露）。现恢复响应内同步确认（`tool_diagnostics(None)`
//! 既有 5s push 窗 + pull 兜底）：确认快照原样挂载（pending:false + 非空 items）
//! 并附计数 `diagnostics_errors`（error 级总数）与 `diagnostics_errors_new`
//! （写前基线对比的新增数；基线未确认时缺席）。本测试相应分两段：响应消费形态
//! + 写后诊断经 `tool_diagnostics` 端到端确认可达。

use std::path::PathBuf;

use supervisor::Supervisor;
use supervisor::SupervisorTrait;

fn has_clangd() -> bool {
    if std::env::var_os("SERENA_SKIP_LS_E2E").is_some() {
        return false; // CI: skip real-LS e2e (3rd-party LS version drift; covered locally/nightly)
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir
                .join(if cfg!(windows) {
                    "clangd.exe"
                } else {
                    "clangd"
                })
                .is_file()
            {
                return true;
            }
        }
    }
    for dir in ["D:/Program Files/LLVM/bin", "C:/Program Files/LLVM/bin"] {
        if PathBuf::from(dir)
            .join(if cfg!(windows) {
                "clangd.exe"
            } else {
                "clangd"
            })
            .is_file()
        {
            return true;
        }
    }
    false
}

// 测试 worker 栈对齐生产 16MB（cli/src/main.rs 批2-F 同款；debug poll 帧贴 2MB 悬崖，bd serena-rust-6q6v A0-r1）
#[test]
fn post_write_diagnostics_appears_in_tool_result() {
    run_on_16mb_stack(|| Box::pin(post_write_diagnostics_appears_in_tool_result_body()));
}

/// 深链（execute_tool→session_for→LS launch）poll 帧在调用线程上展开，测试体
/// 必须搬进 16MB 栈线程执行（生产 cli 同款）；future 在该线程内构造（不要求
/// Send，与原 #[tokio::test] 语义一致）；panic 经 resume_unwind 保真上抛。
fn run_on_16mb_stack<T: Send + 'static>(
    fut_fn: impl FnOnce() -> std::pin::Pin<Box<dyn Future<Output = T>>> + Send + 'static,
) -> T {
    let joined = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(16 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("tokio runtime (multi_thread, worker stack=16MB)")
                .block_on(fut_fn())
        })
        .expect("spawn 16MB test thread")
        .join();
    match joined {
        Ok(v) => v,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

async fn post_write_diagnostics_appears_in_tool_result_body() {
    if !has_clangd() {
        println!("skipped: clangd not in PATH");
        return;
    }
    let dir = std::env::temp_dir().join(format!("serena-f2-postwrite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 类型错误 → clangd 必报错。
    std::fs::write(dir.join("bad.cpp"), "const char* s = 12345;\n").unwrap();

    let sup = Supervisor::direct().await.expect("supervisor");
    let args = serde_json::json!({
        "file": "bad.cpp",
        "start_line": 1u32,
        "end_line": 1u32,
        "content": "garbage_unmatched_brace_{{{"
    });

    // replace-lines 第 1 行替换为非法语法 → 必触发 clangd diagnostic。
    let result = sup
        .execute_tool("replace-lines", &dir.to_string_lossy(), args, None)
        .await
        .expect("replace-lines OK");

    // 段 1（响应形态，S1 写门消费契约）：响应路径同步确认——clangd 对非法语法
    // 必推错误 → 确认快照原样挂载（pending:false + 非空 items）+ 计数 ≥1。
    let diag = result
        .get("post_write_diagnostics")
        .expect("post_write_diagnostics 必须存在");
    assert_eq!(
        diag.get("pending").and_then(|v| v.as_bool()),
        Some(false),
        "确认快照必须 pending:false（items 即权威）；got: {result}"
    );
    let receipt_items = diag
        .get("items")
        .and_then(|v| v.as_array())
        .expect("确认快照必须带 items");
    assert!(
        !receipt_items.is_empty(),
        "非法语法必带非空 items；got: {result}"
    );
    let errs = result
        .get("diagnostics_errors")
        .and_then(|v| v.as_u64())
        .expect("确认成功必须带 diagnostics_errors 计数");
    assert!(errs >= 1, "items 含 error 级 → 计数 ≥1；got: {result}");
    if let Some(new) = result
        .get("diagnostics_errors_new")
        .and_then(|v| v.as_u64())
    {
        assert!(new <= errs, "新增数不得超总数；got: {result}");
    }
    // （diagnostics_errors_new 在基线未确认时缺席——既有 pending 双态语义，
    // 见 post_diag_for_write_consumed doc；presence 不强断言防冷启动 flake。）

    // 段 2（端到端确认）：clangd 对非法语法必推非空错误——显式 `diagnostics`
    // 查询（wait_gen 自动基线 = 入口 generation+1）必须拿到已确认的新鲜诊断。
    let diags = sup
        .execute_tool(
            "diagnostics",
            &dir.to_string_lossy(),
            serde_json::json!({ "file": "bad.cpp" }),
            None,
        )
        .await
        .expect("tool_diagnostics OK");

    let items = diags
        .get("items")
        .and_then(|v| v.as_array())
        .expect("必须是 {items, pending} 快照");

    assert!(
        !items.is_empty(),
        "clangd 真触发错误，必须有非空 diagnostics；got: {diags}"
    );
    assert_eq!(
        diags.get("pending").and_then(|v| v.as_bool()),
        Some(false),
        "clangd 已推送错误（非空 items）→ pending 必为 false；got: {diags}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
