# 会话历史

[English](session-history.md) | 中文

Ora 自己记录每个对话，每个会话一个只追加的 JSONL 文件，位于 `<数据根目录>/sessions/`。正因如此，对话可以比某个 provider 活得更久：回放时不需要让 Agent 复述，也可以整个交给另一个 Agent。文件格式、顺序规则和失败语义归 [`ora-history`](../../crates/history/README.md)；本文说明 [Agent 运行时](agent-runtime.zh.md)如何使用它们。

Ora 拥有 transcript，Agent 拥有模型上下文。transcript 可以在 Agent 之间移植，上下文不能，所以切换时不回放，而是注入。

## 记录

### 按需绑定诊断

对话中的「会话信息 / 诊断」组合 Ora 会话 id、插件绑定时间线及既有运行观察；会话菜单打开同一面板。
工作流运行页另提供执行索引，保留各节点、作用域、轮次与失败尝试，即使它们引用同一 Ora 会话也不合并执行行。

session 领域的 `getSessionBindings` 查询按语义序号读取既有 `Meta`、`AgentSwitched`，保留重复绑定，
不将 `HandoffDelivered` 视为新绑定。当前数据库行只标记匹配的历史末段，否则补一段记录时间未知的活绑定。
历史时间表示落盘记录时间，不是插件创建时间或最近实时活动。历史缺失、不完整、不支持时明确显示，仍保留
已知当前绑定；读取不启动或加载插件。

每批最多 32 个不同会话，批内串行读文件，每个文件上限 8 MiB；文件 IO 后复核会话行，变化时最多重读一次，
持续变化返回需重试。前端读取去重但执行行不合并，关闭或切换时取消作用域请求，批次失败不抹去其他结果。
复制保留完整 provider id；公开 `Session`、消息气泡和会话列表不增加这些 id。子代理详情仍留在父时间线，
面板按回合和子组定位原有子代理树，通过虚拟滚动挂载目标行，不复制第二份内容。

provider 来源保留在既有 ACP 更新中：文本/思考保存完整 chunk 的 metadata 与注解，工具增量只替换实际
出现的顶层 metadata 命名空间（包括显式 null）。不同 metadata 的文本即使 messageId 相同或缺失也不
合并；plan 按有效子会话 id 各保留最新快照，无有效来源的 plan 归入父流。子来源须有非空 id、
parentID 和正整数 depth；显式 null 或无效来源按父流处理。父回合结束不能证明明确投影自 OpenCode 子会话的工具
已经完成。JSONL schema 和路径不变；旧历史仍可读取，但没有保存过的来源信息无法恢复。

- 运行时记录的是它选择保留的内容，而不是它发送的内容。prompt 在调用 Agent 之前按请求内容块记录，provider 回显的 `user_message_chunk` 被忽略，所以 Ora 注入的上下文从不进入记录。
- 流式更新先记录再转发，所以客户端在回合中途断开只丢失流，从不丢失记录。
- 每个 prompt 回合以它的 `stopReason` 收尾，这也让从未完成的工具调用得以还原。
- 响应是回合的分界：在它之前观察到的更新和权限请求属于同一次操作，回合在分界结算之后才记录。取消期间，actor 在宽限期内持续消费直到匹配的响应；如果 provider 不结算，它记录已接受的部分，然后隔离路由。
- 每个已结算的条目被追加并 flush（不 sync），并在写下一行之前交给宿主的 `RuntimeEvents::record_settled`，所以崩溃最多丢失正在写的那一条，做镜像的宿主按顺序恰好看到每一行一次。

### 工具与回合计时

工具计时跟随 ACP 生命周期，而不是收到消息的时间。第一个 `pending` 或 `in_progress` 更新锚定 `startedAt`；`completed`、`failed` 或回合边界用单调时钟冻结 `durationMs`。一出现就已终止的工具没有计时，因为 Ora 从未看到它开始。计时只随最终的工具快照持久化，所以旧历史仍可读取，缺失的计时也不会被编造。

回合时长由记录的用户消息和匹配的 `TurnEnded` 重建。渲染器拿到锚点和最终时长，用一个本地的每秒时钟刷新可见的标签，不轮询 backend。

### 未结束的工具调用

自动重发时，历史在同一用户回合中写入 `PromptRetried` 边界。重发时和重试回合结束时，工具快照均保留 provider 报告的状态。同一 ID 重新发起调用前，迟到的增量更新原工具记录。重新发起后，缺少尝试归属的 ACP 增量更新新调用。如果同一回合内、最终重试边界之前已有同 ID 的待处理或进行中调用，新调用的完成状态不计作最终尝试的结果。

ACP 不要求 Agent 报告工具的终止状态。对于没有重发的回合，只有正常结束才把未结束的父工具记为已完成。其他所有结束方式（取消、token 用尽、拒绝，以及连接丢失、prompt 失败、队列溢出、客户端断开，这些都记为取消）都让它们保持未完成，因为它们可能是被打断的。对话视图把这类调用显示为已中断，交接的 transcript 把它们的结果写为"未报告"。

### 完整性提示

无法解码的完整 JSONL 行会从回放中省略，以 `unreadable_records` 提示报告数量，不猜测它在哪个回合。对话仍然可写。记录中的 `Gap` 条目回放为 `unrecorded_content` 提示。UI 在对话上方保留一个不阻塞的警告，交接时把 transcript 标记为不完整。

## 切换 Agent

`switchSessionAgent` 把对话换到另一个 Agent 上。会话保留 id、Workspace 和历史，只改变绑定。

- 在拆除任何东西之前，先完成新 provider session 的握手（可选地配置），所以 Agent 不可用时对话原地不动。切换到当前 Agent 报告 `session_agent_unchanged`；历史已降级报告 `session_history_degraded`。
- 客户端在下一条消息时才提交切换，而不是选中 Agent 时；切回当前 Agent 会撤销待定的切换。
- 旧绑定会被释放，不为以后切回而保留：它的上下文停在离开的那一刻，把完整 transcript 注入一个新会话比和过时的会话对账更简单。
- transcript 是延迟注入的：已记录的对话作为第一个内容块加在下一个 prompt 前面。ACP 没有安装对话的方法，所以每个记录的回合都折叠进一条展示给接收方 Agent 的用户消息，并有一段前言说明这一点。
- 绑定是否还欠着 transcript 从记录推导（末尾有 `AgentSwitched` 而其后没有 `HandoffDelivered`），所以丢了 actor、重启之后都不会丢。
- 只有 provider 接受了携带 transcript 的 prompt，这笔欠账才算结清。在那之前的任何步骤都可能失败，欠账留给下一个 prompt。接受之后连接丢失算作已交付；记录交付失败会再交一次 transcript，这是犯错也无害的方向。
- 响应携带新握手的 `availableCommands` 和 `configOptions`。
- transcript 没有大小预算；超出接收模型上下文的对话会在 provider 那里失败。

Ora 因为 Agent 无法恢复而重建的 provider session（见 [Agent 运行时](agent-runtime.zh.md#会话生命周期)）走同样的注入流程。重建的绑定在携带 transcript 的 prompt 被接受之前不写入行；接受并成功更新会话行之后，运行时向历史追加 `AgentSwitched`（`from == to`）与恰好一条 `HandoffDelivered`（跨 Agent 切换后重启再重建的路径同样只写一条），在不改变 `SCHEMA_VERSION` 的前提下保留轮换后的旧 provider id。若更新会话行失败，这两条记录都不会写入；若进程恰好在两行之间崩溃，重启后会按安全方向多交一次 transcript。

## 历史降级

跳过记录的历史比停止的历史更危险，因为回放它的人看不到那个缺口。所以一次写入失败会让该会话停止记录：

- 已经在流式输出的回合继续完成；不管文件有没有保存下来，Agent 做的工作都是真的。
- 自己的 prompt 都没能记录的回合，会在调用 Agent 之前被拒绝。
- 会话进入 `historyState: degraded` 并带上操作系统给出的原因，之后的 prompt 以 `session_history_degraded` 失败，直到恢复为止。
- `resumeSessionHistory` 在接受新内容之前追加一条 `Gap` 记录，写明是什么中断了文件，然后让会话重新可写。它记录损失，但不恢复丢失的内容。
- 完全无法读取的历史文件会以同样方式让会话降级，因为不知道哪些位置已被使用就追加会覆盖它们。历史无法读取的 load 直接失败，而不是显示一个空对话。

## 删除

软删除就是用户感受到的删除，所以对话也随之消失：删除会话会删除它的历史文件，任务和项目的级联删除会删除它们带走的每个会话的文件。会话 id 在级联之前收集，因为之后没有任何东西能把文件和任务联系起来。删除是尽力而为的：行已经没了，孤立的文件也无法访问。

会话删除与新的 actor 操作串行化，卸载路由，软删除行，然后删除文件。ACP `session/delete` 只用于回滚从未对外可见的 provider session；对用户可见的 provider session 只关闭不删除，所以 provider 一侧的历史会保留。读取对话不会让它变成 `Running`，所以只有真正附着的会话才会阻止任务或项目的删除。
