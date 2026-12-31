# ora-remote-operations

This computer's record of the edits, writes and commands it asked servers to do, stored in the
table `remote_operations`. `ora-remote` keeps the connection up; this crate makes sure that a lost
connection never leads to doing something twice, or to claiming a result nobody can prove.

- **Record first**: an operation is committed here under a new id before it is sent. It is sent
  once. Whether it ran is afterwards only a matter of asking.
- **An outcome is final**: reports may arrive late, twice or out of order, so `rules` only ever
  moves an operation forward.
- **Saved, then acknowledged**: the server may drop output and changed lines once it is told that
  the outcome is saved here.
- **Check, then accept**: after every login `check` collects what the server knows about everything
  still open, stores all conclusions in one transaction, and only then lets new writes and commands
  through. Reads do not wait for it.
- **Missing is not always proof**: an operation the server does not know was not executed only if
  the server's record is the one it was sent to and has lost nothing. The record's identity, and
  the operation it is known to have registered last, tell. Which one is last follows from the
  number the server gave it, not from any clock. Otherwise the outcome is unknown.
- **Unknown holds the session**: until `mark_told` says that the agent knows, nothing new begins.
- **A wish to stop is stored first** and carried out as soon as the server can be told, after the
  check of the next login if need be. Until the server confirms it, it is pending. What the user
  wanted to stop stays marked, so that nobody starts it again unasked.
- **Read before changing**: `reads` remembers per session which parts of which content its agent was
  shown, so this crate, not the caller, tells the server which file with what content a change may
  replace. An edit needs any part of the present file, replacing all of it needs every part. It is
  kept in memory: a new context, another agent or a restart begins with nothing read, and a change
  that an earlier context asked for does not profit from what the new one reads.
- **Unknown is not over**: a command whose record the server cannot read has an unknown outcome,
  but as long as it runs it stays listed and can be stopped, even if this computer has no record of
  it either.
- **One record holds up nothing else**: the check after a login is repeated until it succeeds, and
  says why it fails. A single operation that still cannot be read after three attempts is unknown.
- **Callers give up freely**: an operation belongs to a background task. A dropped future changes
  nothing about it.

`dispatch` admits, records and sends. `access` follows one connection through its logins. `files`
reads files and looks up what was read before a change. `stopping` ends the commands of a turn, a
deleted session or a connection. `waiting` waits for outcomes and reads output. The crate knows
sessions and turns only as ids and decides nothing about agents.

The tests that matter run against the real helper, in `apps/ora-remote-helper/tests/operations`.
