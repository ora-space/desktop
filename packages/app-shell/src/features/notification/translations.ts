export const notificationTranslations = {
  "zh-CN": {
    "notification.view": "查看",
    "notification.chatFallbackTitle": "Ora 会话",
    "notification.turnCompleted": "会话已回复，等你继续",
    "notification.turnTruncated": "回复被截断",
    "notification.turnRefused": "模型拒绝了请求",
    "notification.turnFailed": "会话出错",
    "notification.workflowFallbackTitle": "工作流运行",
    "notification.nodeAwaitingInput": "节点「{{node}}」等待参与",
    "notification.nodeParkedAbnormally": "节点「{{node}}」需要处理",
    "notification.nodeAwaitingInputUnnamed": "有节点等待参与",
    "notification.nodeParkedAbnormallyUnnamed": "有节点需要处理",
    "notification.nodeTaskBlocked":
      "节点「{{node}}」的任务未通过判定，工作流已阻塞",
    "notification.nodeTaskBlockedUnnamed":
      "有节点的任务未通过判定，工作流已阻塞",
    "notification.runSucceeded": "运行已完成",
    "notification.runFailedAtNode": "节点「{{node}}」出错，运行已停止",
    "notification.runFailedAtNodeUnnamed": "有节点出错，运行已停止",
    "notification.runFailed": "运行失败",
  },
  "en-US": {
    "notification.view": "View",
    "notification.chatFallbackTitle": "Ora session",
    "notification.turnCompleted": "Replied, waiting for you",
    "notification.turnTruncated": "The reply was cut off",
    "notification.turnRefused": "The model refused the request",
    "notification.turnFailed": "The session ran into an error",
    "notification.workflowFallbackTitle": "Workflow run",
    "notification.nodeAwaitingInput": "Node “{{node}}” is waiting for you",
    "notification.nodeParkedAbnormally": "Node “{{node}}” needs attention",
    "notification.nodeAwaitingInputUnnamed": "A node is waiting for you",
    "notification.nodeParkedAbnormallyUnnamed": "A node needs attention",
    "notification.nodeTaskBlocked":
      "Node “{{node}}” did not pass its task verdict, blocking the workflow",
    "notification.nodeTaskBlockedUnnamed":
      "A task verdict blocked the workflow",
    "notification.runSucceeded": "The run finished",
    "notification.runFailedAtNode":
      "Node “{{node}}” failed and the run stopped",
    "notification.runFailedAtNodeUnnamed": "A node failed and the run stopped",
    "notification.runFailed": "The run failed",
  },
} as const;
