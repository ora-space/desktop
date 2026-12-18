# 工作流

[English](workflows.md) | 中文

工作流是一张可编辑的 Agent 编排图，由一个可编辑的草稿和若干不可变的发布快照组成。定义归 `crates/application/src/workflow` 所有，由 `ora-db` 持久化，在 `packages/app-shell/src/features/workflow-editor` 中编辑。执行快照见[工作流运行](workflow-runs.zh.md)；Loop 和 Iteration 容器见[循环与迭代](loops-and-iterations.zh.md)。

## 定义与版本

`Workflow`（`workflows`）保存稳定的身份：名称、发布快照指针和审计字段。`WorkflowSnapshot`（`workflow_snapshots`）拥有带版本的 React Flow 图。读模型让列表不带图数据，工作流库按最新创建在前排序。

- 每个工作流恰好有一个草稿快照，与工作流一起创建。草稿是一个工作区：`updateDraft` 原地修改它的图，不新建行。
- **发布**把草稿复制成一个新的不可变快照，并总是激活它（`workflows.published_snapshot_id`），让它成为之后的运行使用的版本。发布快照的 `updated_at` 保持 `NULL`。
- **回滚**把某个历史快照的图复制进草稿，不改变发布指针。
- **激活**把发布指针切到另一个快照，并把它的图同步进草稿。
- **删除快照**删除一个发布快照，但拒绝删除草稿、当前激活的版本以及任何被活跃运行引用的快照（`SnapshotInUse`）。如果活跃运行冻结了某个工作流的快照，删除这个工作流会被拒绝（`ActiveRuns`）；否则删除会软删除工作流及其快照。
- **复制**从源工作流当前的草稿创建一个新的身份和草稿，不带发布快照、激活指针或运行。

版本是字符串。草稿使用保留的 `"draft"`。发布版本由用户提供（非空、最多 128 字节、单个 URL 路径片段、不能是 `.` 或 `..`），或由应用时钟派生为 `v{timestamp_millis}`，同一毫秒冲突时加数字后缀。一个部分唯一索引防止同一工作流出现重复的可见版本，所以已删除的版本名可以复用。

操作：`createWorkflow`、`getWorkflow`、`listWorkflows`、`updateWorkflow`（改名）、`deleteWorkflow`、`getDraft`、`updateDraft`、`publishWorkflow`、`rollbackWorkflow`、`activateWorkflow`、`listVersions`、`getVersion`、`getWorkflowSnapshot`、`deleteSnapshot` 和 `analyzeWorkflow`。文件通过原生命令 `write_workflow_export` 和 `read_workflow_import` 交换；打包的工作流以[工作流包](../plugins/workflow-packages.zh.md)的形式到来。

## 图存储

`graph` 列保存完整的 React Flow 文档。保存草稿时把它作为不透明字符串存下，所以未完成的画布也可以保存。发布时在从入口可达的子图上运行与创建运行相同的可执行图解析（见[运行引擎](../../crates/application/src/workflow_run/engine/README.md)）：可达节点的配置被解析器拒绝时，发布以 `workflow_run_graph_parse` 失败，不创建快照；不在这条路径上的备用节点可以保持不完整。创建运行时会再次解析冻结的快照。

### 失败分支与版本兼容

在 Agent 或脚本节点上启用「执行失败时走失败分支」，然后连接失败端口。执行成功时走普通出边，执行失败时先按已配置的重试策略重试，重试用尽后走失败端口，节点显示「失败已处理」。取消、重启中断和执行前检测到的错误沿原有规则处理。失败分支可以读取 `errorType`、`errorMessage` 和已采集的脚本系统输出。

保存带失败分支的图会使用 v3 文档封装。回退到旧版时，可以恢复兼容备份，也可以在新版中先移除失败分支，保存并激活兼容版本，再删除其余 v3 版本和引用它们的运行。只要数据库里还有在用的 v3 草稿、发布版本或冻结运行快照，回退会在旧版读取这些图之前被拦住。

### 在编辑器中加载

所有加载路径（草稿加载、版本预览、导出和运行视图）都通过 `@ora/workflow-runtime` 中同一个边界 `parseWorkflowGraphWithReport` 解析：

- 不是可用记录的节点，或 `data.kind` 不在 `WORKFLOW_NODE_KINDS` 中的节点，连同引用它们的边一起被丢弃。编辑器报告数量和种类（"已跳过 1 个本版本无法渲染的节点（router）"）；只读视图静默丢弃。
- 旧的 `prompt` 和 `model` 节点在检查种类之前升级为 `agent`。
- 丢弃只发生在读取时，从不改写存储的字节，所以发布快照保留原样，回滚或重新导入可以找回被跳过的节点。草稿会变，因为下一次自动保存写入的是规范化之后的图。
- 展示用的几何信息在内存中恢复：无效坐标在其作用域内得到确定性的位置，容器边界贴合子节点，不可用的边被省略，缺失或重复的边 id 被替换，无效视口回到原点，循环或悬空的视觉父节点被解除而不改变 `data.containerId`。运行分析仍使用原始的冻结图，所以恢复永远不会掩盖结构错误。
- Agent 配置被安全地投影：缺失或类型不对的值显示为空占位，不会编造执行器或模型。冻结的快照从不被改写。
- 意外的渲染失败被隔离在工作流面板内，面板提供返回操作，侧边栏仍可使用。

`deno run -A scripts/repair_workflow_snapshots.mjs --database <path>` 预览对活跃草稿（没有任何运行或发布版本引用的）的布局修复；`--apply` 在完整备份 SQLite 之后应用修复。发布的快照和被运行引用的快照从不被修改，归属不明确的情况只报告不修改。

## 画布剪贴板

在指针模式下框选，或按住 Shift、Ctrl 或 Cmd 点击，可选中多个节点。通过画布右键菜单或 Ctrl/Cmd+X、Ctrl/Cmd+C、Ctrl/Cmd+V 剪切、复制和粘贴。使用快捷键剪切时，焦点需在画布或节点上。剪切和粘贴各可一步撤销。在文本框内按 Ctrl/Cmd+Z 会撤销文字编辑。画布注释（便签）不参与剪切和复制。

粘贴保留选区的相对布局、内部连线和内部变量引用，并分配新的节点和连线 ID。与工作流其他节点的连线可按需重新连接。选择 Loop 或 Iteration 时会包含其成员，单独复制的成员只能粘贴回原区域。激活历史版本时，如果剪贴板中的选区依赖该工作流中未被一起复制的区域，此选区会失效。剪切会保留 Start 并给出轻提示，粘贴时每个作用域仍保留唯一的 Start。

在同一工作流内粘贴会保留选区外的引用。跨工作流粘贴时，Start 引用会指向目标工作流的 Start，内置系统变量引用也会保留。指向其他选区外节点或自定义全局变量的引用会被清空，即使目标工作流中存在同 ID 的节点或同名变量。运行前，请重新绑定校验提示的空选择器和模板引用。对于可达的 Output 节点，名称非空的绑定必须配有有效的变量选择器（前两段非空），否则发布和创建运行都会以 `workflow_run_graph_parse` 失败；名称为空白且选择器无效的绑定会被跳过，未配置任何有效绑定的 Output 运行时输出空字符串。

## 节点种类

| 种类               | 作用                                                                     |
| ------------------ | ------------------------------------------------------------------------ |
| `start`            | 入口；声明类型化的 Start 输入和默认的运行指令                            |
| `agent`            | 驱动一个 Agent 会话，见[工作流运行](workflow-runs.zh.md#agent-节点)      |
| `script`           | 执行本机 Python、JavaScript、Bash 或 PowerShell 脚本（内联或工作区文件） |
| `condition`        | 基于类型化比较的 IF / ELSE IF / ELSE 分支                                |
| `aggregator`       | 把多个分支输出中第一个已赋值的作为一个变量传出                           |
| `output`           | 构建运行的结果对象；可达的命名绑定必须有有效的变量选择器                 |
| `loop`、`loopExit` | 反馈容器及其显式退出，见[循环与迭代](loops-and-iterations.zh.md)         |
| `iteration`        | 遍历数组的 foreach 容器                                                  |

编辑器目录中还有 `tool`、`junction`、`human` 和 `subflow`。运行引擎不执行它们：可达的这类节点会让发布或运行启动失败。

可执行的 Loop 图使用 `schemaVersion: 2`；扁平快照保持原来的解码行为。

### 脚本节点（`script`）

`data.scriptConfig` 配置一次本机脚本执行（`runtime`：`"python" | "javascript" | "bash" | "powershell"`；`source`：内联 `inline` 或工作区相对路径 `workspaceFile`；`inputs` 输入映射、`outputs` 声明式输出、`timeoutMs` 超时、`workingDir` 工作子目录、`env` 显式环境变量，以及默认关闭的自动重试 `retry`）。每次尝试在解析后的工作区目录中以最小环境变量白名单运行，通过 `ORA_INPUTS_FILE` 传入已解析输入，并严格只从 `ORA_OUTPUT_FILE` 读取声明的结构化输出（不做 `stdout` JSON 回退）。无论正常结束、失败、超时还是取消，宿主都会终止整个进程组 / Windows Job、确认进程树退出并在尝试期限内排空管道。工作流带有宿主写入、用户不可编辑的 `origin`（`local`、`file_import`、`package_import`、`marketplace`、`unknown`），复制和发布快照继承来源。任何非 `local` 来源（含升级前历史回填的 `unknown`，保持 fail-closed）且包含 `script` 节点的工作流，在启动、重启、失败恢复与运行内局部调试重算前均须通过交互式确认；确认记录按 `(workflow_id, node_id, fingerprint)` 持久化，绑定实际待执行的脚本内容（`inline` 正文或 `workspaceFile` 路径与完整文件字节）及执行配置（`runtime`、`args`、`inputs`、`workingDir`、`env`、`timeoutMs`、`retry`、`executionProfile`），任一变化即自动失效并须重新确认。

非本地工作流的 `workspaceFile` 必须是 UTF-8 文本且不超过 64 KiB，以便完整审阅。每次尝试执行已确认字节的私有副本，`ORA_SCRIPT_PATH` 提供原始文件路径。上游节点生成或修改的文件缺少匹配确认时，宿主会拒绝执行。非本地工作流（含来源未知）必须移除节点 `scriptConfig.env` 中的全部自定义环境变量后才能运行。业务参数通过 `scriptConfig.inputs` 传入。导入与保存会保留这些声明。确认仅绑定入口脚本，它在执行中主动加载的其他文件可以独立变化。

在编辑器里，用「试跑节点」为当前脚本草稿传入 JSON 格式的 Mock 输入。使用工作区脚本文件或工作子目录时，需先选择工作区。未选择工作区的内联脚本在临时工作目录中执行，文件系统权限和 Desktop 一致。外部导入或来源未知的工作流仅允许试跑内联脚本，并且脚本节点不能声明自定义环境变量。使用最新试跑结果同步输出定义时，可以添加符合规则的字段并修正类型，本次样本未返回的字段仍会保留。

### 变量聚合器

`data.aggregatorConfig.variables` 是一个有序的根选择器列表 `["nodeId", "root"]`。按声明顺序第一个**已赋值**的候选原样传出为 `{agg}.output`；已赋值指 key 存在于变量池中，所以 `null`、`false`、`0`、`""`、`[]` 和 `{}` 都算。一个都没有赋值时，运行以 `aggregator_no_match` 失败。每个候选都必须由静态的传递前驱产生（兄弟分支也算）或者是全局变量，所有候选共享一个声明类型。节点从不读取 Condition 的决定；分支选择由现有的分支投影加变量池事实表达。不支持分组、嵌套路径和类型转换。

## 不参与执行的节点

作者可以在执行路径旁边保留备用节点和连接起来的节点组。草稿、快照、回滚和导入导出都保留完整画布；执行从冻结快照派生出从入口可达的子图，不改写快照。

- 根作用域的可达性从 Start 开始；活跃的 Loop 用它的子 Start，活跃的 Iteration 用它的入口边。未使用的容器的所有成员都被排除。静态分析跟随每个 Condition 出口；运行时的分支选择与此无关。
- 备用节点从不进入调度、变量池或角色和 Skill 准备，也不产生节点运行或会话。从备用节点指向活跃节点的边被排除，所以它不会阻塞汇合；活跃节点引用备用节点的输出则校验失败。重新连上一个节点会恢复正常的校验。
- 文档级的检查仍会拒绝重复 id、悬空边、无效归属和非法的跨作用域边。
- `analyzeWorkflow` 驱动编辑器中"不参与执行"的徽标和计数以及运行总览。无法识别的种类单独报告，因为加载时已经丢弃了它们。参与关系由拓扑推导，从不持久化；分析结果绑定到文档身份，切换文档会取消过期的请求。

## Agent 节点配置

新选择的 Skill 绑定在 `skills: [{ skillId, enabled }]` 中保存 Catalog ID，界面显示名称与来源。
已有裸名称和历史 `ns:name` 在重新选择前保持原样。精确 ID 不回落同名；裸名称有多个候选时
（含不可用项）判为歧义。`namespace/identifier` 插件 ID 引用只有在插件提供一个 Skill 时才能解析。
导出写成的 `local:<名称>` 只匹配本机的本地库（名称不区分 ASCII 大小写）：本地 Skill 不可用时照实报告，缺失时也不会自动改用同名的插件 Skill。
依赖报告和卸载检查与启动预检使用相同解析规则，只有启用项计入启动告警。
新建运行遇到裸名称歧义时，运行入口一次检查目标快照中所有启用的歧义绑定。每组选择一个可用来源后，若草稿仍与当前发布版本一致（允许顶层 viewport 不同），系统会改写全部对应引用（含禁用的变体）并原子发布。某组无可用候选，或启用的插件 ID 引用匹配多个 Skill 时，需要前往编辑器处理。再次检查时歧义已消失，则直接使用被检查的快照创建运行。
不可用 Skill 会阻断启动；技能包读取失败的 Skill（`unknown`）同样会阻断启动，编辑器与导入依赖报告把它标为读取失败而不是不可用，恢复方式是检查磁盘或权限后重试读取，而不是重建或重新上传技能包。不可用 MCP 保持提示级、不阻断启动，但运行到使用它的节点时会失败，需检查其状态或配置。检查范围是 Ora 全局技能库，项目目录中的技能需先到 Skills 页导入。
缺失的本地 Skill 有同名、可用的插件 Skill 时，导入预览、导入结果和 Agent 检查器都会列出它们供替换，只有一个候选时默认选中。确认一次会改写所有绑定它的节点，包括禁用的绑定。没有候选时，三处都提供去 Skills 页导入本地 Skill 的入口。导入预览在创建工作流之前生效；检查器只改草稿，算一步撤销；导入结果在同一个事务里改写草稿并发布新版本，其他引用可以继续缺失，只要求选中的插件 Skill 仍然可用；基线比较只忽略文档顶层的 `viewport`（v3 文档的画布视口存在 `graph.viewport`，仍参与比较），草稿与已发布版本有其他差异时不做任何改动，引导用户去编辑器处理；编辑器开着这个工作流时，会先保存未保存的改动，写入期间不显示草稿。
导出将本机本地 Skill 的 ID（含已删除记录）写成 `local:<名称>`，因为每台机器的 ID 不同；
其他引用和本机已保存的图都不变。同一节点内因此变成相同引用的绑定合并为一条，任一条启用则保持启用。名称不包含 Skill 的内容；需要每个接收方使用同一份内容时，应把 Skill 做成插件分发。
导出时还会在文档顶层的 `skillDigests` 里，按 `local:<名称>` 引用记录每个本地 Skill 的内容摘要。接收方本地 Skill 的摘要不同时，导入预览和导入结果会提示“本地的内容和作者的不同”。这只是提醒：状态仍是 `installed`，不影响启动。算不出摘要的 Skill 不写入；加上摘要会超过 5 MB 的导入上限时，整个字段都不写；编辑器保存草稿后也不保留这个字段。摘要覆盖整个 Skill 目录，计算规则在 `ora_utils::directory::digest_directory_content`，不能修改，否则没有变化的 Skill 会和旧的导出文件对不上。

Agent 检查器编辑节点的执行器和模型、角色、prompt、Skill 和 MCP 绑定、结构化输出、交互性、重试和 prompt 无活动策略。各项的运行时含义见[工作流运行](workflow-runs.zh.md#agent-节点)；存储的形状如下：

- **MCP 绑定**：`mcps: [{ mcpId, enabled }]`，`mcpId` 是已安装插件的 id。只有启用的 id 构成节点会话的允许列表；没有选择（包括没有 `mcps` 的图）表示没有 MCP server。检查器列出已安装的 `kind: "mcp"` 插件；缺失的插件仍按 id 显示，可以禁用或移除。格式错误的绑定会让可执行解析失败。
- **没有配置**：工作流图是 JSON，所以 Agent 节点可以带 `"agentConfig": null`，后端会原样导入这样的文档。`null` 表示这个节点没有声明执行器、角色和绑定，与字段缺失同义：编辑器按新 Agent 节点的默认配置打开，运行页检查器不显示 Agent 区块。打开图不会把 `null` 改写成一份具体配置。
- **重试**：`agentConfig.retry = { enabled, maxRetries, initialDelaySeconds }`，`maxRetries` 为 0–5，`initialDelaySeconds` 为 0–300。缺失或为 `null` 表示 `{ enabled: true, maxRetries: 2, initialDelaySeconds: 10 }`；给出的对象必须完整。交互节点上不显示这一节。
- **prompt 无活动**：`agentConfig.promptInactivity: "timeout" | "wait" | "unbounded"`；可显式选择 `"unbounded"` 关闭静默上限。缺失或为 `null` 表示 `"timeout"`。打开旧图从不会添加这个字段。
- **结构化输出**：一个以对象为根的 JSON Schema，可以在对话框中可视化编辑或直接编辑 JSON，只有保存时才更新节点。

保存、发布、复制和导入都原样保留这些值，包括禁用的绑定；导出仅按上文转换本机 Skill ID。它们都不需要 schema 版本或数据库迁移，编辑草稿只影响之后的运行。
