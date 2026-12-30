//! tsserver crash 检测（TS 家族共享：typescript / astro·svelte 伴生 / angular 主会话）。
//!
//! ↖ mirror: oraios/serena@abb0a0f0
//!           `language_servers/typescript_language_server.py`
//!           `TypeScriptServerCrashedError` / `_tsserver_exit_message` /
//!           `_raise_if_crashed`（crash 本体为基线内 #1848）
//!           ↖ mirror: @187faa23 —— latch 命中路径前先查 crash（#2007）。
//!
//! ## 为什么 progress drain 不够（上游 docstring 语义）
//!
//! typescript-language-server（wrapper）的内部 tsserver 子进程异常退出时，wrapper
//! 会随连接拆除对在飞 `$/progress` token 补发 end —— 仅凭 drain 无法区分「索引完成」
//! 与「crash 后拆连」；wrapper 自身仍存活，后续 LSP 请求协议层照常成功但结果恒空
//! （= 静默失败）。唯一判据是 wrapper 发出的 `window/logMessage`(Error) 自报文本，
//! 如 `[lspserver] [tsclient] [tsserver] Exited. Code: null. Signal: SIGABRT`
//! （正常 shutdown 不产生该消息）。
//!
//! ## Δ 出口形态（上游 raise → 我方 shutdown）
//!
//! 上游 `_raise_if_crashed` 逐查询抛 `TypeScriptServerCrashedError`；我方
//! `LanguageServerAdapter::wait_for_cross_file_index` 契约返回 `()`（supervisor
//! 调用位不检查错误，签名不可扩——调用方禁改），检测到 crash 即
//! `Session::shutdown`：stdout EOF 把会话打入 `Failed`，后续请求立刻回
//! `CoreError::Terminated`（静默空结果 → 可见失败），supervisor `session_for`
//! 过滤 Failed 会话自动重拉新实例（等价可见性 + 自愈）。
//!
//! ## 会话身份键
//!
//! crash 记录按 `Weak<Session>` 指针身份存取（非 root 键）——hybrid 语言的伴生
//! tsls 会话由本 adapter 之外的 waiter 消费（`.ts` references 按会话 language_id
//! 路由到 typescript adapter），root/adapter 键都会错配；指针身份与会话严格一一
//! 对应，且死会话记录在任意 take 时顺带回收。

use std::sync::{Arc, Mutex, Weak};

use lsp_core::framing::JsonRpc;
use lsp_core::session::Session;
use serde_json::Value;

/// crash 记录表（进程级；条目 = 会话弱引用 + 上游 `_crash_message` 等价文本）。
static CRASHED: Mutex<Vec<(Weak<Session>, String)>> = Mutex::new(Vec::new());

/// crash 判据（↖ mirror `_tsserver_exit_message` + `_TSSERVER_EXITED_PATTERN`
/// `r"\[tsserver\]\s+Exited\b"`，IGNORECASE）。无 regex 依赖（ARCH §8 政策），
/// 等价手扫：`type` 必须为 Error(1)；小写化后找 `[tsserver]`，其后跳过空白必须
/// 紧跟词 `exited`（词边界：后随字符非字母数字/下划线）。
fn tsserver_exit_message(params: &Value) -> Option<String> {
    const MESSAGE_TYPE_ERROR: i64 = 1;
    if params.get("type").and_then(Value::as_i64) != Some(MESSAGE_TYPE_ERROR) {
        return None;
    }
    let text = params.get("message")?.as_str()?;
    let lower = text.to_ascii_lowercase();
    const TOKEN: &str = "[tsserver]";
    const WORD: &str = "exited";
    let mut from = 0;
    while let Some(rel) = lower[from..].find(TOKEN) {
        let after = &lower[from + rel + TOKEN.len()..];
        let trimmed = after.trim_start();
        // `\s+`：`]` 与 Exited 之间至少一个空白（上游 regex 字面语义——
        // "[tsserver]Exited..." 无空格形态不判 crash）。
        let has_gap = after.len() > trimmed.len();
        if has_gap
            && trimmed.starts_with(WORD)
            && trimmed[WORD.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
        {
            return Some(text.to_string());
        }
        from += rel + TOKEN.len();
    }
    None
}

/// 注册 `window/logMessage` crash 监视（会话生命周期内有效；handler 持
/// `Weak<Session>`，不延长会话寿命）。TS 家族 adapter 在 `on_server_ready` /
/// `on_session_ready`（伴生会话）对 tsls 会话调用一次。
pub(crate) fn arm(session: &Arc<Session>) {
    let weak = Arc::downgrade(session);
    session
        .client()
        .on_notification("window/logMessage", move |msg: JsonRpc| {
            let Some(text) = msg.params.as_ref().and_then(tsserver_exit_message) else {
                return;
            };
            tracing::warn!("tsserver reported an abnormal exit: {text}");
            let mut slot = CRASHED.lock().expect("ts_crash registry poisoned");
            slot.push((weak.clone(), format!("tsserver exited abnormally: {text}")));
        });
}

/// 取走本会话的 crash 记录（上游 `_raise_if_crashed` 等价；同时回收死会话残 record）。
/// 返回 `Some(cause)` 时调用方必须把会话打成可见失败（见模块文档 Δ 出口形态）。
pub(crate) fn take_crash(session: &Arc<Session>) -> Option<String> {
    let needle = Arc::downgrade(session);
    let mut slot = CRASHED.lock().expect("ts_crash registry poisoned");
    let mut found: Option<String> = None;
    slot.retain(|(weak, msg)| {
        if weak.ptr_eq(&needle) {
            found.get_or_insert_with(|| msg.clone());
            return false; // 本会话记录全部消费（同会话多条只留首条文本）
        }
        // 死会话记录顺带清理（upgrade 失败 = 已无消费方）。
        weak.strong_count() > 0
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LanguageServerAdapter;
    use serde_json::json;

    // ---- 纯判据（↖ mirror 上游单测语义：无 LS 也可回归）----

    #[test]
    fn matches_tsserver_exited_error_log() {
        let msg = json!({
            "type": 1,
            "message": "[lspserver] [tsclient] [tsserver] Exited. Code: null. Signal: SIGABRT"
        });
        assert_eq!(
            tsserver_exit_message(&msg),
            Some("[lspserver] [tsclient] [tsserver] Exited. Code: null. Signal: SIGABRT".into())
        );
        // 大小写不敏感 + 多空白形态。
        let msg = json!({ "type": 1, "message": "[TSServer]  exited with code 1" });
        assert!(tsserver_exit_message(&msg).is_some());
    }

    #[test]
    fn ignores_non_error_and_unrelated_logs() {
        // 非 Error 级别不判 crash（正常 shutdown/普通日志）。
        let info = json!({ "type": 3, "message": "[tsserver] Exited. Code: 0." });
        assert_eq!(tsserver_exit_message(&info), None);
        let warn = json!({ "type": 2, "message": "[tsserver] exited" });
        assert_eq!(tsserver_exit_message(&warn), None);
        // Error 级别但文本不含 tsserver-exited 形态。
        let other = json!({ "type": 1, "message": "ENOSPC: no space left on device" });
        assert_eq!(tsserver_exit_message(&other), None);
        // `Exited` 前无空白（\s+ 不满足）与词后粘连（\b 不满足）都不判。
        let glued = json!({ "type": 1, "message": "[tsserver]ExitedThing now" });
        assert_eq!(tsserver_exit_message(&glued), None);
        let nospace = json!({ "type": 1, "message": "[tsserver]Exited. Code: 1." });
        assert_eq!(tsserver_exit_message(&nospace), None);
    }

    // ---- 记录取走语义（SERENA_REPLAY 无进程 boot；crate 级 env 锁串行）----

    use crate::tests::{REPLAY_ENV, boot_replay_session, write_replay};

    /// 返回 tempdir 守卫——回放文件须比会话活得久（泵按帧懒读）。
    async fn boot() -> (tempfile::TempDir, Arc<Session>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = boot_replay_session(&write_replay(dir.path())).await;
        (dir, session)
    }

    #[tokio::test]
    async fn crash_log_reaches_only_the_reporting_session() {
        let _env = REPLAY_ENV.lock().await;
        let (_da, a) = boot().await;
        let (_db, b) = boot().await;
        arm(&a);

        // 经真分发路径注入 crash 自报（handle_message 与真泵同一条分发）。
        a.client().handle_message(JsonRpc::notification(
            "window/logMessage",
            json!({ "type": 1, "message": "[tsclient] [tsserver] Exited. Code: null. Signal: SIGKILL" }),
        ));

        // 非上报会话不得看到 crash。
        assert_eq!(take_crash(&b), None, "crash 记录按会话身份隔离");
        // 上报会话取到且消费（再取为空）。
        let cause = take_crash(&a).expect("crash 记录应命中");
        assert!(
            cause.contains("tsserver exited abnormally"),
            "cause: {cause}"
        );
        assert_eq!(take_crash(&a), None, "记录应被取走（一次性）");
    }

    #[tokio::test]
    async fn waiter_tears_session_down_on_recorded_crash() {
        let _env = REPLAY_ENV.lock().await;
        let (_dir, session) = boot().await;
        arm(&session);
        session.client().handle_message(JsonRpc::notification(
            "window/logMessage",
            json!({ "type": 1, "message": "[tsserver] Exited. Code: null. Signal: SIGABRT" }),
        ));

        // 187faa23 语义：crash 前置于 latch —— crash 后跨文件查询不得静默空。
        // 出口 = shutdown（Failed 态 → 后续请求可见 Terminated）。
        let adapter = crate::typescript::TypescriptLanguageServerAdapter;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            adapter.wait_for_cross_file_index(&session).await;
        })
        .await
        .expect("waiter 必须返回（crash 短路 + shutdown）");
        assert!(
            matches!(session.state(), lsp_core::session::SessionState::Failed(_)),
            "crash 后会话必须进 Failed（后续请求可见失败），实际 {:?}",
            session.state()
        );
    }

    #[tokio::test]
    async fn waiter_keeps_session_ready_without_crash() {
        let _env = REPLAY_ENV.lock().await;
        let (_dir, session) = boot().await;
        arm(&session);
        // 只注入无害日志（非 Error）—— 不得触发 shutdown。
        session.client().handle_message(JsonRpc::notification(
            "window/logMessage",
            json!({ "type": 3, "message": "[tsserver] Exited. Code: 0." }),
        ));
        let adapter = crate::typescript::TypescriptLanguageServerAdapter;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            adapter.wait_for_cross_file_index(&session).await;
        })
        .await
        .expect("waiter 必须返回（无 crash → 正常等待路径）");
        assert_eq!(
            session.state(),
            lsp_core::session::SessionState::Ready,
            "无 crash 不得动会话"
        );
    }
}
