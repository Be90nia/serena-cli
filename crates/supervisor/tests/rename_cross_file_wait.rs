//! B1（上游 wave4 40911d1a）静态护栏：`tool_rename_symbol` 必须在 `ensure_open`
//! 之后、`prepareRename`/`rename` 之前调用 `wait_for_cross_file_index`（与
//! references 同等跨文件就绪），消除「项目加载期由 syntax server 应答 →
//! 只改定义处仍报成功」的静默半改。
//!
//! 行为单测不可行（plan §B1 Step 3 降级依据）：`tool_rename_symbol` 是 Supervisor
//! 方法、自建 session；`ls_registry` 为编译期静态单例，无 adapter 注入面 ——
//! `pre_references_wiring.rs` 的「自由函数 + 桩 LS 会话注入」形态不适用于
//! rename。故落结构化静态断言（函数 span 内的位次断言，非裸 substring）+ 波次
//! 真机 e2e（VERIFY-B）。
//!
//! 断言先剥离整行注释：位次语义只认代码签名（如 `textDocument/prepareRename`），
//! 注释里提及同名概念不应参与位次判定。

const SRC: &str = include_str!("../src/lib.rs");

const MARKER: &str = "    pub async fn tool_rename_symbol(";

/// 4 空格缩进的方法边界（impl 块方法在 rustfmt 下恒 4 空格；结构体字段是
/// `pub name:` 形态，不含 `fn `，不会误命中）。
const METHOD_BOUNDARIES: [&str; 4] = [
    "\n    pub async fn ",
    "\n    pub fn ",
    "\n    async fn ",
    "\n    fn ",
];

/// 取 `tool_rename_symbol` 的源码 span（到下一个同缩进方法为止）。
fn rename_fn_span() -> &'static str {
    let start = SRC.find(MARKER).unwrap_or_else(|| {
        panic!("tool_rename_symbol 在 lib.rs 中消失——重命名/搬移后请同步更新本测试的 MARKER")
    });
    let rest = &SRC[start + MARKER.len()..];
    let end = METHOD_BOUNDARIES
        .iter()
        .filter_map(|b| rest.find(b))
        .min()
        .unwrap_or_else(|| {
            panic!("tool_rename_symbol 后找不到方法边界——span 启发式失效，请人工核对 lib.rs")
        });
    &rest[..end]
}

/// 剥离整行注释（含 `///` 文档行）：行首（去空白后）以 `//` 开头的行整行剔除。
/// 不处理行尾内联注释——span 内被断言的代码签名均不在行尾注释中出现过。
fn strip_full_line_comments(src: &str) -> String {
    src.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn rename_waits_for_cross_file_index_before_prepare_rename() {
    let span = strip_full_line_comments(rename_fn_span());

    // 恰好一次调用（防重复插入/漏删）。
    let waits: Vec<usize> = span
        .match_indices("wait_for_cross_file_index")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        waits.len(),
        1,
        "tool_rename_symbol 内 wait_for_cross_file_index 必须恰好一次调用，实际命中 {waits:?}"
    );
    let wait = waits[0];

    // 位次（契约固定）：ensure_open → wait_for_cross_file_index → 写门 →
    // prepareRename。等待在进写门之前完成——长等待不持写门阻塞其他写者。
    let ensure_open = span
        .find("session.ensure_open(&path)")
        .expect("rename 必须先 ensure_open（didOpen 之后才谈跨文件就绪）");
    let gate = span
        .find("write_gate::acquire(\"rename-symbol\")")
        .expect("rename 必须走写门");
    let prepare = span
        .find("textDocument/prepareRename")
        .expect("rename 流程必须先 prepareRename");
    assert!(
        ensure_open < wait,
        "wait_for_cross_file_index 必须在 ensure_open 之后（位次同 references，上游 40911d1a）"
    );
    assert!(
        wait < gate,
        "wait_for_cross_file_index 必须在 write_gate::acquire 之前（等待不持写门）"
    );
    assert!(gate < prepare, "写门必须在 prepareRename 之前获取");

    // 非目标护栏（plan §B1 踩坑①）：references 的 nextflow 前置钩子属 references
    // 专属语义，扩散到 rename 写路径属越界。
    assert!(
        !span.contains("pre_references"),
        "rename 路径禁加 references 前置钩子（越界）：span 内命中 pre_references"
    );
}
