---
name: serena-cli
description: 用 serena-cli 做符号级代码检索与编辑（LSP 后端，按名寻址）。当需要查符号/定义/引用/实现、读或改函数体、跨文件重命名、安全删除、找 bug 影响面、写代码前了解结构时使用。SKIP：纯文本/配置/文档/markdown 编辑（无 LS 的文件类型会拒写）；不需要理解代码语义的机械文本替换（用宿主 edit/行级工具）；只想列目录或按文件名找文件（用宿主 glob/list）；跑构建/测试套件等非语义操作（用宿主 bash 或项目命令）。
---

# serena-cli 使用纪律

二进制：`serena-cli`（已在 PATH 直接用；未装见 README「Install」——GitHub Release 下载或源码构建）。**command not found 不是"不支持"：先 `which`/`Get-Command serena-cli` 定位实际安装路径，绝对路径调用重试——绝对路径也失败才算环境不可用。**核心原则：按名寻址，先结构后细节，禁整读文件；大文件（>500 行）读写前优先 serena-cli 而非宿主 read/grep。

实测对照（真实字符数，同命令同数字可复测）：读大文件里的一个函数 260 tok vs 传统 96,615 tok；改函数体 64 vs 223；跨文件 rename 21 vs 225。**口径提醒**：这是输出 token 对照——固定开销（系统提示词/会话历史）不计入，实际账单节省低于该比例；测量账本散见 `local/audit-*`、`local/bench-*`。

## 黄金路径（覆盖 90% 场景）

```
1. serena-cli overview <file>                    # 顶层符号列表；禁 read 整文件
2. serena-cli edit-context <file> <symbol>       # 改前一次拿齐 body+callers+doc+tests（符号名也可 --symbol <NAME>）；锚点解析失败时 callers/tests/doc 显式 null + callers_unavailable:"anchor_not_resolved"（不是「没有调用者」）
3. serena-cli symbol-body <file> <symbol>        # 按名取函数体（免行号往返；符号名也可 --symbol <NAME>）
4. serena-cli replace-body <file> <symbol> --with <NEW>   # 换体（写门+hash 对账+原子写）；大替换体/含特殊字符走 `--with-file <PATH>`（CLI 读文件当 --with，与 --with 同给 rc=2；PATH 须 Windows 形如 C:/…，MSYS 形 /c/… 拒收并附指引）
5. serena-cli find-referencing-symbols <file> <line> <col>  # 改前影响面
6. serena-cli diagnostics <file> --wait-gen 1    # 收尾验证（等新一轮诊断）
7. serena-cli undo                               # 改坏了回滚（IDE 级事务 undo）
```

## Gotchas（症状 → 成因 → 处置；先对号入座再动手）

| 症状（你会看到什么） | 真实成因 | 处置 |
|---|---|---|
| 语义类工具（def/hover/refs/edit-context）返空 + warning | 未预热（语义就绪需 30-60s），或 `--direct` 纯冷进程无预热索引（bd serena-rust-9hy1；`--direct` 只适合 overview/read-file/status 等轻量读类） | 多命令任务先 `warm`（免冷启动 ~5s）+ `wait-ready --stage semantic` 阻塞等（超时/空结果自带降级指引）；语义查询去掉 `--direct` 走默认 daemon，别误判"语义层坏了" |
| hover 就绪后 def/refs 仍返空 | def 语义解析层与 hover 类型层不同层，存在空窗（bd y3c1） | 紧接要跑 def/refs 的改用 `wait-ready --stage def` |
| `call-hierarchy` 冷会话返空 | 深度语义依赖全量索引热身（分钟级） | 改用 `refs` 拼接；`repo-map` 主源 documentSymbol + 文本兜底，冷会话可用（bd serena-rust-fj17） |
| hover 返回裸 null | 无 warning = LS 已就绪、该位置确无符号信息；带 warning = 未就绪/降级 | 先读 warning/hint 再下结论；带 warning 先 wait-ready |
| 写命令对 .txt 等拒写 rc=2 `BAD_ARGS` | 无任何 LS 覆盖的类型报 `no language server covers .<ext>: <file> — use ordinary file tools (read/edit/write) for this file type`（不推荐 `--lang`）；已登记无 adapter（如 `.m`）报 `registered but no adapter for <lang>` + `ls-use` 指引 | 纯文本用普通文件工具；确属代码可加 `--lang <lang>` 覆盖探测 |
| `json.loads(stdout)` 炸在 `[warn]` | 把 stderr `2>&1` 合并进了 stdout——工具调用类命令 stdout 本是纯 JSON 单流，`[warn]`/`[hint]`/`[error]` 全走 stderr | 直接 `json.loads(stdout)` 即可；已合并两流时按**行首 `{`** 切（`ls-use`/`ls-list` 的 `warning: ... [servers.x] ...` 警告行不含 `{`，不会被误当 JSON） |
| CRLF 文件拼接写回后行尾变了 | `line_endings` 为 `crlf/mixed` 时 content 已归一为 LF，而 hash 按原字节算 | 慎用拼接写回，走行级三件套或带 hash 的整写 |

## 纪律（违者返工）

**反盲扫（找东西之前）：**
- **点名了就直接打**：任务给了文件/符号/命令名，第一步就是它（`overview <file>` / `find-symbol <name>` / 直接跑命令），不要先 `list-dir` / `find-file` 试一圈。
- **路径从持有它的文件解析**：import / 配置 / 报错信息里的路径以那个文件为基准解析，不要用 cwd 拼、也不要凭文件名猜目录。
- **禁扫 `/`、`~`、项目祖先目录**：找不到就报"未定位"并说明试过什么；`search --path <目录>` 指到具体子树（越出项目根 rc=2 拒绝，禁静默空结果），`find-file` 限深 5，别无限扩大搜索半径。

**检索与阅读：**
- **行号一律 1-based 含端**——传 0 是用法错误；入参与出站统一 1-based（overview/symbol-tree/hover 的 `range`/`selectionRange` 也是 1-based，可直接互喂 refs/replace-body，零换算；`tools-schema` 以 `input_line_base`/`output_line_base` 显式声明）；`--max-tokens ≥ 1`（0 在参数层拒，rc=2——旧版会静默吐空集）。
- **跨命令零适配互喂**：文件标识主键 = 相对项目根 POSIX 路径（`file` 字段，无 `file://`/盘符绝对路径出站）；符号种类 = LSP PascalCase 单一词表（`Function`/`Method`/`Struct`…）；`call-hierarchy`/`type-hierarchy` 的 `--item` 直接回喂 prepare 输出（自动 1→0 还原）——任意命令的输出位置/kind/file 可直接喂另一命令。
- **截断 ≠ 全文**：`truncated:true`（read-file 截 content / search·find-file 等集合响应超限）或 repo-map 的 `raw_count` 都意味着只看到一部分，禁据此断言"文件里没有 X"；续读照抄——read-file 用 `--start <end_line+1>`（`end_line` 已刷新到截断末行），search 用 `--skip <N>` 翻页，repo-map 要全量改走 `symbol-tree` 或逐文件 `overview`。
- **repo-map 是热度 top-N 视图（非全量）**：`truncated` = 本工具 top_n 裁剪；`input_complete:false` = 上游 symbol-tree 输入不完整（错误/缺字段/文本兜底）——**不得当全量依据**；`files_scanned`/`files_failed`/`errors`/`input_total` 透传可对账，全量改走 `symbol-tree`。
- **read-file `--max-tokens <N>` 截 content 字段**（子命令私有，全局 `--max-tokens` 不冲突亦不生效）：content 超 `N*4-32` 字节按整行砍、半行直接丢，响应附 `truncated:true` + `total_bytes`（整文件字节，始终填）+ `total_tokens`（整文件估算，未给 `--max-tokens` 时为 `null`）；hash 仍按整文件算（行级三件套 `expected_hash` 契约不动）；`end_line < start_line`（含 `end_line:0`）= 首行就放不下、0 行被返回（输入参数仍须 ≥1，此输出形态属正常）；适用场景：先看大文件头几十行再决定要不要全文。
- **检索类空结果先复核再下结论**：`search` / `find-file` / `list-dir` 返回空集时按序排除三种假空——①被 `.gitignore` 挡了（加 `--no-ignore` 复核，`.git/` 与构建产物仍排除；search 默认尊重 .gitignore，被忽略的测量/脚本不进结果）②被 search 的 `--exclude <GLOB>` 挡了（可多次）③语义类工具未就绪（warning 有降级提示就先 wait-ready）；三排除后仍空才是"确实没有"，空结果不写进结论除非复核过。
- **`--symbol <NAME>`** 三命令通用符号名直查：find-referencing-code-snippets / symbol-body / edit-context（后两者的位置第二参保留兼容，二选一）。**读路径多候选按 disclose**：命中多个同名时返回 `warning` + `candidates`（同写路径结构，1-based），取首个继续——`symbol-body` 多候选响应为 `{items, warning, candidates}` 对象（唯一命中仍是裸字符串）；写路径仍 `strict`（多候选拒写 `AMBIGUOUS_SYMBOL`）。
- **`--lang <lang>`** 显式指定语言当扩展名有歧义（如 .ts 项目里的 .js）。

**等待与重试：**
- **禁自建轮询**：等就绪只用 `wait-ready --stage <档> --wait-until-ready` 阻塞等，**不要**写 `while`/`sleep` 循环反复打 `status` / `wait-ready`（探针每次 15s 封顶，循环只会把超时叠成假故障）。
- **`wait-ready` 超时别原样重试**：`{"ready":false,"reason":"probe_timeout"}`（exit 4）两种成因——①真未就绪（再等一轮）②**探针文件是孤儿**（不在 mod 树 / 不在 workspace）；连续 3 次超时按 ② 处理，换接线文件或查 mod 声明，别无限等。
- **重试带同一 `--invocation-id`**：失败响应必带 `invocation_id`（全局旗 `--invocation-id <ID>` 可显式指定，缺省自动生成 UUID）；重试时**复用响应里那个 id**——账本 `invocations.jsonl` 按 id 记出现次数，`retry_count` 才会增长，重试风暴才在遥测里可观测；每次新生成 id = 账本里多一条互不相干的独立调用（retryable 错误的 `hint` 会写明该用哪个 id 重试）。

**编辑（锚点来自读过的地方）：**
- **锚点必须来自本会话实际读到的输出**——`--expected-hash <hash>`（来自最近 read-file/编辑返回）只防并发覆盖（盘上内容仍是读到的那版），**不防盲改**：行级三件套（replace-lines / insert-at-line / delete-lines）、`replace-body`、`fuzzy-edit` 的锚点禁凭记忆或上一次会话的行号写；锚点区间被 `truncated:true` 截断过，先按 `end_line+1` 续读再改。
- **写前干跑**：写类命令加全局 `--dry-run` → 完整定位/校验但不落盘，返 `dry_run:true + applied:false + would_apply:true + would_write[{file,patch}]`（unified diff，无全文 token 炸弹）；`applied:true` 只在真写时出现。
- 大改/不确定结果 → 改完跑 `undo` 验证能回滚再继续；`undo --list` 看栈。rename 改多文件 = 一个事务，undo 一次全回滚。

**ls-use / daemon 管理：**
- **ls-use 已知语言**（如 `ls-use python <bin>`）按二进制名智能匹配内置 server：唯一命中自动选（回显生效 id + 启动命令形态）；零/多命中拒改并列候选——想继承某内置条目请显式点名 server id（如 `ls-use jedi <bin>`）。注册条目重启 daemon 后**接管该语言会话启动**（T2 适配器让位，bd 9z0x）；doctor/ls-list 同步反映注册态。
- **`install` / `ls-use` 可加 `--restart-daemon`**：命令成功后自动 `stop-all`（注册/安装即时生效）；默认不重启，只给 `[hint][DAEMON_RESTART]` 提醒手动收尾。

**零和预算**：新增条目必须指名它替换/合并了哪条既有条目，否则文件只会越长越臃肿；单条纪律 ≤3 行；文件硬上限 160 行，超限先合并旧条再加新条。

## 命令速查（67 个功能子命令；按类；`--help` 所列行含 help 元命令，不计入）

| 类 | 命令 |
|---|---|
| 读/导航(7) | overview · symbol-tree · read-file(1-based 含端，回传 hash+line_endings+total_bytes+truncated+total_tokens+clamped；`--start/--end` 为 `--start-line/--end-line` 短别名；`--max-tokens <N>` 截 content) · list-dir · find-file(`--hidden`/`--no-ignore`/`--type <EXT>` 可重复 OR) · search(--exclude <GLOB> 可多次；默认尊重 .gitignore，`--no-ignore` 逃生；`--path` 可重复多值混合并集、`--skip N` 分页) · hover |
| 符号(8) | find-symbol（`--lang` 指定仅查该单 LS；不指定按项目语言证据选 LS，无证据 `BAD_ARGS` 要求 `--lang`） · symbol-body · def · refs(1-based 位置参；angular 双服务器下 .ts 引用为 ng+主会话并集，含模板侧 .html 命中) · find-implementations · find-referencing-symbols · find-referencing-code-snippets（零引用按**语义零引用**（除定义行自身）判：`refs_excluding_self_empty:true` 且语义已就绪 → 附 `degraded:"semantic-only"` + warning；语义未就绪 → `semantic-pending`；响应附 `raw_hits_empty`/`refs_excluding_self_empty`/`refs_excluding_self_count` 三参照物字段；非空不附——**零引用≠零出现**（孤儿文件不在语义图内），用 `search` 文本层复核） · containing-symbol |
| 上下文聚合(4) | edit-context(改前必备) · repo-map(全 project 按文件顶层符号清单，LS 免热身) · defining-symbol · signature-help |
| 诊断(2) | diagnostics(--wait-gen N；N=0 立即返回当前快照——暖会话毫秒级，冷启动首次拉取仍需 LS 往返) · workspace-diagnostic(LS 不支持时指路逐文件 diagnostics) |
| 编辑(12) | replace-body · replace-text-in-symbol · insert-text-{before,after}-symbol · delete-text-in-symbol（**裸符号名命中同名多候选 → 拒写 `AMBIGUOUS_SYMBOL` rc=2 并回候选清单——绝不静默取首个；同名时按回传 candidates 的 1-based 坐标加 `--line/--col` 消歧重放**） · fuzzy-edit(`<FILE> <OLD> [NEW]` 位置参——`--old/--new` 旗标不存在，rc=2；NEW 缺省=删除 OLD：内容寻址唯一命中替换，空白/缩进模糊+基座对齐重缩进；多命中拒改回行:列清单、零命中回相似度近邻、`--replace-all` 全替换+计数；NEW 尾部 `\n` 会在替换点后产生空行——omp edit 同语义非 bug；dry-run/undo/diff 全支持) · insert-at-line · replace-lines · delete-lines(start>end 报「顺序错」非「越界」) · rename-symbol(跨文件自动同步；语义未就绪窗口 -32602 改判 LS_NOT_READY retryable rc=5 带 wait-ready 指引；**语义已就绪仍拒 = 位置不可 resolve → BAD_ARGS rc=2 不重试**，别再等就绪；改名后 `string_literal_hits` 列文本层残留——孤儿文件（未被 mod 声明）的引用不在语义图内) · safe-delete-symbol(有引用拒删) · create-text-file |
| undo/redo(2) | undo(--steps N / --list；空栈返 nothing_to_undo:true，rc=0 非报错；`--steps` 弹出方向 newest-first（取 N 最大 active 事务）；--list 回显 stack_limits、evicted_count 与 `redo_branch_cleared_at` / `evictions[].reason`(age\|count\|bytes\|cleared-by-new-write) 解释 tx 号缺口) · redo(--steps N；重放方向 oldest-undone-first（事务时间正序，取 N 最小 undone——最后 undo 的先重放）) —— 事务级：一次写=一事务（rename 多文件仍一事务）；事务号单调递增不复用（是事务 id 非位置，故可不连续）；新写入清空 redo 链；新建文件 undo 即删；文件被外部改过则拒绝(WRITE_CONFLICT)；栈 20 步/200MB/30 天，重启升级不丢 |
| recipe 工作流(4) | `test <target> [name]`(cargo/npm 双后端跑测试+解析失败清单) · `diff [txn-id] [--patch]`(写事务写前写后对照，--patch 出 unified hunk) · `find-test <sym>`(也收 `--symbol <NAME>`，与 symbol-body 同形) · `recipe <name> [args]`(8 工作流编排，见下) |
| 补全/长尾(13) | completion · code-action · format · format-range · inlay-hint · folding-range · document-highlight · semantic-tokens · code-lens · call-hierarchy · type-hierarchy · moniker · document-link |
| 管理(15) | status · project-info · change-history(--symbol 走 git -L 符号级) · warm · wait-ready(--stage symbol\|semantic\|def\|indexing；RA 真就绪=Indexing progress end；`--wait-until-ready` 同步阻塞到就绪免调用方轮询；就绪出口打 stdout JSON 带 `covers`（本档覆盖工具族）+ `not_covered`（未覆盖族 + `--stage` 指引，如 semantic 档不含 find-symbol/overview，用 `--stage symbol`）——**就绪≠全部工具族可用**，按 covers 判断；语义/def 档探针每次 15s 封顶，连续 3 次超时或到总上限 → `{"ready":false,"reason":"probe_timeout"}` exit 4——文件可能是孤儿（不在 mod 树），换接线文件或查 mod 声明) · stop-all(等端口释放 ≤5s 再返回，restart 无碰撞惩罚) · install <lang> · uninstall <lang> · ls-use <lang\|id> <path> · ls-list · ls-remove <id> · doctor · shell(JSONL 长连接；`{"id":N,"cmd":"__schema__"}` 返回工具自省 JSON) · lint-shell · tools-schema(67 工具自省导出，宿主原生注册免手写映射表) |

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

CLI 故意把诊断信息（`[hint]`/`[warn]`/`[error]`/lazy-spawn 进度）走 stderr——避免污染 stdout JSON 通道（agent 只看 stdout，成功失败都是单流 JSON）。**工具成功载荷的 `warning` 字段只在 stdout（机器通道），CLI 不再向 stderr 同文复述**；stderr 只剩 `[hint]`/`[error]`/usage/lazy-spawn 进度/注册表加载告警（`external-servers.toml` 的 `warning:` 行，每配置一次——状态文件 `%APPDATA%\\serena\\external-servers.warn-state` 去重，配置变后重提示）。但 stderr 非空会触发 PowerShell `$LASTEXITCODE=1`（`NativeCommandError`），orchestrator 据此可能误判失败：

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

**写门消费诊断（当前实现，单一事实源 `WRITE_GATE_PREDICATE`）**：符号结构写（replace-body / replace-text-in-symbol / insert-text-{before,after}-symbol / delete-text-in-symbol / safe-delete-symbol）写前基线诊断**已确认**（pending:false）含 error → 拒写 `BAD_ARGS` reason=`file_already_broken`（修复出路：行级三件套 replace-lines/insert-at-line/delete-lines、undo、diagnostics；基线 pending 或降级不拒写）；行级三件套与 rename-symbol 不设写前闸。写类响应附 `diagnostics_errors_new`（本次写入**新引入** error 数，只计数不拒写）——>0 立即修复，别继续叠加改动。
**写类响应 additive 披露**：`scope`（`in_compile_scope` / `out_of_scope:gitignored` / `out_of_scope:orphan` / `out_of_scope:artifact` / `unknown`——范围外文件照写但显式标出）、`diag_gate`（`verified` | `skipped_no_evidence`）、`diag_wait_ms`、`diag_wait_reason`（`confirmed` / `pull_fallback` / `baseline_timeout` / `push_window_timeout` / `out_of_scope` / `no_diagnostic_provider` / `no_push_evidence` / `dry_run` / `no_change`）。等待预算按能否拿到诊断自适应：范围外 / LS 无 diagnosticProvider / 无推送证据 → 短窗（~0.5s）；编译范围内且诊断可达保持既有 5s 确认语义。范围外/诊断未达时不要以 `pending:true` 空 items 当无错。

## 验证与声称

- **验证范围取最小**：改一个文件就用 `diagnostics <file> --wait-gen 1`（单文件），不要顺手 `workspace-diagnostic` 全仓或跑全量测试——全量留给收尾门禁。
- **先证据后断言**：只写你实际跑过的命令与实际输出；禁用"应该没问题 / 看起来好了 / 大概通过"；没跑的写"未验证 + 下一步该跑什么"。`pending:true` 时 items 空 ≠ 无错（快照可能陈旧，见错误契约）——复核后才能说干净。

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
