# ora-utils::archive

Safe materialization of untrusted archives and folder trees, and streaming ZIP creation for
exporting files that other writers may still be appending to. Enabled with the `archive` Cargo
feature.

## Responsibilities

- `ArchiveFormat` derives the container format from a file extension; extraction re-validates
  the content signature and rejects mismatches or corrupt structures before writing anything.
- `extract_archive` extracts `.zip` (including `.skill`) and `.tar.gz` / `.tgz` archives, and
  `copy_tree` materializes a local folder, both into a caller-owned destination directory and both
  returning an `ExtractedTree` listing of validated files.
- `FileExecutability` records whether each materialized file was made executable, which is what
  lets a package ship a runnable binary rather than only data.
- `ExtractLimits` bounds the raw archive size, cumulative extracted bytes, entry count, and entry
  path shape (`RelativePathLimits`).

- `ZipExport` builds a ZIP in a same-directory temporary file and renames it over the destination
  only in `finish`, so the destination holds the previous file or a complete archive. `add_file`
  copies a regular file below a caller-named root through a fixed buffer, up to the length it had
  when the copy began (`EntryTail::WholeLines` also drops a half-written final line), refusing
  links and reparse points on the way. A source unusable before its entry starts is
  `AddEntryError::Unavailable` and may be skipped; a failure after the entry started is
  `AddEntryError::Failed`, poisons the writer and must fail the export. Entries use ZIP64 headers.

## Key invariants

- Every entry path is a validated `StrictRelativePath` before it is written; zip-slip, traversal,
  absolute, and platform-unsafe names reject the whole tree.
- Encrypted archives, symlinks, hard links, devices, FIFOs, and sockets reject the whole tree.
  Folder copies skip symlinks and reject other special files.
- Paths that collide after NFC case folding reject the whole tree so the result is portable to
  case-insensitive filesystems.
- Executability is normalized, never preserved: only an entry's execute bits are read, and
  honoring them writes a fixed `0o755`, so setuid, setgid, and sticky bits can never survive
  extraction. Non-executable files are materialized as `0o644` so the process umask cannot change
  the tree's permissions. Windows records no execute bit, so trees materialized there are never
  executable and a ZIP written without Unix modes yields ordinary data on every host.
- Archives are bounded by an expansion budget of `min(max_total_bytes, max(10 MiB, size * 100))`;
  folder copies are bounded by the flat `max_total_bytes`.
- Any failure aborts the whole tree; callers own cleanup of the destination directory.
