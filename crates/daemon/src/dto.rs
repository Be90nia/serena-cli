//! Wire DTO（ARCHITECTURE §6.3 / PLAN Task 12）。
//!
//! 跨 daemon 传输格式：CLI → daemon → supervisor 工具语义。
//!
//! - 工具级失败走 HTTP 200 + `{ok:false}`，传输层错误才用 4xx/5xx（A5）。
//! - 12 个错误码对应 ToolError 各变体（见 `wire_error_from_tool_error`）。

use serde::{Deserialize, Serialize};

/// wire 协议版本（d3a）。12 错误码 + `{ok,data|error}` 契约 = v1。
/// bump 判据与字段级变更点见 ARCHITECTURE §6.3（wire v1 错误码表）与 docs/rpc-catalog.json
/// ——改字段/错误码前先读那两处，bump 后客户端按此字符串协商。
pub const WIRE_PROTOCOL_VERSION: &str = "1";

/// 编排兼容证据（d3a / orca review §2.1）：调用方环境自述，仅入重放日志。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatEvidence {
    /// 调用方运行环境（如 `windows-x86_64`）。
    pub env: String,
    pub protocol_version: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// 编排 envelope（d3a）：请求侧可选附加，响应结构不动。
/// 优先级：body envelope > `X-Invocation-Id` header > daemon 自动生成。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvocationEnvelope {
    pub invocation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_evidence: Option<CompatEvidence>,
}

/// `POST /tools/{name}` 请求体。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequest {
    pub project_root: String,
    /// 工具参数（serde_json::Value 让各工具自行解析）。
    pub args: serde_json::Value,
    /// 多语言项目用：覆盖文件扩展名探测（如 `--lang typescript`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// 编排 envelope（d3a）：老客户端不发 → None（向后兼容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<InvocationEnvelope>,
}

/// 响应包装：`{ok, data|error}` 或 `data`+`format`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResponse {
    Ok {
        ok: bool, // true
        data: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        /// 7rh：响应体 token 估算（序列化字节/4，无 tokenizer 依赖）。None =
        /// 不附字段（错误响应、/batch、SERENA_NO_TOKEN_ESTIMATE=1 时）。
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "~tokens")]
        approx_tokens: Option<u64>,
    },
    Err {
        ok: bool, // false
        error: WireError,
    },
}

/// 12 个错误码（ARCH §6.3 表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WireErrorCode {
    BadArgs,
    LsNotInstalled,
    LsSpawnFailed,
    LsNotReady,
    LsTerminated,
    LsTimeout,
    RpcError,
    WriteConflict,
    Internal,
    /// daemon 排空关停中（bd xvs7 A-3 / ADR-0008）：仅出现在 draining 503 body，
    /// 不产生于 ToolError 映射；CLI 客户端对 503+此码做 ≤5s 自愈重试（g0m）。
    DaemonDraining,
    /// 读-写断档（bd serena-rust-1282）：expected_version 与版本账本不符。不可
    /// 盲重试——必须先重读再重放写（hint）。exit 1（WRITE_CONFLICT 同桶）。
    StaleRead,
    /// 裸符号名写寻址命中多候选（GitHub Be90nia/serena-cli#1）：写被拒，绝不
    /// 静默取首个。wire 附结构化 `candidates` 清单 + hint（--line/--col 消歧
    /// 指引）；exit 2（BAD_ARGS usage 同桶——消歧后重放）。
    AmbiguousSymbol,
}

impl WireErrorCode {
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::LsSpawnFailed | Self::LsNotReady | Self::LsTerminated | Self::LsTimeout
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireError {
    pub code: WireErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ls: Option<String>,
    pub retryable: bool,
    /// 行动指引（bd serena-rust-i4j）：WRITE_CONFLICT 携带，告诉 agent 冲突不是
    /// 参数错、重读后重试即可。其余错误码 None（序列化时省略，向后兼容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// STALE_READ 结构化详情（bd serena-rust-1282）：一眼可执行的重放三要素。
    /// 其余错误码 None（省略，向后兼容——hint 同款 skip 语义）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_since: Option<String>,
    /// AMBIGUOUS_SYMBOL 结构化候选清单（GitHub Be90nia/serena-cli#1）：符号名/kind/
    /// 起止 1-based 行:列/容器链。其余错误码 None（省略，向后兼容——三要素同款）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<supervisor::SymbolCandidate>>,
    /// 机器可读判别原因（bd serena-rust-jjn4）：同码不同因的场景靠它分流
    /// （如 BAD_ARGS + `symbol_not_found` = 符号名不存在，非参数形状错）。
    /// 可选字段，缺失时消费方行为不变（既有三键语义一字不改）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 本次调用的 invocation_id（bd serena-rust-bhlb）：失败响应必带，让调用方
    /// 拿它去重试——复用同一 id 重试，账本 `invocations.jsonl` 的 `retry_count`
    /// 才会增长，重试风暴在遥测里可见。成功响应不带（可选字段，向后兼容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_id: Option<String>,
}

/// bd 7tk：`recent_errors` 环条目（daemon 侧最近 N 条工具级失败）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusRecentError {
    pub ts_ms: u64,
    pub tool: String,
    pub code: WireErrorCode,
}

/// bd b09i：加载中的 LS 结构化条目。sessions = 该 lang 的实例池键数
/// （(project_root, lang) 各占一键 = 一个 LS 进程；daemon 数据模型里 worker 与
/// session 同物，不再拆语义不明的第二个数字）。替代旧 `["rust x3"]` 字符串形态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoadedLs {
    pub lang: String,
    pub sessions: u32,
}

/// `GET /status` 响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub uptime_secs: u64,
    pub pid: u32,
    /// bd b09i：结构化形态（wire 替换评估结论：CLI/daemon 同仓同发——升级硬步骤
    /// 已含 stop-all——且 status 是观测面；旧字符串形态不兼容保留）。
    #[serde(default)]
    pub loaded_ls: Vec<LoadedLs>,
    pub draining: bool,
    /// 最近一次工具请求的 project_root（daemon 启动时不带 project，为 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project: Option<String>,
    /// bd 7tk 观测四字段（wire v1 追加式扩展）。旧 daemon 响应缺字段 → 客户端
    /// `#[serde(default)]` 兜底；新 daemon 多出的键对旧客户端无害（serde 忽略
    /// 未知字段）。空环省略键 = B0 hint 字段同款 skip 语义。
    /// 正在执行的工具请求数（drain 排空判据，负载信号）。
    #[serde(default)]
    pub in_flight: u64,
    /// daemon 生命周期内累计工具调用数（= invocations.jsonl 本代行数）。
    #[serde(default)]
    pub invocation_count: u64,
    /// 最近 N 条工具级失败（旧者先出；无失败时省略）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_errors: Vec<StatusRecentError>,
    /// 最近 N 个 invocation_id 前缀（多 agent 场景：不同编排方各有 id 命名空间；
    /// 无调用时省略）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_agents: Vec<String>,
    /// bd ulq：daemon 编译期版本（CARGO_PKG_VERSION）。客户端比对磁盘上新装
    /// CLI 版本即知 daemon 是否还在跑旧 binary（升级后 lazy-spawn 前提失效类
    /// 问题的自检锚）。旧 daemon 响应缺字段 → `#[serde(default)]` 兜底。
    #[serde(default)]
    pub daemon_version: String,
    /// bd ulq：daemon 进程自身 binary 路径（current_exe 解析失败省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    /// bd n0uh：semantic 层确认不可用的永久态（lang → reason；含 hover 域平台
    /// 限制与全域能力缺失；daemon 生命周期内）。空 map 省略（向后兼容）。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub semantic_unavailable: std::collections::BTreeMap<String, String>,
}

/// 把 supervisor 的 `ToolError` 翻译成 wire error。
///
/// ARCH §6.3 表的映射。CLI exit code 由 `wire_error_code_to_exit` 单独决定。
pub fn wire_error_from_tool_error(err: &supervisor::ToolError) -> WireError {
    use supervisor::ToolError;
    let (code, message) = match err {
        ToolError::BadArgs { detail } => (WireErrorCode::BadArgs, detail.clone()),
        // bd serena-rust-jjn4：同码 + 结构化判别原因（reason 走可选字段，禁塞进
        // message 字符串——消费方要机器可读分流「符号不存在」vs「参数形状错」）。
        ToolError::BadArgsWithReason { detail, .. } => (WireErrorCode::BadArgs, detail.clone()),
        // NotInstalled 走 Display 全文（含 hint + ls-use 注册指引，bd serena-rust-4ux）
        // ——手拼 `{language}: {hint}` 会绕过中央注入点，agent 消费的 wire 消息拿不到指引。
        ToolError::NotInstalled { .. } => (WireErrorCode::LsNotInstalled, err.to_string()),
        ToolError::Core(core) => match core {
            supervisor::CoreErrorWire::Rpc { code, message } => {
                (WireErrorCode::RpcError, format!("rpc {code}: {message}"))
            }
            // bd serena-rust-iyz：未就绪竞态（gate 开但握手未 settle）曾误走 Io
            // 兜底冒充 INTERNAL，LsNotReady 沦为死码。ARCH §5：Ready 是唯一
            // 服务态，其余状态按 §6.3 返回 LS_NOT_READY（retryable）。
            supervisor::CoreErrorWire::NotReady { cause } => {
                (WireErrorCode::LsNotReady, cause.clone())
            }
            supervisor::CoreErrorWire::Timeout { method, secs } => (
                WireErrorCode::LsTimeout,
                format!("{method} timed out after {secs}s"),
            ),
            supervisor::CoreErrorWire::Terminated { ls, cause } => {
                (
                    WireErrorCode::LsTerminated,
                    // blindtest v5 P2-D：零 hint → 加恢复指引（stop-all + retry；
                    // 懒 spawn 语义下次调用自动重拉）。
                    format!(
                        "{ls}: {cause}; the language server process exited — run \
                         `serena-cli stop-all` and retry (a fresh LS spawns lazily on the next call)"
                    ),
                )
            }
            supervisor::CoreErrorWire::ServerCancelled { method } => (
                WireErrorCode::RpcError,
                format!("server cancelled {method}"),
            ),
            // P2/ADR-0014（B6）：session 级 open filter 拒绝打开（svelte 主会话拒
            // ts/js）——参数语义层拒绝，非 LS 故障：wire 同 BAD_ARGS 桶（exit 2、
            // 非 retryable），文案含 path/reason 并指路 `--lang typescript` / 伴生
            // 会话；禁落 Core 兜底冒充 INTERNAL（不可操作）。
            supervisor::CoreErrorWire::OpenRejected { path, reason } => (
                WireErrorCode::BadArgs,
                format!(
                    "{}: {reason}; open TS/JS documents with `--lang typescript` \
                     or via the companion session",
                    path.display()
                ),
            ),
            // bd serena-rust-4kh：Io / Framing 曾与未知变体共用 `{:?}` debug 兜底，
            // 同码 INTERNAL 下「重读文件可解」(Io) 与「LS 流损坏须重启」(Framing)
            // 不可分辨（审计 F8 / sec-S5 共治）。wire v1 码集不变，只拆 message 臂。
            supervisor::CoreErrorWire::Io(e) => (WireErrorCode::Internal, format!("io error: {e}")),
            supervisor::CoreErrorWire::Framing { detail } => (
                WireErrorCode::Internal,
                format!("framing error: {detail}; the LS stream is corrupt, restart the daemon"),
            ),
        },
        // Δ 43ae021：从 Launch 兜底拆出 Serialize/Protocol —— 确定性失败（daemon 序列化
        // bug、LS 违反协议语义）不再伪装成 retryable 的 LS_SPAWN_FAILED 诱发无意义重试。
        ToolError::Serialize(re) => (WireErrorCode::Internal, format!("serialize failed: {re}")),
        ToolError::Protocol { tool, reason } => {
            (WireErrorCode::RpcError, format!("{tool}: {reason}"))
        }
        ToolError::Launch(re) => (WireErrorCode::LsSpawnFailed, format!("{re}")),
        ToolError::WriteConflict { path, reason } => {
            (WireErrorCode::WriteConflict, format!("{path}: {reason}"))
        }
        // bd serena-rust-1282：结构化重放三要素进专字段（expected/current/changed_since），
        // message 人读形态兜底。
        ToolError::StaleRead {
            path,
            expected,
            current,
            changed_since,
        } => (
            WireErrorCode::StaleRead,
            format!(
                "{path}: stale read — expected content_version {expected}, current {current} \
                 (changed since {changed_since})"
            ),
        ),
        // GitHub Be90nia/serena-cli#1：多候选拒写——detail 含候选摘要，结构化
        // 候选清单走 candidates 字段。
        ToolError::AmbiguousSymbol { detail, .. } => {
            (WireErrorCode::AmbiguousSymbol, detail.clone())
        }
    };
    let ls = match err {
        ToolError::Core(supervisor::CoreErrorWire::Terminated { ls, .. }) => Some(ls.clone()),
        ToolError::NotInstalled { language, .. } => Some(language.clone()),
        _ => None,
    };
    // bd serena-rust-i4j：写门/内容冲突统一带自检 hint —— agent 拿到的是
    // 「盘上内容与预期不符」而非参数错，指引重读重试，避免误诊为 BAD_ARGS。
    let mut hint = match err {
        ToolError::WriteConflict { .. } => Some(
            "another write may hold the gate or content has changed; re-read the file and retry"
                .to_string(),
        ),
        _ => None,
    };
    // bd serena-rust-1282：STALE_READ 重放三要素（一眼可执行：重读 → 按 current
    // 版本重放；盲重试必再拒，故不可 retryable）。
    let mut stale = (None, None, None);
    if let ToolError::StaleRead {
        expected,
        current,
        changed_since,
        ..
    } = err
    {
        hint = Some("re-read then re-apply".to_string());
        stale = (Some(*expected), Some(*current), Some(changed_since.clone()));
    }
    // GitHub Be90nia/serena-cli#1：AMBIGUOUS_SYMBOL 附结构化候选清单 + 消歧指引
    //（一眼可执行：候选里挑目标 → 按 1-based 坐标传 --line/--col 重放）。
    let mut candidates = None;
    if let ToolError::AmbiguousSymbol { candidates: c, .. } = err {
        hint = Some(
            "re-run with --line <L> --col <C> (1-based position inside the target symbol) to disambiguate"
                .to_string(),
        );
        candidates = Some(c.clone());
    }
    // bd serena-rust-jjn4 / omp-SOP #1：机器可读判别原因（可选字段）。映射权威 =
    // supervisor::ToolError::machine_reason——写类失败（WRITE_CONFLICT/STALE_READ/
    // AMBIGUOUS_SYMBOL）与既有 BadArgsWithReason 判别统一透出。
    let reason = err.machine_reason().map(str::to_string);
    // 符号不存在时的近名候选（复用 GH#1 的 SymbolCandidate 管道）——有候选时
    // 附一步可执行的消歧指引（挑候选里的名字重放）。
    if let ToolError::BadArgsWithReason {
        candidates: Some(c),
        ..
    } = err
    {
        candidates = Some(c.clone());
        hint = Some(
            "near-name candidates are listed in `candidates`; re-run with one of those exact names"
                .to_string(),
        );
    }
    WireError {
        code,
        message,
        ls,
        retryable: code.retryable(),
        hint,
        expected_version: stale.0,
        current_version: stale.1,
        changed_since: stale.2,
        candidates,
        reason,
        // bd serena-rust-bhlb：id 由 wire_error_with_invocation 补（此处无 id 上下文）。
        invocation_id: None,
    }
}

/// bd serena-rust-bhlb：失败响应附 invocation_id + retryable 重试指引。
///
/// 调用方拿 `invocation_id` 去重试时**复用同一 id**，daemon 账本
/// `invocations.jsonl` 的 `retry_count` 才会增长——重试风暴（同一逻辑操作被
/// 连打）从「N 条互不相干的独立 invocation」变成「一条 id 的多次尝试」。
///
/// 既有三键（code/message/retryable）语义一字不改；`invocation_id` 为新增
/// 可选字段（缺失时消费方行为不变）。
pub fn wire_error_with_invocation(err: &supervisor::ToolError, invocation_id: &str) -> WireError {
    let mut wire = wire_error_from_tool_error(err);
    wire.invocation_id = Some(invocation_id.to_owned());
    if wire.retryable {
        // 指引与既有 hint 风格一致（动作 + 怎么做）：复用同一 id 重试。
        let guidance = format!(
            "retry with the same --invocation-id {invocation_id} so repeated attempts \
             stay linked to one operation"
        );
        wire.hint = Some(match wire.hint.take() {
            Some(existing) => format!("{existing}; {guidance}"),
            None => guidance,
        });
    }
    wire
}

/// ARCH §6.3 表的 CLI exit code 列。
///
/// bd 719：retryable 工具错（LS_TIMEOUT/LS_TERMINATED/LS_SPAWN_FAILED/LS_NOT_READY
/// 瞬态）单独成桶 exit 5 —— 全折叠为 1 时 agent 必须读 body 才知道可重试；
/// 非 retryable 维持既有契约（BadArgs=2 / WriteConflict=1 / Internal=3）不变。
pub fn wire_error_code_to_exit(code: WireErrorCode) -> u8 {
    match code {
        WireErrorCode::BadArgs => 2,
        // GitHub Be90nia/serena-cli#1：多候选拒写 = 用法级错（消歧后重放），usage 桶。
        WireErrorCode::AmbiguousSymbol => 2,
        WireErrorCode::WriteConflict => 1,
        // bd serena-rust-1282：写被拒（需重读重放），WRITE_CONFLICT 同桶；
        // retryable 桶(5)不适用——re-read 前重试必再拒。
        WireErrorCode::StaleRead => 1,
        WireErrorCode::Internal => 3,
        WireErrorCode::DaemonDraining => 3,
        other if other.retryable() => 5,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// bd 719：retryable → 5（瞬态可重试桶）；非 retryable 既有契约不变。
    #[test]
    fn wire_error_code_to_exit_buckets_retryable() {
        assert_eq!(wire_error_code_to_exit(WireErrorCode::BadArgs), 2);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::WriteConflict), 1);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::Internal), 3);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::LsNotInstalled), 1);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::RpcError), 1);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::LsTimeout), 5);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::LsTerminated), 5);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::LsSpawnFailed), 5);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::LsNotReady), 5);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::DaemonDraining), 3);
    }

    /// P2/ADR-0014（B6）：OpenRejected → BAD_ARGS 形态锁定（非 retryable、exit 2、
    /// message 含 path 与指路文案）。
    #[test]
    fn open_rejected_maps_to_bad_args_with_guidance() {
        let err = supervisor::ToolError::Core(supervisor::CoreErrorWire::OpenRejected {
            path: "src/lib.ts".into(),
            reason: "svelte main session rejects ts/js documents".into(),
        });
        let w = wire_error_from_tool_error(&err);
        assert_eq!(w.code, WireErrorCode::BadArgs);
        assert!(!w.retryable);
        assert_eq!(wire_error_code_to_exit(w.code), 2);
        assert!(w.message.contains("src/lib.ts"), "got: {}", w.message);
        assert!(
            w.message.contains("--lang typescript"),
            "got: {}",
            w.message
        );
    }

    /// bd xvs7 A-3：第 10 wire 码 wire 形态锁定（序列化串与既有线上字节一致 +
    /// roundtrip + retryable=false）。
    #[test]
    fn daemon_draining_wire_code_contract() {
        assert_eq!(
            serde_json::to_string(&WireErrorCode::DaemonDraining).unwrap(),
            "\"DAEMON_DRAINING\""
        );
        let back: WireErrorCode = serde_json::from_str("\"DAEMON_DRAINING\"").unwrap();
        assert_eq!(back, WireErrorCode::DaemonDraining);
        assert!(!WireErrorCode::DaemonDraining.retryable());
    }

    /// bd serena-rust-1282：第 11 wire 码 STALE_READ 形态锁定——序列化串 +
    /// ToolError 映射（结构化三要素 + hint + 不可 retryable）+ exit 1。
    #[test]
    fn stale_read_wire_contract() {
        assert_eq!(
            serde_json::to_string(&WireErrorCode::StaleRead).unwrap(),
            "\"STALE_READ\""
        );
        assert!(!WireErrorCode::StaleRead.retryable());
        assert_eq!(wire_error_code_to_exit(WireErrorCode::StaleRead), 1);
        let err = supervisor::ToolError::StaleRead {
            path: "src/a.rs".into(),
            expected: 3,
            current: 5,
            changed_since: "replace-body by tx-12, 40s ago".into(),
        };
        let w = wire_error_from_tool_error(&err);
        assert_eq!(w.code, WireErrorCode::StaleRead);
        assert!(!w.retryable);
        assert_eq!(w.hint.as_deref(), Some("re-read then re-apply"));
        assert_eq!(w.expected_version, Some(3));
        assert_eq!(w.current_version, Some(5));
        assert_eq!(
            w.changed_since.as_deref(),
            Some("replace-body by tx-12, 40s ago")
        );
        // 三要素专字段序列化在 wire 面（非 message 内嵌）——AI 按字段消费。
        let j = serde_json::to_value(&w).unwrap();
        assert_eq!(j["expected_version"], serde_json::json!(3));
        assert_eq!(j["current_version"], serde_json::json!(5));
    }

    /// bd serena-rust-1282：非 STALE_READ 错误的三要素专字段必须省略
    /// （skip_serializing_if，向后兼容）。
    #[test]
    fn stale_fields_omitted_on_other_errors() {
        let err = supervisor::ToolError::BadArgs {
            detail: "nope".into(),
        };
        let j = serde_json::to_value(wire_error_from_tool_error(&err)).unwrap();
        assert!(j.get("expected_version").is_none(), "{j}");
        assert!(j.get("current_version").is_none(), "{j}");
        assert!(j.get("changed_since").is_none(), "{j}");
    }

    #[test]
    fn tool_request_roundtrip() {
        let req = ToolRequest {
            project_root: "D:/proj".into(),
            args: serde_json::json!({"pattern": "Foo"}),
            lang: Some("rust".into()),
            envelope: None,
        };
        let j = serde_json::to_string(&req).unwrap();
        let back: ToolRequest = serde_json::from_str(&j).unwrap();
        assert_eq!(back.project_root, "D:/proj");
    }

    /// d3a：老客户端 body 无 envelope 字段 → 反序列化为 None（wire 向后兼容）。
    #[test]
    fn legacy_request_without_envelope_deserializes() {
        let req: ToolRequest =
            serde_json::from_str(r#"{"project_root":"D:/proj","args":{}}"#).unwrap();
        assert!(req.envelope.is_none());
    }

    /// d3a：envelope 三键 + 可选 compat_evidence roundtrip。
    #[test]
    fn envelope_roundtrip_with_compat_evidence() {
        let j = serde_json::json!({
            "project_root": "D:/proj",
            "args": {},
            "envelope": {
                "invocation_id": "0f0e1d2c-3b4a-5968-7788-99aabbccddee",
                "server_version": "0.1.0",
                "protocol_version": WIRE_PROTOCOL_VERSION,
                "compat_evidence": {
                    "env": "windows-x86_64",
                    "protocol_version": WIRE_PROTOCOL_VERSION,
                    "capabilities": []
                }
            }
        });
        let req: ToolRequest = serde_json::from_value(j).unwrap();
        let env = req.envelope.expect("envelope present");
        assert_eq!(env.invocation_id, "0f0e1d2c-3b4a-5968-7788-99aabbccddee");
        assert_eq!(env.server_version.as_deref(), Some("0.1.0"));
        let ev = env.compat_evidence.expect("evidence present");
        assert_eq!(ev.env, "windows-x86_64");
        assert!(ev.capabilities.is_empty());
    }

    #[test]
    fn wire_error_serializes_screaming() {
        let e = WireError {
            code: WireErrorCode::WriteConflict,
            message: "x".into(),
            ls: None,
            retryable: false,
            hint: None,
            expected_version: None,
            current_version: None,
            changed_since: None,
            candidates: None,
            reason: None,
            invocation_id: None,
        };
        let j = serde_json::to_string(&e).unwrap();
        assert!(j.contains("\"code\":\"WRITE_CONFLICT\""), "got: {j}");
    }

    #[test]
    fn response_ok_with_data() {
        let resp = ToolResponse::Ok {
            ok: true,
            data: serde_json::json!([1, 2, 3]),
            format: None,
            approx_tokens: None,
        };
        let j = serde_json::to_string(&resp).unwrap();
        assert!(j.contains("\"ok\":true"));
        assert!(j.contains("\"data\":[1,2,3]"));
    }

    /// 7rh：approx_tokens wire 键名 `~tokens`；None 时字段缺席（向后兼容）；
    /// 旧 daemon 响应（无该字段）反序列化 → None。
    #[test]
    fn approx_tokens_wire_shape() {
        let with = ToolResponse::Ok {
            ok: true,
            data: serde_json::json!({"n": 1}),
            format: None,
            approx_tokens: Some(7),
        };
        let v = serde_json::to_value(&with).unwrap();
        assert_eq!(v["~tokens"], 7);

        let without = ToolResponse::Ok {
            ok: true,
            data: serde_json::json!({"n": 1}),
            format: None,
            approx_tokens: None,
        };
        let v = serde_json::to_value(&without).unwrap();
        assert!(v.get("~tokens").is_none(), "None 时字段不得上 wire");

        let legacy: ToolResponse =
            serde_json::from_value(serde_json::json!({"ok": true, "data": {}})).unwrap();
        match legacy {
            ToolResponse::Ok { approx_tokens, .. } => assert_eq!(approx_tokens, None),
            ToolResponse::Err { .. } => panic!("应匹配 Ok 变体"),
        }
    }

    #[test]
    fn response_err_with_error() {
        let resp = ToolResponse::Err {
            ok: false,
            error: WireError {
                code: WireErrorCode::BadArgs,
                message: "x".into(),
                ls: None,
                retryable: false,
                hint: None,
                expected_version: None,
                current_version: None,
                changed_since: None,
                candidates: None,
                reason: None,
                invocation_id: None,
            },
        };
        let j = serde_json::to_string(&resp).unwrap();
        assert!(j.contains("\"ok\":false"));
        assert!(j.contains("\"code\":\"BAD_ARGS\""));
    }

    #[test]
    fn wire_error_from_bad_args() {
        let e = supervisor::ToolError::BadArgs {
            detail: "missing pattern".into(),
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::BadArgs);
        assert!(!w.retryable);
        assert_eq!(wire_error_code_to_exit(WireErrorCode::BadArgs), 2);
    }

    /// GitHub Be90nia/serena-cli#1：AMBIGUOUS_SYMBOL wire 形态——code 序列化 +
    /// exit 2（usage 桶）+ hint 消歧指引 + 结构化 candidates；非该码 candidates
    /// 缺席（向后兼容，STALE_READ 三要素同款 skip 语义）。
    #[test]
    fn wire_error_from_ambiguous_symbol() {
        assert_eq!(
            serde_json::to_string(&WireErrorCode::AmbiguousSymbol).unwrap(),
            "\"AMBIGUOUS_SYMBOL\""
        );
        assert!(!WireErrorCode::AmbiguousSymbol.retryable());
        assert_eq!(wire_error_code_to_exit(WireErrorCode::AmbiguousSymbol), 2);
        let e = supervisor::ToolError::AmbiguousSymbol {
            candidates: vec![supervisor::SymbolCandidate {
                name: "new".into(),
                kind: "Method".into(),
                start_line: 5,
                start_col: 15,
                end_line: 7,
                end_col: 10,
                container: vec!["impl PoolBase".into()],
            }],
            detail: "symbol `new` matches 2 candidates; pass --line/--col".into(),
        };
        let j = serde_json::to_value(wire_error_from_tool_error(&e)).unwrap();
        assert_eq!(j["code"], "AMBIGUOUS_SYMBOL", "{j}");
        assert_eq!(j["retryable"], false);
        assert_eq!(j["candidates"][0]["name"], "new");
        assert_eq!(j["candidates"][0]["container"][0], "impl PoolBase");
        assert_eq!(j["candidates"][0]["start_line"], 5);
        assert!(j["hint"].as_str().unwrap().contains("--line <L> --col <C>"));
        // 其余错误码 candidates 缺席。
        let other = supervisor::ToolError::BadArgs { detail: "x".into() };
        let j2 = serde_json::to_value(wire_error_from_tool_error(&other)).unwrap();
        assert!(j2.get("candidates").is_none(), "{j2}");
    }

    #[test]
    fn wire_error_from_not_installed() {
        let e = supervisor::ToolError::NotInstalled {
            language: "cpp".into(),
            hint: "install LLVM clangd".into(),
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::LsNotInstalled);
        assert_eq!(w.ls.as_deref(), Some("cpp"));
        assert!(!w.retryable);
        // wire message 必须带 ls-use 中央指引（bd serena-rust-4ux）——agent 消费面。
        assert!(
            w.message.contains("serena-cli ls-use"),
            "wire message 缺 ls-use 指引: {}",
            w.message
        );
    }

    #[test]
    fn wire_error_from_write_conflict() {
        let e = supervisor::ToolError::WriteConflict {
            path: "src/x.rs".into(),
            reason: "hash mismatch".into(),
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::WriteConflict);
        assert!(!w.retryable);
    }

    /// bd serena-rust-i4j：WRITE_CONFLICT 必须携带自检 hint（重读重试指引），
    /// 其余错误码 hint 为 None（序列化省略）—— agent 靠它区分「并发冲突」
    /// 与「参数错」，不再把 needle 失配误诊为 BAD_ARGS。
    #[test]
    fn wire_error_from_write_conflict_carries_reread_hint() {
        let e = supervisor::ToolError::WriteConflict {
            path: "src/x.rs".into(),
            reason: "needle not found in symbol body".into(),
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::WriteConflict);
        let hint = w.hint.expect("WRITE_CONFLICT must carry hint");
        assert!(hint.contains("re-read"), "got: {hint}");
        assert!(hint.contains("retry"), "got: {hint}");

        let bad = wire_error_from_tool_error(&supervisor::ToolError::BadArgs {
            detail: "missing pattern".into(),
        });
        assert!(bad.hint.is_none(), "BAD_ARGS must not carry hint");
    }

    #[test]
    fn wire_error_from_core_timeout() {
        let e = supervisor::ToolError::Core(supervisor::CoreErrorWire::Timeout {
            method: "textDocument/definition".into(),
            secs: 30,
        });
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::LsTimeout);
        assert!(w.retryable);
    }

    /// bd serena-rust-iyz：未就绪竞态（Initializing 窗口）→ LS_NOT_READY +
    /// retryable，不再错层 INTERNAL（LsNotReady 死码回归）。
    #[test]
    fn wire_error_from_core_not_ready_maps_ls_not_ready() {
        let e = supervisor::ToolError::Core(supervisor::CoreErrorWire::NotReady {
            cause: "session not ready after gate open".into(),
        });
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::LsNotReady);
        assert!(w.retryable);
        assert!(
            w.message.contains("not ready"),
            "AI 判读关键词: {}",
            w.message
        );
    }

    /// bd serena-rust-iyz：Failed 态到来的请求走 LS_TERMINATED（现有码表内
    /// 合理映射：supervisor 懒重启，重试即触发）——锁语义防回归。
    #[test]
    fn wire_error_from_failed_session_maps_ls_terminated() {
        let e = supervisor::ToolError::Core(supervisor::CoreErrorWire::Terminated {
            ls: "ls".into(),
            cause: "session failed before request".into(),
        });
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::LsTerminated);
        assert!(w.retryable);
    }

    #[test]
    fn wire_error_from_serialize_is_internal() {
        let e = supervisor::ToolError::Serialize(anyhow::anyhow!("map key is not a string"));
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::Internal);
        assert!(!w.retryable);
        assert_eq!(wire_error_code_to_exit(w.code), 3);
    }

    #[test]
    fn wire_error_from_protocol_is_rpc_error() {
        let e = supervisor::ToolError::Protocol {
            tool: "rename_symbol".into(),
            reason: "rename returned null".into(),
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::RpcError);
        assert!(!w.retryable);
        assert_eq!(wire_error_code_to_exit(w.code), 1);
        assert!(
            w.message.contains("rename returned null"),
            "got: {}",
            w.message
        );
    }

    #[test]
    fn wire_error_from_launch_is_retryable_spawn_failed() {
        let e = supervisor::ToolError::Launch(anyhow::anyhow!("runtime spawn error: boom"));
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::LsSpawnFailed);
        assert!(w.retryable);
    }

    /// bd serena-rust-4kh：Io / Framing 不再走 `{:?}` debug 兜底——码集不变
    /// （INTERNAL），但 message 人类可读且两条处置路径（重读 vs 重启）可分辨。
    #[test]
    fn io_and_framing_core_errors_get_distinct_readable_messages() {
        let io = supervisor::ToolError::Core(supervisor::CoreErrorWire::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "gone",
        )));
        let w = wire_error_from_tool_error(&io);
        assert_eq!(w.code, WireErrorCode::Internal);
        assert!(!w.retryable);
        assert!(w.message.starts_with("io error: "), "got: {}", w.message);
        assert!(
            w.message.contains("gone"),
            "cause must survive: {}",
            w.message
        );

        let fr = supervisor::ToolError::Core(supervisor::CoreErrorWire::Framing {
            detail: "missing CONTENT_LENGTH".into(),
        });
        let w = wire_error_from_tool_error(&fr);
        assert_eq!(w.code, WireErrorCode::Internal);
        assert!(
            w.message.starts_with("framing error: ") && w.message.contains("restart"),
            "got: {}",
            w.message
        );
    }

    /// bd 7tk：空环省略键（hint 字段同款 skip 语义）；计数键恒在。
    #[test]
    fn status_obs_fields_skip_when_rings_empty() {
        let resp = StatusResponse {
            uptime_secs: 1,
            pid: 2,
            loaded_ls: vec![],
            draining: false,
            active_project: None,
            in_flight: 0,
            invocation_count: 0,
            recent_errors: vec![],
            recent_agents: vec![],
            daemon_version: "0.2.0".into(),
            binary_path: None,
            semantic_unavailable: Default::default(),
        };
        let j = serde_json::to_value(&resp).unwrap();
        assert!(j.get("recent_errors").is_none(), "empty ring must omit key");
        assert!(j.get("recent_agents").is_none(), "empty ring must omit key");
        assert_eq!(j["in_flight"], 0);
        assert_eq!(j["invocation_count"], 0);
        assert!(j.get("binary_path").is_none(), "None 路径省略键");
        assert!(j.get("semantic_unavailable").is_none(), "空永久态省略键");
        assert_eq!(j["daemon_version"], "0.2.0");
    }
    /// bd 7tk：旧 daemon 响应（只有 5 个旧字段）→ 新客户端 default 兜底反序列化。
    #[test]
    fn status_legacy_response_without_obs_fields_deserializes() {
        let resp: StatusResponse =
            serde_json::from_str(r#"{"uptime_secs":9,"pid":42,"loaded_ls":[],"draining":false}"#)
                .unwrap();
        assert_eq!(resp.in_flight, 0);
        assert_eq!(resp.invocation_count, 0);
        assert!(resp.recent_errors.is_empty());
        assert!(resp.recent_agents.is_empty());
    }

    /// bd 7tk：带值时四字段全量序列化 + roundtrip（错误码走 SCREAMING 形态）。
    #[test]
    fn status_obs_fields_roundtrip() {
        let resp = StatusResponse {
            uptime_secs: 3,
            pid: 4,
            loaded_ls: vec![crate::dto::LoadedLs {
                lang: "rust".into(),
                sessions: 3,
            }],
            draining: false,
            active_project: Some("D:/proj".into()),
            in_flight: 2,
            invocation_count: 7,
            recent_errors: vec![StatusRecentError {
                ts_ms: 123,
                tool: "hover".into(),
                code: WireErrorCode::LsTimeout,
            }],
            recent_agents: vec!["orca-ab12".into()],
            daemon_version: "0.2.0".into(),
            binary_path: Some("D:/bin/serena-cli.exe".into()),
            semantic_unavailable: std::collections::BTreeMap::from([(
                "bash".to_string(),
                "hover: bash-language-server hover output depends on Unix man pages, empty on Windows".to_string(),
            )]),
        };
        let j = serde_json::to_string(&resp).unwrap();
        assert!(j.contains("\"code\":\"LS_TIMEOUT\""), "got: {j}");
        assert!(j.contains("\"semantic_unavailable\""), "got: {j}");
        let back: StatusResponse = serde_json::from_str(&j).unwrap();
        assert_eq!(back.in_flight, 2);
        assert_eq!(back.invocation_count, 7);
        assert_eq!(back.recent_errors.len(), 1);
        assert_eq!(back.recent_errors[0].code, WireErrorCode::LsTimeout);
        assert_eq!(
            back.semantic_unavailable.get("bash").map(String::as_str),
            Some(
                "hover: bash-language-server hover output depends on Unix man pages, empty on Windows"
            )
        );
        assert_eq!(back.recent_agents, vec!["orca-ab12".to_string()]);
    }

    /// bd serena-rust-jjn4：BAD_ARGS 载荷新增可选判别字段 `reason`——同码不同因
    /// 的场景（符号不存在 vs 参数形状错）由消费方按 reason 机器可读分流。
    /// 码与 exit 桶不变（BAD_ARGS / 2）；reason 键序列化出键；既有三键
    /// code/message/retryable 语义不变；无 reason 的既有错误不序列化该键
    /// （skip_serializing_if，向后兼容）。
    #[test]
    fn bad_args_with_reason_wire_contract() {
        let e = supervisor::ToolError::BadArgsWithReason {
            detail: "symbol `NoSuchSymbolXyz` not found".into(),
            reason: "symbol_not_found",
            candidates: None,
        };
        let w = wire_error_from_tool_error(&e);
        assert_eq!(w.code, WireErrorCode::BadArgs, "码不变，仍 BAD_ARGS");
        assert!(!w.retryable);
        assert_eq!(wire_error_code_to_exit(w.code), 2, "exit 桶不变");
        assert_eq!(w.message, "symbol `NoSuchSymbolXyz` not found");
        let j = serde_json::to_value(&w).unwrap();
        assert_eq!(j["reason"], "symbol_not_found", "reason 机器可读分流键");
        assert_eq!(j["code"], "BAD_ARGS");
        assert_eq!(j["retryable"], false);

        // 无 reason 的既有错误：reason 键不上 wire。
        let plain = supervisor::ToolError::BadArgs {
            detail: "missing pattern".into(),
        };
        let j2 = serde_json::to_value(wire_error_from_tool_error(&plain)).unwrap();
        assert!(j2.get("reason").is_none(), "{j2}");

        // 附近名候选（S2）：candidates 结构化透出 + hint 给一步可执行指引。
        let near = supervisor::ToolError::BadArgsWithReason {
            detail: "symbol `NoSuchSymbolXyz` not found".into(),
            reason: "symbol_not_found",
            candidates: Some(vec![supervisor::SymbolCandidate {
                name: "NoSuchSymbolXyz2".into(),
                kind: "Method".into(),
                start_line: 5,
                start_col: 8,
                end_line: 7,
                end_col: 2,
                container: vec!["impl Foo".into()],
            }]),
        };
        let j3 = serde_json::to_value(wire_error_from_tool_error(&near)).unwrap();
        assert_eq!(j3["candidates"][0]["name"], "NoSuchSymbolXyz2", "{j3}");
        assert!(
            j3["hint"].as_str().unwrap().contains("candidates"),
            "hint 指引从 candidates 挑名重放: {j3}"
        );
    }

    /// omp-SOP #1：写类失败补机器可读判别原因（映射权威 supervisor::machine_reason）。
    /// wire 码 / exit 桶 / retryable / hint / 结构化字段全不变，仅 reason 键新增。
    #[test]
    fn write_failures_carry_machine_reason() {
        let conflict = supervisor::ToolError::WriteConflict {
            path: "a.rs".into(),
            reason: "hash mismatch".into(),
        };
        let w = wire_error_from_tool_error(&conflict);
        assert_eq!(w.code, WireErrorCode::WriteConflict);
        assert_eq!(wire_error_code_to_exit(w.code), 1, "exit 桶不变");
        let j = serde_json::to_value(&w).unwrap();
        assert_eq!(j["reason"], "write_conflict");

        let stale = supervisor::ToolError::StaleRead {
            path: "a.rs".into(),
            expected: 1,
            current: 2,
            changed_since: "undo".into(),
        };
        let j = serde_json::to_value(wire_error_from_tool_error(&stale)).unwrap();
        assert_eq!(j["reason"], "write_conflict");
        // 精细归因三要素不受影响。
        assert_eq!(j["expected_version"], serde_json::json!(1));
        assert_eq!(j["current_version"], serde_json::json!(2));

        let amb = supervisor::ToolError::AmbiguousSymbol {
            candidates: vec![],
            detail: "2 candidates".into(),
        };
        let j = serde_json::to_value(wire_error_from_tool_error(&amb)).unwrap();
        assert_eq!(j["reason"], "ambiguous");
        assert_eq!(j["code"], "AMBIGUOUS_SYMBOL");
    }
}
