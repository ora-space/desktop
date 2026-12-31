// Pure translation data: safe to compose without importing feature implementation.
export const workflowRunTranslations = {
  "zh-CN": {
    "workflowRun.stage.empty": "无节点",
    "workflowRun.stage.skipped": "已跳过",
    "workflowRun.stage.unknown": "尚未确定",
    "workflowRun.stage.settled": "已结算",
    "workflowRun.stage.item": "项",
    "workflowRun.stage.round": "轮",
    "workflowRun.stage.root": "主图",
    "workflowRun.stage.unstarted": "未开始",
    "workflowRun.loopExit.completed": "通过退出节点结束循环",
    "workflowRun.loopView.result": "循环结果",
    "workflowRun.loopView.overview": "本轮概览",
    "workflowRun.loopView.progress": "已开始 {{count}} 轮 / 最大 {{max}} 轮",
    "workflowRun.loopView.empty": "等待第一轮开始",
    "workflowRun.loopView.running": "运行中",
    "workflowRun.loopView.waiting": "等待人工输入",
    "workflowRun.loopView.finishing": "正在结束循环",
    "workflowRun.loopView.continue": "已完成 · 继续循环",
    "workflowRun.loopView.exit": "已完成 · 通过退出节点结束",
    "workflowRun.loopView.condition": "已完成 · 满足结束条件",
    "workflowRun.loopView.maxIterations": "达到最大轮次，继续工作流",
    "workflowRun.loopView.completed": "已完成",
    "workflowRun.loopView.failed": "失败",
    "workflowRun.loopView.cancelled": "已取消",
    "workflowRun.loopView.outputPending":
      "尚未产生最终输出，可通过对话查看执行过程。",
    "workflowRun.loopView.resultPending": "尚未生成循环导出结果",
    "workflowRun.conditionView.conditions": "分支条件",
    "workflowRun.conditionView.matched": "本轮命中",
    "workflowRun.conditionView.selected": "本轮选择：{{branch}}",
    "workflowRun.conditionView.result": "判断结果",
    "workflowRun.conditionView.else": "以上条件均不满足时进入默认分支",
    "workflowRun.conditionView.unavailable":
      "条件判断已完成；当前运行记录未提供命中的分支。",
    "workflowRun.conditionView.pending": "等待条件判断完成",
    "workflowRun.conditionView.failed": "条件判断失败",
    "workflowRun.conditionView.cancelled": "条件判断已取消",
    "workflowRun.loopView.recordedNodes": "本轮执行节点",
    "workflowRun.loopView.unexecutedNodes": "本轮未执行（{{count}}）",
    "errors.workflow_no_published_snapshot": "该工作流没有已发布的快照。",
    "errors.workflow_run_cannot_use_draft_snapshot":
      "工作流运行不能使用草稿快照。",
    "errors.workflow_run_not_found": "未找到该工作流运行。",
    "errors.workflow_run_active": "该工作流运行仍处于活动状态。",
    "workflowRun.workflowDeleted": "工作流已删除",
    "errors.workflow_run_workflow_deleted":
      "工作流已删除，此运行只能查看或删除。",
    "workflowRun.archiveCheckpoint": "回滚前检查点：{{checkpoint}}",
    "errors.workflow_run_graph_parse": "工作流图解析失败。",
    "errors.workflow_run_validation": "工作流运行校验失败。",
    "errors.workflow_executor_required":
      "请在草稿中为以下节点重新选择 Agent 和模型，然后重新发布并运行：{{nodes}}",
    "errors.workflow_run_input_invalid":
      "启动变量 {{variable}} 的输入无效：{{reason}}",
    "workflowRun.localSkillName": "{{name}}（本地）",
    "errors.workflow_local_skill_read_failed":
      "节点「{{nodeTitle}}」需要的本地 Skill「{{localSkillName}}」读取失败。请检查磁盘或权限，恢复读取后再重试。",
    "errors.workflow_skill_not_found":
      "节点「{{nodeTitle}}」需要的技能 {{skillId}} 不可用，请安装或恢复该技能后重试。",
    "errors.workflow_skill_ambiguous":
      "节点「{{nodeTitle}}」引用的技能名 {{skillRef}} 存在歧义，匹配到多个技能（{{candidates}}），请在节点中指定具体技能后重试。",
    "errors.workflow_mcp_not_found":
      "节点「{{nodeTitle}}」需要的 MCP {{mcpId}} 不可用，请安装或修复该 MCP 插件后重试。",
    "errors.workflow_script_interpreter_not_found":
      "节点「{{nodeTitle}}」需要的 {{runtime}} 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
    "errors.workflow_role_not_found": "未找到该工作流角色。",
    "errors.workflow_run_start_failed": "启动工作流运行失败。",
    "errors.workflow_script_origin_blocked":
      "该非本地来源的工作流包含尚未确认的脚本节点，请先审阅脚本内容与执行配置并确认后再运行。",
    "errors.script_invalid_config":
      "该工作流来自外部导入或来源未知。脚本节点「{{nodeTitle}}」不能使用自定义环境变量 {{keys}}。请在编辑器中移除这些变量，并通过 scriptConfig.inputs 传入业务参数。",
    "workflowRun.scriptConfirm.title": "确认运行外部脚本节点",
    "workflowRun.scriptConfirm.description":
      "该工作流来自外部导入或未知来源（{{origin}}），包含将在本机工作区直接执行的脚本节点。请逐一审阅脚本内容与执行配置后再确认运行。",
    "workflowRun.scriptConfirm.bindingNotice":
      "确认记录仅绑定当前脚本内容与执行配置；若后续脚本内容、目标文件或执行参数发生任何变化，必须重新确认。",
    "workflowRun.scriptConfirm.loading": "正在加载待确认的脚本内容…",
    "workflowRun.scriptConfirm.loadFailed": "加载脚本确认信息失败，请重试。",
    "workflowRun.scriptConfirm.confirmedBadge": "已确认",
    "workflowRun.scriptConfirm.unconfirmedBadge": "待确认",
    "workflowRun.scriptConfirm.applicableScope": "适用范围：{{scope}}",
    "workflowRun.scriptConfirm.sourceInline": "内联脚本",
    "workflowRun.scriptConfirm.sourceWorkspaceFile": "工作区文件",
    "workflowRun.scriptConfirm.filePath": "文件路径",
    "workflowRun.scriptConfirm.workingDir": "工作目录",
    "workflowRun.scriptConfirm.args": "参数",
    "workflowRun.scriptConfirm.timeout": "超时",
    "workflowRun.scriptConfirm.fileTruncated":
      "脚本文件超过 64 KiB，无法完整审阅和确认。",
    "workflowRun.scriptConfirm.invalidEncoding":
      "请将脚本文件保存为 UTF-8 后重试。",
    "workflowRun.scriptConfirm.inputs": "输入绑定",
    "workflowRun.scriptConfirm.retry": "自动重试",
    "workflowRun.scriptConfirm.retryDetails":
      "最多 {{maxRetries}} 次，首次延迟 {{initialDelaySeconds}} 秒",
    "workflowRun.scriptConfirm.retryDisabled": "关闭",
    "workflowRun.scriptConfirm.executionProfile": "执行配置文件",
    "workflowRun.scriptConfirm.fileMissing":
      "工作区中未找到该脚本文件，无法确认未知内容，请先确认文件存在后重试。",
    "workflowRun.scriptConfirm.fileInvalidPath":
      "脚本路径越界或指向工作区外部，已拒绝确认。",
    "workflowRun.scriptConfirm.restoreUnreviewable":
      "回滚会改变脚本路径或 Git 文件转换规则，无法准确预览恢复后的正文。请选择其他回滚方案后重试。",
    "workflowRun.scriptConfirm.confirmAction": "确认并继续运行",
    "workflowRun.scriptConfirm.confirming": "正在确认…",
    "workflowRun.scriptConfirm.origin.file_import": "本地文件导入",
    "workflowRun.scriptConfirm.origin.package_import": "工作流包导入",
    "workflowRun.scriptConfirm.origin.marketplace": "市场插件导入",
    "workflowRun.scriptConfirm.origin.unknown": "未知来源",
    "errors.workflow_run_cancel_teardown_pending":
      "上次节点执行仍在停止或清理中，请等待完成后重试。",
    "errors.workflow_run_cancel_teardown_unconfirmed":
      "尚未确认上次节点执行已停止并完成清理，暂时无法重启、续跑或调试。确认停止后可重试，如仍无法确认，请检查残留进程并重启 Desktop。",
    "errors.workflow_run_not_restartable": "该工作流运行无法重新启动。",
    "errors.workflow_run_not_resumable": "该工作流运行当前无法从失败处继续。",
    "errors.workflow_recovery_git_unsupported":
      "当前 Git（{{gitVersion}}）无法安全验证本次文件恢复。请升级到 Git {{minimumVersion}} 或更高版本后重试。",
    "workflowRun.recovery.gitUnsupportedPath": "受影响的文件：{{path}}",
    "errors.workflow_snapshot_incompatible_with_resume":
      "新版本与本次运行不兼容，无法换版本续跑：{{reason}}",
    "errors.workflow_run_not_editable": "该工作流运行当前不可编辑。",
    "errors.workflow_node_not_found": "未找到该工作流节点。",
    "errors.workflow_node_not_awaiting_input":
      "请刷新运行详情；若当前尝试仍在等待输入，请重新确认。",
    "errors.workflow_node_incomplete":
      "本轮尚未完成，不能直接完成当前节点；请继续当前步骤或显式强制完成。",
    "errors.workflow_node_turn_changed":
      "本轮对话已变化，请刷新运行后重新确认。",
    "errors.workflow_node_output_changed":
      "本轮产出已变化，请刷新运行后重新确认。",
    "errors.workflow_node_signal_changed":
      "本轮完成信号已变化，请刷新运行后重新确认。",
    "errors.workflow_node_checklist_changed":
      "交付物清单已变化，请刷新运行后重新确认。",
    "errors.workflow_node_not_diagnosable":
      "只有失败的智能体节点才能做 AI 分析。",
    "errors.workflow_debug_stale_preview":
      "运行已经推进，这次预览已过期。请重新预览后再确认。",
    "errors.workflow_debug_operation_active":
      "这次运行还在处理上一次调试的停稳，请等它结束后再试。",
    "errors.workflow_debug_request_conflict":
      "这个请求标识已经用于另一份预览，请发起新的确认。",
    "errors.workflow_debug_patch_invalid":
      "这处修改未被接受（{{path}}）：{{reason}}",
    "errors.workflow_debug_target_rejected": "无法调试选中的执行：{{reason}}",
    "workflowRun.debug.reason.input_not_recorded":
      "此次尝试未记录输入。请选择有输入记录的尝试。",
    "workflowRun.debug.reason.invalid_target":
      "请选择本次运行的当前尝试或可到达的位置。",
    "workflowRun.debug.reason.prerequisites_not_ready":
      "作用域 {{scope}} 中的节点 {{node}} 尚不能首次派发。请检查其前置节点（{{prerequisites}}）。",
    "workflowRun.debug.reason.live_round_required":
      "请选择循环 {{node}} 正在执行的轮次。",
    "workflowRun.debug.reason.round_exited":
      "循环 {{node}} 的第 {{round}} 轮已退出。请选择正在执行的轮次。",
    "workflowRun.debug.reason.position_field_required":
      "请选择 foreach 成员 {{node}} 的位置，并提供 {{field}}。",
    "workflowRun.debug.reason.container_input_missing":
      "容器 {{node}} 缺少冻结的输入。请选择有输入记录的执行。",
    "workflowRun.debug.reason.item_out_of_range":
      "索引 {{index}} 未指向 {{node}} 当前绑定且尚未结算的项。请选择当前项。",
    "workflowRun.debug.reason.before_baseline":
      "尝试 {{attempt}} 使用修订 {{revision}}，早于基线 {{baseline}}。请选择当前快照中的尝试。",
    "workflowRun.debug.reason.loop_exit_cleanup_pending":
      "LoopExit 仍在清理。请等清理完成后再预览。",
    "workflowRun.debug.reason.loop_exit_recovery_required":
      "循环轮次结束时，部分已取消的同级尝试尚未确认停稳。请通过失败恢复继续运行。",
    "workflowRun.debug.reason.variable_unavailable":
      "请确认变量 {{variable}} 已声明，且在所选位置有记录值。",
    "workflowRun.debug.reason.invalid_variable_path":
      "请检查变量引用 {{variable}} 的字段路径。",
    "workflowRun.debug.reason.comparison_type_mismatch":
      "请检查变量 {{variable}} 及其比较值的类型是否适用于运算符 {{operator}}。",
    "workflowRun.debug.reason.expected_text": "请输入文本。",
    "workflowRun.debug.reason.expected_selector": "请用字段名列表选择变量。",
    "workflowRun.debug.reason.expected_integer": "请输入非负整数。",
    "workflowRun.debug.reason.expected_object": "请提供配置对象。",
    "workflowRun.debug.reason.field_not_editable": "请选择可编辑的配置字段。",
    "workflowRun.debug.reason.field_missing": "请选择配置中已有的字段。",
    "workflowRun.debug.reason.empty_patch": "请至少修改一个配置字段。",
    "workflowRun.debug.reason.root_array_required":
      "请选择在根作用域声明的数组变量。",
    "workflowRun.debug.reason.expected_array":
      "请在所选位置为变量 {{variable}} 提供数组值。",
    "workflowRun.debug.reason.array_exceeds_limit":
      "请为变量 {{variable}} 选择最多包含 {{limit}} 项的数组。",
    "workflowRun.loading": "正在加载运行…",
    "workflowRun.unrecognizedNodes":
      "有 {{count}} 个节点的类型无法识别（{{kinds}}）。它们不是有意保留的备用节点，不会出现在执行路径里。",
    "workflowRun.placeholderTitle": "工作流运行台",
    "workflowRun.placeholderSubtitle": "运行工作区",
    "workflowRun.placeholderBody":
      "在舞台跟进当前节点，或在全图俯瞰整条执行路径。",
    "workflowRun.field.status": "状态",
    "workflowRun.field.nodes": "节点数",
    "workflowRun.field.progress": "进度",
    "workflowRun.field.currentNode": "当前节点",
    "workflowRun.field.startedAt": "开始",
    "workflowRun.field.finishedAt": "结束",
    "workflowRun.field.fileChanges": "文件改动",
    "workflowRun.field.fileChangesUnavailable":
      "无法确定此步骤的文件改动。请在“变更”中查看当前工作区差异。",
    "workflowRun.progressValue": "{{done}} / {{total}}",
    "workflowRun.currentNodeIdle": "等待开始",
    "workflowRun.currentNodeDone": "已全部完成",
    "workflowRun.currentNodeCancelled": "已取消",
    "workflowRun.cancelAction": "取消运行",
    "workflowRun.startAction": "启动",
    "workflowRun.runAgainAction": "从头重新运行",
    "workflowRun.resumeFromFailure": "从失败处继续",
    "workflowRun.resume.title": "从失败处继续",
    "workflowRun.resume.description":
      "已成功的节点不会重跑。先决定失败节点改过的文件怎么处理：",
    "workflowRun.resume.keep": "保留现状（默认）",
    "workflowRun.resume.nodeFiles": "只回滚失败节点改过的文件",
    "workflowRun.resume.checkpoint": "整体回滚到检查点",
    "workflowRun.resume.nodeSummary":
      "节点 {{nodeId}}：节点记录改动 {{nodeFiles}} 个文件；自检查点以来共 {{total}} 个变化，其中 {{extra}} 个不在节点记录里（可能是失败后手工改的）",
    "workflowRun.resume.reason.no_checkpoint": "该节点没有记录检查点",
    "workflowRun.resume.reason.siblings_ran_after_checkpoint":
      "检查点之后有其他节点跑过，整体回滚会抹掉它们的成果",
    "workflowRun.resume.reason.not_resumable": "当前运行不能续跑",
    "workflowRun.resume.reason.ambiguous_checkpoint_order":
      "无法可靠确定并行节点最早的检查点，整体回滚可能恢复到中间版本",
    "workflowRun.resume.rollbackUnavailable.composite_region":
      "失败发生在迭代节点内部，只能保留现状或整体回滚到迭代开始前的检查点",
    "workflowRun.resume.rollbackUnavailable.no_file_changes":
      "失败节点没有记录可回滚的文件改动",
    "workflowRun.resume.rollbackUnavailable.ambiguous_parallel_file_changes":
      "阻塞节点的文件改动可能包含并行节点或其他运行的成果，无法安全地按节点回滚",
    "workflowRun.resume.compositeRestart":
      "迭代节点「{{name}}」将从第一轮重新开始",
    "workflowRun.resume.backupFailure":
      "回滚前无法完整备份 {{path}}（{{reason}}）。未执行回滚，你仍可选择保留现状续跑。",
    "workflowRun.resume.backupReason.unsupported_path":
      "文件路径或链接无法安全处理",
    "workflowRun.resume.backupReason.missing_from_checkpoint":
      "检查点遗漏文件或存在状态不一致（请检查 Git 忽略规则）",
    "workflowRun.resume.backupReason.transformed_bytes":
      "Git 过滤器、编码或换行转换改变了原始字节",
    "workflowRun.resume.backupReason.attribute_context":
      "Git 属性的变化使恢复字节无法确认",
    "workflowRun.resume.backupReason.verification_failed":
      "无法验证 Git 检查点的原始字节",
    "workflowRun.recovery.unbackedPath":
      "恢复前无法完整备份 {{path}}。请先妥善保存文件，并检查相关 .gitattributes、Git 忽略规则、过滤器或换行转换设置，再重新预览。",
    "workflowRun.recovery.close": "关闭",
    "workflowRun.recovery.action": "恢复回滚前文件",
    "workflowRun.recovery.title": "恢复回滚前的工作区",
    "workflowRun.recovery.description":
      "续跑未完成，工作区文件可能已全部或部分回滚。你可以预览并确认恢复文件。",
    "workflowRun.recovery.preview": "预览文件变更",
    "workflowRun.recovery.restore": "确认恢复文件",
    "workflowRun.recovery.restorePath": "恢复 {{path}}",
    "workflowRun.recovery.deletePath": "删除 {{path}}",
    "workflowRun.recovery.noChanges": "当前没有需要恢复的文件。",
    "workflowRun.recovery.done": "文件已恢复。恢复前检查点：{{checkpoint}}",
    "workflowRun.recovery.failedSnapshot": "恢复前检查点：{{checkpoint}}",
    "workflowRun.recovery.reviewAgain":
      "文件或运行状态可能已变化，请重新预览。",
    "workflowRun.resume.confirmedPaths": "确认将修改的文件",
    "workflowRun.resume.refreshPreview": "重新预览",
    "workflowRun.resume.reason.files_unconfirmed":
      "当前文件范围或状态无法安全确认，请保留现有文件。",
    "workflowRun.resume.safetyNote": "回滚前会自动再存一个检查点，可以反悔。",
    "workflowRun.resume.loadingPreview": "正在读取改动…",
    "workflowRun.resume.previewFailed": "无法读取改动。",
    "workflowRun.resume.confirm": "从失败处继续",
    "workflowRun.inspector.attemptId": "执行记录 ID",
    "workflowRun.debug.attempt": "查看执行记录 {{id}}",
    "workflowRun.debug.attemptRevision": "派发时的修订：{{revision}}",
    "workflowRun.debug.superseded": "该尝试已被替代。",
    "workflowRun.debug.recordedConfig": "派发时的实际配置",
    "workflowRun.debug.unrecorded": "这条执行记录没有保存实际配置。",
    "workflowRun.debug.history": "本次运行的调试历史",
    "workflowRun.debug.empty": "本次运行还没有已受理的调试操作。",
    "workflowRun.debug.refresh": "刷新运行记录",
    "workflowRun.debug.keep": "保留的结果",
    "workflowRun.debug.invalidate": "将失效的结果",
    "workflowRun.debug.stop": "需要先停止的尝试",
    "workflowRun.debug.schedule": "将执行或重新计算",
    "workflowRun.debug.item": "第 {{item}} 项",
    "workflowRun.debug.selectedBranch": "实际选择的分支：{{branch}}",
    "workflowRun.debug.branch": "预计分支：{{branch}}",
    "workflowRun.debug.members": "新容器使用的成员配置",
    "workflowRun.debug.files":
      "保留当前工作区文件。续跑可能读到上次生成的文件。",
    "workflowRun.debug.repeat": "发送消息等外部动作可能重复。",
    "workflowRun.debug.stopping": "正在等待旧尝试停止。",
    "workflowRun.debug.draftMoved":
      "所选位置已改变。草稿仍针对打开时的执行位置。请返回原位置预览，或关闭编辑器重新选择。",
    "workflowRun.debug.reselect":
      "所选执行位置已改变。请关闭编辑器，重新选择位置并预览。",
    "workflowRun.debug.close": "关闭编辑器",
    "workflowRun.debug.edit": "从此位置编辑并续跑",
    "workflowRun.debug.confirm": "确认并续跑",
    "workflowRun.debug.uncertain":
      "未收到确认结果。可用同一请求重试，或查看本次运行的调试历史。",
    "workflowRun.debug.applied": "修订 {{revision}} 已生效。",
    "workflowRun.debug.stopFailed":
      "未能停稳：{{reason}}。未停稳的尝试：{{ids}}。请刷新运行记录。",
    "workflowRun.debug.inputSource": "派发输入来自此前的执行记录",
    "workflowRun.debug.firstAttempt": "未派发位置首次创建的执行记录",
    "workflowRun.resume.revisionReset":
      "切换版本后，本次运行内的配置修改将不再生效。旧尝试仍可在历史中查看。",
    "workflowRun.resume.switchPublished":
      "改用当前发布版本 {{version}} 续跑（当前运行用的是 {{current}}）",
    "workflowRun.resume.snapshotReason.node_missing": "新版本删掉了节点 {{id}}",
    "workflowRun.resume.snapshotReason.node_type_changed":
      "节点 {{id}} 的类型变了",
    "workflowRun.resume.snapshotReason.failure_route_removed":
      "节点 {{id}} 在本次运行中通过失败分支处理了错误。新版本已关闭该分支，你可以用原版本续跑。",
    "workflowRun.resume.snapshotReason.start_node_changed": "开始节点变了",
    "workflowRun.resume.snapshotReason.start_variables_changed":
      "开始节点的输入变量变了",
    "workflowRun.resume.snapshotReason.variable_type_changed":
      "变量 {{id}} 的类型变了",
    "workflowRun.resume.snapshotReason.variable_missing":
      "新版本没有变量 {{id}}",
    "workflowRun.resume.snapshotReason.failed_handled_requires_v3":
      "此运行包含已处理失败的历史记录，只能切换到 v3 快照",
    "workflowRun.resume.snapshotReason.snapshot_resume_changed":
      "运行或快照在预检后发生变化，请重新预览",
    "workflowRun.stopAction": "终止",
    "workflowRun.stopTitle": "终止此次运行？",
    "workflowRun.stopDescription":
      "将立即停止“{{name}}”的执行。已完成的节点会保留，未完成的进度无法继续。",
    "workflowRun.stopConfirmAction": "确认终止",
    "workflowRun.stopping": "终止中…",
    "workflowRun.missing": "找不到此次运行。",
    "workflowRun.viewMode.label": "运行视图",
    "workflowRun.viewMode.theater": "舞台",
    "workflowRun.viewMode.overview": "全图",
    "workflowRun.theater.path": "执行路径",
    "workflowRun.theater.topLevelPath": "顶层执行路径",
    "workflowRun.theater.iterationChipSummary":
      "{{members}} 成员 · {{rounds}} 轮",
    "workflowRun.theater.iterationSummary":
      "{{members}} 个成员 · {{rounds}} 轮",
    "workflowRun.theater.iterationMembers": "{{members}} 个成员",
    "workflowRun.theater.iterationRoundProgress": "{{done}}/{{total}} 完成",
    "workflowRun.theater.iterationNavigatorLabel":
      "{{name}}，第 {{round}}/{{total}} 轮",
    "workflowRun.theater.roundPosition": "第 {{round}}/{{total}} 轮",
    "workflowRun.theater.previousRound": "上一轮",
    "workflowRun.theater.nextRound": "下一轮",
    "workflowRun.theater.selectRound": "选择迭代轮次",
    "workflowRun.theater.roundOption": "第 {{round}} 轮",
    "workflowRun.theater.parallelGroup": "并行 {{count}}",
    "workflowRun.theater.conditionalGroup": "条件分支 {{count}}",
    "workflowRun.theater.sequentialGroup": "串行阶段",
    "workflowRun.theater.notRunThisRound": "本轮未执行",
    "workflowRun.theater.executionContext": "节点执行上下文",
    "workflowRun.theater.contextParallel": "并行 {{index}}/{{count}}",
    "workflowRun.theater.contextConditional": "条件分支 {{index}}/{{count}}",
    "workflowRun.theater.contextSequential": "串行阶段",
    "workflowRun.theater.instruction": "指令",
    "workflowRun.theater.expandInstruction": "展开指令",
    "workflowRun.theater.collapseInstruction": "收起指令",
    "workflowRun.theater.executor": "执行器",
    "workflowRun.theater.tool": "工具",
    "workflowRun.theater.condition": "条件",
    "workflowRun.theater.timing": "时间",
    "workflowRun.theater.duration": "用时",
    "workflowRun.theater.empty": "此运行没有可展示的节点。",
    "workflowRun.theater.parallelHint":
      "{{count}} 个节点并行 · 当前 {{index}}/{{count}}，可拖拽或点选切换",
    "workflowRun.theater.parallelSwitch": "切换并行节点",
    "workflowRun.theater.parallelPrev": "上一个并行节点",
    "workflowRun.theater.parallelNext": "下一个并行节点",
    "workflowRun.theater.parallelCount": "{{count}} 并行",
    "workflowRun.theater.focusAct": "聚焦到 {{name}}",
    "workflowRun.theater.parallelDragHint": "左右拖拽切换",
    "workflowRun.theater.returnOverviewHint": "按 Esc 返回全图",
    "workflowRun.theater.inspectorHint": "点击卡片右上角按钮查看阶段详情",
    "workflowRun.theater.inspectorNarrowHint":
      "窗口较窄，节点详情让位以保留舞台；请加宽窗口或收起文件/变更面板",
    "workflowRun.theater.hitlHint": "点击卡片右上角按钮查看阶段详情",
    "workflowRun.theater.openInspector": "打开节点详情",
    "workflowRun.conversation.label": "节点会话",
    "workflowRun.conversation.open": "查看节点会话",
    "workflowRun.conversation.backToAct": "返回阶段摘要",
    "workflowRun.conversation.sessionMode": "节点会话",
    "workflowRun.conversation.nodeInput": "节点输入",
    "workflowRun.conversation.agentReply": "Agent",
    "workflowRun.conversation.inputPending":
      "节点开始运行后，输入会显示在这里。",
    "workflowRun.conversation.idle": "Agent 尚未启动",
    "workflowRun.conversation.waiting": "Agent 正在处理",
    "workflowRun.theater.outputPending": "等待输出结果",
    "workflowRun.conversation.empty": "尚无消息",
    "workflowRun.conversation.hiddenActivity": "已隐藏 {{count}} 条过程消息",
    "workflowRun.conversation.userAnchorLabel": "用户消息 {{index}}",
    "workflowRun.conversation.agentAnchorLabel": "Agent 消息 {{index}}",
    "workflowRun.result.title.succeeded": "运行完成",
    "workflowRun.result.title.failed": "运行失败",
    "workflowRun.result.title.cancelled": "已取消",
    "workflowRun.result.body.succeeded":
      "本轮工作流已成功结束。可在路径中回顾各步骤，或从顶栏再跑一次。",
    "workflowRun.result.body.failed":
      "运行在某个步骤失败后结束。打开路径查看失败节点与详情。",
    "workflowRun.result.body.cancelled":
      "运行已停止。已执行的步骤仍可在路径中回顾。",
    "workflowRun.result.showOverview": "查看全图",
    "workflowRun.result.openArtifacts": "打开最近成果",
    "workflowRun.result.pathHint":
      "点路径上的「结果」或步骤可切换回顾；再跑一次请用顶栏按钮。",
    "workflowRun.result.pathChip": "结果",
    "workflowRun.result.finishedToastTitle": "运行已结束",
    "workflowRun.result.finishedToastDescription": "可切到舞台查看结果摘要。",
    "workflowRun.result.finishedToastAction": "查看结果",
    "workflowRun.inspector.label": "阶段详情",
    "workflowRun.inspector.title": "阶段详情",
    "workflowRun.inspector.nodeSuffix": "{{type}} · 只读",
    "workflowRun.inspector.config": "配置",
    "workflowRun.inspector.execution": "执行",
    "workflowRun.inspector.input": "输入",
    "workflowRun.inspector.output": "输出",
    "workflowRun.handoff.tab": "交接",
    "workflowRun.handoff.detailsTab": "详情",
    "workflowRun.handoff.statusLabel": "提交状态",
    "workflowRun.handoff.agentLabel": "Agent 类型",
    "workflowRun.handoff.attemptLabel": "尝试",
    "workflowRun.handoff.storageLabel": "存储方式",
    "workflowRun.handoff.charsLabel": "规范文本字符数",
    "workflowRun.handoff.pathLabel": "落盘路径",
    "workflowRun.handoff.variableLabel": "变量值",
    "workflowRun.handoff.status.submitted": "已提交",
    "workflowRun.handoff.status.missing": "未提交",
    "workflowRun.handoff.status.unsupported": "Agent 不支持 HTTP MCP",
    "workflowRun.handoff.storage.inline": "内联",
    "workflowRun.handoff.storage.spilled": "落盘",
    "workflowRun.handoff.missingTitle": "尚未提交交接说明",
    "workflowRun.handoff.missing":
      "本轮未提交交接说明；下游引用会按未赋值报错，不会静默留空。",
    "workflowRun.handoff.unsupported":
      "当前 Agent 未声明支持 HTTP MCP，宿主未交付交接工具。",
    "workflowRun.handoff.excluded": "已排除出 U1 统计：{{reason}}",
    "workflowRun.handoff.section.decisions": "做了什么决定及为什么",
    "workflowRun.handoff.section.verified": "确认过什么",
    "workflowRun.handoff.section.deadEnds": "试过但走不通的路",
    "workflowRun.handoff.section.assumptions": "还没验证的假设",
    "workflowRun.inspector.ioEmpty": "此步骤尚无运行时输入/输出",
    "workflowRun.inspector.ioExpand": "展开",
    "workflowRun.inspector.ioCollapse": "收起",
    "workflowRun.inspector.selectHint": "与舞台当前步骤同步",
    "workflowRun.inspector.empty": "尚未聚焦步骤",
    "workflowRun.inspector.emptyHint":
      "从上方路径选择一个节点，即可查看其设置与成果。",
    "workflowRun.inspector.collapse": "关闭阶段详情",
    "workflowRun.inspector.expand": "展开阶段详情",
    "workflowRun.inspector.resize":
      "拖拽调整阶段详情宽度；双击恢复默认；拖窄可关闭",
    "workflowRun.inspector.skillOpen": "查看 Skill「{{name}}」简介",
    "workflowRun.inspector.roleOpen": "查看角色「{{name}}」简介",
    "workflowRun.inspector.mcpOpen": "查看 MCP「{{name}}」简介",
    "workflowRun.text.copy": "复制{{field}}",
    "workflowRun.text.copied": "已复制",
    "workflowRun.text.error": "错误信息",
    "workflowRun.text.copyFailed": "复制失败，请选中文本后复制",
    "workflowRun.inspector.catalogNoDescription": "暂无简介",
    "workflowRun.inspector.retryDefault_one":
      "默认：最多重试 {{count}} 次，首次等待 {{seconds}} 秒",
    "workflowRun.inspector.retryDefault_other":
      "默认：最多重试 {{count}} 次，首次等待 {{seconds}} 秒",
    "workflowRun.inspector.retryConfigured_one":
      "最多重试 {{count}} 次，首次等待 {{seconds}} 秒",
    "workflowRun.inspector.retryConfigured_other":
      "最多重试 {{count}} 次，首次等待 {{seconds}} 秒",
    "workflowRun.inspector.retryDisabled": "已关闭",
    "workflowRun.inspector.promptInactivityTimeout": "按默认超时规则处理",
    "workflowRun.inspector.promptInactivityWait":
      "持续等待，无进展 {{minutes}} 分钟后失败",
    "workflowRun.inspector.promptInactivityUnbounded": "无限等待（需手动停止）",
    "workflowRun.inspector.retryNone": "不重试（最多重试次数为 0）",
    "workflowRun.inspector.retryInteractive": "不重试（交互模式节点）",
    "workflowRun.inspector.saveDraft": "保存",
    "workflowRun.inspector.savingDraft": "保存中…",
    "workflowRun.inspector.discardDraft": "放弃",
    "workflowRun.loopRounds.title": "循环轮次",
    "workflowRun.loopRounds.round": "第 {{round}} 轮",
    "workflowRun.loopRounds.empty": "循环开始后会在这里显示每轮节点状态。",
    "workflowRun.artifacts.title": "成果",
    "workflowRun.artifacts.countBadge": "{{count}} 个成果",
    "workflowRun.artifacts.empty": "该步骤产出后会显示在这里。",
    "workflowRun.artifacts.kind.text": "文本",
    "workflowRun.artifacts.kind.markdown": "Markdown",
    "workflowRun.artifacts.kind.file": "文件",
    "workflowRun.artifacts.kind.diff": "Diff",
    "workflowRun.overview.label": "工作流全图俯瞰",
    "workflowRun.overview.roundBadge": "第 {{round}} 轮",
    "workflowRun.overview.regionSummary": "循环体节点：{{total}} 个",
    "workflowRun.overview.internalStart": "迭代内部开始",
    "workflowRun.overview.zoomControls": "运行画布视图控制",
    "workflowRun.overview.zoomOut": "缩小运行画布",
    "workflowRun.overview.zoomIn": "放大运行画布",
    "workflowRun.overview.fitView": "显示完整运行图",
    "workflowRun.inspector.rounds": "迭代轮次",
    "workflowRun.overview.hint": "点击节点回到舞台并聚焦该步骤",
    "workflowRun.nodeStatus.idle": "未执行",
    "workflowRun.nodeStatus.inactive": "未激活分支",
    "workflowRun.status.pending": "未运行",
    "workflowRun.status.running": "运行中",
    "workflowRun.status.awaiting_input": "等待参与",
    "workflowRun.status.retry_waiting": "等待重试",
    "workflowRun.status.failed_handled": "失败已处理",
    "workflowRun.stepBar.ready": "本轮已完成，可以完成本步骤",
    "workflowRun.stepBar.unconfirmed":
      "首轮已结束，确认后进入下一步；也可直接在下方回复",
    "workflowRun.stepBar.agentConfirmation": "智能体已标记完成，等待你的确认",
    "workflowRun.stepBar.awaitingAgentSignal": "智能体还没标记完成",
    "workflowRun.stepBar.provisional": "本轮仍在收尾，完成时会重新校验",
    "workflowRun.stepBar.userStopped": "你已停止本轮",
    "workflowRun.stepBar.abnormal": "上一轮异常结束",
    "workflowRun.stepBar.blocked": "本轮未完成",
    "workflowRun.stepBar.legacy": "本步骤还没有完成快照",
    "workflowRun.stepBar.checklistMissing": "尚未声明交付物清单",
    "workflowRun.stepBar.checklistInvalid": "交付物清单无法解析",
    "workflowRun.stepBar.checklistUnconfirmed": "交付物清单等待你的确认",
    "workflowRun.stepBar.checklistRejected": "清单项未通过完成检查",
    "workflowRun.stepCard.readyAction": "完成并进入下一步：{{next}}",
    "workflowRun.stepCard.readyLastAction": "完成当前步骤",
    "workflowRun.stepCard.continueChat": "继续对话",
    "workflowRun.stepCard.unconfirmedTitle": "等待你的确认",
    "workflowRun.stepCard.unconfirmedReason": "首轮结果尚未确认",
    "workflowRun.stepCard.unconfirmedHint":
      "本次停靠来自 workflow 的首轮自动回合，不代表本步骤已完成。如果智能体在等你回答，请直接在下方回复；也可以继续当前步骤，或确认完成。",
    "workflowRun.stepCard.confirmAgentAction": "确认并完成",
    "workflowRun.stepCard.confirmInitialAction": "确认并完成：{{next}}",
    "workflowRun.stepCard.confirmInitialLastAction": "确认并完成",
    "workflowRun.stepCard.continueStep": "继续当前步骤",
    "workflowRun.stepCard.confirmChecklistAction": "确认清单",
    "workflowRun.stepCard.retryCompleteAction": "重新完成",
    "workflowRun.nodeSession.loadErrorHint":
      "对话记录加载失败不影响节点当前状态。",
    "workflowRun.stepCard.forceAction": "仍然完成（采用当前产出）",
    "workflowRun.stepCard.forceTitle": "仍然完成当前步骤？",
    "workflowRun.stepCard.forceDescription":
      "本轮没有正常结束，当前产出可能不完整。完成后工作流会进入下一步，并记录这次强制完成。",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_failed":
      "本轮任务判定未通过。仍然完成将采用当前产出推进工作流，并在运行记录中保留本次强制放行。",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_missing":
      "本轮没有收到有效的任务判定。仍然完成将采用当前产出推进工作流，并在运行记录中保留本次强制放行。",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_expired":
      "本轮任务判定已过期，当前产出物无法按原判定复核。仍然完成将采用当前产出推进工作流，并在运行记录中保留本次强制放行。",
    "workflowRun.stepCard.verdictForceStructuredOutputMissing":
      "仍然完成将保留原始产出。结构化输出缺失，引用它的下游节点可能失败。",
    "workflowRun.stepCard.forceDescriptionUnconfirmed":
      "本轮已正常结束，但还没有你的确认。完成后会采用当前产出并进入下一步，并记录这次确认。",
    "workflowRun.stepCard.forceDescriptionUserStopped":
      "本轮由你主动停止，当前产出可能不完整。完成后工作流会进入下一步，并记录这次强制完成。",
    "workflowRun.stepCard.forceDescriptionChecklist":
      "仍然完成将覆盖清单检查（{{reasons}}），并在运行记录中留下强制完成审计；这不会把清单标记为已确认。",
    "workflowRun.stepCard.forceDescriptionAgentReported":
      "本轮已正常结束，智能体也已上报完成；当前只有清单检查阻止完成。",
    "workflowRun.stepCard.forceDescriptionChecklistConfirmed":
      "仍然完成时仍会现场检查当前已确认的清单；若强制完成覆盖了阻断项，运行记录会记下实际覆盖的原因。清单的确认状态保持不变。",
    "workflowRun.stepCard.forceConfirm": "仍然完成",
    "workflowRun.stepCard.pausedBadge": "已暂停",
    "workflowRun.stepCard.waitingBadge": "等待参与",
    "workflowRun.stepCard.abnormalBadge": "异常停靠",
    "workflowRun.stepCard.failedAttemptBadge": "节点运行失败",
    "workflowRun.stepCard.retryStep": "重试本步",
    "workflowRun.stepCard.warning.retry_without_result":
      "自动重试未返回可用结果。",
    "workflowRun.stepCard.userStoppedHint":
      "你主动停止了本轮；可以继续当前步骤，或显式采用当前产出。",
    "workflowRun.stepCard.abnormalHint":
      "上一轮异常结束；可以继续当前步骤，或显式采用当前产出。",
    "workflowRun.stepCard.stopCause.user_stopped": "你已停止本轮",
    "workflowRun.stepCard.stopCause.prompt_timed_out": "上一轮异常结束：超时",
    "workflowRun.stepCard.stopCause.stream_dropped": "上一轮异常结束：截断",
    "workflowRun.stepCard.stopCause.session_crashed":
      "上一轮异常结束：会话崩溃",
    "workflowRun.stepCard.stopCause.unknown": "上一轮异常结束：未知",
    "workflowRun.stepCard.abnormalReason.turn_stopped": "上一轮异常结束：中断",
    "workflowRun.stepCard.abnormalReason.turn_truncated":
      "上一轮异常结束：截断",
    "workflowRun.stepCard.abnormalReason.turn_refused": "上一轮异常结束：拒答",
    "workflowRun.stepCard.abnormalReason.turn_unknown": "上一轮异常结束：未知",
    "workflowRun.stepCard.abnormalReason.turn_unconfirmed": "首轮结果尚未确认",
    "workflowRun.stepCard.abnormalReason.agent_signal_pending":
      "智能体尚未上报本步骤完成",
    "workflowRun.stepCard.abnormalReason.agent_confirmation_pending":
      "智能体已上报完成，等待你的确认",
    "workflowRun.stepCard.abnormalReason.structured_invalid":
      "上一轮异常结束：结构化输出不符合",
    "workflowRun.stepCard.abnormalReason.output_missing":
      "上一轮异常结束：没有输出",
    "workflowRun.stepCard.abnormalReason.file_missing":
      "完成检查：声明的文件缺失",
    "workflowRun.stepCard.abnormalReason.file_unchanged":
      "完成检查：声明的文件未变更",
    "workflowRun.stepCard.abnormalReason.checklist_missing":
      "运行时交付物清单尚未声明",
    "workflowRun.stepCard.abnormalReason.checklist_confirmation_pending":
      "运行时交付物清单等待你的确认",
    "workflowRun.stepCard.abnormalReason.checklist_item_missing":
      "运行时交付物缺失",
    "workflowRun.stepCard.abnormalReason.checklist_item_unchanged":
      "运行时交付物未变更",
    "workflowRun.stepCard.provisional":
      "本轮仍在收尾；点完成时会按本轮重新校验，未结束会给出原因。",
    "workflowRun.stepCard.warning.empty_output":
      "本轮没有文本输出；该节点未声明输出契约，仍可完成。",
    "workflowRun.stepCard.warning.history_integrity_gap":
      "会话历史存在缺口，本轮结果可能不完整。",
    "workflowRun.stepCard.warning.file_check_unavailable":
      "没有找到节点启动时的文件基线，无法判断“必须变更”的文件；只检查了文件是否存在。",
    "workflowRun.stepCard.warning.history_unavailable":
      "无法读取会话历史，本轮结果未知。",
    "workflowRun.stepCard.warning.turn_not_settled":
      "本轮还没有在等待窗口内收敛；节点可能仍在收尾，稍后刷新会重新判定。",
    "workflowRun.stepCard.nextSeparator": "、",
    "workflowRun.stepCard.handoffPending": "下游引用了交接说明，本轮尚未提交",
    "workflowRun.stepCard.reasonSeparator": "；",
    "workflowRun.stepCard.continuePrompt":
      "请继续当前步骤。上一轮没有正常结束——{{reason}}\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueAbnormalPrompt":
      "请继续当前步骤。{{reason}}\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueUserStoppedPrompt":
      "请继续当前步骤。上一轮是我主动停止的，不是系统故障——你已停止本轮。\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueChecklistMissingPrompt":
      "请继续当前步骤。本步骤启用了运行时交付物清单，但你还没有通过宿主工具声明清单，或已保存的清单无法解析。请先用宿主的清单声明工具声明本步骤的交付物清单，再继续完成本步骤。\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueChecklistRejectedPrompt":
      "请继续当前步骤。上一次完成被拒绝：{{reason}}\n请按上述原因补齐或修改交付物后继续；只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueAgentReportedPrompt":
      "请继续当前步骤。你已上报完成，但我还没有确认，需要你继续处理本步骤。\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueAwaitingSignalPrompt":
      "请继续当前步骤。上一轮已经结束，但还没有收到你对本步骤的完成上报。\n只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.continueReadyPrompt":
      "请继续对话，暂时不要结束当前步骤。我需要补充信息后，再在工作流界面完成这一步。",
    "workflowRun.stepCard.continueUnconfirmedPrompt":
      "请继续当前步骤。首轮结果尚未确认：本轮自动回合已经结束，但还没有我的确认；如果还需要我提供信息，请直接问我。只完成本步骤，不要执行后续节点；完成后请告诉我结果，我会在工作流界面确认完成。",
    "workflowRun.stepCard.legacyAction": "完成当前步骤",
    "workflowRun.stepCard.blocker.turn_stopped": "已停止：本轮生成被中断。",
    "workflowRun.stepCard.blocker.turn_truncated": "被截断：本轮达到输出上限。",
    "workflowRun.stepCard.blocker.turn_refused":
      "拒答：智能体没有完成本轮请求。",
    "workflowRun.stepCard.blocker.turn_unknown":
      "回合未知：没有找到本轮正常结束的记录。",
    "workflowRun.stepCard.blocker.turn_unconfirmed":
      "首轮未确认：本轮已正常结束，但还没有你的确认。",
    "workflowRun.stepCard.blocker.structured_invalid":
      "结构化输出不符合：本轮输出未通过声明的结构校验。",
    "workflowRun.stepCard.blocker.output_missing":
      "没有输出：本轮没有产生声明的输出。",
    "workflowRun.stepCard.blocker.file_missing": "缺少文件：{{path}} 不存在。",
    "workflowRun.stepCard.blocker.file_unchanged":
      "文件未变更：{{path}} 与节点开始时的基线相同。",
    "workflowRun.stepCard.blocker.checklist_missing":
      "运行时交付物清单：尚未声明有效清单。",
    "workflowRun.stepCard.blocker.checklist_confirmation_pending":
      "运行时交付物清单：当前修订尚未确认。",
    "workflowRun.stepCard.blocker.checklist_item_missing":
      "运行时交付物清单：缺少 {{path}}。",
    "workflowRun.stepCard.blocker.checklist_item_unchanged":
      "运行时交付物清单：{{path}} 与节点开始时的基线相同。",
    "workflowRun.stepCard.completionRejectedTitle": "上次完成被拒绝",
    "workflowRun.checklist.title": "交付物清单",
    "workflowRun.checklist.status.missing": "未声明",
    "workflowRun.checklist.status.invalid": "数据损坏",
    "workflowRun.checklist.status.unconfirmed": "待确认",
    "workflowRun.checklist.status.confirmed": "已确认",
    "workflowRun.checklist.revision": "第 {{revision}} 次声明",
    "workflowRun.checklist.confirmedAt": "确认时间：{{time}}",
    "workflowRun.checklist.missingHint":
      "等待 Agent 在当前或后续回合声明交付物清单；也可以继续当前步骤或强制完成。",
    "workflowRun.checklist.invalidHint":
      "已保存的清单数据无法解析，按未声明处理；Agent 需重新声明。",
    "workflowRun.checklist.unconfirmedHint":
      "确认后才会按清单验收本步骤；Agent 修订清单后需要重新确认。",
    "workflowRun.checklist.staleConfirmation":
      "当前清单已修订，之前的确认已失效，请重新确认。",
    "workflowRun.checklist.corruptConfirmation":
      "已保存的确认记录无效，请重新确认当前清单。",
    "workflowRun.checklist.mustChange": "必须变更",
    "workflowRun.checklist.undecidable": "无法验证是否变更（基线不可判定）",
    "workflowRun.checklist.source": "声明来源",
    "workflowRun.checklist.sourceDeclarationId": "声明标识",
    "workflowRun.checklist.sourceAttempt": "尝试",
    "workflowRun.checklist.sourceTurn": "回合",
    "workflowRun.checklist.sourceTurnValue": "{{userSeq}} → {{endedSeq}}",
    "workflowRun.checklist.sourceDeclaredAt": "声明时间",
    "workflowRun.checklist.sourceDigest": "摘要",
    "workflowRun.checklist.diffTitle": "相对已确认的修订",
    "workflowRun.checklist.diff.added": "新增：{{path}}",
    "workflowRun.checklist.diff.removed": "移除：{{path}}",
    "workflowRun.checklist.diff.changed": "变更：{{path}}（{{fields}}）",
    "workflowRun.checklist.field.mustChange": "必须变更",
    "workflowRun.checklist.field.description": "说明",
    "workflowRun.checklist.fieldSeparator": "、",
    "workflowRun.hitl.panelLabel": "需要你的参与",
    "workflowRun.hitl.title": "确认本步理解",
    "workflowRun.hitl.hint": "填写后提交，工作流才会继续。",
    "workflowRun.hitl.submit": "提交并继续",
    "workflowRun.hitl.submitting": "提交中…",
    "workflowRun.hitl.required": "请填写此项",
    "workflowRun.hitl.selectPlaceholder": "请选择",
    "workflowRun.hitl.waitingNode": "当前等待：{{name}}",
    "workflowRun.hitl.multiWaiting": "{{count}} 个节点需要你的参与",
    "workflowRun.hitl.multiWaitingHint": "可任选一个节点完成确认",
    "workflowRun.hitl.gatesLabel": "等待参与的节点",
    "workflowRun.hitl.reopenTitle": "需要你的参与",
    "workflowRun.hitl.reopenAction": "打开",
    "workflowRun.hitl.collapseAction": "收起",
    "workflowRun.hitl.chooseHint": "选择一项以继续",
    "workflowRun.hitl.chooseRequired": "请选择「{{label}}」",
    "workflowRun.hitl.composerPlaceholder": "补充说明，Enter 发送…",
    "workflowRun.hitl.choiceOnlyPlaceholder": "在下方选择一项以继续",
    "workflowRun.hitl.toastTitle": "需要你参与",
    "workflowRun.hitl.toastDescription":
      "有节点在等待确认。可在全图找到暖色节点，或切到舞台处理。",
    "workflowRun.hitl.toastClarifyDescription":
      "模型在提问。可在全图找到暖色节点，或切到舞台回答。",
    "workflowRun.hitl.toastAction": "去处理",
    "workflowRun.hitl.sidebarBadge": "待参与",
    "workflowRun.hitl.kind.approval": "审批",
    "workflowRun.hitl.kind.feedback": "反馈",
    "workflowRun.hitl.kind.clarify": "提问",
    "workflowRun.hitl.modelQuestion": "模型提问",
    "workflowRun.hitl.timeoutAt": "截止 {{at}}",
    "workflowRun.status.succeeded": "成功",
    "workflowRun.status.failed": "失败",
    "workflowRun.status.cancelled": "已取消",
    "workflowRun.runPickWorkflow": "请先选择一个工作流。",
    "workflowRun.runName": "运行名称",
    "workflowRun.runNamePlaceholder": "输入运行名称",
    "workflowRun.runNamePlaceholderWithDefault": "默认：{{name}}",
    "workflowRun.runKickoffInput": "本次任务文本",
    "workflowRun.runKickoffInputPlaceholder": "输入本次运行的任务文本",
    "workflowRun.runKickoffInputHint": "留空则使用 Start 节点的默认任务文本。",
    "workflowRun.runInWorkspaceDescription":
      "将在当前工作区中创建“{{name}}”的工作流运行。",
    "workflowRun.createRun": "创建运行",
    "workflowRun.disambiguation.title": "工作流存在同名 Skill 歧义",
    "workflowRun.disambiguation.description":
      "以下技能名称同时匹配多个来源。请为每个技能选择一个可用来源，确认后将改写草稿并发布新版本以启动运行。",
    "workflowRun.disambiguation.editorOnlyDescription":
      "以下技能名称同时匹配多个来源。当前草稿存在未发布改动或目标不是最新已发布版本，为避免误发未确认改动，请前往编辑器处理。",
    "workflowRun.disambiguation.multiSkillPlugin":
      "以下节点引用了包含多个 Skill 的插件，无法自动选择具体 Skill：{{nodes}}。请前往编辑器处理。",
    "workflowRun.disambiguation.noAvailableCandidate":
      "以下节点的同名 Skill 没有可用候选：{{nodes}}。请前往编辑器处理。",
    "workflowRun.disambiguation.historicalSnapshot":
      "目标是历史快照，请前往编辑器处理当前草稿。",
    "workflowRun.disambiguation.resumeEditorRequired":
      "续跑不会自动改写或发布工作流，请前往编辑器处理当前草稿。",
    "workflowRun.disambiguation.unpublishedDraft":
      "当前草稿存在未发布改动，请前往编辑器处理。",
    "workflowRun.disambiguation.affectedNodes":
      "涉及 {{count}} 个节点：{{nodes}}",
    "workflowRun.disambiguation.sourceLocal": "本地技能",
    "workflowRun.disambiguation.sourcePlugin": "插件：{{plugin}}",
    "workflowRun.disambiguation.statusUnavailable": "不可用",
    "workflowRun.disambiguation.statusUnknown": "读取失败",
    "workflowRun.disambiguation.confirm": "改写并发布后创建运行",
    "workflowRun.disambiguation.confirming": "正在发布并创建运行…",
    "workflowRun.disambiguation.retryWithPublished": "使用已发布新版本重试",
    "workflowRun.disambiguation.openEditor": "前往编辑器",
    "workflowRun.disambiguation.refresh": "重新检查",
    "workflowRun.disambiguation.candidateUnavailable":
      "所选技能候选已失效，请重新检查后再选择。",
    "workflowRun.disambiguation.baselineConflict":
      "草稿存在未发布改动或已发布版本发生变化，未写入草稿。请前往编辑器处理。",
    "workflowRun.disambiguation.preflightFailed":
      "改写后的工作流未通过完整技能预检，未写入草稿，请前往编辑器处理：{{detail}}",
    "workflowRun.disambiguation.saveEditorFailed":
      "保存编辑器中未保存的草稿失败，已取消改写。",
    "workflowRun.disambiguation.publishedStartFailed":
      "新版本已发布，但创建运行失败：{{detail}}。可点击下方按钮直接用新版本重试，不会重复发版。",
    "workflowRun.disambiguation.noMatches":
      "未找到可改写的歧义引用，请重新检查。",
    "workflowRun.staleLocalSkill.repaired":
      "本地 Skill「{{names}}」的旧引用已自动更新，并发布新版本。",
    "workflowRun.staleLocalSkill.autoRepairFailed":
      "自动更新本地 Skill 引用失败：{{detail}}。请在编辑器中更新后再运行。",
    "workflowRun.staleLocalSkill.coexistingAmbiguity":
      "工作流同时存在同名 Skill 歧义与旧版本地 Skill 绑定，不会自动修复或弹出消歧弹窗，请在编辑器中统一更新受影响节点后再运行。",
    "workflowRun.staleLocalSkill.missingCandidate":
      "工作流仍绑定旧版本地 Skill「{{names}}」，当前没有可用的同名本地 Skill。请在编辑器中更新，或到 Skills 页导入同名本地 Skill 后再运行。",
    "workflowRun.staleLocalSkill.unavailableCandidate":
      "工作流仍绑定旧版本地 Skill「{{names}}」，当前同名本地 Skill 不可用。请到 Skills 页修复或重新导入，或在编辑器中替换后再运行。",
    "workflowRun.staleLocalSkill.editorRequired":
      "请在编辑器中更新受影响节点后再运行。",
    "workflowRun.resume.localSkillGuidance":
      "当前运行冻结了旧的本地 Skill 绑定；即使已重新导入同名本地 Skill 也不会自动切换。请在编辑器中更新该节点后启动新运行。",
    "workflowRun.resume.localSkillReimportGuidance":
      "重新导入同名本地 Skill「{{name}}」后即可继续本次运行。",
    "workflowRun.runRequiredName": "请填写运行名称。",
    "workflowRun.modelRoute": "模型选择记录",
    "workflowRun.modelRequested": "节点偏好",
    "workflowRun.route.explicit": "沿用指定模型",
    "workflowRun.route.retry": "沿用上次尝试的模型",
    "workflowRun.route.code": "使用 CodeAgent 默认模型",
    "workflowRun.route.personal": "使用个人默认 Agent",
    "workflowRun.route.available": "使用其他可用 Agent",
    "workflowRun.route.notReady": "未安装或不可用",
    "workflowRun.route.startup": "会话启动失败",
    "workflowRun.route.model": "原模型不可用",
    "workflowRun.route.recover":
      "请先安装或启用允许使用的 Agent，确认已登录且有可用模型，再从失败处继续。",
    "workflowRun.route.unavailable": "没有可用组合",
    "workflowRun.allowAgentSwitch": "本次运行允许切换到其他已启用的 Agent",
    "workflowRun.modelSwitched": "原模型不可用，已切换到 {{agent}} · {{model}}",
    "workflowRun.injectLastFailure": "节点重跑时把上次失败原因告诉智能体",
    "workflowRun.kickoffInput": "启动输入（可选）",
    "workflowRun.kickoffPlaceholder": "例如：审查当前分支的未提交改动",
    "workflowRun.startConfirm": "启动",
    "workflowRun.starting": "启动中…",
    "workflowRun.startFailed": "启动失败。",
    "workflowRun.startInputsDescription":
      "填写 Start 节点声明的变量，然后开始本次运行。",
    "workflowRun.startInputsEmpty": "此工作流没有需要填写的启动变量。",
    "workflowRun.inputOptional": "可选",
    "workflowRun.inputRequired": "必填",
    "workflowRun.inputRequiredError": "请填写此项。",
    "workflowRun.selectPlaceholder": "请选择",
    "workflowRun.cancelFailed": "停止运行失败。",
    "workflowRun.rerunFailed": "重新运行失败。",
    "workflowRun.resumeFailed": "从失败处继续失败。",
    "workflowRun.errorKind.missing_agent_ref": "节点未指定智能体",
    "workflowRun.errorHint.missing_agent_ref":
      "在工作流里给该节点选择一个智能体后发布新版本",
    "workflowRun.errorKind.workflow_model_not_found": "模型不可用",
    "workflowRun.errorHint.workflow_model_not_found":
      "暂无可用模型。请检查 Agent 登录状态和可用额度，然后续跑。",
    "workflowRun.errorKind.missing_agent_config": "智能体配置缺失",
    "workflowRun.errorHint.missing_agent_config":
      "检查该智能体是否仍然存在并已配置",
    "workflowRun.errorKind.invalid_run_payload": "运行的冻结数据无效",
    "workflowRun.errorHint.invalid_run_payload":
      "该运行的快照已损坏，请从头重新运行",
    "workflowRun.errorKind.prompt_template": "提示词模板无法渲染",
    "workflowRun.errorHint.prompt_template": "修正模板中引用的变量后发布新版本",
    "workflowRun.errorKind.structured_output": "结构化输出不合格",
    "workflowRun.errorKind.task_verdict_failed": "任务未达标",
    "workflowRun.errorKind.task_verdict_missing": "未收到任务判定",
    "workflowRun.errorKind.task_verdict_expired": "任务判定已过期",
    "workflowRun.status.task_blocked": "任务阻塞",
    "workflowRun.taskVerdict.passed": "判定已通过",
    "workflowRun.taskVerdict.failed": "任务未达标",
    "workflowRun.taskVerdict.missing": "Agent 未提交任务判定",
    "workflowRun.taskVerdict.expired":
      "产出物已变化或无法复核，请继续当前步骤重新判定",
    "workflowRun.taskVerdict.additionalPrompt": "补充提示词（可选）",
    "workflowRun.taskVerdict.retry": "重试节点",
    "workflowRun.taskVerdict.force": "强制放行",
    "workflowRun.taskVerdict.forceDescription":
      "放行将把本次产出交给下游，并在运行记录中保留这次操作。",
    "workflowRun.taskVerdict.cannotForce": "产出不符合输出契约，请重试节点。",
    "workflowRun.errorHint.structured_output":
      "智能体的回复不符合输出结构；可直接续跑让它带着失败信息重试，或调整提示词/输出结构后发布新版本",
    "workflowRun.errorHintWithoutInjection.structured_output":
      "智能体的回复不符合输出结构；可直接续跑让它按原提示词重试，或调整提示词/输出结构后发布新版本",
    "workflowRun.errorKind.missing_skill_materialization": "技能未就绪",
    "workflowRun.errorHint.missing_skill_materialization":
      "确认该技能包仍存在于目录中且包含有效的 SKILL.md 后再续跑",
    "workflowRun.errorKind.session_ended_without_stop_reason": "会话异常结束",
    "workflowRun.errorHint.session_ended_without_stop_reason":
      "通常是临时故障，可直接续跑",
    "workflowRun.errorKind.session_binding_rejected": "会话未能建立",
    "workflowRun.errorHint.session_binding_rejected":
      "通常是临时故障，可直接续跑",
    "workflowRun.errorKind.baseline_persist": "工作区基线保存失败",
    "workflowRun.errorHint.baseline_persist": "检查磁盘空间与权限后续跑",
    "workflowRun.errorKind.repository": "数据库操作失败",
    "workflowRun.errorHint.repository": "通常是临时故障，可直接续跑",
    "workflowRun.errorKind.session": "智能体会话失败",
    "workflowRun.errorHint.session": "检查智能体进程与网络后续跑",
    "workflowRun.errorKind.agent_refusal": "智能体拒绝了请求",
    "workflowRun.errorHint.agent_refusal":
      "智能体拒绝了请求；可直接续跑让它带着失败信息重试，或调整提示词后发布新版本",
    "workflowRun.errorHintWithoutInjection.agent_refusal":
      "智能体拒绝了请求；可直接续跑让它按原提示词重试，或调整提示词后发布新版本",
    "workflowRun.errorKind.unknown_stop_reason": "未知的停止原因",
    "workflowRun.errorHint.unknown_stop_reason":
      "智能体以本版本 Ora 不认识的方式停止，请升级 Ora 或更换智能体",
    "workflowRun.errorKind.interrupted_by_restart": "被应用重启打断",
    "workflowRun.errorHint.interrupted_by_restart":
      "应用重启时该节点仍在运行，可直接续跑",
    "workflowRun.errorKind.multiple_outputs": "多个输出节点同时完成",
    "workflowRun.errorHint.multiple_outputs":
      "工作流结构有误，修正分支后发布新版本",
    "workflowRun.errorKind.condition_evaluation": "条件无法判断",
    "workflowRun.errorHint.condition_evaluation":
      "条件引用的变量缺失或无效，修正后发布新版本",
    "workflowRun.errorKind.script_non_zero_exit": "脚本退出码非零",
    "workflowRun.errorHint.script_non_zero_exit":
      "查看标准错误输出并修正脚本逻辑，或调整节点重试策略",
    "workflowRun.errorKind.script_timeout": "脚本执行超时",
    "workflowRun.errorHint.script_timeout":
      "优化脚本耗时或调大节点超时时间后重试",
    "workflowRun.errorKind.script_runtime_error": "脚本运行环境异常",
    "workflowRun.errorHint.script_runtime_error":
      "本地子进程启动或 I/O 异常，可直接重试",
    "workflowRun.errorKind.script_interpreter_not_found": "未找到脚本解释器",
    "workflowRun.errorHint.script_interpreter_not_found":
      "请在本机安装对应解释器并确保其位于 PATH 中",
    "workflowRun.errorKind.script_file_not_found": "脚本文件或工作目录不存在",
    "workflowRun.errorHint.script_file_not_found":
      "检查工作区相对路径配置，确保文件存在且未越界",
    "workflowRun.errorKind.script_output_schema_mismatch":
      "脚本输出不符合 Schema",
    "workflowRun.errorHint.script_output_schema_mismatch":
      "检查脚本返回的 JSON 字段名称与类型是否与节点输出声明一致",
    "workflowRun.errorKind.script_invalid_config": "脚本节点配置无效",
    "workflowRun.errorHint.script_invalid_config":
      "检查节点输入映射与脚本配置，修正后发布新版本",
    "workflowRun.errorKind.script_stop_unconfirmed": "脚本进程树停止未确认",
    "workflowRun.errorHint.script_stop_unconfirmed":
      "无法确认脚本及其子进程已完全退出，已阻止自动重试；请检查本机残留进程后再手动处理",
    "workflowRun.errorKind.script_origin_blocked":
      "已阻止运行非本地来源的脚本工作流",
    "workflowRun.errorHint.script_origin_blocked":
      "当前阶段仅允许本地新建的工作流运行脚本节点；请将脚本节点放到本地新建的工作流中运行",
    "workflowRun.errorAttempt": "第 {{count}} 次尝试",
    "workflowRun.errorNotResumableHint":
      "这类失败通常源于工作流本身，直接续跑很可能再次失败；建议修改工作流后重新运行。",
    "workflowRun.errorInjectedResumeHint":
      "同版本续跑时，Ora 会把这次失败的类型、原因和上次输出告诉智能体让它重试；若仍失败，再修改工作流并发布新版本。",
    "workflowRun.errorResumeWithoutInjectionHint":
      "本次运行关闭了失败信息注入：同版本续跑时，智能体不会得知这次失败的原因；若仍失败，再修改工作流并发布新版本。",
    "workflowRun.injectedFailure.title": "本次尝试注入的上次失败信息",
    "workflowRun.resumeFromTopHint": "可在顶部点「从失败处继续」重跑这个节点",
    "workflowRun.nodeFromOlderSnapshotHint":
      "此节点的结果来自本运行之前使用的版本（续跑时已切换版本）",
    "workflowRun.aiDiagnosis.run": "让 AI 分析",
    "workflowRun.aiDiagnosis.running": "AI 正在分析…",
    "workflowRun.aiDiagnosis.rerun": "重新分析",
    "workflowRun.aiDiagnosis.title": "AI 推测（{{model}}）",
    "workflowRun.aiDiagnosis.disclaimer":
      "这是模型的推测，不参与任何自动判断。",
    "workflowRun.retryWait.label":
      "等待重试（第 {{attempt}}/{{max}} 次），{{seconds}} 秒后开始",
    "workflowRun.retryWait.labelStarting":
      "等待重试（第 {{attempt}}/{{max}} 次），即将开始",
    "workflowRun.retryWait.attempt": "等待重试（第 {{attempt}}/{{max}} 次）",
    "workflowRun.retryWait.countdown": "{{seconds}} 秒后开始",
    "workflowRun.retryWait.starting": "即将开始",
    "workflowRun.retryWait.sessionPending":
      "上一次尝试失败，Ora 会自动重新运行这个节点；新一次尝试开始后，这里会显示它的会话。",
    "workflowRun.failedAttempts.title": "之前失败的尝试",
    "workflowRun.failedAttempts.replacedByRetry": "已自动重试",
    "workflowRun.failedAttempts.replacedByScheduledRetry":
      "已安排自动重试（未开始）",
    "workflowRun.failedAttempts.replacedByResume": "已手动续跑",
    "workflowRun.failedAttempts.beforeRestart": "从头重新运行前",
    "workflowRun.failedAttempts.otherContainerExecution":
      "其他或未关联的容器执行",
    "workflowRun.failedAttempts.rootCause": "底层原因",
    "workflowRun.failedAttempts.chain": "完整错误链（{{levels}} 层）",
    "workflowRun.retry.exhausted_one": "已自动重试 {{count}} 次，仍然失败",
    "workflowRun.retry.exhausted_other": "已自动重试 {{count}} 次，仍然失败",
    "workflowRun.retry.abandoned": "运行在等待自动重试时结束，这次重试没有开始",
    "workflowRun.retry.notStarted": "这次自动重试已安排，但没有开始",
    "workflowRun.retry.bound":
      "指令可能已发送，不再自动重试。续跑前请核对执行结果。",
    "workflowRun.retry.kindNotRetried": "这类失败不会自动重试",
  },
  "en-US": {
    "workflowRun.stage.empty": "No nodes",
    "workflowRun.stage.skipped": "Skipped",
    "workflowRun.stage.unknown": "Undetermined",
    "workflowRun.stage.settled": "Settled",
    "workflowRun.stage.item": "Item",
    "workflowRun.stage.round": "Round",
    "workflowRun.stage.root": "Root",
    "workflowRun.stage.unstarted": "Not started",
    "workflowRun.loopExit.completed": "Loop ended through an exit node",
    "workflowRun.loopView.result": "Loop results",
    "workflowRun.loopView.overview": "Round overview",
    "workflowRun.loopView.progress":
      "{{count}} rounds started / maximum {{max}}",
    "workflowRun.loopView.empty": "Waiting for the first round",
    "workflowRun.loopView.running": "Running",
    "workflowRun.loopView.waiting": "Awaiting input",
    "workflowRun.loopView.finishing": "Finishing loop",
    "workflowRun.loopView.continue": "Completed · continuing",
    "workflowRun.loopView.exit": "Completed · exit node reached",
    "workflowRun.loopView.condition": "Completed · end condition met",
    "workflowRun.loopView.maxIterations":
      "Maximum rounds reached; continuing workflow",
    "workflowRun.loopView.completed": "Completed",
    "workflowRun.loopView.failed": "Failed",
    "workflowRun.loopView.cancelled": "Cancelled",
    "workflowRun.loopView.outputPending":
      "No final output yet. Open the conversation to view execution.",
    "workflowRun.loopView.resultPending": "Loop results are not available yet",
    "workflowRun.conditionView.conditions": "Branch conditions",
    "workflowRun.conditionView.matched": "Selected this round",
    "workflowRun.conditionView.selected": "Selected branch: {{branch}}",
    "workflowRun.conditionView.result": "Decision result",
    "workflowRun.conditionView.else":
      "Take the default branch when none of the conditions match",
    "workflowRun.conditionView.unavailable":
      "Evaluation completed; this run record does not expose the selected branch.",
    "workflowRun.conditionView.pending": "Waiting for condition evaluation",
    "workflowRun.conditionView.failed": "Condition evaluation failed",
    "workflowRun.conditionView.cancelled": "Condition evaluation cancelled",
    "workflowRun.loopView.recordedNodes": "Nodes executed this round",
    "workflowRun.loopView.unexecutedNodes":
      "Not executed this round ({{count}})",
    "errors.workflow_no_published_snapshot":
      "The workflow has no published snapshot.",
    "errors.workflow_run_cannot_use_draft_snapshot":
      "Workflow runs cannot use a draft snapshot.",
    "errors.workflow_run_not_found": "Workflow run not found.",
    "errors.workflow_run_active": "The workflow run is still active.",
    "workflowRun.workflowDeleted": "Workflow deleted",
    "errors.workflow_run_workflow_deleted":
      "The workflow was deleted. You can view or delete this run.",
    "workflowRun.archiveCheckpoint": "Pre-rollback checkpoint: {{checkpoint}}",
    "errors.workflow_run_graph_parse": "Failed to parse the workflow graph.",
    "errors.workflow_run_validation": "Workflow run validation failed.",
    "errors.workflow_executor_required":
      "Choose an Agent and model for these nodes in the draft, then republish and run: {{nodes}}",
    "errors.workflow_run_input_invalid":
      "Invalid input for start variable '{{variable}}': {{reason}}",
    "workflowRun.localSkillName": "{{name}} (local)",
    "errors.workflow_local_skill_read_failed":
      'Could not read the local Skill "{{localSkillName}}" required by node "{{nodeTitle}}". Check the disk or permissions, then retry once the Skill is readable.',
    "errors.workflow_skill_not_found":
      "The skill {{skillId}} required by node '{{nodeTitle}}' is unavailable. Install or restore the skill, then retry.",
    "errors.workflow_skill_ambiguous":
      "The skill name '{{skillRef}}' referenced by node '{{nodeTitle}}' is ambiguous and matches multiple skills ({{candidates}}). Select a specific skill for this node, then retry.",
    "errors.workflow_mcp_not_found":
      "The MCP {{mcpId}} required by node '{{nodeTitle}}' is unavailable. Install or repair the MCP plugin, then retry.",
    "errors.workflow_script_interpreter_not_found":
      "The {{runtime}} script interpreter required by node '{{nodeTitle}}' was not found in PATH. Install it and ensure it is on PATH, then retry.",
    "errors.workflow_role_not_found": "Workflow role not found.",
    "errors.workflow_run_start_failed": "Failed to start the workflow run.",
    "errors.workflow_script_origin_blocked":
      "This non-local workflow contains unconfirmed script nodes. Review and confirm the script content and execution configuration before running.",
    "errors.script_invalid_config":
      "This workflow was imported or its origin is unknown. Script node “{{nodeTitle}}” cannot use custom environment variables {{keys}}. Remove them in the editor and pass business parameters through scriptConfig.inputs.",
    "workflowRun.scriptConfirm.title": "Confirm External Script Execution",
    "workflowRun.scriptConfirm.description":
      "This workflow comes from an external or unknown source ({{origin}}) and contains script nodes that execute directly in your local workspace. Review each script and its execution configuration before continuing.",
    "workflowRun.scriptConfirm.bindingNotice":
      "Confirmation is bound to the exact script content and execution configuration shown below. Any later change to the script, target file, or settings invalidates this confirmation.",
    "workflowRun.scriptConfirm.loading": "Loading scripts for review…",
    "workflowRun.scriptConfirm.loadFailed":
      "Failed to load script confirmation details. Please try again.",
    "workflowRun.scriptConfirm.confirmedBadge": "Confirmed",
    "workflowRun.scriptConfirm.unconfirmedBadge": "Needs review",
    "workflowRun.scriptConfirm.applicableScope": "Applies to: {{scope}}",
    "workflowRun.scriptConfirm.sourceInline": "Inline script",
    "workflowRun.scriptConfirm.sourceWorkspaceFile": "Workspace file",
    "workflowRun.scriptConfirm.filePath": "File path",
    "workflowRun.scriptConfirm.workingDir": "Working dir",
    "workflowRun.scriptConfirm.args": "Args",
    "workflowRun.scriptConfirm.timeout": "Timeout",
    "workflowRun.scriptConfirm.fileTruncated":
      "This script exceeds 64 KiB and cannot be fully reviewed or confirmed.",
    "workflowRun.scriptConfirm.invalidEncoding":
      "Save the script as UTF-8 and try again.",
    "workflowRun.scriptConfirm.inputs": "Input bindings",
    "workflowRun.scriptConfirm.retry": "Automatic retry",
    "workflowRun.scriptConfirm.retryDetails":
      "Up to {{maxRetries}} retries, with an initial delay of {{initialDelaySeconds}} seconds",
    "workflowRun.scriptConfirm.retryDisabled": "Disabled",
    "workflowRun.scriptConfirm.executionProfile": "Execution profile",
    "workflowRun.scriptConfirm.fileMissing":
      "Target script file was not found in the workspace. Unknown script content cannot be confirmed.",
    "workflowRun.scriptConfirm.fileInvalidPath":
      "Script file path escapes the workspace boundary and cannot be confirmed.",
    "workflowRun.scriptConfirm.restoreUnreviewable":
      "Rollback changes the script path or Git file conversion rules, so the restored content cannot be accurately previewed. Select a different rollback mode and try again.",
    "workflowRun.scriptConfirm.confirmAction": "Confirm & Continue",
    "workflowRun.scriptConfirm.confirming": "Confirming…",
    "workflowRun.scriptConfirm.origin.file_import": "File import",
    "workflowRun.scriptConfirm.origin.package_import": "Package import",
    "workflowRun.scriptConfirm.origin.marketplace": "Marketplace plugin",
    "workflowRun.scriptConfirm.origin.unknown": "Unknown source",
    "errors.workflow_run_cancel_teardown_pending":
      "Previous node execution is still stopping or being cleaned up. Wait for teardown to finish and try again.",
    "errors.workflow_run_cancel_teardown_unconfirmed":
      "Previous node execution has not been confirmed stopped and cleaned up, so restart, resume, and debug are blocked. Try again once cleanup finishes. If stopping cannot be confirmed, check for leftover processes and restart Desktop.",
    "errors.workflow_run_not_restartable":
      "The workflow run cannot be restarted.",
    "errors.workflow_run_not_resumable":
      "The workflow run cannot be resumed from failure right now.",
    "errors.workflow_recovery_git_unsupported":
      "The current Git ({{gitVersion}}) cannot safely verify this file recovery. Upgrade to Git {{minimumVersion}} or newer and try again.",
    "workflowRun.recovery.gitUnsupportedPath": "Affected file: {{path}}",
    "errors.workflow_snapshot_incompatible_with_resume":
      "The new version is incompatible with this run and cannot be used to resume: {{reason}}",
    "errors.workflow_run_not_editable":
      "The workflow run is not editable right now.",
    "errors.workflow_node_not_found": "Workflow node not found.",
    "errors.workflow_node_not_awaiting_input":
      "Refresh the run and confirm the current attempt if it is still awaiting input.",
    "errors.workflow_node_incomplete":
      "This turn is incomplete. Continue it or complete it with an explicit force.",
    "errors.workflow_node_turn_changed":
      "The current turn changed. Refresh the run and try again.",
    "errors.workflow_node_output_changed":
      "This turn's output changed. Refresh the run and try again.",
    "errors.workflow_node_signal_changed":
      "This turn's completion signal changed. Refresh the run and try again.",
    "errors.workflow_node_checklist_changed":
      "The deliverable checklist changed. Refresh the run and try again.",
    "errors.workflow_node_not_diagnosable":
      "AI analysis is only available for a failed agent node.",
    "errors.workflow_debug_stale_preview":
      "The run moved on and this preview is stale. Preview again before confirming.",
    "errors.workflow_debug_operation_active":
      "The run is still settling an earlier debug stop. Try again once it has finished.",
    "errors.workflow_debug_request_conflict":
      "This request key already names another preview. Start a new confirmation.",
    "errors.workflow_debug_patch_invalid":
      "This edit was rejected at {{path}}: {{reason}}",
    "errors.workflow_debug_target_rejected":
      "The selected execution cannot be debugged: {{reason}}",
    "workflowRun.debug.reason.input_not_recorded":
      "The input for this attempt was not recorded. Select an attempt with recorded input.",
    "workflowRun.debug.reason.invalid_target":
      "Select a current attempt or a reachable position in this run.",
    "workflowRun.debug.reason.prerequisites_not_ready":
      "Node {{node}} in {{scope}} is not ready for its first dispatch. Check its prerequisites ({{prerequisites}}).",
    "workflowRun.debug.reason.live_round_required":
      "Select a live round of Loop {{node}}.",
    "workflowRun.debug.reason.round_exited":
      "Round {{round}} of Loop {{node}} has already exited. Select a live round.",
    "workflowRun.debug.reason.position_field_required":
      "Supply {{field}} for foreach member {{node}}.",
    "workflowRun.debug.reason.container_input_missing":
      "The frozen input for {{node}} is unavailable. Select an execution with recorded input.",
    "workflowRun.debug.reason.item_out_of_range":
      "Index {{index}} does not identify the bound, unsettled item of {{node}}. Select its current item.",
    "workflowRun.debug.reason.before_baseline":
      "Attempt {{attempt}} used revision {{revision}}, before baseline {{baseline}}. Select an attempt from the current snapshot.",
    "workflowRun.debug.reason.loop_exit_cleanup_pending":
      "LoopExit cleanup is still in progress. Wait for it to finish before previewing this edit.",
    "workflowRun.debug.reason.loop_exit_recovery_required":
      "The Loop round ended without confirmation that its cancelled siblings stopped. Use ordinary failure recovery to resume the run.",
    "workflowRun.debug.reason.variable_unavailable":
      "Check that {{variable}} is declared and has a recorded value at this position.",
    "workflowRun.debug.reason.invalid_variable_path":
      "Check the field path in variable reference {{variable}}.",
    "workflowRun.debug.reason.comparison_type_mismatch":
      "Check the type of {{variable}} and its comparison value for operator {{operator}}.",
    "workflowRun.debug.reason.expected_text": "Enter a text value.",
    "workflowRun.debug.reason.expected_selector":
      "Select a variable using a list of field names.",
    "workflowRun.debug.reason.expected_integer":
      "Enter a non-negative integer.",
    "workflowRun.debug.reason.expected_object":
      "Supply a configuration object.",
    "workflowRun.debug.reason.field_not_editable":
      "Choose an editable configuration field.",
    "workflowRun.debug.reason.field_missing":
      "Select a field that exists in this configuration.",
    "workflowRun.debug.reason.empty_patch":
      "Change at least one configuration field.",
    "workflowRun.debug.reason.root_array_required":
      "Select an array variable declared at the root.",
    "workflowRun.debug.reason.expected_array":
      "Assign an array to {{variable}} at the selected position.",
    "workflowRun.debug.reason.array_exceeds_limit":
      "Select an array for {{variable}} with at most {{limit}} items.",
    "workflowRun.loading": "Loading run…",
    "workflowRun.unrecognizedNodes":
      "{{count}} nodes use an unrecognized type ({{kinds}}). They are not spare nodes kept on purpose and are left off the execution path.",
    "workflowRun.placeholderTitle": "Workflow run workspace",
    "workflowRun.placeholderSubtitle": "Run workspace",
    "workflowRun.placeholderBody":
      "Follow the focused act on Theater, or survey the full path on Overview.",
    "workflowRun.field.status": "Status",
    "workflowRun.field.nodes": "Nodes",
    "workflowRun.field.progress": "Progress",
    "workflowRun.field.currentNode": "Current node",
    "workflowRun.field.startedAt": "Started",
    "workflowRun.field.finishedAt": "Finished",
    "workflowRun.field.fileChanges": "File changes",
    "workflowRun.field.fileChangesUnavailable":
      "File changes for this step could not be determined. Check Changes for the current workspace diff.",
    "workflowRun.progressValue": "{{done}} / {{total}}",
    "workflowRun.currentNodeIdle": "Waiting to start",
    "workflowRun.currentNodeDone": "All nodes finished",
    "workflowRun.currentNodeCancelled": "Cancelled",
    "workflowRun.cancelAction": "Cancel run",
    "workflowRun.startAction": "Start",
    "workflowRun.runAgainAction": "Run again from start",
    "workflowRun.resumeFromFailure": "Resume from failure",
    "workflowRun.resume.title": "Resume from failure",
    "workflowRun.resume.description":
      "Succeeded nodes will not run again. First decide what to do with the files the failed nodes changed:",
    "workflowRun.resume.keep": "Keep the worktree as it is (default)",
    "workflowRun.resume.nodeFiles":
      "Roll back only the files the failed nodes changed",
    "workflowRun.resume.checkpoint": "Roll back everything to the checkpoint",
    "workflowRun.resume.nodeSummary":
      "Node {{nodeId}}: the node recorded {{nodeFiles}} files; {{total}} changes since the checkpoint, {{extra}} of which are not in the node record (possibly edited by hand after the failure)",
    "workflowRun.resume.reason.no_checkpoint":
      "No checkpoint was recorded for this node",
    "workflowRun.resume.reason.siblings_ran_after_checkpoint":
      "Other nodes ran after the checkpoint; a full rollback would erase their work",
    "workflowRun.resume.reason.not_resumable": "This run cannot be resumed",
    "workflowRun.resume.reason.ambiguous_checkpoint_order":
      "The earliest checkpoint among parallel nodes cannot be determined; full rollback could restore an intermediate version",
    "workflowRun.resume.rollbackUnavailable.composite_region":
      "The failure is inside an iteration; keep the worktree or roll back to the checkpoint taken before the iteration started",
    "workflowRun.resume.rollbackUnavailable.no_file_changes":
      "The failed node did not record file changes that can be rolled back",
    "workflowRun.resume.rollbackUnavailable.ambiguous_parallel_file_changes":
      "The blocked node's recorded changes may include work from parallel nodes or other runs, so node-file rollback is unsafe",
    "workflowRun.resume.compositeRestart":
      'Iteration node "{{name}}" will restart from its first round',
    "workflowRun.resume.backupFailure":
      "Cannot fully back up {{path}} before rollback ({{reason}}). No rollback was performed. You can still choose Keep and resume.",
    "workflowRun.resume.backupReason.unsupported_path":
      "the path or link cannot be handled safely",
    "workflowRun.resume.backupReason.missing_from_checkpoint":
      "the checkpoint omits the file or does not preserve its existence; check Git ignore rules",
    "workflowRun.resume.backupReason.transformed_bytes":
      "Git filters, encoding or line-ending conversions change the original bytes",
    "workflowRun.resume.backupReason.attribute_context":
      "changing Git attributes make the original bytes unverifiable",
    "workflowRun.resume.backupReason.verification_failed":
      "the original bytes could not be verified from the Git checkpoint",
    "workflowRun.recovery.unbackedPath":
      "The recovery snapshot could not back up {{path}} without losing content. Save the file somewhere safe and check the relevant .gitattributes, Git ignore, filter or line-ending settings, then preview again.",
    "workflowRun.recovery.close": "Close",
    "workflowRun.recovery.action": "Recover files",
    "workflowRun.recovery.title": "Recover the pre-rollback worktree",
    "workflowRun.recovery.description":
      "The resume did not complete. Worktree files may have been fully or partially rolled back. Review and confirm the files to recover.",
    "workflowRun.recovery.preview": "Preview file changes",
    "workflowRun.recovery.restore": "Restore confirmed files",
    "workflowRun.recovery.restorePath": "Restore {{path}}",
    "workflowRun.recovery.deletePath": "Delete {{path}}",
    "workflowRun.recovery.noChanges": "No files need recovery.",
    "workflowRun.recovery.done":
      "Files recovered. Pre-restore checkpoint: {{checkpoint}}",
    "workflowRun.recovery.failedSnapshot":
      "Pre-restore checkpoint: {{checkpoint}}",
    "workflowRun.recovery.reviewAgain":
      "The files or run state may have changed. Preview again.",
    "workflowRun.resume.confirmedPaths": "Files to change",
    "workflowRun.resume.refreshPreview": "Refresh preview",
    "workflowRun.resume.reason.files_unconfirmed":
      "The current paths or contents could not be safely confirmed. Keep the existing files.",
    "workflowRun.resume.safetyNote":
      "A checkpoint is saved automatically before rollback, so you can undo.",
    "workflowRun.resume.loadingPreview": "Reading changes…",
    "workflowRun.resume.previewFailed": "Could not read the changes.",
    "workflowRun.resume.confirm": "Resume from failure",
    "workflowRun.inspector.attemptId": "Execution record ID",
    "workflowRun.debug.attempt": "Inspect execution {{id}}",
    "workflowRun.debug.attemptRevision": "Revision at dispatch: {{revision}}",
    "workflowRun.debug.superseded": "This attempt was superseded.",
    "workflowRun.debug.recordedConfig": "Configuration at dispatch",
    "workflowRun.debug.unrecorded":
      "This execution has no recorded configuration.",
    "workflowRun.debug.history": "Debug history for this run",
    "workflowRun.debug.empty":
      "No debug operations have been accepted for this run.",
    "workflowRun.debug.refresh": "Refresh run records",
    "workflowRun.debug.keep": "Results to keep",
    "workflowRun.debug.invalidate": "Results to invalidate",
    "workflowRun.debug.stop": "Attempts to stop first",
    "workflowRun.debug.schedule": "Work to run or repeat",
    "workflowRun.debug.item": "Item {{item}}",
    "workflowRun.debug.selectedBranch": "Selected branch: {{branch}}",
    "workflowRun.debug.branch": "Predicted branch: {{branch}}",
    "workflowRun.debug.members": "Member configuration for the new container",
    "workflowRun.debug.files":
      "Workspace files are kept. The run may read files from an earlier attempt.",
    "workflowRun.debug.repeat":
      "External actions such as sending messages may repeat.",
    "workflowRun.debug.stopping": "Waiting for earlier attempts to stop.",
    "workflowRun.debug.draftMoved":
      "The selection moved. This draft still edits the original execution. Return to it to preview, or close the editor and select a new position.",
    "workflowRun.debug.reselect":
      "The selected execution changed. Close the editor, select a position and preview again.",
    "workflowRun.debug.close": "Close editor",
    "workflowRun.debug.edit": "Edit and resume from here",
    "workflowRun.debug.confirm": "Confirm and resume",
    "workflowRun.debug.uncertain":
      "Confirmation was not received. Retry this request or check this run’s debug history.",
    "workflowRun.debug.applied": "Revision {{revision}} is in effect.",
    "workflowRun.debug.stopFailed":
      "Could not stop: {{reason}}. Unsettled attempts: {{ids}}. Refresh run records.",
    "workflowRun.debug.inputSource": "Execution supplying the dispatch input",
    "workflowRun.debug.firstAttempt":
      "First execution of the previously undispatched position",
    "workflowRun.resume.revisionReset":
      "Switching versions stops applying this run’s configuration edits. Earlier attempts remain in its history.",
    "workflowRun.resume.switchPublished":
      "Resume with the currently published version {{version}} (this run uses {{current}})",
    "workflowRun.resume.snapshotReason.node_missing":
      "The new version removed node {{id}}",
    "workflowRun.resume.snapshotReason.node_type_changed":
      "Node {{id}} changed type",
    "workflowRun.resume.snapshotReason.failure_route_removed":
      "Node {{id}} handled a failure through its failure branch in this run. The new version disables that branch. You can resume with the original version.",
    "workflowRun.resume.snapshotReason.start_node_changed":
      "The start node changed",
    "workflowRun.resume.snapshotReason.start_variables_changed":
      "The start node's input variables changed",
    "workflowRun.resume.snapshotReason.variable_type_changed":
      "Variable {{id}} changed type",
    "workflowRun.resume.snapshotReason.variable_missing":
      "Variable {{id}} no longer exists",
    "workflowRun.resume.snapshotReason.failed_handled_requires_v3":
      "This run has handled-failure history and requires a v3 snapshot",
    "workflowRun.resume.snapshotReason.snapshot_resume_changed":
      "The run or snapshot changed after the precheck. Preview again",
    "workflowRun.stopAction": "Stop",
    "workflowRun.stopTitle": "Stop this run?",
    "workflowRun.stopDescription":
      "This immediately stops “{{name}}”. Finished nodes stay; unfinished work cannot continue.",
    "workflowRun.stopConfirmAction": "Stop run",
    "workflowRun.stopping": "Stopping…",
    "workflowRun.missing": "This run could not be found.",
    "workflowRun.viewMode.label": "Run view",
    "workflowRun.viewMode.theater": "Theater",
    "workflowRun.viewMode.overview": "Overview",
    "workflowRun.theater.path": "Execution path",
    "workflowRun.theater.topLevelPath": "Top-level execution path",
    "workflowRun.theater.iterationChipSummary":
      "{{members}} members · {{rounds}} rounds",
    "workflowRun.theater.iterationSummary":
      "{{members}} members · {{rounds}} rounds",
    "workflowRun.theater.iterationMembers": "{{members}} members",
    "workflowRun.theater.iterationRoundProgress": "{{done}}/{{total}} complete",
    "workflowRun.theater.iterationNavigatorLabel":
      "{{name}}, round {{round}} of {{total}}",
    "workflowRun.theater.roundPosition": "Round {{round}}/{{total}}",
    "workflowRun.theater.previousRound": "Previous round",
    "workflowRun.theater.nextRound": "Next round",
    "workflowRun.theater.selectRound": "Select iteration round",
    "workflowRun.theater.roundOption": "Round {{round}}",
    "workflowRun.theater.parallelGroup": "{{count}} parallel",
    "workflowRun.theater.conditionalGroup": "{{count}} conditional branches",
    "workflowRun.theater.sequentialGroup": "Sequential stage",
    "workflowRun.theater.notRunThisRound": "Not run this round",
    "workflowRun.theater.executionContext": "Node execution context",
    "workflowRun.theater.contextParallel": "Parallel {{index}}/{{count}}",
    "workflowRun.theater.contextConditional":
      "Conditional branch {{index}}/{{count}}",
    "workflowRun.theater.contextSequential": "Sequential stage",
    "workflowRun.theater.instruction": "Instruction",
    "workflowRun.theater.expandInstruction": "Expand instruction",
    "workflowRun.theater.collapseInstruction": "Collapse instruction",
    "workflowRun.theater.executor": "Executor",
    "workflowRun.theater.tool": "Tool",
    "workflowRun.theater.condition": "Condition",
    "workflowRun.theater.timing": "Time",
    "workflowRun.theater.duration": "Duration",
    "workflowRun.theater.empty": "This run has no nodes to show.",
    "workflowRun.theater.parallelHint":
      "{{count}} in parallel · {{index}}/{{count}} — drag or pick to switch",
    "workflowRun.theater.parallelSwitch": "Switch parallel nodes",
    "workflowRun.theater.parallelPrev": "Previous parallel node",
    "workflowRun.theater.parallelNext": "Next parallel node",
    "workflowRun.theater.parallelCount": "{{count}} parallel",
    "workflowRun.theater.focusAct": "Focus {{name}}",
    "workflowRun.theater.parallelDragHint": "Drag sideways to switch",
    "workflowRun.theater.returnOverviewHint": "Press Esc for Overview",
    "workflowRun.theater.inspectorHint":
      "Use the button in the card's top-right corner to open act details",
    "workflowRun.theater.inspectorNarrowHint":
      "Window too narrow for node details; widen the window or close Files/Changes to keep the stage readable",
    "workflowRun.theater.hitlHint":
      "Use the button in the card's top-right corner to open act details",
    "workflowRun.theater.openInspector": "Open node details",
    "workflowRun.conversation.label": "Node conversation",
    "workflowRun.conversation.open": "View node conversation",
    "workflowRun.conversation.backToAct": "Return to the act summary",
    "workflowRun.conversation.sessionMode": "Node conversation",
    "workflowRun.conversation.nodeInput": "Node input",
    "workflowRun.conversation.agentReply": "Agent",
    "workflowRun.conversation.inputPending":
      "Input appears here after this node starts.",
    "workflowRun.conversation.idle": "Agent has not started",
    "workflowRun.conversation.waiting": "Agent is working",
    "workflowRun.theater.outputPending": "Waiting for output",
    "workflowRun.conversation.empty": "No messages yet",
    "workflowRun.conversation.hiddenActivity":
      "{{count}} process messages hidden",
    "workflowRun.conversation.userAnchorLabel": "User message {{index}}",
    "workflowRun.conversation.agentAnchorLabel": "Agent message {{index}}",
    "workflowRun.result.title.succeeded": "Run complete",
    "workflowRun.result.title.failed": "Run failed",
    "workflowRun.result.title.cancelled": "Cancelled",
    "workflowRun.result.body.succeeded":
      "This workflow run finished successfully. Review acts on the path, or use Run again in the header.",
    "workflowRun.result.body.failed":
      "The run ended after a step failed. Open the path for the failing node and details.",
    "workflowRun.result.body.cancelled":
      "The run was stopped. Completed steps remain available on the path.",
    "workflowRun.result.showOverview": "Show Overview",
    "workflowRun.result.openArtifacts": "Open recent outcomes",
    "workflowRun.result.pathHint":
      "Use Result or a path chip to switch review; Run again stays in the header.",
    "workflowRun.result.pathChip": "Result",
    "workflowRun.result.finishedToastTitle": "Run finished",
    "workflowRun.result.finishedToastDescription":
      "Open Theater to see the result summary.",
    "workflowRun.result.finishedToastAction": "View result",
    "workflowRun.inspector.label": "Act details",
    "workflowRun.inspector.title": "Act details",
    "workflowRun.inspector.nodeSuffix": "{{type}} · read-only",
    "workflowRun.inspector.config": "Configuration",
    "workflowRun.inspector.execution": "Execution",
    "workflowRun.inspector.input": "Input",
    "workflowRun.inspector.output": "Output",
    "workflowRun.handoff.tab": "Handoff",
    "workflowRun.handoff.detailsTab": "Details",
    "workflowRun.handoff.statusLabel": "Submission status",
    "workflowRun.handoff.agentLabel": "Agent type",
    "workflowRun.handoff.attemptLabel": "Attempt",
    "workflowRun.handoff.storageLabel": "Storage",
    "workflowRun.handoff.charsLabel": "Canonical characters",
    "workflowRun.handoff.pathLabel": "Spilled path",
    "workflowRun.handoff.variableLabel": "Variable value",
    "workflowRun.handoff.status.submitted": "Submitted",
    "workflowRun.handoff.status.missing": "Not submitted",
    "workflowRun.handoff.status.unsupported": "Agent does not support HTTP MCP",
    "workflowRun.handoff.storage.inline": "Inline",
    "workflowRun.handoff.storage.spilled": "Spilled",
    "workflowRun.handoff.missingTitle": "No handoff submitted",
    "workflowRun.handoff.missing":
      "No handoff was submitted for this turn; a downstream reference fails as an unset variable instead of rendering blank.",
    "workflowRun.handoff.unsupported":
      "This Agent does not advertise HTTP MCP support, so the host did not deliver the handoff tool.",
    "workflowRun.handoff.excluded": "Excluded from U1 statistics: {{reason}}",
    "workflowRun.handoff.section.decisions": "Decisions made and why",
    "workflowRun.handoff.section.verified": "What was verified",
    "workflowRun.handoff.section.deadEnds": "Dead ends tried",
    "workflowRun.handoff.section.assumptions": "Unverified assumptions",
    "workflowRun.inspector.ioEmpty":
      "No runtime input/output for this step yet",
    "workflowRun.inspector.ioExpand": "Expand",
    "workflowRun.inspector.ioCollapse": "Collapse",
    "workflowRun.inspector.selectHint": "Synced with the focused stage act",
    "workflowRun.inspector.empty": "No act focused",
    "workflowRun.inspector.emptyHint":
      "Pick a step from the path above to see its settings and outcomes.",
    "workflowRun.inspector.collapse": "Close act details",
    "workflowRun.inspector.expand": "Expand act details",
    "workflowRun.inspector.resize":
      "Drag to resize act details; double-click to reset; drag narrow to close",
    "workflowRun.inspector.skillOpen": "View brief for skill “{{name}}”",
    "workflowRun.inspector.roleOpen": "View brief for role “{{name}}”",
    "workflowRun.inspector.mcpOpen": "View brief for MCP “{{name}}”",
    "workflowRun.text.copy": "Copy {{field}}",
    "workflowRun.text.copied": "Copied",
    "workflowRun.text.error": "error message",
    "workflowRun.text.copyFailed":
      "Copy failed. Select the text and copy it instead",
    "workflowRun.inspector.catalogNoDescription": "No description available",
    "workflowRun.inspector.retryDefault_one":
      "Default: up to {{count}} retry, first wait {{seconds}} s",
    "workflowRun.inspector.retryDefault_other":
      "Default: up to {{count}} retries, first wait {{seconds}} s",
    "workflowRun.inspector.retryConfigured_one":
      "Up to {{count}} retry, first wait {{seconds}} s",
    "workflowRun.inspector.retryConfigured_other":
      "Up to {{count}} retries, first wait {{seconds}} s",
    "workflowRun.inspector.retryDisabled": "Off",
    "workflowRun.inspector.promptInactivityTimeout":
      "Use default timeout handling",
    "workflowRun.inspector.promptInactivityWait":
      "Keep waiting, fail after {{minutes}} minutes without progress",
    "workflowRun.inspector.promptInactivityUnbounded":
      "Wait indefinitely (stop manually)",
    "workflowRun.inspector.retryNone": "Not retried (max retries is 0)",
    "workflowRun.inspector.retryInteractive": "Not retried (interactive node)",
    "workflowRun.inspector.saveDraft": "Save",
    "workflowRun.inspector.savingDraft": "Saving…",
    "workflowRun.inspector.discardDraft": "Discard",
    "workflowRun.loopRounds.title": "Loop rounds",
    "workflowRun.loopRounds.round": "Round {{round}}",
    "workflowRun.loopRounds.empty":
      "Per-round node states will appear here after the Loop starts.",
    "workflowRun.artifacts.title": "Outcomes",
    "workflowRun.artifacts.countBadge": "{{count}} outcomes",
    "workflowRun.artifacts.empty":
      "Outputs will appear here when this step produces them.",
    "workflowRun.artifacts.kind.text": "Text",
    "workflowRun.artifacts.kind.markdown": "Markdown",
    "workflowRun.artifacts.kind.file": "File",
    "workflowRun.artifacts.kind.diff": "Diff",
    "workflowRun.overview.label": "Workflow run overview",
    "workflowRun.overview.roundBadge": "Round {{round}}",
    "workflowRun.overview.regionSummary": "Region nodes: {{total}}",
    "workflowRun.overview.internalStart": "Iteration internal start",
    "workflowRun.overview.zoomControls": "Run canvas view controls",
    "workflowRun.overview.zoomOut": "Zoom out run canvas",
    "workflowRun.overview.zoomIn": "Zoom in run canvas",
    "workflowRun.overview.fitView": "Fit complete run graph",
    "workflowRun.inspector.rounds": "Iteration rounds",
    "workflowRun.overview.hint":
      "Click a node to return to Theater focused on that step",
    "workflowRun.nodeStatus.idle": "Idle",
    "workflowRun.nodeStatus.inactive": "Inactive branch",
    "workflowRun.status.pending": "Pending",
    "workflowRun.status.running": "Running",
    "workflowRun.status.awaiting_input": "Awaiting input",
    "workflowRun.status.retry_waiting": "Waiting to retry",
    "workflowRun.status.failed_handled": "Failure handled",
    "workflowRun.stepBar.ready":
      "This turn is complete and this step can be finished",
    "workflowRun.stepBar.unconfirmed":
      "The opening turn ended; confirm to move on, or reply below",
    "workflowRun.stepBar.agentConfirmation":
      "The agent marked completion, waiting for you",
    "workflowRun.stepBar.awaitingAgentSignal":
      "The agent has not marked this step complete yet",
    "workflowRun.stepBar.provisional":
      "This turn is still settling; completing re-checks it",
    "workflowRun.stepBar.userStopped": "You stopped this turn",
    "workflowRun.stepBar.abnormal": "The previous turn ended abnormally",
    "workflowRun.stepBar.blocked": "This turn is not complete",
    "workflowRun.stepBar.legacy": "This step has no completion snapshot",
    "workflowRun.stepBar.checklistMissing":
      "No deliverable checklist has been declared yet",
    "workflowRun.stepBar.checklistInvalid":
      "The deliverable checklist cannot be read",
    "workflowRun.stepBar.checklistUnconfirmed":
      "The deliverable checklist awaits your confirmation",
    "workflowRun.stepBar.checklistRejected":
      "Checklist items did not pass the completion check",
    "workflowRun.stepCard.readyAction": "Complete and continue to: {{next}}",
    "workflowRun.stepCard.readyLastAction": "Complete current step",
    "workflowRun.stepCard.continueChat": "Continue chatting",
    "workflowRun.stepCard.unconfirmedTitle": "Waiting for your confirmation",
    "workflowRun.stepCard.unconfirmedReason":
      "The opening turn is not confirmed yet",
    "workflowRun.stepCard.unconfirmedHint":
      "This park came from the workflow's opening turn, so the step is not complete yet. If the agent is waiting for your answer, reply below; you can also continue the current step or confirm completion.",
    "workflowRun.stepCard.confirmAgentAction": "Confirm and complete",
    "workflowRun.stepCard.confirmInitialAction":
      "Confirm and complete: {{next}}",
    "workflowRun.stepCard.confirmInitialLastAction": "Confirm and complete",
    "workflowRun.stepCard.continueStep": "Continue this step",
    "workflowRun.stepCard.confirmChecklistAction": "Confirm checklist",
    "workflowRun.stepCard.retryCompleteAction": "Complete again",
    "workflowRun.nodeSession.loadErrorHint":
      "The node keeps its current state when the transcript fails to load.",
    "workflowRun.stepCard.forceAction": "Complete anyway (use current output)",
    "workflowRun.stepCard.forceTitle": "Complete this step anyway?",
    "workflowRun.stepCard.forceDescription":
      "This turn did not end normally and its output may be incomplete. Completing it advances the workflow and records the forced completion.",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_failed":
      "This turn did not meet the task criteria. Completing anyway advances the workflow using the current output and records the forced completion in the run history.",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_missing":
      "This turn has no valid task verdict. Completing anyway advances the workflow using the current output and records the forced completion in the run history.",
    "workflowRun.stepCard.forceDescriptionVerdict.task_verdict_expired":
      "This turn's task verdict has expired. Completing anyway advances the workflow using the current output and records the forced completion in the run history.",
    "workflowRun.stepCard.verdictForceStructuredOutputMissing":
      "Completing anyway keeps the raw output. Structured output will be missing, and downstream steps that reference it may fail.",
    "workflowRun.stepCard.forceDescriptionUnconfirmed":
      "The turn ended normally, but you have not confirmed this step. Completing it adopts the current output, advances the workflow, and records this confirmation.",
    "workflowRun.stepCard.forceDescriptionUserStopped":
      "You stopped this turn, so its output may be incomplete. Completing it advances the workflow and records the forced completion.",
    "workflowRun.stepCard.forceDescriptionChecklist":
      "Completing anyway overrides the checklist checks ({{reasons}}) and records a forced audit in the run history; it does not mark the checklist as confirmed.",
    "workflowRun.stepCard.forceDescriptionAgentReported":
      "The turn ended normally and the agent reported completion; only the checklist check currently blocks completion.",
    "workflowRun.stepCard.forceDescriptionChecklistConfirmed":
      "Completing anyway still runs the live check of the currently confirmed checklist; if the forced completion overrides a blocker, the run history records the reasons actually overridden. The checklist's confirmation status stays unchanged.",
    "workflowRun.stepCard.forceConfirm": "Complete anyway",
    "workflowRun.stepCard.pausedBadge": "Paused",
    "workflowRun.stepCard.waitingBadge": "Awaiting input",
    "workflowRun.stepCard.abnormalBadge": "Abnormal stop",
    "workflowRun.stepCard.failedAttemptBadge": "Node execution failed",
    "workflowRun.stepCard.retryStep": "Retry this step",
    "workflowRun.stepCard.warning.retry_without_result":
      "The automatic retry returned no usable result.",
    "workflowRun.stepCard.userStoppedHint":
      "You stopped this turn; you can continue the current step or explicitly accept the current output.",
    "workflowRun.stepCard.abnormalHint":
      "The previous turn ended abnormally; you can continue the current step or explicitly accept the current output.",
    "workflowRun.stepCard.stopCause.user_stopped": "You stopped this turn",
    "workflowRun.stepCard.stopCause.prompt_timed_out":
      "The previous turn ended abnormally: timed out",
    "workflowRun.stepCard.stopCause.stream_dropped":
      "The previous turn ended abnormally: truncated",
    "workflowRun.stepCard.stopCause.session_crashed":
      "The previous turn ended abnormally: session crashed",
    "workflowRun.stepCard.stopCause.unknown":
      "The previous turn ended abnormally: unknown",
    "workflowRun.stepCard.abnormalReason.turn_stopped":
      "The previous turn ended abnormally: interrupted",
    "workflowRun.stepCard.abnormalReason.turn_truncated":
      "The previous turn ended abnormally: truncated",
    "workflowRun.stepCard.abnormalReason.turn_refused":
      "The previous turn ended abnormally: refused",
    "workflowRun.stepCard.abnormalReason.turn_unknown":
      "The previous turn ended abnormally: unknown",
    "workflowRun.stepCard.abnormalReason.turn_unconfirmed":
      "The opening turn is not confirmed yet",
    "workflowRun.stepCard.abnormalReason.agent_signal_pending":
      "The agent has not reported this step as complete",
    "workflowRun.stepCard.abnormalReason.agent_confirmation_pending":
      "The agent reported completion; waiting for your confirmation",
    "workflowRun.stepCard.abnormalReason.structured_invalid":
      "The previous turn ended abnormally: structured output invalid",
    "workflowRun.stepCard.abnormalReason.output_missing":
      "The previous turn ended abnormally: no output",
    "workflowRun.stepCard.abnormalReason.file_missing":
      "Completion check: a declared file is missing",
    "workflowRun.stepCard.abnormalReason.file_unchanged":
      "Completion check: a declared file is unchanged",
    "workflowRun.stepCard.abnormalReason.checklist_missing":
      "Runtime checklist: not declared yet",
    "workflowRun.stepCard.abnormalReason.checklist_confirmation_pending":
      "Runtime checklist: waiting for your confirmation",
    "workflowRun.stepCard.abnormalReason.checklist_item_missing":
      "Runtime checklist: a deliverable is missing",
    "workflowRun.stepCard.abnormalReason.checklist_item_unchanged":
      "Runtime checklist: a deliverable is unchanged",
    "workflowRun.stepCard.provisional":
      "This turn is still settling; completing re-checks it and reports a reason if it has not finished.",
    "workflowRun.stepCard.warning.empty_output":
      "This turn had no text output; the node declares no output contract, so it can still complete.",
    "workflowRun.stepCard.warning.history_integrity_gap":
      "The session history has a gap; this turn's result may be incomplete.",
    "workflowRun.stepCard.warning.file_check_unavailable":
      "The baseline from when the node started is missing, so mustChange files could only be checked for existence.",
    "workflowRun.stepCard.warning.history_unavailable":
      "The session history could not be read; this turn's result is unknown.",
    "workflowRun.stepCard.warning.turn_not_settled":
      "This turn has not settled inside the wait window; the node may still be finishing and the card rechecks on refresh.",
    "workflowRun.stepCard.nextSeparator": ", ",
    "workflowRun.stepCard.handoffPending":
      "Downstream nodes reference this handoff, but it has not been submitted this turn",
    "workflowRun.stepCard.reasonSeparator": "; ",
    "workflowRun.stepCard.continuePrompt":
      "Please continue the current step. The previous turn did not end normally — {{reason}}\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueAbnormalPrompt":
      "Please continue the current step. {{reason}}\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueUserStoppedPrompt":
      "Please continue the current step. I stopped the previous turn myself; this was not a system failure — you stopped this turn.\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueChecklistMissingPrompt":
      "Please continue the current step. This step requires a runtime deliverable checklist, but you have not declared one through the host tool yet, or the saved checklist cannot be read. Declare this step's deliverables with the host's checklist tool first, then continue.\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueChecklistRejectedPrompt":
      "Please continue the current step. The last completion was rejected: {{reason}}\nFix the deliverables as described above and continue; only complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueAgentReportedPrompt":
      "Please continue the current step. You reported completion, but I have not confirmed it and need you to keep working on this step.\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueAwaitingSignalPrompt":
      "Please continue the current step. The previous turn has ended, but you have not reported this step as complete.\nOnly complete this step, do not run the next nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.continueReadyPrompt":
      "Please continue the conversation for now and do not finish this step. I will confirm completion in the workflow view after adding what is needed.",
    "workflowRun.stepCard.continueUnconfirmedPrompt":
      "Please continue the current step. The opening turn is not confirmed yet: it has ended, but I have not confirmed this step; if you still need information from me, ask for it directly. Only finish this step and do not run later nodes; tell me the result and I will confirm completion in the workflow view.",
    "workflowRun.stepCard.legacyAction": "Complete current step",
    "workflowRun.stepCard.blocker.turn_stopped":
      "Stopped: generation was interrupted.",
    "workflowRun.stepCard.blocker.turn_truncated":
      "Truncated: the turn hit its output limit.",
    "workflowRun.stepCard.blocker.turn_refused":
      "Refused: the agent declined the requested work.",
    "workflowRun.stepCard.blocker.turn_unknown":
      "Turn unknown: no normally ended turn was found.",
    "workflowRun.stepCard.blocker.turn_unconfirmed":
      "First turn unconfirmed: the turn ended normally, but you have not confirmed the step yet.",
    "workflowRun.stepCard.blocker.structured_invalid":
      "Structured output invalid: this turn did not match the declared schema.",
    "workflowRun.stepCard.blocker.output_missing":
      "No output: this turn produced none of the declared output.",
    "workflowRun.stepCard.blocker.file_missing":
      "Missing file: {{path}} does not exist.",
    "workflowRun.stepCard.blocker.file_unchanged":
      "File unchanged: {{path}} is identical to the baseline from when the node started.",
    "workflowRun.stepCard.blocker.checklist_missing":
      "Runtime checklist: no valid checklist is declared yet.",
    "workflowRun.stepCard.blocker.checklist_confirmation_pending":
      "Runtime checklist: the current revision is not confirmed yet.",
    "workflowRun.stepCard.blocker.checklist_item_missing":
      "Runtime checklist: {{path}} is missing.",
    "workflowRun.stepCard.blocker.checklist_item_unchanged":
      "Runtime checklist: {{path}} is identical to the baseline from when the node started.",
    "workflowRun.stepCard.completionRejectedTitle":
      "The last completion was rejected",
    "workflowRun.checklist.title": "Deliverable checklist",
    "workflowRun.checklist.status.missing": "Not declared",
    "workflowRun.checklist.status.invalid": "Corrupt",
    "workflowRun.checklist.status.unconfirmed": "Unconfirmed",
    "workflowRun.checklist.status.confirmed": "Confirmed",
    "workflowRun.checklist.revision": "Revision {{revision}}",
    "workflowRun.checklist.confirmedAt": "Confirmed at {{time}}",
    "workflowRun.checklist.missingHint":
      "Waiting for the agent to declare a deliverable checklist in this or a later turn; you can also continue this step or force completion.",
    "workflowRun.checklist.invalidHint":
      "The stored checklist cannot be parsed and is treated as undeclared; the agent must declare it again.",
    "workflowRun.checklist.unconfirmedHint":
      "Confirm the checklist before this step is accepted against it; a later agent revision needs a new confirmation.",
    "workflowRun.checklist.staleConfirmation":
      "The checklist was revised after it was confirmed; confirm the current revision again.",
    "workflowRun.checklist.corruptConfirmation":
      "The stored confirmation is not valid; confirm the current checklist again.",
    "workflowRun.checklist.mustChange": "Must change",
    "workflowRun.checklist.undecidable":
      "Cannot verify change (undecidable baseline)",
    "workflowRun.checklist.source": "Declaration source",
    "workflowRun.checklist.sourceDeclarationId": "Declaration ID",
    "workflowRun.checklist.sourceAttempt": "Attempt",
    "workflowRun.checklist.sourceTurn": "Turn",
    "workflowRun.checklist.sourceTurnValue": "{{userSeq}} → {{endedSeq}}",
    "workflowRun.checklist.sourceDeclaredAt": "Declared at",
    "workflowRun.checklist.sourceDigest": "Digest",
    "workflowRun.checklist.diffTitle": "Changes since the confirmed revision",
    "workflowRun.checklist.diff.added": "Added: {{path}}",
    "workflowRun.checklist.diff.removed": "Removed: {{path}}",
    "workflowRun.checklist.diff.changed": "Changed: {{path}} ({{fields}})",
    "workflowRun.checklist.field.mustChange": "Must change",
    "workflowRun.checklist.field.description": "Description",
    "workflowRun.checklist.fieldSeparator": ", ",
    "workflowRun.hitl.panelLabel": "Your input is required",
    "workflowRun.hitl.title": "Confirm this step",
    "workflowRun.hitl.hint": "Submit to continue the workflow.",
    "workflowRun.hitl.submit": "Submit and continue",
    "workflowRun.hitl.submitting": "Submitting…",
    "workflowRun.hitl.required": "This field is required",
    "workflowRun.hitl.selectPlaceholder": "Select…",
    "workflowRun.hitl.waitingNode": "Waiting on: {{name}}",
    "workflowRun.hitl.multiWaiting": "{{count}} nodes need your input",
    "workflowRun.hitl.multiWaitingHint": "You can answer any waiting node",
    "workflowRun.hitl.gatesLabel": "Waiting nodes",
    "workflowRun.hitl.reopenTitle": "Your input is required",
    "workflowRun.hitl.reopenAction": "Open",
    "workflowRun.hitl.collapseAction": "Collapse",
    "workflowRun.hitl.chooseHint": "Pick an option to continue",
    "workflowRun.hitl.chooseRequired": "Choose “{{label}}”",
    "workflowRun.hitl.composerPlaceholder": "Add a note, Enter to send…",
    "workflowRun.hitl.choiceOnlyPlaceholder":
      "Pick an option below to continue",
    "workflowRun.hitl.toastTitle": "Input needed",
    "workflowRun.hitl.toastDescription":
      "A node is waiting. Find the amber node on Overview, or switch to Theater when ready.",
    "workflowRun.hitl.toastClarifyDescription":
      "The model is asking a question. Find the amber node on Overview, or answer on Theater.",
    "workflowRun.hitl.toastAction": "Review",
    "workflowRun.hitl.sidebarBadge": "Needs you",
    "workflowRun.hitl.kind.approval": "Approval",
    "workflowRun.hitl.kind.feedback": "Feedback",
    "workflowRun.hitl.kind.clarify": "Question",
    "workflowRun.hitl.modelQuestion": "Model question",
    "workflowRun.hitl.timeoutAt": "Due {{at}}",
    "workflowRun.status.succeeded": "Succeeded",
    "workflowRun.status.failed": "Failed",
    "workflowRun.status.cancelled": "Cancelled",
    "workflowRun.runPickWorkflow": "Select a workflow first.",
    "workflowRun.runName": "Run name",
    "workflowRun.runNamePlaceholder": "Enter a run name",
    "workflowRun.runNamePlaceholderWithDefault": "Default: {{name}}",
    "workflowRun.runKickoffInput": "Task text for this run",
    "workflowRun.runKickoffInputPlaceholder":
      "Enter the task text for this run",
    "workflowRun.runKickoffInputHint":
      "Leave empty to use the Start node's default instruction.",
    "workflowRun.runInWorkspaceDescription":
      "Creates a run of “{{name}}” in the current workspace.",
    "workflowRun.createRun": "Create run",
    "workflowRun.disambiguation.title": "Ambiguous Skill names in workflow",
    "workflowRun.disambiguation.description":
      "The following Skill names match more than one source. Choose an available source for each Skill to rewrite the draft, publish a new version, and create the run.",
    "workflowRun.disambiguation.editorOnlyDescription":
      "The following Skill names match more than one source. Because the draft has unpublished edits or the target is not the latest published version, open the editor to resolve them without publishing unfinished changes.",
    "workflowRun.disambiguation.multiSkillPlugin":
      "These nodes reference a plugin containing multiple Skills, so a specific Skill cannot be selected automatically: {{nodes}}. Open the editor to resolve them.",
    "workflowRun.disambiguation.noAvailableCandidate":
      "These nodes have ambiguous Skill names with no available candidate: {{nodes}}. Open the editor to resolve them.",
    "workflowRun.disambiguation.historicalSnapshot":
      "The target is a historical snapshot. Open the editor to resolve the current draft.",
    "workflowRun.disambiguation.resumeEditorRequired":
      "Resuming does not automatically rewrite or publish the workflow. Open the editor to resolve the current draft.",
    "workflowRun.disambiguation.unpublishedDraft":
      "The current draft has unpublished changes. Open the editor to resolve them.",
    "workflowRun.disambiguation.affectedNodes":
      "Affects {{count}} node(s): {{nodes}}",
    "workflowRun.disambiguation.sourceLocal": "Local Skill",
    "workflowRun.disambiguation.sourcePlugin": "Plugin: {{plugin}}",
    "workflowRun.disambiguation.statusUnavailable": "Unavailable",
    "workflowRun.disambiguation.statusUnknown": "Read failed",
    "workflowRun.disambiguation.confirm": "Rewrite, publish & create run",
    "workflowRun.disambiguation.confirming": "Publishing and creating run…",
    "workflowRun.disambiguation.retryWithPublished":
      "Retry with published version",
    "workflowRun.disambiguation.openEditor": "Open editor",
    "workflowRun.disambiguation.refresh": "Re-check",
    "workflowRun.disambiguation.candidateUnavailable":
      "A chosen Skill candidate is no longer available. Re-check and pick again.",
    "workflowRun.disambiguation.baselineConflict":
      "The draft has unpublished edits or the published version changed. Nothing was written; open the editor to resolve.",
    "workflowRun.disambiguation.preflightFailed":
      "The rewritten workflow did not pass full Skill preflight. Nothing was written; open the editor to fix: {{detail}}",
    "workflowRun.disambiguation.saveEditorFailed":
      "Unable to save unsaved editor changes; rewrite cancelled.",
    "workflowRun.disambiguation.publishedStartFailed":
      "The new version was published, but creating the run failed: {{detail}}. Retry below with the new version without publishing again.",
    "workflowRun.disambiguation.noMatches":
      "No matching ambiguous references were found. Re-check to refresh.",
    "workflowRun.staleLocalSkill.repaired":
      "Updated stale local Skill references ({{names}}) and published a new version.",
    "workflowRun.staleLocalSkill.autoRepairFailed":
      "Failed to update stale local Skill references automatically: {{detail}}. Open the editor to update them, then run again.",
    "workflowRun.staleLocalSkill.coexistingAmbiguity":
      "The workflow contains both same-named Skill ambiguity and stale local Skill bindings. It will not auto-repair or open the disambiguation dialog; update the affected nodes in the editor, then run again.",
    "workflowRun.staleLocalSkill.missingCandidate":
      "The workflow still binds an old version of the local Skill ({{names}}), and no usable same-named local Skill exists. Update it in the editor, or import a same-named local Skill on the Skills page, then run again.",
    "workflowRun.staleLocalSkill.unavailableCandidate":
      "The workflow still binds an old version of the local Skill ({{names}}), and the same-named local Skill is unavailable. Repair or re-import it on the Skills page, or replace it in the editor, then run again.",
    "workflowRun.staleLocalSkill.editorRequired":
      "Open the editor to update the affected nodes, then run again.",
    "workflowRun.resume.localSkillGuidance":
      "This run is frozen on the old local Skill binding, so re-importing a same-named local Skill does not switch it automatically. Update the node in the editor, then start a new run.",
    "workflowRun.resume.localSkillReimportGuidance":
      'Re-import the same-named local Skill "{{name}}" to continue this run.',
    "workflowRun.runRequiredName": "Enter a run name.",
    "workflowRun.modelRoute": "Model selection",
    "workflowRun.modelRequested": "Requested",
    "workflowRun.route.explicit": "Used requested model",
    "workflowRun.route.retry": "Kept the previous binding",
    "workflowRun.route.code": "Used CodeAgent default",
    "workflowRun.route.personal": "Used personal default agent",
    "workflowRun.route.available": "Used another available agent",
    "workflowRun.route.notReady": "Not installed or unavailable",
    "workflowRun.route.startup": "Session startup failed",
    "workflowRun.route.model": "Requested model unavailable",
    "workflowRun.route.recover":
      "Install or enable an allowed agent, check sign-in and model availability, then resume from the failed step.",
    "workflowRun.route.unavailable": "No available combination",
    "workflowRun.allowAgentSwitch":
      "Allow switching to other enabled agents for this run",
    "workflowRun.modelSwitched":
      "Model unavailable. Switched to {{agent}} · {{model}}",
    "workflowRun.injectLastFailure":
      "Tell the agent why the previous attempt failed when a step runs again",
    "workflowRun.kickoffInput": "Kickoff input (optional)",
    "workflowRun.kickoffPlaceholder":
      "e.g. Review uncommitted changes on this branch",
    "workflowRun.startConfirm": "Start",
    "workflowRun.starting": "Starting…",
    "workflowRun.startFailed": "Failed to start.",
    "workflowRun.startInputsDescription":
      "Fill in the variables declared by the Start node, then begin this run.",
    "workflowRun.startInputsEmpty":
      "This workflow has no Start variables to fill in.",
    "workflowRun.inputOptional": "Optional",
    "workflowRun.inputRequired": "Required",
    "workflowRun.inputRequiredError": "This field is required.",
    "workflowRun.selectPlaceholder": "Select an option",
    "workflowRun.cancelFailed": "Failed to stop the run.",
    "workflowRun.rerunFailed": "Failed to run again.",
    "workflowRun.resumeFailed": "Failed to resume from failure.",
    "workflowRun.errorKind.missing_agent_ref": "Node names no agent",
    "workflowRun.errorHint.missing_agent_ref":
      "Pick an agent for this node and publish a new version",
    "workflowRun.errorKind.workflow_model_not_found": "Model not available",
    "workflowRun.errorHint.workflow_model_not_found":
      "No model available. Check agent sign-in and quota, then resume.",
    "workflowRun.errorKind.missing_agent_config": "Agent configuration missing",
    "workflowRun.errorHint.missing_agent_config":
      "Check that the agent still exists and is configured",
    "workflowRun.errorKind.invalid_run_payload": "Frozen run data invalid",
    "workflowRun.errorHint.invalid_run_payload":
      "The run snapshot is corrupt; run again from start",
    "workflowRun.errorKind.prompt_template": "Prompt template cannot render",
    "workflowRun.errorHint.prompt_template":
      "Fix the variables referenced by the template and publish a new version",
    "workflowRun.errorKind.structured_output": "Structured output invalid",
    "workflowRun.errorKind.task_verdict_failed": "Task criteria not met",
    "workflowRun.errorKind.task_verdict_missing": "Task verdict missing",
    "workflowRun.errorKind.task_verdict_expired": "Task verdict expired",
    "workflowRun.status.task_blocked": "Task blocked",
    "workflowRun.taskVerdict.passed": "Task criteria met",
    "workflowRun.taskVerdict.failed": "Task criteria not met",
    "workflowRun.taskVerdict.expired":
      "Deliverables changed or could not be verified. Continue this step to get a new verdict.",
    "workflowRun.taskVerdict.missing":
      "The Agent did not report a task verdict",
    "workflowRun.taskVerdict.additionalPrompt": "Additional prompt (optional)",
    "workflowRun.taskVerdict.retry": "Retry node",
    "workflowRun.taskVerdict.force": "Continue anyway",
    "workflowRun.taskVerdict.forceDescription":
      "The workflow will use this attempt’s output and record your decision in the run history.",
    "workflowRun.taskVerdict.cannotForce":
      "The output fails its contract. Retry the node to continue.",
    "workflowRun.errorHint.structured_output":
      "The agent's reply did not match the output schema; resume to let it retry with the failure context, or adjust the prompt/schema and publish a new version",
    "workflowRun.errorHintWithoutInjection.structured_output":
      "The agent's reply did not match the output schema; resume to let it retry with the same prompt, or adjust the prompt/schema and publish a new version",
    "workflowRun.errorKind.missing_skill_materialization": "Skill unavailable",
    "workflowRun.errorHint.missing_skill_materialization":
      "Ensure the skill package still exists in the catalog with a valid SKILL.md, then resume",
    "workflowRun.errorKind.session_ended_without_stop_reason":
      "Session ended unexpectedly",
    "workflowRun.errorHint.session_ended_without_stop_reason":
      "Usually transient; resume directly",
    "workflowRun.errorKind.session_binding_rejected": "Session could not start",
    "workflowRun.errorHint.session_binding_rejected":
      "Usually transient; resume directly",
    "workflowRun.errorKind.baseline_persist":
      "Worktree baseline could not be saved",
    "workflowRun.errorHint.baseline_persist":
      "Check disk space and permissions, then resume",
    "workflowRun.errorKind.repository": "Database operation failed",
    "workflowRun.errorHint.repository": "Usually transient; resume directly",
    "workflowRun.errorKind.session": "Agent session failed",
    "workflowRun.errorHint.session":
      "Check the agent process and network, then resume",
    "workflowRun.errorKind.agent_refusal": "Agent refused the request",
    "workflowRun.errorHint.agent_refusal":
      "The agent refused; resume to let it retry with the failure context, or adjust the prompt and publish a new version",
    "workflowRun.errorHintWithoutInjection.agent_refusal":
      "The agent refused; resume to let it retry with the same prompt, or adjust the prompt and publish a new version",
    "workflowRun.errorKind.unknown_stop_reason": "Unknown stop reason",
    "workflowRun.errorHint.unknown_stop_reason":
      "The agent stopped in a way this Ora version cannot interpret; upgrade Ora or change the agent",
    "workflowRun.errorKind.interrupted_by_restart":
      "Interrupted by app restart",
    "workflowRun.errorHint.interrupted_by_restart":
      "The node was running when the app restarted; resume directly",
    "workflowRun.errorKind.multiple_outputs": "Multiple output nodes completed",
    "workflowRun.errorHint.multiple_outputs":
      "The workflow graph is wrong; fix the branches and publish a new version",
    "workflowRun.errorKind.condition_evaluation":
      "Condition could not be evaluated",
    "workflowRun.errorHint.condition_evaluation":
      "A variable used by the condition is missing or invalid; fix it and publish a new version",
    "workflowRun.errorKind.script_non_zero_exit": "Script exited with error",
    "workflowRun.errorHint.script_non_zero_exit":
      "Inspect stderr and fix the script, or adjust node retry settings",
    "workflowRun.errorKind.script_timeout": "Script execution timed out",
    "workflowRun.errorHint.script_timeout":
      "Optimize the script or raise the node timeout before retrying",
    "workflowRun.errorKind.script_runtime_error": "Script runtime error",
    "workflowRun.errorHint.script_runtime_error":
      "Local process spawn or I/O failed transiently; retry the run",
    "workflowRun.errorKind.script_interpreter_not_found":
      "Script interpreter not found",
    "workflowRun.errorHint.script_interpreter_not_found":
      "Install the required interpreter locally and ensure it is on PATH",
    "workflowRun.errorKind.script_file_not_found":
      "Script file or working directory missing",
    "workflowRun.errorHint.script_file_not_found":
      "Verify the workspace-relative path exists and stays inside the workspace",
    "workflowRun.errorKind.script_output_schema_mismatch":
      "Script output violates schema",
    "workflowRun.errorHint.script_output_schema_mismatch":
      "Ensure the returned JSON object matches the declared output field names and types",
    "workflowRun.errorKind.script_invalid_config":
      "Script configuration invalid",
    "workflowRun.errorHint.script_invalid_config":
      "Fix the script node inputs or configuration and publish a new version",
    "workflowRun.errorKind.script_stop_unconfirmed":
      "Script process tree stop unconfirmed",
    "workflowRun.errorHint.script_stop_unconfirmed":
      "Ora could not confirm that the script and its child processes exited; automatic retry was halted so overlapping work cannot run",
    "workflowRun.errorKind.script_origin_blocked":
      "Script execution blocked for non-local workflow",
    "workflowRun.errorHint.script_origin_blocked":
      "Script nodes only run in locally created workflows until first-run confirmation lands; move the script node into a newly created local workflow",
    "workflowRun.errorAttempt": "Attempt {{count}}",
    "workflowRun.errorNotResumableHint":
      "This kind of failure usually comes from the workflow itself; resuming as-is will likely fail again. Edit the workflow and run it again.",
    "workflowRun.errorInjectedResumeHint":
      "Resuming on the same version tells the agent this failure's kind, reason and previous output so it can retry; if it still fails, revise the workflow and publish a new version.",
    "workflowRun.errorResumeWithoutInjectionHint":
      "This run does not pass failures to the agent: resuming on the same version will not tell it why this attempt failed; if it still fails, revise the workflow and publish a new version.",
    "workflowRun.injectedFailure.title":
      "Previous-failure context injected into this attempt",
    "workflowRun.resumeFromTopHint":
      "Use “Resume from failure” at the top to rerun this node",
    "workflowRun.nodeFromOlderSnapshotHint":
      "This node's result comes from the version this run used before switching",
    "workflowRun.aiDiagnosis.run": "Ask AI to analyze",
    "workflowRun.aiDiagnosis.running": "AI is analyzing…",
    "workflowRun.aiDiagnosis.rerun": "Analyze again",
    "workflowRun.aiDiagnosis.title": "AI guess ({{model}})",
    "workflowRun.aiDiagnosis.disclaimer":
      "This is a model's guess and drives no automatic decision.",
    "workflowRun.retryWait.label":
      "Waiting to retry (attempt {{attempt}}/{{max}}), starts in {{seconds}}s",
    "workflowRun.retryWait.labelStarting":
      "Waiting to retry (attempt {{attempt}}/{{max}}), starting…",
    "workflowRun.retryWait.attempt":
      "Waiting to retry (attempt {{attempt}}/{{max}})",
    "workflowRun.retryWait.countdown": "starts in {{seconds}}s",
    "workflowRun.retryWait.starting": "Starting…",
    "workflowRun.retryWait.sessionPending":
      "The last attempt failed and Ora will run this node again by itself; the new attempt's session appears here once it starts.",
    "workflowRun.failedAttempts.title": "Earlier failed attempts",
    "workflowRun.failedAttempts.replacedByRetry": "Retried automatically",
    "workflowRun.failedAttempts.replacedByScheduledRetry":
      "Automatic retry scheduled (not started)",
    "workflowRun.failedAttempts.replacedByResume": "Resumed manually",
    "workflowRun.failedAttempts.beforeRestart": "Before “Run again from start”",
    "workflowRun.failedAttempts.otherContainerExecution":
      "Other or unlinked container execution",
    "workflowRun.failedAttempts.rootCause": "Underlying error",
    "workflowRun.failedAttempts.chain": "Full error chain ({{levels}} levels)",
    "workflowRun.retry.exhausted_one":
      "Retried automatically {{count}} time, still failed",
    "workflowRun.retry.exhausted_other":
      "Retried automatically {{count}} times, still failed",
    "workflowRun.retry.abandoned":
      "The run ended while this node was waiting to retry, so the retry never started",
    "workflowRun.retry.notStarted":
      "This automatic retry was scheduled but never started",
    "workflowRun.retry.bound":
      "The prompt may have been sent. Automatic retries stopped. Check the result before resuming.",
    "workflowRun.retry.kindNotRetried":
      "This kind of failure is not retried automatically",
  },
} as const;
