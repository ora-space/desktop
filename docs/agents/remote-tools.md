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

Every Agent process that is set up for a session gets a token of its own. It keeps the token when
Ora refreshes its MCP servers, and the token ends with it: when the session is stopped or unloaded,
or when the Agent crashes. The token goes into the ACP setup and nowhere else: not into histories,
logs, errors or answers. It is registered for redaction before an Agent gets it.

## The tools

| Tool                | Changes something | What it does                                                   |
| ------------------- | ----------------- | -------------------------------------------------------------- |
| `remote_read`       | no                | Reads a text file, a part at a time                            |
| `remote_search`     | no                | Finds files by name or content                                 |
| `remote_edit`       | yes               | Replaces a piece of text in a file the Agent has read          |
| `remote_write`      | yes               | Creates a file, or replaces one the Agent has read completely  |
| `remote_exec`       | yes               | Runs a command, in the foreground or in the background         |
| `remote_wait`       | no                | Waits for a command, or reads its output from a given position |
| `remote_stop`       | yes               | Stops a command                                                |
| `remote_load_skill` | no                | Gets one of Ora's Skills ready on the server                   |

A call answers within about 45 seconds. A command that takes longer goes on and is known by its
operation id. Answers stay below the sizes at which Agents cut tool results themselves, and say what
was left out.

To add a tool, add it to `Tool` in `catalog.rs` with its description and arguments, and handle it in
`Call::run`. The names in the introduction come from the same list.

## Skills

A Skill is installed on this computer, but its scripts have to run where the project is. The Agent
asks for one by its catalog id, never by name, and gets the text of `SKILL.md` and the directory of
the Skill on the server. `ServerSkills` in the backend decides whether a Skill can be used there, and
reads it.

- Only the Skill's own directory leaves this computer. A link inside it becomes an ordinary file.
- The whole Skill is refused, with the reason, if its directory holds a link that leads out of it or
  something that cannot be copied, if it has more than 1000 files, 1000 directories or 20 MiB, or if
  its plugin declares settings. A directory counts as often as links lead to it. A Skill whose
  directory cannot be read, or whose plugin cannot be found, is refused as well.
- A file may be replaced after the directory was looked through. Reading follows no link, opens no
  device or pipe, stops at the size limit, and then confirms that the file is still inside the Skill.
  Hard links are ordinary files.
- An upload that takes longer than one call goes on, and the call says so. That is not a failure: the
  Agent asks again. Calls for the same content on the same connection share one upload.
- Copies on the server are stored by content in `~/.ora-remote/skills`. Unchanged content is used
  again without another upload, and a copy whose own files were changed is replaced. A copy becomes
  visible only when it is complete, so an interrupted upload leaves nothing usable. Every load counts
  as a use, and the helper removes copies that have not been used for a long time.
- An upload may outlast the turn that began it. `HostCall::outlives_turn` keeps such a call open, so
  that its end is still written to the history. A chat that is open gets the latest from `skillLoads`
  of `listRemoteOperations`. If Ora is closed meanwhile, the load is shown as not completed.
- During an upload the card shows how much of the files the server has, at most twice a second. That
  comes from `skillLoads` alone and is not written to the history.
- The `/` menu lists the Skills that are used on the server first, with the first one highlighted, and
  marks the Agent's own commands and Skills as used on this computer. The catalog tells the Agent to
  prefer the listed Skill to one of its own with the same name.
- A Skill picked from the `/` menu goes with the message as its id and the name of the tool, not as a
  path on this computer. The menu gives the reason for every Skill that cannot be used on a server and
  does not let it be picked. If a picked one can no longer be used, the message is not sent. The reasons
  come from `listServerSkillExclusions`, which decides with `examine_for_server` like the catalog,
  loading and sending do.
- Loading does not wait for earlier operations to be looked up, and is not recorded as an operation,
  because repeating it is always safe.

## What the Agent is told

The first message of every new Agent context carries an introduction: where the project is, the exact
names of the tools, and that a file with the same path on this computer is another file. A context is
new after a start, a restart, a switch of Agents and a compaction. It comes after
the words of the user, together with everything else Ora adds to that message, because agents call a
session by the beginning of its first message. The introduction is not part of
the recorded conversation, like the [Skill catalog](agents-and-skills.md). At the same moment Ora
forgets which files the Agent had read, so they have to be read again before they are changed.

## Instructions of the project

Agents look for instruction files on this computer only, so Ora reads `AGENTS.md` on the server and sends it as text. No other file is supported, and none is written to this computer: some agents follow the paths in such a file, which would then lead to files of the user.

- The instructions of the project directory come with the introduction, in the first message of every new context.
- Those of a directory below it come at the end of a tool's answer when the Agent first reads or changes a file in there. Ora looks in every directory from the project down to the file; the closest one counts most.
- Looking for them never makes a call take longer than it may. What does not arrive in time follows with the next file.
- Each is sent once per context, and again when it has changed, which is judged by size and time of modification.
- Only files that really lie within the project are used. A long one is cut, and the text says so. Commands bring none; the introduction asks the Agent to look for `AGENTS.md` first.
- A file that cannot be read is not taken for one that is missing: the Agent and the user are told why, each in their own words, and Ora tries again with the next file.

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
- **A Skill** gets one card for each time it is loaded. It shows the directory on the server or why
  the Skill was not loaded. The text of the Skill is only for the Agent.
- **"This computer".** In these sessions a card of any other tool is marked once the call has ended.
  Calls of a tool with one of our names that never reached Ora get no mark, and neither does anything
  after a call that could not be matched, since any plain card might then be a remote one. This last
  rule is kept in memory and starts over when Ora restarts.

The facts are stored in the metadata of the tool call: `ora/remote-call` holds a `RemoteCall` with the
server, the operation or the Skill, and the reason if nothing was executed, and `ora/local-call` marks
the Agent's own tools. A card keeps only the end of the output. In these sessions, `ora/` keys in the
Agent's own tool messages are dropped, so only Ora can state them.

## After a turn

A command may outlive the turn that started it. Once it has ended, the Agent gets to know the result:

- **With a message.** Every message carries the results the Agent does not know yet, and how unfinished operations stand. An automatic resend replaces this with the latest. If there is no room, at least ids and states are listed, and a change outside the project is still pointed out.
- **In a turn that Ora begins.** When a result comes in and the Agent is free, Ora begins a turn that carries only the news and no message of the user. Results that come in together share one turn; if the Agent is busy, they wait for its turn to end.

In these cases nothing begins until the user sends a message or chooses "Let the agent go on":

- after Ora was restarted or the Agent crashed;
- the user stopped the latest turn;
- the last turn Ora began has failed;
- the Agent has not been told yet that the outcome of an operation is unknown;
- the connection was lost and did not come back without the user (see the next section).

Nothing begins while the server cannot be used or earlier operations are still being looked up. Results that turn up during the lookup wait for its end, so one recovery leads to one turn at most.

A command that the user asked to stop never leads to a turn; it only comes along with the next message. The message says that the user stopped it, so that the Agent does not take it for a failure and start it again. One that the Agent asked to stop is delivered as usual.

A result counts as delivered once the turn that carries it has ended well or was stopped by the user; otherwise it comes again. Unknown outcomes are the exception and count as told when they are sent, because only then may the Agent write and run commands. The rules are in the backend's `FollowUps`. It does not keep results; the record of operations has them.

In the chat, what Ora said is shown as entries that can be opened, apart from the user's words. An entry opens to what the Agent actually got, and from there to the card of the command. Entries that came together are folded into one line. Each entry is a piece of text in the user message with `ora/remote-news` metadata. The original card is kept up to date as well: its state comes from the record of operations, its output from later messages or waits.

Ora announces a turn it begins with the `session_turn_started` event, which has only the session's id. A client that has the session open joins it with `followTurns`: everything on screen stays, and only later turns are added.

A turn of a server project has to be stopped with `cancelSessionPrompt`. Only closing the event stream counts as a lost window, and commands go on. If the request fails, the user is told so and the turn goes on.

## Background tasks

A project on a server has a "Background tasks" button above the input box. It shows how many still run, and no number if none does. It opens a list in the side panel with the commands of the session:

- Commands started in the background, foreground commands the agent went on without, and commands that left processes behind. The agent goes on without a command after 45 seconds, or at once if the connection is lost.
- One that has ended or whose outcome is unknown still counts, and can be stopped, while processes of it may run. Ended ones come last and do not count.
- Choosing a command shows the end of its output below, read again every 2 seconds while it runs. Ora does not store output for this; without a connection it says that there is none to show.
- Until the server confirms the end, a stopped command shows "Waiting to stop" and still counts. It can be stopped without a connection too: the wish is stored and carried out once the server is back.
- While the server cannot be asked, or earlier operations are still unclear, list and count stay as they were. The button, the list and the cards in the chat then say "Not confirmed" next to what ran at last.
- Processes that may not belong to the command do not end with it. The user picks them one by one.

The list and the cards in the chat come from the same record of operations.

Nothing watches the files on a server. When an operation of the session is over, Ora reads what the file panel shows again.

## Deleting sessions, projects and connections

If commands still run, they are listed before the deletion, and the user can cancel. Without a connection Ora says that it cannot tell, and the deletion is still possible.

- **Sessions and projects**: the Agent is stopped first, then the commands. Without a connection the wish to stop them stays on record until the next one. If Ora ends unexpectedly right after the deletion, this is made up for at the next start.
- **Connections**: the commands are ended first. While connected, the user can choose to remove what Ora keeps on the server as well. If that fails, the connection is not deleted, since nobody could clean up later. Without cleaning, commands that could not be confirmed to have stopped are listed; the supervisor on the server ends them after a long time without a login. Projects and sessions that used the connection stay (when the user has them deleted along, they go after the connection was deleted), without their record of operations, and a tool call from one of them is answered with the fact that the server was deleted and does not come back.

## While the server cannot be used

The tools stay. An answer says that nothing was executed, why, and who has to act. It also reminds the Agent not to retry over and over, and that a file with the same path on this computer is another file that must not be changed instead. A call never starts a login and never asks the user anything; if Ora is connecting again, it makes Ora try at once.

| Connection                                             | Reading and searching | Writes and commands | Once it is back             |
| ------------------------------------------------------ | --------------------- | ------------------- | --------------------------- |
| Connected, earlier operations are being looked up      | as usual              | not executed        | depends on how it came back |
| Connecting again                                       | wait about 10 seconds | not executed        | the Agent goes on by itself |
| Connecting or preparing, because a project was opened  | wait about 10 seconds | not executed        | the Agent goes on by itself |
| Connecting or preparing, because the user asked for it | wait about 10 seconds | not executed        | waits for the user          |
| Waiting for input or a login, failed, or not connected | answered at once      | not executed        | waits for the user          |

Asking for a command that was running gives its last known state, and says that it is no more than that.

**What is still open.** OpenCode can make several calls in one script. The script ends at the first call that fails, and what the calls before it said is lost, also that a command is still running. So every failed call, for whatever reason, ends with a list of the operations of this turn that the Agent went on without and whose results it does not have, and how each stands. Earlier turns do not count, because the message that begins a turn tells how everything stands. An operation that another call is waiting for is left out, since that call gets the result. The card of the failed call does not show the list.

If looking up earlier operations keeps failing, both the answers and the chat give the reason.

**Missed calls.** Ora remembers every call that was not carried out because the server could not be used, including reads and searches, which have no record of their own. Once the server can be used, one entry lists them for the Agent, which decides whether to make them again. Ora never repeats them.

- A call is recognized by its tool and what it is about, not by its other arguments. One the Agent has made since is not brought up.
- If nobody had to help between the failure and the recovery, Ora begins a turn; otherwise the user decides. This is read from the connection's `person_turns`, which changes whenever it becomes or stops being the user's turn.
- Calls that were refused during the lookup count from the moment the connection was lost.
- They are brought up until a turn that says they can be made again has ended well or was stopped by the user. They are kept in the table `remote_missed_calls`. After a restart they are still there, but wait for the user.

**Unknown outcomes.** If nobody can prove what became of an operation, a warning at the end of the chat names it, the server and the reason, and leads to its card. The warning goes away once the Agent knows. It follows the record of operations and not an event, so it is still there after a restart. A command with an unknown outcome whose processes may be left is shown as possibly still running.

## When the tools cannot be offered

The session does not start, because an Agent without the tools would work on this computer:

- `remote_tools_unsupported`: the Agent does not support HTTP MCP.
- `remote_tools_unavailable`: Ora could not serve the tools.

Whether an Agent really connects to them only shows later. If it has ended a turn without a single request to the tool server, the chat says so.
