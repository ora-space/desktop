// Pure translation data: safe to compose without importing feature implementation.
export const workflowEditorTranslations = {
  "zh-CN": {
    "settings.workflow.stageClean": "本次阶段编辑已清理无效归属",
    "settings.workflow.stage": "所属阶段",
    "settings.workflow.stageNew": "新建阶段",
    "settings.workflow.stageNone": "未分组",
    "settings.workflow.stageMixed": "多个阶段",
    "settings.workflow.stageManage": "管理阶段",
    "settings.workflow.stageReuse": "已使用此颜色",
    "settings.workflow.stageName": "阶段名称",
    "settings.workflow.stageDelete": "删除阶段",
    "settings.workflow.stageUp": "上移",
    "settings.workflow.stageDown": "下移",
    "settings.workflow.stageEdit": "编辑阶段",
    "settings.workflow.stageAll": "显示全部",
    "settings.workflow.foldAll": "全部折叠",
    "settings.workflow.unfoldAll": "全部展开",
    "settings.workflow.foldDetails": "阶段详情",
    "settings.workflow.foldCount": "{{count}} 个节点",
    "settings.workflow.foldUnused": "备用 {{count}}",
    "settings.workflow.foldHint": "修改布局、端口或连线前，请先全部展开。",
    "settings.workflow.stageNav": "阶段导航",
    "settings.workflow.stageInvalid": "阶段数据异常，原文已保留",
    "settings.workflow.stageClear": "移除异常布局",
    "settings.workflow.stageWarning": "阶段数据提示",
    "settings.workflow.stageConflict":
      "无法安全转换图格式，请恢复失败出口。冲突字段",
    "settings.workflow.stageCount": "已选 {{count}} 个节点",
    "settings.workflow.debug.feedback": "{{name}} 的反馈变量",
    "settings.workflow.debug.review": "预览改动",
    "settings.workflow.debug.invalid": "请检查{{field}}的值及其变量作用域。",
    "errors.workflow_name_conflict": "已存在同名工作流。",
    "errors.workflow_name_blank": "工作流名称不能为空。",
    "errors.workflow_not_found": "未找到该工作流。",
    "errors.workflow_snapshot_not_found": "未找到该工作流快照。",
    "errors.workflow_version_already_exists": "该工作流版本已存在。",
    "errors.workflow_version_invalid": "工作流版本无效。",
    "errors.workflow_version_reserved": "该工作流版本名称已保留。",
    "errors.workflow_cannot_delete_draft": "不能删除工作流草稿。",
    "errors.workflow_cannot_delete_active_version":
      "不能删除当前生效的工作流版本。",
    "errors.workflow_active_runs":
      "该工作流有待启动、运行中或尚未停稳的执行。请在执行停稳或清除待启动的运行后重试。",
    "errors.workflow_cannot_rollback_to_draft": "不能回滚到工作流草稿。",
    "errors.workflow_cannot_activate_draft": "不能激活工作流草稿。",
    "errors.workflow_snapshot_in_use": "该工作流快照正在使用中。",
    "settings.workflow.nodes": "节点",
    "settings.workflow.nodesHint": "点击添加到画布，再连接执行顺序。",
    "settings.workflow.unsupportedNodesSkipped":
      "已跳过 {{count}} 个本版本无法渲染的节点（{{kinds}}）",
    "settings.workflow.unsupportedNodesUnknownKind": "未知类型",
    "settings.workflow.add": "添加",
    "settings.workflow.addNode": "添加工作流节点",
    "settings.workflow.startAlreadyPresent": "工作流已包含开始节点",
    "settings.workflow.dragNodeHint": "可拖拽到画布，或点击居中添加",
    "settings.workflow.searchWorkflows": "搜索工作流",
    "settings.workflow.newWorkflow": "新建工作流",
    "settings.workflow.createWorkflowTitle": "新建工作流",
    "settings.workflow.untitledWorkflow": "新工作流 {{count}}",
    "settings.workflow.workflowName": "工作流名称",
    "settings.workflow.workflowNamePlaceholder": "请输入工作流名称",
    "settings.workflow.headerDescription": "工作流描述",
    "settings.workflow.renameWorkflow": "重命名",
    "settings.workflow.renameNamed": "重命名{{name}}",
    "settings.workflow.renameWorkflowTitle": "重命名“{{name}}”",
    "settings.workflow.openActions": "打开{{name}}的操作菜单",
    "settings.workflow.copyWorkflow": "复制",
    "settings.workflow.copyName": "{{name}} - 副本",
    "settings.workflow.copySuccess": "已创建副本“{{name}}”",
    "settings.workflow.importWorkflow": "导入工作流",
    "settings.workflow.exportWorkflow": "导出",
    "settings.workflow.importPublishSuccess":
      "已导入「{{name}}」并发布 {{version}}",
    "settings.workflow.exportError": "无法导出工作流文件。",
    "settings.workflow.transfer.importTitle": "确认导入",
    "settings.workflow.transfer.importFailedTitle": "无法导入",
    "settings.workflow.transfer.definitionInvalid":
      "工作流定义无效：{{details}}",
    "settings.workflow.transfer.pickDescription":
      "选择一个由 Ora 导出的 .reactflow.json 文件，确认内容后再创建。",
    "settings.workflow.transfer.dropZoneTitle": "拖入文件，或点击选择",
    "settings.workflow.transfer.dropZoneHint": "支持 .json / .reactflow.json",
    "settings.workflow.transfer.failure.invalidJson": "文件不是有效的 JSON。",
    "settings.workflow.transfer.failure.invalidJsonAt":
      "第 {{line}} 行第 {{column}} 列附近存在语法错误。请用 Ora 重新导出，或修正文件后再试。",
    "settings.workflow.transfer.failure.invalidJsonDetail":
      "请用 Ora 重新导出，或修正文件后再试。",
    "settings.workflow.transfer.failure.missingName": "文件缺少工作流名称。",
    "settings.workflow.transfer.failure.missingNameDetail":
      "请用 Ora 重新导出，或检查文件中的 name 字段。",
    "settings.workflow.transfer.failure.missingGraph":
      "文件缺少节点或连线数据。",
    "settings.workflow.transfer.failure.missingGraphDetail":
      "请用 Ora 重新导出，或检查文件中的 nodes 与 edges 字段。",
    "settings.workflow.transfer.failure.unknownNodeKind":
      "文件包含无法识别的节点类型「{{kind}}」。",
    "settings.workflow.transfer.failure.unknownNodeKindDetail":
      "该文件可能来自更新版本的 Ora，请升级后再导入。",
    "settings.workflow.transfer.failure.invalidAgentConfig":
      "Agent 节点「{{node}}」的配置无效。",
    "settings.workflow.transfer.failure.invalidAgentConfigDetail":
      "{{detail}}。请修正文件中的 agentConfig 后再导入。",
    "settings.workflow.transfer.failure.fileTooLarge": "文件大于 5 MB。",
    "settings.workflow.transfer.failure.fileTooLargeDetail":
      "请确认选择的是由 Ora 导出的工作流文件。",
    "settings.workflow.transfer.failureNote":
      "其他会被拦截的情况：缺少 name 或 nodes、节点类型无法识别、文件大于 5 MB。没有创建任何工作流。",
    "settings.workflow.transfer.close": "关闭",
    "settings.workflow.transfer.chooseOtherFile": "选择其他文件",
    "settings.workflow.transfer.chooseAgain": "重新选择",
    "settings.workflow.transfer.publishVersion": "发布版本",
    "settings.workflow.transfer.publishVersionPlaceholder": "留空则自动生成",
    "settings.workflow.transfer.versionInvalid":
      "版本不能为 draft、. 或 ..，不能包含斜杠，且不超过 128 个字符。",
    "settings.workflow.transfer.summaryNodes": "节点",
    "settings.workflow.transfer.summaryAgents": "Agent 节点",
    "settings.workflow.transfer.summaryGlobals": "全局变量",
    "settings.workflow.transfer.summaryDependencies": "插件依赖",
    "settings.workflow.transfer.missingWarningTitle":
      "{{total}} 项启用依赖尚未就绪。",
    "settings.workflow.transfer.missingWarning":
      "仍可导入并编辑；启动前请补齐缺失依赖、修复不可用 Skill、为歧义 Skill 指定来源，或检查读取失败 Skill 的磁盘与权限后重试读取。",
    "settings.workflow.transfer.unavailableWarning":
      "{{total}} 个 MCP 已安装但当前不可用。启动不受影响，但运行到使用它的节点时会失败，请检查其状态或配置。",
    "settings.workflow.transfer.allInstalled":
      "所有引用的插件都已安装，导入后可以直接运行。",
    "settings.workflow.transfer.dependencies": "插件依赖",
    "settings.workflow.transfer.recordedDependencies": "随文件记录的插件引用",
    "settings.workflow.transfer.dependencyCount": "{{usable}} / {{total}} 可用",
    "settings.workflow.transfer.referenceCount": "{{total}} 项",
    "settings.workflow.transfer.noDependencies":
      "未引用任何 MCP 或 Skill 插件。",
    "settings.workflow.transfer.usedBy": "用于：{{nodes}}",
    "settings.workflow.transfer.listSeparator": "、",
    "settings.workflow.transfer.status.installed": "已安装",
    "settings.workflow.transfer.status.unavailable": "不可用",
    "settings.workflow.transfer.status.unknown": "读取失败",
    "settings.workflow.transfer.status.missing": "未安装",
    "settings.workflow.transfer.status.needsUpdate": "需更新",
    "settings.workflow.transfer.status.ambiguous": "来源有歧义",
    "settings.workflow.transfer.chooseSkillSource":
      "导入后请到工作流编辑器移除该绑定，并选择具体 Skill 来源。",
    "settings.workflow.transfer.globalSkillScope":
      "仅检查 Ora 全局技能库。项目目录中的 Skill 需先在 Skills 页导入，或由插件提供。",
    "settings.workflow.skillLocal": "本地",
    "settings.workflow.transfer.chooseSkillSourceAction": "去编辑器指定来源",
    "settings.workflow.skillInvocationConflict":
      "不同 Skill 使用了相同调用名 /{{names}}，启动将被拒绝；请统一来源。",
    "settings.workflow.transfer.goInstall": "去安装",
    "settings.workflow.transfer.goImportSkill": "去导入 Skill",
    "settings.workflow.replacement.choose":
      "本地没有 Skill「{{name}}」，选择替换",
    "settings.workflow.replacement.keep": "不替换",
    "settings.workflow.replacement.keepHint":
      "作者用的是本地 Skill，你的本地库里没有。可以改用同名的插件版，内容可能不同。",
    "settings.workflow.replacement.useHint":
      "将改用插件版，内容可能与作者的不同。所有用到它的节点会一起改。",
    "settings.workflow.replacement.stale":
      "可用的 Skill 已经变化，没有替换。请重新选择。",
    "settings.workflow.replacement.importReady":
      "导入后，{{total}} 个本地 Skill 将改用插件版，其他依赖都已就绪。",
    "settings.workflow.replacement.applyNodes": "替换 {{total}} 个节点",
    "settings.workflow.replacement.updateLocal": "更新为当前本地 Skill",
    "settings.workflow.replacement.updateLocalNodes":
      "更新为当前本地 Skill（{{total}} 个节点）",
    "settings.workflow.replacement.updatedLocal":
      "已更新 {{total}} 个节点中的本地 Skill「{{name}}」",
    "settings.workflow.replacement.localUnavailable":
      "当前同名本地 Skill 不可用，请到 Skills 页修复或重新导入，或先替换为同名插件 Skill。",
    "settings.workflow.replacement.applied":
      "已在 {{total}} 个节点中替换「{{name}}」",
    "settings.workflow.replacement.publish": "替换并发布新版本",
    "settings.workflow.replacement.published":
      "已替换，并发布版本 {{version}}。",
    "settings.workflow.replacement.diverged":
      "这个工作流有未发布的改动，没有自动替换。请在编辑器里替换后发布。",
    "settings.workflow.replacement.failed": "替换失败：{{reason}}",
    "settings.workflow.replacement.openEditor": "去编辑器处理",
    "settings.workflow.transfer.goConfigure": "去配置",
    "settings.workflow.transfer.goReview": "去查看",
    "settings.workflow.transfer.bindingEnabled": "已启用",
    "settings.workflow.transfer.localSkillDiffers":
      "本地的内容和作者的不同，运行结果可能不一样",
    "settings.workflow.transfer.bindingDisabled": "已停用",
    "settings.workflow.transfer.publishAfterImport": "导入后立即发布为生效版本",
    "settings.workflow.transfer.publishAfterImportHint":
      "取消勾选则只创建草稿，需要手动发布后才能运行。",
    "settings.workflow.transfer.confirmImport": "导入",
    "settings.workflow.transfer.importAnyway": "仍然导入",
    "settings.workflow.transfer.importDraftSuccess": "已导入「{{name}}」为草稿",
    "settings.workflow.transfer.importedBadge": "新导入",
    "settings.workflow.sourcePlugin": "来自插件「{{name}}」",
    "settings.workflow.sourcePluginUninstalledBadge": "来源插件已卸载",
    "settings.workflow.transfer.exportMenuItem": "导出…",
    "settings.workflow.transfer.addMenu": "新建或导入工作流",
    "settings.workflow.transfer.newWorkflowShortcut": "Ctrl+N",
    "settings.workflow.transfer.importMenuItem": "导入工作流…",
    "settings.workflow.transfer.emptyCreate": "新建",
    "settings.workflow.transfer.emptyImport": "导入",
    "settings.workflow.transfer.exportTitle": "导出「{{name}}」",
    "settings.workflow.transfer.exportDescription":
      "生成可在其他设备导入的 .reactflow.json 文件。",
    "settings.workflow.transfer.exportSource": "导出内容",
    "settings.workflow.transfer.currentDraft": "当前草稿",
    "settings.workflow.transfer.currentDraftHint": "包含尚未发布的改动",
    "settings.workflow.transfer.currentDraftSavedHint":
      "包含尚未发布的改动 · {{time}} 保存",
    "settings.workflow.transfer.activeVersion": "生效中",
    "settings.workflow.transfer.activeVersionDetail": "{{time}} · 当前生效",
    "settings.workflow.transfer.fileName": "文件名",
    "settings.workflow.transfer.loadingVersion": "正在读取版本内容…",
    "settings.workflow.transfer.referenceOnlyNotice":
      "只记录插件 ID 和启用状态，不打包插件，也不包含任何密钥或插件配置。对方导入时会看到缺失的插件。",
    "settings.workflow.transfer.previewStructure": "预览文件结构",
    "settings.workflow.transfer.confirmExport": "导出…",
    "settings.workflow.transfer.exportSuccess": "已导出 {{name}}",
    "settings.workflow.noWorkflows": "没有匹配的工作流",
    "settings.workflow.deleteWorkflowTitle": "删除“{{name}}”？",
    "settings.workflow.deleteWorkflowDescription":
      "删除工作流后，已停稳的历史运行仍可查看和删除。存在待启动、运行中或尚未停稳的执行时，无法删除该工作流。此操作无法撤销。",
    "settings.workflow.emptyTitle": "还没有工作流",
    "settings.workflow.emptyDescription":
      "新建或导入一个工作流，开始在画布中编排节点。",
    "settings.workflow.loading": "正在加载工作流…",
    "settings.workflow.creationWorkspace":
      "请先创建或选择工作区，再添加 Agent 节点。",
    "settings.workflow.chooseCreationModel": "请选择这个节点使用的模型。",
    "settings.workflow.loadError": "无法加载工作流。",
    "settings.workflow.canvas": "工作流画布",
    "settings.workflow.duplicateNodes": "原位复制",
    "settings.workflow.alignLeft": "左对齐",
    "settings.workflow.alignTop": "顶对齐",
    "settings.workflow.distributeHorizontal": "横向均分",
    "settings.workflow.deleteNodes": "删除",
    "settings.workflow.deleteNodesCount": "删除 {{count}} 个节点",
    "settings.workflow.connections": "工作流连线",
    "settings.workflow.canvasControls": "画布视图控制",
    "settings.workflow.canvasTools": "画布工具",
    "settings.workflow.addAnnotation": "添加注释",
    "settings.workflow.pointerMode": "指针模式",
    "settings.workflow.handMode": "手型模式",
    "settings.workflow.organizeNodes": "整理节点",
    "settings.workflow.organizeComplete": "已整理工作流节点",
    "settings.workflow.undoOrganize": "撤销",
    "settings.workflow.undo": "撤销",
    "settings.workflow.redo": "重做",
    "settings.workflow.changeHistory": "变更历史",
    "settings.workflow.historyCurrent": "当前状态",
    "settings.workflow.historyStepsBack": "{{count}} 步后退",
    "settings.workflow.historyStepsForward": "{{count}} 步前进",
    "settings.workflow.historySessionStart": "会话开始",
    "settings.workflow.historyAnnotation": "注释",
    "settings.workflow.historyUnknownNode": "未知节点",
    "settings.workflow.historyClear": "清除历史记录",
    "settings.workflow.historyHint":
      "编辑操作仅保存在当前会话中，离开编辑器后将被清除。自动保存和版本历史不受影响。",
    "settings.workflow.historyEventNodeAdd": "添加节点",
    "settings.workflow.historyEventAnnotationAdd": "添加注释",
    "settings.workflow.historyEventNodeDelete": "删除节点",
    "settings.workflow.historyEventEdgeDelete": "删除连线",
    "settings.workflow.historyEventEdgeConnect": "连接节点",
    "settings.workflow.historyEventEdgeReconnect": "调整连线",
    "settings.workflow.historyEventNodeMove": "移动节点",
    "settings.workflow.historyEventIterationResize": "调整迭代区域大小",
    "settings.workflow.historyEventOrganize": "整理节点",
    "settings.workflow.historyEventNodeEdit": "编辑节点",
    "settings.workflow.historyEventAnnotationEdit": "编辑注释",
    "settings.workflow.historyEventRename": "重命名工作流",
    "settings.workflow.historyEventVariables": "修改全局变量",
    "settings.workflow.annotationText": "注释内容",
    "settings.workflow.annotationPlaceholder": "输入注释…",
    "settings.workflow.annotationEditHint": "单击编辑注释",
    "settings.workflow.annotationTheme": "切换为 {{theme}} 注释颜色",
    "settings.workflow.deleteAnnotation": "删除注释",
    "settings.workflow.collapseLibrary": "收起工作流列表",
    "settings.workflow.expandLibrary": "展开工作流列表",
    "settings.workflow.resizeLibrary": "调整工作流列表宽度；双击恢复默认宽度",
    "settings.workflow.closeConfiguration": "收起节点配置",
    "settings.workflow.expandConfiguration": "展开节点配置",
    "settings.workflow.resizeConfiguration":
      "调整节点配置宽度；双击恢复默认宽度",
    "settings.workflow.zoomOut": "缩小画布",
    "settings.workflow.zoomIn": "放大画布",
    "settings.workflow.fitView": "显示完整工作流",
    "settings.workflow.scrollToSelectedNode": "滚动至选中节点",
    "settings.workflow.resetView": "重置画布视图",
    "settings.workflow.minimap": "工作流小地图",
    "settings.workflow.canvasHint":
      "指针模式左拖框选 · 手型模式左拖平移 · 中键平移 · 滚轮缩放 · 节点对齐网格，靠近时贴齐其他节点",
    "settings.workflow.connectTo": "连接到{{name}}",
    "settings.workflow.connectFrom": "从{{name}}开始连接",
    "settings.workflow.selectConnection": "选择从{{source}}到{{target}}的连线",
    "settings.workflow.moveConnectionSource": "移动连线起点：{{name}}",
    "settings.workflow.moveConnectionTarget": "移动连线终点：{{name}}",
    "settings.workflow.deleteNamed": "删除{{name}}",
    "settings.workflow.immediate": "立即执行",
    "settings.workflow.configuration": "配置",
    "settings.workflow.selectNodeHint": "选择节点以编辑详细参数",
    "settings.workflow.noSelection": "尚未选择节点",
    "settings.workflow.noSelectionHint": "从画布中点选一张卡片以配置节点。",
    "settings.workflow.nodeSuffix": "{{type}}节点",
    "settings.workflow.section.inputVariables": "输入变量",
    "settings.workflow.section.parameters": "参数",
    "settings.workflow.section.core": "基础配置",
    "settings.workflow.section.capabilities": "能力与工具",
    "settings.workflow.section.interactionAndOutput": "交互与输出",
    "settings.workflow.section.faultTolerance": "容错与重试",
    "settings.workflow.section.scriptSource": "运行环境与来源",
    "settings.workflow.section.scriptIo": "输入与输出",
    "settings.workflow.section.scriptRuntime": "执行配置",
    "settings.workflow.field.initialPrompt": "初始 Prompt",
    "settings.workflow.field.inputVariableName": "变量名 {{index}}",
    "settings.workflow.field.inputVariableNamePlaceholder": "变量名",
    "settings.workflow.field.inputVariableDefault": "默认值 {{index}}",
    "settings.workflow.field.inputVariableType": "变量类型 {{index}}",
    "settings.workflow.field.defaultPlaceholder": "如 repository",
    "settings.workflow.start.addVariable": "添加变量",
    "settings.workflow.start.valueOptional": "可选初始值；可在部署后填写",
    "settings.workflow.start.removeVariable": "移除变量",
    "settings.workflow.start.emptyVariables": "尚未添加输入字段",
    "settings.workflow.start.configureAfterDeploy": "部署后填写",
    "settings.workflow.start.editVariable": "编辑变量 {{name}}",
    "settings.workflow.start.deleteVariable": "删除变量 {{name}}",
    "settings.workflow.start.createVariableTitle": "新增变量",
    "settings.workflow.start.editVariableTitle": "编辑变量",
    "settings.workflow.start.fieldType": "字段类型",
    "settings.workflow.start.valueType": "值类型",
    "settings.workflow.start.valueTypeHint":
      "JSON 字段可声明任意结构化类型，初始值与运行输入需匹配该类型。",
    "settings.workflow.start.fieldTypes.text-input": "文本",
    "settings.workflow.start.fieldTypes.paragraph": "段落",
    "settings.workflow.start.fieldTypes.select": "下拉选项",
    "settings.workflow.start.fieldTypes.number": "数字",
    "settings.workflow.start.fieldTypes.checkbox": "复选框",
    "settings.workflow.start.fieldTypes.file": "单文件",
    "settings.workflow.start.fieldTypes.file-list": "文件列表",
    "settings.workflow.start.fieldTypes.json": "JSON",
    "settings.workflow.start.variableName": "变量名称",
    "settings.workflow.start.displayName": "显示名称",
    "settings.workflow.start.displayNamePlaceholder": "运行时展示的字段名称",
    "settings.workflow.start.maxLength": "最大长度",
    "settings.workflow.start.maxLengthPlaceholder": "例如 200",
    "settings.workflow.start.maxLengthInvalid": "最大长度必须是正整数。",
    "settings.workflow.start.maxLengthSummary": "最多 {{count}} 字符",
    "settings.workflow.start.valueTooLong": "内容不能超过 {{count}} 个字符。",
    "settings.workflow.start.initialValue": "初始值",
    "settings.workflow.start.noInitialValue": "不设置初始值",
    "settings.workflow.start.required": "必填",
    "settings.workflow.start.checked": "已选中",
    "settings.workflow.start.unchecked": "未选中",
    "settings.workflow.start.options": "选项",
    "settings.workflow.start.option": "选项 {{index}}",
    "settings.workflow.start.addOption": "添加选项",
    "settings.workflow.start.deleteOption": "删除选项 {{index}}",
    "settings.workflow.start.optionsInvalid":
      "请至少添加一个非空且不重复的选项。",
    "settings.workflow.start.initialOptionInvalid": "初始值必须是已有选项。",
    "settings.workflow.start.optional": "（可选）",
    "settings.workflow.start.initialValueHint":
      "留空后，可在部署后的运行启动页填写。",
    "settings.workflow.start.variableNameInvalid":
      "请填写不含句点且不重复的变量名称。",
    "settings.workflow.field.operation": "操作",
    "settings.workflow.field.variable": "变量 {{index}}",
    "settings.workflow.field.operator": "条件 {{index}}",
    "settings.workflow.field.value": "值 {{index}}",
    "settings.workflow.field.parameterName": "参数名 {{index}}",
    "settings.workflow.field.parameterValue": "参数值 {{index}}",
    "settings.workflow.condition.branchTitle": "分支 {{index}}",
    "settings.workflow.condition.branchLogic": "分支 {{index}} 逻辑",
    "settings.workflow.condition.logicAnd": "满足以下所有条件",
    "settings.workflow.condition.logicOr": "满足以下任一条件",
    "settings.workflow.condition.not": "非",
    "settings.workflow.condition.toggleNot": "切换条件 {{index}} 的非",
    "settings.workflow.condition.addRule": "添加条件",
    "settings.workflow.condition.removeRule": "移除条件",
    "settings.workflow.condition.addBranch": "添加分支",
    "settings.workflow.condition.addElif": "ELIF",
    "settings.workflow.condition.removeBranch": "移除分支",
    "settings.workflow.condition.otherCases": "其他情况",
    "settings.workflow.condition.defaultBranch": "默认分支",
    "settings.workflow.condition.elseDescription":
      "用于定义当 IF 和 ELIF 条件不满足时执行的逻辑。",
    "settings.workflow.condition.unset": "条件未设置",
    "settings.workflow.condition.variablePlaceholder": "如 工具1.exit_code",
    "settings.workflow.condition.operatorPlaceholder": "选择条件",
    "settings.workflow.condition.valuePlaceholder": "输入值",
    "settings.workflow.aggregation.description":
      "按声明顺序取第一个已产出的候选变量，原值透传为输出。声明顺序即优先级。",
    "settings.workflow.aggregation.selectorLabel": "候选变量 {{index}}",
    "settings.workflow.aggregation.variablePlaceholder": "选择候选变量",
    "settings.workflow.aggregation.moveUp": "上移候选变量",
    "settings.workflow.aggregation.moveDown": "下移候选变量",
    "settings.workflow.aggregation.removeSelector": "移除候选变量",
    "settings.workflow.aggregation.addSelector": "添加候选变量",
    "settings.workflow.aggregation.emptyHint":
      "尚无候选变量。请先从各分支连入本节点，再在此添加分支产出的变量。",
    "settings.workflow.aggregation.typeMismatch":
      "候选变量类型不一致，运行前需要统一为相同类型。",
    "settings.workflow.aggregation.outputHint":
      "下游节点通过“输出”引用聚合结果；全部候选都未产出时节点会失败。",
    "settings.workflow.tool.addParameter": "添加参数",
    "settings.workflow.tool.removeParameter": "移除参数",
    "settings.workflow.tool.noOperations": "该工具暂无可选操作",
    "settings.workflow.field.waitStrategy": "等待策略",
    "settings.workflow.field.failureStrategy": "失败策略",
    "settings.workflow.field.waitCount": "完成数量",
    "settings.workflow.field.maxAttempts": "最大次数",
    "settings.workflow.field.exitCondition": "退出条件",
    "settings.workflow.field.maxIterations": "最大轮次",
    "settings.workflow.field.loopInitialValue": "初始值",
    "settings.workflow.field.approvalPrompt": "审批说明",
    "settings.workflow.field.iterationIterator": "迭代源",
    "settings.workflow.field.iterationCollect": "收集目标",
    "settings.workflow.field.iterationErrorStrategy": "错误策略",
    "settings.workflow.iteration.failStrategy": "任一轮失败即失败",
    "settings.workflow.iteration.continueStrategy": "失败轮记入账本并继续",
    "settings.workflow.variableSelect.empty": "暂无可用变量",
    "settings.workflow.iteration.iteratorPlaceholder": "选择一个数组变量",
    "settings.workflow.iteration.collectPlaceholder": "选择区域内节点变量",
    "settings.workflow.iteration.iteratorEmpty": "迭代源未设置",
    "settings.workflow.iteration.collectEmpty": "收集目标未设置",
    "settings.workflow.iteration.iteratorNotArray": "迭代源必须是数组类型变量",
    "settings.workflow.iteration.hint":
      "对迭代源数组的每个元素执行一轮区域内的节点；每轮绑定 {iter}.item 与 {iter}.index，完成后暴露 output / entries / failed_count 三个变量。",
    "settings.workflow.iteration.collapse": "折叠迭代区域",
    "settings.workflow.iteration.expand": "展开迭代区域",
    "settings.workflow.iteration.dropHint": "请使用区域内的添加节点入口",
    "settings.workflow.iteration.emptyHint": "区域为空，请从内部起点添加节点",
    "settings.workflow.iteration.regionSummary": "循环体节点：{{total}} 个",
    "settings.workflow.iteration.entryHandle": "连接到循环体首节点",
    "settings.workflow.iteration.internalStart": "内部起点",
    "settings.workflow.iteration.addNode": "向迭代区域添加节点",
    "settings.workflow.iteration.useInternalAdd":
      "节点不能跨区域拖动，请使用迭代区域内的添加节点入口。",
    "settings.workflow.cutSkippedStart": "开始节点不可剪切，已保留",
    "settings.workflow.iteration.noSupportedNodes":
      "当前没有可用于迭代区域的节点",
    "settings.workflow.insertOnEdge": "在连线上插入节点",
    "settings.workflow.iteration.insertOnEdge": "在内部连线上插入节点",
    "settings.workflow.iteration.appendBranch": "在 {{branch}} 分支后添加节点",
    "settings.workflow.iteration.appendOutput": "在 {{name}} 后添加节点",
    "settings.workflow.iteration.deleteTitle": "删除非空迭代区域？",
    "settings.workflow.iteration.deleteDescription":
      "此区域包含 {{count}} 个节点。继续将级联删除区域、成员及相关连线；可使用撤销完整恢复。",
    "settings.workflow.iteration.collectTargetDeleted":
      "已清空 {{count}} 个迭代区域的收集目标，请重新配置。",
    "settings.workflow.iteration.interactiveUnavailable":
      "迭代区域内的 Agent 不能开启交互模式。",
    "settings.workflow.iteration.interactiveRepairHint":
      "此旧节点仍开启交互模式，发布会被拒绝。请关闭后再发布。",
    "settings.workflow.iteration.disableInteractive": "关闭交互模式",
    "settings.workflow.field.scopedInteractiveNotice":
      "循环内交互式 Agent 会按当前项或当前轮串行暂停等待人工介入；使用完成信号或任务判定需 Agent 支持宿主 HTTP MCP。",
    "settings.workflow.junction.waitAll": "全部分支完成",
    "settings.workflow.junction.waitAny": "任一分支完成",
    "settings.workflow.junction.waitCount": "至少 N 个完成",
    "settings.workflow.junction.failFast": "任一失败则失败",
    "settings.workflow.junction.collectResults": "收集结果继续",
    "settings.workflow.loop.exitConditionPlaceholder":
      "如 verification.status == passed",
    "settings.workflow.loop.interruptAtLimit": "达到最大轮次时中断工作流",
    "settings.workflow.loop.limitHint":
      "结束条件仍未满足时，开启则标记失败并中断；关闭则结束循环、输出最后一轮结果并继续后续节点。执行或数据校验错误仍会失败。",
    "settings.workflow.loop.until": "结束条件",
    "settings.workflow.loop.untilLogic": "结束条件组合方式",
    "settings.workflow.loop.defaultBehavior":
      "执行到退出循环节点时提前结束；否则每轮完成后检查结束条件。可删除所有条件，改用退出节点或最大轮次结束。达到最大轮次时按配置结束。输出引用的值必须已生成。",
    "settings.workflow.loop.legacyUnsupported":
      "此旧循环节点缺少可执行配置，请删除后重新添加。",
    "settings.workflow.subflow.hint":
      "子流程用于封装可复用的复杂业务步骤。执行引擎接入后生效。",
    "settings.workflow.field.name": "名称",
    "settings.workflow.field.description": "说明",
    "settings.workflow.editNodeTitle": "双击编辑节点名称",
    "settings.workflow.addDescription": "添加描述…",
    "settings.workflow.characterCount": "{{count}}/{{max}}",
    "settings.workflow.versionHistory": "版本历史",
    "settings.workflow.searchVersions": "搜索版本",
    "settings.workflow.noMatchingVersions": "没有匹配的版本",
    "settings.workflow.currentDraft": "当前草稿",
    "settings.workflow.editableDraft": "可编辑",
    "settings.workflow.publishedVersion": "已发布版本",
    "settings.workflow.activeVersion": "生效中",
    "settings.workflow.activateVersion": "设为生效版本",
    "settings.workflow.activateVersionSuccess": "已将 {{version}} 设为生效版本",
    "settings.workflow.previewingActiveVersion":
      "这是当前生效的版本，运行工作流时会使用它。",
    "settings.workflow.unpublished": "暂未发布",
    "settings.workflow.activeVersionChip": "生效中 · {{version}}",
    "settings.workflow.previewingVersionBanner": "预览 {{version}} · 只读",
    "settings.workflow.returnToDraft": "返回草稿",
    "settings.workflow.restoreVersion": "恢复到此版本",
    "settings.workflow.save": "保存",
    "settings.workflow.saving": "保存中…",
    "settings.workflow.saved": "已保存",
    "settings.workflow.liveSaved": "已实时保存 最近修改时间：{{time}}",
    "settings.workflow.unsaved": "未保存",
    "settings.workflow.saveError": "保存工作流失败。",
    "settings.workflow.publish": "发布",
    "settings.workflow.publishDraft": "发布当前草稿",
    "settings.workflow.publishTitle": "发布工作流",
    "settings.workflow.publishDescription":
      "发布后，当前草稿将固化为可运行的工作流版本。",
    "settings.workflow.publishVersionPlaceholder":
      "版本名（可选，留空自动生成）",
    "settings.workflow.publishError": "发布工作流失败。",
    "settings.workflow.publishSuccess": "已发布版本 {{version}}",
    "settings.workflow.deleteSuccess": "已删除“{{name}}”",
    "settings.workflow.versionLoadError": "无法加载该版本。",
    "settings.workflow.restoreError": "恢复版本失败。",
    "settings.workflow.deleteVersion": "删除版本 {{version}}",
    "settings.workflow.deleteVersionError": "删除版本失败。",
    "settings.workflow.deleteVersionSuccess": "已删除版本 {{version}}",
    "settings.workflow.deleteVersionConfirmTitle": "删除此版本？",
    "settings.workflow.deleteVersionConfirmDescription":
      "此操作会删除该已发布版本，无法撤销。",
    "settings.workflow.field.model": "模型",
    "settings.workflow.field.tool": "工具",
    "settings.workflow.field.condition": "分支条件",
    "settings.workflow.field.aggregation": "聚合候选",
    "settings.workflow.field.instruction": "执行指令",
    "settings.workflow.onlyOriginalAgent": "仅限原 Agent（{{agent}}）",
    "settings.workflow.onlyAgent": "仅限此 Agent",
    "settings.workflow.localModelPreview": "本机自动匹配 · 原配置 {{original}}",
    "settings.workflow.chooseAgentModel": "请重新选择 Agent 和模型",
    "settings.workflow.field.agentModel": "Agent 模型",
    "settings.workflow.field.role": "角色",
    "settings.workflow.nodeParameters": "配置参数",
    "settings.workflow.script.runtime": "脚本语言",
    "settings.workflow.script.bashHostHint":
      "Windows 上请安装 Git for Windows 或将本机 Bash 加入 PATH。",
    "settings.workflow.script.sourceKind": "脚本来源",
    "settings.workflow.script.sourceInline": "内联脚本",
    "settings.workflow.script.sourceWorkspaceFile": "工作区文件",
    "settings.workflow.script.code": "脚本代码",
    "settings.workflow.script.filePath": "工作区相对路径",
    "settings.workflow.script.fileArgs": "附加参数（空格分隔）",
    "settings.workflow.script.inputs": "输入变量",
    "settings.workflow.script.addInput": "添加输入",
    "settings.workflow.script.selectVariable": "选择上游变量",
    "settings.workflow.script.outputs": "输出变量（JSON）",
    "settings.workflow.script.addOutput": "添加输出",
    "settings.workflow.script.removeItem": "删除",
    "settings.workflow.script.timeoutMs": "超时时间 (ms)",
    "settings.workflow.script.workingDir": "工作子目录",
    "settings.workflow.script.env": "环境变量",
    "settings.workflow.script.externalEnvNotice":
      "非本地（含来源未知）的工作流运行前必须移除这里的变量。业务参数请使用脚本输入。",
    "settings.workflow.script.debugEnvHistoryNotice":
      "本地环境变量的值会随调试补丁持久化进入调试历史；敏感参数建议通过已有输入变量传入。",
    "settings.workflow.script.envName": "环境变量名称",
    "settings.workflow.script.envValue": "{{key}} 的值",
    "settings.workflow.script.removeEnv": "移除 {{key}}",
    "settings.workflow.script.addEnv": "添加环境变量",
    "settings.workflow.script.retryEnabled": "启用自动重试",
    "settings.workflow.script.retryMax": "最大重试次数",
    "settings.workflow.script.retryDelay": "初始退避 (秒)",
    "settings.workflow.script.dryRunTitle": "单节点 Mock 试跑",
    "settings.workflow.script.dryRunWorkspace": "试跑工作区",
    "settings.workflow.script.dryRunTemporaryDirectory":
      "无工作区（临时工作目录）",
    "settings.workflow.script.dryRunStaleResult":
      "设置已变更，请重新试跑后再同步。",
    "settings.workflow.script.dryRunWorkspaceRequired":
      "使用工作区文件或工作子目录时必须选择工作区。",
    "settings.workflow.script.dryRunMockInputs": "Mock 输入 (JSON)",
    "settings.workflow.script.dryRunResetInputs": "重置模板",
    "settings.workflow.script.dryRunRun": "试跑节点",
    "settings.workflow.script.dryRunStop": "停止",
    "settings.workflow.script.dryRunRunning": "试跑中...",
    "settings.workflow.script.dryRunStatusSucceeded": "成功",
    "settings.workflow.script.dryRunStatusSchemaMismatch": "Schema 不匹配",
    "settings.workflow.script.dryRunStatusFailed": "执行失败",
    "settings.workflow.script.dryRunStatusTimedOut": "已超时",
    "settings.workflow.script.dryRunStatusCancelled": "已取消",
    "settings.workflow.script.dryRunExitCode": "退出码",
    "settings.workflow.script.dryRunDuration": "耗时",
    "settings.workflow.script.dryRunStdout": "stdout",
    "settings.workflow.script.dryRunStderr": "stderr",
    "settings.workflow.script.dryRunTruncated": "（已截断）",
    "settings.workflow.script.dryRunRawOutput": "ORA_OUTPUT_FILE 原始输出",
    "settings.workflow.script.dryRunSchemaCheck": "输出 Schema 对照",
    "settings.workflow.script.dryRunSchemaValid": "符合声明 Schema",
    "settings.workflow.script.dryRunSchemaInvalid": "不符合声明 Schema",
    "settings.workflow.script.dryRunSchemaNotDeclared": "未声明业务输出变量",
    "settings.workflow.script.dryRunFieldMatched": "匹配",
    "settings.workflow.script.dryRunFieldMissing":
      "本次未返回（保留声明，可手动删除）",
    "settings.workflow.script.dryRunFieldTypeMismatch": "类型不匹配",
    "settings.workflow.script.dryRunFieldExtra": "新增字段",
    "settings.workflow.script.dryRunSyncOutputs":
      "将返回字段同步到输出变量定义",
    "settings.workflow.script.dryRunSyncedNotice":
      "已同步 {{count}} 个输出字段",
    "settings.workflow.script.dryRunSkippedNotice":
      "已跳过 {{count}} 个不可同步字段（{{names}}）",
    "settings.workflow.script.dryRunInvalidInputsJson":
      "Mock 输入必须是合法的 JSON 对象",
    "settings.workflow.searchAvailableAgentModels": "搜索可用 Agent 模型",
    "settings.workflow.noAvailableAgentModels": "没有可用 Agent 模型",
    "settings.workflow.searchAvailableRoles": "搜索可用角色",
    "settings.workflow.noAvailableRoles": "没有可用角色",
    "settings.workflow.noRole": "无角色",
    "settings.workflow.field.skills": "必需 Skill",
    "settings.workflow.addSkill": "添加 Skill",
    "settings.workflow.searchAvailableSkills": "搜索可添加的 Skill",
    "settings.workflow.noAvailableSkills": "没有可添加的 Skill",
    "settings.workflow.noConfiguredSkills": "本节点没有强制调用项",
    "settings.workflow.enabledSkillCount": "{{enabled}}/{{total}} 个必需项",
    "settings.workflow.toggleSkill": "启用或禁用 {{name}}",
    "settings.workflow.removeSkill": "移除 {{name}}",
    "settings.workflow.skillRequirementHint":
      "Skill 会安装到工作区；在此启用表示本节点必须调用，不代表安全隔离。",
    "settings.workflow.field.mcps": "允许的 MCP",
    "settings.workflow.addMcp": "添加 MCP",
    "settings.workflow.mcp.loading": "正在加载已安装的 MCP…",
    "settings.workflow.mcp.loadError": "无法加载已安装的 MCP，已有配置已保留。",
    "settings.workflow.mcp.retry": "重新加载 MCP",
    "settings.workflow.mcp.installHint": "请先在插件设置中安装 MCP 插件。",
    "settings.workflow.mcp.missing": "插件未安装或不可用",
    "settings.workflow.mcp.configurationIncomplete": "插件配置未完成",
    "settings.workflow.mcp.configurationUnavailable": "无法读取插件配置",
    "settings.workflow.mcp.invalidDeclaration": "插件声明无效",
    "settings.workflow.searchAvailableMcps": "搜索可添加的 MCP",
    "settings.workflow.noAvailableMcps": "没有可添加的 MCP",
    "settings.workflow.noConfiguredMcps": "本节点未获授权使用任何 MCP",
    "settings.workflow.enabledMcpCount": "{{enabled}}/{{total}} 个已授权",
    "settings.workflow.toggleMcp": "启用或禁用 {{name}}",
    "settings.workflow.removeMcp": "移除 {{name}}",
    "settings.workflow.mcpAuthorizationHint":
      "安装只会加入全局可选目录；只有在此启用的 MCP 才会授权给本节点会话。",
    "settings.workflow.field.prompt": "自定义 Prompt",
    "settings.workflow.field.insertVariable": "插入变量",
    "settings.workflow.field.promptCharacterCount": "{{count}} 个字符",
    "settings.workflow.field.copyPrompt": "复制文本",
    "settings.workflow.field.expandPrompt": "放大文本框",
    "settings.workflow.field.interactive": "交互模式",
    "settings.workflow.field.promptInactivity": "长时间未收到进展时",
    "settings.workflow.promptInactivity.timeout": "按默认超时规则处理",
    "settings.workflow.promptInactivity.wait": "持续等待",
    "settings.workflow.promptInactivity.unbounded": "无限等待（需手动停止）",
    "settings.workflow.promptInactivity.hint":
      "持续等待时，收到进展会重新计时。连续 {{minutes}} 分钟无进展后本轮失败，不会自动重发。",
    "settings.workflow.field.interactiveDescription":
      "开启后节点首轮结束会停在等待人工输入，可在节点内持续对话。",
    "settings.workflow.field.completionSignal": "完成判定",
    "settings.workflow.completionSignal.end_turn": "回合正常结束即可",
    "settings.workflow.completionSignal.agent": "智能体显式上报完成",
    "settings.workflow.completionSignal.hint":
      "选择“智能体显式上报完成”时，回合正常结束后仍需要智能体调用完成工具或由你确认，才会推进工作流。",
    "settings.workflow.field.autoAcceptAgentCompletion": "自动接受智能体完成",
    "settings.workflow.autoAcceptAgentCompletion.hint":
      "回合正常结算且智能体已上报完成时，无需人工确认直接推进；异常停靠和首轮不会自动接受。",
    "settings.workflow.field.structuredOutput": "结构化输出",
    "settings.workflow.failureBlock.toggle": "任务未达标时阻塞工作流",
    "settings.workflow.failureBlock.criteria": "成功判定标准",
    "settings.workflow.failureBlock.example":
      "例如，所有测试通过，且输出列出修改过的文件",
    "settings.workflow.failureBlock.invalid": "请输入 1 到 4000 个字符。",
    "settings.workflow.failureBlock.strategyChanged":
      "完成策略已切换为 Agent 完成信号。",
    "settings.workflow.failureBlock.unavailable":
      "容器内仅自动 Agent 节点支持任务阻塞。",
    "settings.workflow.failureBlock.requiresMcp":
      "Agent 需要支持 HTTP MCP 才能提交任务判定。",
    "settings.workflow.handoff.toggle": "交接说明",
    "settings.workflow.handoff.hint":
      "开启后，Agent 需通过宿主工具提交四段交接说明（依赖 Agent 支持 HTTP MCP 工具调用）；未提交时下游引用会明确报错，不会静默留空。",
    "settings.workflow.field.completionFiles": "完成时检查的文件",
    "settings.workflow.completion.hint":
      "点击完成时检查运行 workspace：声明的文件缺失或未变更会阻止完成，补齐或修改后可再次点击完成。路径须是 workspace 内的相对路径，可使用 *、**、?。",
    "settings.workflow.completion.empty": "尚未声明文件；完成时不做文件检查。",
    "settings.workflow.completion.path": "文件 {{index}} 路径",
    "settings.workflow.completion.pathPlaceholder": "例如 reports/*.md",
    "settings.workflow.completion.mustChange": "文件 {{index}} 必须变更",
    "settings.workflow.completion.mustChangeLabel": "必须变更",
    "settings.workflow.completion.remove": "移除文件 {{index}}",
    "settings.workflow.completion.add": "添加文件",
    "settings.workflow.completion.count": "{{count}} / {{max}} 个文件",
    "settings.workflow.completion.checklist.toggle": "运行时交付物清单",
    "settings.workflow.completion.checklist.hint":
      "启用后，Agent 在运行时声明文件交付物清单，由你确认后按该修订验收；启用会写入 schemaVersion 10。",
    "settings.workflow.completion.checklist.unavailable.nonInteractive":
      "交付物清单仅支持交互式 Agent 节点。",
    "settings.workflow.completion.checklist.unavailable.container":
      "交付物清单仅支持根级 Agent 节点，容器内成员暂不支持。",
    "settings.workflow.completion.checklist.unavailable.endTurn":
      "交付物清单需要完成判定为“智能体显式上报完成”。",
    "settings.workflow.completion.checklist.invalid":
      "当前配置不满足交付物清单的启用条件（根级交互式 Agent、completionSignal: agent、schemaVersion 10）。",
    "settings.workflow.completion.checklist.invalidValue":
      "completion.checklist 只能显式为 true；false、null 或其他值都会被图校验拒绝。",
    "settings.workflow.completionSignal.checklistRequiresAgent":
      "已启用交付物清单，完成判定必须保持为“智能体显式上报完成”；如需切换，请先关闭交付物清单。",
    "settings.workflow.completion.pathIssue.empty": "请填写文件路径。",
    "settings.workflow.completion.pathIssue.tooLong":
      "路径不能超过 {{max}} 个 UTF-8 字节。",
    "settings.workflow.completion.pathIssue.controlCharacter":
      "路径不能包含控制字符。",
    "settings.workflow.completion.pathIssue.backslash":
      "请使用 / 作为分隔符，路径不能包含反斜杠。",
    "settings.workflow.completion.pathIssue.unsupportedGlobCharacter":
      "路径只能使用 *、** 和 ? 作为通配符。",
    "settings.workflow.completion.pathIssue.negation": "不支持取反（!）写法。",
    "settings.workflow.completion.pathIssue.absolute":
      "路径必须是 workspace 内的相对路径。",
    "settings.workflow.completion.pathIssue.emptySegment":
      "路径不能包含空段或 . 段。",
    "settings.workflow.completion.pathIssue.parentTraversal":
      "路径不能包含 .. 段。",
    "settings.workflow.completion.pathIssue.drivePrefix":
      "路径不能包含 Windows 盘符。",
    "settings.workflow.completion.pathIssue.reservedName":
      "路径不能使用 Windows 保留设备名。",
    "settings.workflow.completion.pathIssue.invalidGlobstar":
      "** 通配符必须单独占一段路径。",
    "settings.workflow.completion.pathIssue.segmentTooLong":
      "单段路径不能超过 255 个字节或 UTF-16 编码单元。",
    "settings.workflow.completion.pathIssue.tooDeep":
      "路径不能超过 32 层目录。",
    "settings.workflow.field.retry": "发送前失败自动重试",
    "settings.workflow.field.retryMaxRetries": "最多重试次数",
    "settings.workflow.field.retryInitialDelay": "首次等待（秒）",
    "settings.workflow.retry.hintFailures":
      "只有确认本轮尚未发送指令时，才会自动重试启动失败。",
    "settings.workflow.retry.hintFeedback":
      "会话绑定后，即使超时、断连或回复格式错误，也不会自动重新运行节点。",
    "settings.workflow.retry.hintBackoff":
      "首次等待之后，每次等待时间翻倍，最长 {{max}} 秒；重试前不会回滚文件改动。",
    "settings.workflow.retry.hintInteractive": "交互模式的节点不会自动重试。",
    "settings.workflow.retry.issue.malformed":
      "已保存的重试设置格式无效，重新设置开关或数值即可修复。",
    "settings.workflow.retry.issue.missing": "请填写{{field}}。",
    "settings.workflow.retry.issue.notInteger": "{{field}}必须是整数。",
    "settings.workflow.retry.issue.outOfRange":
      "{{field}}必须在 {{min}} 到 {{max}} 之间。",
    "settings.workflow.structuredOutput.schemaTitle": "结构化输出 Schema",
    "settings.workflow.structuredOutput.editorMode": "Schema 编辑方式",
    "settings.workflow.structuredOutput.configure": "配置",
    "settings.workflow.structuredOutput.unconfigured": "结构化输出尚未配置",
    "settings.workflow.structuredOutput.clear": "清空配置",
    "settings.workflow.structuredOutput.addField": "添加字段",
    "settings.workflow.structuredOutput.fieldName": "字段名",
    "settings.workflow.structuredOutput.fieldType": "字段类型",
    "settings.workflow.structuredOutput.fieldDescription": "字段描述",
    "settings.workflow.structuredOutput.descriptionPlaceholder": "添加字段描述",
    "settings.workflow.structuredOutput.required": "必填",
    "settings.workflow.structuredOutput.addChildField":
      "为 {{name}} 添加子字段",
    "settings.workflow.structuredOutput.editField": "编辑字段 {{name}}",
    "settings.workflow.structuredOutput.deleteField": "删除字段 {{name}}",
    "settings.workflow.structuredOutput.invalidSchema":
      "请输入以 object 为根类型的有效 JSON Schema。",
    "settings.workflow.globalVariables": "全局变量",
    "settings.workflow.globalVariablesDescription":
      "全局变量可被所有节点使用。sys.workflow_id 和 sys.timestamp 由运行时提供。",
    "settings.workflow.systemVariables": "系统变量",
    "settings.workflow.systemVariablesDescription":
      "系统变量是全局变量，在类型匹配时无需连线即可被任意节点引用。",
    "settings.workflow.workflowIdDescription": "当前工作流 ID",
    "settings.workflow.timestampDescription": "应用开始运行时的时间戳",
    "settings.workflow.customVariables": "自定义变量",
    "settings.workflow.customVariablesDescription":
      "在这里添加可供整个工作流使用的变量。",
    "settings.workflow.globalVariableName": "全局变量 {{index}} 名称",
    "settings.workflow.globalVariableType": "全局变量 {{index}} 类型",
    "settings.workflow.globalVariableValue": "全局变量 {{index}} 值",
    "settings.workflow.runtimeProvided": "运行时提供",
    "settings.workflow.optionalValue": "可选初始值",
    "settings.workflow.requiredInitialValue": "必填初始值",
    "settings.workflow.valueExample": "例如：{{example}}",
    "settings.workflow.variableValueInvalid": "值与 {{type}} 类型不匹配。",
    "settings.workflow.addGlobalVariable": "添加全局变量",
    "settings.workflow.removeGlobalVariable": "移除全局变量 {{index}}",
    "settings.workflow.field.outputContractSchema": "JSON Schema",
    "settings.workflow.field.outputContractSchemaPlaceholder":
      '如 {"type":"object","properties":{...}}',
    "settings.workflow.field.outputBindings": "输出结果",
    "settings.workflow.field.failureRoute": "执行失败时走失败分支",
    "settings.workflow.failurePort": "失败分支",
    "settings.workflow.field.outputBindingName": "结果名 {{index}}",
    "settings.workflow.field.outputBindingNamePlaceholder": "结果名",
    "settings.workflow.field.outputBindingSelector": "结果变量 {{index}}",
    "settings.workflow.field.outputBindingRemove": "移除结果 {{index}}",
    "settings.workflow.field.outputBindingAdd": "添加结果",
    "settings.workflow.deleteNode": "删除节点",
  },
  "en-US": {
    "settings.workflow.stageClean":
      "Removed dangling assignments during stage editing",
    "settings.workflow.stage": "Stage",
    "settings.workflow.stageNew": "New stage",
    "settings.workflow.stageNone": "Ungrouped",
    "settings.workflow.stageMixed": "Mixed stages",
    "settings.workflow.stageManage": "Manage stages",
    "settings.workflow.stageReuse": "Color already used",
    "settings.workflow.stageName": "Stage name",
    "settings.workflow.stageDelete": "Delete stage",
    "settings.workflow.stageUp": "Move up",
    "settings.workflow.stageDown": "Move down",
    "settings.workflow.stageEdit": "Edit stages",
    "settings.workflow.stageAll": "Show all",
    "settings.workflow.foldAll": "Collapse all",
    "settings.workflow.unfoldAll": "Expand all",
    "settings.workflow.foldDetails": "Stage details",
    "settings.workflow.foldCount": "{{count}} nodes",
    "settings.workflow.foldUnused": "{{count}} unused",
    "settings.workflow.foldHint":
      "Expand all before changing layout, ports or connections.",
    "settings.workflow.stageNav": "Stage navigation",
    "settings.workflow.stageInvalid": "Invalid stage data retained",
    "settings.workflow.stageClear": "Remove invalid layout",
    "settings.workflow.stageWarning": "Stage data warning",
    "settings.workflow.stageConflict":
      "Restore the failure route to avoid losing fields",
    "settings.workflow.stageCount": "{{count}} nodes selected",
    "settings.workflow.debug.feedback": "Feedback for {{name}}",
    "settings.workflow.debug.review": "Preview changes",
    "settings.workflow.debug.invalid":
      "Check the value and variable scope for {{field}}.",
    "errors.workflow_name_conflict":
      "A workflow with this name already exists.",
    "errors.workflow_name_blank": "Workflow name cannot be blank.",
    "errors.workflow_not_found": "Workflow not found.",
    "errors.workflow_snapshot_not_found": "Workflow snapshot not found.",
    "errors.workflow_version_already_exists":
      "That workflow version already exists.",
    "errors.workflow_version_invalid": "Workflow version is invalid.",
    "errors.workflow_version_reserved": "That workflow version is reserved.",
    "errors.workflow_cannot_delete_draft": "Cannot delete the workflow draft.",
    "errors.workflow_cannot_delete_active_version":
      "Cannot delete the active workflow version.",
    "errors.workflow_active_runs":
      "This workflow has runs waiting to start, still running, or still stopping. Try again once they have stopped or you have removed the runs waiting to start.",
    "errors.workflow_cannot_rollback_to_draft":
      "Cannot roll back to the workflow draft.",
    "errors.workflow_cannot_activate_draft":
      "Cannot activate the workflow draft.",
    "errors.workflow_snapshot_in_use": "The workflow snapshot is in use.",
    "settings.workflow.nodes": "Nodes",
    "settings.workflow.nodesHint":
      "Click to add a node, then connect the execution order.",
    "settings.workflow.unsupportedNodesSkipped":
      "Skipped {{count}} nodes this version cannot render ({{kinds}})",
    "settings.workflow.unsupportedNodesUnknownKind": "unknown kind",
    "settings.workflow.add": "Add",
    "settings.workflow.addNode": "Add workflow node",
    "settings.workflow.startAlreadyPresent":
      "The workflow already has a start node",
    "settings.workflow.dragNodeHint":
      "Drag onto the canvas or click to add at the center",
    "settings.workflow.searchWorkflows": "Search workflows",
    "settings.workflow.newWorkflow": "New workflow",
    "settings.workflow.createWorkflowTitle": "Create workflow",
    "settings.workflow.untitledWorkflow": "Untitled workflow {{count}}",
    "settings.workflow.workflowName": "Workflow name",
    "settings.workflow.workflowNamePlaceholder": "Enter workflow name",
    "settings.workflow.headerDescription": "Workflow description",
    "settings.workflow.renameWorkflow": "Rename",
    "settings.workflow.renameNamed": "Rename {{name}}",
    "settings.workflow.renameWorkflowTitle": "Rename “{{name}}”",
    "settings.workflow.openActions": "Open actions for {{name}}",
    "settings.workflow.copyWorkflow": "Copy",
    "settings.workflow.copyName": "{{name}} - copy",
    "settings.workflow.copySuccess": "Created copy “{{name}}”",
    "settings.workflow.importWorkflow": "Import workflow",
    "settings.workflow.exportWorkflow": "Export",
    "settings.workflow.importPublishSuccess":
      "Imported “{{name}}” and published version {{version}}",
    "settings.workflow.exportError": "The workflow file could not be exported.",
    "settings.workflow.transfer.importTitle": "Review import",
    "settings.workflow.transfer.importFailedTitle": "Can’t import",
    "settings.workflow.transfer.definitionInvalid":
      "Invalid workflow definition: {{details}}",
    "settings.workflow.transfer.pickDescription":
      "Choose a .reactflow.json file exported from Ora, then review it before anything is created.",
    "settings.workflow.transfer.dropZoneTitle":
      "Drop a file here, or click to choose",
    "settings.workflow.transfer.dropZoneHint":
      "Supports .json / .reactflow.json",
    "settings.workflow.transfer.failure.invalidJson":
      "This file isn’t valid JSON. ",
    "settings.workflow.transfer.failure.invalidJsonAt":
      "There’s a syntax error near line {{line}}, column {{column}}. Export it again from Ora, or fix the file and retry.",
    "settings.workflow.transfer.failure.invalidJsonDetail":
      "Export it again from Ora, or fix the file and retry.",
    "settings.workflow.transfer.failure.missingName":
      "This file has no workflow name. ",
    "settings.workflow.transfer.failure.missingNameDetail":
      "Export it again from Ora, or check the name field in the file.",
    "settings.workflow.transfer.failure.missingGraph":
      "This file has no nodes or edges. ",
    "settings.workflow.transfer.failure.missingGraphDetail":
      "Export it again from Ora, or check the nodes and edges fields in the file.",
    "settings.workflow.transfer.failure.unknownNodeKind":
      "This file contains an unrecognized node type “{{kind}}”. ",
    "settings.workflow.transfer.failure.unknownNodeKindDetail":
      "It may come from a newer version of Ora. Update Ora, then import it again.",
    "settings.workflow.transfer.failure.invalidAgentConfig":
      'The Agent node "{{node}}" has an invalid configuration.',
    "settings.workflow.transfer.failure.invalidAgentConfigDetail":
      "{{detail}}. Fix the agentConfig in the file and import it again.",
    "settings.workflow.transfer.failure.fileTooLarge":
      "This file is larger than 5 MB. ",
    "settings.workflow.transfer.failure.fileTooLargeDetail":
      "Make sure you chose a workflow file exported from Ora.",
    "settings.workflow.transfer.failureNote":
      "Files are also rejected when name or nodes are missing, a node type isn’t recognized, or the file is larger than 5 MB. No workflow was created.",
    "settings.workflow.transfer.close": "Close",
    "settings.workflow.transfer.chooseOtherFile": "Choose another file",
    "settings.workflow.transfer.chooseAgain": "Choose again",
    "settings.workflow.transfer.publishVersion": "Publish version",
    "settings.workflow.transfer.publishVersionPlaceholder":
      "Leave blank to generate one",
    "settings.workflow.transfer.versionInvalid":
      "A version can’t be draft, . or .., can’t contain slashes, and must be at most 128 characters.",
    "settings.workflow.transfer.summaryNodes": "Nodes",
    "settings.workflow.transfer.summaryAgents": "Agent nodes",
    "settings.workflow.transfer.summaryGlobals": "Global variables",
    "settings.workflow.transfer.summaryDependencies": "Plugin dependencies",
    "settings.workflow.transfer.missingWarningTitle":
      "{{total}} enabled dependencies are not ready. ",
    "settings.workflow.transfer.missingWarning":
      "You can still import and edit. Before starting, install missing dependencies, fix unavailable Skills, select a source for ambiguous Skills, or check disk access and retry read-failed Skills.",
    "settings.workflow.transfer.unavailableWarning":
      "{{total}} MCP plugins are installed but unavailable. Launch is unaffected, but nodes using them will fail when reached. Check their status or configuration.",
    "settings.workflow.transfer.allInstalled":
      "Every referenced plugin is installed, so the workflow can run right after import.",
    "settings.workflow.transfer.dependencies": "Plugin dependencies",
    "settings.workflow.transfer.recordedDependencies":
      "Plugin references recorded in the file",
    "settings.workflow.transfer.dependencyCount":
      "{{usable}} / {{total}} usable",
    "settings.workflow.transfer.referenceCount": "{{total}} items",
    "settings.workflow.transfer.noDependencies":
      "No MCP or Skill plugins are referenced.",
    "settings.workflow.transfer.usedBy": "Used by: {{nodes}}",
    "settings.workflow.transfer.listSeparator": ", ",
    "settings.workflow.transfer.status.installed": "Installed",
    "settings.workflow.transfer.status.unavailable": "Unavailable",
    "settings.workflow.transfer.status.unknown": "Read failed",
    "settings.workflow.transfer.status.missing": "Not installed",
    "settings.workflow.transfer.status.needsUpdate": "Needs update",
    "settings.workflow.transfer.status.ambiguous": "Ambiguous source",
    "settings.workflow.transfer.chooseSkillSource":
      "After importing, remove this binding in the workflow editor and select a specific Skill source.",
    "settings.workflow.transfer.globalSkillScope":
      "Only the Ora global Skill library is checked. Import project Skills on the Skills page, or install a plugin that provides them.",
    "settings.workflow.skillLocal": "Local",
    "settings.workflow.transfer.chooseSkillSourceAction":
      "Choose source in editor",
    "settings.workflow.skillInvocationConflict":
      "Different Skills use the same invocation /{{names}}. Choose one source before starting.",
    "settings.workflow.transfer.goInstall": "Install",
    "settings.workflow.transfer.goImportSkill": "Import Skill",
    "settings.workflow.replacement.choose":
      "Local Skill “{{name}}” is missing; choose a replacement",
    "settings.workflow.replacement.keep": "Don’t replace",
    "settings.workflow.replacement.keepHint":
      "The author used a local Skill that your library doesn’t have. You can use the plugin version with the same name; its content may differ.",
    "settings.workflow.replacement.useHint":
      "The plugin version will be used; its content may differ from the author’s. Every node that uses this Skill changes together.",
    "settings.workflow.replacement.stale":
      "The available Skills changed, so nothing was replaced. Choose again.",
    "settings.workflow.replacement.importReady":
      "After import, {{total}} local Skills will use the plugin version. Every other dependency is ready.",
    "settings.workflow.replacement.applyNodes": "Replace in {{total}} nodes",
    "settings.workflow.replacement.updateLocal":
      "Update to current local Skill",
    "settings.workflow.replacement.updateLocalNodes":
      "Update to current local Skill ({{total}} nodes)",
    "settings.workflow.replacement.updatedLocal":
      "Updated the local Skill in {{total}} nodes: “{{name}}”",
    "settings.workflow.replacement.localUnavailable":
      "The same-named local Skill is unavailable. Repair or re-import it on the Skills page, or replace it with a same-named plugin Skill.",
    "settings.workflow.replacement.applied":
      "Replaced “{{name}}” in {{total}} nodes",
    "settings.workflow.replacement.publish": "Replace and publish new version",
    "settings.workflow.replacement.published":
      "Replaced and published as version {{version}}.",
    "settings.workflow.replacement.diverged":
      "This workflow has unpublished changes, so nothing was replaced. Replace the Skill in the editor, then publish.",
    "settings.workflow.replacement.failed": "Replacement failed: {{reason}}",
    "settings.workflow.replacement.openEditor": "Open in editor",
    "settings.workflow.transfer.goConfigure": "Configure",
    "settings.workflow.transfer.goReview": "Review",
    "settings.workflow.transfer.bindingEnabled": "Enabled",
    "settings.workflow.transfer.localSkillDiffers":
      "Your local copy differs from the author's, so runs may turn out differently",
    "settings.workflow.transfer.bindingDisabled": "Disabled",
    "settings.workflow.transfer.publishAfterImport":
      "Publish as the active version after import",
    "settings.workflow.transfer.publishAfterImportHint":
      "Clear this to create only a draft; you’ll need to publish before running.",
    "settings.workflow.transfer.confirmImport": "Import",
    "settings.workflow.transfer.importAnyway": "Import anyway",
    "settings.workflow.transfer.importDraftSuccess":
      "Imported “{{name}}” as a draft",
    "settings.workflow.transfer.importedBadge": "Imported",
    "settings.workflow.sourcePlugin": "From plugin “{{name}}”",
    "settings.workflow.sourcePluginUninstalledBadge":
      "Source plugin uninstalled",
    "settings.workflow.transfer.exportMenuItem": "Export…",
    "settings.workflow.transfer.addMenu": "Create or import workflow",
    "settings.workflow.transfer.newWorkflowShortcut": "Ctrl+N",
    "settings.workflow.transfer.importMenuItem": "Import workflow…",
    "settings.workflow.transfer.emptyCreate": "New",
    "settings.workflow.transfer.emptyImport": "Import",
    "settings.workflow.transfer.exportTitle": "Export “{{name}}”",
    "settings.workflow.transfer.exportDescription":
      "Create a .reactflow.json file you can import on another device.",
    "settings.workflow.transfer.exportSource": "Export source",
    "settings.workflow.transfer.currentDraft": "Current draft",
    "settings.workflow.transfer.currentDraftHint":
      "Includes unpublished changes",
    "settings.workflow.transfer.currentDraftSavedHint":
      "Includes unpublished changes · saved {{time}}",
    "settings.workflow.transfer.activeVersion": "Active",
    "settings.workflow.transfer.activeVersionDetail": "{{time}} · active",
    "settings.workflow.transfer.fileName": "File name",
    "settings.workflow.transfer.loadingVersion": "Loading version…",
    "settings.workflow.transfer.referenceOnlyNotice":
      "Only plugin IDs and enabled state are recorded. Plugins, secrets, and plugin configuration aren’t included; whoever imports the file will see which plugins are missing.",
    "settings.workflow.transfer.previewStructure": "Preview file structure",
    "settings.workflow.transfer.confirmExport": "Export…",
    "settings.workflow.transfer.exportSuccess": "Exported {{name}}",
    "settings.workflow.noWorkflows": "No matching workflows",
    "settings.workflow.deleteWorkflowTitle": "Delete “{{name}}”?",
    "settings.workflow.deleteWorkflowDescription":
      "Stopped historical runs remain available to view or delete. Runs that are waiting to start, running, or still stopping block workflow deletion. This action cannot be undone.",
    "settings.workflow.emptyTitle": "No workflows yet",
    "settings.workflow.emptyDescription":
      "Create or import a workflow to start arranging nodes on the canvas.",
    "settings.workflow.loading": "Loading workflow…",
    "settings.workflow.creationWorkspace":
      "Create or select a workspace before adding an Agent node.",
    "settings.workflow.chooseCreationModel": "Choose a model for this node.",
    "settings.workflow.loadError": "Unable to load the workflow.",
    "settings.workflow.canvas": "Workflow canvas",
    "settings.workflow.duplicateNodes": "Duplicate",
    "settings.workflow.alignLeft": "Align left",
    "settings.workflow.alignTop": "Align top",
    "settings.workflow.distributeHorizontal": "Distribute horizontally",
    "settings.workflow.deleteNodes": "Delete",
    "settings.workflow.deleteNodesCount": "Delete {{count}} nodes",
    "settings.workflow.connections": "Workflow connections",
    "settings.workflow.canvasControls": "Canvas view controls",
    "settings.workflow.canvasTools": "Canvas tools",
    "settings.workflow.addAnnotation": "Add annotation",
    "settings.workflow.pointerMode": "Pointer mode",
    "settings.workflow.handMode": "Hand mode",
    "settings.workflow.organizeNodes": "Organize nodes",
    "settings.workflow.organizeComplete": "Workflow nodes organized",
    "settings.workflow.undoOrganize": "Undo",
    "settings.workflow.undo": "Undo",
    "settings.workflow.redo": "Redo",
    "settings.workflow.changeHistory": "Change history",
    "settings.workflow.historyCurrent": "Current state",
    "settings.workflow.historyStepsBack": "{{count}} steps back",
    "settings.workflow.historyStepsForward": "{{count}} steps forward",
    "settings.workflow.historySessionStart": "Session start",
    "settings.workflow.historyAnnotation": "Annotation",
    "settings.workflow.historyUnknownNode": "Unknown node",
    "settings.workflow.historyClear": "Clear history",
    "settings.workflow.historyHint":
      "Editing history is kept for this session only and is cleared when you leave the editor. Autosave and version history are unaffected.",
    "settings.workflow.historyEventNodeAdd": "Add node",
    "settings.workflow.historyEventAnnotationAdd": "Add annotation",
    "settings.workflow.historyEventNodeDelete": "Delete node",
    "settings.workflow.historyEventEdgeDelete": "Delete connection",
    "settings.workflow.historyEventEdgeConnect": "Connect nodes",
    "settings.workflow.historyEventEdgeReconnect": "Reconnect nodes",
    "settings.workflow.historyEventNodeMove": "Move node",
    "settings.workflow.historyEventIterationResize": "Resize iteration region",
    "settings.workflow.historyEventOrganize": "Organize nodes",
    "settings.workflow.historyEventNodeEdit": "Edit node",
    "settings.workflow.historyEventAnnotationEdit": "Edit annotation",
    "settings.workflow.historyEventRename": "Rename workflow",
    "settings.workflow.historyEventVariables": "Edit global variables",
    "settings.workflow.annotationText": "Annotation text",
    "settings.workflow.annotationPlaceholder": "Write a note…",
    "settings.workflow.annotationEditHint": "Click to edit annotation",
    "settings.workflow.annotationTheme": "Use {{theme}} annotation color",
    "settings.workflow.deleteAnnotation": "Delete annotation",
    "settings.workflow.collapseLibrary": "Collapse workflow library",
    "settings.workflow.expandLibrary": "Expand workflow library",
    "settings.workflow.resizeLibrary":
      "Resize workflow library; double-click to reset its width",
    "settings.workflow.closeConfiguration": "Collapse node configuration",
    "settings.workflow.expandConfiguration": "Expand node configuration",
    "settings.workflow.resizeConfiguration":
      "Resize node configuration; double-click to reset its width",
    "settings.workflow.zoomOut": "Zoom out",
    "settings.workflow.zoomIn": "Zoom in",
    "settings.workflow.fitView": "Fit workflow to view",
    "settings.workflow.scrollToSelectedNode": "Scroll to selected node",
    "settings.workflow.resetView": "Reset canvas view",
    "settings.workflow.minimap": "Workflow minimap",
    "settings.workflow.canvasHint":
      "Pointer mode: left-drag to box-select · Hand mode: left-drag to pan · Middle-drag to pan · Scroll to zoom · Nodes snap to the grid and to nearby nodes",
    "settings.workflow.connectTo": "Connect to {{name}}",
    "settings.workflow.connectFrom": "Connect from {{name}}",
    "settings.workflow.selectConnection":
      "Select connection from {{source}} to {{target}}",
    "settings.workflow.moveConnectionSource":
      "Move connection source: {{name}}",
    "settings.workflow.moveConnectionTarget":
      "Move connection target: {{name}}",
    "settings.workflow.deleteNamed": "Delete {{name}}",
    "settings.workflow.immediate": "Run immediately",
    "settings.workflow.configuration": "Configuration",
    "settings.workflow.selectNodeHint":
      "Select a node to edit its configuration",
    "settings.workflow.noSelection": "No node selected",
    "settings.workflow.noSelectionHint":
      "Select a card on the canvas to configure the node.",
    "settings.workflow.nodeSuffix": "{{type}} node",
    "settings.workflow.section.inputVariables": "Input variables",
    "settings.workflow.section.parameters": "Parameters",
    "settings.workflow.section.core": "Core",
    "settings.workflow.section.capabilities": "Capabilities",
    "settings.workflow.section.interactionAndOutput": "Interaction & output",
    "settings.workflow.section.faultTolerance": "Reliability & retry",
    "settings.workflow.section.scriptSource": "Runtime & source",
    "settings.workflow.section.scriptIo": "Inputs & outputs",
    "settings.workflow.section.scriptRuntime": "Execution settings",
    "settings.workflow.field.initialPrompt": "Initial prompt",
    "settings.workflow.field.inputVariableName": "Variable name {{index}}",
    "settings.workflow.field.inputVariableNamePlaceholder": "Variable name",
    "settings.workflow.field.inputVariableDefault": "Default value {{index}}",
    "settings.workflow.field.inputVariableType": "Variable type {{index}}",
    "settings.workflow.field.defaultPlaceholder": "e.g. repository",
    "settings.workflow.start.addVariable": "Add variable",
    "settings.workflow.start.valueOptional":
      "Optional initial value; may be set after deployment",
    "settings.workflow.start.removeVariable": "Remove variable",
    "settings.workflow.start.emptyVariables": "No input fields yet",
    "settings.workflow.start.configureAfterDeploy": "Set after deployment",
    "settings.workflow.start.editVariable": "Edit variable {{name}}",
    "settings.workflow.start.deleteVariable": "Delete variable {{name}}",
    "settings.workflow.start.createVariableTitle": "Add variable",
    "settings.workflow.start.editVariableTitle": "Edit variable",
    "settings.workflow.start.fieldType": "Field type",
    "settings.workflow.start.valueType": "Value type",
    "settings.workflow.start.valueTypeHint":
      "JSON fields can declare any structured type; the initial value and run inputs must match it.",
    "settings.workflow.start.fieldTypes.text-input": "Text",
    "settings.workflow.start.fieldTypes.paragraph": "Paragraph",
    "settings.workflow.start.fieldTypes.select": "Select",
    "settings.workflow.start.fieldTypes.number": "Number",
    "settings.workflow.start.fieldTypes.checkbox": "Checkbox",
    "settings.workflow.start.fieldTypes.file": "Single file",
    "settings.workflow.start.fieldTypes.file-list": "File list",
    "settings.workflow.start.fieldTypes.json": "JSON",
    "settings.workflow.start.variableName": "Variable name",
    "settings.workflow.start.displayName": "Display name",
    "settings.workflow.start.displayNamePlaceholder":
      "Field label shown when starting a run",
    "settings.workflow.start.maxLength": "Maximum length",
    "settings.workflow.start.maxLengthPlaceholder": "For example, 200",
    "settings.workflow.start.maxLengthInvalid":
      "Maximum length must be a positive integer.",
    "settings.workflow.start.maxLengthSummary": "Up to {{count}} characters",
    "settings.workflow.start.valueTooLong":
      "The value cannot exceed {{count}} characters.",
    "settings.workflow.start.initialValue": "Initial value",
    "settings.workflow.start.noInitialValue": "No initial value",
    "settings.workflow.start.required": "Required",
    "settings.workflow.start.checked": "Checked",
    "settings.workflow.start.unchecked": "Unchecked",
    "settings.workflow.start.options": "Options",
    "settings.workflow.start.option": "Option {{index}}",
    "settings.workflow.start.addOption": "Add option",
    "settings.workflow.start.deleteOption": "Delete option {{index}}",
    "settings.workflow.start.optionsInvalid":
      "Add at least one non-empty, unique option.",
    "settings.workflow.start.initialOptionInvalid":
      "The initial value must be one of the configured options.",
    "settings.workflow.start.optional": "(optional)",
    "settings.workflow.start.initialValueHint":
      "Leave this empty to fill it in from the deployed run's start screen.",
    "settings.workflow.start.variableNameInvalid":
      "Enter a unique variable name without periods.",
    "settings.workflow.field.operation": "Operation",
    "settings.workflow.field.variable": "Variable {{index}}",
    "settings.workflow.field.operator": "Condition {{index}}",
    "settings.workflow.field.value": "Value {{index}}",
    "settings.workflow.field.parameterName": "Parameter name {{index}}",
    "settings.workflow.field.parameterValue": "Parameter value {{index}}",
    "settings.workflow.condition.branchTitle": "Branch {{index}}",
    "settings.workflow.condition.branchLogic": "Branch {{index}} logic",
    "settings.workflow.condition.logicAnd": "Match all conditions",
    "settings.workflow.condition.logicOr": "Match any condition",
    "settings.workflow.condition.not": "NOT",
    "settings.workflow.condition.toggleNot":
      "Toggle NOT on condition {{index}}",
    "settings.workflow.condition.addRule": "Add condition",
    "settings.workflow.condition.removeRule": "Remove condition",
    "settings.workflow.condition.addBranch": "Add branch",
    "settings.workflow.condition.addElif": "ELIF",
    "settings.workflow.condition.removeBranch": "Remove branch",
    "settings.workflow.condition.otherCases": "Other cases",
    "settings.workflow.condition.defaultBranch": "Default branch",
    "settings.workflow.condition.elseDescription":
      "Defines the logic to run when no IF or ELIF condition matches.",
    "settings.workflow.condition.unset": "Condition not set",
    "settings.workflow.condition.variablePlaceholder": "e.g. tool1.exit_code",
    "settings.workflow.condition.operatorPlaceholder": "Select condition",
    "settings.workflow.condition.valuePlaceholder": "Enter value",
    "settings.workflow.aggregation.description":
      "Passes the first produced candidate variable through in declaration order. Declaration order is the priority.",
    "settings.workflow.aggregation.selectorLabel":
      "Candidate variable {{index}}",
    "settings.workflow.aggregation.variablePlaceholder":
      "Select a candidate variable",
    "settings.workflow.aggregation.moveUp": "Move candidate up",
    "settings.workflow.aggregation.moveDown": "Move candidate down",
    "settings.workflow.aggregation.removeSelector": "Remove candidate variable",
    "settings.workflow.aggregation.addSelector": "Add candidate variable",
    "settings.workflow.aggregation.emptyHint":
      "No candidates yet. Connect the branches into this node first, then add the variables they produce.",
    "settings.workflow.aggregation.typeMismatch":
      "Candidate types are inconsistent; unify them to one type before running.",
    "settings.workflow.aggregation.outputHint":
      "Downstream nodes reference the aggregated value through “output”; the node fails when no candidate was produced.",
    "settings.workflow.tool.addParameter": "Add parameter",
    "settings.workflow.tool.removeParameter": "Remove parameter",
    "settings.workflow.tool.noOperations":
      "No operations available for this tool",
    "settings.workflow.field.waitStrategy": "Wait strategy",
    "settings.workflow.field.failureStrategy": "Failure strategy",
    "settings.workflow.field.waitCount": "Completion count",
    "settings.workflow.field.maxAttempts": "Max attempts",
    "settings.workflow.field.exitCondition": "Exit condition",
    "settings.workflow.field.maxIterations": "Maximum rounds",
    "settings.workflow.field.loopInitialValue": "Initial value",
    "settings.workflow.field.approvalPrompt": "Approval prompt",
    "settings.workflow.field.iterationIterator": "Iterator source",
    "settings.workflow.field.iterationCollect": "Collect target",
    "settings.workflow.field.iterationErrorStrategy": "Error strategy",
    "settings.workflow.iteration.failStrategy":
      "Fail on the first failed round",
    "settings.workflow.iteration.continueStrategy":
      "Record failed rounds and continue",
    "settings.workflow.variableSelect.empty": "No variables available",
    "settings.workflow.iteration.iteratorPlaceholder": "Pick an array variable",
    "settings.workflow.iteration.collectPlaceholder":
      "Pick a region node variable",
    "settings.workflow.iteration.iteratorEmpty": "Iterator source is not set",
    "settings.workflow.iteration.collectEmpty": "Collect target is not set",
    "settings.workflow.iteration.iteratorNotArray":
      "Iterator source must be an array variable",
    "settings.workflow.iteration.hint":
      "Runs the region once per element of the iterator array; each round binds {iter}.item and {iter}.index, and completion exposes output / entries / failed_count.",
    "settings.workflow.iteration.collapse": "Collapse the iteration region",
    "settings.workflow.iteration.expand": "Expand the iteration region",
    "settings.workflow.iteration.dropHint":
      "Use the add-node entry inside this region",
    "settings.workflow.iteration.emptyHint":
      "This region is empty. Add a node from the internal start.",
    "settings.workflow.iteration.regionSummary": "Region nodes: {{total}}",
    "settings.workflow.iteration.entryHandle":
      "Connect to the first region node",
    "settings.workflow.iteration.internalStart": "Internal start",
    "settings.workflow.iteration.addNode": "Add a node to the iteration region",
    "settings.workflow.iteration.useInternalAdd":
      "Nodes cannot move across region boundaries. Use the add-node entry inside the iteration region.",
    "settings.workflow.cutSkippedStart":
      "Start node cannot be cut and was kept",
    "settings.workflow.iteration.noSupportedNodes":
      "No node types are available in iteration regions",
    "settings.workflow.insertOnEdge": "Insert a node on this edge",
    "settings.workflow.iteration.insertOnEdge":
      "Insert a node on the internal edge",
    "settings.workflow.iteration.appendBranch":
      "Add a node after the {{branch}} branch",
    "settings.workflow.iteration.appendOutput": "Add a node after {{name}}",
    "settings.workflow.iteration.deleteTitle":
      "Delete this non-empty iteration region?",
    "settings.workflow.iteration.deleteDescription":
      "This region contains {{count}} nodes. Continuing deletes the region, its members, and connected edges; Undo restores the complete graph.",
    "settings.workflow.iteration.collectTargetDeleted":
      "Cleared the collect target for {{count}} iteration regions. Configure a new target before publishing.",
    "settings.workflow.iteration.interactiveUnavailable":
      "Agents inside an iteration region cannot use interactive mode.",
    "settings.workflow.iteration.interactiveRepairHint":
      "This legacy node still has interactive mode enabled, so publishing will fail. Disable it before publishing.",
    "settings.workflow.iteration.disableInteractive":
      "Disable interactive mode",
    "settings.workflow.field.scopedInteractiveNotice":
      "Interactive Agents inside containers pause serially per item or round for human input; completion signals and task verdicts require host HTTP MCP support.",
    "settings.workflow.junction.waitAll": "All branches complete",
    "settings.workflow.junction.waitAny": "Any branch completes",
    "settings.workflow.junction.waitCount": "At least N complete",
    "settings.workflow.junction.failFast": "Fail if any fails",
    "settings.workflow.junction.collectResults": "Collect results and continue",
    "settings.workflow.loop.exitConditionPlaceholder":
      "e.g. verification.status == passed",
    "settings.workflow.loop.interruptAtLimit":
      "Stop workflow at maximum rounds",
    "settings.workflow.loop.limitHint":
      "If the end condition is still unmet, enable to fail and stop the workflow; disable to finish the loop, publish the last round's outputs, and continue. Execution and validation errors still fail.",
    "settings.workflow.loop.until": "End conditions",
    "settings.workflow.loop.untilLogic": "End condition logic",
    "settings.workflow.loop.defaultBehavior":
      "Exit loop nodes stop the loop early; otherwise conditions are checked after each round. Remove all conditions to finish through exit nodes or the round limit. The round limit behavior is configurable. Output bindings must already have values.",
    "settings.workflow.loop.legacyUnsupported":
      "This legacy Loop lacks executable configuration. Delete it and add a new Loop.",
    "settings.workflow.subflow.hint":
      "Subflows encapsulate reusable complex business steps. Effective once the execution engine lands.",
    "settings.workflow.field.name": "Name",
    "settings.workflow.field.description": "Description",
    "settings.workflow.editNodeTitle": "Double-click to edit node name",
    "settings.workflow.addDescription": "Add description…",
    "settings.workflow.characterCount": "{{count}}/{{max}}",
    "settings.workflow.versionHistory": "Version history",
    "settings.workflow.searchVersions": "Search versions",
    "settings.workflow.noMatchingVersions": "No matching versions",
    "settings.workflow.currentDraft": "Current draft",
    "settings.workflow.editableDraft": "Editable",
    "settings.workflow.publishedVersion": "Published version",
    "settings.workflow.activeVersion": "Active",
    "settings.workflow.activateVersion": "Make this version active",
    "settings.workflow.activateVersionSuccess":
      "Made {{version}} the active version",
    "settings.workflow.previewingActiveVersion":
      "This is the active version used when a workflow runs.",
    "settings.workflow.unpublished": "Not published",
    "settings.workflow.activeVersionChip": "Active · {{version}}",
    "settings.workflow.previewingVersionBanner":
      "Previewing {{version}} · read-only",
    "settings.workflow.returnToDraft": "Back to draft",
    "settings.workflow.restoreVersion": "Restore this version",
    "settings.workflow.save": "Save",
    "settings.workflow.saving": "Saving…",
    "settings.workflow.saved": "Saved",
    "settings.workflow.liveSaved": "Autosaved · Last modified: {{time}}",
    "settings.workflow.unsaved": "Unsaved",
    "settings.workflow.saveError": "Failed to save the workflow.",
    "settings.workflow.publish": "Publish",
    "settings.workflow.publishDraft": "Publish this draft",
    "settings.workflow.publishTitle": "Publish workflow",
    "settings.workflow.publishDescription":
      "Publishing freezes the current draft into a runnable workflow version.",
    "settings.workflow.publishVersionPlaceholder":
      "Version name (optional; auto-generated when empty)",
    "settings.workflow.publishError": "Failed to publish the workflow.",
    "settings.workflow.publishSuccess": "Published version {{version}}",
    "settings.workflow.deleteSuccess": "Deleted “{{name}}”",
    "settings.workflow.versionLoadError": "Failed to load that version.",
    "settings.workflow.restoreError": "Failed to restore the version.",
    "settings.workflow.deleteVersion": "Delete version {{version}}",
    "settings.workflow.deleteVersionConfirmTitle": "Delete this version?",
    "settings.workflow.deleteVersionConfirmDescription":
      "This will permanently delete the published version.",
    "settings.workflow.deleteVersionError": "Failed to delete the version.",
    "settings.workflow.deleteVersionSuccess": "Deleted version {{version}}",
    "settings.workflow.field.model": "Model",
    "settings.workflow.field.tool": "Tool",
    "settings.workflow.field.condition": "Branch condition",
    "settings.workflow.field.aggregation": "Aggregation candidates",
    "settings.workflow.field.instruction": "Instructions",
    "settings.workflow.onlyOriginalAgent":
      "Only use the original agent ({{agent}})",
    "settings.workflow.onlyAgent": "Only use this agent",
    "settings.workflow.localModelPreview":
      "Matched locally · Original {{original}}",
    "settings.workflow.chooseAgentModel": "Choose an Agent and model",
    "settings.workflow.field.agentModel": "Agent model",
    "settings.workflow.field.role": "Role",
    "settings.workflow.nodeParameters": "Configured parameters",
    "settings.workflow.script.runtime": "Runtime",
    "settings.workflow.script.bashHostHint":
      "On Windows, install Git for Windows or add a native Bash to PATH.",
    "settings.workflow.script.sourceKind": "Source",
    "settings.workflow.script.sourceInline": "Inline script",
    "settings.workflow.script.sourceWorkspaceFile": "Workspace file",
    "settings.workflow.script.code": "Script code",
    "settings.workflow.script.filePath": "Workspace-relative path",
    "settings.workflow.script.fileArgs": "Arguments (space-separated)",
    "settings.workflow.script.inputs": "Input variables",
    "settings.workflow.script.addInput": "Add input",
    "settings.workflow.script.selectVariable": "Select upstream variable",
    "settings.workflow.script.outputs": "Output variables (JSON)",
    "settings.workflow.script.addOutput": "Add output",
    "settings.workflow.script.removeItem": "Remove",
    "settings.workflow.script.timeoutMs": "Timeout (ms)",
    "settings.workflow.script.workingDir": "Working directory",
    "settings.workflow.script.env": "Environment variables",
    "settings.workflow.script.externalEnvNotice":
      "Remove custom environment variables before running a workflow with external or unknown origin. Pass business parameters through script inputs.",
    "settings.workflow.script.debugEnvHistoryNotice":
      "Local environment variable values are persisted in debug history with the patch; pass sensitive parameters through input bindings instead.",
    "settings.workflow.script.envName": "Environment variable name",
    "settings.workflow.script.envValue": "Value of {{key}}",
    "settings.workflow.script.removeEnv": "Remove {{key}}",
    "settings.workflow.script.addEnv": "Add environment variable",
    "settings.workflow.script.retryEnabled": "Enable automatic retry",
    "settings.workflow.script.retryMax": "Max retries",
    "settings.workflow.script.retryDelay": "Initial backoff (s)",
    "settings.workflow.script.dryRunTitle": "Single-node mock dry-run",
    "settings.workflow.script.dryRunWorkspace": "Dry-run workspace",
    "settings.workflow.script.dryRunTemporaryDirectory":
      "No workspace (temporary working directory)",
    "settings.workflow.script.dryRunStaleResult":
      "Settings changed. Run the node again to sync.",
    "settings.workflow.script.dryRunWorkspaceRequired":
      "Select a workspace to run a workspace file or custom working directory.",
    "settings.workflow.script.dryRunMockInputs": "Mock inputs (JSON)",
    "settings.workflow.script.dryRunResetInputs": "Reset template",
    "settings.workflow.script.dryRunRun": "Run node",
    "settings.workflow.script.dryRunStop": "Stop",
    "settings.workflow.script.dryRunRunning": "Running...",
    "settings.workflow.script.dryRunStatusSucceeded": "Succeeded",
    "settings.workflow.script.dryRunStatusSchemaMismatch": "Schema mismatch",
    "settings.workflow.script.dryRunStatusFailed": "Failed",
    "settings.workflow.script.dryRunStatusTimedOut": "Timed out",
    "settings.workflow.script.dryRunStatusCancelled": "Cancelled",
    "settings.workflow.script.dryRunExitCode": "Exit code",
    "settings.workflow.script.dryRunDuration": "Duration",
    "settings.workflow.script.dryRunStdout": "stdout",
    "settings.workflow.script.dryRunStderr": "stderr",
    "settings.workflow.script.dryRunTruncated": " (truncated)",
    "settings.workflow.script.dryRunRawOutput": "ORA_OUTPUT_FILE raw output",
    "settings.workflow.script.dryRunSchemaCheck": "Output schema check",
    "settings.workflow.script.dryRunSchemaValid": "Matches declared schema",
    "settings.workflow.script.dryRunSchemaInvalid":
      "Does not match declared schema",
    "settings.workflow.script.dryRunSchemaNotDeclared":
      "No declared business outputs",
    "settings.workflow.script.dryRunFieldMatched": "Matched",
    "settings.workflow.script.dryRunFieldMissing":
      "Missing from this run (kept, can be removed manually)",
    "settings.workflow.script.dryRunFieldTypeMismatch": "Type mismatch",
    "settings.workflow.script.dryRunFieldExtra": "Extra field",
    "settings.workflow.script.dryRunSyncOutputs":
      "Sync returned fields to output definitions",
    "settings.workflow.script.dryRunSyncedNotice":
      "Synced {{count}} output fields",
    "settings.workflow.script.dryRunSkippedNotice":
      "Skipped {{count}} non-syncable fields ({{names}})",
    "settings.workflow.script.dryRunInvalidInputsJson":
      "Mock inputs must be a valid JSON object",
    "settings.workflow.searchAvailableAgentModels":
      "Search available Agent models",
    "settings.workflow.noAvailableAgentModels": "No available Agent models",
    "settings.workflow.searchAvailableRoles": "Search available Roles",
    "settings.workflow.noAvailableRoles": "No available Roles",
    "settings.workflow.noRole": "No role",
    "settings.workflow.field.skills": "Required Skills",
    "settings.workflow.addSkill": "Add Skill",
    "settings.workflow.searchAvailableSkills": "Search available Skills",
    "settings.workflow.noAvailableSkills": "No available Skills",
    "settings.workflow.noConfiguredSkills":
      "This node has no mandatory Skill invocations",
    "settings.workflow.enabledSkillCount": "{{enabled}}/{{total}} required",
    "settings.workflow.toggleSkill": "Enable or disable {{name}}",
    "settings.workflow.removeSkill": "Remove {{name}}",
    "settings.workflow.skillRequirementHint":
      "Skills are installed in the workspace. Enabling one here requires this node to invoke it; it is not a security boundary.",
    "settings.workflow.field.mcps": "Allowed MCPs",
    "settings.workflow.addMcp": "Add MCP",
    "settings.workflow.mcp.loading": "Loading installed MCPs…",
    "settings.workflow.mcp.loadError":
      "Could not load installed MCPs. Existing bindings are preserved.",
    "settings.workflow.mcp.retry": "Reload MCPs",
    "settings.workflow.mcp.installHint":
      "Install an MCP plugin in plugin settings first.",
    "settings.workflow.mcp.missing": "Plugin is not installed or unavailable",
    "settings.workflow.mcp.configurationIncomplete":
      "Plugin configuration is incomplete",
    "settings.workflow.mcp.configurationUnavailable":
      "Plugin configuration could not be read",
    "settings.workflow.mcp.invalidDeclaration": "Plugin declaration is invalid",
    "settings.workflow.searchAvailableMcps": "Search available MCPs",
    "settings.workflow.noAvailableMcps": "No available MCPs",
    "settings.workflow.noConfiguredMcps":
      "This node is not authorized to use any MCP",
    "settings.workflow.enabledMcpCount": "{{enabled}}/{{total}} authorized",
    "settings.workflow.toggleMcp": "Enable or disable {{name}}",
    "settings.workflow.removeMcp": "Remove {{name}}",
    "settings.workflow.mcpAuthorizationHint":
      "Installation only adds an MCP to the global catalog. This node session is authorized to receive enabled MCPs only.",
    "settings.workflow.field.prompt": "Custom prompt",
    "settings.workflow.field.insertVariable": "Insert variable",
    "settings.workflow.field.promptCharacterCount": "{{count}} characters",
    "settings.workflow.field.copyPrompt": "Copy text",
    "settings.workflow.field.expandPrompt": "Expand editor",
    "settings.workflow.field.interactive": "Interactive mode",
    "settings.workflow.field.promptInactivity": "When no progress is reported",
    "settings.workflow.promptInactivity.timeout":
      "Use default timeout handling",
    "settings.workflow.promptInactivity.wait": "Keep waiting",
    "settings.workflow.promptInactivity.unbounded":
      "Wait indefinitely (stop manually)",
    "settings.workflow.promptInactivity.hint":
      "Progress renews the wait. The turn fails after {{minutes}} minutes without progress without automatically resending the prompt.",
    "settings.workflow.field.interactiveDescription":
      "When enabled the node pauses for human input after its first turn, so you can keep conversing inside the node.",
    "settings.workflow.field.completionSignal": "Completion rule",
    "settings.workflow.completionSignal.end_turn": "A normally ended turn",
    "settings.workflow.completionSignal.agent":
      "The agent reports completion explicitly",
    "settings.workflow.completionSignal.hint":
      "With explicit reporting, a normally ended turn still needs the agent's completion tool call or your confirmation before the workflow advances.",
    "settings.workflow.field.autoAcceptAgentCompletion":
      "Accept the agent's completion automatically",
    "settings.workflow.autoAcceptAgentCompletion.hint":
      "Advance without human confirmation once the turn settled normally and the agent reported completion. Abnormal parks and the first turn are never auto-accepted.",
    "settings.workflow.field.structuredOutput": "Structured output",
    "settings.workflow.failureBlock.toggle":
      "Block the workflow if the task fails its criteria",
    "settings.workflow.failureBlock.criteria": "Success criteria",
    "settings.workflow.failureBlock.example":
      "For example, all tests pass and the output lists the changed files",
    "settings.workflow.failureBlock.invalid": "Enter 1 to 4,000 characters.",
    "settings.workflow.failureBlock.strategyChanged":
      "Completion strategy changed to Agent completion signal.",
    "settings.workflow.failureBlock.unavailable":
      "Inside containers, only automatic Agent nodes support task blocking.",
    "settings.workflow.failureBlock.requiresMcp":
      "The Agent needs HTTP MCP support to report a verdict.",
    "settings.workflow.handoff.toggle": "Node handoff",
    "settings.workflow.handoff.hint":
      "When enabled, the Agent submits four handoff sections through a host tool (requires HTTP MCP tool support). Downstream references fail loudly when nothing was submitted instead of rendering an empty value.",
    "settings.workflow.field.completionFiles": "Files checked on completion",
    "settings.workflow.completion.hint":
      "Files are checked when you click complete: a missing file or an unchanged `mustChange` file blocks completion, and you can fix the workspace and retry. Paths are workspace-relative and may use *, **, and ?.",
    "settings.workflow.completion.empty":
      "No files declared; completion does no file check.",
    "settings.workflow.completion.path": "File {{index}} path",
    "settings.workflow.completion.pathPlaceholder": "e.g. reports/*.md",
    "settings.workflow.completion.mustChange": "File {{index}} must change",
    "settings.workflow.completion.mustChangeLabel": "Must change",
    "settings.workflow.completion.remove": "Remove file {{index}}",
    "settings.workflow.completion.add": "Add file",
    "settings.workflow.completion.count": "{{count}} / {{max}} files",
    "settings.workflow.completion.checklist.toggle":
      "Runtime deliverable checklist",
    "settings.workflow.completion.checklist.hint":
      "When enabled, the Agent declares a file deliverable checklist at runtime, you confirm it, and completion is checked against that revision. Enabling writes schemaVersion 10.",
    "settings.workflow.completion.checklist.unavailable.nonInteractive":
      "The deliverable checklist is only supported on interactive Agent nodes.",
    "settings.workflow.completion.checklist.unavailable.container":
      "The deliverable checklist is only supported on root-level Agent nodes; container members are not supported yet.",
    "settings.workflow.completion.checklist.unavailable.endTurn":
      'The deliverable checklist requires the completion rule "agent explicit signal".',
    "settings.workflow.completion.checklist.invalid":
      "This configuration cannot keep the deliverable checklist (it needs a root interactive Agent, completionSignal: agent and schemaVersion 10).",
    "settings.workflow.completion.checklist.invalidValue":
      "completion.checklist must be explicitly true; false, null or other values are rejected by graph validation.",
    "settings.workflow.completionSignal.checklistRequiresAgent":
      'The runtime deliverable checklist is enabled, so the completion rule must stay "agent explicit signal"; turn off the checklist first to switch it.',
    "settings.workflow.completion.pathIssue.empty": "Enter a file path.",
    "settings.workflow.completion.pathIssue.tooLong":
      "The path must not exceed {{max}} UTF-8 bytes.",
    "settings.workflow.completion.pathIssue.controlCharacter":
      "The path must not contain control characters.",
    "settings.workflow.completion.pathIssue.backslash":
      "Use / as the separator and do not include a backslash.",
    "settings.workflow.completion.pathIssue.unsupportedGlobCharacter":
      "Only *, **, and ? are supported as wildcards.",
    "settings.workflow.completion.pathIssue.negation":
      "Glob negation (!) is not supported.",
    "settings.workflow.completion.pathIssue.absolute":
      "The path must be relative to the workspace.",
    "settings.workflow.completion.pathIssue.emptySegment":
      "The path must not contain an empty or . segment.",
    "settings.workflow.completion.pathIssue.parentTraversal":
      "The path must not contain a .. segment.",
    "settings.workflow.completion.pathIssue.drivePrefix":
      "The path must not contain a Windows drive prefix.",
    "settings.workflow.completion.pathIssue.reservedName":
      "The path must not use a Windows reserved device name.",
    "settings.workflow.completion.pathIssue.invalidGlobstar":
      "The ** wildcard must be a complete path segment.",
    "settings.workflow.completion.pathIssue.segmentTooLong":
      "Each path segment must not exceed 255 bytes or UTF-16 units.",
    "settings.workflow.completion.pathIssue.tooDeep":
      "The path must not nest deeper than 32 directories.",
    "settings.workflow.field.retry": "Retry before sending",
    "settings.workflow.field.retryMaxRetries": "Max retries",
    "settings.workflow.field.retryInitialDelay": "First wait (seconds)",
    "settings.workflow.retry.hintFailures":
      "Retries setup failures only when the workflow can confirm the prompt was never sent.",
    "settings.workflow.retry.hintFeedback":
      "After session binding, a timeout, disconnect or invalid reply will not restart this node.",
    "settings.workflow.retry.hintBackoff":
      "After the first wait, each wait doubles, up to {{max}} seconds. File changes are not rolled back before a retry.",
    "settings.workflow.retry.hintInteractive":
      "Nodes in interactive mode are never retried.",
    "settings.workflow.retry.issue.malformed":
      "The saved retry settings are malformed. Set the switch or a value again to fix them.",
    "settings.workflow.retry.issue.missing": "{{field}} is required.",
    "settings.workflow.retry.issue.notInteger":
      "{{field}} must be a whole number.",
    "settings.workflow.retry.issue.outOfRange":
      "{{field}} must be between {{min}} and {{max}}.",
    "settings.workflow.structuredOutput.schemaTitle":
      "Structured output Schema",
    "settings.workflow.structuredOutput.editorMode": "Schema editor mode",
    "settings.workflow.structuredOutput.configure": "Configure",
    "settings.workflow.structuredOutput.unconfigured":
      "Structured output is not configured",
    "settings.workflow.structuredOutput.clear": "Clear configuration",
    "settings.workflow.structuredOutput.addField": "Add field",
    "settings.workflow.structuredOutput.fieldName": "Field name",
    "settings.workflow.structuredOutput.fieldType": "Field type",
    "settings.workflow.structuredOutput.fieldDescription": "Field description",
    "settings.workflow.structuredOutput.descriptionPlaceholder":
      "Add a field description",
    "settings.workflow.structuredOutput.required": "Required",
    "settings.workflow.structuredOutput.addChildField":
      "Add a child field to {{name}}",
    "settings.workflow.structuredOutput.editField": "Edit field {{name}}",
    "settings.workflow.structuredOutput.deleteField": "Delete field {{name}}",
    "settings.workflow.structuredOutput.invalidSchema":
      "Enter a valid JSON Schema with object as its root type.",
    "settings.workflow.globalVariables": "Global variables",
    "settings.workflow.globalVariablesDescription":
      "Global variables are available to every node. sys.workflow_id and sys.timestamp are supplied by the runtime.",
    "settings.workflow.systemVariables": "System variables",
    "settings.workflow.systemVariablesDescription":
      "System variables are global and can be referenced by any node without an edge when their types match.",
    "settings.workflow.workflowIdDescription": "Current workflow ID",
    "settings.workflow.timestampDescription":
      "Timestamp when the workflow run starts",
    "settings.workflow.customVariables": "Custom variables",
    "settings.workflow.customVariablesDescription":
      "Add variables that are available throughout this workflow.",
    "settings.workflow.globalVariableName": "Global variable {{index}} name",
    "settings.workflow.globalVariableType": "Global variable {{index}} type",
    "settings.workflow.globalVariableValue": "Global variable {{index}} value",
    "settings.workflow.runtimeProvided": "Provided at runtime",
    "settings.workflow.optionalValue": "Optional initial value",
    "settings.workflow.requiredInitialValue": "Required initial value",
    "settings.workflow.valueExample": "For example: {{example}}",
    "settings.workflow.variableValueInvalid":
      "The value does not match the {{type}} type.",
    "settings.workflow.addGlobalVariable": "Add global variable",
    "settings.workflow.removeGlobalVariable":
      "Remove global variable {{index}}",
    "settings.workflow.field.outputContractSchema": "JSON Schema",
    "settings.workflow.field.outputContractSchemaPlaceholder":
      'e.g. {"type":"object","properties":{...}}',
    "settings.workflow.field.outputBindings": "Output results",
    "settings.workflow.field.failureRoute":
      "Route execution failures to a failure branch",
    "settings.workflow.failurePort": "Failure branch",
    "settings.workflow.field.outputBindingName": "Result name {{index}}",
    "settings.workflow.field.outputBindingNamePlaceholder": "Result name",
    "settings.workflow.field.outputBindingSelector":
      "Result variable {{index}}",
    "settings.workflow.field.outputBindingRemove": "Remove result {{index}}",
    "settings.workflow.field.outputBindingAdd": "Add result",
    "settings.workflow.deleteNode": "Delete node",
  },
} as const;
