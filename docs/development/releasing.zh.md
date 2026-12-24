# 发布 Desktop

[English](releasing.md) | 中文

发布 Desktop 正式版的步骤，按顺序执行。日志的格式和检查见[更新日志](release-notes.zh.md)。

推送 tag 和公开 Release 这两步，都要先得到 Desktop 维护者的明确同意。让你构建、打包或准备某个版本，不等于同意发布。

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

用 PR 提交 `release-notes/<版本>.json`，请另一个人对照清单 review。不要只把日志提交在本地分支或 tag 上，否则下个版本会缺这份日志。

## 4. 选定要打 tag 的提交

日志合入后，列出核对范围之后又进入 `main` 的改动。其中有用户能感知的，先再提一个 PR 补进日志。要打 tag 的提交必须在 `main` 上，
包含已合入的日志，并且它之前没有未核对的改动：

```sh
git merge-base --is-ancestor <提交> upstream/main
git show <提交>:release-notes/<版本>.json
```

两条命令都必须成功。这个提交之后合入的改动归下个版本。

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
- `latest.json` 里有新版本号和两个平台，`ora_release_notes` 里有本版和以前各版的日志。
- 签名能用 `apps/desktop/src-tauri/tauri.conf.json` 里的公钥验证。
- 上一版的安装能更新到新版，并带着原有数据启动。没有测试的平台要如实说明。

工作流不会填写 Release 正文。用 `release-notes/<版本>.json` 里的中英文日志填写。

## 7. 公开

报告检查结果和没有测试的部分，等维护者同意后再公开草稿。公开后确认
`https://github.com/ora-space/desktop/releases/latest/download/latest.json` 返回新版本，并且 Release 页面显示了日志。

## 本地包和定制包

带正式版本号的包要从该版本的 tag 构建，这样日志才和公开包一致。如果 `main` 上还没有这个版本的日志，回到第 2 步，不要在本地临时加一个文件。
