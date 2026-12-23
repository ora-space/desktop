# ora-remote-helper

The program Ora uploads to a Linux server and runs there over SSH. It reads, searches and changes
files, runs commands and stores uploaded directories. It speaks only the
[remote protocol](../../crates/remote-protocol/README.md) over its standard input and output,
listens on no port, and knows nothing about agents, tool protocols or approvals.

`ora-remote-helper serve` serves one stream. It ends with the stream, on request, or after 90
seconds without a message.

## Files

- A path is resolved first and then used through the resolved object, so a link that changes
  meanwhile cannot lead a restricted request out of its directory.
- Only UTF-8 text is read and changed. Files up to 10 MiB carry a digest of the whole file; larger
  ones can be read in slices but not changed.
- A change writes the complete new content to a temporary file in the same file system, takes the
  lock that all changes of the connection share, compares the file with the digest the change was
  based on once more, and renames. A new file is created without replacing one that appeared
  meanwhile.
- Owner, group, permissions and extended attributes are kept as far as the account may set them.
  Other hard links to a replaced file keep the old content.
- Another program can still act between the last comparison and the rename. The lock only binds
  changes made through the same connection.

## Searches

Searches walk in path order with one thread. They respect ignore files unless asked otherwise,
never enter `.git`, and follow no links. A reply names the files it could not search (binary,
unreadable, or with a line above 1 MiB) and says when a limit ended it.

## Commands

Each command has a supervisor, the same program started as `supervise <operation directory>`. It
belongs to no helper, so a command goes on when the login ends, and the next helper finds it.

- The supervisor adopts every process whose parent ended. The outcome is recorded when the
  command's own process ends; the supervisor stays until nothing it started is left.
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

`~/.ora-remote/skills/<digest>` holds one directory per content, shared by all connections of the
account. An upload is collected in `skills/.staging` and renamed once every file matches the
manifest. Every use verifies the copy again; a modified one is uploaded anew.

## Building

The server may be offline and lack any particular system library, so the shipped program is
statically linked. No cross toolchain is needed:

```bash
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --release -p ora-remote-helper --target x86_64-unknown-linux-musl
```

On other systems than Linux the crate compiles to a program that only reports that it cannot run.

## Tests

`cargo test -p ora-remote-helper` drives the real program over pipes. Debug builds can be killed or
paused at named points through `ORA_REMOTE_HELPER_FAULT`, and their limits shortened through
`ORA_REMOTE_HELPER_LIMITS`; release builds ignore both.
