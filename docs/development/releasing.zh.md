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
git log --first-parent --oneline v<上一版>..upstream/main
```

每一行是进入 `main` 的一项改动，通常对应一个 PR。没有 PR 的提交也要算。

确认 `main` 的 `release-notes/` 里有 v0.3.0 以来每个正式版的日志。应用和更新清单只展示所发提交里的文件，缺了就先补上再继续。

## 2. 写日志

逐个看范围内的提交，确定每个由哪一条日志覆盖，或者为什么不用告诉用户。不要只看最近的提交，也不要为了通过打包检查临时凑一份。

- 阅读对应的 PR，并用代码、文档和界面文案核对表述。
- 写用户能感知的变化，不用内部术语。本版新功能在开发中的修复不单独写。
- 用户更新前必须知道的事用 `important`，例如会丢失数据、不能降级、需要用户自己操作。为此要查看范围内的数据库迁移。

把提交清单和每个提交的处理写在跟踪这次发版的地方，并在 PR 里附上链接。清单不写进日志文件，也不提交到仓库。

## 3. 把日志合入 `main`

日志和清单可以由 AI 起草，但提 PR 之前，准备发版的人要先核对、修改并确认内容，这是[更新日志决策](https://github.com/ora-space/specs/blob/main/decisions/desktop/release-notes/0-release-notes-in-main-bundled-at-packaging.md)
D2 的要求。如果你是 agent，请把草稿和清单给对方看，等对方确认。

然后用 PR 提交 `release-notes/<版本>.json`，请另一个人对照清单 review。不要只把日志提交在本地分支或 tag 上，否则下个版本会缺这份日志。

## 4. 选定要打 tag 的提交

日志合入后，列出核对范围之后又进入 `main` 的改动。其中有用户能感知的，先再提一个 PR 补进日志。要打 tag 的提交必须在 `main` 上，
包含已合入的日志，并且它之前没有未核对的改动：

```sh
git fetch upstream main
git rev-list --first-parent upstream/main | grep -Fx <完整提交 SHA>
git show <完整提交 SHA>:release-notes/<版本>.json
```

三条命令都必须成功。必须按第一父链检查：已合并的 PR 分支上的提交也是 `main` 的祖先，但 `main` 从来没有处于那个状态。这个提交之后合入的改动归下个版本。

## 5. 推送 tag

把版本号、完整的提交 SHA 和日志告诉维护者，等对方同意，再推送附注 tag：

```sh
git tag -a v<版本> <提交> -m "Ora Desktop <版本>"
git push upstream v<版本>
```

tag 会触发 `desktop-build` 工作流，构建 Windows 和 Linux 安装包，并创建草稿 Release。构建失败时修复原因，不要绕过没有通过的日志检查。
已公开版本的 tag 不能移动或重用。

## 6. 检查草稿

- 草稿有六个文件：Windows 安装包及其 `.sig`、AppImage 及其 `.sig`、`.deb` 和 `latest.json`。
- `latest.json` 里有新版本号和两个平台，`ora_release_notes` 包含本版，版本数量上限见[更新日志](release-notes.zh.md)。
- 签名能用 `apps/desktop/src-tauri/tauri.conf.json` 里的公钥验证。
- 用草稿里的安装包覆盖安装上一版，新版能带着原有数据启动。请使用测试数据，并按包分别检查：Windows 安装包、AppImage 和 `.deb`。没有测试的包要如实说明。应用看不到草稿，所以这一步还不能测试自动更新。

工作流不会填写 Release 正文。用 `release-notes/<版本>.json` 里的中英文日志填写。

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
