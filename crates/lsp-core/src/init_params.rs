//! LSP `InitializeParams` 构造器（PLAN Task 6 / ARCHITECTURE §4.1）。
//!
//! ↖ mirror: initialize_params.py@43ae021 `InitializeParamsBuilder` 的最小可用子集。
//!
//! lsp-core 这一层不依赖任何具体服务器 —— `language_server_adapter::initialize_patches`
//! 在 M3 落地时拿这个 builder 调 `apply_patches`；现在 Task 6 只造 base。
//!
//! 关键能力声明（ARCHITECTURE §3.2 注：与 client.rs 的 ContentModified 重试机制一致）：
//! - `text_document.document_symbol.hierarchical_document_symbol_support = true`
//! - `text_document.publish_diagnostics`（bd v5 P2-G：TLS 以此为诊断引擎总闸，缺声明
//!   = LS 侧诊断整体关闭；机制存在≠接线第四例——缺声明点）
//! - `general.stale_request_support = { cancel: true, retry_on_content_modified: [...] }`
//! - `general.position_encodings = [utf-16, utf-8]`（clangd 默认 utf-16；mock_ls capabilities 同）
//! - `window.work_done_progress = true`（$/progress 上报门，bd 0vj1：不声明则 RA 全量静默）
//! - `text_document.type_hierarchy.dynamic_registration = true`（wave4-A1 / bd 9uji，
//!   上游 4484201f：支持 typeHierarchy 的 LS 以此为能力门）
//!
//! workspace 能力保持最小集（仅声明 workspaceFolders=true），避免过度声明误导服务器。

use lsp_types::{
    ClientCapabilities, DocumentSymbolClientCapabilities, GeneralClientCapabilities,
    InitializeParams, PositionEncodingKind, PublishDiagnosticsClientCapabilities,
    StaleRequestSupportClientCapabilities, TextDocumentClientCapabilities,
    TypeHierarchyClientCapabilities, WindowClientCapabilities, WorkspaceClientCapabilities,
};

/// 默认客户端信息。CLI 在 supervisor 层组装时（Task 10）可改 name/version；本模块只给个稳定默认。
const CLIENT_NAME: &str = "serena-rust";
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 位置类方法的 ContentModified(-32801) 内部重试白名单 —— 两处共用的事实源：
/// - `Session::start` 注册到 `Client::set_content_modified_retry`（client 层自动重试），
/// - `base_initialize_params` 的 `stale_request_support.retry_on_content_modified` 声明
///   （告知 LS 这些方法可放心回 -32801）。
///
/// `workspace/symbol` 只进声明、不进 client 重试白名单（workspace 级方法，结果过期
/// 语义由调用方决定，不在位置类工具的热路径上）。
pub const RETRY_ON_CONTENT_MODIFIED: [&str; 7] = [
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/references",
    "textDocument/documentSymbol",
    "textDocument/completion",
    "textDocument/implementation",
    "textDocument/typeDefinition",
];

/// `window.workDoneProgress` 声明值（$/progress 上报门）—— 同源常量模式（对齐
/// `RETRY_ON_CONTENT_MODIFIED`）。LSP spec：进度只在客户端声明后才上报；RA 侧
/// `report_progress` 首行检查该声明，缺失 → `$/progress` 全量静默（bd 0vj1：
/// Indexing end 真就绪判据的直接前置）。
pub const WORK_DONE_PROGRESS: bool = true;

/// 构造 base `InitializeParams`：填写 processId、capabilities、client_info，
/// rootUri/rootPath/workspaceFolders 由调用方（supervisor）按项目补齐。
///
/// ↖ mirror: ls.py@43ae021 `_create_base_initialize_params` + initialize_params.py builder。
pub fn base_initialize_params() -> InitializeParams {
    let caps = ClientCapabilities {
        workspace: Some(WorkspaceClientCapabilities {
            workspace_folders: Some(true),
            ..Default::default()
        }),
        text_document: Some(TextDocumentClientCapabilities {
            document_symbol: Some(DocumentSymbolClientCapabilities {
                hierarchical_document_symbol_support: Some(true),
                ..Default::default()
            }),
            // blindtest v5 P2-G 帧实锚（TS 5.1.3 cli.mjs）：TLS 的诊断引擎以客户端
            // 声明的 `textDocument.publishDiagnostics` 能力为总闸
            // （`features.diagnosticsSupport = Boolean(publishDiagnostics)`）——
            // 未声明 → TLS 全程零 publishDiagnostics（tsserver 侧诊断回调不挂），
            // 注入错误全漏报且与 languageId 无关。「机制存在≠接线生效」第四例
            // （缺声明点）。最小声明：不虚报 tag/relatedInformation 特性位。
            publish_diagnostics: Some(PublishDiagnosticsClientCapabilities::default()),
            // ↖ mirror: ls.py@4484201f —— 客户端不声明 typeHierarchy，支持该能力的 LS 整条静默
            // （0vj1「机制存在≠接线生效」第三例：注册点/消费点齐、声明点缺）。
            type_hierarchy: Some(TypeHierarchyClientCapabilities {
                dynamic_registration: Some(true),
            }),
            ..Default::default()
        }),
        general: Some(GeneralClientCapabilities {
            stale_request_support: Some(StaleRequestSupportClientCapabilities {
                cancel: true,
                // ARCHITECTURE §3.2：与 client.rs 的 ContentModified 重试白名单对齐
                //（同源 RETRY_ON_CONTENT_MODIFIED + workspace/symbol）。
                retry_on_content_modified: RETRY_ON_CONTENT_MODIFIED
                    .into_iter()
                    .chain(["workspace/symbol"])
                    .map(Into::into)
                    .collect(),
            }),
            // 优先 utf-16（clangd 默认协商值；mock_ls capabilities 写死 utf-16，对齐便于测试）。
            position_encodings: Some(vec![
                PositionEncodingKind::UTF16,
                PositionEncodingKind::UTF8,
            ]),
            ..Default::default()
        }),
        window: Some(WindowClientCapabilities {
            work_done_progress: Some(WORK_DONE_PROGRESS),
            ..Default::default()
        }),
        ..Default::default()
    };

    InitializeParams {
        process_id: Some(std::process::id()),
        capabilities: caps,
        client_info: Some(lsp_types::ClientInfo {
            name: CLIENT_NAME.into(),
            version: Some(CLIENT_VERSION.into()),
        }),
        ..Default::default()
    }
}

/// 让调用方把传入的 `InitializeParams` 强制套上 base 能力（除非调用方已声明更强版本）。
///
/// ↖ mirror: initialize_params.py@43ae021 `InitializeParamsBuilder` 的 `build()` 合并策略：
/// 调用方填的字段优先；未填的字段（capabilities 整体）由 base 兜底。
///
/// 注意：`capabilities` 是必填非 Option，base 必须保证总有一个有效的 ClientCapabilities。
/// 调用方填了非默认 caps 时，base 完全沿用调用方版本（避免重置）。
pub fn with_base(mut user: InitializeParams) -> InitializeParams {
    // base 仅在调用方 capabilities 仍为默认空对象时套用。`Default` 即所有字段 None，
    // 已被声明成 Some 的 caps 视为调用方已经自管理。
    let is_default_caps = user.capabilities.workspace.is_none()
        && user.capabilities.text_document.is_none()
        && user.capabilities.general.is_none();

    if is_default_caps {
        user.capabilities = base_initialize_params().capabilities;
    }

    if user.process_id.is_none() {
        user.process_id = Some(std::process::id());
    }
    if user.client_info.is_none() {
        user.client_info = Some(lsp_types::ClientInfo {
            name: CLIENT_NAME.into(),
            version: Some(CLIENT_VERSION.into()),
        });
    }
    user
}

/// LSP 3.17 `ServerCapabilities.diagnosticProvider` 探测（PLAN Phase 2.5 / upstream
/// ls.py@43ae021 `_supports_pull_diagnostics`）。
///
/// 判定规则（与上游一致 — 不解析 `DiagnosticOptions` 子字段）：
/// - 字段缺失 → `false`（不声明 pull 能力）。
/// - 字段为 `null` → `false`。
/// - 字段为 `true` / `DiagnosticOptions` 对象 / `DiagnosticRegistrationOptions` 对象 →
///   `true`（一律走 textDocument/diagnostic；服务端真不支持会让 request 返 -32601，
///   supervisor 层捕获后自动 fallback push 缓存）。
///
/// `relatedByDocument` / `interFileDependencies` / `workspaceDiagnostics` 等子字段
/// 不影响"是否尝试 pull"的判定 —— 单文件 textDocument/diagnostic 在所有子字段缺失时
/// 仍可工作，错误仅在 LS 端做语义过滤；调用方的 fallback 才是统一的兜底闸门。
pub fn supports_pull_diagnostics(capabilities: &serde_json::Value) -> bool {
    capabilities
        .get("diagnosticProvider")
        .is_some_and(|v| !v.is_null())
}

#[cfg(test)]
mod diag_probe_tests {
    //! 单元覆盖 4 个 LSP 3.17 diagnosticProvider 形态：
    //! - 字段缺失（mock_ls / rust-analyzer 现状） → false
    //! - 字段存在但为 null → false
    //! - 字段为 `true`（简写形态） → true
    //! - 字段为 `DiagnosticOptions` 对象 → true
    use super::supports_pull_diagnostics;
    use serde_json::json;

    #[test]
    fn missing_diagnostic_provider_field_returns_false() {
        let caps = json!({ "positionEncoding": "utf-16" });
        assert!(!supports_pull_diagnostics(&caps));
    }

    #[test]
    fn null_diagnostic_provider_returns_false() {
        let caps = json!({ "diagnosticProvider": null });
        assert!(!supports_pull_diagnostics(&caps));
    }

    #[test]
    fn boolean_true_diagnostic_provider_returns_true() {
        let caps = json!({ "diagnosticProvider": true });
        assert!(supports_pull_diagnostics(&caps));
    }

    #[test]
    fn diagnostic_options_object_returns_true() {
        let caps = json!({
            "diagnosticProvider": {
                "interFileDependencies": false,
                "workspaceDiagnostics": false
            }
        });
        assert!(supports_pull_diagnostics(&caps));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_declares_hierarchical_document_symbol_support() {
        let p = base_initialize_params();
        let doc = p
            .capabilities
            .text_document
            .expect("base 必须声明 text_document");
        let ds = doc.document_symbol.expect("base 必须声明 document_symbol");
        assert_eq!(ds.hierarchical_document_symbol_support, Some(true));
    }

    #[test]
    fn base_declares_stale_request_support() {
        let p = base_initialize_params();
        let g = p.capabilities.general.expect("base 必须声明 general");
        let s = g
            .stale_request_support
            .expect("base 必须声明 stale_request_support");
        assert!(s.cancel);
        assert!(!s.retry_on_content_modified.is_empty());
    }

    /// bd 0vj1：不声明 workDoneProgress → RA `report_progress` 首行 return，
    /// `$/progress` 全量静默 → Indexing end 真就绪判据永不到达（silent fail）。
    #[test]
    fn base_declares_work_done_progress() {
        let p = base_initialize_params();
        let w = p.capabilities.window.expect("base 必须声明 window");
        assert_eq!(w.work_done_progress, Some(WORK_DONE_PROGRESS));
    }

    #[test]
    fn base_declares_type_hierarchy_capability() {
        let p = base_initialize_params();
        let caps = serde_json::to_value(&p.capabilities).unwrap();
        let th = &caps["textDocument"]["typeHierarchy"];
        assert!(
            !th.is_null(),
            "textDocument.typeHierarchy 必须声明（0vj1 缺声明点教训）"
        );
        assert_eq!(th["dynamicRegistration"], serde_json::json!(true));
    }

    #[test]
    fn base_includes_position_encodings() {
        let p = base_initialize_params();
        let g = p.capabilities.general.expect("base 必须声明 general");
        let encs = g
            .position_encodings
            .expect("base general 应声明 position_encodings");
        assert!(encs.iter().any(|e| e == &PositionEncodingKind::UTF16));
    }

    #[test]
    fn with_base_respects_explicit_caps() {
        let user = InitializeParams {
            capabilities: ClientCapabilities {
                workspace: Some(WorkspaceClientCapabilities {
                    configuration: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let merged = with_base(user);
        // 调用方已声明 capabilities → 合并后 workspace.configuration 必须保留。
        assert_eq!(
            merged.capabilities.workspace.unwrap().configuration,
            Some(true)
        );
        // 调用方未声明 text_document/general → base 不应强行覆盖（保留 None）。
        assert!(merged.capabilities.text_document.is_none());
        assert!(merged.capabilities.general.is_none());
    }

    #[test]
    fn with_base_fills_default_caps() {
        // 纯 default → with_base 必须套上 base caps。
        let merged = with_base(InitializeParams::default());
        assert!(merged.capabilities.text_document.is_some());
        assert!(merged.capabilities.general.is_some());
        // processId / clientInfo 应被填上。
        assert!(merged.process_id.is_some());
        assert!(merged.client_info.is_some());
    }
}
