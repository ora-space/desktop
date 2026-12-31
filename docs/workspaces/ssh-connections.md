# SSH connections

English | [中文](ssh-connections.zh.md)

A saved SSH connection lets Ora log in to a Linux server and keep one stream to a small program there,
`ora-remote-helper`. The agent stays on the user's computer. Adding servers is switched off in the
interface (`SSH_CONNECTIONS_AVAILABLE`) until projects on a server can be opened.

The rules and their reasons are decided in the specs ADR
[One system `ssh` process per remote connection, with a fixed identity](https://github.com/ora-space/specs/blob/main/decisions/desktop/core/remote-workspace/connection/0-one-ssh-connection-with-fixed-identity.md). This page only says
where the code is and how far it goes today.

## Where things live

| Part                                                | Owns                                                                                                            |
| --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| `crates/remote`                                     | Starting the system's `ssh`, the login, the askpass program, preparing the server, the states of one connection |
| `crates/remote-protocol`, `apps/ora-remote-helper`  | The messages on the stream and the program on the server                                                        |
| `crates/backend/src/remote_connection`              | The list of connections, changing and deleting them, open questions, what the interface sees                    |
| `crates/db`, `remote_connections`                   | Address, user, login method, confirmed host key, whether a credential is saved; never the credential itself     |
| `apps/desktop/src-tauri/src/remote_connection`      | The system's secure store, the embedded programs, ending connections at exit                                    |
| `packages/app-shell/src/features/remote-connection` | The settings page and the login dialog                                                                          |

## Logging in

- Ora starts the system's `ssh`, one process per connection, and never reads or writes the user's
  `known_hosts`. The user's configuration applies except for what Ora decides itself: the user name, the host key
  check, the login method and the chosen key. A configured jump host or proxy command is refused
  before anything is contacted.
- `ssh` asks through `ora-askpass`. Ora carries that program inside itself, writes it to a private
  directory at the first login, and checks it before every login. Starting Ora writes and starts
  nothing for SSH. The first login also removes private directories a crashed Ora left behind, but
  only those that provably belong to the current user and that no other user can change: by owner
  and mode on Unix, by owner and access list on Windows. The program reaches Ora through a channel
  only the current user can open. A secret never appears in arguments, environment variables or
  files.
- A first login shows the fingerprint. The confirmed host key is stored with the connection, and a
  different one ends every later login before a secret is sent. There is no way to ignore that.
- A password, or the passphrase of a chosen key file, is stored in the secure store only when the
  person asks for it and only after it worked. Once refused it is out of use for good, even when
  the store does not delete it; the next start tries again.
- The password can be typed into the forms for adding a server and for changing its login. The
  interface keeps it in memory only and answers the login that follows with it once, instead of
  opening the dialog. It is never part of the connection's settings.

## States

`Connection` publishes one state that every view shares. Only `Connected` allows work on the server.
An automatic login never asks anything and ends in `LoginRequired` instead. A connection that was
up is restored without a limit; one that was never up fails, and the person decides when to retry.
Opening a project (`Connection::open`) therefore starts a login only from `Disconnected`, never
from `Failed` or `LoginRequired`. Restoring also stops in `Failed` (`PasswordUnjudged`) after three
logins that sent the saved password and were cut off without a verdict, because the server may lock
the account. The password stays saved, and a successful login starts the count again.
`LoginFailure` and `PreparationFailure` name the step and the cause, so that a problem on the
server is never reported as a wrong password.

`ConnectionStatus` also tells who is behind the state. `by_person` is set while an attempt the person
started or joined runs, and while the connection it made is up. `person_turns` changes whenever the
connection starts or stops waiting for the person, attempts of theirs included. Whoever compares the
value from before a failure with the one after `Connected` therefore learns whether the connection
came back by itself, even when a state was too short to be seen. Going back to the old address
after a failed change counts as automatic. `RemoteConnections::status` follows a connection without
starting anything.

A test (`RemoteConnections::test`) waits at most 60 seconds for the login and then reports that the
server does not answer. The time in which the person is being asked something does not count, and
neither does the time after the login, where the helper may still be uploaded. The attempt itself
goes on, because it may belong to a connection that is being restored.

The backend publishes `AppEvent::RemoteConnectionChanged` whenever the state, the open question or
the stored connection changes. The interface then reads the list again.

## Adding a server

The dialog tests a draft, a connection that is stored with `is_draft` and listed apart from the saved
ones. The rules are in `remote_connection/draft.rs`:

- Testing again replaces the draft, so every test logs in from the beginning. The confirmed host key
  is taken over only while host and port stay the same; otherwise the fingerprint is asked for again.
- "Save" keeps the draft, which stays logged in.
- Leaving the dialog discards it together with its credential. If it is logged in, what the login left
  on the server is removed first. Ora also does that when it exits.
- Drafts left behind by a crash are removed at the next start. Their record on the server stays there,
  because only their login could reach it.

## Changing and deleting

- A new address is stored only after the server there showed the confirmed host key. Otherwise the
  old address stays, and a connection that was up goes back to it.
- Changing the login method or the key removes the credential that no longer applies. The interface
  says so when the secure store does not remove it, as it does for forgetting a credential and for
  deleting a connection.
- Before a connection that a project or session uses is deleted, the dialog names them. They stay
  after the deletion unless the user has them deleted along with it; one choice covers these
  projects, their sessions and what Ora keeps on the server. It is off by default while
  something uses the connection. A request that
  does not say the connection may be in use is refused: the transaction that deletes it checks
  again and names the dependents, so nothing that started using it a moment ago is cut off
  unseen.
- A project whose connection was deleted is marked "Server deleted". Its sessions can still be
  read, but no session is started or continued in it and its files cannot be listed or read; the
  backend refuses with `remote_connection_deleted`. An Agent that was running is told that the server is gone for good.
- The same choice removes what Ora keeps on the server, and it is on by default while nothing
  uses the connection. The rules are in "Deleting sessions,
  projects and connections" of [the tools of server projects](../agents/remote-tools.md).

## The embedded programs

`task build:ssh-programs` builds `ora-askpass` for this system and `ora-remote-helper` for Linux on
x86_64 and ARM64, and Desktop's build script embeds them. `task run:desktop` and packaging run it.
A build without them still works, but every SSH login reports that the program is missing.

## Tests

`cargo test -p ora-remote` logs in to a server inside the test process with passwords, keys and
passphrases, and on Unix also to the system's `sshd`. It needs no network. A missing `sshd` fails
the tests; nothing is skipped silently.
