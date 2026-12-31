// Pure translation data: safe to compose without importing feature implementation.
export const pluginTranslations = {
  "zh-CN": {
    "plugins.origin.user": "用户",
    "plugins.origin.userDescription": "你新建或导入的技能，可以编辑和删除",
    "plugins.origin.localArchive": "本地包",
    "plugins.origin.localArchiveDescription":
      "本地导入的插件包「{{name}}」，只读，卸载插件后移除",
    "plugins.origin.official": "官方",
    "plugins.origin.officialDescription": "Ora 官方插件市场，只读，随插件更新",
    "plugins.origin.marketplaceDescription":
      "第三方插件市场，首次从该市场引入，只读，随插件更新",
    "errors.plugin_not_found": "未找到该插件。",
    "errors.plugin_uninstall_directory_occupied":
      "插件目录、数据目录或日志目录被占用。请结束相关会话或关闭占用目录的程序后重试。",
    "errors.plugin_log_levels_read_only":
      "插件日志设置处于只读保护状态。请修复 {{path}} 后重启应用，再修改日志级别。",
    "errors.plugin_log_levels_write_failed":
      "无法保存插件日志设置到 {{path}}。请检查文件访问权限和可用空间后重试。",
    "settings.plugins.logLevelReadOnly":
      "日志设置只读。请修复 {{path}} 后重启应用；原配置已保留。",
    "errors.plugin_host_incompatible": "当前主机不支持此插件的发布制品。",
    "errors.proxy_authentication_failed":
      "代理认证失败（HTTP 407）。请检查代理凭据。",
    "settings.plugins.packMemberUnreadable":
      "无法判定 · 文件不可读 · {{version}}",
    "settings.plugins.packMemberResolverUnsupported":
      "无法判定 · Desktop 版本不支持 · {{version}}",
    "errors.plugin_operation_busy":
      "另一个插件操作正在进行，请在操作完成后重试。",
    "errors.plugin_package_unreadable":
      "无法读取已安装插件包中的文件。请在文件可访问后重试。",
    "errors.plugin_resolver_unsupported":
      "此插件需要更新或兼容的 Desktop 版本。",
    "errors.plugin_version_already_installed": "此插件的这个版本已安装。",
    "errors.pack_member_unreadable":
      "无法读取 {{pluginId}}。请在文件可访问后重试。",
    "errors.pack_member_resolver_unsupported":
      "{{pluginId}} 需要更新或兼容的 Desktop 版本。",
    "errors.plugin_package_invalid":
      "插件包内容不合法（{{field}}）：{{message}}",
    "errors.pack_member_duplicate": "集合包重复声明了成员 {{pluginId}}。",
    "errors.pack_self_reference":
      "集合包不能把自身声明为成员（{{pluginId}}）。",
    "errors.pack_member_not_found":
      "集合包成员 {{pluginId}} 不在其所属插件源中。",
    "errors.pack_member_nested":
      "集合包成员 {{pluginId}} 自身也是一个集合包，暂不支持嵌套。",
    "errors.pack_no_applicable_members":
      "集合包 {{pluginId}} 没有适用于本次安装的成员。",
    "settings.plugins.packsSection": "已安装集合包",
    "settings.plugins.providedByPack": "来自集合包「{{name}}」",
    "settings.plugins.packMembersCount": "{{count}} 个成员",
    "settings.plugins.packUninstall": "卸载集合包",
    "settings.plugins.packMemberPreExisting": "预装",
    "settings.plugins.packMemberAdopted": "接管",
    "errors.pack_uninstall_plan_changed":
      "卸载计划已变化，请根据新计划重新确认。",
    "settings.plugins.packUninstallPreservedShared":
      "{{member}}（其他集合包仍在使用）及其提供的 Skills 将保留",
    "settings.plugins.packUninstallPreservedMissing":
      "{{member}}（已缺失）不会执行删除",
    "settings.plugins.packUninstallPreservedUnreadable":
      "{{member}}（文件暂时不可读）不会执行删除",
    "settings.plugins.packUninstallPreservedUnsupported":
      "{{member}}（当前 Desktop 不支持该版本包）不会执行删除",
    "settings.plugins.packUninstallHooks": "Hook 清理",
    "settings.plugins.packUninstallHookDeinit":
      "{{member}}：确认后将以当前用户权限运行 {{executable}} 清理 Agent 配置",
    "settings.plugins.packUninstallHookNoDeinit":
      "{{member}} 未声明清理命令，其 Agent 配置将保留",
    "settings.plugins.packUninstallForceRemove":
      "同时卸载已独立升级的集合包成员",
    "settings.plugins.packUninstallRetainUpgradeData":
      "保留已独立升级成员的配置数据",
    "settings.plugins.packUninstallPlanRetry": "重试加载计划",
    "settings.plugins.packUninstallPartial":
      "集合包部分卸载失败：{{member}}（{{code}}）",
    "settings.plugins.packUninstallHookCleanupFailed":
      "集合包已卸载，部分 Hook 清理失败",
    "settings.plugins.packUninstallHookCleanupDetails": "查看 Hook 清理详情",
    "settings.plugins.packUninstallHookManualCleanup":
      "可能遗留 Agent 配置，请手动检查并重启相关 Agent。",
    "settings.plugins.packUninstallHookOutputTruncated": "输出已截断",
    "settings.plugins.packUninstallHookRestart":
      "Hook 清理完成，请重新启动相关 Agent。",
    "settings.plugins.packMemberExpected": "正常",
    "settings.plugins.packMemberVersionChanged": "已变更至 {{version}}",
    "settings.plugins.packMemberMissing": "缺失",
    "settings.plugins.packInstallTitle": "集合包安装完成",
    "settings.plugins.packInstallFailedTitle": "集合包安装失败",
    "settings.plugins.packInstalledMembers": "已安装 {{count}} 个成员",
    "settings.plugins.packSkippedMembers": "跳过 {{count}} 个已存在成员",
    "settings.plugins.packFailedMember": "{{pluginId}} 安装失败",
    "settings.plugins.packRollbackFailedMember":
      "{{pluginId}} 回滚失败，已保留",
    "settings.plugins.packUninstallTitle": "卸载集合包",
    "settings.plugins.packUninstallDescription":
      "根据所有权记录，卸载将按以下方式处理各成员：",
    "settings.plugins.packUninstallRemoved": "将移除",
    "settings.plugins.packUninstallPreserved": "将保留",
    "settings.plugins.packUninstallPreservedPreExisting":
      "{{member}}（非本集合包安装）及其提供的 Skills 将保留",
    "settings.plugins.packUninstallPreservedVersionChanged":
      "{{member}}（已被独立修改）及其提供的 Skills 将保留",
    "settings.plugins.packUninstallAlreadyMissing": "以下成员已不存在",
    "settings.plugins.packUninstallConfirm": "确认卸载",
    "settings.plugins.packUninstallPlanLoading": "正在计算卸载范围…",
    "settings.plugins.packUninstallPlanPaused":
      "等待网络恢复，连接后将重新计算卸载范围。",
    "settings.plugins.packUninstallPlanFailed": "无法加载集合包卸载计划。",
    "settings.plugins.packUninstallSuccess": "集合包已卸载",
    "settings.plugins.packUninstallRetry":
      "集合包卸载失败。部分成员可能已卸载，解除失败原因后再次确认卸载即可从断点继续。",
    "errors.marketplace_s3_credentials_required":
      "启用 S3 签名获取时，请填写 Access Key ID 和 Secret Access Key。",
    "errors.marketplace_artifact_retrieval_field_invalid":
      "插件包获取配置中的 {{field}} 无效，请修改后重试。",
    "errors.plugin_configuration_declaration_invalid": "插件的配置声明无效。",
    "errors.plugin_configuration_not_declared": "该插件没有声明配置。",
    "errors.configuration_revision_conflict":
      "配置已被其他操作更新，请重新加载后再保存。",
    "errors.plugin_configuration_declaration_changed":
      "插件配置声明已变更，请重新加载。",
    "errors.configuration_load_failed": "插件配置数据无法读取或写入。",
    "errors.plugin_configuration_validation": "一个或多个配置值无效。",
    "errors.plugin_configuration_recovery_not_required":
      "当前配置数据无需恢复。",
    "settings.plugins.title": "插件",
    "settings.plugins.description": "在常用工具中使用 Ora Agent。",
    "settings.plugins.search": "搜索插件",
    "settings.plugins.installed": "已安装",
    "settings.plugins.noneInstalled": "尚未安装任何插件。",
    "settings.plugins.sourcePluginNotFound":
      "未找到来源插件，可能已被卸载或移除。",
    "settings.plugins.configuration.configure": "配置",
    "settings.plugins.configuration.back": "返回已安装",
    "settings.plugins.configuration.description":
      "此界面由插件声明生成。保存后配置会在所有工作区共享。",
    "settings.plugins.configuration.needsConfiguration": "需要配置",
    "settings.plugins.configuration.unavailableBadge": "配置不可用",
    "settings.plugins.invalidDeclaration": "配置声明无效",
    "settings.plugins.mcpOnDemand": "按需连接",
    "settings.plugins.mcpHealth.healthy": "Host 已完成握手",
    "settings.plugins.mcpHealth.healthyHint":
      "检测成功只说明 Host 当前能完成握手与工具列表读取，不代表该 MCP 已在会话内生效。",
    "settings.plugins.mcpHealth.unhealthy": "Host 当前连不上：{{reason}}",
    "settings.plugins.mcpHealth.notProbed": "尚未检测",
    "settings.plugins.mcpHealth.contextMissing": "需要会话的工作目录",
    "settings.plugins.mcpHealth.contextMissingHint":
      "打开会话后按该会话的工作目录检测。",
    "settings.plugins.mcpHealth.reDetect": "重新检测",
    "settings.plugins.mcpHealth.reDetecting": "检测中",
    "settings.plugins.mcpHealth.probeFailed": "重新检测失败",
    "settings.plugins.mcpHealth.code.mcpSpawnFailed": "无法启动 MCP 进程",
    "settings.plugins.mcpHealth.code.mcpExitedPrematurely":
      "进程在握手完成前退出",
    "settings.plugins.mcpHealth.code.mcpHandshakeFailed": "握手失败",
    "settings.plugins.mcpHealth.code.mcpProbeTimeout": "检测超时",
    "settings.plugins.mcpHealth.code.mcpToolsUnavailable": "无法读取工具列表",
    "settings.plugins.mcpHealth.code.mcpHttpUnreachable": "无法连接 HTTP 端点",
    "settings.plugins.mcpHealth.code.mcpHttpUnauthorized": "HTTP 鉴权失败",
    "settings.plugins.mcpHealth.code.mcpHttpServerError": "HTTP 服务端错误",
    "settings.plugins.configuration.default": "默认值",
    "settings.plugins.configuration.notSet": "未设置",
    "settings.plugins.configuration.configuredSecret": "已配置；输入新值以替换",
    "settings.plugins.configuration.skillRestart":
      "配置保存或重置后，重启 Ora Desktop 生效。变量对所有 Agent 可见。",
    "settings.plugins.configuration.useDefault": "使用默认值",
    "settings.plugins.configuration.on": "开启",
    "settings.plugins.configuration.off": "关闭",
    "settings.plugins.configuration.resetField": "重置此项",
    "settings.plugins.configuration.save": "保存",
    "settings.plugins.configuration.saved": "已保存",
    "settings.plugins.configuration.saveFailed": "保存配置失败",
    "settings.plugins.configuration.resetAll": "全部重置",
    "settings.plugins.configuration.resetTitle": "重置所有配置？",
    "settings.plugins.configuration.resetDescription":
      "所有显式覆盖值将被移除，声明中的默认值仍会生效。",
    "settings.plugins.configuration.unsavedTitle": "保存配置更改？",
    "settings.plugins.configuration.unsavedDescription":
      "离开前请选择保存、放弃或取消。",
    "settings.plugins.configuration.discard": "放弃",
    "settings.plugins.configuration.unavailable":
      "配置数据无法读取。恢复会先保留损坏文件的备份，再重置覆盖值。",
    "settings.plugins.configuration.recover": "备份并恢复",
    "settings.plugins.configuration.reload": "重新加载",
    "settings.plugins.configuration.reloadRequired":
      "配置已在其他位置更新。重新加载会保留当前草稿，并以最新配置作为保存基线。",
    "settings.plugins.configuration.recoverTitle": "备份损坏配置并恢复？",
    "settings.plugins.configuration.storedValueInvalid":
      "已保存的值与当前声明不兼容。保存新值或重置此项以修复。",
    "settings.plugins.scan": "扫描",
    "settings.plugins.scanInstalled": "扫描已安装插件",
    "settings.plugins.scanFailed": "扫描已安装插件失败。",
    "settings.plugins.marketLoadFailed": "无法加载插件市场。",
    "settings.plugins.marketLoading": "正在加载插件市场…",
    "settings.plugins.retryPackList": "重试加载集合包",
    "settings.plugins.retryStatus": "重试",
    "settings.plugins.packLoadFailed": "无法加载已安装集合包。",
    "settings.plugins.syncMarketplace": "同步插件市场",
    "settings.plugins.syncingMarketplace": "正在同步…",
    "settings.plugins.syncFailed": "同步插件市场失败。",
    "settings.plugins.back": "返回",
    "settings.plugins.sources": "市场源",
    "settings.plugins.sourcesDescription":
      "不同来源的同名插件会分别列出。安装和更新使用所选条目的来源。",
    "settings.plugins.sourceUrl": "Git URL",
    "settings.plugins.sourceUseProxy": "使用代理",
    "settings.plugins.sourceBranch": "分支",
    "settings.plugins.artifactRetrieval": "插件包获取方式",
    "settings.plugins.artifactRetrievalDirectHttps": "HTTPS 直接获取",
    "settings.plugins.artifactRetrievalS3SigV4": "S3 签名获取（SigV4）",
    "settings.plugins.s3Endpoint": "S3 Endpoint",
    "settings.plugins.s3Bucket": "Bucket",
    "settings.plugins.s3Region": "Region",
    "settings.plugins.s3AccessKeyId": "Access Key ID",
    "settings.plugins.s3SecretAccessKey": "Secret Access Key",
    "settings.plugins.s3CredentialsPreserved":
      "凭据不会回显；两项均留空可保留当前凭据，填写时必须同时替换。",
    "settings.plugins.addSource": "添加来源",
    "settings.plugins.addSourceDescription":
      "填写市场仓库的 HTTPS Git URL 和分支。插件包默认通过 HTTPS 直接获取；内网对象存储可在这里改为 S3 签名获取。",
    "settings.plugins.sourceUrlRequired": "请输入 Git URL。",
    "settings.plugins.sourceBranchRequired": "请输入分支名称。",
    "settings.plugins.s3CredentialsRequired":
      "新建来源必须同时填写两项凭据。凭据只保存在本机，不会回显。",
    "settings.plugins.s3FieldsRequired":
      "请完整填写 S3 Endpoint、Bucket、Region 和两项凭据。",
    "settings.plugins.editSource": "编辑",
    "settings.plugins.editSourceDescription":
      "修改该市场源的 Git 地址或跟踪分支。指向不同仓库会使已安装插件与其列表脱节。",
    "settings.plugins.savingSource": "保存中",
    "settings.plugins.enableSource": "启用",
    "settings.plugins.disableSource": "禁用",
    "settings.plugins.sourceEnabled": "已启用市场源。",
    "settings.plugins.sourceDisabled": "已禁用市场源。",
    "settings.plugins.sourceUpdated": "已更新市场源。",
    "settings.plugins.sourceUpdateFailed": "更新市场源失败。",
    "settings.plugins.deleteSource": "删除",
    "settings.plugins.emptySources": "尚未配置市场源。",
    "settings.plugins.sourceAdded": "已添加市场源。",
    "settings.plugins.sourceAddFailed": "添加市场源失败。",
    "settings.plugins.sourceRemoved": "已删除市场源。",
    "settings.plugins.sourceRemoveFailed": "删除市场源失败。",
    "settings.plugins.neverSynced": "尚未同步",
    "settings.plugins.lastSynced": "上次同步：{{time}}",
    "settings.plugins.syncFailures.title_one": "{{count}} 个市场源同步失败",
    "settings.plugins.syncFailures.title_other": "{{count}} 个市场源同步失败",
    "settings.plugins.syncFailures.description":
      "以下源未能刷新，列表中来自这些源的插件（如有）仍是上次同步成功时的数据：",
    "settings.plugins.syncFailures.entry": "{{url}}（{{message}}）",
    "settings.plugins.syncing": "同步中…",
    "settings.plugins.viewAll": "查看全部",
    "settings.plugins.viewAllInstalled_one": "查看全部 {{count}} 个插件",
    "settings.plugins.viewAllInstalled_other": "查看全部 {{count}} 个插件",
    "settings.plugins.public": "公开",
    "settings.plugins.personal": "个人",
    "settings.plugins.filter": "按类别筛选",
    "settings.plugins.featured": "精选",
    "settings.plugins.more": "更多插件",
    "settings.plugins.showMore_one": "查看 {{names}}，以及另外 {{count}} 个",
    "settings.plugins.showMore_other": "查看 {{names}}，以及另外 {{count}} 个",
    "settings.plugins.showLess": "收起",
    "settings.plugins.empty": "没有匹配的插件。",
    "settings.plugins.viewReadme": "查看 {{title}} 的 README",
    "settings.plugins.readmeLoading": "正在加载 README…",
    "settings.plugins.readmeEmpty": "该插件没有提供 README 文档。",
    "settings.plugins.readmeFailed": "无法读取 README。",
    "settings.plugins.sourceMarketplace": "来源市场",
    "settings.plugins.sourceMarketplaceOfficial": "Ora 官方市场",
    "settings.plugins.copySourceMarketplaceUrl": "复制来源市场地址",
    "settings.plugins.sourceMarketplaceCopied": "已复制来源市场地址",
    "settings.plugins.sourceMarketplaceCopyFailed": "复制来源市场地址失败",
    "settings.plugins.install": "安装",
    "settings.plugins.checkingInstall": "正在检查安装状态",
    "settings.plugins.installUnknown": "无法获取安装状态",
    "settings.plugins.packAttention": "集合包成员需要检查",
    "settings.plugins.packUpdateAvailable": "有更新",
    "settings.plugins.packUpdateHint": "补齐适用于本机的新成员",
    "settings.plugins.reinstallPack": "重新安装集合包",
    "settings.plugins.update": "更新",
    "settings.plugins.updating": "更新中",
    "settings.plugins.updateFailed": "更新失败",
    "settings.plugins.start": "启动",
    "settings.plugins.starting": "启动中",
    "settings.plugins.stop": "停止",
    "settings.plugins.startFailed": "启动失败",
    "settings.plugins.stopFailed": "停止失败",
    "settings.plugins.logLevel": "日志级别",
    "settings.plugins.logLevel.trace": "Trace",
    "settings.plugins.logLevel.debug": "Debug",
    "settings.plugins.logLevel.info": "Info",
    "settings.plugins.logLevel.warn": "Warn",
    "settings.plugins.logLevel.error": "Error",
    "settings.plugins.logLevelUpdateFailed": "插件日志级别未能保存。",
    "settings.plugins.downloadLog": "下载日志",
    "settings.plugins.noLogs": "该插件暂无日志。使用插件后再试。",
    "settings.plugins.readFailed":
      "无法读取插件日志，请确认插件仍已安装且日志可读。",
    "settings.plugins.destinationBusy":
      "正在写入该文件，请稍后重试或选择其他文件名。",
    "settings.plugins.saveFailed":
      "无法保存插件日志，请选择其他位置或检查写入权限和剩余空间。",
    "settings.plugins.logDownloaded": "插件日志已下载。",
    "settings.plugins.fileDialogOpen":
      "已有文件选择框打开，请先完成或取消选择。",
    "settings.plugins.logDownloadFailed": "插件日志下载失败，请稍后重试。",
    "settings.plugins.uninstall": "卸载",
    "settings.plugins.uninstallTitle": "卸载“{{name}}”？",
    "settings.plugins.uninstallDescription":
      "插件进程会先停止，然后移除已安装的代码。",
    "settings.plugins.deleteConfigurationData": "同时删除配置数据（推荐）",
    "settings.plugins.uninstallDependencyChecking":
      "正在检查引用待移除资产的工作流…",
    "settings.plugins.uninstallDependencyUnknown":
      "无法读取工作流或资产目录，暂时无法确认移除影响；现在移除会跳过这项检查。",
    "settings.plugins.uninstallDependencyTitle":
      "{{count}} 个工作流依赖待移除资产",
    "settings.plugins.uninstallDependencyDescription":
      "移除后这些工作流会缺依赖。缺少 Agent 时，对应节点创建会话会失败；缺少已启用的 MCP 或 Skill 时，启动会被拒绝。",
    "settings.plugins.removalDetails": "移除影响详情",
    "settings.plugins.activeRunImpactTitle": "有活跃工作流运行依赖待移除资产",
    "settings.plugins.activeRunImpactDescription":
      "移除 Agent 或 MCP 可能中断正在执行的节点；缺少 Agent、MCP 或 Skill 可能导致后续节点失败。建议等待运行完成或先取消。",
    "settings.plugins.activeRunImpactUnknown":
      "部分活跃运行的影响无法确认，请谨慎继续。",
    "settings.plugins.uninstallDependencyUnreadable":
      "{{count}} 个工作流的图无法读取，未能确认它们的依赖。",
    "settings.plugins.uninstallImportedChecking": "正在检查该插件导入的工作流…",
    "settings.plugins.uninstallImportedTitle":
      "已导入的 {{count}} 个工作流会保留",
    "settings.plugins.uninstallImportedDescription":
      "卸载只移除插件包本身，这些工作流会继续留在你的工作流库中，可以照常编辑和运行。",
    "settings.plugins.uninstallImportedUnknown":
      "无法读取工作流库，暂时无法确认会保留哪些已导入的工作流。继续卸载会跳过这项检查，已导入的工作流都不会被删除。",
    "settings.plugins.hook.confirmTitle": "执行“{{name}}”包含的程序？",
    "settings.plugins.hook.executionDisclosure":
      "此插件会执行包内程序，并可能读取或修改用户文件以及 Agent 配置文件。该程序以你的账户权限运行，不在 Ora 的插件沙箱内；确认即表示你授权这次执行。",
    "settings.plugins.hook.confirmInstall": "安装并执行",
    "settings.plugins.hook.confirmUpdate": "更新并执行",
    "settings.plugins.hook.removalDisclosure":
      "卸载会先执行该工具声明的反初始化命令（如 deinit），由它自己撤销写入的配置；如果该工具没有声明，它此前写入的配置会保留。",
    "settings.plugins.hook.notInitialized": "本次会话未初始化",
    "settings.plugins.hook.initialized": "本次会话已初始化",
    "settings.plugins.hook.initializeFailed": "初始化失败",
    "settings.plugins.hook.initialize": "初始化",
    "settings.plugins.hook.restartHint":
      "初始化成功只表示命令执行成功；重启对应 Agent 或新建会话后才会生效。",
    "settings.plugins.hook.outputTruncated": "（输出已截断）",
    "settings.plugins.installing": "安装中",
    "settings.plugins.downloadProgress": "插件下载进度",
    "settings.plugins.cancel": "取消",
    "settings.plugins.installFailed": "安装失败",
    "settings.plugins.defaultInstalled": "已自动安装 {{identifier}}。",
    "settings.plugins.installSuccess": "插件已安装。",
    "settings.plugins.installSuccessDocumentsNotImported":
      "插件已安装，但工作流未导入。",
    "settings.plugins.packInstallDocumentsNotImported":
      "集合包已安装，但工作流未导入。",
    "settings.plugins.uninstallFailed": "卸载失败",
    "settings.plugins.import": "导入插件",
    "settings.plugins.importSuccess": "插件已导入。",
    "settings.plugins.importFailed": "导入失败",
    "settings.plugins.importReportTitle": "工作流导入结果",
    "settings.plugins.importReportImported": "已导入 {{count}} 个工作流。",
    "settings.plugins.importReportChecking": "正在检查插件依赖…",
    "settings.plugins.importReportCheckFailed":
      "无法读取已安装插件或 Skills 列表，暂时无法判断工作流的依赖。",
    "settings.plugins.importReportMissingTitle":
      "{{count}} 项启用依赖尚未就绪。",
    "settings.plugins.importReportMissing":
      "工作流已经导入。启动前请补齐缺失依赖、修复不可用 Skill、在编辑器中为歧义 Skill 指定来源，或检查读取失败 Skill 的磁盘与权限后重试读取。",
    "settings.plugins.importReportUnavailable":
      "{{count}} 个 MCP 已安装但当前不可用。启动不受影响，但运行到使用它的节点时会失败，请检查其状态或配置。",
    "settings.plugins.importReportReady":
      "所引用的 {{count}} 个插件都已安装，导入的工作流可以直接运行。",
    "settings.plugins.importReportNoReferences":
      "导入的工作流没有启用的 MCP 或 Skill 依赖。",
    "settings.plugins.importReportUnchecked":
      "{{count}} 个工作流的图无法读取，下面的依赖情况只覆盖读取成功的工作流。",
    "settings.plugins.importReportUnreadable":
      "无法读取「{{name}}」的图，暂时无法检查它依赖的插件。",
    "settings.plugins.importReportRefusedTitle": "{{count}} 个文档未导入",
    "settings.plugins.importReportSkippedTitle": "{{count}} 份未导入",
    "settings.plugins.importReportConflict": "与现有工作流「{{name}}」同名",
    "settings.plugins.importReportConflictKnown":
      "与现有工作流「{{name}}」同名（仍未解决）",
    "settings.plugins.importReportConflictRecovery":
      "把同名工作流改名或删除后，在插件卡片选择「重试导入未导入的文档」。",
    "settings.plugins.importReportPackConflictRecovery":
      "把同名工作流改名或删除后，在「{{pluginId}}」的已安装插件卡片选择「重试导入未导入的文档」。",
    "settings.plugins.importReportOpenInstalledCard": "查看已安装卡片",
    "settings.plugins.importReportOpenInstalledCardFor":
      "查看 {{pluginId}} 的已安装卡片",
    "settings.plugins.importReportClose": "关闭",
    "settings.plugins.localNewer":
      "已安装版本（{{installed}}）高于市场版本（{{market}}）",
    "settings.plugins.updateSuccess": "插件已升级。",
    "settings.plugins.updateSuccessDocumentsNotImported":
      "插件已升级，但工作流未导入。",
    "settings.plugins.retryWorkflowImport": "重试导入未导入的文档",
    "settings.plugins.retryWorkflowImportDone": "已重试导入工作流文档。",
    "settings.plugins.retryWorkflowImportDocumentsNotImported":
      "部分工作流文档仍未导入。",
    "settings.plugins.retryWorkflowImportFailed": "重试导入失败",
    "settings.plugins.workflowDocumentsImported": "导入 {{count}} 个工作流文档",
    "settings.plugins.workflowDocumentsProcessed":
      "{{count}} 份已有副本，保持不动",
    "settings.plugins.workflowDocumentsDeleted":
      "{{count}} 份副本已删除，卸载后重装可恢复",
    "settings.plugins.workflowDocumentsSkippedMemberDeleted":
      "{{count}} 份已跳过成员的副本已删除，如需恢复请先卸载对应成员再重装",
    "settings.plugins.workflowDocumentDeletedCopy":
      "副本已删除，卸载后重装可恢复",
    "settings.plugins.workflowDocumentSkippedMemberDeletedCopy":
      "副本已删除，如需恢复请先卸载对应成员再重装",
    "settings.plugins.packSkippedMemberWorkflowDeleted":
      "已跳过成员的工作流副本已被删除，如需恢复请先卸载对应成员再重装",
    "settings.plugins.workflowDocumentsConflicts":
      "{{count}} 份因同名冲突未导入，可在插件卡片重试",
    "settings.plugins.workflowDocumentsKnownConflicts":
      "{{count}} 份仍因同名冲突未导入，可在插件卡片重试",
    "settings.plugins.workflowDocumentsFailed": "{{count}} 份导入失败",
    "settings.plugins.pathSelectionError": "无法选择插件文件。",
    "settings.plugins.uninstalling": "卸载中",
    "settings.plugins.runtimeFailing": "运行失败",
    "settings.plugins.viewDetails": "查看详情",
    "settings.plugins.openMenu": "打开 {{name}} 的菜单",
    "settings.plugins.prompt.opencode.1": "在终端里用 {{name}} 跑一段代码",
    "settings.plugins.prompt.opencode.2": "让 {{name}} 审查这次代码改动",
    "settings.plugins.prompt.opencode.3": "把这个编码任务交给 {{name}}",
    "settings.plugins.prompt.nga.1": "在当前项目里唤起 {{name}}",
    "settings.plugins.prompt.nga.2": "让 {{name}} 检查这次改动",
    "settings.plugins.prompt.nga.3": "用 {{name}} 完成这个编码任务",
    "settings.plugins.prompt.codeagentcli.1": "唤起 {{name}} 处理这个任务",
    "settings.plugins.prompt.codeagentcli.2": "让 {{name}} 检查这次改动",
    "settings.plugins.prompt.codeagentcli.3":
      "用 {{name}} 完成这个通用编码任务",
    "settings.plugins.prompt.claude.1": "在当前会话中调用 {{name}}",
    "settings.plugins.prompt.claude.2": "让 {{name}} 用 Subagent 审查这次改动",
    "settings.plugins.prompt.claude.3": "用 {{name}} 的技能完成这个任务",
    "settings.plugins.prompt.codex.1": "在当前会话中调用 {{name}}",
    "settings.plugins.prompt.codex.2": "让 {{name}} 对这次改动做代码审查",
    "settings.plugins.prompt.codex.3": "用 {{name}} 完成这个编码任务",
    "settings.plugins.prompt.rtk.1": "用 {{name}} 压缩这次终端命令的输出",
    "settings.plugins.prompt.rtk.2": "让 {{name}} 精简这段命令行日志再读",
    "settings.plugins.prompt.rtk.3": "通过 {{name}} 降低这次会话的 Token 消耗",
    "settings.plugins.prompt.github.1": "让 {{name}} 查看这个 PR 的状态",
    "settings.plugins.prompt.github.2": "用 {{name}} 给这次改动开一个 PR",
    "settings.plugins.prompt.github.3": "让 {{name}} 跟踪 CI 与发布流程",
    "settings.plugins.prompt.devtools.1": "用 {{name}} 打开页面并截图",
    "settings.plugins.prompt.devtools.2": "让 {{name}} 检查网络请求",
    "settings.plugins.prompt.devtools.3": "用 {{name}} 分析这个页面的性能",
    "settings.plugins.prompt.analytics.1": "让 {{name}} 回答一个数据问题",
    "settings.plugins.prompt.analytics.2": "用 {{name}} 分析这次改动的影响",
    "settings.plugins.prompt.analytics.3": "让 {{name}} 生成一份数据报告",
    "settings.plugins.prompt.figma.1": "让 {{name}} 读取这个设计稿",
    "settings.plugins.prompt.figma.2": "用 {{name}} 核对这次改动是否还原设计",
    "settings.plugins.prompt.figma.3": "让 {{name}} 导出组件规范",
    "settings.plugins.prompt.linear.1": "用 {{name}} 查询相关的工程任务",
    "settings.plugins.prompt.linear.2": "让 {{name}} 关联这次改动的 Issue",
    "settings.plugins.prompt.linear.3": "用 {{name}} 更新这个任务的进度",
    "settings.plugins.prompt.notion.1": "让 {{name}} 检索相关文档",
    "settings.plugins.prompt.notion.2": "用 {{name}} 记录这次改动的说明",
    "settings.plugins.prompt.notion.3": "让 {{name}} 更新团队知识库",
    "settings.plugins.prompt.slack.1": "用 {{name}} 查看频道里的相关讨论",
    "settings.plugins.prompt.slack.2": "让 {{name}} 通知团队这次改动",
    "settings.plugins.prompt.slack.3": "用 {{name}} 发送一条部署通知",
    "settings.plugins.prompt.postgres.1": "用 {{name}} 查询这张表的数据",
    "settings.plugins.prompt.postgres.2":
      "让 {{name}} 检查这次改动涉及的表结构",
    "settings.plugins.prompt.postgres.3": "用 {{name}} 运行一次数据校验",
    "settings.plugins.prompt.docker.1": "用 {{name}} 构建这个镜像",
    "settings.plugins.prompt.docker.2": "让 {{name}} 检查容器的运行状态",
    "settings.plugins.prompt.docker.3": "用 {{name}} 重启相关的服务容器",
    "settings.plugins.prompt.sentry.1": "让 {{name}} 查看最近的线上异常",
    "settings.plugins.prompt.sentry.2": "用 {{name}} 定位这次改动相关的报错",
    "settings.plugins.prompt.sentry.3": "让 {{name}} 生成一份错误趋势报告",
    "settings.plugins.prompt.playwright.1": "用 {{name}} 运行端到端测试",
    "settings.plugins.prompt.playwright.2": "让 {{name}} 回放这次失败的用例",
    "settings.plugins.prompt.playwright.3":
      "用 {{name}} 给这个页面补充测试用例",
    "settings.plugins.prompt.jira.1": "用 {{name}} 查询这个 Sprint 的进度",
    "settings.plugins.prompt.jira.2": "让 {{name}} 关联这次改动的缺陷",
    "settings.plugins.prompt.jira.3": "用 {{name}} 更新这个 Story 的状态",
    "settings.plugins.prompt.runbooks.1": "让 {{name}} 查一下部署流程",
    "settings.plugins.prompt.runbooks.2":
      "用 {{name}} 核对这次改动是否符合规范",
    "settings.plugins.prompt.runbooks.3": "让 {{name}} 给出排障步骤",
    "settings.plugins.prompt.deploybot.1": "用 {{name}} 触发一次部署",
    "settings.plugins.prompt.deploybot.2": "让 {{name}} 检查这次改动能否发布",
    "settings.plugins.prompt.deploybot.3": "用 {{name}} 跟踪发布状态",
    "settings.plugins.prompt.tokens.1": "用 {{name}} 读取当前的主题变量",
    "settings.plugins.prompt.tokens.2":
      "让 {{name}} 检查这次改动是否用了正确的 token",
    "settings.plugins.prompt.tokens.3": "用 {{name}} 更新这个组件的样式变量",
    "settings.plugins.overview":
      "{{summary}}。{{name}} 由 {{publisher}} 维护，安装后可在任意 Agent 会话中直接调用，无需离开工作区。",
    "settings.plugins.skills": "技能",
    "settings.plugins.skillSummary": "由 {{name}} 提供的工具集。",
    "settings.plugins.details": "详情",
    "settings.plugins.feature1":
      "在 Agent 会话中直接调用 {{name}} 提供的工具与命令。",
    "settings.plugins.feature2":
      "工具调用沿用当前的权限与执行策略，必要时会先请求确认。",
    "settings.plugins.feature3":
      "可在工作树任务中复用，无需为每个项目重复配置。",
    "settings.plugins.feature4":
      "所有调用都会记录在会话时间线上，便于回溯与审计。",
    "settings.plugins.info": "信息",
    "settings.plugins.identifier": "标识符",
    "settings.plugins.version": "版本",
    "settings.plugins.lastUpdated": "最近更新",
    "settings.plugins.size": "大小",
    "settings.plugins.publisher": "开发者",
    "settings.plugins.category": "类别",
    "settings.plugins.capabilities": "功能",
    "settings.plugins.listSeparator": "、",
    "settings.plugins.repository": "代码仓库",
    "settings.plugins.issues": "问题反馈",
    "settings.plugins.license": "许可协议",
    "settings.plugins.marketplace": "插件市场",
    "settings.plugins.category.coding": "编码",
    "settings.plugins.category.devtools": "开发工具",
    "settings.plugins.category.productivity": "效率",
    "settings.plugins.category.data": "数据",
    "settings.plugins.category.design": "设计",
    "settings.plugins.capability.interactive": "交互",
    "settings.plugins.capability.write": "写入",
    "settings.plugins.capability.read": "读取",
    "settings.plugins.capability.terminal": "终端",
    "settings.plugins.capability.network": "网络",
    "settings.plugins.catalog.rtk":
      "CLI 代理，将常见开发命令的 LLM Token 消耗降低 60-90%",
    "settings.plugins.catalog.github": "处理 PR、Issue、CI 与发布流程",
    "settings.plugins.catalog.devtools": "调试页面、网络请求与性能",
    "settings.plugins.catalog.analytics": "回答产品与业务数据问题",
    "settings.plugins.catalog.figma": "读取设计稿与组件规范",
    "settings.plugins.catalog.linear": "查询与更新工程任务",
    "settings.plugins.catalog.notion": "检索与编辑团队知识库",
    "settings.plugins.catalog.slack": "查看频道消息并发送通知",
    "settings.plugins.catalog.postgres": "查询数据库并检查表结构",
    "settings.plugins.catalog.docker": "构建镜像并管理容器",
    "settings.plugins.catalog.sentry": "定位线上异常与错误堆栈",
    "settings.plugins.catalog.playwright": "运行端到端测试并回放失败用例",
    "settings.plugins.catalog.jira": "同步需求、缺陷与迭代进度",
    "settings.plugins.catalog.runbooks": "查阅团队内部的运维手册",
    "settings.plugins.catalog.deploybot": "触发部署并跟踪发布状态",
    "settings.plugins.catalog.tokens": "读取与更新设计令牌",
  },
  "en-US": {
    "plugins.origin.user": "User",
    "plugins.origin.userDescription":
      "A skill you created or imported. You can edit and delete it.",
    "plugins.origin.localArchive": "Local package",
    "plugins.origin.localArchiveDescription":
      "From the locally imported plugin package “{{name}}”. Read-only; removed when the plugin is uninstalled.",
    "plugins.origin.official": "Official",
    "plugins.origin.officialDescription":
      "Ora's official plugin marketplace. Read-only; updates with the plugin.",
    "plugins.origin.marketplaceDescription":
      "Third-party plugin marketplace this plugin was first brought in from. Read-only; updates with the plugin.",
    "errors.plugin_not_found": "The plugin was not found.",
    "errors.plugin_uninstall_directory_occupied":
      "The plugin, data, or log directory is occupied. End related sessions or close the program using the directory, then retry.",
    "errors.plugin_log_levels_read_only":
      "Plugin log settings are protected as read-only. Repair {{path}} and restart the app before editing log levels.",
    "errors.plugin_log_levels_write_failed":
      "Could not save plugin log settings to {{path}}. Check file access and available space, then retry.",
    "settings.plugins.logLevelReadOnly":
      "Log settings are read-only. Repair {{path}} and restart the app; saved settings have been preserved.",
    "errors.plugin_host_incompatible":
      "This plugin's release artifact is not supported on the current host.",
    "errors.proxy_authentication_failed":
      "The proxy rejected authentication (HTTP 407). Check your proxy credentials.",
    "settings.plugins.packMemberUnreadable":
      "Status unknown · Files unreadable · {{version}}",
    "settings.plugins.packMemberResolverUnsupported":
      "Status unknown · Desktop version unsupported · {{version}}",
    "errors.plugin_operation_busy":
      "Another plugin operation is in progress. Try again when it finishes.",
    "errors.plugin_package_unreadable":
      "A file in the installed package could not be read. Try again after it becomes accessible.",
    "errors.plugin_resolver_unsupported":
      "This plugin requires a newer or compatible version of Desktop.",
    "errors.plugin_version_already_installed":
      "This version of the plugin is already installed.",
    "errors.pack_member_unreadable":
      "Could not read {{pluginId}}. Try again after its files become accessible.",
    "errors.pack_member_resolver_unsupported":
      "{{pluginId}} requires a newer or compatible version of Desktop.",
    "errors.plugin_package_invalid":
      "The plugin package is invalid at {{field}}: {{message}}",
    "errors.pack_member_duplicate":
      "The pack declares member {{pluginId}} more than once.",
    "errors.pack_self_reference":
      "The pack cannot declare itself as a member ({{pluginId}}).",
    "errors.pack_member_not_found":
      "Pack member {{pluginId}} was not found in its marketplace source.",
    "errors.pack_member_nested":
      "Pack member {{pluginId}} is itself a pack, and nesting is not supported yet.",
    "errors.pack_no_applicable_members":
      "Pack {{pluginId}} has no member that applies to this installation.",
    "settings.plugins.packsSection": "Installed packs",
    "settings.plugins.providedByPack": "From pack “{{name}}”",
    "settings.plugins.packMembersCount": "{{count}} members",
    "settings.plugins.packUninstall": "Uninstall pack",
    "settings.plugins.packMemberPreExisting": "pre-existing",
    "settings.plugins.packMemberAdopted": "adopted",
    "errors.pack_uninstall_plan_changed":
      "The uninstall plan changed. Review the new plan to confirm again.",
    "settings.plugins.packUninstallPreservedShared":
      "{{member}} (used by another pack) and its Skills will be preserved",
    "settings.plugins.packUninstallPreservedMissing":
      "{{member}} (already missing) will not be deleted",
    "settings.plugins.packUninstallPreservedUnreadable":
      "{{member}} (currently unreadable) will not be deleted",
    "settings.plugins.packUninstallPreservedUnsupported":
      "{{member}} (requires a compatible Desktop version) will not be deleted",
    "settings.plugins.packUninstallHooks": "Hook cleanup",
    "settings.plugins.packUninstallHookDeinit":
      "{{member}}: confirming runs {{executable}} as the current user to clean up Agent configuration",
    "settings.plugins.packUninstallHookNoDeinit":
      "{{member}} declares no cleanup command. Its Agent configuration will remain",
    "settings.plugins.packUninstallForceRemove":
      "Also uninstall independently upgraded pack members",
    "settings.plugins.packUninstallRetainUpgradeData":
      "Keep configuration data for independently upgraded members",
    "settings.plugins.packUninstallPlanRetry": "Retry loading plan",
    "settings.plugins.packUninstallPartial":
      "Pack uninstall incomplete: {{member}} ({{code}})",
    "settings.plugins.packUninstallHookCleanupFailed":
      "Pack uninstalled, but some Hook cleanup failed",
    "settings.plugins.packUninstallHookCleanupDetails":
      "View Hook cleanup details",
    "settings.plugins.packUninstallHookManualCleanup":
      "Agent configuration may remain. Check it manually and restart the affected Agents.",
    "settings.plugins.packUninstallHookOutputTruncated": "Output truncated",
    "settings.plugins.packUninstallHookRestart":
      "Hook cleanup completed. Restart the affected Agents.",
    "settings.plugins.packMemberExpected": "up to date",
    "settings.plugins.packMemberVersionChanged": "changed to {{version}}",
    "settings.plugins.packMemberMissing": "missing",
    "settings.plugins.packInstallTitle": "Pack installed",
    "settings.plugins.packInstallFailedTitle": "Pack installation failed",
    "settings.plugins.packInstalledMembers": "Installed {{count}} members",
    "settings.plugins.packSkippedMembers": "Skipped {{count}} existing members",
    "settings.plugins.packFailedMember": "{{pluginId}} failed to install",
    "settings.plugins.packRollbackFailedMember":
      "Rollback failed for {{pluginId}}; it remains installed",
    "settings.plugins.packUninstallTitle": "Uninstall pack",
    "settings.plugins.packUninstallDescription":
      "Based on the ownership journal, uninstalling handles each member as follows:",
    "settings.plugins.packUninstallRemoved": "Will be removed",
    "settings.plugins.packUninstallPreserved": "Will be preserved",
    "settings.plugins.packUninstallPreservedPreExisting":
      "{{member}} (not installed by this pack) and its Skills will be preserved",
    "settings.plugins.packUninstallPreservedVersionChanged":
      "{{member}} (independently changed) and its Skills will be preserved",
    "settings.plugins.packUninstallAlreadyMissing":
      "The following members are already missing",
    "settings.plugins.packUninstallConfirm": "Uninstall",
    "settings.plugins.packUninstallPlanLoading": "Calculating uninstall scope…",
    "settings.plugins.packUninstallPlanPaused":
      "Waiting for the network to reconnect before recalculating the uninstall scope.",
    "settings.plugins.packUninstallPlanFailed":
      "Unable to load the pack uninstall plan.",
    "settings.plugins.packUninstallSuccess": "Pack uninstalled",
    "settings.plugins.packUninstallRetry":
      "Pack uninstall failed. Some members may already have been removed. Resolve the failure and confirm uninstall again to continue.",
    "errors.marketplace_s3_credentials_required":
      "Enter an Access Key ID and Secret Access Key to enable S3 signed retrieval.",
    "errors.marketplace_artifact_retrieval_field_invalid":
      "The artifact retrieval field {{field}} is invalid. Correct it and try again.",
    "errors.plugin_configuration_declaration_invalid":
      "The plugin configuration declaration is invalid.",
    "errors.plugin_configuration_not_declared":
      "This plugin does not declare configuration.",
    "errors.configuration_revision_conflict":
      "Configuration changed elsewhere. Reload before saving.",
    "errors.plugin_configuration_declaration_changed":
      "The plugin configuration declaration changed. Reload it.",
    "errors.configuration_load_failed":
      "Plugin configuration data could not be read or written.",
    "errors.plugin_configuration_validation":
      "One or more configuration values are invalid.",
    "errors.plugin_configuration_recovery_not_required":
      "Configuration recovery is not required.",
    "settings.plugins.title": "Plugins",
    "settings.plugins.description":
      "Use Ora agents inside your everyday tools.",
    "settings.plugins.search": "Search plugins",
    "settings.plugins.installed": "Installed",
    "settings.plugins.noneInstalled": "No plugins installed yet.",
    "settings.plugins.sourcePluginNotFound":
      "Source plugin not found; it may have been uninstalled or removed.",
    "settings.plugins.configuration.configure": "Configure",
    "settings.plugins.configuration.back": "Back to Installed",
    "settings.plugins.configuration.description":
      "This host-rendered configuration is shared across workspaces after saving.",
    "settings.plugins.configuration.needsConfiguration": "Needs Configuration",
    "settings.plugins.configuration.unavailableBadge":
      "Configuration unavailable",
    "settings.plugins.invalidDeclaration": "Invalid configuration declaration",
    "settings.plugins.mcpOnDemand": "Connects on demand",
    "settings.plugins.mcpHealth.healthy": "Host completed the handshake",
    "settings.plugins.mcpHealth.healthyHint":
      "A successful probe only means the Host can handshake and list tools right now; it does not mean this MCP is in effect inside a session.",
    "settings.plugins.mcpHealth.unhealthy":
      "The Host cannot reach it right now: {{reason}}",
    "settings.plugins.mcpHealth.notProbed": "Not probed yet",
    "settings.plugins.mcpHealth.contextMissing":
      "Needs a session workspace directory",
    "settings.plugins.mcpHealth.contextMissingHint":
      "Open a session to probe against that session's workspace directory.",
    "settings.plugins.mcpHealth.reDetect": "Re-detect",
    "settings.plugins.mcpHealth.reDetecting": "Detecting",
    "settings.plugins.mcpHealth.probeFailed": "Re-detection failed",
    "settings.plugins.mcpHealth.code.mcpSpawnFailed":
      "The MCP process could not start",
    "settings.plugins.mcpHealth.code.mcpExitedPrematurely":
      "The process exited before the handshake finished",
    "settings.plugins.mcpHealth.code.mcpHandshakeFailed":
      "The handshake failed",
    "settings.plugins.mcpHealth.code.mcpProbeTimeout": "The probe timed out",
    "settings.plugins.mcpHealth.code.mcpToolsUnavailable":
      "Tools could not be listed",
    "settings.plugins.mcpHealth.code.mcpHttpUnreachable":
      "The HTTP endpoint is unreachable",
    "settings.plugins.mcpHealth.code.mcpHttpUnauthorized":
      "HTTP authentication failed",
    "settings.plugins.mcpHealth.code.mcpHttpServerError":
      "The HTTP endpoint returned an error",
    "settings.plugins.configuration.default": "Default",
    "settings.plugins.configuration.notSet": "Not set",
    "settings.plugins.configuration.skillRestart":
      "Restart Ora Desktop after saving or resetting configuration. Variables are visible to all Agents.",
    "settings.plugins.configuration.configuredSecret":
      "Configured; enter a new value to replace",
    "settings.plugins.configuration.useDefault": "Use default",
    "settings.plugins.configuration.on": "On",
    "settings.plugins.configuration.off": "Off",
    "settings.plugins.configuration.resetField": "Reset field",
    "settings.plugins.configuration.save": "Save",
    "settings.plugins.configuration.saved": "Saved",
    "settings.plugins.configuration.saveFailed": "Failed to save configuration",
    "settings.plugins.configuration.resetAll": "Reset All",
    "settings.plugins.configuration.resetTitle": "Reset all configuration?",
    "settings.plugins.configuration.resetDescription":
      "All explicit overrides will be removed. Declaration defaults remain effective.",
    "settings.plugins.configuration.unsavedTitle":
      "Save configuration changes?",
    "settings.plugins.configuration.unsavedDescription":
      "Choose Save, Discard, or Cancel before leaving.",
    "settings.plugins.configuration.discard": "Discard",
    "settings.plugins.configuration.unavailable":
      "Configuration data cannot be read. Recovery backs up the damaged file before resetting overrides.",
    "settings.plugins.configuration.recover": "Back up and recover",
    "settings.plugins.configuration.reload": "Reload",
    "settings.plugins.configuration.reloadRequired":
      "Configuration changed elsewhere. Reload keeps this draft and uses the latest configuration as the save baseline.",
    "settings.plugins.configuration.recoverTitle":
      "Back up damaged configuration and recover?",
    "settings.plugins.configuration.storedValueInvalid":
      "The saved value is incompatible with the current declaration. Save a replacement or reset this field.",
    "settings.plugins.scan": "Scan",
    "settings.plugins.scanInstalled": "Scan installed plugins",
    "settings.plugins.scanFailed": "Failed to scan installed plugins.",
    "settings.plugins.marketLoadFailed":
      "Failed to load the plugin marketplace.",
    "settings.plugins.marketLoading": "Loading plugin marketplace…",
    "settings.plugins.retryPackList": "Retry loading packs",
    "settings.plugins.retryStatus": "Retry",
    "settings.plugins.packLoadFailed": "Failed to load installed packs.",
    "settings.plugins.syncMarketplace": "Sync plugin marketplace",
    "settings.plugins.syncingMarketplace": "Syncing…",
    "settings.plugins.syncFailed": "Failed to sync the plugin marketplace.",
    "settings.plugins.back": "Back",
    "settings.plugins.sources": "Sources",
    "settings.plugins.sourcesDescription":
      "Plugins with the same name from different sources are listed separately. Installs and updates use the source of the selected entry.",
    "settings.plugins.sourceUrl": "Git URL",
    "settings.plugins.sourceUseProxy": "Use proxy",
    "settings.plugins.sourceBranch": "Branch",
    "settings.plugins.artifactRetrieval": "Plugin package retrieval",
    "settings.plugins.artifactRetrievalDirectHttps": "Direct HTTPS",
    "settings.plugins.artifactRetrievalS3SigV4": "S3 SigV4",
    "settings.plugins.s3Endpoint": "S3 endpoint",
    "settings.plugins.s3Bucket": "Bucket",
    "settings.plugins.s3Region": "Region",
    "settings.plugins.s3AccessKeyId": "Access Key ID",
    "settings.plugins.s3SecretAccessKey": "Secret Access Key",
    "settings.plugins.s3CredentialsPreserved":
      "Credentials are never displayed. Leave both fields blank to keep them, or fill both to replace them.",
    "settings.plugins.addSource": "Add source",
    "settings.plugins.addSourceDescription":
      "Enter the marketplace repository's HTTPS Git URL and branch. Packages download over HTTPS unless you choose S3 SigV4 here.",
    "settings.plugins.sourceUrlRequired": "Enter a Git URL.",
    "settings.plugins.sourceBranchRequired": "Enter a branch name.",
    "settings.plugins.s3CredentialsRequired":
      "A new source requires both credentials. They stay on this machine and are never shown again.",
    "settings.plugins.s3FieldsRequired":
      "Enter the S3 endpoint, bucket, region, and both credentials.",
    "settings.plugins.editSource": "Edit",
    "settings.plugins.editSourceDescription":
      "Change this marketplace source's Git URL or tracked branch. Pointing at a different repository detaches installed plugins from their listing.",
    "settings.plugins.savingSource": "Saving",
    "settings.plugins.enableSource": "Enable",
    "settings.plugins.disableSource": "Disable",
    "settings.plugins.sourceEnabled": "Enabled marketplace source.",
    "settings.plugins.sourceDisabled": "Disabled marketplace source.",
    "settings.plugins.sourceUpdated": "Updated marketplace source.",
    "settings.plugins.sourceUpdateFailed":
      "Failed to update marketplace source.",
    "settings.plugins.deleteSource": "Delete",
    "settings.plugins.emptySources": "No marketplace sources configured.",
    "settings.plugins.sourceAdded": "Added marketplace source.",
    "settings.plugins.sourceAddFailed": "Failed to add marketplace source.",
    "settings.plugins.sourceRemoved": "Removed marketplace source.",
    "settings.plugins.sourceRemoveFailed":
      "Failed to remove marketplace source.",
    "settings.plugins.neverSynced": "Never synced",
    "settings.plugins.lastSynced": "Last synced: {{time}}",
    "settings.plugins.syncFailures.title_one":
      "{{count}} marketplace source failed to sync",
    "settings.plugins.syncFailures.title_other":
      "{{count}} marketplace sources failed to sync",
    "settings.plugins.syncFailures.description":
      "These sources could not be refreshed. Any listings from them are kept from their last successful sync:",
    "settings.plugins.syncFailures.entry": "{{url}} ({{message}})",
    "settings.plugins.syncing": "Syncing?",
    "settings.plugins.viewAll": "View all",
    "settings.plugins.viewAllInstalled_one": "View all {{count}} plugin",
    "settings.plugins.viewAllInstalled_other": "View all {{count}} plugins",
    "settings.plugins.public": "Public",
    "settings.plugins.personal": "Personal",
    "settings.plugins.filter": "Filter by category",
    "settings.plugins.featured": "Featured",
    "settings.plugins.more": "More plugins",
    "settings.plugins.showMore_one": "View {{names}} and {{count}} other",
    "settings.plugins.showMore_other": "View {{names}} and {{count}} others",
    "settings.plugins.showLess": "Show less",
    "settings.plugins.empty": "No matching plugins.",
    "settings.plugins.viewReadme": "View {{title}} README",
    "settings.plugins.readmeLoading": "Loading README…",
    "settings.plugins.readmeEmpty": "This plugin does not ship a README.",
    "settings.plugins.readmeFailed": "Failed to load the README.",
    "settings.plugins.sourceMarketplace": "Source marketplace",
    "settings.plugins.sourceMarketplaceOfficial": "Ora official marketplace",
    "settings.plugins.copySourceMarketplaceUrl": "Copy source marketplace URL",
    "settings.plugins.sourceMarketplaceCopied":
      "Copied the source marketplace URL",
    "settings.plugins.sourceMarketplaceCopyFailed":
      "Failed to copy the source marketplace URL",
    "settings.plugins.install": "Install",
    "settings.plugins.checkingInstall": "Checking installation status",
    "settings.plugins.installUnknown": "Installation status unavailable",
    "settings.plugins.packAttention": "Check pack members",
    "settings.plugins.packUpdateAvailable": "Update available",
    "settings.plugins.packUpdateHint":
      "Install new members available for this device",
    "settings.plugins.reinstallPack": "Reinstall pack",
    "settings.plugins.update": "Update",
    "settings.plugins.updating": "Updating",
    "settings.plugins.updateFailed": "Update failed",
    "settings.plugins.start": "Start",
    "settings.plugins.starting": "Starting",
    "settings.plugins.stop": "Stop",
    "settings.plugins.startFailed": "Start failed",
    "settings.plugins.stopFailed": "Stop failed",
    "settings.plugins.logLevel": "Log level",
    "settings.plugins.logLevel.trace": "Trace",
    "settings.plugins.logLevel.debug": "Debug",
    "settings.plugins.logLevel.info": "Info",
    "settings.plugins.logLevel.warn": "Warn",
    "settings.plugins.logLevel.error": "Error",
    "settings.plugins.logLevelUpdateFailed":
      "The plugin log level could not be saved.",
    "settings.plugins.downloadLog": "Download log",
    "settings.plugins.noLogs": "No logs yet. Try again after using the plugin.",
    "settings.plugins.readFailed":
      "Could not read the log. Check that the plugin is installed and its log is readable.",
    "settings.plugins.destinationBusy":
      "This file is being written. Try again later or choose another name.",
    "settings.plugins.saveFailed":
      "Could not save the log. Choose another location or check write permissions and free space.",
    "settings.plugins.logDownloaded": "The plugin log was downloaded.",
    "settings.plugins.fileDialogOpen":
      "A file dialog is already open. Finish or cancel it first.",
    "settings.plugins.logDownloadFailed":
      "Could not download the plugin log. Try again later.",
    "settings.plugins.uninstall": "Uninstall",
    "settings.plugins.uninstallTitle": "Uninstall {{name}}?",
    "settings.plugins.uninstallDescription":
      "The plugin process will stop before installed code is removed.",
    "settings.plugins.deleteConfigurationData":
      "Also delete configuration data (recommended)",
    "settings.plugins.uninstallDependencyChecking":
      "Checking workflows that use the assets being removed…",
    "settings.plugins.uninstallDependencyUnknown":
      "Unable to read the workflows or asset catalog, so the removal impact can’t be confirmed right now. Continuing skips this check.",
    "settings.plugins.uninstallDependencyTitle_one":
      "{{count}} workflow depends on the assets being removed",
    "settings.plugins.uninstallDependencyTitle_other":
      "{{count}} workflows depend on the assets being removed",
    "settings.plugins.uninstallDependencyDescription":
      "Removing these assets leaves workflows with missing dependencies. A missing Agent causes session creation to fail at its node. Missing enabled MCP or Skill bindings prevent the run from starting.",
    "settings.plugins.removalDetails": "Removal impact details",
    "settings.plugins.activeRunImpactTitle":
      "Active runs depend on these assets",
    "settings.plugins.activeRunImpactDescription":
      "Removing an Agent or MCP may interrupt executing nodes. Missing Agents, MCPs or Skills may cause later nodes to fail. Wait for the runs to finish or cancel them first.",
    "settings.plugins.activeRunImpactUnknown":
      "The impact on some active runs could not be confirmed. Continue with care.",
    "settings.plugins.uninstallDependencyUnreadable_one":
      "The graph of {{count}} workflow could not be read, so its references are unconfirmed.",
    "settings.plugins.uninstallDependencyUnreadable_other":
      "The graphs of {{count}} workflows could not be read, so their references are unconfirmed.",
    "settings.plugins.uninstallImportedChecking":
      "Checking workflows imported from this plugin…",
    "settings.plugins.uninstallImportedTitle_one":
      "{{count}} imported workflow will be kept",
    "settings.plugins.uninstallImportedTitle_other":
      "{{count}} imported workflows will be kept",
    "settings.plugins.uninstallImportedDescription":
      "Uninstalling only removes the plugin package. These workflows stay in your library and can still be edited and run.",
    "settings.plugins.uninstallImportedUnknown":
      "The workflow library could not be read. Uninstalling now skips the list check and keeps all imported workflows.",
    "settings.plugins.hook.confirmTitle":
      "Run the program bundled with {{name}}?",
    "settings.plugins.hook.executionDisclosure":
      "This plugin executes a program from its package, which can read or modify your files and your Agent configuration. The program runs with your account's permissions, outside Ora's plugin sandbox; confirming is what authorizes this run.",
    "settings.plugins.hook.confirmInstall": "Install and run",
    "settings.plugins.hook.confirmUpdate": "Update and run",
    "settings.plugins.hook.removalDisclosure":
      "Uninstalling runs the tool's declared teardown command (such as deinit) first, so the tool can remove what it wrote. When the tool declares none, whatever it wrote stays in your Agent configuration.",
    "settings.plugins.hook.notInitialized": "Not initialized this session",
    "settings.plugins.hook.initialized": "Initialized this session",
    "settings.plugins.hook.initializeFailed": "Initialization failed",
    "settings.plugins.hook.initialize": "Initialize",
    "settings.plugins.hook.restartHint":
      "A successful initialization only means the command ran; restart the Agent or start a new session for it to take effect.",
    "settings.plugins.hook.outputTruncated": "(output truncated)",
    "settings.plugins.installing": "Installing",
    "settings.plugins.downloadProgress": "Plugin download progress",
    "settings.plugins.cancel": "Cancel",
    "settings.plugins.installFailed": "Install failed",
    "settings.plugins.defaultInstalled":
      "Automatically installed {{identifier}}.",
    "settings.plugins.installSuccess": "Plugin installed.",
    "settings.plugins.installSuccessDocumentsNotImported":
      "Plugin installed, but its workflows were not imported.",
    "settings.plugins.packInstallDocumentsNotImported":
      "Pack installed, but its workflows were not imported.",
    "settings.plugins.uninstallFailed": "Uninstall failed",
    "settings.plugins.import": "Import plugin",
    "settings.plugins.importSuccess": "Plugin imported.",
    "settings.plugins.importFailed": "Import failed",
    "settings.plugins.importReportTitle": "Workflow import result",
    "settings.plugins.importReportImported": "Imported {{count}} workflow(s).",
    "settings.plugins.importReportChecking":
      "Checking the plugins these workflows use…",
    "settings.plugins.importReportCheckFailed":
      "Unable to read the installed plugins or Skills, so the workflows’ dependencies can’t be checked right now.",
    "settings.plugins.importReportMissingTitle":
      "{{count}} enabled dependencies are not ready.",
    "settings.plugins.importReportMissing":
      "The workflows are imported. Before starting, install missing dependencies, fix unavailable Skills, select a source for ambiguous Skills in the editor, or check disk access and retry read-failed Skills.",
    "settings.plugins.importReportUnavailable":
      "{{count}} MCP plugins are installed but unavailable. Launch is unaffected, but nodes using them will fail when reached. Check their status or configuration.",
    "settings.plugins.importReportReady":
      "Every referenced plugin ({{count}}) is installed, so the imported workflows can run right away.",
    "settings.plugins.importReportNoReferences":
      "The imported workflows have no enabled MCP or Skill dependencies.",
    "settings.plugins.importReportUnchecked":
      "The graph of {{count}} workflow(s) could not be read, so the dependency result below only covers the workflows that could be read.",
    "settings.plugins.importReportUnreadable":
      "Unable to read the graph of “{{name}}”, so its plugins can’t be checked right now.",
    "settings.plugins.importReportRefusedTitle":
      "{{count}} document(s) were not imported",
    "settings.plugins.importReportSkippedTitle":
      "{{count}} document(s) not imported",
    "settings.plugins.importReportConflict":
      'Shares its name with the existing workflow "{{name}}"',
    "settings.plugins.importReportConflictKnown":
      'Shares its name with the existing workflow "{{name}}" (still unresolved)',
    "settings.plugins.importReportConflictRecovery":
      'Rename or delete that workflow, then choose "Retry importing the missing documents" on the plugin card.',
    "settings.plugins.importReportPackConflictRecovery":
      'Rename or delete that workflow, then choose "Retry importing the missing documents" on the installed plugin card for {{pluginId}}.',
    "settings.plugins.importReportOpenInstalledCard": "Open installed card",
    "settings.plugins.importReportOpenInstalledCardFor":
      "Open installed card for {{pluginId}}",
    "settings.plugins.importReportClose": "Close",
    "settings.plugins.localNewer":
      "The installed version ({{installed}}) is newer than the marketplace version ({{market}}).",
    "settings.plugins.updateSuccess": "Plugin updated.",
    "settings.plugins.updateSuccessDocumentsNotImported":
      "Plugin updated, but its workflows were not imported.",
    "settings.plugins.retryWorkflowImport":
      "Retry importing the missing documents",
    "settings.plugins.retryWorkflowImportDone":
      "Retried the workflow document import.",
    "settings.plugins.retryWorkflowImportDocumentsNotImported":
      "Some workflow documents are still not imported.",
    "settings.plugins.retryWorkflowImportFailed":
      "Failed to retry the document import",
    "settings.plugins.workflowDocumentsImported":
      "Imported {{count}} workflow document(s)",
    "settings.plugins.workflowDocumentsProcessed":
      "{{count}} already have a copy and stay unchanged",
    "settings.plugins.workflowDocumentsDeleted":
      "{{count}} copy(ies) deleted; uninstall and reinstall to restore",
    "settings.plugins.workflowDocumentsSkippedMemberDeleted":
      "{{count}} skipped member copy(ies) deleted; uninstall and reinstall the corresponding member to restore",
    "settings.plugins.workflowDocumentDeletedCopy":
      "The copy was deleted; uninstall and reinstall to restore it",
    "settings.plugins.workflowDocumentSkippedMemberDeletedCopy":
      "The copy was deleted; uninstall and reinstall the corresponding member to restore it",
    "settings.plugins.packSkippedMemberWorkflowDeleted":
      "Workflow copies of skipped members were deleted; uninstall and reinstall the corresponding members to restore them",
    "settings.plugins.workflowDocumentsConflicts":
      "{{count}} not imported because of a name conflict; retry from the plugin card",
    "settings.plugins.workflowDocumentsKnownConflicts":
      "{{count}} still not imported because of a name conflict; retry from the plugin card",
    "settings.plugins.workflowDocumentsFailed":
      "{{count}} document(s) failed to import",
    "settings.plugins.pathSelectionError": "Unable to select a plugin file.",
    "settings.plugins.uninstalling": "Uninstalling",
    "settings.plugins.runtimeFailing": "Runtime failed",
    "settings.plugins.viewDetails": "View details",
    "settings.plugins.openMenu": "Open the {{name}} menu",
    "settings.plugins.prompt.opencode.1":
      "Run a coding task with {{name}} in the terminal",
    "settings.plugins.prompt.opencode.2":
      "Have {{name}} review this code change",
    "settings.plugins.prompt.opencode.3": "Hand this coding task to {{name}}",
    "settings.plugins.prompt.nga.1": "Invoke {{name}} in the current project",
    "settings.plugins.prompt.nga.2": "Have {{name}} review this change",
    "settings.plugins.prompt.nga.3": "Finish this coding task with {{name}}",
    "settings.plugins.prompt.codeagentcli.1": "Call {{name}} on this task",
    "settings.plugins.prompt.codeagentcli.2":
      "Have {{name}} review this change",
    "settings.plugins.prompt.codeagentcli.3":
      "Finish this general coding task with {{name}}",
    "settings.plugins.prompt.claude.1": "Call {{name}} in this session",
    "settings.plugins.prompt.claude.2":
      "Have {{name}} review this change with a subagent",
    "settings.plugins.prompt.claude.3":
      "Finish this task with a {{name}} skill",
    "settings.plugins.prompt.codex.1": "Call {{name}} in this session",
    "settings.plugins.prompt.codex.2":
      "Have {{name}} do a code review of this change",
    "settings.plugins.prompt.codex.3": "Finish this coding task with {{name}}",
    "settings.plugins.prompt.rtk.1":
      "Compress this terminal command's output with {{name}}",
    "settings.plugins.prompt.rtk.2":
      "Have {{name}} trim this command-line log before I read it",
    "settings.plugins.prompt.rtk.3":
      "Cut this session's token usage with {{name}}",
    "settings.plugins.prompt.github.1": "Check this PR's status with {{name}}",
    "settings.plugins.prompt.github.2":
      "Open a PR for this change with {{name}}",
    "settings.plugins.prompt.github.3":
      "Track CI and release status with {{name}}",
    "settings.plugins.prompt.devtools.1":
      "Open the page and take a screenshot with {{name}}",
    "settings.plugins.prompt.devtools.2":
      "Inspect network requests with {{name}}",
    "settings.plugins.prompt.devtools.3":
      "Analyze this page's performance with {{name}}",
    "settings.plugins.prompt.analytics.1":
      "Ask {{name}} a product data question",
    "settings.plugins.prompt.analytics.2":
      "Have {{name}} assess this change's impact",
    "settings.plugins.prompt.analytics.3":
      "Generate a data report with {{name}}",
    "settings.plugins.prompt.figma.1": "Read this design file with {{name}}",
    "settings.plugins.prompt.figma.2":
      "Check this change against the {{name}} design",
    "settings.plugins.prompt.figma.3": "Export component specs with {{name}}",
    "settings.plugins.prompt.linear.1": "Look up related issues with {{name}}",
    "settings.plugins.prompt.linear.2":
      "Link this change to its {{name}} issue",
    "settings.plugins.prompt.linear.3": "Update this task's status in {{name}}",
    "settings.plugins.prompt.notion.1": "Search related docs with {{name}}",
    "settings.plugins.prompt.notion.2":
      "Write notes on this change in {{name}}",
    "settings.plugins.prompt.notion.3":
      "Update the team knowledge base with {{name}}",
    "settings.plugins.prompt.slack.1":
      "Check related discussion in a {{name}} channel",
    "settings.plugins.prompt.slack.2":
      "Notify the team about this change via {{name}}",
    "settings.plugins.prompt.slack.3": "Send a deployment notice with {{name}}",
    "settings.plugins.prompt.postgres.1": "Query this table with {{name}}",
    "settings.plugins.prompt.postgres.2":
      "Inspect the schema touched by this change with {{name}}",
    "settings.plugins.prompt.postgres.3": "Run a data validation with {{name}}",
    "settings.plugins.prompt.docker.1": "Build this image with {{name}}",
    "settings.plugins.prompt.docker.2": "Check container status with {{name}}",
    "settings.plugins.prompt.docker.3":
      "Restart the affected service container with {{name}}",
    "settings.plugins.prompt.sentry.1":
      "Check recent production errors with {{name}}",
    "settings.plugins.prompt.sentry.2":
      "Trace the error related to this change with {{name}}",
    "settings.plugins.prompt.sentry.3":
      "Generate an error trend report with {{name}}",
    "settings.plugins.prompt.playwright.1":
      "Run end-to-end tests with {{name}}",
    "settings.plugins.prompt.playwright.2":
      "Replay this failing test case with {{name}}",
    "settings.plugins.prompt.playwright.3":
      "Add test coverage for this page with {{name}}",
    "settings.plugins.prompt.jira.1":
      "Check this sprint's progress in {{name}}",
    "settings.plugins.prompt.jira.2": "Link this change to its {{name}} bug",
    "settings.plugins.prompt.jira.3": "Update this story's status in {{name}}",
    "settings.plugins.prompt.runbooks.1":
      "Look up the deploy procedure in {{name}}",
    "settings.plugins.prompt.runbooks.2": "Check this change against {{name}}",
    "settings.plugins.prompt.runbooks.3":
      "Get troubleshooting steps from {{name}}",
    "settings.plugins.prompt.deploybot.1": "Trigger a deploy with {{name}}",
    "settings.plugins.prompt.deploybot.2":
      "Have {{name}} check if this change is ready to ship",
    "settings.plugins.prompt.deploybot.3": "Track release status with {{name}}",
    "settings.plugins.prompt.tokens.1":
      "Read the current theme tokens with {{name}}",
    "settings.plugins.prompt.tokens.2":
      "Check this change uses the right tokens with {{name}}",
    "settings.plugins.prompt.tokens.3":
      "Update this component's style tokens with {{name}}",
    "settings.plugins.overview":
      "{{summary}}. {{name}} is maintained by {{publisher}} and, once installed, can be called from any agent session without leaving the workspace.",
    "settings.plugins.skills": "Skills",
    "settings.plugins.skillSummary": "The toolset contributed by {{name}}.",
    "settings.plugins.details": "Details",
    "settings.plugins.feature1":
      "Call the tools and commands {{name}} contributes directly from an agent session.",
    "settings.plugins.feature2":
      "Tool calls follow the current permission and execution policy, asking for confirmation when required.",
    "settings.plugins.feature3":
      "Reusable across worktree tasks, so it does not need reconfiguring per project.",
    "settings.plugins.feature4":
      "Every call is recorded on the session timeline for review and auditing.",
    "settings.plugins.info": "Info",
    "settings.plugins.identifier": "Identifier",
    "settings.plugins.version": "Version",
    "settings.plugins.lastUpdated": "Last updated",
    "settings.plugins.size": "Size",
    "settings.plugins.publisher": "Publisher",
    "settings.plugins.category": "Category",
    "settings.plugins.capabilities": "Capabilities",
    "settings.plugins.listSeparator": ", ",
    "settings.plugins.repository": "Repository",
    "settings.plugins.issues": "Issues",
    "settings.plugins.license": "License",
    "settings.plugins.marketplace": "Marketplace",
    "settings.plugins.category.coding": "Coding",
    "settings.plugins.category.devtools": "Developer tools",
    "settings.plugins.category.productivity": "Productivity",
    "settings.plugins.category.data": "Data",
    "settings.plugins.category.design": "Design",
    "settings.plugins.capability.interactive": "Interactive",
    "settings.plugins.capability.write": "Write",
    "settings.plugins.capability.read": "Read",
    "settings.plugins.capability.terminal": "Terminal",
    "settings.plugins.capability.network": "Network",
    "settings.plugins.catalog.rtk":
      "CLI proxy that cuts LLM token usage 60-90% on common dev commands",
    "settings.plugins.catalog.github": "Triage PRs, issues, and CI",
    "settings.plugins.catalog.devtools":
      "Debug pages, network, and performance",
    "settings.plugins.catalog.analytics":
      "Answer product and business questions",
    "settings.plugins.catalog.figma": "Read design files and component specs",
    "settings.plugins.catalog.linear": "Query and update engineering issues",
    "settings.plugins.catalog.notion":
      "Search and edit the team knowledge base",
    "settings.plugins.catalog.slack":
      "Read channel messages and send notifications",
    "settings.plugins.catalog.postgres": "Query databases and inspect schemas",
    "settings.plugins.catalog.docker": "Build images and manage containers",
    "settings.plugins.catalog.sentry":
      "Track production errors and stack traces",
    "settings.plugins.catalog.playwright":
      "Run end-to-end tests and replay failures",
    "settings.plugins.catalog.jira": "Sync stories, bugs, and sprint progress",
    "settings.plugins.catalog.runbooks": "Look up the team's internal runbooks",
    "settings.plugins.catalog.deploybot":
      "Trigger deploys and follow release status",
    "settings.plugins.catalog.tokens": "Read and update design tokens",
  },
} as const;
