# Projects on a Server

English | [中文](remote-projects.zh.md)

An SSH project keeps its files and runs its commands on a server while the Agent process and its
model calls stay on this computer. This document covers how a Workspace decides where work happens.

## Where work happens

The answer is a property of the Workspace, read from its stored location every time. No client
request and no Agent output can change it.

| Location | Project files and commands | Agent process directory |
|---|---|---|
| Local | The project directory | The same directory |
| SSH | A directory on the server | A directory of its own on this computer |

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
