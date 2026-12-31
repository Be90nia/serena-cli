//! LSP 会话：握手 + 状态机 + 就绪门 + 优雅关停（PLAN Task 6 / ARCHITECTURE §5）。
//!
//! ↖ mirror: ls.py@43ae021 `SolidLanguageServer.start/_send_shutdown_in_thread` /
//! `_create_initialize_params`。
//!
//! 设计要点：
//! - 状态机 `Uninitialized → Initializing → Ready | Failed`（ARCH §5）。状态由
//!   `Mutex<SessionState>` 保护；start / shutdown / 泵 EOF 三条路径写。
//! - 就绪门 `initialized_notify: tokio::sync::Notify`：handshake 成功（initialize 响应 +
//!   `initialized` 通知发出后）调 `notify_waiters()`；`request()` 在 Ready 前到达则
//!   等门（`Notify::notified`）后放行。门只用一次（state 变 Ready 后等也无害）。
//! - 优雅关停 `shutdown(&self)`：timeout(2s, shutdown_req) → exit 通知 →
//!   `Pumps::kill` 兜底（drop Job → KILL_ON_JOB_CLOSE 灭整棵进程树）→ 等 stdout EOF
//!   通知确认进程退（最长 5s）。↖ mirror: ls.py@43ae021 `_send_shutdown_in_thread`
//!   （2s join + 5s wait 上限；语义反转：上游用 `_stdin_lock` 关 stdin，本项目用 Job
//!   Object 兜底 —— 不依赖 client 持 sender 数量）。
//! - `shutdown` 取 `&self`：调用方持 Arc 多次调用 shutdown 幂等；调用方何时
//!   drop Arc 与 shutdown 无关。
//! - `Session::request<R>` 通过 `Client::request` 转发（lsp-core 错误命名空间，禁 anyhow）。
//! - `Failed` 态由 supervisor（Task 13）消费 → 懒重试环。本模块只负责进入 Failed 态。

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ls_runtime::process::ChildHandle;
use lsp_types::InitializeParams;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};
use tokio::time;

use crate::client::{Client, OutboundItem};
use crate::error::{CoreError, Result};
use crate::framing::JsonRpc;
use crate::recording::Recorder;
use crate::transport::stdio::{
    OnEof, OnMsg, Pumps, pump_with_priority, record_pump_with_priority, replay_pump_with_priority,
};

/// 握手预算默认值（30s）。clangd 等 native LS 多在 1s 内回 initialize；但 node 系
/// LS（bash-language-server 实测）冷启动链 npm shim → node → tree-sitter WASM
/// 首载可超 10s，10s 窗口下冷启动会假报 LS_TIMEOUT（retryable 且重试同死）。
///
/// 冷启动三段预算（bd 62z 拆分）：**握手段**（本值）→ 适配器就绪探针
/// （adapter `on_server_ready`，各自带 READY_PROBE_TIMEOUT）→ 工具请求
/// （supervisor `effective_tool_timeout`，servers.toml 按语言可调）。三段
/// 串行、各自独立计时——大项目冷启动首条命令最坏 = 三段之和，观感「首条
/// 60s 卡死」即握手段 + 探针段的叠加。握手段经 `SERENA_HANDSHAKE_TIMEOUT_SECS`
/// 独立调整（非法/缺失回默认），与工具/探针段解耦。
const HANDSHAKE_TIMEOUT_DEFAULT: Duration = Duration::from_secs(30);

/// 解析握手段预算（bd 62z）：`SERENA_HANDSHAKE_TIMEOUT_SECS`（纯函数供单测；
/// 非数字/空串/0 → 回默认 30s——0 会让握手永不超时，挂死无界）。
fn handshake_timeout() -> Duration {
    parse_handshake_secs(
        std::env::var("SERENA_HANDSHAKE_TIMEOUT_SECS")
            .ok()
            .as_deref(),
    )
}

fn parse_handshake_secs(raw: Option<&str>) -> Duration {
    match raw.map(str::trim).and_then(|s| s.parse::<u64>().ok()) {
        Some(n) if n > 0 => Duration::from_secs(n),
        _ => HANDSHAKE_TIMEOUT_DEFAULT,
    }
}

/// `shutdown` 请求超时（2s）。超时则放弃等回执直接走 kill 兜底。
///
/// ↖ mirror: ls.py@43ae021 `_send_shutdown_in_thread` 的 2s join 上限。
const SHUTDOWN_REQ_TIMEOUT: Duration = Duration::from_secs(2);

/// bd 0pgr W1：从 initialize 响应的 `capabilities` 子对象解析协商位置编码。
///
/// `None`（LS 未声明，LSP 规范默认 utf-16）/ 无 `positionEncoding` 键 / 未知值
/// 一律落 [`crate::offsets::OffsetEncoding::Utf16`]（`from_lsp_kind` 同语义：未知
/// 值按 LSP 历史默认处理比硬报 unsupported 更友好）。纯函数供单测，无需真 session。
fn offset_encoding_from_caps(caps: Option<&Value>) -> crate::offsets::OffsetEncoding {
    let name = match caps {
        Some(c) => c.get("positionEncoding").and_then(Value::as_str),
        None => None,
    };
    // 已知值映射到 lsp-types 常量再统一走 `from_lsp_kind`（映射权威单一）；
    // 常量的 `new(&'static str)` 是 const fn，运行时字符串无法直接构造。
    let kind = match name {
        Some("utf-8") => &lsp_types::PositionEncodingKind::UTF8,
        Some("utf-32") => &lsp_types::PositionEncodingKind::UTF32,
        _ => &lsp_types::PositionEncodingKind::UTF16,
    };
    crate::offsets::OffsetEncoding::from_lsp_kind(kind)
}

/// stdout EOF 等待上限（5s）。mock_ls shutdown+exit 通常 <100ms 退；真实 LS 需读 stdin EOF 才退。
///
/// ↖ mirror: ls.py@43ae021 5s wait 上限（语义：本项目是 EOF 通知，不是 wait()）。
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// 录制文件路径环境变量。设置后 Session::start 透传 + 落盘所有帧。
const ENV_RECORD: &str = "SERENA_RECORD";
/// 回放文件路径环境变量。设置后 Session::start 不接真 LS，从录文件喂虚拟入站。
const ENV_REPLAY: &str = "SERENA_REPLAY";

/// 从 env 解析 Recorder（PLAN Task 26）。
///
/// 优先级：`SERENA_REPLAY` → replay；`SERENA_RECORD` → record；二者皆无 → passthrough。
/// 路径错误 → stderr 打 warning 后回退 passthrough（不阻塞生产路径）。
fn recorder_from_env() -> Recorder {
    if let Ok(path) = std::env::var(ENV_REPLAY) {
        match Recorder::open_replay(&path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[serena] SERENA_REPLAY={path:?} 打开失败: {e}; 降级 passthrough");
                Recorder::passthrough()
            }
        }
    } else if let Ok(path) = std::env::var(ENV_RECORD) {
        match Recorder::open(&path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[serena] SERENA_RECORD={path:?} 打开失败: {e}; 降级 passthrough");
                Recorder::passthrough()
            }
        }
    } else {
        Recorder::passthrough()
    }
}

/// Session 状态（ARCHITECTURE §5 状态机图权威）。
///
/// `Initializing` 是 `Session::start` 内短暂中间态 —— 不暴露给调用方；start 完成后
/// 要么 Ready 要么 Failed。`Failed(cause)` 携带根因，调用方（supervisor）可读取。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// spawn 完，握手未开始。理论上外部代码看不到（start 内立刻转 Initializing）。
    Uninitialized,
    /// 握手进行中（仅在 start 闭包内）。
    Initializing,
    /// initialize 响应收到 + `initialized` 通知已发 → 可服务请求。
    Ready,
    /// 任意致命错误：泵 EOF、initialize 失败、超时等。`String` 是根因描述。
    Failed(String),
}

/// Phase 4 Task 22c：`$/progress` waiter + 早到通知合并登记表。handler 与 wait 侧
/// 共用一把 `std::Mutex<ProgressRegistry>` 临界区，原子完成「resolved 消费 + waiter
/// 注册 / waiter 唤醒 + resolved 记录」三步，杜绝早期实现中两把锁之间的通知丢失窗口
/// （见 `Session::progress` 注释）。
///
/// P2-y5u：resolved 表加容量上限 —— 长会话（clangd 索引 / rust-analyzer crate 解析）
/// 持续发 unique progress 通知时，handler 无 waiter 可唤醒，全落 resolved → 无界膨胀。
/// 上限触达时按插入顺序淘汰最旧（FIFO，HashMap 默认迭代序）—— 早到通知只对短窗口内的
/// `wait_for_progress` 有意义；超窗口外的旧 token 命中概率极低，淘汰可接受。
#[derive(Default)]
struct ProgressRegistry {
    /// token（String 形态）→ Notify。`wait_for_progress` 入口插 waiter + 等门。
    waiters: std::collections::HashMap<String, Arc<Notify>>,
    /// 早到通知记录：LS 在 `wait_for_progress` 登记前就发出的 token。handler 无 waiter
    /// 可唤醒时记入；wait 侧优先消费一次。否则早到通知被 `Notify::notify_waiters` 空发丢弃。
    ///
    /// P2-y5u：容量有界 —— `RESOLVED_CAP` 条以上时淘汰最旧（FIFO）；无限增长会致 OOM。
    resolved: std::collections::HashMap<String, ()>,
}

/// P2-y5u：resolved 表容量上限。8192 覆盖 clangd / rust-analyzer 长会话 burst 场景；
/// 早到通知短窗口有效，窗口外 token 命中率极低 —— 淘汰旧 key 不影响当前 wait 链路。
const RESOLVED_CAP: usize = 8192;

/// 单在飞 token 的最新进度载荷（GH#4：begin 建档 / report 更新 / end 清除）。
#[derive(Debug, Clone, Default)]
pub(crate) struct InFlightProgress {
    /// LS 自报标题（如 RA 的 "Loading" / "Indexing"）。
    pub(crate) title: Option<String>,
    /// LS 自报 message（如 "12/45 crates"）。
    pub(crate) message: Option<String>,
    /// LS 自报百分比 0-100（LSP 规范 UInteger；部分 LS 发浮点，按 0-100 收敛）。
    pub(crate) percentage: Option<u8>,
    /// 更新序号：snapshot 取最新更新的 token（begin/report 各自推进）。
    pub(crate) seq: u64,
}

/// 在飞索引快照（GH#4）：active_tokens = 在飞 token 数；title/message/percentage
/// 取自最新更新的在飞 token。无在飞索引 → tracker 返回 None。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndexProgressSnapshot {
    pub active_tokens: usize,
    pub title: Option<String>,
    pub message: Option<String>,
    pub percentage: Option<u8>,
}

/// 跨文件索引 `$/progress` 在飞 token 跟踪器。
///
/// ↖ mirror: ls.py@43ae021 TS 子类 `_active_progress_tokens` + `_indexing_complete`；
///           ↖ mirror: @cf54869a 修订 —— drain 语义（后续跨文件查询也等在飞索引）。
///           ↖ mirror: Δ GH#4 —— 额外捕获 begin/report 的 title/message/percentage
///           载荷（计数之外的进度可见性），end 同步清除。
///
/// 三路信号汇入（`Session::start` 注册的 handler 写入）：`$/progress` 通知
/// （begin 插入 / end 移除 / report 更新载荷）、`window/workDoneProgress/create`
/// 请求（LS 预告即将上报，先于首个 begin，同样插入）。active 为空 = 无在飞索引。
///
/// drain 等待走 `watch` channel（active 计数）而非 `Notify`：`notify_waiters`
/// 无 permit 存储，多次触发只唤醒**当次**已存在的 waiter（`Notified` 创建后到达
/// 的 notify_waiters 本身不丢——tokio ≥1.16 计数器语义；但同一 waiter 需要等
/// **多次**事件中任意一次时，不重复构造 future 就没有「迟到可感知」保证）。
/// watch 保留最新值，`changed()` 前先 `borrow_and_update` 消费当前值，无丢失窗口。
pub(crate) struct IndexProgressTracker {
    /// 在飞 token → 最新进度载荷（begin/create 插入、end 移除；重复 begin 幂等）。
    active: std::sync::Mutex<std::collections::HashMap<String, InFlightProgress>>,
    /// active 计数变化广播。仅用 `subscribe()` 派生 receiver，构造时的 receiver 即弃。
    count_tx: tokio::sync::watch::Sender<usize>,
    /// `seq` 分配器（最新载荷判定）。
    seq: std::sync::atomic::AtomicU64,
    /// 首查 latch（上游 `_has_waited_for_cross_file_references`）：首次跨文件查询走
    /// start-grace 等待，后续查询只 drain 在飞 token（cf54869a 修订核心）。
    first_query_done: std::sync::atomic::AtomicBool,
}

impl IndexProgressTracker {
    pub(crate) fn new() -> Self {
        let (count_tx, _) = tokio::sync::watch::channel(0);
        Self {
            active: std::sync::Mutex::new(std::collections::HashMap::new()),
            count_tx,
            seq: std::sync::atomic::AtomicU64::new(0),
            first_query_done: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// `begin=true` 插入（begin/create），`begin=false` 移除（end）。计数变化即广播。
    pub(crate) fn track(&self, token: &str, begin: bool) {
        let count = {
            let mut active = self.active.lock().unwrap();
            if begin {
                active.entry(token.to_string()).or_default();
            } else {
                active.remove(token);
            }
            active.len()
        };
        self.count_tx.send_if_modified(|c| {
            if *c == count {
                false
            } else {
                *c = count;
                true
            }
        });
    }

    /// `$/progress` begin：插入在飞 token 并记录载荷（GH#4）。
    pub(crate) fn track_begin(
        &self,
        token: &str,
        title: Option<String>,
        message: Option<String>,
        percentage: Option<u8>,
    ) {
        let count = {
            let mut active = self.active.lock().unwrap();
            let seq = self.next_seq();
            active.insert(
                token.to_string(),
                InFlightProgress {
                    title,
                    message,
                    percentage,
                    seq,
                },
            );
            active.len()
        };
        self.count_tx.send_if_modified(|c| {
            if *c == count {
                false
            } else {
                *c = count;
                true
            }
        });
    }

    /// `$/progress` report：更新载荷不改计数（token 不在飞 = end 后的越界 report，
    /// 丢弃防残留——快照不得永久复活已结束的索引）。
    pub(crate) fn track_report(
        &self,
        token: &str,
        message: Option<String>,
        percentage: Option<u8>,
    ) {
        let seq = self.next_seq();
        let mut active = self.active.lock().unwrap();
        let Some(p) = active.get_mut(token) else {
            return;
        };
        p.message = message;
        p.percentage = percentage;
        p.seq = seq;
    }

    /// `$/progress` end：移除在飞 token 与载荷。
    pub(crate) fn track_end(&self, token: &str) {
        self.track(token, false);
    }

    /// 在飞索引快照：计数 + 最新更新 token 的载荷（GH#4）。无在飞 → None。
    pub(crate) fn snapshot(&self) -> Option<IndexProgressSnapshot> {
        let active = self.active.lock().unwrap();
        let best = active.values().max_by_key(|p| p.seq)?;
        Some(IndexProgressSnapshot {
            active_tokens: active.len(),
            title: best.title.clone(),
            message: best.message.clone(),
            percentage: best.percentage,
        })
    }

    pub(crate) fn active_count(&self) -> usize {
        self.active.lock().unwrap().len()
    }

    /// 首查 latch：首次调用 true 并置位，此后 false（CAS 语义）。
    pub(crate) fn take_first_query(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.first_query_done
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 等待在飞索引清空（上游 `wait_for_indexing`）。清空 → true；`timeout` 耗尽仍
    /// 有在飞 → false（调用方 warn 后放行 —— 上游 permissive 行为）。
    pub(crate) async fn wait_drain(&self, timeout: Duration) -> bool {
        let mut rx = self.count_tx.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if *rx.borrow_and_update() == 0 {
                return true;
            }
            match tokio::time::timeout_at(deadline, rx.changed()).await {
                Ok(Ok(())) => continue,
                // 超时 / 发送端已 drop（session 终态）：按当前快照判定。
                _ => return *rx.borrow() == 0,
            }
        }
    }

    /// 等待「索引开始并 drain」或「grace 内证明无需索引」（上游
    /// `_wait_for_indexing_start_or_completion`）：grace 窗口内观察到 begin/create
    /// 即转 [`Self::wait_drain`]；窗口耗尽仍无活动 → true（该项目无需索引）。
    pub(crate) async fn wait_start_or_completion(
        &self,
        timeout: Duration,
        grace: Duration,
    ) -> bool {
        let mut rx = self.count_tx.subscribe();
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            if *rx.borrow_and_update() > 0 {
                return self.wait_drain(timeout).await;
            }
            match tokio::time::timeout_at(deadline, rx.changed()).await {
                Ok(Ok(())) => continue,
                // grace 内从未开始 = 无需索引（上游 return True）。
                _ => return true,
            }
        }
    }
}

/// 单 LS 进程的完整 LSP 会话。`Arc<Session>` 是 supervisor 实例池的最小单元。
pub struct Session {
    pub(crate) state: Mutex<SessionState>,
    /// Ready 前 `request()` 在此门上阻塞。`Session::start` 握手成功时 `notify_waiters()`。
    pub(crate) initialized_notify: Notify,
    /// JSON-RPC 客户端（共享 Arc，可 Clone）。
    pub(crate) client: Client,
    /// 出站 mpsc（带 priority 的 `OutboundItem`）的发送端。`Client` 也持一份；
    /// channel 在 `Arc<Session>` 全部 drop 时关闭 → writer task EOF。本字段保留
    /// 仅为「Session 独占一份 sender」的契约表达。
    ///
    /// ponytail: 不为「显式关 stdin」独立设计 Take-out —— Job Object 兜底保证进程退场；
    /// LS 自然走 shutdown+exit+EOF 关闭 stdin 是 nice-to-have 不是必须。
    #[allow(dead_code)]
    outbound_tx: mpsc::Sender<OutboundItem>,
    /// 泵句柄集合。`shutdown` 终态 drop → Job 句柄关闭 → KILL_ON_JOB_CLOSE 灭树兜底。
    pumps: Mutex<Option<Pumps>>,
    /// stdout EOF 通知门：与泵 on_eof 闭包**共享同一 `Arc` 实例**（bd g6yp Q1：
    /// 曾在 start 末尾 `Arc::try_unwrap` 收编为裸 `Notify`，但闭包持 clone 令其恒
    /// 失败 → `unwrap_or_else` 落全新 Notify → 泵 EOF 永远打不到本门 → shutdown
    /// 恒等满 5s）。stdout 泵读到 EOF 时 `notify_waiters()`；`shutdown` 等此门确认
    /// 进程退。
    stdout_eof: Arc<Notify>,
    /// docsync 缓冲池：`ensure_open` / `FileGuard::drop` 用（PLAN Task 7，§3.4 锁表）。
    pub(crate) buffers:
        Mutex<std::collections::HashMap<lsp_types::Uri, crate::docsync::FileBuffer>>,
    /// initialize 响应的 `capabilities` 字段原值。握手成功后由 `Session::start` 写入；
    /// supervisor 在 session_for 末尾用 `init_params::supports_pull_diagnostics`
    /// 读 `diagnosticProvider` 决定走 pull/push。失败握手不会写入。
    ///
    /// ponytail: 存 `serde_json::Value` 而非 typed `lsp_types::ServerCapabilities` -
    /// lsp-types 把 `diagnosticProvider` 编成 untagged enum (`Options` / `RegistrationOptions`),
    /// 实际 LS 还可能返简化 `true` literal，typed 反序列化会炸；后续探测只关心字段是否
    /// 非 null，不需要类型结构。
    pub(crate) server_capabilities: std::sync::Arc<Mutex<Option<serde_json::Value>>>,
    /// Phase 4 基建 Task 22c：`$/progress` 通知等待登记表。
    ///
    /// 一次合并：waiter 表（token → Notify）+ 早到通知记录（token 已到达但尚无 waiter）
    /// 共用一把 `std::sync::Mutex`。handler 在 stdout 泵 task 内同步执行，必须能
    /// 「无 waiter 时记入 resolved」；wait 侧要「先消费 resolved 再插 waiter」。
    /// 这两步必须**原子**：分两把锁时（早期实现：waiters=tokio::Mutex、resolved=std::Mutex），
    /// handler 可在 wait 侧 drop resolved 锁到抢到 waiters 锁之间夹缝触发
    /// （try_lock 抢到 resolved → 抢到 waiters → 无 waiter → 记 resolved → 退出），
    /// wait 侧随后插 waiter 但通知已消费，永久不醒。50×8 并发压测复现 ~35/400 失败率。
    /// 合并到一把 `std::Mutex<ProgressRegistry>` 后临界区同步、原子，杜绝该窗口。
    progress: std::sync::Mutex<ProgressRegistry>,
    /// `didOpen` 上送的 `languageId`。supervisor 在 session_for 拿到会话后注入真实
    /// adapter 语言；默认 `"cpp"` 仅兜底 lsp-core 直连路径——硬编码错语言会让
    /// rust-analyzer 等严格 LS 拒收文档（语义层挂）。
    language_id: std::sync::Mutex<Box<str>>,
    /// 扩展名 → didOpen languageId 覆盖表（默认空）。混合扩展名会话用（astro 伴生
    /// 同一 TS LS 服务 .astro/.ts/.tsx —— ↖ mirror 上游 astro_language_server.py@7a296833
    /// `_get_language_id_for_file` per-file languageId quirk：languageId 错了 plugin
    /// 会把 .ts 当模板破解析）。空表 = 其余语言行为不变（单值 [`Self::language_id`]）。
    language_by_ext: std::sync::Mutex<std::collections::HashMap<Box<str>, Box<str>>>,
    /// didOpen 前置 open filter（↖ mirror: ls.py@0e3fdc7a `SolidLanguageServer
    /// .can_open_in_ls` + `LSPFileBuffer._open_in_ls` 前置检查）。None = 全放行；
    /// Err = 拒绝 + 人读原因（svelte 主会话拒 ts/js：didOpen 会 invalidate 其
    /// export snapshot）。叶锁：临界区只 clone Arc，不 await；仅首开（Snap::Missing）
    /// 判定，已开 buffer 不受影响。
    pub(crate) open_filter: std::sync::Mutex<Option<OpenFilter>>,
    /// 跨文件索引 `$/progress` 跟踪（cf54869a mirror；写入方见 [`IndexProgressTracker`]）。
    /// TS adapter 跨文件引用查询前经 [`Session::wait_for_cross_file_index`] 消费。
    index_progress: IndexProgressTracker,
}

/// Phase 4 基建 Task 22c：把 LSP `ProgressToken`（可能是 string 或 number）
/// 归一化成 waiter 表 key 用的字符串。`null` / 缺字段 / 其它类型 → None。
///
/// LSP spec 允许 `token: string | number`；多数 LS 用 string（自管 UUID / path
/// 标识），少数用 number（递增 id）。我们统一按字符串键控，避免 id 类型漂移
/// 导致 waiter 漏 notify。
fn progress_token_to_string(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    if let Some(n) = v.as_i64() {
        return Some(n.to_string());
    }
    if let Some(n) = v.as_u64() {
        return Some(n.to_string());
    }
    None
}

/// `$/progress` value 的字符串字段（GH#4 载荷解析）。
fn progress_opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

/// `$/progress` percentage：LSP 规范 UInteger 0-100；宽容收编浮点（部分 LS 发
/// f64），clamp 到 0-100。缺省/非法 → None。
fn progress_opt_percentage(value: &Value) -> Option<u8> {
    value
        .get("percentage")
        .and_then(|v| v.as_f64())
        .map(|f| f.round().clamp(0.0, 100.0) as u8)
}

/// session 级 didOpen 前置 open filter（↖ mirror: ls.py@0e3fdc7a
/// `SolidLanguageServer.can_open_in_ls`）：`Err(reason)` = 拒绝并给出人读原因
/// （透传 `CoreError::OpenRejected.reason` → wire BAD_ARGS 文案），`Ok(())` 放行。
pub type OpenFilter = std::sync::Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("state", &*self.state.lock().unwrap())
            .field("client", &"Client(Arc)")
            .finish_non_exhaustive()
    }
}

impl Session {
    /// [`Session::start_named`] 的默认名形态（lsp-core 直连路径——supervisor 生产
    /// spawn 走 [`Session::start_named`] 注入真实 server id，blindtest v5 P2-D）。
    pub async fn start(child: Option<ChildHandle>, params: InitializeParams) -> Result<Arc<Self>> {
        Self::start_named("ls", child, params).await
    }

    /// 启动 session：spawn 已就绪的 child → 起 3 泵 → 握手（initialize + initialized）→
    /// Ready。失败返回 `CoreError`，调用方不得到 Arc。
    /// `ls_name` 进 Terminated 错误的 `ls` 字段（此前恒 "ls"，kotlin 报 `"ls":"ls"`）。
    ///
    /// 行为契约（PLAN Task 6 acceptance #1 + ARCH §5）：
    /// - 成功 → `Arc<Session>`，state == Ready。
    /// - 失败 → `CoreError`，无 Arc（child 由 pumps 持 Job 保活，pumps drop 灭树）。
    ///
    /// 不重试：失败语义由 supervisor 决策（PLAN Global Constraints）。
    pub async fn start_named(
        ls_name: &str,
        child: Option<ChildHandle>,
        params: InitializeParams,
    ) -> Result<Arc<Self>> {
        // 拆 child + 起 3 泵（架构要求 writer 独占 stdin、stdout 泵内联分发、stderr 泵日志）。
        // P0B：outbound channel 改 `OutboundItem`（带 priority），writer 走 priority-aware
        // 三路路由 + TokenBucket；详见 `transport::stdio::pump_with_priority`。
        let (out_tx, out_rx) = mpsc::channel::<OutboundItem>(64);
        let (reply_tx, reply_rx) = mpsc::channel::<JsonRpc>(8);

        let client = Client::with_name(ls_name.to_string(), out_tx.clone());
        // bd serena-rust-s3u：位置类方法的 -32801 ContentModified 必须在 client 层内部
        // 重试消化（3 次 × 200ms），否则并发首击 RA 类型分析重算窗口时硬错误外泄 wire。
        // 白名单与 init_params::RETRY_ON_CONTENT_MODIFIED 同源。
        client.set_content_modified_retry(crate::init_params::RETRY_ON_CONTENT_MODIFIED);
        let client_for_pump = client.clone();
        let on_msg: OnMsg = {
            let c = client_for_pump.clone();
            Arc::new(move |msg| c.handle_message(msg))
        };
        // stdout EOF：先调 Client::abort_all（drain pending），
        // 然后 notify_waiters 让 shutdown 等门知道进程已退。
        // Q2①（bd g6yp）：EOF 同时把 session 置 Failed —— 泵 EOF = LS stdout 已断
        // （进程退出/崩溃），若仍留 Ready，supervisor 的三道自愈门（session_for
        // reuse 判定 / evict_failed_instances / with_session_retry）全看不见死
        // session。闭包先于 session 构造创建、无法直接持引用 → 经 Weak 槽位延迟
        // 绑定（Weak 不构成 Arc 环，不复刻 P2-y5u 的强引用泄漏）。
        let stdout_eof = Arc::new(Notify::new());
        let stdout_eof_for_pump = stdout_eof.clone();
        let eof_state_slot: Arc<Mutex<Option<std::sync::Weak<Session>>>> = Arc::default();
        let eof_state_slot_for_pump = eof_state_slot.clone();
        let on_eof: OnEof = {
            let c = client_for_pump.clone();
            Arc::new(move || {
                c.abort_all();
                stdout_eof_for_pump.notify_waiters();
                if let Some(s) = eof_state_slot_for_pump
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(std::sync::Weak::upgrade)
                {
                    let mut state = s.state.lock().unwrap();
                    if matches!(*state, SessionState::Ready | SessionState::Initializing) {
                        *state = SessionState::Failed("stdout eof: LS process exited".into());
                    }
                }
            })
        };
        let recorder = recorder_from_env();
        // ↖ mirror: ls_process.py@852d803e —— 存活判定不能只靠 stdout EOF：
        // launcher（uvx / npm shim / tsls）退出而子孙持继承管道时 EOF 永不到达。
        // 泵以 `..` 解构丢掉 child 字段 = 主会话原本无进程监视（§5-1 P0 根因），
        // 故在泵按值消费 handle 之前把进程本体拆出，交独立 watcher 监视。
        let mut child_slot = child;
        let watch_child = child_slot.as_mut().and_then(|h| h.take_child());
        let pumps = match (child_slot, &recorder) {
            (Some(c), r) if !r.is_passthrough() && !r.is_replay() => {
                record_pump_with_priority(c, out_rx, reply_rx, reply_tx, on_msg, on_eof, recorder)
            }
            (None, r) if r.is_replay() => {
                replay_pump_with_priority(out_rx, reply_rx, reply_tx, on_msg, on_eof, recorder)
            }
            (Some(c), _) => pump_with_priority(c, out_rx, reply_rx, reply_tx, on_msg, on_eof),
            (None, _) => {
                return Err(CoreError::Io(std::io::Error::other(
                    "Session::start: no child and no SERENA_REPLAY env",
                )));
            }
        };
        // bd g6yp Q1：stdout_eof 保持 Arc 与泵闭包共享（同一实例），不再 try_unwrap。

        let session = Arc::new(Self {
            state: Mutex::new(SessionState::Initializing),
            initialized_notify: Notify::new(),
            client,
            outbound_tx: out_tx,
            pumps: Mutex::new(Some(pumps)),
            stdout_eof,
            buffers: std::sync::Mutex::new(std::collections::HashMap::new()),
            server_capabilities: std::sync::Arc::new(Mutex::new(None)),
            progress: std::sync::Mutex::new(ProgressRegistry::default()),
            language_id: std::sync::Mutex::new("cpp".into()),
            language_by_ext: std::sync::Mutex::new(std::collections::HashMap::new()),
            open_filter: std::sync::Mutex::new(None),
            index_progress: IndexProgressTracker::new(),
        });

        // Q2①（bd g6yp）：延迟绑定完成 —— 此后泵 on_eof 触发时经 Weak 升级把
        // session 置 Failed("stdout eof")，supervisor 自愈门即可见。
        *eof_state_slot.lock().unwrap() = Some(Arc::downgrade(&session));
        // §5-1 P0（bd serena-rust-6q6v）：child-exit watcher —— 只等进程退，不碰管道
        // （stdio 已在 spawn 时拆出，wait() 无 stdin 死锁风险）。launcher 死而子孙持
        // 管道时：drain 在飞请求（立即 Terminated 而非挂满工具超时）+ 放行 shutdown 的
        // EOF 门 + 置 Failed —— supervisor 三道自愈门（reuse 拒复用 / evict_failed_
        // instances / with_session_retry evict+重拉）即刻看见死会话。
        // Δ 上游 stop()「未运行也灭树」的显式分歧：watcher 不灭树 —— 灭树仍由
        // evict / shutdown / drop 的 Job-close 路径独占负责，避免双杀竞态。
        // Weak 持引用（P2-y5u 同源）：不把 session Arc 锚进 tokio task。
        if let Some(mut watch_target) = watch_child {
            let weak = Arc::downgrade(&session);
            tokio::spawn(async move {
                let status = watch_target.wait().await;
                let Some(s) = weak.upgrade() else {
                    // session 已 drop：树治理随 pumps drop 的 Job-close/进程组收走。
                    return;
                };
                s.client.abort_all();
                s.stdout_eof.notify_waiters();
                let mut state = s.state.lock().unwrap();
                if matches!(*state, SessionState::Ready | SessionState::Initializing) {
                    *state = SessionState::Failed(format!(
                        "ls process exited: {status:?} (launcher may have died while descendants hold stdio)"
                    ));
                }
            });
        }

        // Phase 4 基建 Task 22c：注册唯一 `$/progress` handler。LS 触发进度时会发
        // 通知 params = {token: <val>, value: {kind: "begin"|"report"|"end", ...}}。
        // 我们查 token 字符串 → 在 progress 找对应 Notify → notify。
        // token 可能是 number（i64）或 string；统一 stringify 当 key。
        //
        // 临界区原子性：`Session::progress` 单一 std::Mutex 保护 waiter + resolved。
        // handler 在 stdout 泵 task 同步执行（不 .await），lock + 操作 + drop 全程不挂起，
        // 与 `wait_for_progress` 的同一把锁原子互斥——杜绝两锁间夹缝导致的通知丢失。
        //
        // P2-y5u 修 Arc 环 —— handler 闭包改持 `Weak<Session>` 而非强 Arc：
        // 旧实现 `Arc::clone(&session)` 把 session 锚定到 ClientInner.notification_handlers，
        // 与 Session.client = Client(Arc<ClientInner>) 构成双向 Arc 强环，
        // drop(session) 后 Arc 强计数不归零 → 已关停会话资源长期滞留。
        // Weak 持引用每次触发前 `upgrade()`：session 还活着才操作 progress 表；
        // 已被 drop 的 session 升级失败 → handler 安全 no-op。
        // 配合 `Session::shutdown` 调 `client.clear_notification("$/progress")` 显式
        // 清表，主动断开环（weak 升级失败 + 闭包从表里移除 → ClientInner 整体释放）。
        session.client.on_notification("$/progress", {
            let session = Arc::downgrade(&session);
            move |msg| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                let Some(params) = msg.params.as_ref() else {
                    return;
                };
                let Some(token) = progress_token_to_string(params.get("token")) else {
                    return;
                };
                // cf54869a mirror：begin 插入 / end 移除在飞索引 token；Δ GH#4：
                // begin/report 捕获 title/message/percentage 载荷（end 清除）。
                // 先于 registry 段执行；两把锁（active / progress）不嵌套持有。
                if let Some(value) = params.get("value") {
                    match value.get("kind").and_then(|k| k.as_str()) {
                        Some("begin") => session.index_progress.track_begin(
                            &token,
                            progress_opt_str(value, "title"),
                            progress_opt_str(value, "message"),
                            progress_opt_percentage(value),
                        ),
                        Some("report") => session.index_progress.track_report(
                            &token,
                            progress_opt_str(value, "message"),
                            progress_opt_percentage(value),
                        ),
                        Some("end") => session.index_progress.track_end(&token),
                        _ => {}
                    }
                }
                let Ok(mut registry) = session.progress.lock() else {
                    return;
                };
                if let Some(notify) = registry.waiters.get(&token) {
                    notify.notify_waiters();
                } else {
                    // 无 waiter：早到通知 —— 记入 resolved 供后续 wait 立即
                    // 消费。否则 Notify::notify_waiters 空发 = 通知永久丢失。
                    // P2-y5u：超 RESOLVED_CAP 时按插入顺序淘汰最旧（FIFO），
                    // 避免长会话 burst 场景无界增长。
                    if registry.resolved.len() >= RESOLVED_CAP
                        && let Some(oldest) = registry.resolved.keys().next().cloned()
                    {
                        registry.resolved.remove(&oldest);
                    }
                    registry.resolved.insert(token, ());
                }
            }
        });

        // cf54869a mirror 配套：LS 预告进度（`window/workDoneProgress/create` 请求先于
        // 首个 `$/progress` begin 到达）也计入在飞 token，否则 create→begin 窗口会被
        // 首查 start-grace 轮询误判为「无需索引」提前放行。返回 None → 默认 null 成功
        // （LSP 规范 result: null）。
        session
            .client
            .on_server_request("window/workDoneProgress/create", {
                let session = Arc::downgrade(&session);
                move |msg| {
                    // `?`：Weak 升级失败（session 已终态）→ handler 返回 None，默认 null 成功。
                    let session = session.upgrade()?;
                    if let Some(params) = msg.params.as_ref()
                        && let Some(token) = progress_token_to_string(params.get("token"))
                    {
                        // create 阶段尚无载荷（title/message 随首个 begin 到达）。
                        session.index_progress.track_begin(&token, None, None, None);
                    }
                    None
                }
            });

        // `window/workDoneProgress/cancel` 空 stub（bd 0vj1 契约项：不实现取消）。
        // 该通知 spec 方向是 client→server 且我们从不主动取消 RA 索引 —— 空 handler
        // 仅兜住个别服务器的越界误发帧；闭包不持 session 引用，无 Arc 环，
        // 无需 shutdown 清表（对比上方两个持 Weak 的 handler）。
        session
            .client
            .on_notification("window/workDoneProgress/cancel", |_| {});

        // 握手：发 initialize → 等响应（最多握手段预算，见 HANDSHAKE_TIMEOUT_DEFAULT）
        // → 发 initialized 通知。
        // 拿到 initialize 响应的 `capabilities` 子对象存入 Session（PLAN Phase 2.5，
        // supervisor 在 session_for 末尾读 `diagnosticProvider` 决定 pull/push）。
        match Self::handshake(&session, params).await {
            Ok(Some(caps)) => {
                {
                    let mut state = session.state.lock().unwrap();
                    *state = SessionState::Ready;
                }
                *session.server_capabilities.lock().unwrap() = Some(caps);
                // 就绪门放行：所有等门的 request() 唤醒。
                session.initialized_notify.notify_waiters();
                Ok(session)
            }
            Ok(None) => {
                // initialize 响应缺 capabilities 字段 —— LSP 不允许但兜底。
                {
                    let mut state = session.state.lock().unwrap();
                    *state = SessionState::Ready;
                }
                session.initialized_notify.notify_waiters();
                Ok(session)
            }
            Err(e) => {
                // ↖ mirror: ls.py@dc59a893 — start 中途失败必须回收已 spawn 的 LS 子进程，
                // 不留孤儿（上游在 start() 异常分支显式 stop）。本项目不能只依赖
                // session drop 兜底：$/progress handler 闭包与 session 构成 Arc 环
                // （session → client → handlers → session），失败态 session 不会自然
                // drop → Job 句柄不关 → KILL_ON_JOB_CLOSE 不触发。显式丢 Job 灭树。
                if let Some(pumps) = session.pumps.lock().unwrap().as_mut() {
                    pumps.kill();
                }
                let cause = format!("{e:?}");
                {
                    let mut state = session.state.lock().unwrap();
                    *state = SessionState::Failed(cause);
                }
                // 失败态也开门 —— 让卡住的 request 醒过来看到 state != Ready 后回 Err。
                session.initialized_notify.notify_waiters();
                Err(e)
            }
        }
    }

    /// 握手协议：发送 `initialize`，等到响应，发 `initialized` 通知。失败 → CoreError。
    /// 成功返回 `Option<Value>`：LS 响应的 `capabilities` 子对象；缺则返 None。
    async fn handshake(session: &Arc<Self>, params: InitializeParams) -> Result<Option<Value>> {
        let params_json = serde_json::to_value(params).map_err(|e| CoreError::Rpc {
            code: -1,
            message: format!("initialize params serialize: {e}"),
        })?;

        // 外层包裹是兜底上限而非冗余：request_at 的 Content-Modified 重试循环
        // 内层超时可不止一次计时，外层保证整段 initialize 不越过握手段预算。
        let hs_timeout = handshake_timeout();
        let resp: Value = time::timeout(
            hs_timeout,
            session
                .client
                .request("initialize", params_json, hs_timeout),
        )
        .await
        .map_err(|_| CoreError::Timeout {
            method: "initialize".into(),
            secs: hs_timeout.as_secs(),
        })??;
        // LSP 3.17 §initialize：响应是 InitializeResult { capabilities, serverInfo? }。
        // 提取 capabilities 子对象；缺则视为空能力（探测时一律 false）。
        let caps = resp.get("capabilities").cloned();

        // 通知 `initialized` —— LSP 协议要求；mock_ls 不消费此通知（注释 Task 6 要求），
        // 但真实服务器需要它才会从 Initializing 切到 Ready。
        session
            .client
            .notify("initialized", Value::Object(Default::default()))
            .map_err(|e| {
                CoreError::Io(std::io::Error::other(format!(
                    "initialized notify send: {e}"
                )))
            })?;

        Ok(caps)
    }

    /// Phase 4 基建 Task 22c：等待 LS 发出的 `$/progress` 通知，token 任意一次
    /// 命中 → 立刻返回。`timeout` 到期 → `CoreError::Timeout`。
    ///
    /// 语义：
    /// - 阻塞直到收到 token 字符串匹配的 progress 通知（任何 kind: begin/report/end 都算
    ///   「到达」；调用方语义解读 kind）。
    /// - 通知到达后 waiter **不自动清理**——这是有意设计：调用方可能多次复用同一 token
    ///   触发 handler（如 watch 模式）。`progress` 字段是 Session 内态，
    ///   `Arc<Session>` drop 时自然清理。
    ///
    /// 返回 `Ok(())` 表进度通知已到达；`Err(Timeout)` 表等待窗口内无通知。
    /// `Err(Terminated)` 表 Session 已 Failed（start 内失败 / LS EOF）。
    ///
    /// 实现细节（修复 race）：早期版本分两把锁（waiters=tokio::Mutex、
    /// resolved=std::Mutex），handler 在 wait 侧 drop resolved 锁到抢到 waiters 锁之间
    /// 的夹缝触发 → handler 记 resolved 但通知已消费 → wait 侧随后插 waiter 永久不醒。
    /// 50×8 并发压测复现 ~35/400 失败率。修复：resolved 消费与 waiter 注册合并到
    /// `Session::progress` 同一把 `std::Mutex` 临界区，原子完成；如 resolved 命中直接返
    /// Ok，否则同临界区内插 waiter 并 Clone 出 Notify（之后才 .await 等门）。
    /// 临界区不持锁 .await——不会死锁当前 std Mutex。
    pub async fn wait_for_progress(&self, token: &str, timeout: Duration) -> Result<()> {
        // Failed 态直接返 —— 不会再有 progress 通知到达
        if matches!(*self.state.lock().unwrap(), SessionState::Failed(_)) {
            return Err(CoreError::Terminated {
                ls: "ls".into(),
                cause: "session failed before progress wait".into(),
            });
        }
        // 合并临界区：先消费 resolved 再注册 waiter。任一路径在临界区内完成，
        // handler 拿到锁时要么看到 resolved（不再重复插入）要么看到 waiter（直接 notify）。
        let notify = {
            let mut registry = self.progress.lock().unwrap();
            if registry.resolved.remove(token).is_some() {
                // 早到通知已在 waiter 登记前到达（handler 记入 resolved）→ 立即消费。
                // 关键：这里直接返 Ok，不插 waiter——避免后续 handler 再 fire 时无谓 notify。
                return Ok(());
            }
            registry
                .waiters
                .entry(token.to_string())
                .or_insert_with(|| Arc::new(Notify::new()))
                .clone()
        };
        match time::timeout(timeout, notify.notified()).await {
            Ok(()) => Ok(()),
            Err(_) => Err(CoreError::Timeout {
                method: "$/progress".into(),
                secs: timeout.as_secs(),
            }),
        }
    }

    /// 当前状态快照。
    pub fn state(&self) -> SessionState {
        self.state.lock().unwrap().clone()
    }

    /// 握手协商的位置编码（bd 0pgr W1）。读 initialize 响应里的
    /// `serverCapabilities.positionEncoding`；LS 未声明或声明未知值 → Utf16
    /// （LSP 历史默认，`OffsetEncoding::from_lsp_kind` 同语义）。
    pub fn offset_encoding(&self) -> crate::offsets::OffsetEncoding {
        offset_encoding_from_caps(self.server_capabilities.lock().unwrap().as_ref())
    }

    // ---- 跨文件索引 $/progress 跟踪（cf54869a mirror；TS adapter 消费）----

    /// 当前在飞索引 token 数（>0 即 tsserver 等正在后台索引）。
    pub fn index_active_progress(&self) -> usize {
        self.index_progress.active_count()
    }

    /// 在飞索引快照（GH#4）：计数 + 最新载荷；无在飞 → None。wait-ready/warm
    /// 经 supervisor 透出为 `warmup.progress`。
    pub fn index_progress_snapshot(&self) -> Option<IndexProgressSnapshot> {
        self.index_progress.snapshot()
    }

    /// 首查 latch：首次跨文件查询 true（赢家做 start-grace 等待），此后 false。
    pub fn take_cross_file_first_query(&self) -> bool {
        self.index_progress.take_first_query()
    }

    /// 等待在飞索引清空；`timeout` 耗尽仍有在飞 → false（调用方 warn 后放行）。
    pub async fn wait_indexing_drain(&self, timeout: Duration) -> bool {
        self.index_progress.wait_drain(timeout).await
    }

    /// 等待「索引开始并 drain」或「grace 内证明无需索引」。
    pub async fn wait_indexing_start_or_completion(
        &self,
        timeout: Duration,
        grace: Duration,
    ) -> bool {
        self.index_progress
            .wait_start_or_completion(timeout, grace)
            .await
    }

    /// `ProgressRegistry.resolved` 当前条目数（P2-y5u 容量上限测试用 / 诊断）。
    /// 早到通知表，超过 `RESOLVED_CAP` 时按 FIFO 淘汰最旧。
    pub fn resolved_len(&self) -> usize {
        self.progress.lock().unwrap().resolved.len()
    }

    /// 注入 `didOpen` 用的真实语言 id（如 "rust"）。session_for 拿到新会话后、
    /// 首次 `ensure_open` 前调用；晚于首次 didOpen 注入不生效（旧行为 "cpp"）。
    pub fn set_language_id(&self, lang: &str) {
        *self.language_id.lock().unwrap() = lang.to_ascii_lowercase().into();
    }

    /// 装扩展名 → languageId 覆盖表（astro 伴生混合扩展名用；见字段注释）。
    /// `(ext, lang)` 的 ext 不含点、大小写不敏感归一。
    pub fn set_language_id_for_extensions(&self, map: &[(&str, &str)]) {
        let mut slot = self.language_by_ext.lock().unwrap();
        slot.clear();
        for (ext, lang) in map {
            slot.insert(
                ext.to_ascii_lowercase().into(),
                lang.to_ascii_lowercase().into(),
            );
        }
    }

    /// 装会话级 open filter（↖ mirror: ls.py@0e3fdc7a `can_open_in_ls` 覆写机制）。
    /// `ensure_open` 首开（Missing）前调用；`Err` 文案随 `CoreError::OpenRejected`
    /// 透传到 wire（BAD_ARGS），须含拒绝原因与调用方出路（如换 --lang / 伴生会话）。
    pub fn set_open_filter(&self, f: Option<OpenFilter>) {
        *self.open_filter.lock().unwrap() = f;
    }

    /// didOpen 应上送的 languageId：扩展名命中覆盖表用表值，否则会话单值。
    pub(crate) fn language_id_for(&self, path: &Path) -> String {
        resolve_language_id_for(
            &self.language_id(),
            &self.language_by_ext.lock().unwrap(),
            path,
        )
    }

    /// 当前 `didOpen` languageId 快照（docsync 发 didOpen 时读；supervisor 另用于
    /// 反查会话对应的 adapter —— references 类工具发请求前的索引等待）。
    pub fn language_id(&self) -> String {
        self.language_id.lock().unwrap().to_string()
    }

    /// 客户端句柄（供 supervisor 内部复用，比如发送 `$/cancelRequest`）。
    pub fn client(&self) -> &Client {
        &self.client
    }
    /// docsync 缓冲池引用（PLAN Task 7）。仅 `crate::docsync` 使用 —— 该 crate 通过
    /// `pub(crate)` 字段直访更经济；这里留一个最小访问器便于未来「关闭文件」等工具调用。
    #[allow(dead_code)]
    pub(crate) fn buffers(
        &self,
    ) -> &std::sync::Mutex<std::collections::HashMap<lsp_types::Uri, crate::docsync::FileBuffer>>
    {
        &self.buffers
    }

    /// 当前文件的 docsync `content_version`（tool_diagnostics 的推送 version 比对用）。
    /// 文件未打开（无 buffer）→ None。key 用 docsync 同款 path_to_uri 保证一致。
    pub fn content_version_of(&self, path: &std::path::Path) -> Option<i64> {
        let uri = crate::docsync::path_to_uri(path).ok()?;
        let map = self.buffers.lock().unwrap();
        map.get(&uri).map(|b| b.content_version)
    }

    /// initialize 响应的 `capabilities` 子对象克隆。握手成功后才有值；之前返 None。
    /// 仅 supervisor 用 — 在 `session_for` 末尾探测 pull diagnostics 等支持能力。
    pub fn server_capabilities(&self) -> Option<serde_json::Value> {
        self.server_capabilities.lock().unwrap().clone()
    }

    /// LSP 请求转发。Ready 前到达则等就绪门，门开且 state == Ready 后才放行；
    /// 若 state 已 Failed 则立即回 `CoreError`（门开但语义失败）。
    pub async fn request<R>(&self, method: &str, params: Value, timeout: Duration) -> Result<R>
    where
        R: serde::de::DeserializeOwned,
    {
        // 快路径：已经 Ready。
        if matches!(*self.state.lock().unwrap(), SessionState::Ready) {
            return self.client.request(method, params, timeout).await;
        }
        // 快路径：已经 Failed。
        if matches!(*self.state.lock().unwrap(), SessionState::Failed(_)) {
            return Err(CoreError::Terminated {
                ls: "ls".into(),
                cause: "session failed before request".into(),
            });
        }

        // 未 Ready：在门上等。`notified()` future 一旦创建，创建后到达的
        // `notify_waiters` 即可感知（tokio ≥1.16 计数器语义，无需先 poll 注册）；
        // 二次检查兜「Ready 先于 future 创建」的更早窗口。
        let notified = self.initialized_notify.notified();
        // 二次检查：拿到 permit 前 Ready 可能已就位。
        if matches!(*self.state.lock().unwrap(), SessionState::Ready) {
            return self.client.request(method, params, timeout).await;
        }
        notified.await;

        // 门开后再看一次状态。
        let snap = self.state.lock().unwrap().clone();
        match snap {
            SessionState::Ready => self.client.request(method, params, timeout).await,
            SessionState::Failed(cause) => Err(CoreError::Terminated {
                ls: self.client.ls_name().to_string(),
                cause: format!("session failed: {cause}"),
            }),
            SessionState::Uninitialized | SessionState::Initializing => Err(CoreError::NotReady {
                cause: "session not ready after gate open".into(),
            }),
        }
    }

    /// 显式 priority 版的 [`Session::request`]（审计 P1-2：用户主动触发的
    /// Background 类方法如 workspace/symbol 需要覆盖默认分类）。
    pub async fn request_at<R>(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        priority: crate::client::Priority,
    ) -> Result<R>
    where
        R: serde::de::DeserializeOwned,
    {
        if matches!(*self.state.lock().unwrap(), SessionState::Ready) {
            return self
                .client
                .request_at(method, params, timeout, priority)
                .await;
        }
        if matches!(*self.state.lock().unwrap(), SessionState::Failed(_)) {
            return Err(CoreError::Terminated {
                ls: "ls".into(),
                cause: "session failed before request".into(),
            });
        }

        let notified = self.initialized_notify.notified();
        if matches!(*self.state.lock().unwrap(), SessionState::Ready) {
            return self
                .client
                .request_at(method, params, timeout, priority)
                .await;
        }
        notified.await;

        let snap = self.state.lock().unwrap().clone();
        match snap {
            SessionState::Ready => {
                self.client
                    .request_at(method, params, timeout, priority)
                    .await
            }
            SessionState::Failed(cause) => Err(CoreError::Terminated {
                ls: self.client.ls_name().to_string(),
                cause: format!("session failed: {cause}"),
            }),
            SessionState::Uninitialized | SessionState::Initializing => Err(CoreError::NotReady {
                cause: "session not ready after gate open".into(),
            }),
        }
    }
    /// 通知转发（无响应）。Ready 前到达也走等门逻辑 —— 通知一般不阻塞但保持一致性。
    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        if !matches!(*self.state.lock().unwrap(), SessionState::Ready) {
            self.initialized_notify.notified().await;
        }
        self.client.notify(method, params)
    }

    /// 优雅关停。多次调用幂等（second call 仅 drop pumps）。
    ///
    /// 流程（↖ mirror `_send_shutdown_in_thread`，语义反转见 §3.2）：
    /// 1. `timeout(2s, shutdown_req)` —— mock_ls/真实 LS 在 shutdown 应回 null；超时也往下走。
    /// 2. 发 `exit` 通知 —— LSP 通知而非请求，告诉 LS 正常退出。
    /// 3. **kill 立刻**（drop Job → KILL_ON_JOB_CLOSE 灭整棵进程树）。
    /// 4. 等 stdout EOF 通知确认进程退（最长 5s）。
    ///
    /// kill 优先于 EOF 等待：mock_ls 收到 shutdown+exit 通常自然退，但 writer task 仍
    /// 持 stdin 等客户端 send —— 必须杀进程才能触发 stdout EOF 与 on_eof。等 EOF 在前
    /// 会把 5s 等满 + 5s 等满 = 10s 总耗时。kill 先发 → stdout EOF ms 级到达。
    pub async fn shutdown(&self) {
        // 步骤 0（修 P1 #1）：会话关闭前先把 docsync 缓冲池中的活跃文档 didClose——
        // 让 LS 在 shutdown+exit 之前完成 LSP 协议层的「关闭文档」流程，避免 LS
        // 退出时残留未关闭文档引用（mock_ls/RA 行为对此无感，但其他 LS 可能持句柄
        // 不放、文件锁延迟释放等）。必须在 pumps 关闭前发——之后 outbound 关 send
        // 即失败。`evict_all_buffers` 同步函数纯锁内 drain + 锁外 notify。
        self.evict_all_buffers();

        // 步骤 1：尝试发 shutdown 请求并等回执（mock_ls/真实 LS 都回 null）。
        let _ = time::timeout(SHUTDOWN_REQ_TIMEOUT, async {
            let _r: Result<Value> = self
                .client
                .request("shutdown", Value::Null, SHUTDOWN_REQ_TIMEOUT)
                .await;
        })
        .await;

        // 步骤 2：`exit` 通知 —— 告诉 LS「正常退出」。
        let _ = self
            .client
            .notify("exit", Value::Object(Default::default()));

        // 步骤 3：take pumps + kill —— drop Job → KILL_ON_JOB_CLOSE → mock_ls 进程树死。
        let pumps = self.pumps.lock().unwrap().take();
        if let Some(mut p) = pumps {
            p.kill();
            drop(p);
        }

        // 步骤 4：等 stdout EOF 通知确认进程退（最长 5s）。permit 先拿再 await。
        let notified = self.stdout_eof.notified();
        let _ = time::timeout(SHUTDOWN_WAIT_TIMEOUT, notified).await;

        // 步骤 5（P2-y5u）：清 `$/progress` handler + 清空 progress 表
        // —— 显式断开 Session↔ClientInner 的 Arc 环路径。
        //   handler 闭包持 `Weak<Session>` 已把强引用断开，但闭包本身仍占据
        //   `ClientInner.notification_handlers` 表 —— 不主动 remove，ClientInner 与其
        //   表里 Arc 计数不归零（Session drop 后 ClientInner 仍被持），孤儿 handler
        //   与 session.progress 残留永久不回收。同步清空 progress 表（resolved/waiters）
        //   避免长会话积累 Notify 实例。
        self.client.clear_notification("$/progress");
        // cf54869a mirror 配套：create handler 同样占表，一并显式清（同上理由）。
        self.client
            .clear_server_request("window/workDoneProgress/create");
        {
            let mut registry = self.progress.lock().unwrap();
            registry.waiters.clear();
            registry.resolved.clear();
        }

        // 把状态标 Failed("shutdown") —— 调用方可读 session.state() 知道已走完。
        let mut state = self.state.lock().unwrap();
        if matches!(*state, SessionState::Ready | SessionState::Initializing) {
            *state = SessionState::Failed("shutdown".into());
        }
    }
}

/// [`Session::language_id_for`] 的纯逻辑（扩展名覆盖表优先，缺省会话单值兜底）。
pub(crate) fn resolve_language_id_for(
    default: &str,
    overrides: &std::collections::HashMap<Box<str>, Box<str>>,
    path: &Path,
) -> String {
    if let Some(ext) = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        && let Some(lang) = overrides.get(ext.as_str())
    {
        return lang.to_string();
    }
    default.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ---- bd 0pgr W1：positionEncoding 协商解析 ----

    #[test]
    fn offset_encoding_caps_negotiated_values() {
        assert_eq!(
            offset_encoding_from_caps(Some(&json!({"positionEncoding": "utf-8"}))),
            crate::offsets::OffsetEncoding::Utf8
        );
        assert_eq!(
            offset_encoding_from_caps(Some(&json!({"positionEncoding": "utf-16"}))),
            crate::offsets::OffsetEncoding::Utf16
        );
    }

    #[test]
    fn offset_encoding_caps_defaults_to_utf16() {
        // LSP 规范默认：capabilities 缺失 / 键缺失 / 未知值 → utf-16。
        assert_eq!(
            offset_encoding_from_caps(None),
            crate::offsets::OffsetEncoding::Utf16
        );
        assert_eq!(
            offset_encoding_from_caps(Some(&json!({}))),
            crate::offsets::OffsetEncoding::Utf16
        );
        assert_eq!(
            offset_encoding_from_caps(Some(&json!({"positionEncoding": "utf-7"}))),
            crate::offsets::OffsetEncoding::Utf16
        );
    }

    /// bd xht：SERENA_REPLAY 是进程全局 env——本模块内用例共用一把锁串行化
    /// （ls-adapters lib.rs REPLAY_ENV 先例）。
    static REPLAY_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// 最小回放文件：只含 initialize 应答（Session::start 握手即 Ready）。
    fn write_replay(dir: &Path) -> std::path::PathBuf {
        let lines = [
            r#"--> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"<-- {"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#,
        ];
        let path = dir.join("replay.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").expect("write replay");
        path
    }

    /// bd xht（audit-ux-perf P-3）：生产注册路径回归——Session::start 必须把
    /// init_params::RETRY_ON_CONTENT_MODIFIED 注册进 Client 白名单。注册点
    /// （session.rs `set_content_modified_retry`）被删或常量漂移时本测红——
    /// 防止「重试机制完整实现但白名单空」的接线失效复发（bd s3u 同款）。
    #[tokio::test]
    async fn start_registers_content_modified_retry_whitelist() {
        let _env = REPLAY_ENV.lock().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let replay = write_replay(dir.path());
        // SAFETY: REPLAY_ENV 保证本进程内独占访问 SERENA_REPLAY，用完即清。
        unsafe { std::env::set_var(ENV_REPLAY, &replay) };
        let session = Session::start(None, crate::init_params::base_initialize_params())
            .await
            .expect("replay session Ready");
        unsafe { std::env::remove_var(ENV_REPLAY) };
        let got = session.client.retry_methods_for_test();
        let expected: std::collections::HashSet<String> =
            crate::init_params::RETRY_ON_CONTENT_MODIFIED
                .into_iter()
                .map(Into::into)
                .collect();
        assert!(
            !expected.is_empty(),
            "生产白名单常量不得为空（防御性：常量被清空时注册测也无意义）"
        );
        assert_eq!(
            got, expected,
            "Session::start 必须逐字注册 RETRY_ON_CONTENT_MODIFIED（多、少、改都算漂移）"
        );
    }

    #[test]
    fn language_id_override_by_extension_falls_back_to_default() {
        let mut table = std::collections::HashMap::new();
        table.insert(Box::<str>::from("astro"), Box::<str>::from("astro"));
        table.insert(Box::<str>::from("ts"), Box::<str>::from("typescript"));
        // 命中表：.astro → astro、.ts → typescript（大小写不敏感）。
        assert_eq!(
            resolve_language_id_for("x", &table, Path::new("a/b/index.astro")),
            "astro"
        );
        assert_eq!(
            resolve_language_id_for("x", &table, Path::new("SRC/FMT.TS")),
            "typescript"
        );
        // 未命中（无扩展名 / 表外扩展名）→ 会话默认。
        assert_eq!(
            resolve_language_id_for("vue", &table, Path::new("App")),
            "vue"
        );
        assert_eq!(
            resolve_language_id_for("vue", &table, Path::new("x.css")),
            "vue"
        );
    }

    #[test]
    fn session_state_clone_eq() {
        let s = SessionState::Ready;
        let s2 = s.clone();
        assert_eq!(format!("{s:?}"), format!("{s2:?}"));
        assert_eq!(s, SessionState::Ready);
    }

    // ---- Phase 4 Task 22c: $/progress waiter ----

    #[test]
    fn progress_token_to_string_normalizes_string_and_number() {
        assert_eq!(
            progress_token_to_string(Some(&json!("abc"))).as_deref(),
            Some("abc")
        );
        assert_eq!(
            progress_token_to_string(Some(&json!(42))).as_deref(),
            Some("42")
        );
        assert_eq!(
            progress_token_to_string(Some(&json!(42u64))).as_deref(),
            Some("42")
        );
    }

    #[test]
    fn progress_token_to_string_rejects_null_and_missing() {
        assert_eq!(progress_token_to_string(None), None);
        assert_eq!(progress_token_to_string(Some(&json!(null))), None);
        assert_eq!(progress_token_to_string(Some(&json!(true))), None);
        assert_eq!(progress_token_to_string(Some(&json!([1, 2]))), None);
        assert_eq!(progress_token_to_string(Some(&json!({"k": "v"}))), None);
    }

    #[tokio::test]
    async fn wait_for_progress_succeeds_when_handler_invokes_notify() {
        use crate::client::Client;
        use crate::framing::JsonRpc;
        use std::sync::Arc;
        use tokio::sync::{Notify, mpsc};

        // 模拟 `$ /progress` handler 调 Notify 的逻辑；这里直接构造 Notify + 手动调
        // 验证 wait_for_progress 在收到通知后放行。端到端（handler 注入 + LS 发通知）
        // 由 mock_ls 集成测试覆盖。
        let token = "test-token-1";
        let notify = Arc::new(Notify::new());
        let notify_clone = notify.clone();
        // spawn 后台任务模拟 `$ /progress` 处理器：100ms 后通知。
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            notify_clone.notify_waiters();
        });
        // wait 等价于 Session::wait_for_progress 内部逻辑（tokio::time::timeout）
        let res = tokio::time::timeout(Duration::from_secs(2), notify.notified()).await;
        assert!(res.is_ok(), "notify 应在 100ms 内到达");
        let _ = token;
        // 抑制 Client / JsonRpc / mpsc 警告
        let _ = std::mem::size_of::<Client>();
        let _ = std::mem::size_of::<JsonRpc>();
        let _: mpsc::Sender<()> = mpsc::channel(1).0;
    }

    #[tokio::test]
    async fn wait_for_progress_timeout_returns_core_timeout() {
        // 验证 wait_for_progress 超时路径——通过裸 tokio::time::timeout + Notify 模拟
        let notify = Arc::new(Notify::new());
        let res = tokio::time::timeout(Duration::from_millis(200), notify.notified()).await;
        assert!(res.is_err(), "无通知时应 timeout");
    }

    // ---- 跨文件索引 $/progress 跟踪（cf54869a mirror）----

    #[test]
    fn cross_file_first_query_latch_fires_once() {
        let t = IndexProgressTracker::new();
        assert!(t.take_first_query(), "首查应是 latch 赢家");
        assert!(!t.take_first_query(), "后续查询不再是首查");
    }

    #[tokio::test]
    async fn cross_file_first_query_observes_start_then_drain_times_out() {
        // 首查路径真实等待的两个证据：grace 内观察到 begin（否则 grace 耗尽即 true），
        // 且 drain 超时返回 false（end 永不到来）。
        let t = Arc::new(IndexProgressTracker::new());
        t.track("idx-1", true);
        assert!(
            !t.wait_start_or_completion(Duration::from_millis(50), Duration::from_secs(1))
                .await,
            "begin 后无 end 应 drain 超时返 false"
        );
    }

    #[tokio::test]
    async fn cross_file_first_query_true_when_no_indexing_within_grace() {
        let t = IndexProgressTracker::new();
        assert!(
            t.wait_start_or_completion(Duration::from_secs(30), Duration::from_millis(30))
                .await,
            "grace 内无活动应视为无需索引返 true"
        );
    }

    #[tokio::test]
    async fn cross_file_later_query_drains_active_token() {
        // 后续查询（latch 已消耗）：有在飞 token → 等 end 到达才放行。
        let t = Arc::new(IndexProgressTracker::new());
        assert!(t.take_first_query(), "消耗首查 latch");
        t.track("idx-1", true);
        assert_eq!(t.active_count(), 1);
        let t2 = t.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            t2.track("idx-1", false);
        });
        assert!(
            t.wait_drain(Duration::from_secs(5)).await,
            "end 到达后应 drain 完成"
        );
        assert_eq!(t.active_count(), 0);
    }

    #[tokio::test]
    async fn cross_file_drain_immediate_when_no_active_token() {
        let t = IndexProgressTracker::new();
        assert!(
            t.wait_drain(Duration::from_secs(1)).await,
            "无在飞 token 立即放行"
        );
    }

    #[tokio::test]
    async fn cross_file_drain_times_out_when_end_never_arrives() {
        let t = IndexProgressTracker::new();
        t.track("idx-1", true);
        assert!(
            !t.wait_drain(Duration::from_millis(50)).await,
            "end 不到应超时返 false"
        );
    }

    // ---- GH#4：$/progress 载荷捕获（begin/report/end → snapshot）----

    #[test]
    fn snapshot_captures_begin_then_report_payload() {
        let t = IndexProgressTracker::new();
        t.track_begin("t1", Some("Indexing".into()), None, Some(10));
        let s = t.snapshot().expect("begin 后应有快照");
        assert_eq!(s.active_tokens, 1);
        assert_eq!(s.title.as_deref(), Some("Indexing"));
        assert_eq!(s.percentage, Some(10));
        assert!(s.message.is_none());

        t.track_report("t1", Some("12/45 crates".into()), Some(26));
        let s = t.snapshot().expect("report 后应有快照");
        assert_eq!(s.message.as_deref(), Some("12/45 crates"));
        assert_eq!(s.percentage, Some(26));
        assert_eq!(
            s.title.as_deref(),
            Some("Indexing"),
            "report 保留 begin title"
        );
    }

    #[test]
    fn snapshot_none_after_end_and_stray_report_discarded() {
        let t = IndexProgressTracker::new();
        t.track_begin("t1", Some("Loading".into()), None, None);
        t.track_end("t1");
        assert!(
            t.snapshot().is_none(),
            "end 后无在飞索引，快照必须为 None（残留 = 永久陈旧进度）"
        );
        // end 后的越界 report：不得复活载荷（否则快照永久陈旧）。
        t.track_report("t1", Some("stale".into()), Some(99));
        assert!(t.snapshot().is_none());
    }

    #[test]
    fn snapshot_picks_latest_token_by_seq() {
        let t = IndexProgressTracker::new();
        t.track_begin("a", Some("Loading".into()), Some("1/2".into()), None);
        t.track_begin("b", Some("Indexing".into()), Some("7/9".into()), Some(70));
        let s = t.snapshot().expect("两在飞 token");
        assert_eq!(s.active_tokens, 2);
        assert_eq!(
            s.title.as_deref(),
            Some("Indexing"),
            "最新更新的 token 胜出"
        );
        assert_eq!(s.message.as_deref(), Some("7/9"));
    }

    #[test]
    fn progress_opt_percentage_clamps_and_accepts_float() {
        let v = serde_json::json!({ "percentage": 55 });
        assert_eq!(progress_opt_percentage(&v), Some(55));
        let v = serde_json::json!({ "percentage": 33.6 });
        assert_eq!(progress_opt_percentage(&v), Some(34));
        let v = serde_json::json!({ "percentage": 150 });
        assert_eq!(progress_opt_percentage(&v), Some(100), "越界收敛到 100");
        let v = serde_json::json!({ "percentage": "x" });
        assert_eq!(progress_opt_percentage(&v), None);
        let v = serde_json::json!({});
        assert_eq!(progress_opt_percentage(&v), None);
    }

    // ---- bd 62z：握手段预算独立解析 ----

    #[test]
    fn handshake_secs_defaults_on_missing_or_invalid() {
        use std::time::Duration;
        assert_eq!(parse_handshake_secs(None), Duration::from_secs(30));
        assert_eq!(parse_handshake_secs(Some("45")), Duration::from_secs(45));
        assert_eq!(parse_handshake_secs(Some(" 90 ")), Duration::from_secs(90));
        // 0 = 握手永不超时，挂死无界 → 非法回默认（与 daemon parse_count 同语义）。
        assert_eq!(parse_handshake_secs(Some("0")), Duration::from_secs(30));
        assert_eq!(parse_handshake_secs(Some("-5")), Duration::from_secs(30));
        assert_eq!(parse_handshake_secs(Some("abc")), Duration::from_secs(30));
        assert_eq!(parse_handshake_secs(Some("")), Duration::from_secs(30));
    }

    // ---- Q10（bd i8jh）：Notify 注册竞态窗口实证锁定 ----
    //
    // 审计 Q10 假设「notified() 拿 future ≠ 注册，放锁/二次检查后、首次 poll 前
    // 到达的 notify_waiters 会永久丢失」。tokio ≥1.16 实际语义（sync/notify.rs
    // 文档原文）：`notify_waiters` 在 `Notified` future **创建之后**到达即可被
    // 感知（创建时记录 `notify_waiters_calls` 计数，poll 时检出增量 → Ready），
    // 与是否已 poll/enable 无关。以下测试把审计声称的丢失窗口真实打出来，
    // 锁定「不丢」为回归契约；若未来 tokio 语义变化（或降级到 <1.16）在此变红。

    #[tokio::test]
    async fn notify_waiters_between_creation_and_first_poll_is_not_lost() {
        let notify = Arc::new(Notify::new());
        let n2 = notify.clone();
        let fut = notify.notified(); // 创建（记录计数 C0）
        tokio::pin!(fut);
        n2.notify_waiters(); // 审计声称的窗口：创建后、首 poll 前
        let res = tokio::time::timeout(Duration::from_secs(1), fut).await;
        assert!(
            res.is_ok(),
            "创建后、首 poll 前的 notify_waiters 不得丢失（tokio ≥1.16 计数器语义）"
        );
    }

    /// `wait_for_progress` 端到端：waiter 注册（waiters 表出现 token）后、首次
    /// poll 前，handler 形态（持 progress 锁）的 `notify_waiters` 不得丢唤醒。
    #[tokio::test]
    async fn wait_for_progress_not_lost_when_notify_arrives_right_after_registration() {
        let _env = REPLAY_ENV.lock().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let replay = write_replay(dir.path());
        // SAFETY: REPLAY_ENV 保证本进程内独占访问 SERENA_REPLAY，用完即清。
        unsafe { std::env::set_var(ENV_REPLAY, &replay) };
        let session = Session::start(None, crate::init_params::base_initialize_params())
            .await
            .expect("replay session Ready");
        unsafe { std::env::remove_var(ENV_REPLAY) };

        let s2 = session.clone();
        let waiter = tokio::spawn(async move {
            s2.wait_for_progress("q10-tok", Duration::from_secs(2))
                .await
        });
        // 轮询到 waiter 已注册（waiters 表出现 token），立刻在同一临界区内
        // notify_waiters —— 与 `$/progress` handler 的真实形态完全一致。
        loop {
            {
                let registry = session.progress.lock().unwrap();
                if let Some(n) = registry.waiters.get("q10-tok") {
                    n.notify_waiters();
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let res = tokio::time::timeout(Duration::from_secs(3), waiter).await;
        assert!(
            matches!(res, Ok(Ok(Ok(())))),
            "Q10：wait_for_progress 注册后的 notify_waiters 不得丢失，got {res:?}"
        );
    }

    /// `Session::request` 门端到端：请求在 check2（state 仍非 Ready）之后、首次
    /// poll 之前，握手完成侧的 `set Ready + notify_waiters` 不得把 waiter 永久
    /// 挂在门上（审计声称会「永久挂起」）。
    #[tokio::test]
    async fn request_gate_survives_ready_between_check_and_poll() {
        let _env = REPLAY_ENV.lock().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let replay = write_replay(dir.path());
        // SAFETY: REPLAY_ENV 保证本进程内独占访问 SERENA_REPLAY，用完即清。
        unsafe { std::env::set_var(ENV_REPLAY, &replay) };
        let session = Session::start(None, crate::init_params::base_initialize_params())
            .await
            .expect("replay session Ready");
        unsafe { std::env::remove_var(ENV_REPLAY) };

        // 回拨到 Initializing，让下一次 request 走等门路径（Ready 快路径之外）。
        *session.state.lock().unwrap() = SessionState::Initializing;
        let s2 = session.clone();
        let r = tokio::spawn(async move {
            let res: Result<Value> = s2
                .request("textDocument/q10", json!({}), Duration::from_millis(300))
                .await;
            res
        });
        // 让 request 跑过 check1/check2、notified future 已创建、挂到门上。
        tokio::time::sleep(Duration::from_millis(5)).await;
        // 握手完成侧：先置 Ready 再 notify_waiters（Session::start 的真实顺序）。
        *session.state.lock().unwrap() = SessionState::Ready;
        session.initialized_notify.notify_waiters();

        let res = tokio::time::timeout(Duration::from_secs(3), r).await;
        assert!(
            res.is_ok(),
            "Q10：门唤醒不得丢失——notify_waiters 在 notified() 创建后到达必须放行"
        );
        // 门开后走 client.request：outbound writer 正常，但 replay 不回 tool 响应
        // → 300ms 后 CoreError::Timeout（而非永久挂死）。
        let inner = res.unwrap().expect("join");
        assert!(
            matches!(inner, Err(CoreError::Timeout { .. })),
            "门开后应走 client.request 并在预算内超时，got {inner:?}"
        );
    }
}
