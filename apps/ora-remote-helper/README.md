# ora-remote-helper

The program Ora uploads to a Linux server and runs there over SSH. It reads, searches and changes
files, runs commands and stores uploaded directories. Every change and every command is recorded
before it happens, so that its outcome can be told after the connection was lost. It speaks only the
[remote protocol](../../crates/remote-protocol/README.md) over its standard input and output,
listens on no port, and knows nothing about agents, tool protocols or approvals.

`ora-remote-helper serve` serves one stream. It ends with the stream, on request, or after 90
seconds without a message.

## Recorded operations

`~/.ora-remote/clients/<computer>/<connection>` belongs to one saved connection:

| Name                         | Content                                                                                |
| ---------------------------- | -------------------------------------------------------------------------------------- |
| `record.json`                | Random identity of this record, and the current epoch                                  |
| `lock`                       | Held for single steps: switching the epoch, or anything only the current helper may do |
| `online.lock`, `helper.json` | Held by the current helper as long as it lives, and which process that is              |
| `reserve`                    | Space given up on a full disk, to log in and to note what may be removed               |
| `last_online.json`           | When Ora was last connected                                                            |
| `ops/<operation>/`           | One operation: a file per stage it reached, and the output of a command                |
| `closed/<operation>.json`    | What is kept once the output is removed: request digest, subject and outcome           |

- **Taking over.** A new helper takes `lock`, writes the next epoch, kills the previous helper, and
  is ready once that one released `online.lock`. If this takes longer than 10 seconds it reports
  that the connection is busy. A lock that fails, instead of being held, is an error, and nothing is
  done.
- **At most once.** An operation is registered, marked as started, carried out and finished. Each of
  these steps happens while `lock` is held and after the epoch was compared, so a helper that was
  replaced can do none of them. The same id again only returns the record; with other content it is
  refused.
- **After an interruption** the next helper decides, for good. Registered but not started: not
  executed. A started write: judged by what the file holds now. A started command: still running if
  its supervisor lives, otherwise unknown.
- **Damage.** A record that cannot be read any more, for example after a power failure, is reported
  as damaged. Its operation may have run and is never executed again. Other operations of the
  connection are not affected. Its command can still be listed and stopped: the supervisor is the
  process that has the record's `guard` open, and without one the environment of the processes
  names the operation. That a started command lacks its mark of the start shows by what its
  supervisor left. Any other failure to read one record is reported for that record alone, even if
  its directory cannot be entered; a supervisor then stops its command on the signal alone.
- **Removing.** Only acknowledged operations are cleaned up. A write is closed at once. Output is
  removed 7 days after the acknowledgement, or earlier, the oldest first, when a connection keeps
  more than 1 GiB or less than 16 MiB of the disk is free. If that does not help, new writes and
  commands are refused. The id and the outcome stay as long as the record.
- **Unused connections.** Any helper of the account removes connections without a login for 14 days
  and without running processes, whether or not their outcomes were acknowledged. It takes their
  `lock` and checks again first.

Several machines that share one home directory are not supported: whether their locks see each other
depends on the file system.

## Files

- A path is resolved first and then used through the resolved object, so a link that changes
  meanwhile cannot lead a restricted request out of its directory.
- Only UTF-8 text is read and changed. Files up to 10 MiB carry a digest of the whole file; larger
  ones can be read in slices but not changed.
- A change writes the complete new content to a temporary file in the same file system, takes the
  connection's `lock`, compares the file with the digest the change was based on once more, checks
  that the path still leads to the file that was read, and renames. A new file is created without
  replacing one that appeared meanwhile.
- Owner, group, permissions and extended attributes are kept as far as the account may set them.
  Other hard links to a replaced file keep the old content.
- Another program can still act between the last comparison and the rename. The lock only binds
  changes made through the same connection.

## Searches

Searches walk in path order with one thread. They respect ignore files unless asked otherwise, never
enter `.git`, and follow no links. A reply names the files it could not search (binary, unreadable,
or with a line above 1 MiB) and says when a limit ended it.

## Commands

Each command has a supervisor, the same program started as `supervise <operation directory>`. It
belongs to no helper, so a command goes on when the login ends, and the next helper finds it.

- The supervisor adopts every process whose parent ended. The outcome is recorded when the command's
  own process ends; the supervisor stays until nothing it started is left.
- Ending a command asks all of its processes first and kills them after 5 seconds. The reasons are a
  request, the timeout of a foreground command, 7 days without a login, and the server ending its
  processes, for example at logout.
- Of each output stream the first and the last 32 MiB are kept. What is missing in between, or was
  lost because the disk was full, is counted. Memory use does not depend on the amount of output.
- The supervisor sleeps until something happens. It holds a lock on `guard` in the operation's
  directory, and does not pass it on; the lock tells whether it lives.
- If the supervisor is killed, the outcome is unknown. Processes that carry the operation's mark in
  their environment, or descend from one that does, are ended on request. Those that only share the
  Linux session number are listed, and ended only when the user picks them. Neither is looked for
  after a restart of the server.
- Commands get the environment of the account's login shell and no standard input.

A process that cleared its mark and also started its own Linux session cannot be found again once
the supervisor is gone. A supervisor killed by force can no longer enforce any time limit.

Whether the server ends the processes of a login is read from systemd's login manager. When that
does not answer, the result is "unknown", never "keeps them".

## Uploaded directories

`~/.ora-remote/skills/<name>-<digits>` holds one directory per content, shared by all connections of
the account. Agents have to repeat this path without a mistake, so it is short: the name of the skill,
reduced to letters, digits, `_` and `-`, and the first 8 digits of the digest. The file
`<name>-<digits>.loaded` beside it holds the whole digest, which alone identifies the content. If the
short name is taken by another content, more digits are used. Directories of earlier versions, named by
the whole digest, are not used any more and are removed like all others. An upload is collected in `skills/.staging` and renamed once every file matches the
manifest. Every use verifies the copy again; a modified one is uploaded anew. A helper removes
copies nobody loaded for 14 days when it starts, unless a command of the account is running.

`~/.ora-remote/bin/<version>` holds the installed helpers. A version is removed when no connection
used it last, no process runs it, and it is older than a day.

## Building

The server may be offline and lack any particular system library, so the shipped program is
statically linked. No cross toolchain is needed:

```bash
task build:remote-helper
```

On other systems than Linux the crate compiles to a program that only reports that it cannot run.

## Tests

`cargo test -p ora-remote-helper` drives the real program over pipes. Debug builds can be killed or
paused at named points through `ORA_REMOTE_HELPER_FAULT`, and their limits shortened through
`ORA_REMOTE_HELPER_LIMITS`; release builds ignore both.
