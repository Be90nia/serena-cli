//! pyrefly（Meta Python 类型检查器 LSP）适配器（上游对拍采纳 W3b 批）。
//!
//! ↖ mirror: oraios/serena@7a296833 `solidlsp/language_servers/pyrefly_server.py`
//!
//! ## 要点（batchA 四 quirk）
//!
//! - **workspace 边界**（↖ mirror `_ensure_workspace_pyrefly_config` :59-80）：root 无
//!   `pyrefly.toml`/`pyproject.toml` 时创建空 `pyrefly.toml`——否则 pyrefly 搜刮父目录
//!   配置、误解析 import 根。空文件 touch 失败仅 warn 放行（上游 log.warning 同款）。
//! - **configuration 必答**（↖ mirror `workspace_configuration_handler` :470-490）：
//!   pyrefly 收到 `workspace/configuration` 应答才开始索引；应答
//!   `{pythonPath, pyrefly.diagnosticMode: "workspace"}`（workspace 模式 = VSCode
//!   project mode 对齐，上游注释）。注册挂 `on_session_ready`（sass 先例；LS 惯例在
//!   initialized 通知后才发 configuration 请求——注册窗口与 sass 同构）。
//! - **变更取消重试**（↖ mirror `_install_mutation_retry` :82-130）：上游对
//!   -32800/-32800 透明重试 5×0.2s。-32801 ContentModified 已由 lsp-core client 层
//!   全局消化（`Session::start` 注册 `RETRY_ON_CONTENT_MODIFIED` 白名单，bd s3u）；
//!   -32800 RequestCancelled 无 per-LS 挂点（`RequestHooks` 是占位），**已知边界**：
//!   后台重索引窗口内的取消错误会外泄为 TOOL_TIMEOUT 语义的失败，重试即可。
//! - **索引进度等待**（↖ mirror `_start_server` 尾 `_indexing_complete.wait(30)`）：
//!   $/progress 全部 end 后视为索引完成；复用 `Session` 的 progress drain 工具
//!   （nextflow `wait_workspace_scan` 同款），30s 封顶超时 warn 放行。
//! - **didOpen languageId**：恒 "python"（↖ mirror `_get_language_id_for_file`
//!   :226-228；`lsp_language_id` 已显式映射，不赌 LS 对自名的宽容）。
//! - **launch**：`uvx --from pyrefly==1.5.3 pyrefly lsp`（↖ mirror
//!   `LanguageServerDependencyProviderUvx` + `extra_args=["lsp"]`；servers.toml
//!   `[servers.python_pyrefly].uvx` 留 install/doctor 面，版本 pin 同源）。
//! - 上游 `request_defining_symbol` 的 `__init__` → enclosing class 校正与
//!   `is_ignored_dirname` venv/__pycache__ 未镜像（defining-symbol 路径特化、目录
//!   忽略挂点均不存在——已知边界，跟随上游对拍横切裁决）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use ls_runtime::process::{LaunchInfo, TransportKind};
use lsp_core::framing::JsonRpc;
use lsp_types::InitializeParams;
use serde_json::{Value, json};

use crate::{
    LanguageId, LanguageServerAdapter, ProjectCtx, ProjectKey, ProjectRootSlot, RequestHooks,
    declare_work_done_progress, not_installed_error, which_no_unc,
};

/// 版本 pin（= servers.toml [servers.python_pyrefly].uvx，禁随意改）。
/// ↖ mirror: `PYREFLY_VERSION`（pyrefly_server.py@7a296833 L36；1.5.3 升版锚
/// pyrefly_server.py@4ae5e870）
const PYREFLY_VERSION: &str = "1.5.3";

/// 初始 workspace 索引等待上限。
/// ↖ mirror: `_indexing_complete.wait(timeout=30.0)`（`_start_server` 尾）
const INDEX_WAIT: Duration = Duration::from_secs(30);

/// root 未设置时的退路：虚拟探针 URI（ty/pyright 同款）。
const PROBE_FALLBACK: &str = "file:///__pyrefly_ready_probe__";

/// 当前会话项目 root 表（per-project 键化，bd serena-rust-4y6；零字段单例存不了
/// 实例状态 —— 会话级数据放静态槽，由 supervisor::session_for 在 `on_session_ready`
/// 前经 `set_project_root` 写入）。
static PROBE_ROOT: ProjectRootSlot = ProjectRootSlot::new();

#[derive(Debug, Default, Clone, Copy)]
pub struct PyreflyServerAdapter;

/// quirk①：root 无 `pyrefly.toml`/`pyproject.toml` → touch 空 `pyrefly.toml`。
/// ↖ mirror: `_ensure_workspace_pyrefly_config`（pyrefly_server.py@7a296833 :59-80）
fn ensure_workspace_pyrefly_config(root: &Path) {
    if !root.is_dir() {
        return;
    }
    let pyrefly_toml = root.join("pyrefly.toml");
    let pyproject_toml = root.join("pyproject.toml");
    if pyrefly_toml.exists() || pyproject_toml.exists() {
        return;
    }
    match std::fs::File::create(&pyrefly_toml) {
        Ok(_) => tracing::warn!(
            "no config in repository root ({}): neither `pyrefly.toml` nor `pyproject.toml` \
             exists; created empty `pyrefly.toml` so pyrefly won't mis-resolve imports via \
             parent directories",
            root.display()
        ),
        Err(e) => tracing::warn!(
            "failed to create fallback pyrefly.toml at {}: {e}",
            pyrefly_toml.display()
        ),
    }
}

/// quirk②：server→client `workspace/configuration` 应答——每项回
/// `{pythonPath, pyrefly: {diagnosticMode: "workspace"}}`（pyrefly 收到才开始索引）。
/// ↖ mirror: `workspace_configuration_handler`（pyrefly_server.py@7a296833 :470-490）
/// root 由注册方捕获（见 on_session_ready）——会话生命周期内不被全局 last 翻动。
fn configuration_reply(root: &Path, msg: JsonRpc) -> Option<Value> {
    let items = msg.params.as_ref()?.get("items")?.as_array()?.len();
    let config = json!({
        "pythonPath": cached_python_path_for(root),
        "pyrefly": { "diagnosticMode": "workspace" },
    });
    Some(json!(vec![config; items]))
}

/// pythonPath per-project 解析缓存（audit 竞锁 #8 + bd serena-rust-4y6）：
/// configuration handler 在该 LS 的入站读泵内同步执行，`find_python_interpreter`
/// 的 PATH/venv 磁盘探测会阻塞全部入站帧分发（含 pending 请求响应）——每项目
/// 进程内解析一次后 handler 只读。键 = 项目 root（ProjectKey 身份归一）：
/// 修 LazyLock 单例把首项目 venv 冻结给后续会话的 token 污染，新项目首问各自
/// 解析、同项目稳定命中。探测在锁外执行（同项目并发首问可能重复探测一次，
/// 幂等无害，最多产生一条重复条目、取首个命中）。
static PYTHON_PATH_CACHE: Mutex<Vec<(ProjectKey, String)>> = Mutex::new(Vec::new());

fn cached_python_path_for(root: &Path) -> String {
    let key = ProjectKey::new(root);
    if let Some((_, hit)) = PYTHON_PATH_CACHE
        .lock()
        .expect("PYTHON_PATH_CACHE poisoned")
        .iter()
        .find(|(k, _)| *k == key)
    {
        return hit.clone();
    }
    let resolved = crate::pyright::find_python_interpreter(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "python".to_string());
    PYTHON_PATH_CACHE
        .lock()
        .expect("PYTHON_PATH_CACHE poisoned")
        .push((key, resolved.clone()));
    resolved
}

/// uvx 缓存内入口解析：PATH 有 `pyrefly`（uv tool install 形态）优先，否则
/// `uvx --from pyrefly==<ver> pyrefly lsp`（↖ mirror Uvx provider argv 形态）。
fn resolve_launch() -> anyhow::Result<Vec<OsString>> {
    if let Some(entry) = which_no_unc("pyrefly") {
        let mut cmd = vec![entry.into_os_string()];
        cmd.push("lsp".into());
        return Ok(cmd);
    }
    let uvx = which_no_unc("uvx").ok_or_else(|| {
        not_installed_error(
            "pyrefly",
            "install pyrefly (`uv tool install pyrefly` or `pip install pyrefly`) or the uv runtime (`uvx` on PATH)",
        )
    })?;
    Ok(uvx_launch_argv_pinned(&uvx))
}

/// uvx 分支 argv 构造（纯函数，版本钉单一事实源）。
fn uvx_launch_argv_pinned(uvx: &std::path::Path) -> Vec<OsString> {
    vec![
        uvx.as_os_str().into(),
        "--from".into(),
        format!("pyrefly=={PYREFLY_VERSION}").into(),
        "pyrefly".into(),
        "lsp".into(),
    ]
}

#[cfg(test)]
fn uvx_launch_argv() -> Vec<OsString> {
    uvx_launch_argv_pinned(std::path::Path::new("uvx"))
}

#[async_trait]
impl LanguageServerAdapter for PyreflyServerAdapter {
    fn id(&self) -> &'static str {
        "pyrefly"
    }

    fn languages(&self) -> &'static [LanguageId] {
        const LANGS: &[LanguageId] = &[LanguageId::PythonPyrefly];
        LANGS
    }

    async fn launch_info(&self, ctx: &ProjectCtx) -> anyhow::Result<LaunchInfo> {
        // quirk①：launch 前保证 workspace 边界（上游在 __init__，即 start 前）。
        ensure_workspace_pyrefly_config(&ctx.project_root);
        Ok(LaunchInfo {
            cmd: resolve_launch()?,
            cwd: ctx.project_root.clone(),
            env: vec![],
            transport: TransportKind::Stdio,
        })
    }

    fn initialize_patches(&self, base: &mut InitializeParams) {
        // ↖ mirror `_create_base_initialize_params`：`window.workDoneProgress = true`
        //（索引进度经 $/progress 上报，quirk④ 的等待依赖它）。
        declare_work_done_progress(base);
    }

    fn set_project_root(&self, root: &Path) {
        PROBE_ROOT.set(root);
    }

    async fn on_session_ready(
        &self,
        session: &std::sync::Arc<lsp_core::session::Session>,
    ) -> anyhow::Result<()> {
        // quirk②：configuration 应答注册（sass 先例——LS 在 initialized 后才发请求）。
        // bd serena-rust-4y6：注册期捕获本会话 root（set_project_root 刚写入，
        // get_last 相邻一致），应答期不再回查全局 last —— 本会话的 configuration
        // 应答在其生命周期内不被后续会话的 set 翻动，错位窗收缩到注册瞬间。
        let session_root = PROBE_ROOT.get_last().unwrap_or_else(|| PathBuf::from("."));
        session
            .client()
            .on_server_request("workspace/configuration", move |msg| {
                configuration_reply(&session_root, msg)
            });

        // quirk④：等初始索引（progress begin → drain 清空，30s 封顶）。
        // 超时仍在飞 → warn 放行（上游 `_indexing_complete.wait(30)` 超时分支
        // "proceeding anyway" 同款）。Δ progress 恒不来时上游耗满 30s，我方经
        // grace 分支提前放行——日志差异，行为等价。
        let _ = session
            .wait_indexing_start_or_completion(INDEX_WAIT, INDEX_WAIT)
            .await;
        if session.index_active_progress() > 0 {
            tracing::warn!("timeout waiting for pyrefly indexing completion, proceeding anyway");
        }

        // 就绪探针：真实 .py 优先（ty/pyright 同款；兼触发 pyrefly 文档装载），失败只放行。
        let root = PROBE_ROOT.get_last().unwrap_or_else(|| PathBuf::from("."));
        let probe_uri = crate::probe_uri_for_root(&root, &[LanguageId::Python], PROBE_FALLBACK);
        let probe = session
            .request::<Value>(
                "textDocument/documentSymbol",
                json!({ "textDocument": { "uri": probe_uri } }),
                INDEX_WAIT,
            )
            .await;
        let _ = probe;
        Ok(())
    }

    fn request_hooks(&self) -> RequestHooks {
        RequestHooks::default()
    }

    fn supports_implementation(&self) -> bool {
        // ↖ mirror `_create_base_initialize_params`：capabilities 声明 implementation ✓
        //（solidlsp 基类按 capabilities 静态先验返回 true）。
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缓存/槽是进程级静态：并行测试互相插入条目会污染 cache_len 断言，全程持锁
    /// 串行（gopls/typescript PROBE_ROOT_TEST_LOCK 同款）。
    static PYREFLY_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(test)]
    fn python_path_cache_len() -> usize {
        PYTHON_PATH_CACHE
            .lock()
            .expect("PYTHON_PATH_CACHE poisoned")
            .len()
    }

    #[test]
    fn configuration_reply_serves_python_path_and_workspace_mode() {
        let _seq = PYREFLY_CACHE_TEST_LOCK.lock().expect("test lock poisoned");
        PYTHON_PATH_CACHE
            .lock()
            .expect("PYTHON_PATH_CACHE poisoned")
            .clear();
        // ↖ mirror workspace_configuration_handler：每 item 一份 config 拷贝。
        let msg = JsonRpc::request(
            1,
            "workspace/configuration",
            json!({ "items": [{ "section": "python" }, { "section": "pyrefly" }] }),
        );
        let reply = configuration_reply(Path::new("."), msg).expect("reply for items");
        let arr = reply.as_array().expect("array");
        assert_eq!(arr.len(), 2);
        for item in arr {
            assert!(item["pythonPath"].is_string(), "pythonPath required");
            assert_eq!(item["pyrefly"]["diagnosticMode"], json!("workspace"));
        }
        // 缺 items → None（默认 null 成功应答路径在 client 层）。
        let msg = JsonRpc::request(2, "workspace/configuration", json!({}));
        assert_eq!(configuration_reply(Path::new("."), msg), None);
        PYTHON_PATH_CACHE
            .lock()
            .expect("PYTHON_PATH_CACHE poisoned")
            .clear();
    }

    #[test]
    fn python_path_cache_is_per_project() {
        // bd serena-rust-4y6：换 root 必须独立解析（不得复用首项目冻结值 =
        // LazyLock token 污染修复点）；同 root 稳定命中（audit 竞锁 #8：
        // handler 只读缓存，不得每次 configuration 重新扫盘）。
        let _seq = PYREFLY_CACHE_TEST_LOCK.lock().unwrap();
        PYTHON_PATH_CACHE.lock().unwrap().clear();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let first = cached_python_path_for(dir_a.path());
        assert_eq!(
            cached_python_path_for(dir_a.path()),
            first,
            "同 root 二读必须命中缓存"
        );
        assert_eq!(python_path_cache_len(), 1, "同 root 不得产生第二条目");
        let _second = cached_python_path_for(dir_b.path());
        assert_eq!(
            python_path_cache_len(),
            2,
            "换 root 必须独立解析（token 污染修复点）"
        );
        // 首项目缓存值未被翻动。
        assert_eq!(cached_python_path_for(dir_a.path()), first);
        PYTHON_PATH_CACHE
            .lock()
            .expect("PYTHON_PATH_CACHE poisoned")
            .clear();
    }

    #[test]
    fn ensure_config_touches_only_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // 无任何配置 → 创建空 pyrefly.toml。
        ensure_workspace_pyrefly_config(root);
        assert!(root.join("pyrefly.toml").is_file());
        // 已有 pyproject.toml → 不再动（删掉 pyrefly.toml 重验）。
        std::fs::remove_file(root.join("pyrefly.toml")).unwrap();
        std::fs::write(root.join("pyproject.toml"), "[project]\n").unwrap();
        ensure_workspace_pyrefly_config(root);
        assert!(!root.join("pyrefly.toml").exists());
    }

    #[test]
    fn launch_prefers_entry_then_uvx_from() {
        // 形状锁：uvx 路径四段 argv——经纯函数构造，不依赖环境 PATH
        // （并发 set_var 测试进程内互踩，env 依赖断言已在 CI 假红一次）。
        let cmd = uvx_launch_argv();
        assert_eq!(cmd[0].to_string_lossy(), "uvx");
        assert_eq!(cmd[1], "--from");
        assert_eq!(cmd[2].to_string_lossy(), "pyrefly==1.5.3");
        assert_eq!(cmd[3].to_string_lossy(), "pyrefly");
        assert_eq!(cmd[4].to_string_lossy(), "lsp");
        // PATH 真跑仅作宽容冒烟：并发 set_var 测试可能瞬时清空 PATH，
        // Err = 环境竞态窗口，跳过不判失败。
        if let Ok(cmd) = resolve_launch() {
            assert!(!cmd.is_empty());
        }
    }

    #[test]
    fn pyrefly_declares_language_closure() {
        assert_eq!(
            PyreflyServerAdapter.languages(),
            &[LanguageId::PythonPyrefly]
        );
        assert_eq!(
            LanguageId::from_str_opt("python_pyrefly"),
            Some(LanguageId::PythonPyrefly)
        );
        // .py 扩展名归主 Python 门——变体门仅 --lang 显式路由可达（deno/pgsql 先例）。
        assert_eq!(LanguageId::from_extension("py"), Some(LanguageId::Python));
    }
}
