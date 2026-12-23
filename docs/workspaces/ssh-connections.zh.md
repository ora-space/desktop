# SSH 连接

[English](ssh-connections.md) | 中文

保存一个 SSH 连接后，Ora 可以登录到一台 Linux 服务器，并与服务器上的小程序 `ora-remote-helper` 保持一条数据流。Agent
仍在用户的电脑上运行。在能打开服务器上的项目之前，界面不提供添加服务器的入口（`SSH_CONNECTIONS_AVAILABLE`）。

## 代码在哪里

| 部分                                                | 负责什么                                                                 |
| --------------------------------------------------- | ------------------------------------------------------------------------ |
| `crates/remote`                                     | 启动系统的 `ssh`、登录、应答程序、准备服务器、一个连接的各种状态         |
| `crates/remote-protocol`、`apps/ora-remote-helper`  | 数据流上的消息，以及服务器上的程序                                       |
| `crates/backend/src/remote_connection`              | 连接列表、修改和删除的规则、等待回答的问题、界面看到的内容               |
| `crates/db` 的 `remote_connections` 表              | 地址、用户名、登录方式、确认过的主机密钥、是否保存了凭据；不保存凭据本身 |
| `apps/desktop/src-tauri/src/remote_connection`      | 系统的安全存储、内嵌的程序、退出时结束连接                               |
| `packages/app-shell/src/features/remote-connection` | 设置页和登录弹窗                                                         |

## 登录

- Ora 启动系统的 `ssh`，每个连接一个进程，从不读写用户的 `known_hosts`。用户的 SSH 配置照常生效，以下各项除外，由 Ora
  决定：用户名、指纹检查、登录方式和指定的私钥。配置了跳板机或代理命令时，在连接之前就拒绝。
- `ssh` 通过 `ora-askpass` 提问。Ora 把这个程序带在自己里面，启动时写到一个私有目录，每次登录前核对。它与 Ora 之间的通道
  只有当前用户能打开。密码和口令不会出现在命令行参数、环境变量或文件里。
- 第一次登录时显示指纹。确认过的主机密钥随连接保存；以后只要不同，就在发送密码之前结束登录，也没有“忽略”的办法。
- 密码，或指定私钥的口令，只在用户要求记住、并且登录成功之后，才写入安全存储。一旦被拒绝就永久停用，即使安全存储没有删掉
  它；下次启动时会再删一次。

## 状态

`Connection` 对外只有一个状态，所有界面看到的都一样。只有 `Connected` 时才能在服务器上工作。自动登录从不提问，需要输入时转为
`LoginRequired`。连上过的连接断开后不限次数地重连；从没连上的直接失败，由用户决定何时重试。因此打开项目
（`Connection::open`）只在 `Disconnected` 时才开始登录，在 `Failed` 和 `LoginRequired` 时什么都不做。如果连续三次发出保存的
密码后，服务器没说对错就断开，重连也会停止，转为 `Failed`（`PasswordUnjudged`），因为服务器可能会锁住账号。密码仍然保存着；
登录成功一次就重新计数。`LoginFailure` 和 `PreparationFailure` 说明是哪一步、什么原因，因此服务器上的问题不会被报成密码错误。

状态、等待回答的问题或保存的内容变化时，后端发布 `AppEvent::RemoteConnectionChanged`，界面随后重新读取列表。

## 修改和删除

- 新地址上的服务器出示了确认过的主机密钥，才保存新地址；否则保留原地址，原来连着的会连回去。
- 换了登录方式或私钥时，不再适用的凭据会删除。
- 还有项目或会话在用的连接不能删除。执行删除的事务会再查一次，并列出它们。

## 内嵌的程序

`task build:ssh-programs` 为当前系统构建 `ora-askpass`，为 x86_64 和 ARM64 的 Linux 构建 `ora-remote-helper`，再由桌面端的
构建脚本嵌入。`task run:desktop` 和打包都会执行它。没有这些程序时应用照常可用，但每次 SSH 登录都会说明缺少程序。

## 测试

`cargo test -p ora-remote` 用密码、密钥和带口令的密钥，登录测试进程里的服务器；在 Unix 上还会登录系统的 `sshd`。不需要
网络。缺少 `sshd` 时测试失败，不会悄悄跳过。
