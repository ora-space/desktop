# Agent 定义与 Skill

[English](agents-and-skills.md) | 中文

除了插件提供的 Agent 运行时，Desktop 还维护两个用户目录：**Agent 定义**（工作流节点或聊天可以采用的可配置角色）和 **Skill**（按存储路径交付给会话的可复用指令包）。两者都以 `(namespace, name)` 区分，可见名称不区分大小写；本地条目使用 `local` 命名空间，软删除的行不占用名称。

角色和技能列表默认显示前 6 项。点列表底部的“展开全部”后可连续滚动浏览，到末尾点“收起列表”可返回预览。按 Ctrl+F 可搜索全部名称和描述，按 Esc 清空搜索并恢复原来的滚动位置。新建条目会显示在顶部。

## Agent 定义

`AgentDefinition` 由带命名空间的名称、描述和 Markdown 内容组成，存在 `agents` 表中。`agent` 操作是普通的增删改查（`createAgent`、`getAgent`、`listAgents`、`updateAgent`、`deleteAgent`）；删除是软删除。定义只是配置记录：它们不发现模型、不启动 CLI，也不拥有会话生命周期。设置界面把它们呈现为"角色"。工作流 Agent 节点引用它们，创建运行时会把解析出的角色冻结进运行，见[工作流运行](../workflows/workflow-runs.zh.md)。

`prepareAgentImport` 和 `commitAgentImport` 把一个 Markdown 格式的 Agent 文件（最多 1 MiB，YAML front matter 含 `name` 和 `description`）导入 `local` 命名空间。重名时提交需要显式的 `skip` 或 `overwrite` 决定，以及准备阶段得到的冲突行的 id 和 `updatedAt`；如果那一行在此期间变了，结果是 `stale_conflict`，不写入任何内容。

## Skill

Skill 是一条目录行加上磁盘上的包 `<数据根目录>/atoms/skills/<name>/`，包的根目录有带 YAML front matter 的 `SKILL.md`。`Skill.source` 是 `local` 或 `plugin { pluginId, origin }`：插件可以附带 Skill，它们会连同来源一起导入目录。插件 Skill 继承所属插件的 `origin`（本地包 / 官方 / 市场；`local` Skill 显示为"用户"，没有插件 origin）；市场标签是每次查询现算的展示文本，用于区分同名来源，绝不是用来匹配的标识。名称是不以 `.` 开头的单个 ASCII slug 片段，描述最多 4096 字节。

已安装的 Skill 插件可以为脚本声明公开与敏感字段。声明方式、启动环境快照、重启生效和安全边界见 [Skill 插件配置](skill-configuration.zh.md)。

- `availability` 根据包计算：包目录缺失、根 `SKILL.md` 缺失或 manifest 解析失败时，Skill 标为不可用（`unavailable`），而不是被删除或让请求失败；新建或导入同名 Skill 可以恢复那个包并保留它的 id。检查或读取 manifest 时发生 I/O 错误则标为 `unknown`：列表其余部分照常加载，用户可以重试读取；列表重新请求失败时，读取失败横幅仍提供重试，不必重新打开设置页。`unknown` 行在包恢复可读之前拒绝同名的新建、导入和更新，避免用重建覆盖可能仍有内容的包。导入预检遇到这样的同名包时，只把该候选标为 `unreadable` 并附上原因，其余候选照常预览；提交该候选时报告失败且不改动包。存储根本身有独立的可达性检查：无法探测存储根（例如网络盘断开）时，启动日志会给出明确诊断，技能列表返回 `storageRootReachable: false`，设置页显示存储目录提示，而不是把根目录当成空目录或计入单个包的读取失败。Windows 上映射为 `NotFound` 的驱动器与网络错误（15、53、67）同样算根不可达。启动协调因根不可达被跳过期间，本地 Skill 写操作（新建、更新、删除和导入）会被拒绝；根恢复可达后的第一次写入会先完成一次协调，避免旧日志删掉期间新建的同名包。已知边界：Windows 上断开的网络盘仍映射为 `NotFound`，这类包会读成不可用而不是 `unknown`。
- 会话清单把读不了的包当作未知而不是已删除：包读不了期间，已告知会话的 Skill 不宣告移除，未告知的也不新增。
- 新建时同时写入行和一个最小的 `SKILL.md`。更新时先暂存一份副本，只改写 manifest（保留未知的 front matter 和正文），名称变化时重命名目录，并保留未修改的包文件。删除时软删除行，并把目录移入事务备份。删除本地 Skill 后再导入同名本地 Skill 时，恢复最近一条已删除同名本地行的目录 ID 与创建时间（推进更新时间），而不是生成新 ID，因此已有工作流绑定、已发布快照和冻结运行在该包恢复后可以继续解析。用户对同名插件选择 `import_local` 导入时同样恢复该已删除本地行；`ready` 和重命名导入仍拒绝插件名称占用。

### 包的原子性

SQLite 与文件系统之间的原子性来自日志和启动恢复，而不是一个跨越两者的事务。每次变更都先把包暂存到保留目录 `<Skill 根目录>/.ora-staging`，在 `.ora-journal` 下写一个 `Prepared` 标记，提升正式目录，把日志标为 `Swapped`，写入行，最后才清除日志和备份（`.ora-backup`）。行写入失败会回滚目录。重命名期间从不持有 SQLite 事务，所以一个缓慢的 Skill 根目录不会饿死其他写入方。

包文件、日志标记和目录提升都在行提交之前刷盘，SQLite 又以 `synchronous=FULL` 运行，所以唯一剩下的崩溃窗口是"目录已存在、行尚未提交"，由启动协调删除无主的包来修复。读不了的包逐项告警并原样保留：读取失败既不会中止协调，也不会删除可能仍有内容的目录。无主残留目录删除失败时逐项告警，保留尚未删除的内容，在下次启动时重试清理，其余残留照常回收。存储根本身无法探测时，启动只诊断一次根目录，并在它恢复可达之前保持目录记录和目录原样不动；这期间本地写操作在恢复完成前被拒绝，根恢复后的第一次写入先串行补做协调。变更时的目录 fsync 在 Unix 上是硬错误，在 Windows 上是尽力而为。启动会等这次协调完成后才开始服务请求。

细节见 [`crates/application/src/skill/README.md`](../../crates/application/src/skill/README.md)。

### 导入 Skill

Skill 导入是一个两阶段会话，来源是一个文件夹树或一个归档（`.zip`、`.skill`、`.tar.gz`、`.tgz`）：

1. `prepareSkillImport` 接收系统选择器选中的本地路径（由 Desktop 读取文件，所以最多 200 MiB 的内容从不经过 IPC），在操作系统临时目录中物化一个经过校验的快照，找出互不重叠的 `SKILL.md` 边界并解析每个 manifest。它从不改动正式存储。
2. `getSkillImport` 预览每个候选：`ready`、`conflict`（与可用的本地 Skill 同名，提供 `skip` 或 `overwrite`）、`plugin_conflict`（仅与已安装插件同名，提供 `skip`、`import_local` 或 `rename`）、`invalid`，或 `unreadable`（同名包无法读取，附上原因，其余候选照常预览）。预检逐个返回同名插件的目录内容摘要匹配结果，推荐跳过插件同名项；同时与本地和插件同名的候选仅属于本地冲突区。同名本地包不可读的候选即使同时与已安装插件同名，也保持 `unreadable`；预览只列出这些插件名，不推荐跳过。
3. `commitSkillImport` 要求每个冲突都有所属分区的决定，冻结这些决定后按稳定的路径顺序在后台导入。仅插件同名项的插件集合或摘要发生变化、原 `ready` 项出现同名插件，或重命名目标被占用时，该候选返回 `staleconflict`。`ready` 和重命名导入还会在本地目录写入的同一数据库写操作中校验插件名称占用，若此前检查后插件抢占名称则回滚已提升的文件。重命名会同步更新落盘的 `SKILL.md` 名称。每个 Skill 与它的行一起原子地提升，一个失败从不回滚其他 Skill；`unreadable` 候选以失败结束且不改动它的包。已接受的提交不能取消；用相同的决定重试会回放已存的结果。
4. `cancelSkillImport` 结束尚未提交的会话。

会话只存在于内存中并会过期；已完成的会话在保留期内保存轻量的结果。归档安全（zip-slip、加密和特殊条目、可移植的大小写冲突、条目和字节预算）由 `ora-utils::archive` 和 `ora-utils::path` 负责；Skill 的上限和 manifest 解析由 `ora-skill-package` 负责。插件 surface 可以从一次下载触发同样的导入，见 [Surface](../plugins/surfaces.zh.md#下载)。

## Skill 如何到达 Agent

Ora 直接从存储位置把已安装的 Available Skill 交付给会话，不在任何 Workspace 中写入文件：

- 本地 Skill 位于 `<数据根目录>/atoms/skills/<name>/SKILL.md`，插件 Skill 位于 `<Ora 主目录>/plugins/installed/<namespace>/<name>/<version>/assets/<skill>/SKILL.md`。同名 Available Skill 按各自的 `SKILL.md` 路径区分并并列呈现。
- `ora-agent-runtime` 会在活跃会话的第一条用户 prompt 中注入全量 `<available_skills>`（名称、描述和平台原生 `SKILL.md` 绝对路径，若有前导 `/命令` 文本块则放在其后），并在冷启动 `session/load`、重新打开已停止会话或 Agent 报告压缩后重发全量；会话中途安装、升级、改名或卸载 Skill 时，下一条 prompt 只附按路径比较的 `<available_skills_update>` 增量，不打断进行中的回合，也不重启 Agent。
- 从输入框 `/` 菜单选中的 Skill 会在正文的 `$name` 之外保留目录 ID。发送请求用 `selectedSkills` 按提及顺序携带这些选择，后端在发给 Agent 的内容末尾追加 `<selected_skills>`，写明每个 Skill 当前的 `SKILL.md` 路径，因此同名 Skill 不会混淆。这份内容里选中的提及写成 `[skill 1: name]` 而不是 `$name`，路径用同样的标记对应，因为 Codex 会先用自己的 Skill 目录展开 `$name`，从而执行那里的同名 Skill。出于同样的原因，切换 Agent 或重建会话时附上的历史转录会把目录中的 Skill 写成 `[skill: name]`，代码里的也会改写，因为 Codex 同样会展开代码中的 `$name`。历史记录和聊天界面仍只有用户自己的原文。选中的 Skill 已卸载或包已损坏时，整条消息以 `selected_skill_unavailable` 拒绝并退回输入框，不会改用同名 Skill。手打的 `$name` 不带选择，按普通文本发送。
- 项目在服务器上时，清单只有编号、名称和描述，没有本机路径，增量按编号比较；Agent 用工具按编号加载，也不传入下面的可读目录。从 `/` 菜单选中的 Skill 同样附上编号和加载工具的名字，不附路径。见[服务器项目的工具](remote-tools.zh.md#skill)。
- 当 Agent 声明 `sessionCapabilities.additionalDirectories` 时，`session/new` 与 `session/load` 还会传入这两个稳定的可读存储根目录以及 `_meta["ora/skillDirectories"]`。
- 工作流 Agent 节点的 Skill 绑定只冻结 `{ node_id, skill_id, invocation_name }`，并在节点派发时实时解析正式存储中的 `SKILL.md` 路径作为"必须调用"，不是节点级允许列表。
