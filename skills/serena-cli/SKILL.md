---
name: serena-cli
description: 用 serena-cli 做符号级代码检索与编辑（LSP 后端，按名寻址，符号级读写实测省 token 71-99%；--compress 集合响应实测再省 ~8-13%）。当需要查符号/定义/引用/实现、读或改函数体、跨文件重命名、安全删除、找 bug 影响面、写代码前了解结构时使用；大文件（>500 行）读写前优先用它而非 read/grep。不适用：纯文本/配置/文档编辑（无 LS 的文件类型会拒写）、不需要理解代码语义的机械替换。
---

# serena-cli 使用纪律

二进制：`serena-cli`（已在 PATH 直接用；未装见 README「Install」——GitHub Release 下载或源码构建）。**command not found 不是"不支持"：先 `which`/`Get-Command serena-cli` 定位实际安装路径，绝对路径调用重试——绝对路径也失败才算环境不可用。**核心原则：**按名寻址，先结构后细节，禁整读文件**。实测对照（真实字符数）：读大文件里的一个函数 260 tok vs 传统 96,615 tok；改函数体 64 vs 223；跨文件 rename 21 vs 225。

## 黄金路径（覆盖 90% 场景）

```
1. serena-cli overview <file>                    # 顶层符号列表；禁 read 整文件
2. serena-cli edit-context <file> <symbol>       # 改前一次拿齐 body+callers+doc+tests（符号名也可 --symbol <NAME>）
3. serena-cli symbol-body <file> <symbol>        # 按名取函数体（免行号往返；符号名也可 --symbol <NAME>）
4. serena-cli replace-body <file> <symbol> --with <NEW>   # 换体（写门+hash 对账+原子写）；大替换体/含特殊字符走 `--with-file <PATH>`（CLI 读文件当 --with，与 --with 同给 rc=2）
5. serena-cli find-referencing-symbols <file> <line> <col>  # 改前影响面
6. serena-cli diagnostics <file> --wait-gen 1    # 收尾验证（等新一轮诊断）
7. serena-cli undo                               # 改坏了回滚（IDE 级事务 undo）
```

## 关键纪律（违者返工）

- **行号一律 1-based 含端**——传 0 是用法错误。
- **多命令任务先预热**：`serena-cli warm`（免冷启动 ~5s）；语义类（def/hover/refs）就绪需 30-60s，用 `wait-ready --stage semantic` 阻塞等，就绪前语义查询会返空+warning（不是坏了）；紧接要跑 def/refs 的用 `--stage def`（hover 就绪后 def 仍可能空窗，bd y3c1），超时/空结果自带降级指引。
- **`--direct` = 纯冷进程，无 daemon**（bd serena-rust-9hy1）：跳过 lazy-spawn/缓存，只适合轻量读类（overview/read-file/status 等）；语义类工具（def/hover/refs/edit-context）`--direct` 首调必返空 + degraded warning（无预热索引）——语义查询一律走默认 daemon 模式，不要用 `--direct` 后误判"语义层坏了"。
- **编辑带 `--expected-hash <hash>`**（来自最近 read-file/编辑返回），防并发覆盖。
- **`--lang <lang>`** 显式指定语言当扩展名有歧义（如 .ts 项目里的 .js）。
- **`--symbol <NAME>`** 三命令通用符号名直查：find-referencing-code-snippets / symbol-body / edit-context（后两者的位置第二参保留兼容，二选一）。
- **ls-use 已知语言**（如 `ls-use python <bin>`）按二进制名智能匹配内置 server：唯一命中自动选（回显生效 id + 启动命令形态）；零/多命中拒改并列候选——想继承某内置条目请显式点名 server id（如 `ls-use jedi <bin>`）。注册条目重启 daemon 后**接管该语言会话启动**（T2 适配器让位，bd 9z0x）；doctor/ls-list 同步反映注册态。
- **`install` / `ls-use` 可加 `--restart-daemon`**：命令成功后自动 `stop-all`（注册/安装即时生效）；默认不重启，只给 `[hint][DAEMON_RESTART]` 提醒手动收尾。
- **JSON 解析**：工具调用类命令的 stdout = 纯 JSON 单流（`[warn]`/`[hint]`/`[error]` 全走 stderr，不混 stdout）——直接 `json.loads(stdout)` 即可。仅当把 stderr 合并进 stdout（`2>&1`、或工具把两流拼一起）时，首行才是 `[warn] ...` 人读行，此时才需先切出第一个 `{` 再解析。
- **`ls-use`/`ls-list` 的 `[warn]` 混流**：external-servers.toml 有覆盖/扩展名影子时，这些命令的 stderr 含多条 `warning: ... [servers.x] ...` 行（`2>&1` 合并后混进 JSON 流）——JSON 只按**行首 `{`** 切出（`[servers.x]` 警告行不含 `{`），别让 `json.loads` 撞上首条 `[warn]`。
- **重试带同一 `--invocation-id`**：失败响应带 `invocation_id`（全局旗 `--invocation-id <ID>` 可显式指定，缺省自动生成 UUID）。重试时**复用响应里那个 id**——账本 `invocations.jsonl` 按 id 记出现次数，`retry_count` 才会增长，重试风暴（同一操作被连打）才在遥测里可观测；每次新生成 id = 账本里多一条互不相干的独立调用。retryable 错误的 `hint` 会直接写明该用哪个 id 重试。
- **写类命令对无 LS 的文件类型拒写**（如 .txt → BAD_ARGS，带扩展名时报 `unsupported extension .<ext>: <file> (pass --lang <lang> to override)`，无扩展名保持 `file not supported` + `--lang` 提示）——纯文本用普通文件工具。
- 大改/不确定结果 → 改完跑 `undo` 验证能回滚再继续；`undo --list` 看栈。rename 改多文件 = 一个事务，undo 一次全回滚。
- 深度语义 call-hierarchy 依赖全量索引热身（分钟级），冷会话可能返空——改用 `refs` 拼接。`repo-map` 主源 documentSymbol + 文本兜底，冷会话可用（bd serena-rust-fj17）。
- **写前干跑**：写类命令加全局 `--dry-run` → 完整定位/校验但不落盘，返 `dry_run:true + applied:false + would_apply:true + would_write[{file,patch}]`（unified diff，无全文 token 炸弹）；`applied:true` 只在真写时出现。
- **search 噪音控制**：默认尊重 .gitignore（被忽略的测量/脚本不进结果）；仍嫌吵用 `--exclude <GLOB>`（可多次）；要看全量加 `--no-ignore`（.git/ 与构建产物仍排除）。
- **空结果先读 warning/hint 再下结论**：hover 裸 null 且无 warning = 该位置确无符号信息（LS 已就绪）；带 warning = 未就绪/降级，先 wait-ready。
- **--max-tokens ≥ 1**：0 在参数层拒（rc=2）——旧版会静默吐空集。
- **read-file 的 line_endings 字段**：`crlf/mixed` 时 content 已被归一为 LF 而 hash 按原字节——把读到的 content 拼接写回会转行尾，CRLF 文件慎用拼接写回（走行级三件套或带 hash 的整写）。
- **read-file --max-tokens <N> 截 content 字段**（子命令私有，全局 `--max-tokens` 不冲突亦不生效）：content 超 `N*4-32` 字节按整行砍、刷新 `end_line` 到截断末行、响应附 `truncated:true` + `total_bytes`（整文件字节，始终填）+ `total_tokens`（整文件估算，`--max-tokens` 没给 = `null`）；hash 仍按整文件算（行级三件套 `expected_hash` 契约不动）；半行直接丢、不传半行回 client；`end_line < start_line`（含 `end_line:0`）= 首行就放不下、0 行被返回（输入参数仍必须 ≥1，输出端此形态属正常）；适用场景：先看一眼大文件头几十行再决定要不要全文。

## 命令速查（67 个功能子命令；按类；`--help` 所列行含 help 元命令，不计入）

| 类 | 命令 |
|---|---|
| 读/导航(7) | overview · symbol-tree · read-file(1-based 含端，回传 hash+line_endings+total_bytes+truncated+total_tokens+clamped；`--start/--end` 为 `--start-line/--end-line` 短别名；`--max-tokens <N>` 截 content) · list-dir · find-file(`--hidden`/`--no-ignore`/`--type <EXT>` 可重复 OR) · search(--exclude <GLOB> 可多次；默认尊重 .gitignore，`--no-ignore` 逃生；`--path` 可重复多值混合并集、`--skip N` 分页) · hover |
| 符号(8) | find-symbol · symbol-body · def · refs(1-based 位置参；angular 双服务器下 .ts 引用为 ng+主会话并集，含模板侧 .html 命中) · find-implementations · find-referencing-symbols · find-referencing-code-snippets（语义零引用时附 `degraded:"semantic-only"` + warning——**零引用≠零出现**（孤儿文件不在语义图内），用 `search` 文本层复核） · containing-symbol |
| 上下文聚合(4) | edit-context(改前必备) · repo-map(全 project 按文件顶层符号清单，LS 免热身) · defining-symbol · signature-help |
| 诊断(2) | diagnostics(--wait-gen N；N=0 立即返回当前快照——暖会话毫秒级，冷启动首次拉取仍需 LS 往返) · workspace-diagnostic(LS 不支持时指路逐文件 diagnostics) |
| 编辑(12) | replace-body · replace-text-in-symbol · insert-text-{before,after}-symbol · delete-text-in-symbol（**裸符号名命中同名多候选 → 拒写 `AMBIGUOUS_SYMBOL` rc=2 并回候选清单——绝不静默取首个；同名时按回传 candidates 的 1-based 坐标加 `--line/--col` 消歧重放**） · fuzzy-edit(`<FILE> --old <STR> --new <STR>`：内容寻址唯一命中替换，空白/缩进模糊+基座对齐重缩进；多命中拒改回行:列清单、零命中回相似度近邻、`--replace-all` 全替换+计数；**注意 `--new` 尾部 `\n` 会在替换点后产生空行**——omp edit 同语义非 bug；dry-run/undo/diff 全支持) · insert-at-line · replace-lines · delete-lines(start>end 报「顺序错」非「越界」) · rename-symbol(跨文件自动同步；语义未就绪窗口 -32602 改判 LS_NOT_READY retryable rc=5 带 wait-ready 指引；**语义已就绪仍拒 = 位置不可 resolve → BAD_ARGS rc=2 不重试**，别再等就绪；改名后 `string_literal_hits` 列文本层残留——孤儿文件（未被 mod 声明）的引用不在语义图内) · safe-delete-symbol(有引用拒删) · create-text-file |
| undo/redo(2) | undo(--steps N / --list；空栈返 nothing_to_undo:true，rc=0 非报错；--list 回显 stack_limits 与累计 evicted_count，逐出账跨 daemon 重续) · redo —— 事务级：rename 多文件一次回滚；新建文件 undo 即删；文件被外部改过则拒绝(WRITE_CONFLICT)；栈 20 步/200MB/30 天，重启升级不丢 |
| recipe 工作流(4) | `test <target> [name]`(cargo/npm 双后端跑测试+解析失败清单) · `diff [txn-id] [--patch]`(写事务写前写后对照，--patch 出 unified hunk) · `find-test <sym>`(也收 `--symbol <NAME>`，与 symbol-body 同形) · `recipe <name> [args]`(8 工作流编排，见下) |
| 补全/长尾(13) | completion · code-action · format · format-range · inlay-hint · folding-range · document-highlight · semantic-tokens · code-lens · call-hierarchy · type-hierarchy · moniker · document-link |
| 管理(15) | status · project-info · change-history(--symbol 走 git -L 符号级) · warm · wait-ready(--stage symbol\|semantic\|def\|indexing；RA 真就绪=Indexing progress end；`--wait-until-ready` 同步阻塞到就绪免调用方轮询；语义/def 档探针每次 15s 封顶，连续 3 次超时或到总上限 → `{"ready":false,"reason":"probe_timeout"}` exit 4——文件可能是孤儿（不在 mod 树），换接线文件或查 mod 声明) · stop-all(等端口释放 ≤5s 再返回，restart 无碰撞惩罚) · install <lang> · uninstall <lang> · ls-use <lang\|id> <path> · ls-list · ls-remove <id> · doctor · shell(JSONL 长连接；`{"id":N,"cmd":"__schema__"}` 返回工具自省 JSON) · lint-shell · tools-schema(67 工具自省导出，宿主原生注册免手写映射表) |

## recipe 工作流（8 个，单命令多步编排）

写步各自独立 undo 事务；单步失败即停并**逆序回滚已完成的写步**（错误 message 为单层人话：失败步（内部 `ct_` 前缀已剥）/原因/回滚账目——回滚不完整时显式标 ROLLBACK INCOMPLETE）；单步截断继续。AI 一次调用 = 多步，token 省过逐工具拼：

| recipe | 输入 | 步骤 |
|---|---|---|
| fix-bug | `<file> <sym> [--new-body T]` | ct_tldr → ct_goto_callers → ct_verify(前) → [replace-body] → ct_verify(后)；无 --new-body 只跑分析链 |
| add-feature | `<name> [--target F]` | ct_define_feature(报告/stub 文本) → [stub 落盘] → 可选测试(--tests-file+--tests) |
| rename | `<file> <sym> --to N` | ct_impact → [单文件 LSP rename，跨文件 edits 计入 skipped] → ct_verify |
| add-test | `<sym> [--run]` | find-test → 命中即报告；未命中 → 定义文件 append `mod tests` 模板（已有则显式跳过） |
| refactor-extract | `<file> <sym> --as N` | ct_smart_edit(extract 整符号抽取) → ct_verify |
| refactor-rename | `<sym> --to N` | ct_impact → [LSP rename workspace] → ct_verify(定义文件) |
| review-diff | `[txn-id]` | ct_review_diff（diff + 关联测试 + 报告聚合） |
| explore | `<path>`（必须是文件；目录先 list-dir 定位源文件） | ct_tldr → repo-map → ct_recent_activity |

## 错误契约

stdout = 纯 JSON 单流：成功 = data 载荷；失败 = 裸 error 对象 `{"code","message","retryable"}`（+ 可选 `ls`/`hint`/`expected_version`/`current_version`/`changed_since`/`candidates`/`reason`/`invocation_id`——`invocation_id` 每次失败必带，重试时复用它；`--direct` 与转发模式字段形状逐键一致，一套解析代码吃两种模式）（clap 用法错 rc=2 与工具级错误**同流同形**，无 `tool error:` 类人读前缀——前缀语义在 stderr `[error]` 行）。stderr = 人读诊断通道（`[warn]`/`[hint]`/`[error]`/clap usage/lazy-spawn 进度），永不混 JSON——解析只看 stdout。高频码：`BAD_ARGS`(参数/文件类型错，不重试) · `AMBIGUOUS_SYMBOL`(裸符号名同名多候选，拒写 rc=2——按 candidates 的 1-based 坐标加 `--line/--col` 重放，**不是**重试可解) · `WRITE_CONFLICT`(盘上内容与预期不符，先重读) · `LS_TIMEOUT`(retryable，重试) · `LS_NOT_INSTALLED`/`LS_SPAWN_FAILED`(环境问题，走下方处置流程)。退出码 **0**=成功 **1**=工具错(不可重试) **2**=参数错 **3**=INTERNAL(daemon/传输/序列化/IO 故障——重试同参大概率再败，先 `doctor`/`status` 查环境) **4**=就绪超时 **5**=可重试工具错(LS_TIMEOUT/LS_TERMINATED/LS_SPAWN_FAILED/LS_NOT_READY 瞬态，直接重试)。

### stderr 消费契约（PowerShell / 编排脚本）

CLI 故意把诊断信息（`[hint]`/`[warn]`/`[error]`/lazy-spawn 进度）走 stderr——避免污染 stdout JSON 通道（agent 只看 stdout，成功失败都是单流 JSON）。但 stderr 非空会触发 PowerShell `$LASTEXITCODE=1`（`NativeCommandError`），orchestrator 据此可能误判失败：

```powershell
# ❌ 错：PowerShell 默认 $ErrorActionPreference 遇 stderr 非 0 行就置 $LASTEXITCODE=1
$out = serena-cli find-symbol foo --lang python 2>$null  # 吞 stderr = 丢 hint
$LASTEXITCODE  # 偶发 1 即便 stdout JSON 成功

# ✅ 对：分离 stdout/stderr，按 $LASTEXITCODE 主判、stdout JSON 辅判
$out = serena-cli find-symbol foo --lang python 2>$null
if ($LASTEXITCODE -eq 0) { Parse-Json $out }  # rc=0 → 仅看 JSON
else { Parse-Json $out; switch -Wildcard ($err) { "[hint][DAEMON_STALE]*" { stop-all } "[hint][LS_MISSING]*" { install } } }
```

要点：`$LASTEXITCODE=0` 是唯一的成败信号，stderr 永远当诊断通道不参与判定。bd serena-rust-p2zp 决定**不加 `--quiet` 旗**——stdout 纯净度优先，stderr 噪声治理归消费者侧契约。

`diagnostics` / 写工具附带的 `post_write_diagnostics` 里 **`pending` 是新鲜度判定**（bd serena-rust-i52y）：`false` = LS 已确认本代，items 空=真无错；`true` = 等待窗口内 LS 未推新一代诊断，items 空**不代表无错**（快照可能陈旧）——用 `diagnostics <file> --wait-gen N` 显式复核后再当干净结论。

**写门消费诊断（GH#9 落地）**：写类响应附 `diagnostics_errors_new`（本次写入**新引入**的 error 数）——>0 = 你刚造成编译错误，立即修复，别继续叠加改动；文件在写前已含 error 时写类拒写（`write rejected: ... already has N error diagnostic(s) before this write` 附清单）——先修既有错误或 `--dry-run` 预览，这不是误报。

## 环境自检与 LS 故障处置

见到 `LS_NOT_INSTALLED` / `LS_SPAWN_FAILED` / 语义查询恒空 + "not ready" 时，按序执行：

```
1. serena-cli doctor                    # 六类体检：运行时/PATH/本机 LS/daemon/网络/workspace
2. serena-cli doctor --lang <lang>      # 聚焦单语言，看哪一项 MISS + hint
```

- **MISS 的是运行时**（node/uv/JDK…）→ 装运行时（hint 里有命令），重跑 doctor 确认 ok。
- **MISS 的是 LS 本体** → 先用生态原生装法（rust: `rustup component add rust-analyzer`；pip 系: `pip install ...`；npm 系: `npm i -g ...`）；**servers.toml 收录的语言**（`serena-cli install <lang>` 可装的 73 种）也可以直接 `serena-cli install <lang>` 或 `doctor --fix`（自动装 + sha256 校验）。
- **防重复下载**：LS 已由 rustup/npm/pipx/系统包管理器装过时**不要**再 `install <lang>` 重复拉一份——doctor 报 MISS 但你确定装过 = **当前进程 PATH 不含它**（GUI 启动的编辑器常见），修 PATH 后重试；仍不行用用户外部注册表 `external-servers.toml`（Windows `%APPDATA%\serena\`、Unix `~/.config/serena/`；支持绝对路径 binary，优先级高于内置条目）直接指到已有可执行文件。
- **一键接入自装 LS**：`serena-cli ls-use <lang或id> <LS二进制绝对路径>`（写 external-servers.toml，已知语言自动继承内置 languages/extensions/exec；`--lang <LANG> --ext .<ext>` 注册全新语言；`--list` 列注册、`--remove <id>` 移除；`ls-list` 看全量实装状态、`ls-remove <id>` 卸载 serena 托管缓存）。注册在 daemon 重启后生效。
- rust/c++/go/java 等 T2 语言不在 `install <lang>` 名单内（rust 走 rustup 查找链：`rustup which` → PATH → `~/.cargo/bin`），报 NOT_INSTALLED 时按 hint 里给的生态命令装。

## 多语言

**52 语言 CI 真机验证 PASS**：rust · typescript/javascript · c/cpp · c# · go · java · python(pyright/basedpyright/ty/pyrefly 变体同门) · bash · powershell · json/yaml/toml · vue/svelte/astro · php · ruby · kotlin · swift · dart · scala · clojure · erlang · ocaml · lua/luau · julia · zig · gleam · lean4 · r · perl · fortran · rego · cue · docker · sql/pgsql · markdown/latex · html/css/sass · solidity · systemverilog · hlsl · haxe · elm · ada · ansible · deno。

**15 语言有门但证据 SKIP**（环境/许可证限制，明细在 `scripts/smoke_langs.toml` 账本）：al · haskell · pascal · qml · nix · crystal · nextflow · elixir · fsharp · angular · groovy · gdscript · msl · matlab · wolfram。

未装 LS → `install <lang>`（73 种可装，自动下载+sha256 校验；T2 语言如 rust 走生态原生命令，见环境处置节）。已知边界：bash hover 恒空（依赖 Unix man 页）；vue 诊断受限（走 tsserver 桥待接）；jdtls 需 JRE 25+。

**专有 LS 用户配置**：个别 server 需要你机器的专有路径才可用——matlab 门要求告知 MATLAB 安装路径（上游对 `workspace/configuration` 应答 `installPath`，launch env 注入 `MATLAB_INSTALL_PATH`；无它 LS 拉不起 MATLAB 进程）。`servers.toml` 的 `[servers.matlab]` 下附注释模板，取消注释并替换为实际安装目录即可（README「Vendor-specific LS configuration」同款说明）。

## 环境事实

- 冷启动分层：daemon 冷 spawn ~0.64s（Windows+Defender 实测），LS 握手 P2 依语言 0.1~5.2s（java/csharp 重），热调用毫秒级；`stop-all` 会等端口释放再返回，restart 后无惩罚。长间歇 agent 工作流建议 `SERENA_IDLE_TIMEOUT_SECS=0` 钉住 daemon（LS 闲置 10min 仍收割管 RAM，`SERENA_LS_IDLE_EVICTION_SECS` 可调；杀软排除 serena-cli.exe 与 LS 目录可削 spawn 底价）。
- 测试/冒烟的 fixture **必须放 workspace 外**（独立目录），workspace 内的散文件语义层会静默返空。
- serena-cli 是 bin-only crate（单测全在 `src/main.rs`）：跑 `cargo test -p serena-cli --bin serena-cli`（workspace 根 `cargo test --bin serena-cli` 同效；`--lib` 无目标）。
- 项目记忆：`.serena/memories/*.md` 直接用文件工具读写，不走 CLI。
