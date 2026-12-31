//! Task 21 find_implementations e2e —— C++ virtual method 跨实现。

use std::path::PathBuf;

use supervisor::{Supervisor, ToolError, map_method_not_found};

fn has_clangd() -> bool {
    if std::env::var_os("SERENA_SKIP_LS_E2E").is_some() {
        return false; // CI: skip real-LS e2e (3rd-party LS version drift; covered locally/nightly)
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for ext in if cfg!(windows) {
                &["", ".exe"][..]
            } else {
                &[""][..]
            } {
                let mut candidate = dir.join("clangd");
                if !ext.is_empty() {
                    candidate.set_extension(&ext[1..]);
                }
                if candidate.is_file() {
                    return true;
                }
            }
        }
    }
    if cfg!(windows) {
        for dir in ["D:/Program Files/LLVM/bin", "C:/Program Files/LLVM/bin"] {
            let p = std::path::Path::new(dir).join("clangd.exe");
            if p.is_file() {
                return true;
            }
        }
    }
    false
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("serena-t21-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 接口 + 2 个实现。
    std::fs::write(
        dir.join("shape.h"),
        r#"#pragma once
struct Shape {
    virtual double area() const = 0;
    virtual ~Shape() = default;
};
struct Circle : Shape {
    double r;
    double area() const override { return 3.14 * r * r; }
};
struct Square : Shape {
    double s;
    double area() const override { return s * s; }
};
"#,
    )
    .unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn virtual_method_finds_all_implementations() {
    if !has_clangd() {
        println!("skipped: clangd not in PATH");
        return;
    }
    let root = scratch("impl");
    let sup = Supervisor::direct().await.expect("supervisor");

    // 触发索引。
    let _ = sup
        .tool_overview(&root, "shape.h", None)
        .await
        .expect("overview");

    // 在 `area` 第一次出现处（virtual 声明那行）请求 implementation。
    // shape.h 里 `virtual double area() const = 0;` 大约在第 3 行 char 12。
    let hits = sup
        .tool_find_implementations(&root, "shape.h", 2, 11, None)
        .await
        .expect("find_implementations");

    // 应至少找到 Circle::area + Square::area 均在同一文件，但 range 不同。
    // 断言：至少 2 个结果，且都引用 shape.h。
    assert!(
        hits.len() >= 2,
        "expected at least 2 implementations of Shape::area, got {}: {hits:?}",
        hits.len()
    );
    assert!(hits.iter().all(|h| h.uri.as_str().contains("shape.h")));

    let _ = std::fs::remove_dir_all(&root);
}

// ==== B3 §5-6 消费侧接线：implementation_gate / map_method_not_found 纯函数单测
// （plan Step 2 降级方案：adapter 不可注入真 LS 之外，用 ls_registry 真适配器——
// svelte=false / typescript=true 均为惰性结构体，不起 LS、无伴生槽占用）。

/// svelte（supports_implementation=false）无伴生 → BadArgs 可操作文案含 LS id 与方法名。
#[test]
fn unsupported_ls_gate_returns_actionable_bad_args() {
    let adapter = ls_registry::adapter_for("svelte").expect("svelte adapter registered");
    assert!(
        !adapter.supports_implementation(),
        "上游静态先验 svelte=false"
    );

    let err = supervisor::implementation_gate(Some(adapter.as_ref()), false, false)
        .expect_err("无伴生且主 LS 不支持必须被门拦下");
    let ToolError::BadArgs { detail } = &err else {
        panic!("应为 BadArgs，got: {err:?}");
    };
    assert!(
        detail.contains("does not support textDocument/implementation"),
        "{detail}"
    );
    assert!(detail.contains(adapter.id()), "文案应含 LS id: {detail}");
}

/// 伴生承接（per-file 重路由或语义伴生命中）→ 门放行：主 LS 能力不代表实际承接方
/// （svelte 主 LS false 但伴生 TS 支持 implementation）。
#[test]
fn companion_routed_request_skips_gate() {
    let adapter = ls_registry::adapter_for("svelte").expect("svelte adapter registered");
    supervisor::implementation_gate(Some(adapter.as_ref()), true, false)
        .expect("伴生承接时 svelte 主 LS supports_implementation=false 不应拦");
}

/// typescript 本体支持 implementation（typescript.rs 静态先验 true）→ 无伴生也放行，
/// vts/ts 家走正常主会话不被门误拦。
#[test]
fn ts_ls_supporting_implementation_passes_gate() {
    let adapter = ls_registry::adapter_for("typescript").expect("typescript adapter registered");
    assert!(adapter.supports_implementation());

    supervisor::implementation_gate(Some(adapter.as_ref()), false, false)
        .expect("TLS 本体支持 implementation，无伴生也不得拦");
}

/// F1 根修后（A5 2fcdd152：vts.rs override=true），vtsls 走正常门直通；ts-like 豁免
/// 保留为「无 override 变体（svelte 静态 false）× ts-like 文件」的兜底（净提升禁回退）。
#[test]
fn ts_like_file_bypasses_gate_for_variant_servers() {
    let adapter = ls_registry::adapter_for("typescript_vts")
        .expect("typescript_vts 变体门已注册（字符串直路由）");
    assert!(
        adapter.supports_implementation(),
        "F1 根修（A5 2fcdd152）：vts.rs override=true，vtsls 本体支持 implementation"
    );

    supervisor::implementation_gate(Some(adapter.as_ref()), false, false)
        .expect("F1 后 vts 走正常门直通，无需豁免");

    // 豁免兜底仍覆盖无 override 的变体：ts-like 文件不得被静态先验误拦
    let svelte = ls_registry::adapter_for("svelte").expect("svelte 变体门已注册");
    supervisor::implementation_gate(Some(svelte.as_ref()), false, true)
        .expect("ts-like 文件放行，无 override 变体的可答请求不得被静态先验误拦");
    let err = supervisor::implementation_gate(Some(svelte.as_ref()), false, false)
        .expect_err("非 ts-like 文件维持门判定");
    assert!(matches!(err, ToolError::BadArgs { .. }), "{err:?}");
}

/// LS 广告支持但运行时回 -32601（vue 主 LS 实锚）→ map_method_not_found 转 BadArgs
/// 可操作文案；其余错误码原样透传不吞。
#[test]
fn implementation_method_not_found_maps_to_bad_args() {
    let err = map_method_not_found(
        "find-implementations",
        "vue",
        "textDocument/implementation",
        "no implementations known here — switch to a language whose LS supports implementation requests",
        lsp_core::error::CoreError::Rpc {
            code: -32601,
            message: "Unhandled method textDocument/implementation".into(),
        },
    );
    let ToolError::BadArgs { detail } = &err else {
        panic!("-32601 应转 BadArgs，got: {err:?}");
    };
    assert!(detail.contains("MethodNotFound"), "{detail}");
    assert!(detail.contains("vue"), "{detail}");
    assert!(detail.contains("textDocument/implementation"), "{detail}");

    let passthrough = map_method_not_found(
        "find-implementations",
        "vue",
        "textDocument/implementation",
        "hint",
        lsp_core::error::CoreError::Rpc {
            code: -32602,
            message: "invalid params".into(),
        },
    );
    assert!(
        matches!(
            passthrough,
            ToolError::Core(lsp_core::error::CoreError::Rpc { code: -32602, .. })
        ),
        "非 -32601 原样透传: {passthrough:?}"
    );
}
