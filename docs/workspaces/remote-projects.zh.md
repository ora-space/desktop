# 服务器上的项目

[English](remote-projects.md) | 中文

SSH 项目的文件和命令都在服务器上，Agent 进程和模型调用留在本机。本文说明 Workspace 怎样决定操作在哪里进行。

## 操作在哪里进行

位置是 Workspace 的属性，每次都从保存的位置读取。客户端请求和 Agent 的输出都改变不了它。

| 位置 | 项目文件和命令 | Agent 进程的目录 |
|---|---|---|
| 本机 | 项目目录 | 同一个目录 |
| SSH | 服务器上的目录 | 本机上一个单独的目录 |

SSH 位置只保存连接编号和服务器上的绝对路径。服务器的名称和地址属于连接。`ora-domain` 的 `RemotePath` 在所有系统上都按 Linux 规则处理：区分大小写，总以 `/` 开头，从不转成本机路径类型。

两列不同，所以有两种目录查询：

- `resolve_workspace_cwd` 和 `resolve_project_cwd` 返回本机的**项目**目录。对服务器 Workspace 返回 `workspace_location_unsupported`。文件、Git 评审、工作流和 worktree 都经过它们，因此不会误用某个本机目录。
- `WorkspaceDirectory::session_directory` 返回 **Agent** 运行的目录，并说明项目是否就在那里。只有 Agent 运行时使用它。

连不上服务器就是错误，任何操作都不会退回本机。

## Agent 的目录

每个服务器 Workspace 在应用数据目录的 `remote-agent-directories` 下有一个目录。它创建时是空的，在 Workspace 存在期间路径不变，因为有些 Agent 按启动目录保存自己的会话。它不是沙箱，也不是项目。把 Workspace 目录当作参数的 MCP 插件不会提供给这些会话，见 [会话 MCP](../agents/session-mcp.zh.md#构建快照)。

## 访问服务器

`WorkspaceApi::execution` 返回 `WorkspaceExecution`：`Local` 带路径，`Remote` 带连接编号和项目根目录。两种都能处理的代码对它做匹配。远程操作经过 `RemoteExecutor` trait，由 Workspace 层定义，连接层实现。实现不登录、不弹窗、不使用本机文件，并在服务器上解析符号链接后确认路径仍在项目内。
