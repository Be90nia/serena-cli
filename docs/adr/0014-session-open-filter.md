# ADR-0014: 会话级 open filter 与 `OpenRejected` 错误

日期: 2026-12-31 · 状态: Accepted · 波次: upstream wave4 §A5（bd serena-rust-0nhi）

↖ mirror: oraios/serena@0e3fdc7a `solidlsp/ls.py` `SolidLanguageServer.can_open_in_ls`（基类 True，svelte 覆写 `not _is_ts_file(uri)`）+ `LSPFileBuffer._open_in_ls` 前置检查

## 背景

hybrid 双服务器语言（svelte）的主 LS 会话只该承载宿主文档。上游实测：主 svelteserver didOpen ts/js 文档会 invalidate 其内部 TS export snapshot（该快照仅服务我们未抄的 `$/getFileReferences` 类自定义方法）。ts/js 语义一律走伴生 TS 会话（references 侧已伴生路由）。wave3 镜像时我们用 per-file languageId 表（`MAIN_LANGUAGE_IDS`）让主会话「正确地打开」ts/js；上游 0e3fdc7a 改为「根本不打开」——挡不如拒，拒绝必须显式（禁静默空结果）。

## 决策

- lsp-core `Session` 新增 session 级 open filter：`set_open_filter(Option<Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>>)`。叶锁：临界区只 clone Arc，不 await。
- `docsync::ensure_open` 仅在首开（`Snap::Missing`）分支、落账与 didOpen 之前检查；拒绝 → `CoreError::OpenRejected { path, reason }`（不插 buffer、不发 didOpen）。已开 buffer（`Snap::Present`）不受 filter 影响，避免把已同步文档变成半状态。
- 闭包返回 `Result<(), String>` 而非计划草图的 `bool`：拒绝原因须随错误透传到 wire 并含调用方出路指路（VERIFY-B 文案锚「svelte 主会话拒绝打开 ts/js」），bool 谓词无法携带；变体形状/命名不变（PM 已批准，2026-12-31）。
- svelte 主会话设 filter（ts/tsx/mts/cts/js/jsx/mjs/cjs 拒绝，与 supervisor `is_ts_like_file` 同源扩展名集合、小写归一）；伴生会话不设（它就该吃 ts/js + svelte）。`MAIN_LANGUAGE_IDS` 常量删除，单测只保留伴生表断言。

## 后果

- wire：`OpenRejected` 未映射前会落 `ToolError::Core` 兜底 `INTERNAL`（不可接受）—— 同波 B6 必须补 `BadArgs` 映射（§0.6-2 拍板，消费 Display，`reason` 已含指路）。
- 对外行为变化：显式 `--lang svelte` 开 .ts/.js/.tsx/… 从「静默污染 snapshot / 空结果」变「显式 BAD_ARGS + 指路」，进 CHANGELOG。
- 备选「全工具伴生路由」（references 之外十余处调用点改路由）不做（拍板 P1，成本高）——open filter 是所有未伴生路由工具的兜底；未拒文件（.svelte）与伴生路径行为零变化。

## 备选

- 全工具伴生路由：覆盖同等场景但需改 supervisor 十余处调用点，且新工具入口仍会漏 —— 否。
- 仅删 `MAIN_LANGUAGE_IDS` 不加 filter：主会话回退宿主 languageId 打开 ts/js（插件破解析）或仍静默 —— 不满足「显式失败」。
