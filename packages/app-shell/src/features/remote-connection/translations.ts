// Pure translation data: safe to compose without importing feature implementation.
export const remoteConnectionTranslations = {
  "zh-CN": {
    "remote.title": "SSH 连接",
    "remote.description":
      "Agent 在你的电脑上运行，通过 SSH 在服务器上读写文件、执行命令。服务器不需要联网，也不用安装 Agent。",
    "remote.loading": "加载中",
    "remote.loadError": "无法读取 SSH 连接。",
    "remote.empty": "还没有添加服务器。",
    "remote.actionError": "操作没有完成：{{reason}}",

    "remote.add": "添加服务器",
    "remote.add.description":
      "填写登录方式后先测试连接，通过后保存。测试会在这台服务器上安装 Ora 需要的程序。",
    "remote.add.next": "下一步：选择目录",
    "remote.add.duplicate":
      "已经添加过同一地址和用户名的服务器：{{name}}。继续添加会得到另一个连接，和它互不影响。",
    "remote.add.invalid":
      "Ora 不能使用这些信息。请检查主机、用户名和私钥路径，私钥路径要写完整。",
    "remote.field.name": "名称",
    "remote.field.nameHint": "只用于显示。不填就用主机名。",
    "remote.field.host": "主机",
    "remote.field.hostHint": "域名、IP，或 ~/.ssh/config 里的别名。",
    "remote.field.port": "端口",
    "remote.field.portPlaceholder": "默认",
    "remote.field.portInvalid": "端口是 1 到 65535 之间的数字。",
    "remote.field.user": "用户名",
    "remote.field.login": "登录方式",
    "remote.field.keyPath": "私钥文件",
    "remote.field.sshProgram": "ssh 程序",
    "remote.field.sshProgramHint": "不填就用系统自带的 ssh。",
    "remote.advanced": "高级选项",

    "remote.login.password": "密码",
    "remote.login.automaticKey": "密钥（自动选择）",
    "remote.login.automaticKeyHint":
      "使用 SSH 配置、ssh-agent 或默认位置的密钥。密钥有口令时，Ora 不能记住它。",
    "remote.login.keyFile": "指定私钥文件",

    "remote.state.disconnected": "未连接",
    "remote.state.connecting": "连接中",
    "remote.state.awaitingInput": "等待输入",
    "remote.state.preparing": "正在准备服务器",
    "remote.state.connected": "已连接",
    "remote.state.reconnecting": "正在重连",
    "remote.state.loginRequired": "需要登录",
    "remote.state.failed": "连接失败",
    "remote.next.reconnecting": "Ora 正在自动重连，不用操作。",
    "remote.next.retry": "这是暂时的，可以点“重试”再连一次。",
    "remote.next.later": "这是暂时的，可以稍后重试。",

    "remote.action.connect": "连接",
    "remote.action.login": "登录",
    "remote.action.retry": "重试",
    "remote.action.disconnect": "断开",
    "remote.action.cancel": "取消连接",
    "remote.action.test": "测试连接",
    "remote.action.testing": "测试中…",
    "remote.action.more": "{{name}} 的更多操作",
    "remote.action.rename": "改名",
    "remote.action.changeAddress": "修改地址",
    "remote.action.changeLogin": "修改登录方式",
    "remote.action.forget": "清除已保存的密码",
    "remote.action.delete": "删除连接",
    "remote.testHint": "测试会真正登录，并在服务器上安装 Ora 需要的程序。",

    "remote.credentialSaved": "已记住密码或口令",
    "remote.notice.notRemembered":
      "已登录，但系统的安全存储没有保存成功，下次还要输入。",
    "remote.notice.notRemoved":
      "旧密码没有从系统的安全存储里删掉。Ora 不会再使用它，下次启动时会再删一次。",

    "remote.details": "详情",
    "remote.details.system": "系统",
    "remote.details.directory": "Ora 在服务器上使用的目录",
    "remote.details.dependents": "使用它的项目和会话",
    "remote.details.noDependents": "没有",
    "remote.details.dependentsError": "无法读取使用它的项目和会话。",
    "remote.details.loginOutput": "登录时服务器输出的文字",
    "remote.cleanup.endsProcesses": "这台服务器在断线后会终止命令。",
    "remote.cleanup.unknown": "无法确认断线后命令是否继续运行。",
    "remote.dependent.list": "在用这个连接的项目和会话",
    "remote.dependent.project": "项目",
    "remote.dependent.session": "会话",
    "remote.dependent.untitled": "未命名会话",

    "remote.step.checkConfig": "检查 SSH 配置",
    "remote.step.reach": "连上主机",
    "remote.step.hostKey": "确认指纹",
    "remote.step.login": "登录",
    "remote.step.checkSystem": "检查服务器系统",
    "remote.step.prepareHelper": "准备服务器上的程序",
    "remote.outcome.passed": "通过",
    "remote.outcome.failed": "失败",
    "remote.outcome.notReached": "没有执行",
    "remote.test.passed": "测试通过，连接已经可用。",

    "remote.reason.sshUnavailable":
      "没有找到可以使用的 ssh 程序。请先安装 OpenSSH，或在登录方式的高级选项里指定。",
    "remote.reason.configUnreadable":
      "ssh 不能读取你的 SSH 配置。请先改正 ~/.ssh/config。",
    "remote.reason.proxyConfigured":
      "你的 SSH 配置为这台服务器设置了跳板机或代理命令，Ora 目前不支持。",
    "remote.reason.askpassUnavailable":
      "Ora 自带的登录程序有问题，和密码、服务器无关。请重启 Ora；仍不行就重新安装。",
    "remote.reason.internal": "Ora 内部出错，没有连接。",
    "remote.reason.unknownHost": "找不到这台主机。请检查主机名。",
    "remote.reason.connectionRefused":
      "服务器拒绝了连接。请检查端口，以及服务器上的 SSH 是否在运行。",
    "remote.reason.connectionTimedOut": "连接超时。请检查地址、网络和防火墙。",
    "remote.reason.unreachable": "连不上这台服务器。",
    "remote.reason.interrupted": "连接中途断开了。",
    "remote.reason.hostKeyChanged":
      "服务器的指纹变了：可能是服务器重装过，也可能有人在冒充它。密码没有发送。如果确认是重装，请新建一个连接。",
    "remote.reason.hostKeyLost":
      "以前确认过的指纹记录丢失了，无法确认是不是原来的服务器。请新建一个连接。",
    "remote.reason.passwordRejected": "密码不对，请重新输入。",
    "remote.reason.passwordUnjudged":
      "服务器几次收到保存的密码后都直接断开，没有说密码对不对。为了不让账号被锁，Ora 停止了自动重连。保存的密码还在，可以手动再连一次。",
    "remote.reason.passphraseRejected": "私钥口令不对，请重新输入。",
    "remote.reason.answerRejected": "服务器没有接受刚才的回答，请重新登录。",
    "remote.reason.methodNotOffered":
      "服务器不接受你选的登录方式。请修改登录方式后重试。",
    "remote.reason.keyNotAccepted":
      "服务器不接受这个密钥。请换一个密钥，或先把公钥加到服务器上。",
    "remote.reason.keyNotFound": "找不到私钥文件。请检查路径。",
    "remote.reason.keyPermissions":
      "私钥文件的权限太宽，其他用户也能读取，ssh 拒绝使用。请改成只有自己能读。",
    "remote.reason.keyFormat": "ssh 不能识别这个私钥文件。",
    "remote.reason.furtherVerification":
      "服务器在密钥之外还要求其他验证，Ora 目前不支持。",
    "remote.reason.inputRequired": "需要你输入密码或口令。",
    "remote.reason.cancelled": "已取消。",
    "remote.reason.unsupportedSystem":
      "已登录，但不支持这台服务器的系统。目前只支持 x86_64 和 ARM64 的 Linux。",
    "remote.reason.loginScriptStuck":
      "已登录，但服务器的登录脚本一直没有结束。请检查这个账号的登录脚本。",
    "remote.reason.loginScriptEnded":
      "已登录，但服务器的登录脚本提前退出了。请检查这个账号的登录脚本。",
    "remote.reason.toolMissing": "已登录，但服务器上缺少一个必要的命令。",
    "remote.reason.noSpace":
      "已登录，但服务器的磁盘空间不足，没能安装需要的程序。",
    "remote.reason.notPermitted":
      "已登录，但这个账号不能在自己的主目录里写文件。",
    "remote.reason.storageFailed": "已登录，但没能在服务器上保存需要的程序。",
    "remote.reason.uploadDamaged":
      "已登录，但传到服务器上的程序不完整，请重试。",
    "remote.reason.notExecutable": "已登录，但服务器不允许在主目录里运行程序。",
    "remote.reason.lockFailed":
      "已登录，但服务器上的文件锁不能正常使用，主目录可能在网络磁盘上。",
    "remote.reason.helperIncompatible":
      "已登录，但服务器上的程序和这个版本的 Ora 不匹配。",
    "remote.reason.helperFailed": "已登录，但服务器上的程序没能启动。",
    "remote.reason.preparationTimedOut":
      "已登录，但服务器没有按时准备好，请重试。",
    "remote.reason.takeoverBusy":
      "已登录，但上一次连接在服务器上还没有完全结束。",
    "remote.failure.detail": "详细信息",

    "remote.rename.title": "改名",
    "remote.rename.description": "只改显示的名称，不会断开连接。",
    "remote.address.title": "修改地址",
    "remote.address.description":
      "请确认新地址是同一台服务器。Ora 会用新地址连接并核对指纹，一致才保存；不一致时保留原地址，也不会发送密码。",
    "remote.address.submit": "核对并保存",
    "remote.address.checking": "核对中…",
    "remote.address.kept": "没有修改，仍使用原来的地址。",
    "remote.address.changedWithFailure": "新地址已保存，但登录没有完成。",
    "remote.address.userHint":
      "用户名不能修改。要换用户名或换机器，请添加新的服务器。",
    "remote.loginMethod.title": "修改登录方式",
    "remote.loginMethod.description":
      "保存后会重新连接。换了登录方式或私钥时，已记住的密码或口令会删除。",
    "remote.loginMethod.submit": "保存并重新连接",
    "remote.loginMethod.credentialKept":
      "登录方式已修改，但系统的安全存储没有删掉原来的密码或口令。Ora 不会再使用它，下次启动时会再删一次。",

    "remote.delete.title": "删除 {{name}}",
    "remote.delete.description": "会断开连接，并删除已记住的密码或口令。",
    "remote.delete.clean": "同时删除服务器上的相关记录",
    "remote.delete.cleaned": "服务器上的项目文件不会删除。",
    "remote.delete.notCleaned":
      "Ora 在服务器上的记录会留在 {{directory}}，以后需要自己清理。",
    "remote.delete.cannotClean":
      "现在没有连接，Ora 在服务器上的记录会留在 {{directory}}。还在运行的命令，长期没有登录后会自动终止。",
    "remote.delete.mayRun":
      "连接已删除，但不能确认这些命令已经停止。长期没有登录后它们会自动终止。",
    "remote.delete.problem.stillRunning":
      "没有删除：不能确认这些命令已经停止，所以服务器上的记录保留着。可以再试一次，或者取消勾选后再删除。",
    "remote.delete.problem.unreadable_one":
      "另有 {{count}} 条操作的记录已损坏，不能确认是否仍在运行。",
    "remote.delete.problem.unreadable_other":
      "另有 {{count}} 条操作的记录已损坏，不能确认是否仍在运行。",
    "remote.delete.problem.unavailable":
      "没有删除：服务器现在不可用，没能清理。可以等它恢复后再试，或者取消勾选后再删除。",
    "remote.delete.problem.refused": "没有删除：清理服务器失败。{{detail}}",
    "remote.running.ends": "服务器上还有命令在运行，删除会直接终止它们：",
    "remote.running.unreadable": "命令内容不可读",
    "remote.running.uncertain":
      "现在连不上服务器，无法确认这些命令是否仍在运行：",
    "remote.running.later":
      "删除后，Ora 下次连上服务器时会终止它们；如果一直不再连接，长期没有登录后会自动终止。",
    "remote.running.failed":
      "查不到服务器上还有哪些命令在运行：{{problem}}。仍可以删除，还在运行的会被终止。",
    "remote.delete.inUse":
      "还有 {{projects}} 个项目、{{sessions}} 个会话在用这个连接。删除后它们会保留，但不能再对话：",
    "remote.delete.withAll": "同时删除这些项目、会话和相关记录",
    "remote.delete.dependentsKept":
      "连接已删除，但有项目或会话没能删除。可以在侧边栏里手动删除。",
    "remote.delete.confirm": "删除连接",
    "remote.delete.credentialKept":
      "连接已删除，但密码没有从系统的安全存储里删掉。Ora 不会再使用它，下次启动时会再删一次。",
    "remote.forget.kept":
      "系统的安全存储没有删掉密码。Ora 不会再使用它，下次启动时会再删一次。",
    "remote.forget.done": "已清除保存的密码或口令。",

    "remote.prompt.title": "登录 {{name}}",
    "remote.prompt.hostKeyTitle": "确认 {{name}} 的指纹",
    "remote.prompt.hostKeyDescription":
      "第一次连接 {{address}}。请和服务器管理员提供的指纹核对，一致再继续。不一致说明连到的可能不是这台服务器。",
    "remote.prompt.fingerprint": "指纹（{{kind}}）",
    "remote.prompt.confirm": "一致，继续连接",
    "remote.prompt.cancel": "取消连接",
    "remote.prompt.source": "{{address}} 要求输入：",
    "remote.prompt.password": "密码",
    "remote.prompt.passphrase": "私钥口令",
    "remote.prompt.other": "回答",
    "remote.prompt.show": "显示输入的内容",
    "remote.prompt.hide": "隐藏输入的内容",
    "remote.prompt.remember": "记住，保存在系统的安全存储里",
    "remote.prompt.submit": "继续",
  },
  "en-US": {
    "remote.title": "SSH connections",
    "remote.description":
      "The agent runs on your computer and reads files and runs commands on the server over SSH. The server needs neither internet access nor an agent.",
    "remote.loading": "Loading",
    "remote.loadError": "Could not read the SSH connections.",
    "remote.empty": "No servers added yet.",
    "remote.actionError": "This was not completed: {{reason}}",

    "remote.add": "Add server",
    "remote.add.description":
      "Enter how to log in, test the connection, then save it. The test installs the program Ora needs on this server.",
    "remote.add.next": "Next: choose a directory",
    "remote.add.duplicate":
      "A server with this address and user name was already added as {{name}}. Adding it again creates a separate connection.",
    "remote.add.invalid":
      "Ora cannot use these details. Check the host, the user name and the full path of the private key.",
    "remote.field.name": "Name",
    "remote.field.nameHint": "Only shown to you. Defaults to the host.",
    "remote.field.host": "Host",
    "remote.field.hostHint":
      "A domain, an IP address, or an alias from ~/.ssh/config.",
    "remote.field.port": "Port",
    "remote.field.portPlaceholder": "Default",
    "remote.field.portInvalid": "The port is a number from 1 to 65535.",
    "remote.field.user": "User name",
    "remote.field.login": "Log in with",
    "remote.field.keyPath": "Private key file",
    "remote.field.sshProgram": "ssh program",
    "remote.field.sshProgramHint": "Leave empty to use the system's ssh.",
    "remote.advanced": "Advanced",

    "remote.login.password": "Password",
    "remote.login.automaticKey": "Key (chosen automatically)",
    "remote.login.automaticKeyHint":
      "Uses keys from your SSH configuration, ssh-agent or the default locations. Ora cannot remember their passphrases.",
    "remote.login.keyFile": "A specific private key file",

    "remote.state.disconnected": "Not connected",
    "remote.state.connecting": "Connecting",
    "remote.state.awaitingInput": "Waiting for input",
    "remote.state.preparing": "Preparing the server",
    "remote.state.connected": "Connected",
    "remote.state.reconnecting": "Reconnecting",
    "remote.state.loginRequired": "Login required",
    "remote.state.failed": "Connection failed",
    "remote.next.reconnecting":
      "Ora is reconnecting automatically. There is nothing to do.",
    "remote.next.retry": "This is temporary. Choose Retry to connect again.",
    "remote.next.later": "This is temporary. Try again later.",

    "remote.action.connect": "Connect",
    "remote.action.login": "Log in",
    "remote.action.retry": "Retry",
    "remote.action.disconnect": "Disconnect",
    "remote.action.cancel": "Cancel connecting",
    "remote.action.test": "Test connection",
    "remote.action.testing": "Testing…",
    "remote.action.more": "More actions for {{name}}",
    "remote.action.rename": "Rename",
    "remote.action.changeAddress": "Change address",
    "remote.action.changeLogin": "Change login",
    "remote.action.forget": "Clear saved password",
    "remote.action.delete": "Delete connection",
    "remote.testHint":
      "The test really logs in and installs the program Ora needs on the server.",

    "remote.credentialSaved": "Password or passphrase remembered",
    "remote.notice.notRemembered":
      "Logged in, but the system's secure store did not keep the password. You will have to enter it again.",
    "remote.notice.notRemoved":
      "The old password was not removed from the system's secure store. Ora no longer uses it and tries to remove it again at the next start.",

    "remote.details": "Details",
    "remote.details.system": "System",
    "remote.details.directory": "Folder Ora uses on the server",
    "remote.details.dependents": "Projects and sessions using it",
    "remote.details.noDependents": "None",
    "remote.details.dependentsError":
      "Could not read which projects and sessions use it.",
    "remote.details.loginOutput": "Text the server printed at login",
    "remote.cleanup.endsProcesses":
      "This server ends commands when the connection is lost.",
    "remote.cleanup.unknown":
      "It is unclear whether commands keep running when the connection is lost.",
    "remote.dependent.list": "Projects and sessions that use this connection",
    "remote.dependent.project": "Project",
    "remote.dependent.session": "Session",
    "remote.dependent.untitled": "Untitled session",

    "remote.step.checkConfig": "Check the SSH configuration",
    "remote.step.reach": "Reach the host",
    "remote.step.hostKey": "Confirm the fingerprint",
    "remote.step.login": "Log in",
    "remote.step.checkSystem": "Check the server's system",
    "remote.step.prepareHelper": "Prepare the program on the server",
    "remote.outcome.passed": "Passed",
    "remote.outcome.failed": "Failed",
    "remote.outcome.notReached": "Not reached",
    "remote.test.passed": "The test passed and the connection is ready.",

    "remote.reason.sshUnavailable":
      "No usable ssh program was found. Install OpenSSH, or choose a program under the advanced login options.",
    "remote.reason.configUnreadable":
      "ssh cannot read your SSH configuration. Correct ~/.ssh/config first.",
    "remote.reason.proxyConfigured":
      "Your SSH configuration sets a jump host or proxy command for this server, which Ora does not support yet.",
    "remote.reason.askpassUnavailable":
      "Ora's own login program does not work. This has nothing to do with the password or the server. Restart Ora, or reinstall it if that does not help.",
    "remote.reason.internal": "Ora had an internal error and did not connect.",
    "remote.reason.unknownHost": "This host was not found. Check its name.",
    "remote.reason.connectionRefused":
      "The server refused the connection. Check the port and whether SSH is running there.",
    "remote.reason.connectionTimedOut":
      "The connection timed out. Check the address, the network and firewalls.",
    "remote.reason.unreachable": "This server cannot be reached.",
    "remote.reason.interrupted": "The connection broke off.",
    "remote.reason.hostKeyChanged":
      "The server's fingerprint changed: it may have been reinstalled, or somebody may be impersonating it. No password was sent. If it was reinstalled, add it as a new connection.",
    "remote.reason.hostKeyLost":
      "The fingerprint you confirmed earlier is lost, so Ora cannot tell whether this is the same server. Add it as a new connection.",
    "remote.reason.passwordRejected": "Wrong password. Enter it again.",
    "remote.reason.passwordUnjudged":
      "The server hung up several times after getting the saved password, without saying whether it is right. Ora stopped reconnecting so that the account is not locked. The password is still saved, and you can connect again yourself.",
    "remote.reason.passphraseRejected":
      "Wrong private key passphrase. Enter it again.",
    "remote.reason.answerRejected":
      "The server did not accept the last answer. Log in again.",
    "remote.reason.methodNotOffered":
      "The server does not accept the chosen way to log in. Change it and try again.",
    "remote.reason.keyNotAccepted":
      "The server does not accept this key. Use another one, or add its public key to the server.",
    "remote.reason.keyNotFound":
      "The private key file was not found. Check the path.",
    "remote.reason.keyPermissions":
      "Other users can read the private key file, so ssh refuses to use it. Make it readable only by you.",
    "remote.reason.keyFormat": "ssh does not recognize this private key file.",
    "remote.reason.furtherVerification":
      "The server asks for more than the key, which Ora does not support yet.",
    "remote.reason.inputRequired": "Your password or passphrase is needed.",
    "remote.reason.cancelled": "Cancelled.",
    "remote.reason.unsupportedSystem":
      "Logged in, but this server's system is not supported. Ora supports Linux on x86_64 and ARM64.",
    "remote.reason.loginScriptStuck":
      "Logged in, but the server's login script did not finish. Check the login scripts of this account.",
    "remote.reason.loginScriptEnded":
      "Logged in, but the server's login script ended early. Check the login scripts of this account.",
    "remote.reason.toolMissing":
      "Logged in, but the server lacks a required command.",
    "remote.reason.noSpace":
      "Logged in, but the server has no disk space left for the program Ora needs.",
    "remote.reason.notPermitted":
      "Logged in, but this account cannot write to its home folder.",
    "remote.reason.storageFailed":
      "Logged in, but the program Ora needs could not be stored on the server.",
    "remote.reason.uploadDamaged":
      "Logged in, but the uploaded program is incomplete. Try again.",
    "remote.reason.notExecutable":
      "Logged in, but the server does not allow programs to run from the home folder.",
    "remote.reason.lockFailed":
      "Logged in, but file locks do not work on the server. Its home folder may be on a network drive.",
    "remote.reason.helperIncompatible":
      "Logged in, but the program on the server does not match this version of Ora.",
    "remote.reason.helperFailed":
      "Logged in, but the program on the server did not start.",
    "remote.reason.preparationTimedOut":
      "Logged in, but the server was not ready in time. Try again.",
    "remote.reason.takeoverBusy":
      "Logged in, but the previous connection has not fully ended on the server.",
    "remote.failure.detail": "Technical details",

    "remote.rename.title": "Rename",
    "remote.rename.description":
      "Changes only the shown name. The connection stays up.",
    "remote.address.title": "Change address",
    "remote.address.description":
      "Make sure the new address is the same server. Ora connects there and compares the fingerprint. The address is saved only if it matches; otherwise the old one stays and no password is sent.",
    "remote.address.submit": "Check and save",
    "remote.address.checking": "Checking…",
    "remote.address.kept": "Nothing was changed. The old address stays.",
    "remote.address.changedWithFailure":
      "The new address was saved, but the login did not finish.",
    "remote.address.userHint":
      "The user name cannot be changed. For another user or machine, add a new server.",
    "remote.loginMethod.title": "Change login",
    "remote.loginMethod.description":
      "Ora reconnects after saving. A remembered password or passphrase is removed when the login method or key changes.",
    "remote.loginMethod.submit": "Save and reconnect",
    "remote.loginMethod.credentialKept":
      "The login was changed, but the system's secure store did not remove the previous password or passphrase. Ora no longer uses it and tries to remove it again at the next start.",

    "remote.delete.title": "Delete {{name}}",
    "remote.delete.description":
      "This disconnects and removes a remembered password or passphrase.",
    "remote.delete.clean": "Also delete the related records on the server",
    "remote.delete.cleaned": "The project files on the server are not deleted.",
    "remote.delete.notCleaned":
      "What Ora keeps on the server stays in {{directory}}. You would have to remove it yourself.",
    "remote.delete.cannotClean":
      "The server is not connected, so what Ora keeps on it stays in {{directory}}. Commands that still run end on their own after a long time without a login.",
    "remote.delete.mayRun":
      "The connection was deleted, but these commands could not be confirmed to have stopped. They end on their own after a long time without a login.",
    "remote.delete.problem.stillRunning":
      "Nothing was deleted: these commands could not be confirmed to have stopped, so their records stay on the server. Try again, or clear the checkbox and delete.",
    "remote.delete.problem.unreadable_one":
      "The record of {{count}} more operation is damaged. It may still be running.",
    "remote.delete.problem.unreadable_other":
      "The records of {{count}} more operations are damaged. They may still be running.",
    "remote.delete.problem.unavailable":
      "Nothing was deleted: the server is not available now and could not be cleaned. Try again once it is back, or clear the checkbox and delete.",
    "remote.delete.problem.refused":
      "Nothing was deleted: the server could not be cleaned. {{detail}}",
    "remote.running.ends":
      "Commands still run on the server. Deleting ends them at once:",
    "remote.running.unreadable": "The command text cannot be read",
    "remote.running.uncertain":
      "The server cannot be reached, so it is not known whether these commands still run:",
    "remote.running.later":
      "After the deletion Ora ends them when it next connects. Without another connection they end on their own after a long time without a login.",
    "remote.running.failed":
      "It could not be checked which commands still run on the server: {{problem}}. You can delete anyway; what still runs is ended.",
    "remote.delete.inUse":
      "Projects ({{projects}}) and sessions ({{sessions}}) still use this connection. They stay after it is deleted, but you can no longer chat in them:",
    "remote.delete.withAll":
      "Also delete these projects, sessions and related records",
    "remote.delete.dependentsKept":
      "The connection was deleted, but some projects or sessions could not be. You can delete them in the sidebar.",
    "remote.delete.confirm": "Delete connection",
    "remote.delete.credentialKept":
      "The connection was deleted, but the password was not removed from the system's secure store. Ora no longer uses it and tries to remove it again at the next start.",
    "remote.forget.kept":
      "The system's secure store did not remove the password. Ora no longer uses it and tries to remove it again at the next start.",
    "remote.forget.done": "The saved password or passphrase was cleared.",

    "remote.prompt.title": "Log in to {{name}}",
    "remote.prompt.hostKeyTitle": "Confirm the fingerprint of {{name}}",
    "remote.prompt.hostKeyDescription":
      "This is the first connection to {{address}}. Compare the fingerprint with the one from the server's administrator and continue only if they match. If they differ, this may not be your server.",
    "remote.prompt.fingerprint": "Fingerprint ({{kind}})",
    "remote.prompt.confirm": "It matches, continue",
    "remote.prompt.cancel": "Cancel connecting",
    "remote.prompt.source": "{{address}} asks for:",
    "remote.prompt.password": "Password",
    "remote.prompt.passphrase": "Private key passphrase",
    "remote.prompt.other": "Answer",
    "remote.prompt.show": "Show what is typed",
    "remote.prompt.hide": "Hide what is typed",
    "remote.prompt.remember": "Remember it in the system's secure store",
    "remote.prompt.submit": "Continue",
  },
} as const;
