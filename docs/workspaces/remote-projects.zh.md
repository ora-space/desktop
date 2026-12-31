# 服务器上的项目

[English](remote-projects.md) | 中文

SSH 项目的文件和命令都在服务器上，Agent 进程和模型调用留在本机。本文说明 Workspace 怎样决定操作在哪里进行。

## 操作在哪里进行

位置是 Workspace 的属性，每次都从保存的位置读取。客户端请求和 Agent 的输出都改变不了它。

| 位置 | 项目文件和命令 | Agent 进程的目录     |
| ---- | -------------- | -------------------- |
| 本机 | 项目目录       | 同一个目录           |
| SSH  | 服务器上的目录 | 本机上一个单独的目录 |

SSH 位置只保存连接编号和服务器上的绝对路径。服务器的名称和地址属于连接。`ora-domain` 的 `RemotePath` 在所有系统上都按 Linux 规则处理：区分大小写，总以 `/` 开头，从不转成本机路径类型。

两列不同，所以有两种目录查询：

- `resolve_workspace_cwd` 和 `resolve_project_cwd` 返回本机的**项目**目录。对服务器 Workspace 返回 `workspace_location_unsupported`。文件、Git 评审、工作流和 worktree 都经过它们，因此不会误用某个本机目录。
- `WorkspaceDirectory::session_directory` 返回 **Agent** 运行的目录，并说明项目是否就在那里。只有 Agent 运行时使用它。

连不上服务器就是错误，任何操作都不会退回本机。

## Agent 的目录

每个服务器 Workspace 在应用数据目录的 `remote-agent-directories` 下有一个目录。它创建时是空的，在 Workspace 存在期间路径不变，因为有些 Agent 按启动目录保存自己的会话。它不是沙箱，也不是项目。把 Workspace 目录当作参数的 MCP 插件不会提供给这些会话，见 [会话 MCP](../agents/session-mcp.zh.md#构建快照)。

## 访问服务器

`WorkspaceApi::execution` 返回 `WorkspaceExecution`：`Local` 带路径，`Remote` 带连接编号和项目根目录。两种都能处理的代码对它做匹配。远程操作经过 `RemoteExecutor` trait，由 Workspace 层定义，连接层实现。实现不登录、不弹窗、不使用本机文件，并在服务器上解析符号链接后确认路径仍在项目内。

## Agent 的工具

Agent 只能通过 Ora 提供的工具操作服务器。它自带的工具仍然保留，作用于本机。见 [服务器项目的工具](../agents/remote-tools.zh.md)。

## 创建项目

`remoteProject` 接口列出服务器上的目录、查找项目并创建项目，全部走已经打开的连接。`RemoteProjects::create` 先在服务器上确认目录，
再写入项目，因此确认失败不留下任何东西。根目录不能作为项目，按服务器解析链接后的位置判断。列目录和查找都有数量上限，没有列全时会说明。

打开项目时界面调用 `openRemoteWorkspace`，只在“未连接”且不需要输入时开始连接。登录失败或需要登录时
保持原样，所以接连打开几个会话不会反复登录。读取文件从不连接，所以刷新面板不会撤销用户的断开操作。

删除项目时，Agent 的目录是空的就一起删除，否则保留，并在响应里给出位置。服务器上的文件从不删除。

## 不能做的事

Git 评审、worktree、工作流、定时任务、本机打开和写文件，后端都用 `workspace_location_unsupported` 拒绝，发生在连接服务器、运行 Git
或访问本机目录之前。界面隐藏这些入口；变更面板则说明原因。

本机打开的拒绝发生在解析 Workspace 目录时。打开命令本身只收到一个路径，不知道它属于哪个项目，所以界面一律通过
`openProjectPath` 打开项目里的路径，由它拒绝服务器上的路径。

## 读取文件

`commands/files.rs` 根据 `WorkspaceExecution` 分派：本机项目走原来的路径，服务器项目交给 `RemoteProjects`。面板和 `@` 因此用同一组
接口。与本机的区别：

- 只读，没有监听。打开项目、重新连上，或用户手动刷新时重新读取。
- 条目可以带 `problem`：没有权限、在项目目录之外，或不是可以打开的文件。这样的条目会显示，但不能打开。
- 一个目录最多列 5,000 项，`omitted` 说明少了多少；一次搜索最多返回 1,000 项。
- 匹配的行很长时只传回开头部分。在这部分里找不到关键词的位置时，搜索结果只定位到行，不高亮关键词。
- 过大的文件和不是文本的文件分别报告。
- 断线后，面板保留已经读到的内容，标明可能不是最新；`@` 说明不可用，也不列出任何文件。
- 聊天里的链接从收集一轮对话中的路径到打开文件，都区分只有大小写不同的路径；在本机，这样的路径算同一个文件。

## 界面

`features/remote-project` 负责创建流程、标题栏的机器标识、输入框里选择机器的菜单，以及连接状态提示。`useRemoteWorkspace` 把
Workspace 和它的连接合在一起，是判断“这个项目是否在服务器上”以及“它的连接是否已删除”的唯一入口。所有能走到添加服务器的地方都由
`SSH_CONNECTIONS_AVAILABLE` 控制，见 [SSH 连接](ssh-connections.zh.md)。
