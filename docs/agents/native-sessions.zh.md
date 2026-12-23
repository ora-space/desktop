# 本地会话

[English](native-sessions.md) | 中文

Ora 可以集中展示 Claude Code、OpenCode、Pi Agent 与 CodeAgentCLI 在本机留下的全部对话，包括从未在 Ora 里启动过的。这个视图保持只读：Ora 不写入 Agent 的文件，不为读取而启动 Agent 进程，也不把原生会话收编为 Ora 会话。用户可以格式化阅读完整对话，并一键复制在原 Agent CLI 里继续对话的命令——由 Ora 自己创建的会话除外（见下文）。

四个 Agent 均已在真机验证后纳入；CodeAgentCLI 的存储布局与恢复命令于 CodeAgentCLI `1.2615.02.05`（Windows）实测核实（circus#1726）。后续 Agent 按同一开放契约加入，前端无需改动。

它与[会话历史](session-history.zh.md)不同：后者是 Ora 自己记录的对话。原生会话以 `(harness, nativeSessionId)` 标识；其中 `harness` 采用开放稳定字符串 ID（`"claude_code"`、`"opencode"`、`"pi"`、`"codeagentcli"` 及未来的 `"codex"` 等），并由后端返回动态描述符清单，新增 Agent 时前端筛选器无需硬编码改动。

## 数据从哪里来

每个 Agent 拥有自己的存储，Ora 按与各自 CLI 一致的优先级解析：

| Agent        | 位置                                                                                                     | 格式                                                                                                                                                                                                                                                                                        |
| ------------ | -------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code  | `$CLAUDE_CONFIG_DIR`，否则 `~/.claude`，其下 `projects/<encoded-cwd>/<session-uuid>.jsonl`               | 只追加 JSONL；子代理转录在同级 `<session-uuid>/subagents/agent-<id>.jsonl` 目录                                                                                                                                                                                                             |
| OpenCode     | `$OPENCODE_DB`，否则 `$XDG_DATA_HOME/opencode/opencode.db`（全平台遵循 XDG，包括 Windows）               | WAL 模式 SQLite；1.x 为 `session`/`message`/`part`，2.x 为 `session_v2`/`session_message`                                                                                                                                                                                                   |
| Pi Agent     | `$PI_CODING_AGENT_SESSION_DIR`，否则 `$PI_CODING_AGENT_DIR/sessions`，否则 `~/.pi/agent/sessions/<cwd>/` | 树状 v3 JSONL（`id`/`parentId`）；默认沿最新活跃叶子回溯主分支展示并统计总分支数                                                                                                                                                                                                            |
| CodeAgentCLI | `$CODEAGENT3_CONFIG_DIR`，否则 `~/.cac`，其下 `projects/<encoded-cwd>/<session-uuid>.jsonl`              | 只追加 JSONL；子代理转录在同级 `<session-uuid>/subagents/agent-<agentId>.jsonl`（每个转录旁的 `.meta.json` 旁车用其 `description` 作为子代理展示标签，分组仍按文件 stem）；超大工具输出外溢到 `<session-uuid>/tool-results/`，记录内保留指针与前 2KB 预览，阅读器原样渲染预览、不读外溢文件 |

存储在每次请求时重新发现，运行期间新安装的 Agent 不必重启即可出现。列表接口返回 `harnesses[]` 元数据（名称、本次返回的会话数、可用状态 `available` / `not_installed` / `unsupported_layout` / `read_failed`，以及截断原因 `truncationReason`：`none` 表示列表完整，`session_cap` 表示条数上限丢弃了更旧会话，`scan_budget` 表示单次扫描预算耗尽、剩余文件未扫描），供侧栏下拉筛选器动态渲染。

## 不打扰 Agent 的读取方式

- **Claude Code、Pi Agent 与 CodeAgentCLI JSONL** 逐行读取，跳过末尾尚未写完的半行。CodeAgentCLI 的目录名是工作目录的有损转义，不解码：权威 `cwd` 取自记录本身；同一 assistant `message.id` 的流式块合并为一条消息，用量取每个 `message.id` 的末块（真机首块用量为 0）。Claude Code 与 CodeAgentCLI 会话可以由主文件和子代理文件组成：每个文件各自保留 64 MiB 尾窗，单次转录读取另受 128 MiB 会话总预算约束。主文件固定优先（至多 64 MiB），其余子代理按源文件 mtime 倒序（同 mtime 按路径升序，mtime 不可用按 Unix epoch）依次纳入，预算耗尽时只整份丢弃更旧的子代理；mtime 最新的超大子代理只截取尾部窗口而不会整份丢弃。任一纳入文件被窗口化、读取期间并发追加耗尽剩余预算或任一子代理被丢弃时报告 `truncated: true`，恰好到达文件末尾且等于上限不标截断；被预算丢弃的旧子代理仍进入 `generation` 指纹。CodeAgentCLI 的 `.meta.json` 子代理显示标签每次按既有有界只读规则从当前旁车重新读取（不可用时回退文件 stem），不随解析结果缓存。
- **JSONL 转录缓存**：宿主原生会话读取器持有 Claude Code、CodeAgentCLI 与 Pi Agent 整份解析结果的内存缓存，键为 harness、存储根路径、会话 id 与解析上限。条目按读取的源窗口字节计费（总上限 128 MiB，LRU 淘汰，恰好等于上限不淘汰），自最后命中或写入起空闲 30 秒、自写入起绝对 120 秒主动过期（命中只刷新空闲计时），由读取器生命周期持有的任务每 5 秒清扫（退出时停止并清空）。命中前要求当前读前 `(路径, 长度, mtime)` 候选列表（含被预算丢弃的子代理）逐项等于记录值，且本次预算纳入的文件仍可只读打开；解析结束后复核候选列表不一致则不入缓存。同一会话键并发未命中合并为一次解析，解析失败不缓存，命中返回的条目、用量、跳过计数、`truncated` 与 `generation` 与无缓存读取一致。
- **OpenCode SQLite** 在无 WAL 或 WAL 为 0 字节时以 `immutable=1` 打开，不取锁、不生成 `-shm`；存在非空 WAL 时把库与 WAL 拷贝到当前用户应用缓存目录下 Ora 专属的 `native-session-snapshots/` 子树读取。目录权限 0700、文件权限 0600（Windows 仅当前用户），复制后显式重置（`fs::copy` 会保留源文件权限）。快照仅在同进程内按源库路径与完整源指纹（含 DB 与 WAL 修改时间）完全相等时复用，受 256 MiB / 4 份上限与 LRU、空闲 15 秒 + 绝对 60 秒主动过期约束（命中不延长绝对上限，5 秒周期清扫），在指纹失效、WAL 消失或变为 0 字节、淘汰、过期与正常退出时删除；在途连接共享所有权，最后一个连接关闭后再删除。每个进程在隐藏初始化容器中持有进程整个生命周期的 OS 独占存活锁，再把实例目录原子发布到清扫范围；下次启动只清扫能取得锁的已发布实例残留，跳过存活、初始化、链接与无法识别的条目，清理失败只告警、不阻断启动与读取。

## Ora 自己创建的会话

Desktop 本机启动 Claude Code、OpenCode 时不隔离它们的数据目录，Ora 会话里创建的原生会话与终端会话写进同一存储。浏览器用 Ora 的绑定事实区分两者：每个 Ora 会话的当前绑定加上绑定历史段（含轮换后被替换的旧 id），按同一 harness 与原生会话 id 匹配；绝不以工作目录形状作为归属依据。

- Ora 创建的会话保留在列表中并显示 **Ora** 徽章，不隐藏。
- 它们**没有恢复命令**：后端拒绝为其生成，阅读器改为提示到对应 Ora 会话中继续。在终端里恢复这类会话会与 Ora 双写同一会话。
- 归属按**完整来源派生 agent 引用**登记匹配（`official/ora-space.claude`、`official/ora-space.opencode`）；其他来源的同名插件是不同插件，绝不按裸名匹配。绑定历史采用流式逐行投影（跳过 `Update` 对话正文）与进程内 `(path, len, mtime)` 只读缓存，受 1 MiB 单行缓冲、8 MiB 匹配绑定记录总量与 1 GiB 异常文件保护上限约束；超长非绑定行在常量内存内校验（UTF-8、对象开头、嵌套与顶层 token 有界），违反即失败关闭。绑定历史无法完整读取（缺失、为空、损坏或触发上述上限）时，未匹配会话标注**归属未确认**（`origin: "unknown"`，绝不标 "external"），所有恢复命令一律拒绝，直到归属可核验。未登记 agent 的绑定只封锁 id 等于其会话 id 的原生会话，其余会话不受影响。

CodeAgentCLI 目前按整个 harness **失败关闭**：官方 CodeAgent 插件（`official/ora-space.codeagent`）在非部门托管安装下会把 Ora 创建的会话写进同一个 `~/.cac/projects` 存储，而它的 ACP 会话 id 与存储文件 id 是否等价尚未真机核验。在核验完成并登记映射（circus#1967）之前，codeagentcli 的会话凡不能证明由 Ora 创建，一律标注**归属未确认**（`origin: "unknown"`，绝不标 "external"），后端一律拒绝为该 harness 生成恢复命令，避免与 Ora 双写。

## 资源硬上限

浏览本机历史有界；超限按声明的方式显式降级，而不是无界读取：

| 资源                            | 上限                        | 降级方式                                                                                                 |
| ------------------------------- | --------------------------- | -------------------------------------------------------------------------------------------------------- |
| 单 harness 列表条数             | 2000 条，按最近活动倒序     | 丢弃更旧条目；描述符 `truncationReason: "session_cap"`；侧栏提示                                         |
| 单个 JSONL 文件的列表元数据扫描 | 8 MiB（头尾各 4 MiB 窗口）  | 身份取头窗口（`cwd` 可回退尾窗口）、最近活动取尾窗口；计数与用量为下界（`statsTruncated`，显示「至少」） |
| 单 harness 单次列表总扫描       | 256 MiB，按文件修改时间倒序 | 预算耗尽停止扫描剩余文件；描述符 `truncationReason: "scan_budget"`；侧栏提示                             |
| 单个 JSONL 转录读取字节         | 每文件 64 MiB；多文件会话 128 MiB | 单文件尾窗 + 128 MiB 会话总预算（主文件优先，子代理按 mtime 从新到旧）；被窗口化、被丢弃或超预算（含读取期间并发追加耗尽剩余预算）时 `truncated: true`（恰好到达文件末尾且等于上限不标截断）；阅读器提示 |
| JSONL 转录缓存                  | 128 MiB 源字节，空闲 30 秒 / 绝对 120 秒 | LRU 淘汰；5 秒主动清扫；命中前校验候选列表与可读性；退出清空；仅在读前候选列表完全一致时复用 |
| SQLite 快照复制（主库+WAL）     | 合计 256 MiB                | 不复制、不打开；该 harness 状态 `read_failed`                                                            |
| SQLite 快照缓存                 | 复制字节 256 MiB / 4 份，空闲 15 秒 / 绝对 60 秒 | LRU 淘汰；5 秒主动清扫；指纹失效、淘汰、过期、正常退出与下次启动清扫已终止实例时删除；在途连接延后删除 |
| 单页转录条数                    | 500 条（默认 200）          | 超限请求直接拒绝                                                                                         |

完整历史始终归外部 Agent 所有；超出上限的部分请用其原生 CLI 查阅。

每一种降级都点名受影响的 Agent，而不是静默降级。列表按原因分别提示：`session_cap`（2000 条上限丢弃了更旧会话）与 `scan_budget`（256 MiB 扫描预算耗尽、剩余文件未扫描）；存储读取失败（`read_failed`）与目录格式暂不支持（`unsupported_layout`）也各有独立提示。这些提示都不暗示可以在 Ora 内搜索找回被丢弃的内容：被丢弃的条目与未扫描的文件只能在原 Agent CLI 里查看。

## 界面与格式化呈现

- **两栏布局**：进入「本地会话」后，可拖拽宽度的左侧边栏直接切换为虚拟滚动的本地会话列表（按今天 / 昨天 / 近 7 天 / 更早分组，支持搜索、Agent 多选筛选、项目筛选及默认隐藏 0 消息空会话），右侧全宽用于阅读对话。
- **对齐主聊天页的阅读体验**：用户提问与助手正文均走 `MarkdownDocument`（GFM + Shiki 高亮）；自动折叠 OpenCode/Claude 等注入在用户消息前的 XML 上下文块（如 `<available_skills>`、`<system-reminder>`）；连续的思考与已配对的工具调用归并为折叠式活动时间线，文件编辑工具直接渲染彩色行级 Diff，终端命令用命令块展示。子代理块按稳定的转录文件 stem（`agent-<agentId>`）分组，展示标签优先取 `.meta.json` 的 `description`，旁车缺失或不可读时回退该 stem。图片只渲染会话记录内嵌的数据（可点击预览）；其他来源一律显示占位（`title` 保留原始 URL）、不发起请求（主 WebView 未配置 CSP）。链接只放行 `http:`、`https:`、`mailto:`，其余协议剥离 `href` 且不留下空属性，避免点击落回当前页。
- **Diff 与工具输出有界**：文件编辑复用 Ora 主聊天同一个 `DiffView`，在跑同步行级 Diff 之前先对输入施加 800 行 / 100,000 字符上限，超限则显示「变更过大」的显式提示而不冻结界面；这个上限同样作用于 Ora 主聊天的工具调用块，不只作用于本地会话。超限时仍能看到写了什么：修改前、修改后两侧各渲染一段有界原文预览（前 200 行 / 20,000 字符，切片时不拆分整段字符串），并各带一个复制按钮用于按需取得该侧的完整内容，超限写入不会退化成只有一句提示。工具与命令输出以及普通工具的原始输入默认折叠在有界块内（先显示前 400 行 / 64,000 字符），并提供「展开全部输出」的显式入口。
- **带代际标记的分页**：转录按页加载，每页都带 `generation` 代际标记（Claude Code 与 CodeAgentCLI 主文件与子代理文件指纹、Pi 文件指纹加当前活跃叶子 id、OpenCode 会话级指纹）。后续页的代际与第 1 页不一致时，阅读器丢弃已读各页、重置回第 1 页，并提示「分页期间该会话在后台发生了更新」；该提示只对应触发重置的那次漂移，切换会话或重新打开该会话后不会再重复出现。

## 在原 Agent 里继续

对非 Ora 创建的会话，继续会话命令由后端按目标 Shell 转义组装：`claude --resume <id>`、`opencode --session <id>` 或 `pi --session <id>`，前置工作目录切换。顶栏主按钮一键复制当前系统 Shell 命令，旁侧下拉可预览完整命令并在 PowerShell 与 Bash/Zsh 间切换。CodeAgentCLI 的恢复形式为 `codeagent --sessions <id>`（真机核实；它在会话原工作目录直接恢复，在其他目录执行会交互式询问是否切换目录，因此命令始终前置目录切换），但在归属映射核验登记之前，后端拒绝为该 harness 生成命令（见上文失败关闭）。

请求只带会话与目标 Shell。工作目录由后端从该 Agent 对这条会话的原生记录中读取，绝不取自调用方；目录为空或含控制字符时拒绝生成。会话 id 必须是纯标识 token（任何可能被 Shell 或 Agent CLI 当作语法的字符都不行，包括开头的 `-`）。POSIX 形式为 `cd -- '<dir>' && …`（`--` 保证以 `-` 开头的目录仍是路径；反斜杠按 POSIX 文件名原样保留）；PowerShell 形式为 `Set-Location -LiteralPath '<dir>' -ErrorAction Stop; …`，并把 PowerShell 识别为单引号的全部字符——`'` 与弯引号 `‘ ’ ‚ ‛`——逐一翻倍，因此 `Bob’s project` 这样的目录能原样还原，名字里的任何字符都无法结束引号串。`-ErrorAction Stop` 让目录被移走或删除时成为终止错误，后面的 Agent 命令不会在 Shell 当前目录里照常启动。

恢复命令按需获取——打开命令预览、切换 Shell 或点击复制时才请求，仅仅选中会话不会请求，被拒绝的请求也不重试。后端拒绝时（`invalid_request`：会话可能由 Ora 创建、归属未确认或记录的工作目录不可用；`native_session_unsupported_layout`：该 Agent 的本地会话目录格式暂不支持；`native_session_not_found`：原 Agent 存储中已找不到该会话；以及其他 typed 错误），阅读器就地显示原因，并同时禁用复制与预览。Ora 创建的会话与归属未确认的会话根本不发起请求。

侧栏的刷新会重读列表，并把当前打开的转录重置回第 1 页，因为 Agent 文件在 Ora 的事件流之外变化；同一轮里缓存的恢复命令一并清掉，避免用陈旧的归属或目录事实继续服务。

## 范围

只读。Ora 不删除、重命名或修改原生会话，不在 Ora 内部接续，也不做跨 Agent 接续转换。

实现：[`ora-session-store`](../../crates/session-store/README.md) 读取存储；`crates/backend/src/native_session.rs` 映射至 `crates/contracts/src/native_session.rs` 并从会话仓库证明归属；`packages/app-shell` 的 `native-sessions` 功能提供侧栏列表与详情阅读器。
