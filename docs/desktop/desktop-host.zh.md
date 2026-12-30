# Desktop 宿主

[English](desktop-host.md) | 中文

`apps/desktop/src-tauri`（`ora-desktop`）是原生 Tauri 宿主。它启动共享的 `ora-backend::Backend`，向前端暴露命令，拥有原生窗口和对话框，并适配操作系统能力：交给文件管理器、在系统浏览器中打开 URL、插件 surface webview 和自更新。它不拥有领域持久化或 Agent 语义，这些都在 backend 和契约 crate 中。crate 内部细节见 [`apps/desktop/src-tauri/README.md`](../../apps/desktop/src-tauri/README.md)。

## 启动

1. `--help`/`-h` 和 `--version`/`-V` 在打开任何窗口、数据库或插件运行时之前打印并退出。其他参数都是正常的图形启动。
2. 数据根目录在设置了 `ORA_DATA_DIR` 时取它的值（相对值按 cwd 解析），否则取 Tauri 为标识符 `space.ora.desktop` 提供的 `app_data_dir`。
3. Desktop 在数据根目录上以不等待的方式获取独占的 `instance.lock`，并持有到进程退出；进程退出或崩溃时由操作系统释放。第二次启动会把焦点交给已有窗口并退出，不打开数据库，退出原因写到 stdout 或父控制台。假定没有其他存活进程的启动工作，例如工作流的启动扫尾，只在持有锁之后才运行。
4. 初始化日志（见[日志](../core/logging.zh.md)），然后启动 `ora-reaper` sidecar，再打开 Backend：SQLite 启动、Skill 存储协调、插件发现、Agent supervisor 和工作流运行恢复。

## 进程清理

`ora-reaper` 是用同一份源码构建的 sidecar。生产环境 `TokioProcessSpawner` 创建的每个进程都会通过私有的父进程存活管道登记到它。正常关闭时先释放进程所有者，再让 reaper 强制结束残留进程，最多等待五秒确认清理。如果 Desktop 在确认前退出或崩溃，独立 reaper 会继续清理并持有代次锁，直到已登记的进程树停稳。新实例可以开始普通工作，旧代次锁仍存在时拒绝破坏性工作树操作。进程树在 Unix 上是进程组，在 Windows 上是 Job Object。见 [`crates/process/README.md`](../../crates/process/README.md)。

## 命令层

命令实现按领域放在 `apps/desktop/src-tauri/src/commands/` 下。Desktop 在 `bindings.rs` 和 `bindings/` 里拥有构建期的 binding 目录：每个 unary binding 指明一个逻辑操作、它的 Rust handler 和显式的 Webview 权限；流操作指明领域启动 handler，复用共享的 `stream_contract`/`cancel_contract_stream`。`task export-contracts` 把这个目录与逻辑操作目录合并，生成私有的 TypeScript 映射、带类型的流路由、`app_commands.rs` 和权限文件；普通 Tauri 构建使用已提交的产物，从不运行 `xtask`。见[前端契约](../core/frontend-contracts.zh.md)。

访问权限按 Webview label 通过 `capabilities/` 授予：

| Label              | 可以调用                                                              |
| ------------------ | --------------------------------------------------------------------- |
| `main`             | 所有已注册的命令                                                      |
| `plugin-webview:*` | 只有 `plugin_webview_invoke`，见 [Surface](../plugins/surfaces.zh.md) |
| `remote-webview:*` | 什么都不能：没有任何 capability 针对这个 label，页面没有 Tauri IPC    |

`build.rs` 会把注册表和 `permissions/main-commands.toml` 对照检查，因此注册过的命令不可能绕开 ACL。

### 请求执行

一个共享的包装函数分配规范 request id，打开请求 span，调用领域方法，把 backend 错误投影成 `{ code, params, requestId }`，并最多记录一条完成事件。命令调用的是窄的 Backend 领域句柄（`backend.workspaces()`、`backend.plugins()`、`backend.sessions()`、`backend.workflow_runs()`、`backend.settings()` 等），而不是根上的转发方法；这些句柄自己负责并发、锁和提交后的工作，所以 Desktop 从不自己编排某个领域的状态转换。阻塞的领域工作在阻塞执行器上运行。

异步执行器（`run_async_backend`）接收的每个领域调用都是已经装箱的 future。Tauri 在主线程上的 WebView IPC 回调里构造每个异步命令的 future，这个栈本来就小，而且已经被占用了一部分；很深的领域 future（marketplace 安装链单态化后有几百 KB）会在运行时轮询它之前就把栈撑爆。装箱让命令 future 只有一个指针大小，Desktop 的测试还对插件传输命令设置了明确的 future 大小预算。

流的处理见[流与取消](../core/streams.zh.md)。

### 原生命令

除了生成的契约命令，Desktop 还注册了一些没有 SDK 操作的原生命令：

| 命令                                                                          | 用途                                                                                                                                                                                                                                                                                                                                                              |
| ----------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `stream_contract`、`cancel_contract_stream`                                   | 共享的流传输                                                                                                                                                                                                                                                                                                                                                      |
| `get_worktree_root`、`set_worktree_root`                                      | 新任务 worktree 的创建位置                                                                                                                                                                                                                                                                                                                                        |
| `resolve_task_cwd`、`resolve_workspace_cwd`                                   | 任务或 Workspace 当前的工作目录                                                                                                                                                                                                                                                                                                                                   |
| `chat_document`                                                               | 主窗口在用户右键后检查文件类型。另存为使用原生对话框，重名时须更换目标。复制内容需本机确认，限 1 MiB 以内的 UTF-8 文本。外部打开后，链接仍挂载时重新聚焦会检测文件大小和修改时间变化，只提示用户让 Agent 重读，不自动发送。                                                                                                                                       |
| `open_location`                                                               | 在系统文件管理器中定位路径（`explorer /select,`、`open -R`），而不是用默认编辑器打开；目录以文件夹窗口打开。Windows 聊天链接交给外部应用时（含相对引用）拒绝网络盘、UNC、重解析点和目录穿越。文档入口用系统关联打开常用文档和图片，用资源管理器打开目录，其他文件（含 HTML）仅定位。工作区工具栏、文件树与导出定位仍支持共享路径和联接。VS Code 需安装 Code.exe。 |
| `open_external_url`                                                           | 在系统浏览器中打开 `http(s)`/`mailto` URL；其他 scheme 返回 `InvalidRequest`                                                                                                                                                                                                                                                                                      |
| `write_workflow_export`、`read_workflow_import`                               | 工作流文件的导出和导入                                                                                                                                                                                                                                                                                                                                            |
| `export_logs`、`export_session_diagnostics`                                   | 把 Ora 与插件已保留的全部日志（以及一个会话的原始历史）打成 ZIP，写到保存对话框选定的位置；同一时间只允许一次导出，原子发布，只读取白名单内的来源；失败经 `RequestLifecycle` 记录宿主日志（不记录目标绝对路径）并返回类型化契约错误码（`diagnostic_export_*`）                                                                                                    |
| `download_plugin_log`                                                         | 把单个插件的日志复制到保存对话框选定的位置                                                                                                                                                                                                                                                                                                                        |
| `surface_*`、`plugin_webview_invoke`                                          | 插件 surface，见 [Surface](../plugins/surfaces.zh.md)                                                                                                                                                                                                                                                                                                             |
| `is_new_installation`                                                         | 数据库是否由本次启动新建，见[更新日志](../development/release-notes.zh.md#展示)                                                                                                                                                                                                                                                                                   |
| `get_desktop_update_status`、`check_desktop_update`、`install_desktop_update` | 见 [Desktop 更新](#desktop-更新)                                                                                                                                                                                                                                                                                                                                  |

## 持久化路径

| 数据                                 | 位置                                         |
| ------------------------------------ | -------------------------------------------- |
| SQLite 数据库（包括 `user_config`）  | `<数据根目录>/ora.sqlite3`                   |
| `0025` 迁移前 SQLite 升级备份        | `<数据根目录>/ora.sqlite3.pre-0025.bak`      |
| 日志                                 | `<数据根目录>/logs/ora.log`                  |
| 会话历史                             | `<数据根目录>/sessions/`                     |
| 定时运行产物                         | `<数据根目录>/scheduled-artifacts/<run id>/` |
| Skill 包                             | `<数据根目录>/atoms/skills/`                 |
| 实例锁                               | `<数据根目录>/instance.lock`                 |
| 插件、marketplace 源、插件数据和日志 | `~/.ora/plugins/`                            |
| 默认 worktree 根目录                 | `~/.ora/worktrees`                           |
| 已下载的更新包                       | `~/.ora/cache/desktop-updates/v2/`           |
| 本机编号（只用于内部更新 server）    | `~/.ora/install-id`                          |

worktree 根目录是非敏感配置，在 设置 → 数据与隐私 中选择，必须是一个已存在目录的绝对路径。它只是创建目标：新值只影响之后开始的任务创建，已有的 worktree 从不移动，也从不根据它重新拼路径，见[任务与 worktree](../workspaces/tasks-and-worktrees.zh.md)。

设置了 `ORA_DATA_DIR` 时，数据库里相对的项目和 Workspace 位置按数据根目录的父目录解析（在 `task run:desktop` 下就是仓库根目录），而不是进程 cwd，因为 `tauri dev` 是在 `apps/desktop/src-tauri` 里启动的。

## Desktop 更新

发布产物只覆盖 Windows（NSIS 安装包）和 Linux（AppImage 和 `deb`）。Ora Desktop 不再支持 macOS：v0.6.0 是最后一个 macOS 版本，更新清单里没有 macOS 条目，所以 macOS 上的安装停留在 v0.6.0。

公开的发布构建检查已签名的静态清单 `https://github.com/ora-space/desktop/releases/latest/download/latest.json`；内部构建只检查打包时写入的那一个地址（见[内部包](../development/releasing.zh.md#内部包)）。每次检查都使用用户配置的代理。Tauri 更新器选择当前操作系统和架构并校验签名；Desktop 服务把通过校验的包存入按身份寻址的缓存，所以早先进程下载过的包可以复用（会先用配置的公钥重新校验），无需再次下载。开发构建保留这些命令供测试使用，但不注册任何网络任务。

每台安装大约每小时检查一次，各自错开时间，这样客户端既不会在同一秒来查，发版后也不会同时开始下载：

| 时机                                                       | 下一次检查             |
| ---------------------------------------------------------- | ---------------------- |
| 启动                                                       | 1～5 分钟后            |
| 任何一次检查结束（定时的、手动的、排队后的再查，成败都算） | 从结束算起 48～72 分钟 |
| 检查结束时被请等待下载名额                                 | server 给的再查时间    |
| 休眠或断网醒来，发现已经过了该查的时间                     | 0～5 分钟后            |

每次都重新抽随机数，同一刻开机的电脑几轮之后就各自错开。因此定时检查之间至少隔 48 分钟，有四种例外：启动后的第一次检查、醒来后的补查、手动检查、排队后的再查（它们结束时同样重新计时）。下一次检查的时间按墙上时钟记录、每分钟比对一次，因为 Windows 休眠时单调计时可能停走。检查失败不缩短间隔：server 恢复后各台按自己的节奏回来。已经是 `Ready` 的包照样每小时检查，以便发现更新的版本。

内部更新 server 可以控制下载人数，免得几百台客户端同时把存储挤满。公开构建不做这些：它的地址里没有 `{{install_id}}`，所以不发送本机编号；公开清单没有凭证字段，所以也不领凭证。

- 地址里可以写 `{{install_id}}`，Desktop 每次检查前把它换成本机编号；`{{target}}`、`{{arch}}`、`{{current_version}}` 由更新器填写。本机编号是第一次需要时生成的随机 UUID，存在 `~/.ora/install-id`。它和账号无关，重装 Desktop 不变；只删掉这一个文件就能重置，下次检查会生成新的，不用重启 Desktop。地址里没有这个占位符的构建不会生成它；这样的地址拿到要求凭证的 manifest 时，检查失败。
- 清单里写了 `"download": {"ticket": true}` 时，Desktop 在真正要下载之前先领凭证，复用缓存时不领。凭证资源和清单资源并列：取第一个配置的地址，去掉查询参数，把路径最后一段 `latest` 换成 `tickets`（`https://ora.example.com/api/v2/desktop-updates/latest?…` 对应 `…/desktop-updates/tickets`）。Desktop 不自己拼路径；Cloud 只在域名根上提供这些接口。路径不以 `/latest` 结尾时，领凭证这一步失败，这次检查也随之失败。Desktop 提交本机编号、版本和平台。手动检查也同样要领凭证。领凭证和交回请求与查清单使用同一套代理策略。
- 这类清单里安装包的 `url` 指向更新 server，server 核对凭证后重定向到一个短时有效的对象存储链接；更新器像下载任何包一样跟随重定向。没有有效凭证时 server 拒绝下载。
- 领到凭证就下载，下完向 `<tickets>/<ticket>/report` 交回 `result`、`bytes`、`durationMs`（下载和验签用时，不含写盘），失败时再带一个 `error` 短词（`timeout`、`network`、`http_<状态码>`、`signature`）。交回尽力而为，失败重试一次。下载进行中凭证过期，也照常下完、照常交回。交回后凭证就用掉了，再下载要领新的。
- 被请等待时，Desktop 发布 `Queued` 状态并带上再查的时间，在 server 给的 `retryAfter` 乘以 0.9～1.1 的随机数（限制在 30 秒到 6 小时）后再查。在此之前不做每小时的检查；再查时仍被请等待，就改到新的再查时间，否则恢复每小时一次。这不等于「没有更新」：已经 `Ready` 的包仍然是 `Ready`，照常可以安装。设置侧栏显示「排队中，约 N 分钟后再试」；排队不保证先后，再试时可能仍要等待。
- 领凭证的请求出错算这次检查失败，等下一次定时检查；Desktop 从不绕过凭证直接下载。server 刚换了版本时回答的 `409 version_not_active` 也算失败，下一次定时检查会拿到新版本。

- 已下载的包在后续检查失败时仍可安装；只有在没有任何可安装的包时才报告 `Failed`。`Failed` 写明失败的是检查还是安装（安装时带版本），外壳据此写标题。设置侧栏和更新日志页显示失败，更新日志页还显示原因、安装失败的提示，并可以重试。
- 确认后的安装有两种失败：平台安装器拒绝了包时，版本恢复为 `Ready`，包保留，用户可以重试，外壳根据被拒绝的命令提示失败；包在交给安装器前的最后一次校验没有通过时，包被删除，`Failed` 写明是安装失败。
- 确认之后、安装开始之前，后台检查把版本换成了另一个时，宿主以公开的 `Conflict` 错误 `desktop_update_release_replaced` 拒绝这次确认，日志记 WARN。新版本已经是 `Ready`，所以外壳不提示失败。宿主答复上一次确认之前，外壳不接受第二次确认。
- 安装请求会先等正在进行的检查、下载或安装结束；等完之后同一版本仍是 `Ready` 就照常安装。只有那时已没有 `Ready` 的版本——检查撤回了版本或丢弃了包、或前一次安装已经结束——宿主才以公开的 `Conflict` 错误 `desktop_update_no_pending_update` 拒绝这次确认，日志记 WARN。外壳不提示失败，以宿主已发布的状态为准。
- Linux 发布的是 AppImage，所以 `deb`/`rpm` 安装或裸可执行文件会在下载之前就报告 `ManualUpdate` 及原因，外壳会指向发布页而不是提供安装按钮。
- `Ready` 和 `ManualUpdate` 带有清单里的更新日志，见[更新日志](../development/release-notes.zh.md#更新之前)。
- 更新器公钥在 `apps/desktop/src-tauri/tauri.conf.json` 中；发布构建需要 GitHub Actions secret `TAURI_SIGNING_PRIVATE_KEY` 中对应的私钥。

状态变化以 `desktop-update-status-changed` 发出。生命周期、缓存布局和不变量见 [`src/update/README.md`](../../apps/desktop/src-tauri/src/update/README.md)。

## Cloud 连接

Desktop 可以登录一个自建的 Cloud 服务器，以企业账号身份调用它的 API；没有连接、未登录或服务器连不上时，本地的会话、Agent 和工作区照常可用。整件事由宿主里的一个协调器（`src/cloud_connection/`）拥有：服务器地址、登录事务、令牌和状态都在这里，主 webview 只能经五个命令（`cloudConnection.get` / `setServer` / `startLogin` / `cancelLogin` / `logout`）和 `cloud-connection-changed` 事件看到服务器地址、账号显示名和状态，插件 webview 两者都拿不到。

- **地址**：在 设置 → Cloud 连接 中填写，规范化为一个 origin（`https://host[:port]`，主机小写、去掉默认端口；只填主机名时补 `https://`）。路径、查询串和 fragment（例如从浏览器整条复制来的链接）会被去掉；带用户名或密码的拒绝；只有本机地址（`127.0.0.0/8`、`::1`、`localhost`）可以用 http。地址不是秘密，存在 `user_config.cloud_server`；清空时写入空值而不是删掉这一项，所以“清空了”和“从没设置过”能区分开。改地址或清空会取消进行中的登录，删除旧令牌并请旧服务器吊销它；`setServer` 的回答说明旧服务器是否确认，没确认时面板和退出登录一样提示“服务器没有确认吊销”。
- **构建期默认地址**：编译时设了 `ORA_DEFAULT_CLOUD_SERVER` 的构建，在地址从没设置过时使用它（先规范化）：启动时写入 `user_config.cloud_server`，之后就是一个普通的已保存地址，所以默认值不同的新版本不会把已有的安装改连到别的 origin。值无效或写不进配置时忽略并记日志。它不会自己登录。源码里不写任何部署的地址，公开 CI 也不设这个变量，所以公开的构建产物和 Release 不带地址；只有内部发行构建会设。
- **登录**（RFC 8252）：宿主在 `127.0.0.1` 的系统分配端口上监听 `/callback`，生成 `state` 和 PKCE verifier，用系统浏览器打开 `<服务器>/desktop/authorize`，带上回环回调地址、`state` 和 S256 challenge。服务器页面要求已有网页会话、由人点「允许」后，浏览器带着一次性授权码回到回环地址。回环要等换令牌有了结果（最多 10 秒）才回答这次请求，然后把浏览器重定向到 `<服务器>/desktop/authorize/done?result=signed-in` 或 `?result=failed`。每个被接受的连接由它自己的分离任务处理，不归监听所有，回答随不可取消的换令牌任务走，所以这期间登录被取消、超时、被新的登录替换、退出登录或改了服务器，已经连上的浏览器仍会被带到 `failed`，而不是看到连接被重置。超过 10 秒时浏览器收到一个本地静态页，不声称任何结果。在确认页点「取消」会带着 `error=access_denied` 回来，登录以“已取消”结束并重定向到 `?result=cancelled`；其他 `error` 或没有授权码时同样以“已取消”结束，重定向到 `?result=failed`。结果 URL 里只有 `result`。路径或 `state` 不对的请求返回 404，不结束事务。宿主用授权码、verifier 和同一个回调地址调 `POST /auth/desktop/token` 换到令牌。事务 5 分钟超时，可以取消，同时只有一个；成功、失败、取消、超时和退出都会关闭监听。
- **令牌**：只在宿主内存和操作系统的安全存储里，不进 SQLite、webview、日志或 URL。条目属于“操作系统用户 + 服务器 origin”：Linux 上是 Secret Service 条目（服务名 `space.ora.desktop.cloud`，账号是 origin）；Windows 上是凭据管理器的普通凭据，名为 `<origin>.space.ora.desktop.cloud`，以 `CRED_PERSIST_LOCAL_MACHINE` 写入，只留在这台电脑，不随漫游配置文件同步。条目只按“操作系统用户 + origin”区分，所以开发版（`task run:desktop` 设了自己的 `ORA_DATA_DIR`，本地配置与正式包各自独立）和正式包共用它：在开发版里对同一 origin 登录或退出，会覆盖或删除正式包的条目。按应用标识判断的单实例插件阻止两者同时运行。安全存储不可用时状态为 `storageUnavailable` 并说明原因，Cloud 功能关闭，不降级为明文；刚换到的令牌写不进安全存储时，尽力请服务器吊销它。
- **请求与失效**：带令牌的请求只发往保存的 origin，不跟随任何重定向，证书用平台校验器验证，代理按环境变量（`NO_PROXY` 与本机地址直连，并关闭 reqwest 自己读取代理环境变量），不用只作用于 marketplace 源的代理设置。只有 `401` 表示会话结束：状态改为 `needsSignIn` 并删除令牌，但只在这次回答结束的正是它所问的会话时才删，迟到的旧令牌 `401` 不会删掉新登录写入的条目；网络错误、超时、重定向和 5xx 只标为 `unreachable`，保留令牌。启动时和主窗口重新获得焦点时（至少间隔 60 秒）调一次 `GET /api/v1/me` 检查。
- **共用条目**：安全存储里的条目属于操作系统用户和 origin，所以同一 server 的其他本机客户端可以在 Desktop 运行时通过它登录或退出。未登录或处于 `needsSignIn` 时主窗口重新获得焦点，Desktop 会重新读一次条目（至少间隔 60 秒），读到令牌就采用并检查。删除被拒绝的令牌之前、把变化的显示名写回之前，也先重新读条目：里面已经是另一个令牌时，改用那个令牌并检查，条目保持另一个客户端写入的样子。
- **回到前台**：登录完成后恢复、显示并聚焦主窗口；系统不允许切到前台时（Windows 的前台规则、部分 Wayland 合成器），窗口请求用户注意，任务栏图标闪烁。
- **`ora://` 链接**：安装包注册 `ora` 协议（NSIS 和 deb；没有桌面集成的 AppImage 和 debug 构建不注册）。打开任何 `ora://` 链接都只是唤起主窗口：已在运行的实例经单实例插件把它当作第二次启动收到（插件会先把 Windows 的前台权限交给它），忽略路径和参数；没有实例在运行时就是一次普通启动。登录成功后，Cloud 结果页链接到 `ora://open`。
- **侧栏账号**：已登录时，侧栏的账号区显示 Ora 显示名和服务器主机名（连不上时显示“连不上 Cloud”），点击打开 设置 → Cloud 连接。未登录时显示 Git 名字和“未登录 Ora”，旁边有一个小的「登录」按钮：已保存地址时直接在浏览器里开始登录，没有地址时打开 设置 → Cloud 连接。登录过期时显示“Ora 登录已过期”和「重新登录」，登录失败时显示“登录未完成”（在浏览器里点取消不算失败），登录进行中提供「取消」。安全存储不可用时说明无法保存登录，不显示按钮。Cloud 连接面板里也显示 Git 身份，标为提交时使用的身份。头像是名字的第一个字。
- **登出**：先删除本机令牌，再调 `POST /auth/desktop/logout`；服务器连不上时仍然在本机退出，并提示服务器没有确认吊销。安全存储删不掉条目时仍然请服务器吊销，状态显示为 `storageUnavailable` 而不是未登录。

## 内置 sidecar

发布构建在可执行文件旁边打包 ripgrep 和 Deno，并在启动时解析它们；缺少其中一个时，Desktop 会在创建应用状态之前停止。debug 构建从 `PATH` 解析 `rg` 和 `deno`。sidecar 的下载和校验见 [Sidecar](../operations/sidecars.zh.md)。
