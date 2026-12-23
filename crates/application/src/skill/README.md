# Skill Application Module

This module implements transport-independent use cases for reusable skill records and their
on-disk packages.

## Responsibilities and boundaries

- Creation assigns a `SkillId`, applies backend timestamps, validates the domain entity, and
  atomically persists the database row together with a minimal `SKILL.md` under
  `<skills_root>/<name>/`.
- Get and list operations expose every visible catalog row and report `availability` from
  the on-disk package. A missing directory, missing root `SKILL.md`, or `SKILL.md` that
  cannot be loaded as YAML front matter marks the skill unavailable instead of deleting
  it or failing the request. A package read failure degrades that single skill to `unknown`
  with a warning instead of failing the whole list. The storage port's `Ok(None)` strictly
  means the manifest is absent: metadata failures other than absence and failures while
  reading the manifest bytes surface as errors, so an unreadable package is never reported
  as a deleted skill. `NotFound` and `NotADirectory` (a plain file where the package
  directory is expected, which Windows already reports as `NotFound`) both mean absent.
  The storage root itself has its own reachability check: a missing root is an empty formal
  tree, while other metadata errors (for example a disconnected network drive or revoked
  permissions) are reported as a root-level failure (`ListSkillsResponse.storage_root_reachable`
  is `false`), logged once, and reported as `unknown` for local rows instead of masquerading as
  an empty directory. Windows drive and network failures whose kind is `NotFound`
  (`ERROR_INVALID_DRIVE` 15, `ERROR_BAD_NETPATH` 53, `ERROR_BAD_NET_NAME` 67) are unreachable
  roots too, never absent trees. Known boundary: a disconnected Windows network drive that
  still maps to `NotFound` per package reads as unavailable rather than unknown.
- Creating or importing the same name as an unavailable skill restores that row's package
  while keeping its identifier. The same write against an `unknown` row is refused until that
  package can be read again, so a read failure is never repaired by overwriting a package
  that may still hold content. Incomplete leftover directories may be cleared first. A
  complete untracked package is left in place at startup and when renaming onto that name;
  creating or importing an unclaimed name replaces any leftover at that path through a
  journaled swap so a failed persist restores the original package. Delete still succeeds
  when the formal directory is already gone.
- Update preserves identity and creation time, copies the existing package into a transaction
  staging directory, rewrites only the manifest (preserving unknown front matter values and the
  Markdown body), renames the formal directory when the name changes, and keeps the database and
  filesystem in sync atomically. Package files the user did not modify are preserved.
- Delete soft-deletes the record and moves the formal directory into a transaction backup
  atomically.
- `SkillStorage` isolates every filesystem mutation behind a statically dispatched port. The
  default `FilesystemSkillStorage` keeps staging, compensation backups, and journal markers under
  the reserved `<skills_root>/<.ora-staging|.ora-backup|.ora-journal>` directories so renames stay
  on one filesystem and interrupted transactions can be recovered at startup. Each journal records
  the immutable skill id so recovery attributes an in-flight directory to that identity rather
  than to any visible row that happens to share the user-facing name. Swap journals for owned
  packages also record the prior database version so a same-name update can distinguish an
  uncommitted row write from
  a fully committed or superseded update.
- `SkillRepository` supplies case-insensitive name lookups used for global uniqueness and import
  conflict detection. The active-name unique index is the only atomic arbiter of a name claim, so
  a create it rejects is reported as `SkillNameClaimedError` and callers map that to their own
  permanent conflict instead of a retryable storage failure.
- A destination claimed by another in-flight package transaction is a `SkillFolderConflict`,
  whether the journal is observed before promotion or the rename loses its final race. A static
  untracked package remains recoverable through a journaled swap, while a missing formal directory
  that a mutation still expected is `SkillStorageInconsistent`.
- Domain validation (`ora-domain::Skill`) enforces the ASCII slug name rules and the 4096-byte
  description limit shared by create, update, and import.
- Power-loss durability is part of package atomicity. Package files, journal markers, and
  directory promotes are flushed before the database commit so the remaining crash window is
  "directory exists, row not yet committed", which startup reconciliation already repairs by
  removing unowned packages. SQLite uses `synchronous=FULL`, so a COMMIT that has already
  returned survives power loss. A crash after the directory promote and before that COMMIT
  returns still leaves an unowned directory, which reconciliation removes. Mutation-time
  directory fsync is a hard error on Unix; startup recovery treats an unsupported directory fsync
  as best-effort so restoring a valid backup cannot permanently block startup. Windows cannot
  reliably flush directory metadata, so that flush is best-effort there.

## Atomicity and recovery model

Atomicity across the two stores is provided by the journal and startup recovery, not by a database
transaction that spans both. Every mutation stages its package, writes a `Prepared` journal marker,
promotes the formal directory, marks the journal `Swapped`, writes the database row, and only then
clears the journal and its compensation artifacts. A failed database write compensates by rolling
the directory back from the backup.

Consequently no SQLite transaction is ever held open across a filesystem promote: the row write is
a single statement that runs after the rename returns. This bounds write-lock hold time to that one
statement, so a slow or network-backed skills root cannot starve unrelated catalog writers into the
pool's busy timeout. The cost is that a crash between the promote and the row write leaves a
recoverable inconsistency on disk rather than an impossible one, which is why every mutation must
write its journal marker before touching the formal tree and why startup blocks on
reconciliation before serving requests. Reconciliation tolerates per-item failures: a package
that cannot be read is kept in place with a warning, and a leftover directory that cannot be
removed is left in place with a warning and retried on the next startup, while unrelated
leftovers are still reclaimed. Only directories without a root `SKILL.md` are removed, so a
partially deleted leftover is still classified as an incomplete leftover on the next startup
rather than as a package. An unreachable storage root is diagnosed once at startup and left
untouched: no catalog rows or directories are removed until the root can be inspected again.
While that reconciliation is deferred, local writes (create, update, delete and import) are
refused; the first write after the root becomes reachable runs reconciliation under a gate
before touching packages, so a journal from an interrupted transaction is resolved before a
new package can take a name it still claims.

## Invariants

- Committed skill directory names and reserved transaction directory names occupy disjoint
  namespaces. Domain validation (`ora_domain::validate_skill_name`) refuses every dot-prefixed
  name, and this module's reserved directories (`STAGING_DIR_NAME`, `BACKUP_DIR_NAME`, and
  `JOURNAL_DIR_NAME`, re-exported from `ora-domain`) are all dot-prefixed. Otherwise a skill would
  be promoted onto a transaction root and startup reconciliation would delete its package while
  sweeping leftovers.
- A new reserved directory therefore only needs a leading dot to become unclaimable by a skill
  name — no separate allow/deny list to keep in sync.

See the [ora-application overview](../../README.md) and the
[skill_import module](../skill_import/README.md).
