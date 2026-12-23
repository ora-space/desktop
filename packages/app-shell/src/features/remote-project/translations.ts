// Pure translation data: safe to compose without importing feature implementation.
export const remoteProjectTranslations = {
  "zh-CN": {
    "errors.remote_connection_unavailable": "服务器没有连接，请先连接服务器。",

    "remoteProject.mode.learnMore": "了解区别",
    "remoteProject.mode.here": "Agent 在本机（当前方式）",
    "remoteProject.mode.there": "Agent 在服务器（其他产品常见的方式）",
    "remoteProject.mode.internet": "服务器需要联网吗",
    "remoteProject.mode.internet.here": "不需要",
    "remoteProject.mode.internet.there": "通常需要",
    "remoteProject.mode.install": "服务器要安装和登录 Agent 吗",
    "remoteProject.mode.install.here": "不用，使用电脑上已登录的 Agent",
    "remoteProject.mode.install.there": "需要",
    "remoteProject.mode.close": "关掉电脑或 Ora 后",
    "remoteProject.mode.close.here": "Agent 停止；已经开始的命令继续运行",
    "remoteProject.mode.close.there": "Agent 可能继续工作",
    "remoteProject.mode.hint": "Agent 在本机，操作 {{name}}",
    "remoteProject.mode.landing":
      "Agent 在你的电脑上运行，正在操作 {{name}} 上的 {{path}}",

    "remoteProject.trust.label": "添加前请了解",
    "remoteProject.trust.content":
      "只打开你信任的服务器和项目。服务器上的内容，包括依赖和命令输出，可能让 Agent 读取、修改或外传你电脑上的文件，Ora 不会阻止。",
    "remoteProject.trust.dataFlow":
      "服务器上的代码会经你的电脑发给模型服务商；Agent 用到的 Ora Skill 会复制到这台服务器。",
    "remoteProject.trust.account":
      "建议使用权限较低的专用账号。Agent 在服务器上能做什么，只受这个账号的权限限制。",

    "remoteProject.location.label": "项目在哪里",
    "remoteProject.location.local": "本机目录",
    "remoteProject.location.server": "SSH 服务器",

    "remoteProject.chooseServer.title": "选择服务器",
    "remoteProject.chooseServer.add": "添加 SSH 服务器…",
    "remoteProject.chooseServer.manage": "管理连接…",

    "remoteProject.directory.title": "选择 {{name}} 上的项目目录",
    "remoteProject.directory.field": "项目目录",
    "remoteProject.directory.placeholder":
      "输入名称筛选，或输入 / 或 ~/ 开头的路径",
    "remoteProject.directory.suggestions": "推荐",
    "remoteProject.directory.used": "用过",
    "remoteProject.directory.found": "找到的项目",
    "remoteProject.directory.searching": "正在找服务器上的项目…",
    "remoteProject.directory.incomplete":
      "可能没有列全。可以直接输入路径，或从主目录浏览。",
    "remoteProject.directory.noSuggestions":
      "没有找到项目。可以直接输入路径，或从主目录浏览。",
    "remoteProject.directory.noMatch": "没有符合的目录。",
    "remoteProject.directory.browse": "从主目录浏览",
    "remoteProject.directory.up": "上一级",
    "remoteProject.directory.loading": "正在读取…",
    "remoteProject.directory.noPermission": "没有权限",
    "remoteProject.directory.truncated":
      "目录太多，只显示一部分。继续输入可以缩小范围。",
    "remoteProject.directory.cancelRemoves":
      "点“取消”会同时删除刚添加的服务器 {{name}}；直接关闭窗口会保留它。",
    "remoteProject.directory.save": "保存并使用",
    "remoteProject.directory.use": "使用这个目录",

    "remoteProject.machine.local": "本机",
    "remoteProject.machine.localHint": "这个项目在你的电脑上",
    "remoteProject.machine.server": "服务器",
    "remoteProject.machine.select": "选择项目所在的机器",
    "remoteProject.machine.menu": "{{name}} 的连接操作",
    "remoteProject.machine.address": "登录地址",
    "remoteProject.machine.directory": "项目目录",
    "remoteProject.machine.reconnect": "重新连接",
    "remoteProject.machine.noProjects": "这台服务器上还没有项目",
    "remoteProject.machine.otherDirectory": "打开其他目录…",
    "remoteProject.machine.testTitle": "测试 {{name}}",

    "remoteProject.banner.disconnected": "没有连接 {{name}}",
    "remoteProject.banner.connecting": "正在连接 {{name}}",
    "remoteProject.banner.awaitingInput": "正在连接 {{name}}，等待你输入",
    "remoteProject.banner.preparing": "正在准备 {{name}}",
    "remoteProject.banner.reconnecting": "正在重连 {{name}}",
    "remoteProject.banner.loginRequired": "{{name}} 需要登录",
    "remoteProject.banner.failed": "连不上 {{name}}",
    "remoteProject.banner.detail":
      "连上之前，Agent 不能读写服务器上的文件，也不能在上面执行命令。",
    "remoteProject.sendWaits": "正在重连服务器，恢复后可以发送",
  },
  "en-US": {
    "errors.remote_connection_unavailable":
      "The server is not connected. Connect it first.",

    "remoteProject.mode.learnMore": "What is different",
    "remoteProject.mode.here": "Agent on this computer (this mode)",
    "remoteProject.mode.there": "Agent on the server (common elsewhere)",
    "remoteProject.mode.internet": "Does the server need internet access?",
    "remoteProject.mode.internet.here": "No",
    "remoteProject.mode.internet.there": "Usually",
    "remoteProject.mode.install":
      "Is an agent installed and logged in on the server?",
    "remoteProject.mode.install.here":
      "No, the agent already logged in on this computer is used",
    "remoteProject.mode.install.there": "Yes",
    "remoteProject.mode.close": "After closing Ora or this computer",
    "remoteProject.mode.close.here":
      "The agent stops; commands already started keep running",
    "remoteProject.mode.close.there": "The agent may keep working",
    "remoteProject.mode.hint": "Agent on this computer, working on {{name}}",
    "remoteProject.mode.landing":
      "The agent runs on your computer and works in {{path}} on {{name}}",

    "remoteProject.trust.label": "Before you add it",
    "remoteProject.trust.content":
      "Only open servers and projects you trust. Anything on the server, including dependencies and command output, could make the agent read, change or send out files on your computer. Ora does not prevent this.",
    "remoteProject.trust.dataFlow":
      "Code on the server passes through your computer to the model provider. Ora skills the agent uses are copied to this server.",
    "remoteProject.trust.account":
      "Use a dedicated account with few permissions. Only that account's permissions limit what the agent can do on the server.",

    "remoteProject.location.label": "Where the project is",
    "remoteProject.location.local": "Folder on this computer",
    "remoteProject.location.server": "SSH server",

    "remoteProject.chooseServer.title": "Choose a server",
    "remoteProject.chooseServer.add": "Add SSH server…",
    "remoteProject.chooseServer.manage": "Manage connections…",

    "remoteProject.directory.title": "Choose a project directory on {{name}}",
    "remoteProject.directory.field": "Project directory",
    "remoteProject.directory.placeholder":
      "Type a name to filter, or a path starting with / or ~/",
    "remoteProject.directory.suggestions": "Suggestions",
    "remoteProject.directory.used": "Used before",
    "remoteProject.directory.found": "Found project",
    "remoteProject.directory.searching": "Looking for projects on the server…",
    "remoteProject.directory.incomplete":
      "This may not be all of them. Type a path or browse from the home directory.",
    "remoteProject.directory.noSuggestions":
      "No projects found. Type a path or browse from the home directory.",
    "remoteProject.directory.noMatch": "No matching directory.",
    "remoteProject.directory.browse": "Browse from home",
    "remoteProject.directory.up": "Up one level",
    "remoteProject.directory.loading": "Reading…",
    "remoteProject.directory.noPermission": "No permission",
    "remoteProject.directory.truncated":
      "Too many directories to show them all. Keep typing to narrow them down.",
    "remoteProject.directory.cancelRemoves":
      "Cancel also removes the server you just added, {{name}}. Closing this window keeps it.",
    "remoteProject.directory.save": "Save and use",
    "remoteProject.directory.use": "Use this directory",

    "remoteProject.machine.local": "This computer",
    "remoteProject.machine.localHint": "This project is on your computer",
    "remoteProject.machine.server": "Server",
    "remoteProject.machine.select": "Choose the machine the project is on",
    "remoteProject.machine.menu": "Connection actions for {{name}}",
    "remoteProject.machine.address": "Login address",
    "remoteProject.machine.directory": "Project directory",
    "remoteProject.machine.reconnect": "Reconnect",
    "remoteProject.machine.noProjects": "No projects on this server yet",
    "remoteProject.machine.otherDirectory": "Open another directory…",
    "remoteProject.machine.testTitle": "Test {{name}}",

    "remoteProject.banner.disconnected": "{{name}} is not connected",
    "remoteProject.banner.connecting": "Connecting to {{name}}",
    "remoteProject.banner.awaitingInput":
      "Connecting to {{name}}, waiting for your input",
    "remoteProject.banner.preparing": "Preparing {{name}}",
    "remoteProject.banner.reconnecting": "Reconnecting to {{name}}",
    "remoteProject.banner.loginRequired": "{{name}} needs a login",
    "remoteProject.banner.failed": "Could not connect to {{name}}",
    "remoteProject.banner.detail":
      "Until it is connected, the agent can neither access files nor run commands on the server.",
    "remoteProject.sendWaits":
      "Reconnecting to the server. You can send once it is back.",
  },
} as const;
