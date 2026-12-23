# Tools for Projects on a Server

English | [中文](remote-tools.zh.md)

The Agent of a [project on a server](../workspaces/remote-projects.md) runs on this computer. Ora
gives it a set of tools that read, search, edit, write and run commands on the server. They are
served as MCP over HTTP on the loopback interface, so they work with any Agent that supports HTTP
MCP. The Agent's own tools stay available and act on this computer.

## Who does what

- `ora-remote-tools` serves the tools and words their answers. It knows nothing about particular
  Agents, chats or how they are stored.
- `ora-remote-operations` records every write and command before it is sent, and finds out later what
  became of it. The tools never send either on their own.
- `HostTools` in `ora-agent-runtime` is how a host adds tools of its own to a session and hears when
  turns begin and end. Hosts without such tools use `NoHostTools`.
- `RemoteAgents` in the backend implements it: it looks up the Workspace, opens the session on the
  tool server and stops what a stopped turn has started.

## Access

The server starts with the first session that needs it and listens on a free port of `127.0.0.1`. It
accepts a request only with the session's token, and refuses requests from web pages.

The token alone decides the session, and with it the connection and the project directory. They come
from the Workspace. No tool has an argument for a server or a session, and unknown arguments are
refused. Paths outside the project are allowed and pointed out in the answer.

A session keeps its token while Ora runs. The token goes into the ACP setup and nowhere else: not
into histories, logs, errors or answers. It is registered for redaction before an Agent gets it.

## The tools

| Tool            | Changes something | What it does                                                   |
| --------------- | ----------------- | -------------------------------------------------------------- |
| `remote_read`   | no                | Reads a text file, a part at a time                            |
| `remote_search` | no                | Finds files by name or content                                 |
| `remote_edit`   | yes               | Replaces a piece of text in a file the Agent has read          |
| `remote_write`  | yes               | Creates a file, or replaces one the Agent has read completely  |
| `remote_exec`   | yes               | Runs a command, in the foreground or in the background         |
| `remote_wait`   | no                | Waits for a command, or reads its output from a given position |
| `remote_stop`   | yes               | Stops a command                                                |

A call answers within about 45 seconds. A command that takes longer goes on and is known by its
operation id. Answers stay below the sizes at which Agents cut tool results themselves, and say what
was left out.

To add a tool, add it to `Tool` in `catalog.rs` with its description and arguments, and handle it in
`Call::run`. The names in the introduction come from the same list.

## What the Agent is told

The first message of every new Agent context carries an introduction: where the project is, the exact
names of the tools, and that a file with the same path on this computer is another file. A context is
new after a start, a restart, a switch of Agents and a compaction. The introduction is not part of
the recorded conversation, like the [Skill catalog](agents-and-skills.md). At the same moment Ora
forgets which files the Agent had read, so they have to be read again before they are changed.

## Cards in the chat

A call that reaches Ora is shown from what Ora did, not from what the Agent says about it. The tool
server reports each call when it begins, when its operation is on record and when it is answered. The
backend turns a report into a tool call update, and the session actor merges that with the Agent's own
messages, so a chat never receives two cards for one call.

- **One number, one card.** Claude Code and Codex send their tool call id with the request. The first
  message about an id creates the card and later ones update it, in any order. Once Ora has reported a
  call, the Agent's text, status and output for it are ignored.
- **No number, no guess.** Without an id, or with one the Agent never mentions, Ora shows a card with
  an id of its own, and the Agent's card stays as it is.
- **Waiting and stopping** belong to the card of the operation they name.
- **"This computer".** In these sessions a card of any other tool is marked once the call has ended.
  Calls of a tool with one of our names that never reached Ora get no mark, and neither does anything
  after a call that could not be matched, since any plain card might then be a remote one. This last
  rule is kept in memory and starts over when Ora restarts.

The facts are stored in the metadata of the tool call: `ora/remote-call` holds a `RemoteCall` with the
server, the operation and the reason if nothing was executed, and `ora/local-call` marks the Agent's
own tools. A card keeps only the end of the output.

## When the tools cannot be offered

The session does not start, because an Agent without the tools would work on this computer:

- `remote_tools_unsupported`: the Agent does not support HTTP MCP.
- `remote_tools_unavailable`: Ora could not serve the tools.

A lost connection is different. The tools stay, and each answer says that the server cannot be
reached.
