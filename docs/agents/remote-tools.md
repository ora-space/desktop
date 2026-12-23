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

## After a turn

A command may outlive the turn that started it. Once it has ended, the Agent gets to know the result:

- **With a message.** Every message carries the results the Agent does not know yet, and how unfinished operations stand. An automatic resend replaces this with the latest. If there is no room, at least ids and states are listed.
- **In a turn that Ora begins.** When a result comes in and the Agent is free, Ora begins a turn that carries only the news and no message of the user. Results that come in together share one turn; if the Agent is busy, they wait for its turn to end.

In these cases nothing begins until the user sends a message or chooses "Let the agent go on":

- after Ora was restarted or the Agent crashed;
- the user stopped the latest turn;
- the last turn Ora began has failed;
- the Agent has not been told yet that the outcome of an operation is unknown.

A command that the user asked to stop never leads to a turn; it only comes along with the next message. One that the Agent asked to stop is delivered as usual.

A result counts as delivered once the turn that carries it has ended well or was stopped by the user; otherwise it comes again. Unknown outcomes are the exception and count as told when they are sent, because only then may the Agent write and run commands. The rules are in the backend's `FollowUps`. It does not keep results; the record of operations has them.

In the chat, what Ora said is shown as entries that can be opened, apart from the user's words. An entry opens to what the Agent actually got, and the command's name leads to its card. Each entry is a piece of text in the user message with `ora/remote-news` metadata. The original card is kept up to date as well: its state comes from the record of operations, its output from later messages or waits.

Ora announces a turn it begins with the `session_turn_started` event, which has only the session's id. A client that has the session open joins it with `followTurns`: everything on screen stays, and only later turns are added.

A turn of a server project has to be stopped with `cancelSessionPrompt`. Only closing the event stream counts as a lost window, and commands go on.

## When the tools cannot be offered

The session does not start, because an Agent without the tools would work on this computer:

- `remote_tools_unsupported`: the Agent does not support HTTP MCP.
- `remote_tools_unavailable`: Ora could not serve the tools.

A lost connection is different. The tools stay, and each answer says that the server cannot be
reached.
