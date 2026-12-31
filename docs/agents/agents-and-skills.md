# Agent Definitions and Skills

English | [中文](agents-and-skills.zh.md)

Besides the agent runtimes that plugins supply, Desktop keeps two user catalogs: **agent
definitions** (configurable roles a workflow node or chat can adopt) and **Skills** (reusable
instruction packages delivered to sessions by storage path). Both are namespaced by `(namespace, name)`
with case-insensitive visible names; local entries use the `local` namespace, and soft-deleted rows
do not reserve a name.

Roles and Skills preview up to six entries. Choose Show all below the preview to scroll through the list. Choose Collapse list at the end to return to the preview. Press Ctrl+F to search all names and descriptions. Esc clears the search and restores the previous scroll position. Newly created entries appear at the top.

## Agent definitions

An `AgentDefinition` is a namespaced name, a description and Markdown content, stored in the
`agents` table. The `agent` operations are plain CRUD (`createAgent`, `getAgent`, `listAgents`,
`updateAgent`, `deleteAgent`); delete is a soft delete. Definitions are configuration records only:
they do not discover models, spawn CLIs or own session lifecycle. The Settings UI presents them as
Roles. Workflow Agent nodes reference them, and run creation freezes the resolved role into the run,
see [Workflow runs](../workflows/workflow-runs.md).

`prepareAgentImport` and `commitAgentImport` import a Markdown agent file (at most 1 MiB, YAML front
matter with `name` and `description`) into the `local` namespace. On a name conflict the commit
needs an explicit `skip` or `overwrite` decision plus the conflicting row's id and `updatedAt` from
preparation; if that row changed in between, the result is `stale_conflict` and nothing is written.

## Skills

A Skill is a catalog row plus an on-disk package `<data root>/atoms/skills/<name>/` whose root holds
`SKILL.md` with YAML front matter. `Skill.source` is `local` or `plugin { pluginId, origin }`: plugins
can ship Skills, which are imported into the catalog with their origin recorded. A plugin Skill
inherits its plugin's `origin` (local package / official / marketplace; a `local` Skill is shown as
"user" and has no plugin origin); the marketplace label
is display text computed per query to tell namesake sources apart, never an identity to match on.
Names are single ASCII slug segments that never start with `.`, and descriptions are at most 4096 bytes.

Installed Skill plugins can declare public and secret settings for scripts. See
[Skill plugin configuration](skill-configuration.md) for declarations, startup environment snapshots,
restart behavior and security boundaries.

- `availability` is computed from the package. A missing package directory, a missing root
  `SKILL.md`, or a manifest that fails to parse is `unavailable`. Creating or importing a
  Skill with the same name can restore that package and keep its id. An I/O error while
  inspecting or reading the manifest is `unknown` instead. The rest of the list still loads,
  and the user can retry the read. When the list refetch itself fails, the read-failure banner
  keeps a retry action so the user does not have to reopen Settings. Creating, importing or
  updating a Skill with the same name as an `unknown` row is refused until that package can be
  read again, so a read failure is never repaired by overwriting a package that may still hold
  content. An import preview records a candidate with such a same-name package as `unreadable`
  with a reason while previewing the other candidates; committing that candidate reports a
  failure without touching the package. The storage root has its own reachability check: a root that cannot be inspected
  (for example a disconnected network drive) is diagnosed in the startup log, reported as
  `storageRootReachable: false` in the Skills list, and shown as a storage-folder warning in
  Settings instead of being treated as an empty directory or counted as individual package
  failures. Windows drive and network errors that surface as `NotFound` (15, 53, 67) count as
  unreachable roots. While a skipped startup reconciliation is still pending, local Skill
  writes (create, update, delete and import) are refused; the first write after the root
  becomes reachable runs reconciliation first, so an old journal cannot delete a package
  created in the meantime. Known boundary: a disconnected Windows network drive that still
  reports `NotFound` per package reads as `unavailable` rather than `unknown`.
- Session catalogs treat an unreadable package as unknown rather than deleted: while its package
  cannot be read, a Skill already announced to a session is not announced as removed, and an
  unannounced one is not added.
- Create writes the row and a minimal `SKILL.md` together. Update stages a copy, rewrites only the
  manifest (keeping unknown front matter and the body), renames the directory when the name
  changes and keeps unmodified package files. Delete soft-deletes the row and moves the directory
  into a transaction backup. Deleting a local Skill and importing a same-named local Skill again
  restores the most recently deleted local row's catalog ID and created time (advancing
  `updatedAt`) instead of minting a new ID, so existing workflow bindings, published snapshots and
  frozen runs keep resolving when the package comes back. A user-confirmed `import_local` decision
  over a same-named plugin restores that retired local row as well; ready and renamed imports still
  reject a plugin name claim.

### Package atomicity

Atomicity across SQLite and the filesystem comes from a journal and startup recovery, not from a
transaction spanning both. Every mutation stages its package under the reserved
`<skills root>/.ora-staging`, writes a `Prepared` marker under `.ora-journal`, promotes the formal
directory, marks the journal `Swapped`, writes the row and only then clears the journal and backups
(`.ora-backup`). A failed row write rolls the directory back. No SQLite transaction is held open
across a rename, so a slow Skills root cannot starve other writers.

Package files, journal markers and directory promotes are flushed before the row is committed, and
SQLite runs with `synchronous=FULL`, so the only crash window left is "directory exists, row not
committed", which startup reconciliation repairs by removing unowned packages. Packages that
cannot be read are kept in place with a per-item warning: a read failure neither aborts
reconciliation nor deletes a directory that may still hold a package. A leftover directory that
cannot be removed is likewise left in place with a per-item warning and retried on the next
startup while the remaining leftovers are still reclaimed. When the storage root itself
cannot be inspected, startup diagnoses the root once and leaves catalog rows and directories
untouched until it becomes reachable again; local writes retry that reconciliation behind a
gate and are refused while the root stays unreachable. Mutation-time
directory fsync is a hard error on Unix and best effort on Windows. Startup blocks on this reconciliation before serving requests.

Details are in [`crates/application/src/skill/README.md`](../../crates/application/src/skill/README.md).

### Importing Skills

Skill import is a two-phase session over one folder tree or one archive (`.zip`, `.skill`,
`.tar.gz`, `.tgz`):

1. `prepareSkillImport` takes the local path chosen in the system picker (Desktop reads the files,
   so up to 200 MiB never crosses IPC), materializes a validated snapshot in OS temp storage,
   discovers non-overlapping `SKILL.md` boundaries and parses each manifest. It never touches formal
   storage.
2. `getSkillImport` previews every candidate as `ready`, `conflict` (same name as a usable local
   Skill, offering `skip` or `overwrite`), `plugin_conflict` (same name only in installed plugins,
   offering `skip`, `import_local`, or `rename`), `invalid`, or `unreadable` (an existing same-name
   package could not be read; the candidate carries a reason while the rest still preview). The
   preview reports the content digest comparison for each same-name plugin and recommends skipping
   plugin-only conflicts. Candidates matching both sources belong to the local conflict section.
   A candidate whose same-name local package is unreadable stays `unreadable` even when the name
   also matches installed plugins; the preview lists those plugin names without recommending a
   skip.
3. `commitSkillImport` requires a decision for every conflict in its own section, freezes the
   decisions and imports in the background in stable path order. Plugin-set or digest drift for
   plugin-only conflicts, newly installed same-name plugins for ready candidates, and occupied
   rename targets produce a per-candidate `staleconflict`. Ready and renamed imports also check
   plugin name ownership atomically with the local catalog write, rolling back promoted files if a
   plugin claimed the name after the earlier check. A renamed import updates the Skill name
   in its stored `SKILL.md`. Each Skill is promoted atomically with its row, and one
   failure never rolls back its siblings; an `unreadable` candidate fails without touching its
   package. An accepted commit cannot be cancelled; retrying with the
   same decisions replays the stored results.
4. `cancelSkillImport` ends a session that has not committed.

Sessions live in memory and expire; completed sessions keep lightweight results for a retention
window. Archive safety (zip-slip, encrypted and special entries, portable case conflicts, entry and
byte budgets) belongs to `ora-utils::archive` and `ora-utils::path`; Skill limits and manifest
parsing belong to `ora-skill-package`. Plugin surfaces can trigger the same import from a download,
see [Surfaces](../plugins/surfaces.md#downloads).

## How Skills reach agents

Ora delivers installed Available Skills from their storage locations directly, without writing files
into any Workspace:

- Local Skills live at `<data root>/atoms/skills/<name>/SKILL.md`, and plugin Skills live at
  `<ora home>/plugins/installed/<namespace>/<name>/<version>/assets/<skill>/SKILL.md`. Same-named
  Available Skills remain distinct entries by `SKILL.md` path.
- `ora-agent-runtime` prepends `<available_skills>` (names, descriptions, and native absolute
  `SKILL.md` paths) to the first user prompt of a live session (after any leading `/command` text
  block) and resends it after cold `session/load`, reopened stopped sessions, or reported
  compaction. Mid-session installs, upgrades, renames, or uninstalls send only a `<available_skills_update>`
  path delta on the next prompt without interrupting turns or restarting agents.
- A Skill picked from the composer's `/` menu keeps its catalog ID beside the `$name` in the text.
  The send request carries these picks as `selectedSkills`, in mention order, and the backend
  appends a `<selected_skills>` block with each one's current `SKILL.md` path to what the agent
  receives, so same-named Skills stay apart. That copy writes a picked mention as `[skill 1: name]`,
  because Codex expands `$name` from its own Skill folders first and would follow a namesake there.
  For the same reason, the transcript sent after switching agents or rebuilding a session writes
  catalog Skills as `[skill: name]`, including inside code, which Codex expands as well.
  The recorded turn and the chat keep only the user's own text. If a picked Skill was uninstalled or
  its package is broken, the whole message is refused with `selected_skill_unavailable` and returns
  to the composer; Ora never falls back to a namesake. A hand-typed `$name` carries no pick and is
  sent as plain text.
- For a project on a server the catalog holds ids, names and descriptions but no local path, and
  changes are found by id. The Agent loads a Skill by its id with a tool, and the readable roots below
  are not passed. A Skill picked from the `/` menu likewise goes as its id with the name of the tool.
  See [Tools for projects on a server](remote-tools.md#skills).
- When an agent advertises `sessionCapabilities.additionalDirectories`, `session/new` and
  `session/load` also pass the two readable storage roots plus `_meta["ora/skillDirectories"]`.
- A workflow Agent node's Skill bindings freeze only `{ node_id, skill_id, invocation_name }` and
  resolve the live storage `SKILL.md` path at dispatch as required invocations, not an allowlist.
