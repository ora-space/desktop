# Projects on a Server

English | [中文](remote-projects.zh.md)

An SSH project keeps its files and runs its commands on a server while the Agent process and its
model calls stay on this computer. This document covers how a Workspace decides where work happens.

## Where work happens

The answer is a property of the Workspace, read from its stored location every time. No client
request and no Agent output can change it.

| Location | Project files and commands | Agent process directory                 |
| -------- | -------------------------- | --------------------------------------- |
| Local    | The project directory      | The same directory                      |
| SSH      | A directory on the server  | A directory of its own on this computer |

An SSH location stores a connection id and an absolute server path, nothing else. The server's name
and address belong to the connection. `RemotePath` in `ora-domain` follows Linux rules on every
host: it is case-sensitive, always starts with `/`, and never passes through a local path type.

Two directory lookups exist because the two columns differ:

- `resolve_workspace_cwd` and `resolve_project_cwd` return the local **project** directory. For a
  server Workspace they fail with `workspace_location_unsupported`. Files, Git review, workflows and
  worktrees all go through them, so none of them can work on a local directory by mistake.
- `WorkspaceDirectory::session_directory` returns the directory the **Agent** runs in, and says
  whether the project is there. Only the Agent runtime uses it.

An unreachable server is an error. Nothing falls back to this computer.

## The Agent's directory

Each server Workspace has one directory under `remote-agent-directories` in the application data
directory. It starts empty and keeps the same path for the life of the Workspace, because some
Agents file their conversations under the directory they started in. It is not a sandbox and not the
project. MCP plugins that take the Workspace directory as an argument are left out of these
sessions; see [Session MCP](../agents/session-mcp.md#building-the-snapshot).

## Reaching the server

`WorkspaceApi::execution` returns a `WorkspaceExecution`: `Local` with a path, or `Remote` with a
connection id and the project root. Code that can serve both matches on it. Remote work goes through
the `RemoteExecutor` trait, which the Workspace layer owns and the connection layer implements.
Implementations never log in, prompt or use local files, and they check on the server, after
resolving symbolic links, that a path stays inside the project.

## The Agent's tools

The Agent works on the server only through tools that Ora serves. Its own tools stay and act on this
computer. See [Tools for projects on a server](../agents/remote-tools.md).

## Creating a project

The `remoteProject` operations list directories on a server, look for projects and create one, all
over a connection that is already open. `RemoteProjects::create` confirms the directory on the
server before it stores the project, so a refused directory leaves nothing behind. The root directory
cannot be a project, judged by where the path leads after the server resolved its links. Listings and
searches are bounded and say so when something was left out.

Opening a project calls `openRemoteWorkspace`, which starts connecting only when the
connection is disconnected and that needs no input. A login that failed or needs the person stays as it
is, so opening one session after another never repeats it. Reading files never connects, so refreshing the panel does not undo a deliberate disconnect.

Deleting a project removes the Agent's directory when it is empty. Otherwise the directory stays and
the response says where it is. Files on the server are never deleted.

## What is not available

Git review, worktrees, workflows, scheduled tasks, opening locally and writing files are refused by
the backend with `workspace_location_unsupported`, before it connects, runs Git or touches a local
directory. The interface hides these entries; the Changes panel explains instead.

Opening locally is refused where the Workspace directory is resolved. The command that opens a path
receives nothing but the path and cannot tell which project it belongs to, so the interface opens
project paths only through `openProjectPath`, which refuses a path on a server.

## Reading files

`commands/files.rs` dispatches on `WorkspaceExecution`: local projects take their existing path, and
server projects go to `RemoteProjects`. The panel and `@` mentions therefore use the same operations
for both. The differences:

- Read-only, and nothing is watched. Files are read again when the project is opened, when the
  connection comes back, and when the user refreshes.
- An entry can carry a `problem`: no permission, outside the project, or not something to open. It
  is listed but cannot be opened.
- A directory lists at most 5,000 entries, and `omitted` says how many are missing. A search returns
  at most 1,000 results.
- Of a long matching line only the beginning arrives. When the match cannot be located in it, the
  result opens the line without highlighting a match.
- A file that is too large and a file that is not text are reported separately.
- Without a connection the panel keeps what it read and says that it may be out of date, while `@`
  says that files are unavailable and lists none.
- Links in chats tell paths apart that differ only in case, from collecting the paths of a turn to
  opening one. On this computer such paths are one file.

## In the interface

`features/remote-project` owns the creation flow, the machine badge in the title bar, the composer
menu that chooses a machine, and the connection notice. `useRemoteWorkspace` joins a Workspace with
its connection and is the one way to ask whether a project is on a server, and whether the
connection of that server was deleted. Everything that leads to
adding a server is behind `SSH_CONNECTIONS_AVAILABLE`; see [SSH connections](ssh-connections.md).
