// Pure translation data: safe to compose without importing feature implementation.
export const nativeSessionsTranslations = {
  "zh-CN": {
    "nativeSessions.title": "本地会话",
    "nativeSessions.subtitle": "集中浏览本机各 Agent 的全部历史会话",
    "nativeSessions.thisComputerOnly":
      "这里只列出这台电脑上的 Agent 会话，不会读取服务器。",
    "nativeSessions.refresh": "刷新列表",
    "nativeSessions.search": "搜索标题、内容或目录…",
    "nativeSessions.loading": "正在扫描本地会话…",
    "nativeSessions.empty": "没有找到本地会话。",
    "nativeSessions.emptyFiltered": "没有匹配当前筛选条件的会话。",
    "nativeSessions.untitled": "无标题会话",
    "nativeSessions.subagents_one": "{{count}} 个子代理",
    "nativeSessions.subagents_other": "{{count}} 个子代理",
    "nativeSessions.branches": "{{count}} 条分支",
    "nativeSessions.originOra": "Ora",
    "nativeSessions.oraManaged": "Ora 会话",
    "nativeSessions.ownershipUnknown": "归属未确认",
    "nativeSessions.ownershipUnknownHint":
      "暂不能确认该会话是否由 Ora 创建，因此不提供恢复命令",
    "nativeSessions.oraManagedHint":
      "该会话由 Ora 创建，请在对应的 Ora 会话中继续对话，避免与原 CLI 双写",
    "nativeSessions.listTruncatedSessionCap":
      "{{agents}} 的会话超过数量上限，列表仅保留最近的部分会话；查看更早会话请使用原 Agent CLI",
    "nativeSessions.listTruncatedScanBudget":
      "{{agents}} 的历史文件体积超过单次扫描预算，仅扫描了最近修改的部分文件；查看更早会话请使用原 Agent CLI",
    "nativeSessions.storeReadFailed":
      "{{agents}} 的本地会话存储读取失败（文件不可读、权限不足或超过安全读取上限）",
    "nativeSessions.storeUnsupportedLayout":
      "{{agents}} 的本地会话目录格式暂不支持，未纳入列表",
    "nativeSessions.detail.transcriptTruncated":
      "该会话历史过大，仅显示最近部分消息；完整历史请在原 Agent CLI 中查看",
    "nativeSessions.detail.generationDrifted":
      "分页期间该会话在后台发生了更新，已自动从最新视图重新加载",
    "nativeSessions.tokens": "{{count}} tokens",
    "nativeSessions.statsLowerBound":
      "会话文件过大，统计仅基于头尾有界扫描，为下界（至少）",
    "nativeSessions.cost": "${{cost}}",
    "nativeSessions.count": "{{count}} 个会话",
    "nativeSessions.bucket.today": "今天",
    "nativeSessions.bucket.yesterday": "昨天",
    "nativeSessions.bucket.week": "近 7 天",
    "nativeSessions.bucket.older": "更早",
    "nativeSessions.filter.agents": "来源",
    "nativeSessions.filter.agentsSelected": "来源 ({{count}})",
    "nativeSessions.filter.allAgents": "全部 Agent",
    "nativeSessions.filter.unavailableAgents": "未检测到或不可用",
    "nativeSessions.filter.project": "项目",
    "nativeSessions.filter.allProjects": "全部项目",
    "nativeSessions.filter.more": "筛选选项",
    "nativeSessions.filter.showEmpty": "显示空会话",
    "nativeSessions.filter.hiddenEmpty": "已隐藏 {{count}} 个空会话",
    "nativeSessions.filter.clear": "清空筛选",
    "nativeSessions.detail.emptyTitle": "选择一段本地会话",
    "nativeSessions.detail.empty":
      "在左侧选择任意会话以浏览完整对话、思考过程与文件变更。",
    "nativeSessions.detail.loading": "正在加载会话内容…",
    "nativeSessions.detail.loadMore": "加载更多消息",
    "nativeSessions.detail.scrollBottom": "跳到底部",
    "nativeSessions.detail.copyMessage": "复制消息",
    "nativeSessions.detail.copied": "已复制",
    "nativeSessions.detail.copyPath": "点击复制工作目录",
    "nativeSessions.detail.injectedContext_one":
      "已折叠 {{count}} 段系统注入上下文",
    "nativeSessions.detail.injectedContext_other":
      "已折叠 {{count}} 段系统注入上下文",
    "nativeSessions.detail.imagePreview": "图片预览",
    "nativeSessions.detail.externalImageBlocked":
      "外部图片未加载（仅显示会话内嵌图片）",
    "nativeSessions.detail.branchNotice":
      "此会话含 {{count}} 条分支，当前展示最新活跃主分支",
    "nativeSessions.role.user": "你",
    "nativeSessions.role.assistant": "助手",
    "nativeSessions.activity.steps_one": "{{count}} 步执行过程",
    "nativeSessions.activity.steps_other": "{{count}} 步执行过程",
    "nativeSessions.activity.thinking": "思考",
    "nativeSessions.activity.read": "读取 {{count}}",
    "nativeSessions.activity.edit": "编辑 {{count}}",
    "nativeSessions.activity.shell": "命令 {{count}}",
    "nativeSessions.activity.search": "搜索 {{count}}",
    "nativeSessions.activity.web": "网络 {{count}}",
    "nativeSessions.activity.other": "工具 {{count}}",
    "nativeSessions.part.thinking": "思考过程",
    "nativeSessions.part.toolUse": "调用工具",
    "nativeSessions.part.toolResult": "输出结果",
    "nativeSessions.part.toolError": "执行出错",
    "nativeSessions.part.input": "原始参数",
    "nativeSessions.part.outputTruncated":
      "输出过长，默认仅显示前 {{shown}} 行（共 {{total}} 行）",
    "nativeSessions.part.showFullOutput": "展开全部输出",
    "nativeSessions.part.collapseOutput": "收起输出",
    "nativeSessions.resume": "复制继续会话",
    "nativeSessions.resumeCopied": "已复制命令",
    "nativeSessions.resumePreview": "命令预览与 Shell 切换",
    "nativeSessions.resumeHint": "粘贴到终端即可使用原 Agent 继续这段对话",
    "nativeSessions.resumeRejectedInvalid":
      "无法生成恢复命令：该会话可能由 Ora 创建、归属未确认，或记录的工作目录不可用",
    "nativeSessions.resumeRejectedNotFound":
      "无法生成恢复命令：原 Agent 存储中已找不到该会话",
    "nativeSessions.resumeRejectedFallback": "无法生成恢复命令：{{reason}}",
    "nativeSessions.resumeShell.power_shell": "PowerShell",
    "nativeSessions.resumeShell.posix": "Bash / Zsh",
    "nativeSessions.unavailable.not_installed": "未检测到本地目录",
    "nativeSessions.unavailable.unsupported_layout": "目录格式暂不支持",
    "nativeSessions.unavailable.read_failed": "读取失败",
    "nativeSessions.loadFailed": "读取本地会话失败：{{reason}}",
    "nativeSessions.transcriptFailed": "读取会话内容失败：{{reason}}",
    "errors.native_session_not_found":
      "原 Agent 存储中未找到该会话（可能已被删除）。",
    "errors.native_session_unsupported_layout":
      "该 Agent 的本地会话目录格式暂不支持，无法读取该会话。",
    "errors.native_session_store_too_large":
      "该 Agent 的本地会话存储超过安全读取上限，Ora 未打开该存储以避免界面卡顿；请在原 Agent CLI 中查看。",
    "errors.native_session_unprocessable":
      "该 Agent 的本地会话存储正在被写入或包含无法解析的数据，请稍后刷新重试。",
  },
  "en-US": {
    "nativeSessions.title": "Local sessions",
    "nativeSessions.subtitle":
      "Browse every conversation left by local coding agents",
    "nativeSessions.thisComputerOnly":
      "Only agent sessions on this computer are listed. Servers are not read.",
    "nativeSessions.refresh": "Refresh list",
    "nativeSessions.search": "Search title, prompt, or path…",
    "nativeSessions.loading": "Scanning local sessions…",
    "nativeSessions.empty": "No local sessions found.",
    "nativeSessions.emptyFiltered": "No sessions match the active filters.",
    "nativeSessions.untitled": "Untitled session",
    "nativeSessions.subagents_one": "{{count}} subagent",
    "nativeSessions.subagents_other": "{{count}} subagents",
    "nativeSessions.branches": "{{count}} branches",
    "nativeSessions.originOra": "Ora",
    "nativeSessions.oraManaged": "Ora session",
    "nativeSessions.ownershipUnknown": "Ownership unverified",
    "nativeSessions.ownershipUnknownHint":
      "This session's ownership could not be verified, so no resume command is offered",
    "nativeSessions.oraManagedHint":
      "Created by Ora; continue it in its Ora session instead of the original CLI",
    "nativeSessions.listTruncatedSessionCap":
      "{{agents}} exceeded the session count limit: only the most recent sessions are shown; use the original agent CLI for older history",
    "nativeSessions.listTruncatedScanBudget":
      "{{agents}} exceeded the scan size budget: only the most recently modified files were scanned; use the original agent CLI for older history",
    "nativeSessions.storeReadFailed":
      "Failed to read local session store for {{agents}} (file unreadable, permission denied, or exceeds safe size limit)",
    "nativeSessions.storeUnsupportedLayout":
      "Local session store layout for {{agents}} is not supported and was skipped",
    "nativeSessions.detail.transcriptTruncated":
      "This history is too large: only the most recent messages are shown; use the original agent CLI for the full history",
    "nativeSessions.detail.generationDrifted":
      "Session updated while paging; reloaded from the latest view",
    "nativeSessions.tokens": "{{count}} tokens",
    "nativeSessions.statsLowerBound":
      "Oversized session file: stats come from a bounded head/tail scan and are a lower bound (at least)",
    "nativeSessions.cost": "${{cost}}",
    "nativeSessions.count": "{{count}} sessions",
    "nativeSessions.bucket.today": "Today",
    "nativeSessions.bucket.yesterday": "Yesterday",
    "nativeSessions.bucket.week": "Past 7 days",
    "nativeSessions.bucket.older": "Older",
    "nativeSessions.filter.agents": "Agents",
    "nativeSessions.filter.agentsSelected": "Agents ({{count}})",
    "nativeSessions.filter.allAgents": "All agents",
    "nativeSessions.filter.unavailableAgents": "Not detected or unavailable",
    "nativeSessions.filter.project": "Project",
    "nativeSessions.filter.allProjects": "All projects",
    "nativeSessions.filter.more": "Display options",
    "nativeSessions.filter.showEmpty": "Show empty sessions",
    "nativeSessions.filter.hiddenEmpty": "{{count}} empty hidden",
    "nativeSessions.filter.clear": "Clear filters",
    "nativeSessions.detail.emptyTitle": "Select a local session",
    "nativeSessions.detail.empty":
      "Pick any session from the sidebar to read its conversation, reasoning, and file changes.",
    "nativeSessions.detail.loading": "Loading transcript…",
    "nativeSessions.detail.loadMore": "Load more messages",
    "nativeSessions.detail.scrollBottom": "Jump to bottom",
    "nativeSessions.detail.copyMessage": "Copy message",
    "nativeSessions.detail.copied": "Copied",
    "nativeSessions.detail.copyPath": "Click to copy working directory",
    "nativeSessions.detail.injectedContext_one":
      "{{count}} injected context block hidden",
    "nativeSessions.detail.injectedContext_other":
      "{{count}} injected context blocks hidden",
    "nativeSessions.detail.imagePreview": "Image preview",
    "nativeSessions.detail.externalImageBlocked":
      "External image not loaded (only embedded images are shown)",
    "nativeSessions.detail.branchNotice":
      "This session has {{count}} branches; showing the latest active branch",
    "nativeSessions.role.user": "You",
    "nativeSessions.role.assistant": "Assistant",
    "nativeSessions.activity.steps_one": "{{count}} step",
    "nativeSessions.activity.steps_other": "{{count}} steps",
    "nativeSessions.activity.thinking": "Thinking",
    "nativeSessions.activity.read": "Read {{count}}",
    "nativeSessions.activity.edit": "Edit {{count}}",
    "nativeSessions.activity.shell": "Shell {{count}}",
    "nativeSessions.activity.search": "Search {{count}}",
    "nativeSessions.activity.web": "Web {{count}}",
    "nativeSessions.activity.other": "Tool {{count}}",
    "nativeSessions.part.thinking": "Thinking",
    "nativeSessions.part.toolUse": "Tool call",
    "nativeSessions.part.toolResult": "Output",
    "nativeSessions.part.toolError": "Error",
    "nativeSessions.part.input": "Raw input",
    "nativeSessions.part.outputTruncated":
      "Output truncated: showing first {{shown}} of {{total}} lines",
    "nativeSessions.part.showFullOutput": "Show full output",
    "nativeSessions.part.collapseOutput": "Collapse output",
    "nativeSessions.resume": "Copy resume command",
    "nativeSessions.resumeCopied": "Command copied",
    "nativeSessions.resumePreview": "Preview command & switch shell",
    "nativeSessions.resumeHint":
      "Paste into a terminal to continue in the original agent",
    "nativeSessions.resumeRejectedInvalid":
      "Cannot build resume command: this session may belong to Ora, have unverified ownership, or record an unavailable working directory",
    "nativeSessions.resumeRejectedNotFound":
      "Cannot build resume command: this session is no longer in the agent's store",
    "nativeSessions.resumeRejectedFallback":
      "Cannot build resume command: {{reason}}",
    "nativeSessions.resumeShell.power_shell": "PowerShell",
    "nativeSessions.resumeShell.posix": "Bash / Zsh",
    "nativeSessions.unavailable.not_installed": "Not detected",
    "nativeSessions.unavailable.unsupported_layout": "Unsupported layout",
    "nativeSessions.unavailable.read_failed": "Read failed",
    "nativeSessions.loadFailed": "Could not load local sessions: {{reason}}",
    "nativeSessions.transcriptFailed": "Could not load transcript: {{reason}}",
    "errors.native_session_not_found":
      "This session was not found in the agent's store (it may have been removed).",
    "errors.native_session_unsupported_layout":
      "This local session store uses an unsupported layout and cannot be read.",
    "errors.native_session_store_too_large":
      "This agent's session store exceeds the safe read limit and was not opened to keep Ora responsive; open it in the original agent CLI.",
    "errors.native_session_unprocessable":
      "The session store changed while reading or contains unparseable data; refresh and try again.",
  },
} as const;
