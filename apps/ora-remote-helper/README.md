# ora-remote-helper

The program Ora uploads to a Linux server and runs there over SSH. It reads, searches and changes
files and stores uploaded directories. It speaks only the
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
paused at named points through `ORA_REMOTE_HELPER_FAULT`; release builds contain no such points.
