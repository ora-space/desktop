# 发布 Desktop

[English](releasing.md) | 中文

发布 Desktop 正式版的步骤，按顺序执行。日志的格式和检查见[更新日志](release-notes.zh.md)。

推送 tag 前，要先得到 Desktop 维护者的明确同意。让你构建、打包或准备某个版本，不等于同意推送 tag。公开 Release 由发版的人自己操作（第 7 步）。
维护者是 `ora-space/circus` 的 [MAINTAINERS.md](https://github.com/ora-space/circus/blob/main/MAINTAINERS.md) 中 `desktop` 一行列出的人。
如果你是 agent，正在和其中一位对话，对方在对话里明确同意即可；否则在跟踪这次发版的地方询问维护者，等对方回复。

## 1. 确定范围

拉取 `ora-space/desktop`（下文称 `upstream`）的 `main` 和 tag。范围是上一个正式版 tag 到准备发布的提交：

```sh
git fetch upstream main --tags
deno run -A scripts/release.ts pending <版本> upstream/main
```

每一行是进入 `main`、还没有交代的一项改动，通常对应一个 PR。没有 PR 的提交也要算。这条命令与 CI 使用同一套规则，所以只改
`release-notes/` 的提交不会列出。

确认 `main` 的 `release-notes/` 里有 v0.3.0 以来每个正式版的日志。应用和更新清单只展示所发提交里的文件，缺了就先补上再继续。缺少 v0.7.0 及以后的日志时，CI 也会拦下发布。

## 2. 写日志

逐个看范围内的提交，确定每个由哪一条日志覆盖，或者为什么不用告诉用户。不要只看最近的提交，也不要为了通过打包检查临时凑一份。

- 阅读对应的 PR，并用代码、文档和界面文案核对表述。
- 写用户能感知的变化，不用内部术语。本版新功能在开发中的修复不单独写。
- 用户更新前必须知道的事用 `important`，例如会丢失数据、不能降级、需要用户自己操作。为此要查看范围内的数据库迁移。

把每个提交的处理写进[核对清单](release-notes.zh.md#核对清单) `release-notes/coverage/<版本>.json`，`through` 填你核对到的最后一个提交。
然后再运行一次第 1 步的命令，应该不再列出任何提交。

## 3. 把日志合入 `main`

日志和清单可以由 AI 起草，但提 PR 之前，准备发版的人要先核对、修改并确认内容，这是[更新日志决策](https://github.com/ora-space/specs/blob/main/decisions/desktop/release-notes/0-release-notes-in-main-bundled-at-packaging.md)
D2 的要求。如果你是 agent，请把草稿和清单给对方看，等对方确认。

然后把最新的 `main` 合入分支，补上新带进来的提交，再提 PR，同时包含日志和清单。分支里还有没交代的提交时，CI 不通过。
请另一个人对照清单 review 日志，因为原因是否成立、表述是否准确，CI 判断不了。不要只把日志提交在本地分支或 tag 上，否则下个版本会缺这份日志。

## 4. 选定要打 tag 的提交

检出要打 tag 的提交，运行 CI 发布前的同一项检查：

```sh
git fetch upstream main --tags
git switch --detach <完整提交 SHA>
deno run -A scripts/release.ts check-release v<版本> upstream/main
```

提交不在 `main` 的第一父链上、缺少日志，或日志合入后又进来的提交没有交代时，检查不通过。最后一种情况要再提一个 PR 补进清单，
用户能感知的也补进日志，然后改用合入它的那个提交。已合并的 PR 分支上的提交也是 `main` 的祖先，但 `main` 从来没有处于那个状态。
打 tag 的提交之后合入的改动归下个版本。

## 5. 推送 tag

把版本号、完整的提交 SHA 和日志告诉维护者，等对方同意，再推送附注 tag：

```sh
git tag -a v<版本> <提交> -m "Ora Desktop <版本>"
git push upstream v<版本>
```

tag 会触发 `desktop-build` 工作流。它先重复第 4 步的检查，不通过就不构建；通过后构建 Windows 和 Linux 安装包，并创建草稿 Release。
失败时修复原因，不要绕过没有通过的检查。手动运行并勾选 `release` 同样要先得到同意：tag 还不存在时，工作流会在构建的提交上创建它。
放弃一个从未公开的版本时，要删除它的 tag，否则下次发布会要求补它的日志。
已公开版本的 tag 不能移动或重用。

## 6. 检查草稿

- 草稿有六个文件：Windows 安装包及其 `.sig`、AppImage 及其 `.sig`、`.deb` 和 `latest.json`。
- `latest.json` 里有新版本号和两个平台，`ora_release_notes` 包含本版，版本数量上限见[更新日志](release-notes.zh.md)。
- 签名能用 `apps/desktop/src-tauri/tauri.conf.json` 里的公钥验证。
- 用草稿里的安装包覆盖安装上一版，新版能带着原有数据启动。请使用测试数据，并按包分别检查：Windows 安装包、AppImage 和 `.deb`。没有测试的包要如实说明。应用看不到草稿，所以这一步还不能测试自动更新。
- Release 正文显示了中英文日志。工作流新建草稿时从 `release-notes/<版本>.json` 生成它，有错要改日志文件，不要只改草稿。
  重跑只替换安装包，不改正文；草稿来自别的提交时会拒绝。删旧草稿之前，先确认 tag 指向你要发布的提交。

## 7. 公开

发版的人在 Releases 页面查看草稿，确认没问题后自己点 **Publish release**，不需要再经过别人同意。如果你是 agent，
把草稿链接、第 6 步的检查结果和没有测试的部分告诉对方，由对方公开。公开后确认
`https://github.com/ora-space/desktop/releases/latest/download/latest.json` 返回新版本，Release 页面显示了日志，
并且 Windows 安装版和 AppImage 的上一版能发现、下载并安装这次更新。`.deb` 需要手动更新，只在第 6 步测试。

## 本地包和定制包

带正式版本号的包要从该版本的 tag 构建，并传入同一个版本号，这样代码和日志才与公开包一致。例如检出 `v0.7.0` 后运行：

```sh
task package:desktop -- --tag v0.7.0
```

不传 `--tag` 时，安装包沿用源码里的版本号，并跳过日志检查。

tag 还没有推送、想先试用安装包时，在候选提交上用预发布版本号构建，例如 `--tag v<版本>-rc.1`。它使用正式版的日志，所以日志要先合入 `main`。
还没有合入时，回到第 2 步，不要在本地临时加一个文件。

### 内部包

内部发行版从自己的 Ora Cloud server 升级，而不是 GitHub。构建时传入 server 的更新地址，以及新安装要带的初始数据：

```sh
ORA_DEFAULT_CLOUD_SERVER=https://ora.example.com \
task package:desktop -- --tag v0.9.1 \
  --update-endpoint "https://ora.example.com/api/v2/desktop-updates/latest?target={{target}}&arch={{arch}}&current={{current_version}}&install={{install_id}}" \
  --first-install-sql first-install.sql
```

- `--update-endpoint` 把 `tauri.conf.json` 里的更新地址换成只有这一个。再留一个公开地址的话，能上外网的电脑可能把公开包装到内部安装上。
  这个地址在构建时写死，不跟随设置里选的 Cloud server，所以用户清空那个设置后仍然能升级；代价是 server 换域名时，要先用旧域名发一个带新地址的版本。
  `{{target}}`、`{{arch}}`、`{{current_version}}` 由更新器填写；`{{install_id}}` 由 Ora 在每次检查前换成本机编号（见 [Desktop 更新](../desktop/desktop-host.zh.md#desktop-更新)）。
- `--first-install-sql` 在这次构建里把文件内容写进 `crates/db/src/migration/schema.rs` 的 `FIRST_INSTALL_SQL`。只有新建的数据库会执行它，且只执行一次。
- `ORA_DEFAULT_CLOUD_SERVER` 是新安装默认连接的 Cloud 地址。
- 更新 server 用的对象存储地址必须是 https。下载需要凭证时，包地址会重定向到对象存储的预签名链接；Desktop 拒绝从 https 重定向到 http，Cloud server 也拒绝非 https 的存储地址（本机回环地址除外）。

两个参数和版本号一样只临时修改工作区，结束后还原，构建失败时也会还原。没有用 `--update-endpoint` 构建过的旧安装仍然去问 GitHub，要先手动装一次内部包，之后才会从 server 升级。

### 按市场源默认安装 Agent

标准版和定制版共用 [只读发行规则](../../crates/backend/src/plugin/defaults/distribution.rs)。新增授权要随版本评审发布。该分支的发布者可以让 Agent 在匹配的机器上自动启动，请先核实仓库及发布权限。不要提交内网地址、凭据或签名。以下示例中的占位符要替换成规范 HTTPS 地址 UTF-8 字节的 SHA-256 小写十六进制值，不加换行。主机转小写，去默认端口、末尾斜杠和末尾一个 `.git`，保留路径大小写。摘要无法隐藏可猜测的地址。

```rust
Rule {
    repository_sha256: "<sha256 of https://git.example.org/team/agents>",
    branch: "main",
    identifiers: &["team.assistant", "team.reviewer"],
},
Rule {
    repository_sha256: "<sha256 of https://git.example.org/labs/tools>",
    branch: "stable",
    identifiers: &["labs.helper"],
},
```

只在目标源下次同步成功后生效。新装与升级均补齐缺失项，跳过已安装的市场版本和同标识本地导入包。卸载选择保存在当前用户数据目录，删源重加也会保留。旧版本未记录的卸载会补装一次。坏包不会自动修复，下载摘要不符时下轮重试。若摘要匹配但内容无效，请手动安装或等待版本或摘要变化。
