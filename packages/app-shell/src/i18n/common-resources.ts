// Pure translation data: safe to compose without importing feature implementation.
export const commonTranslations = {
  "zh-CN": {
    "errors.internal_error":
      "内部错误。请提供请求编号 {{requestId}} 以便排查。",
    "errors.invalid_request": "请求内容无效。",
    "errors.resource_in_use": "资源正在使用中，暂时无法删除。",
    "errors.effect_target_not_found": "要恢复的 Agent 技能同步对象不存在。",
    "errors.effect_target_not_recoverable":
      "外部状态与同步记录不一致，无法自动恢复。请检查工作区目录后重试。",
    "errors.scheduled_task_conflict":
      "该定时任务刚被其他窗口修改，请刷新后重试。",
    "errors.open_location_failed": "无法使用 {{target}} 打开所选位置。",
    "errors.desktop_update_release_replaced":
      "要安装的版本已被更新的版本替换，请查看新版本后再安装。",
    "errors.desktop_update_no_pending_update":
      "确认的版本已不能安装，请查看当前的更新状态。",
    "errors.diagnostic_export_destination_protected":
      "无法保存到 Ora 内部目录，请换一个保存位置重试。",
    "errors.diagnostic_export_destination_busy":
      "另一个导出任务正在写入该文件，请等待其完成或更换保存位置。",
    "errors.diagnostic_export_in_progress":
      "已有诊断导出正在进行，请等待当前导出完成。",
    "errors.diagnostic_export_destination_unavailable":
      "所选保存位置不可用，请检查目标文件夹后重试。",
    "errors.diagnostic_export_permission_denied":
      "没有该目录的写入权限，请更换保存位置或检查权限。",
    "errors.diagnostic_export_storage_full":
      "磁盘空间不足，请清理空间或换到其他磁盘后重试。",
    "errors.diagnostic_export_session_unavailable":
      "当前会话不可导出，可能已被删除或无效。",
    "errors.unknown": "发生未知错误。请提供请求编号 {{requestId}} 以便排查。",
    "errors.exportLogs": "前往导出日志",
    "errors.logsExported": "日志包已导出。",
    "errors.diagnosticsExported": "诊断包已导出。",
    "errors.diagnosticsExporting":
      "正在打包诊断文件，日志较大时可能需要一些时间…",
    "errors.diagnosticsShowInFolder": "在文件夹中显示",
    "errors.diagnosticsRevealFailed":
      "无法在文件夹中显示该文件，请按导出路径手动打开。",
    "errors.diagnosticsExportFailed": "导出失败，请稍后重试。",
    "errors.transport.tauri_invoke_failure": "桌面命令调用失败。",
    "errors.transport.malformed_response": "Ora 返回了无法识别的响应。",
    "errors.transport.stream_queue_overflow":
      "对话数据流同步中断，请点击重试重新加载。",
    "errors.transport.stream_already_consumed": "该数据流已被读取。",
    "errors.transport.cancelled": "操作已取消。",
    "common.cancel": "取消",
    "common.saving": "保存中…",
    "common.creating": "创建中…",
    "common.delete": "删除",
    "common.edit": "编辑",
    "common.settings": "设置",
    "common.skipToContent": "跳到主要内容",
    "common.browse": "浏览…",
    "common.running": "运行中",
    "common.stopped": "已停止",
    "common.stop": "停止生成",
    "common.retry": "重试",
    "appEvents.connecting": "正在连接应用…",
    "common.save": "保存",
    "window.controls": "窗口控制",
    "window.minimize": "最小化",
    "window.maximize": "最大化",
    "window.restore": "向下还原",
    "window.close": "关闭窗口",
  },
  "en-US": {
    "errors.internal_error":
      "An internal error occurred. Provide request ID {{requestId}} for support.",
    "errors.invalid_request": "The request is invalid.",
    "errors.resource_in_use":
      "The resource is currently in use and cannot be deleted.",
    "errors.effect_target_not_found":
      "The agent Skill sync target to recover does not exist.",
    "errors.effect_target_not_recoverable":
      "External state no longer matches the sync journal, so it cannot be recovered automatically. Check the workspace directory and try again.",
    "errors.scheduled_task_conflict":
      "This scheduled task was just modified elsewhere. Refresh and try again.",
    "errors.open_location_failed":
      "Could not open the selected location with {{target}}.",
    "errors.desktop_update_release_replaced":
      "A newer release replaced the one you confirmed. Review it before installing.",
    "errors.desktop_update_no_pending_update":
      "The release you confirmed can no longer be installed. Check the current update status.",
    "errors.diagnostic_export_destination_protected":
      "Cannot save inside Ora's internal directories. Choose a different folder and try again.",
    "errors.diagnostic_export_destination_busy":
      "Another export is already writing to this file. Wait for it to finish or choose another save location.",
    "errors.diagnostic_export_in_progress":
      "Another diagnostic export is already running. Wait for it to finish.",
    "errors.diagnostic_export_destination_unavailable":
      "The selected save location is unavailable. Check the target folder and try again.",
    "errors.diagnostic_export_permission_denied":
      "No write permission for the selected folder. Choose another location or check permissions.",
    "errors.diagnostic_export_storage_full":
      "Not enough disk space. Free up space or choose another drive and try again.",
    "errors.diagnostic_export_session_unavailable":
      "This session cannot be exported because it is missing or invalid.",
    "errors.unknown":
      "An unknown error occurred. Provide request ID {{requestId}} for support.",
    "errors.exportLogs": "Go to log export",
    "errors.logsExported": "Log package exported.",
    "errors.diagnosticsExported": "Diagnostic package exported.",
    "errors.diagnosticsExporting":
      "Packaging diagnostic files… Large logs may take a moment.",
    "errors.diagnosticsShowInFolder": "Show in folder",
    "errors.diagnosticsRevealFailed":
      "Could not show the exported file in your file manager.",
    "errors.diagnosticsExportFailed": "Could not export. Try again later.",
    "errors.transport.tauri_invoke_failure": "The Desktop command failed.",
    "errors.transport.malformed_response":
      "Ora returned an unrecognized response.",
    "errors.transport.stream_queue_overflow":
      "The stream sync was interrupted. Retry to reload.",
    "errors.transport.stream_already_consumed":
      "This stream has already been consumed.",
    "errors.transport.cancelled": "The operation was cancelled.",
    "common.cancel": "Cancel",
    "common.saving": "Saving...",
    "common.creating": "Creating...",
    "common.delete": "Delete",
    "common.edit": "Edit",
    "common.settings": "Settings",
    "common.skipToContent": "Skip to main content",
    "common.browse": "Browse…",
    "common.running": "Running",
    "common.stopped": "Stopped",
    "common.stop": "Stop generating",
    "common.retry": "Retry",
    "appEvents.connecting": "Connecting to the application…",
    "common.save": "Save",
    "window.controls": "Window controls",
    "window.minimize": "Minimize",
    "window.maximize": "Maximize",
    "window.restore": "Restore down",
    "window.close": "Close window",
  },
} as const;
