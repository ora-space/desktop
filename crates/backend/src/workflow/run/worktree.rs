//! Worktree baseline capture and the file-change projection derived from it.
//!
//! Separated from node dispatch because these are provenance, not execution: a node runs to
//! completion whether or not a baseline could be taken, and every failure here degrades to an
//! empty diff rather than to a failed node. Keeping that rule in one place is what stops a
//! missing snapshot from being read as an empty worktree in which every file is new.

use super::executor::NodeExecutionError;
use gitlancer::{CliGitRunner, GitCommand, GitEnv, GitExecError, GitIntent, GitRunner};
use ora_application::{AgentCompletion, FileChange};
use ora_domain::WorkflowNodeRunId;
use ora_utils::hash::sha256_hex;
use ora_utils::path::{CanonicalPathRoot, PathContainmentError, PortableRelativePath};
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

/// Total bytes of tracked-file content a worktree baseline may hold before capture aborts.
///
/// A baseline is execution provenance, not a prerequisite for running a node: exceeding this cap
/// aborts the snapshot and the node continues with an empty diff, rather than copying an unbounded
/// amount of repository content to disk.
const MAX_BASELINE_BYTES: u64 = 64 * 1024 * 1024;

/// A declared file larger than this is digested instead of loaded whole, so an explicit
/// declaration never turns a completion check into an unbounded allocation.
const MAX_INLINE_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Total bytes of declared-file text content captured into one baseline/diff observation.
///
/// A broad declared glob can match many small UTF-8 files. This cap keeps their cached text at the
/// same 64 MiB order as the ordinary snapshot; matches after the budget is spent are represented by
/// a streaming digest instead, preserving deterministic change detection without unbounded memory.
const MAX_INLINE_DECLARED_BYTES: u64 = MAX_BASELINE_BYTES;

/// One file's captured content, represented without assuming text.
///
/// The untagged wire form keeps old baselines readable: a string is text and `null` (the outer
/// `Option`) is a missing/deleted file. Binary files store a digest so two different bytes are a
/// change even though neither can produce a line diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum WorktreeFile {
    /// UTF-8 content, which still supports the existing line-count presentation.
    Text(String),
    /// Non-UTF-8 content identified by its SHA-256 digest.
    Binary { sha256: String },
}

impl WorktreeFile {
    /// Returns the content digest regardless of whether the file is cached as text or a digest.
    fn content_digest(&self) -> String {
        match self {
            Self::Text(content) => sha256_hex(content.as_bytes()),
            Self::Binary { sha256 } => sha256.clone(),
        }
    }

    /// Reports whether two captures represent the same bytes, even across text/digest forms.
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.content_digest() == other.content_digest()
    }

    /// Counts display lines for a file, using one unit for binary content.
    fn line_count(&self) -> u64 {
        match self {
            Self::Text(content) => content.lines().count() as u64,
            Self::Binary { .. } => 1,
        }
    }
}

/// One loaded baseline plus whether it predates binary digests.
///
/// Older builds stored every non-UTF-8 file as `null` because they only read text. A `null` entry
/// in such a baseline cannot prove a binary file is unchanged, so the completion check must
/// degrade that declaration to a warning instead of inventing a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeBaseline {
    pub files: BTreeMap<String, Option<WorktreeFile>>,
    pub legacy: bool,
    /// What the captured file set covers; declared-only baselines must not drive a full diff.
    pub scope: BaselineScope,
    /// Git-ignored paths observed at node start; `None` means the range was not recorded.
    pub ignored: Option<BTreeSet<String>>,
}

/// How much of the workspace a persisted baseline actually observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BaselineScope {
    /// The normal Git-visible snapshot plus any declared files; a full diff is meaningful.
    Full,
    /// Only the files named by `completion.files`; usable for their gates, never for a full diff.
    Declared,
}

/// Persisted wire shape; the untagged legacy arm keeps pre-digest baselines readable.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredWorktreeBaseline {
    Legacy(BTreeMap<String, Option<String>>),
    Versioned {
        version: u32,
        #[serde(default)]
        scope: Option<BaselineScope>,
        files: BTreeMap<String, Option<WorktreeFile>>,
        #[serde(default)]
        ignored: Option<BTreeSet<String>>,
    },
}

/// New baselines carry an explicit version so legacy `null` entries can be told apart.
#[derive(Serialize)]
struct PersistedWorktreeBaseline<'a> {
    version: u32,
    scope: BaselineScope,
    files: &'a BTreeMap<String, Option<WorktreeFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored: Option<&'a BTreeSet<String>>,
}

/// Captures every worktree-visible regular file (tracked and untracked, gitignore-respecting) as
/// worktree-relative path → content, or `None` when git/root resolution is unavailable or the
/// content exceeds [`MAX_BASELINE_BYTES`].
///
/// Unlike `git status --porcelain`, which folds untracked directories into a single `?? dir/`
/// entry and omits clean tracked files, `git ls-files -co` expands both: a node that creates
/// files inside a new directory (e.g. `openspec/...`) or edits an already-committed file for the
/// first time still shows up in the before/after delta. `None` deliberately means "no baseline is
/// available", never "the tree was empty", so callers report no diff instead of treating the whole
/// tree as new.
///
/// Every candidate is resolved against a canonical workspace root *before* it is read, so a
/// symbolic link that escapes the workspace never causes outside content to be read. Directories
/// and gitlinks are not files and are left out rather than being counted as an existing file.
pub(crate) fn capture_worktree_snapshot(
    worktree_root: &Path,
) -> Option<BTreeMap<String, Option<WorktreeFile>>> {
    let root = CanonicalPathRoot::new(worktree_root).ok()?;
    let listing = git_path_listing(
        worktree_root,
        &["ls-files", "-co", "--exclude-standard", "-z"],
    )?;
    let mut snapshot = BTreeMap::new();
    let mut total_bytes: u64 = 0;
    for path in listing.split('\0').filter(|entry| !entry.is_empty()) {
        match capture_entry(&root, path, &mut total_bytes) {
            Ok(Some(entry)) => {
                snapshot.insert(path.to_string(), entry);
            }
            Ok(None) => {}
            // Exceeding the cap aborts the whole snapshot; a partially captured tree would make
            // unrelated paths look added or deleted.
            Err(()) => return None,
        }
    }
    Some(snapshot)
}

/// Captures the baseline a completion check needs: the normal diff snapshot plus declared files
/// that Git ignores or that an oversized sibling would otherwise hide.
///
/// A declared-only baseline is still useful when the full snapshot exceeds its budget: the
/// declaration names the files the author cares about, and those are captured directly.
pub(crate) fn capture_completion_baseline(
    worktree_root: &Path,
    completion: Option<&AgentCompletion>,
) -> Option<WorktreeBaseline> {
    let snapshot = capture_worktree_snapshot(worktree_root);
    // Only the runtime checklist proves `mustChange` coverage from the start ignore range. Nodes
    // without it keep the pre-checklist baseline shape (version 2, no `ignored` field) so an older
    // binary restoring the parked node still reads the baseline and its static `mustChange` gate
    // keeps comparing content instead of silently checking existence only.
    let ignored = completion
        .is_some_and(|completion| completion.checklist)
        .then(|| git_ignored_paths(worktree_root))
        .flatten();
    let Some(completion) = completion else {
        return snapshot.map(|files| full_baseline_with_ignored(files, ignored));
    };
    let declared = capture_declared_worktree_files(worktree_root, completion);
    match snapshot {
        Some(mut files) => {
            merge_declared_capture(&mut files, declared);
            Some(full_baseline_with_ignored(files, ignored))
        }
        // An empty declared map is still a fact: none of the declared files existed at start.
        // The scope prevents this partial baseline from ever driving a full display diff.
        None => Some(WorktreeBaseline {
            files: declared,
            legacy: false,
            scope: BaselineScope::Declared,
            ignored,
        }),
    }
}

/// Records Git-ignored paths visible at node start so runtime `mustChange` can prove coverage.
pub(crate) fn git_ignored_paths(worktree_root: &Path) -> Option<BTreeSet<String>> {
    let command = git_path_listing_command(
        worktree_root,
        &["ls-files", "-o", "-i", "--exclude-standard", "-z"],
    );
    let output = CliGitRunner
        .run_strict_utf8_bounded(&command, MAX_BASELINE_BYTES as usize, 64 * 1024)
        .ok()?;
    if !output.stderr.is_empty() {
        return None;
    }
    Some(
        output
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Merges targeted declared entries into the ordinary snapshot without discarding usable text.
///
/// The ordinary snapshot may already hold text that the targeted capture digested (single-file or
/// total inline cap). Keeping the text when bytes are identical preserves line display and avoids
/// needless information loss; a genuinely different incoming value still wins.
fn merge_declared_capture(
    files: &mut BTreeMap<String, Option<WorktreeFile>>,
    declared: BTreeMap<String, Option<WorktreeFile>>,
) {
    for (path, incoming) in declared {
        let keep_existing_text = matches!(
            (files.get(&path).and_then(Option::as_ref), incoming.as_ref()),
            (Some(existing @ WorktreeFile::Text(_)), Some(incoming_file))
                if existing.same_content(incoming_file)
        );
        if !keep_existing_text {
            files.insert(path, incoming);
        }
    }
}

/// Wraps a complete snapshot as a baseline that may safely drive both gates and display diffs.
#[cfg(test)]
fn full_baseline(files: BTreeMap<String, Option<WorktreeFile>>) -> WorktreeBaseline {
    full_baseline_with_ignored(files, None)
}

/// Wraps a complete snapshot with the start-of-node ignored path range.
fn full_baseline_with_ignored(
    files: BTreeMap<String, Option<WorktreeFile>>,
    ignored: Option<BTreeSet<String>>,
) -> WorktreeBaseline {
    WorktreeBaseline {
        files,
        legacy: false,
        scope: BaselineScope::Full,
        ignored,
    }
}

/// An observation keeps successfully captured content even if some paths could not be observed.
/// Only a complete observation can establish that a verdict still describes the same files.
#[derive(Default)]
pub(crate) struct DeclaredFileObservation {
    pub files: BTreeMap<String, Option<WorktreeFile>>,
    pub complete: bool,
}

impl DeclaredFileObservation {
    /// A complete path-to-content digest map. Missing files are represented by the absence of
    /// their path; an incomplete observation can never attest to absence or equality.
    pub(crate) fn content_digests(&self) -> Option<BTreeMap<String, String>> {
        if !self.complete {
            return None;
        }
        self.files
            .iter()
            .map(|(path, content)| Some((path.clone(), content.as_ref()?.content_digest())))
            .collect()
    }
}
/// Captures the files used by the existing baseline and completion-file check.
pub(crate) fn capture_declared_worktree_files(
    worktree_root: &Path,
    completion: &AgentCompletion,
) -> BTreeMap<String, Option<WorktreeFile>> {
    observe_declared_worktree_files_with_budget(
        worktree_root,
        completion,
        MAX_INLINE_DECLARED_BYTES,
        false,
    )
    .files
}

/// Captures a targeted observation, distinguishing actual absence from an incomplete scan.
pub(crate) fn observe_declared_worktree_files(
    worktree_root: &Path,
    completion: &AgentCompletion,
) -> DeclaredFileObservation {
    observe_declared_worktree_files_with_budget(
        worktree_root,
        completion,
        MAX_INLINE_DECLARED_BYTES,
        true,
    )
}

/// Captures declared files while bounding total inline text; overflow entries become digests.
fn observe_declared_worktree_files_with_budget(
    worktree_root: &Path,
    completion: &AgentCompletion,
    inline_budget: u64,
    strict_listing: bool,
) -> DeclaredFileObservation {
    let Ok(root) = CanonicalPathRoot::new(worktree_root) else {
        return DeclaredFileObservation::default();
    };
    let (paths, mut complete) = declared_candidate_files(worktree_root, strict_listing);
    let mut files = BTreeMap::new();
    let mut inline_bytes = 0_u64;
    for path in paths {
        if !completion.files.iter().any(|file| file.matches(&path)) {
            continue;
        }
        let Ok(relative) = PortableRelativePath::parse(&path) else {
            complete = false;
            continue;
        };
        if strict_listing && relative.as_str() != path {
            complete = false;
            continue;
        }
        let resolved = match root.resolve_existing(&relative) {
            Ok(resolved) => resolved,
            Err(
                PathContainmentError::PathNotFound { .. }
                | PathContainmentError::OutsideRoot { .. },
            ) => continue,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        let Ok(metadata) = std::fs::metadata(&resolved) else {
            complete = false;
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        match capture_declared_file(&resolved, metadata.len(), &mut inline_bytes, inline_budget) {
            Some(content) => {
                files.insert(path, Some(content));
            }
            None => complete = false,
        }
    }
    DeclaredFileObservation { files, complete }
}

/// Lists tracked, untracked and ignored paths Git can see in the workspace.
/// A failing command, warning, or unrepresentable filename makes the observation incomplete.
pub(crate) fn declared_candidate_files(
    worktree_root: &Path,
    strict_listing: bool,
) -> (BTreeSet<String>, bool) {
    let mut paths = BTreeSet::new();
    let mut complete = true;
    for args in [
        &["ls-files", "-co", "--exclude-standard", "-z"][..],
        &["ls-files", "-o", "-i", "--exclude-standard", "-z"][..],
    ] {
        let listing = if strict_listing {
            let command = git_path_listing_command(worktree_root, args);
            let Ok(output) = CliGitRunner.run_strict_utf8_bounded(
                &command,
                MAX_BASELINE_BYTES as usize,
                64 * 1024,
            ) else {
                complete = false;
                continue;
            };
            complete &= output.stderr.is_empty();
            output.stdout
        } else {
            let Some(output) = git_path_listing(worktree_root, args) else {
                continue;
            };
            output
        };
        for path in listing.split('\0').filter(|entry| !entry.is_empty()) {
            paths.insert(path.to_string());
        }
    }
    (paths, complete)
}

/// Runs one read-only path-listing Git query through the shared isolated runner.
///
/// Non-zero exits keep Git's stdout as an empty or partial listing for the legacy display diff;
/// the declared-file verdict observation uses strict bounded successful output instead.
fn git_path_listing(worktree_root: &Path, args: &[&str]) -> Option<String> {
    match CliGitRunner.run(&git_path_listing_command(worktree_root, args)) {
        Ok(output) => Some(output.stdout),
        Err(GitExecError::NonZeroExit { stdout, .. }) => Some(stdout),
        Err(_) => None,
    }
}

fn git_path_listing_command(worktree_root: &Path, args: &[&str]) -> GitCommand {
    GitCommand::new(
        worktree_root.to_path_buf(),
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        GitEnv::default(),
        GitIntent::ReadOnly,
    )
}

/// Inspects only the candidate paths matched by declarations, returning the contained regular
/// files plus the matched paths whose portability, containment or metadata could not be
/// established. Anything else (directories, gitlinks, escaping links, missing paths) matches
/// nothing, so an unrelated nested repository or reserved file name never degrades an item.
pub(crate) fn inspect_candidate_paths(
    worktree_root: &Path,
    paths: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut regular = BTreeSet::new();
    let mut unobservable = BTreeSet::new();
    if paths.is_empty() {
        return (regular, unobservable);
    }
    let Ok(root) = CanonicalPathRoot::new(worktree_root) else {
        unobservable.extend(paths.iter().cloned());
        return (regular, unobservable);
    };
    for path in paths {
        let Ok(relative) = PortableRelativePath::parse(path) else {
            unobservable.insert(path.clone());
            continue;
        };
        if relative.as_str() != path {
            unobservable.insert(path.clone());
            continue;
        }
        let resolved = match root.resolve_existing(&relative) {
            Ok(resolved) => resolved,
            Err(
                PathContainmentError::PathNotFound { .. }
                | PathContainmentError::OutsideRoot { .. },
            ) => continue,
            Err(_) => {
                unobservable.insert(path.clone());
                continue;
            }
        };
        let Ok(metadata) = std::fs::metadata(&resolved) else {
            unobservable.insert(path.clone());
            continue;
        };
        if metadata.is_file() {
            regular.insert(path.clone());
        }
    }
    (regular, unobservable)
}

/// The captured content of one explicit, already matched path set.
#[derive(Default)]
pub(crate) struct WorktreePathCapture {
    /// Successfully captured path → content.
    pub files: BTreeMap<String, Option<WorktreeFile>>,
    /// Requested paths whose content could not be read or digested.
    pub failed: BTreeSet<String>,
}

impl WorktreePathCapture {
    /// Complete path-to-content digest map, or `None` when any requested path failed.
    pub(crate) fn content_digests(&self) -> Option<BTreeMap<String, String>> {
        if !self.failed.is_empty() {
            return None;
        }
        self.files
            .iter()
            .map(|(path, content)| Some((path.clone(), content.as_ref()?.content_digest())))
            .collect()
    }
}

/// Captures content only for an explicit contained path set, bounding the total read set and
/// attributing failures to individual paths so one unreadable file only degrades its own items.
pub(crate) fn capture_worktree_paths(
    worktree_root: &Path,
    paths: &BTreeSet<String>,
) -> WorktreePathCapture {
    let mut capture = WorktreePathCapture::default();
    let Ok(root) = CanonicalPathRoot::new(worktree_root) else {
        capture.failed.extend(paths.iter().cloned());
        return capture;
    };
    let mut inline_bytes = 0_u64;
    for path in paths {
        let Ok(relative) = PortableRelativePath::parse(path) else {
            capture.failed.insert(path.clone());
            continue;
        };
        if relative.as_str() != path {
            capture.failed.insert(path.clone());
            continue;
        }
        let resolved = match root.resolve_existing(&relative) {
            Ok(resolved) => resolved,
            Err(
                PathContainmentError::PathNotFound { .. }
                | PathContainmentError::OutsideRoot { .. },
            ) => continue,
            Err(_) => {
                capture.failed.insert(path.clone());
                continue;
            }
        };
        let Ok(metadata) = std::fs::metadata(&resolved) else {
            capture.failed.insert(path.clone());
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        match capture_declared_file(
            &resolved,
            metadata.len(),
            &mut inline_bytes,
            MAX_INLINE_DECLARED_BYTES,
        ) {
            Some(content) => {
                capture.files.insert(path.clone(), Some(content));
            }
            None => {
                capture.failed.insert(path.clone());
            }
        }
    }
    capture
}

// Test-only counter proving out-of-quota checklist paths are never read or digested.
#[cfg(test)]
thread_local! {
    static DECLARED_CAPTURE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Resets the current test thread's declared-file capture counter.
#[cfg(test)]
pub(crate) fn reset_declared_capture_count() {
    DECLARED_CAPTURE_COUNT.with(|count| count.set(0));
}

/// Returns how many declared files were read or digested on the current test thread.
#[cfg(test)]
pub(crate) fn declared_capture_count() -> usize {
    DECLARED_CAPTURE_COUNT.with(std::cell::Cell::get)
}

/// Reads one contained declared file within the remaining inline budget.
/// Actual bytes read, rather than only metadata length, are bounded so a growing file cannot
/// exceed the cache budget. An unsuccessful read makes the observation incomplete.
fn capture_declared_file(
    resolved: &Path,
    len: u64,
    inline_bytes: &mut u64,
    inline_budget: u64,
) -> Option<WorktreeFile> {
    #[cfg(test)]
    DECLARED_CAPTURE_COUNT.with(|count| count.set(count.get() + 1));
    let remaining = inline_budget.saturating_sub(*inline_bytes);
    let limit = MAX_INLINE_FILE_BYTES.min(remaining);
    if len > limit {
        return digest_declared_file(resolved);
    }
    let file = std::fs::File::open(resolved).ok()?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return digest_declared_file(resolved);
    }
    *inline_bytes = inline_bytes.saturating_add(bytes.len() as u64);
    Some(match String::from_utf8(bytes) {
        Ok(content) => WorktreeFile::Text(content),
        Err(error) => WorktreeFile::Binary {
            sha256: sha256_hex(error.as_bytes()),
        },
    })
}

/// Streams one declared file into its content digest without loading it into the inline budget.
fn digest_declared_file(path: &Path) -> Option<WorktreeFile> {
    ora_utils::hash::sha256_file(path)
        .ok()
        .map(|sha256| WorktreeFile::Binary { sha256 })
}

/// Resolves and captures one git-listed path.
///
/// `Ok(Some(None))` records a deleted tracked path so the before/after delta can report it;
/// `Ok(None)` omits something that is not a workspace regular file (an escaping link, directory,
/// gitlink, or unreadable path), which makes a declaration naming it fail its existence check
/// instead of following something outside the workspace. `Err(())` aborts the whole snapshot when
/// the byte cap is exceeded.
fn capture_entry(
    root: &CanonicalPathRoot,
    path: &str,
    total_bytes: &mut u64,
) -> Result<Option<Option<WorktreeFile>>, ()> {
    // Git stores `/` separators; a literal backslash filename is ambiguous with a portable path.
    if path.contains('\\') {
        return Ok(None);
    }
    let Ok(relative) = PortableRelativePath::parse(path) else {
        return Ok(None);
    };
    let resolved = match root.resolve_existing(&relative) {
        Ok(resolved) => resolved,
        // A path that no longer exists is a tracked deletion and still belongs in the delta.
        Err(ora_utils::path::PathContainmentError::PathNotFound { .. }) => {
            return Ok(Some(None));
        }
        Err(_) => return Ok(None),
    };
    let Ok(metadata) = std::fs::metadata(&resolved) else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    *total_bytes = total_bytes.saturating_add(metadata.len());
    if *total_bytes > MAX_BASELINE_BYTES {
        return Err(());
    }
    let Ok(bytes) = std::fs::read(&resolved) else {
        // An unreadable file is not a file we can judge; omit it rather than record a fake state.
        return Ok(None);
    };
    Ok(Some(match String::from_utf8(bytes) {
        Ok(content) => Some(WorktreeFile::Text(content)),
        Err(error) => Some(WorktreeFile::Binary {
            sha256: sha256_hex(error.as_bytes()),
        }),
    }))
}

/// Computes the observed file changes together with the persisted decidability status.
///
/// `recorded` requires a complete (`BaselineScope::Full`) baseline and a successfully captured
/// current snapshot within the snapshot budget; every other case is `unavailable`.
pub(crate) fn compute_file_changes_with_status(
    baseline: Option<&WorktreeBaseline>,
    current: Option<&BTreeMap<String, Option<WorktreeFile>>>,
) -> (Vec<FileChange>, &'static str) {
    let recorded =
        baseline.is_some_and(|baseline| baseline.scope == BaselineScope::Full) && current.is_some();
    let changes = compute_file_changes(baseline, current);
    (
        changes,
        if recorded {
            crate::workflow::run::objective_facts::FILE_CHANGES_RECORDED
        } else {
            crate::workflow::run::objective_facts::FILE_CHANGES_UNAVAILABLE
        },
    )
}

/// Diffs the worktree state captured before a node ran against the state after it finished, so
/// only this node's incremental changes are reported. A missing baseline or current snapshot
/// yields an empty diff — it is never treated as an empty worktree that makes every file new.
pub(crate) fn compute_file_changes(
    baseline: Option<&WorktreeBaseline>,
    current: Option<&BTreeMap<String, Option<WorktreeFile>>>,
) -> Vec<FileChange> {
    let (Some(baseline), Some(current)) = (baseline, current) else {
        return Vec::new();
    };
    // A declared-only baseline never observed unrelated files; diffing it against a full current
    // tree would report every captured-but-not-baselined file as new.
    if baseline.scope != BaselineScope::Full {
        return Vec::new();
    }
    let paths: BTreeSet<&String> = baseline.files.keys().chain(current.keys()).collect();
    let mut changes = Vec::new();
    for path in paths {
        let before = baseline.files.get(path);
        let after = current.get(path);
        let (additions, deletions) = match (before, after) {
            // Neither side knows the path: nothing to report.
            (None, None) | (Some(None), None) | (Some(None), Some(None)) | (None, Some(None)) => {
                continue;
            }
            // A legacy `null` may hide an unreadable binary file. Without a digest, claiming an
            // addition would turn an unchanged file into a change the author never made.
            (None, Some(Some(after))) | (Some(None), Some(Some(after)))
                if baseline.legacy && matches!(after, WorktreeFile::Binary { .. }) =>
            {
                continue;
            }
            (None, Some(Some(after))) => (after.line_count(), 0),
            (Some(None), Some(Some(after))) => (after.line_count(), 0),
            (Some(Some(before)), None) => (0, before.line_count()),
            (Some(Some(before)), Some(None)) => (0, before.line_count()),
            (Some(Some(before)), Some(Some(after))) if before.same_content(after) => continue,
            (Some(Some(before)), Some(Some(after))) => line_diff_counts(before, after),
        };
        // Presence changes (including empty files) need no changed lines.
        changes.push(FileChange {
            path: path.clone(),
            additions,
            deletions,
        });
    }
    changes
}

/// Counts the added and removed lines between two captured files.
///
/// Text content keeps the existing line presentation. A binary side cannot be line-diffed, so a
/// changed binary reports one addition/deletion for the file rather than pretending a line count.
fn line_diff_counts(before: &WorktreeFile, after: &WorktreeFile) -> (u64, u64) {
    let (WorktreeFile::Text(before), WorktreeFile::Text(after)) = (before, after) else {
        return (1, 1);
    };
    let diff = TextDiff::from_lines(before, after);
    let additions = diff
        .iter_all_changes()
        .filter(|change| change.tag() == ChangeTag::Insert)
        .count() as u64;
    let deletions = diff
        .iter_all_changes()
        .filter(|change| change.tag() == ChangeTag::Delete)
        .count() as u64;
    (additions, deletions)
}

/// Returns the side file that stores one node run's start-of-node worktree baseline.
pub(crate) fn worktree_baseline_path(
    baselines_root: &Path,
    node_run_id: &WorkflowNodeRunId,
) -> std::path::PathBuf {
    baselines_root.join(format!("{}.json", node_run_id.as_ref()))
}

/// Loads the worktree baseline persisted when an interactive node started.
///
/// A missing, unreadable, or malformed file means the node's changes cannot be attributed; callers
/// degrade to reporting no changes or skipping `mustChange` rather than treating the whole tree as
/// changed. Old string/null baselines remain readable through [`WorktreeFile`]'s untagged form.
pub(crate) fn load_worktree_baseline(
    baselines_root: &Path,
    node_run_id: &WorkflowNodeRunId,
) -> Option<WorktreeBaseline> {
    let bytes = std::fs::read(worktree_baseline_path(baselines_root, node_run_id)).ok()?;
    match serde_json::from_slice::<StoredWorktreeBaseline>(&bytes).ok()? {
        StoredWorktreeBaseline::Legacy(files) => Some(WorktreeBaseline {
            files: files
                .into_iter()
                .map(|(path, content)| (path, content.map(WorktreeFile::Text)))
                .collect(),
            legacy: true,
            // Legacy captures covered every Git-visible file, so a full diff is meaningful.
            scope: BaselineScope::Full,
            ignored: None,
        }),
        StoredWorktreeBaseline::Versioned {
            version: 1,
            scope: None,
            files,
            ignored: _,
        } => Some(WorktreeBaseline {
            files,
            legacy: false,
            // Version 1 wrote no scope, so an earlier candidate could have persisted a
            // declared-only capture under this shape. Keep the files for completion gates, but
            // never treat the unknown coverage as a full display diff.
            scope: BaselineScope::Declared,
            ignored: None,
        }),
        StoredWorktreeBaseline::Versioned {
            version: 2,
            scope: Some(scope),
            files,
            ignored: _,
        } => Some(WorktreeBaseline {
            files,
            legacy: false,
            scope,
            ignored: None,
        }),
        StoredWorktreeBaseline::Versioned {
            version: 3,
            scope: Some(scope),
            files,
            ignored,
        } => Some(WorktreeBaseline {
            files,
            legacy: false,
            scope,
            ignored,
        }),
        // A future or ambiguous version is not guessed at; callers treat it as unavailable.
        StoredWorktreeBaseline::Versioned { .. } => None,
    }
}

/// Reports whether a baseline can actually be parsed and used for change attribution.
///
/// This is intentionally the same parse the completion check performs: a file that merely exists
/// but is corrupt must produce the `file_check_unavailable` warning instead of silently skipping
/// `mustChange` in a park that looked healthy.
pub(crate) fn worktree_baseline_available(
    baselines_root: &Path,
    node_run_id: &WorkflowNodeRunId,
) -> bool {
    load_worktree_baseline(baselines_root, node_run_id).is_some()
}

/// Persists the worktree snapshot captured when an interactive node started, so the completion
/// flow can later diff only this node's changes. Lives under a dedicated baselines root, never
/// the database or the worktree itself.
pub(super) fn persist_worktree_baseline(
    baselines_root: &Path,
    node_run_id: &WorkflowNodeRunId,
    baseline: &WorktreeBaseline,
) -> Result<(), NodeExecutionError> {
    std::fs::create_dir_all(baselines_root).map_err(|source| {
        NodeExecutionError::BaselinePersist {
            node_id: node_run_id.to_string(),
            source,
        }
    })?;
    let path = worktree_baseline_path(baselines_root, node_run_id);
    // Version 3 records the start ignore range only checklist-enabled nodes need. Everything else
    // stays version 2 so an older Desktop binary (which only loads versions 1 and 2) can still
    // restore the parked runtime and judge its static `mustChange` files.
    let version = if baseline.ignored.is_some() { 3 } else { 2 };
    let json = serde_json::to_vec(&PersistedWorktreeBaseline {
        version,
        scope: baseline.scope,
        files: &baseline.files,
        ignored: baseline.ignored.as_ref(),
    })
    .map_err(|error| NodeExecutionError::BaselinePersist {
        node_id: node_run_id.to_string(),
        source: error.into(),
    })?;
    std::fs::write(path, json).map_err(|source| NodeExecutionError::BaselinePersist {
        node_id: node_run_id.to_string(),
        source,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::{AgentCompletion, CompletionFile, FileChange};
    use ora_utils::path::RelativeGlob;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use std::process::Command;

    /// Builds a text entry for fixture maps.
    fn text(value: &str) -> Option<WorktreeFile> {
        Some(WorktreeFile::Text(value.to_string()))
    }

    /// Wraps a complete fixture map as a baseline that permits a display diff.
    fn full(files: BTreeMap<String, Option<WorktreeFile>>) -> WorktreeBaseline {
        full_baseline(files)
    }

    /// Builds a completion declaration matching one fixture glob.
    fn declared_completion(pattern: &str) -> AgentCompletion {
        AgentCompletion {
            files: vec![CompletionFile {
                glob: RelativeGlob::parse(pattern).expect("valid fixture glob"),
                must_change: false,
            }],
            checklist: false,
        }
    }

    /// Builds a legacy baseline whose `null` entries may hide unreadable binary content.
    fn legacy(files: BTreeMap<String, Option<WorktreeFile>>) -> WorktreeBaseline {
        WorktreeBaseline {
            files,
            legacy: true,
            scope: BaselineScope::Full,
            ignored: None,
        }
    }

    /// A missing baseline or current snapshot yields an empty diff, never "the whole tree is new".
    #[test]
    fn compute_file_changes_reports_empty_diff_when_a_side_is_missing() {
        let mut baseline = BTreeMap::new();
        baseline.insert("src/a.ts".to_string(), text("one\n"));
        assert_eq!(compute_file_changes(None, Some(&baseline)), Vec::new());
        assert_eq!(
            compute_file_changes(Some(&full(baseline)), None),
            Vec::new()
        );
    }

    /// Text content keeps the existing incremental line-diff presentation.
    #[test]
    fn compute_file_changes_reports_only_the_incremental_delta() {
        let mut baseline = BTreeMap::new();
        baseline.insert("src/a.ts".to_string(), text("one\ntwo\n"));
        baseline.insert("src/b.ts".to_string(), text("keep\n"));

        let mut current = BTreeMap::new();
        current.insert("src/a.ts".to_string(), text("one\ntwo\nthree\n"));
        current.insert("src/b.ts".to_string(), None);
        current.insert("src/new.ts".to_string(), text("fresh\n"));

        // a.ts gained a line, b.ts was deleted, new.ts was added; keep unchanged is excluded.
        assert_eq!(
            compute_file_changes(Some(&full(baseline.clone())), Some(&current)),
            vec![
                FileChange {
                    path: "src/a.ts".to_string(),
                    additions: 1,
                    deletions: 0
                },
                FileChange {
                    path: "src/b.ts".to_string(),
                    additions: 0,
                    deletions: 1
                },
                FileChange {
                    path: "src/new.ts".to_string(),
                    additions: 1,
                    deletions: 0
                },
            ]
        );
    }

    /// Binary changes are reported as a changed file even when both sides are non-UTF-8.
    #[test]
    fn compute_file_changes_detects_binary_edits() {
        let first = WorktreeFile::Binary {
            sha256: sha256_hex(b"\x00\x01"),
        };
        let second = WorktreeFile::Binary {
            sha256: sha256_hex(b"\x00\x02"),
        };
        let mut baseline = BTreeMap::new();
        baseline.insert("asset.bin".to_string(), Some(first.clone()));
        let mut current = BTreeMap::new();
        current.insert("asset.bin".to_string(), Some(second));
        assert_eq!(
            compute_file_changes(Some(&full(baseline.clone())), Some(&current)),
            vec![FileChange {
                path: "asset.bin".to_string(),
                additions: 1,
                deletions: 1
            }]
        );
        // Identical binary content is not a change.
        current.insert("asset.bin".to_string(), Some(first));
        assert_eq!(
            compute_file_changes(Some(&full(baseline)), Some(&current)),
            Vec::new()
        );
    }

    /// Verifies a persisted worktree baseline round-trips through its side file.
    #[test]
    fn persist_worktree_baseline_round_trips() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut baseline = BTreeMap::new();
        baseline.insert("src/a.ts".to_string(), text("one\n"));
        baseline.insert(
            "src/b.bin".to_string(),
            Some(WorktreeFile::Binary {
                sha256: sha256_hex(b"\x00\x01"),
            }),
        );
        baseline.insert("src/deleted.ts".to_string(), None);
        let baseline = full(baseline);
        persist_worktree_baseline(temp.path(), &WorkflowNodeRunId::new("node-1"), &baseline)
            .unwrap();
        let loaded = load_worktree_baseline(temp.path(), &WorkflowNodeRunId::new("node-1"))
            .expect("baseline loads");
        assert_eq!(loaded, baseline);
    }

    /// Old baselines stored text as a bare string and a deletion as null; both remain readable.
    #[test]
    fn old_baseline_shape_remains_readable() {
        let temp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            temp.path().join("node-1.json"),
            r#"{"src/a.ts":"one\n","src/gone.ts":null}"#,
        )
        .unwrap();
        let loaded = load_worktree_baseline(temp.path(), &WorkflowNodeRunId::new("node-1"))
            .expect("old baseline parses");
        assert!(loaded.legacy);
        assert_eq!(loaded.scope, BaselineScope::Full);
        assert_eq!(loaded.files.get("src/a.ts"), Some(&text("one\n")));
        assert_eq!(loaded.files.get("src/gone.ts"), Some(&None));
    }

    /// A version-1 baseline without a scope may be declared-only; it must not drive a full diff.
    #[test]
    fn unscoped_version_1_baseline_keeps_no_full_diff() {
        let temp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            temp.path().join("node-1.json"),
            r#"{"version":1,"files":{"reports/keep.md":"same\n"}}"#,
        )
        .unwrap();
        let loaded = load_worktree_baseline(temp.path(), &WorkflowNodeRunId::new("node-1"))
            .expect("unscoped version 1 baseline parses");
        assert_eq!(loaded.scope, BaselineScope::Declared);
        assert_eq!(loaded.files.get("reports/keep.md"), Some(&text("same\n")));

        let mut current = BTreeMap::new();
        current.insert("reports/keep.md".to_string(), text("same\n"));
        current.insert("unobserved.md".to_string(), text("new\n"));
        assert_eq!(
            compute_file_changes(Some(&loaded), Some(&current)),
            Vec::new(),
            "unknown version-1 coverage must not report an unobserved file as an addition"
        );
    }

    /// A corrupt baseline is unavailable even though its side file exists.
    #[test]
    fn corrupt_baseline_is_not_available() {
        let temp = tempfile::TempDir::new().unwrap();
        let node_run_id = WorkflowNodeRunId::new("node-1");
        std::fs::write(
            worktree_baseline_path(temp.path(), &node_run_id),
            "{not json",
        )
        .unwrap();
        assert!(!worktree_baseline_available(temp.path(), &node_run_id));
    }

    /// Verifies the completion-time diff against a baseline loaded from its side file reports
    /// only the node's own changes since the node started.
    #[test]
    fn compute_file_changes_against_a_loaded_baseline() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut files = BTreeMap::new();
        files.insert("src/a.ts".to_string(), text("one\n"));
        persist_worktree_baseline(
            temp.path(),
            &WorkflowNodeRunId::new("node-1"),
            &full(files.clone()),
        )
        .unwrap();
        let loaded = load_worktree_baseline(temp.path(), &WorkflowNodeRunId::new("node-1"))
            .expect("baseline loads");

        let mut current = files;
        current.insert("src/a.ts".to_string(), text("one\ntwo\n"));
        current.insert("src/new.ts".to_string(), text("fresh\n"));
        assert_eq!(
            compute_file_changes(Some(&loaded), Some(&current)),
            vec![
                FileChange {
                    path: "src/a.ts".to_string(),
                    additions: 1,
                    deletions: 0
                },
                FileChange {
                    path: "src/new.ts".to_string(),
                    additions: 1,
                    deletions: 0
                },
            ]
        );
    }

    /// Empty additions and deletions are Git changes even with a zero numstat.
    #[test]
    fn capture_worktree_snapshot_keeps_empty_file_changes() {
        let scaffold = ora_test_support::GitTestScaffold::new("workflow-empty").unwrap();
        let root = scaffold.repo_path();
        for name in ["deleted", "unchanged"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        scaffold.stage_all_and_commit("baseline").unwrap();
        let baseline = full(capture_worktree_snapshot(root).unwrap());
        std::fs::remove_file(root.join("deleted")).unwrap();
        std::fs::write(root.join("added"), "").unwrap();
        assert_eq!(
            compute_file_changes(Some(&baseline), capture_worktree_snapshot(root).as_ref()),
            ["added", "deleted"]
                .map(|path| FileChange {
                    path: path.to_string(),
                    additions: 0,
                    deletions: 0,
                })
                .to_vec()
        );
    }

    /// Verifies the snapshot covers clean tracked files and files inside untracked directories,
    /// so the before/after delta reports the node's own edits rather than whole-file additions.
    #[test]
    fn capture_worktree_snapshot_diffs_clean_tracked_and_untracked_dir_files() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-workflow-snapshot")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        // A tracked file that is clean at the baseline and modified by the node.
        std::fs::write(root.join("src/a.ts"), "one\ntwo\n").unwrap();
        scaffold
            .stage_all_and_commit("init")
            .expect("create snapshot baseline commit");

        let baseline = capture_worktree_snapshot(root).expect("capture baseline");
        // The clean tracked file is part of the baseline.
        assert_eq!(baseline.get("src/a.ts"), Some(&text("one\ntwo\n")));

        // The node edits the tracked file and creates files inside a new untracked directory.
        std::fs::write(root.join("src/a.ts"), "one\ntwo\nthree\n").unwrap();
        std::fs::create_dir_all(root.join("openspec/changes/demo")).unwrap();
        std::fs::write(root.join("openspec/changes/demo/proposal.md"), "fresh\n").unwrap();

        assert_eq!(
            compute_file_changes(
                Some(&full(baseline)),
                capture_worktree_snapshot(root).as_ref()
            ),
            vec![
                FileChange {
                    path: "openspec/changes/demo/proposal.md".to_string(),
                    additions: 1,
                    deletions: 0
                },
                FileChange {
                    path: "src/a.ts".to_string(),
                    additions: 1,
                    deletions: 0
                },
            ]
        );
    }

    /// A declared-only baseline never drives a full display diff after the budget changes.
    #[test]
    fn declared_only_baseline_produces_no_full_diff() {
        let mut files = BTreeMap::new();
        files.insert("reports/keep.md".to_string(), text("same\n"));
        let baseline = WorktreeBaseline {
            files,
            legacy: false,
            scope: BaselineScope::Declared,
            ignored: None,
        };
        let mut current = BTreeMap::new();
        current.insert("reports/keep.md".to_string(), text("same\n"));
        current.insert("unrelated.md".to_string(), text("new\n"));
        assert_eq!(
            compute_file_changes(Some(&baseline), Some(&current)),
            Vec::new()
        );
    }

    /// A legacy null cannot turn an unchanged binary into a displayed addition.
    #[test]
    fn legacy_null_binary_is_omitted_from_the_display_diff() {
        let binary = WorktreeFile::Binary {
            sha256: sha256_hex(b"\x00\x01"),
        };
        let mut files = BTreeMap::new();
        files.insert("asset.bin".to_string(), None);
        let baseline = legacy(files);
        let mut current = BTreeMap::new();
        current.insert("asset.bin".to_string(), Some(binary));
        assert_eq!(
            compute_file_changes(Some(&baseline), Some(&current)),
            Vec::new()
        );
    }

    /// A legacy null plus known text still displays a normal text addition.
    #[test]
    fn legacy_null_text_still_displays_an_addition() {
        let mut files = BTreeMap::new();
        files.insert("report.md".to_string(), None);
        let baseline = legacy(files);
        let mut current = BTreeMap::new();
        current.insert("report.md".to_string(), text("fresh\n"));
        assert_eq!(
            compute_file_changes(Some(&baseline), Some(&current)),
            vec![FileChange {
                path: "report.md".to_string(),
                additions: 1,
                deletions: 0
            }]
        );
    }

    /// Total inline text stops at the declared budget; overflow entries keep deterministic digests.
    #[test]
    fn declared_capture_bounds_total_inline_text_and_digests_overflow() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-declared-inline-budget")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        std::fs::create_dir_all(root.join("docs")).expect("docs directory");
        for name in ["a", "b", "c"] {
            std::fs::write(
                root.join(format!("docs/{name}.txt")),
                format!("{name}aaaa\n"),
            )
            .expect("write fixture");
        }
        let completion = declared_completion("docs/*.txt");
        // Each fixture is six bytes; ten bytes keep the first file inline and digest the rest.
        let observation = observe_declared_worktree_files_with_budget(root, &completion, 10, true);
        assert!(observation.complete);
        let captured = observation.files;
        assert_eq!(captured.len(), 3);
        let inline_bytes: u64 = captured
            .values()
            .flatten()
            .map(|file| match file {
                WorktreeFile::Text(content) => content.len() as u64,
                WorktreeFile::Binary { .. } => 0,
            })
            .sum();
        assert!(
            inline_bytes <= 10,
            "declared inline text must stay within the budget, got {inline_bytes}"
        );
        assert!(matches!(
            captured.get("docs/a.txt"),
            Some(Some(WorktreeFile::Text(_)))
        ));
        let overflow = captured
            .get("docs/b.txt")
            .and_then(Option::as_ref)
            .expect("overflow file remains captured");
        assert!(matches!(overflow, WorktreeFile::Binary { .. }));
        assert!(overflow.same_content(&WorktreeFile::Text("baaaa\n".to_string())));
        assert!(!overflow.same_content(&WorktreeFile::Text("baaaa!\n".to_string())));
    }

    /// An empty successful observation and a failed candidate scan must remain distinguishable.
    #[test]
    fn declared_observation_distinguishes_absence_from_failed_git_scan() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-declared-observation")
            .expect("create Git test scaffold");
        let completion = declared_completion("docs/*.txt");
        let absent = observe_declared_worktree_files(scaffold.repo_path(), &completion);
        assert!(absent.complete);
        assert!(absent.files.is_empty());

        let outside = tempfile::tempdir().expect("create invalid repository directory");
        std::fs::write(outside.path().join(".git"), "invalid gitfile")
            .expect("force Git scan failure even under a parent repository");
        let unavailable = observe_declared_worktree_files(outside.path(), &completion);
        assert!(!unavailable.complete);
        assert!(unavailable.files.is_empty());
    }

    /// A literal backslash in a Unix filename cannot identify a different normalized path.
    #[cfg(unix)]
    #[test]
    fn verdict_observation_rejects_a_nonportable_matched_filename() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-verdict-portable-path")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        std::fs::create_dir_all(root.join("reports/a")).expect("create nested report path");
        std::fs::write(root.join(r"reports/a\b.txt"), "actual matched file")
            .expect("write nonportable file");
        std::fs::write(root.join("reports/a/b.txt"), "different file")
            .expect("write normalized path");
        let observation =
            observe_declared_worktree_files(root, &declared_completion("reports/*.txt"));
        assert!(!observation.complete);
        assert!(observation.content_digests().is_none());
    }

    /// A non-UTF-8 sibling invalidates the verdict observation, but the existing completion
    /// file gate still captures its valid ignored deliverable.
    #[cfg(unix)]
    #[test]
    fn legacy_declared_capture_keeps_valid_ignored_files_beside_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;
        let scaffold = ora_test_support::GitTestScaffold::new("backend-verdict-non-utf8")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        std::fs::write(root.join(".gitignore"), "ignored/\n").expect("ignore generated reports");
        std::fs::create_dir_all(root.join("ignored")).expect("create ignored directory");
        std::fs::write(root.join("ignored/report.txt"), "valid report")
            .expect("write ignored report");
        std::fs::write(
            root.join("ignored")
                .join(std::ffi::OsString::from_vec(vec![0xff])),
            "unrepresentable sibling",
        )
        .expect("write non-UTF-8 sibling");
        let completion = declared_completion("ignored/report.txt");
        let legacy = capture_declared_worktree_files(root, &completion);
        assert_eq!(
            legacy.get("ignored/report.txt"),
            Some(&text("valid report"))
        );
        assert!(
            observe_declared_worktree_files(root, &completion)
                .content_digests()
                .is_none()
        );
    }

    /// A reliable file binding changes for matching additions, deletions and content changes,
    /// while undeclared files and representation changes have no effect.
    #[test]
    fn declared_observation_binds_paths_and_bytes_independently_of_cache_representation() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-verdict-file-binding")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        let completion = declared_completion("docs/*.txt");
        let docs = root.join("docs");
        std::fs::create_dir(&docs).expect("create docs directory");
        std::fs::write(docs.join("a.txt"), "alpha").expect("write deliverable");
        let observed = observe_declared_worktree_files(root, &completion).content_digests();
        assert_eq!(
            observed,
            Some(BTreeMap::from([(
                "docs/a.txt".to_owned(),
                sha256_hex(b"alpha")
            )]))
        );
        std::fs::write(root.join("unrelated.txt"), "other").expect("write undeclared file");
        assert_eq!(
            observe_declared_worktree_files_with_budget(root, &completion, 0, true)
                .content_digests(),
            observed
        );
        std::fs::write(docs.join("a.txt"), "changed").expect("change matched bytes");
        assert_ne!(
            observe_declared_worktree_files(root, &completion).content_digests(),
            observed
        );
        std::fs::write(docs.join("a.txt"), "alpha").expect("restore matched bytes");
        std::fs::write(docs.join("b.txt"), "alpha").expect("add another matching path");
        assert_ne!(
            observe_declared_worktree_files(root, &completion).content_digests(),
            observed
        );
        std::fs::remove_file(docs.join("b.txt")).expect("remove newly added path");
        std::fs::remove_file(docs.join("a.txt")).expect("remove original path");
        assert_eq!(
            observe_declared_worktree_files(root, &completion).content_digests(),
            Some(BTreeMap::new())
        );
    }
    /// Text and an equivalent digest compare equal in both the gate and display diff.
    #[test]
    fn text_and_digest_representations_compare_by_content() {
        let same_text = WorktreeFile::Text("same\n".to_string());
        let same_digest = WorktreeFile::Binary {
            sha256: sha256_hex(b"same\n"),
        };
        assert!(same_text.same_content(&same_digest));

        let mut baseline_files = BTreeMap::new();
        baseline_files.insert("report.md".to_string(), Some(same_text));
        let baseline = full(baseline_files);
        let mut current = BTreeMap::new();
        current.insert("report.md".to_string(), Some(same_digest));
        assert_eq!(
            compute_file_changes(Some(&baseline), Some(&current)),
            Vec::new()
        );

        let different = WorktreeFile::Binary {
            sha256: sha256_hex(b"different\n"),
        };
        current.insert("report.md".to_string(), Some(different));
        assert_eq!(
            compute_file_changes(Some(&baseline), Some(&current)),
            vec![FileChange {
                path: "report.md".to_string(),
                additions: 1,
                deletions: 1
            }]
        );
    }

    /// Merging declared captures keeps an already captured identical text entry for display.
    #[test]
    fn merge_declared_capture_preserves_identical_existing_text() {
        let mut files = BTreeMap::new();
        files.insert(
            "large.txt".to_string(),
            Some(WorktreeFile::Text("same\n".to_string())),
        );
        let same_digest = WorktreeFile::Binary {
            sha256: sha256_hex(b"same\n"),
        };
        let mut declared = BTreeMap::new();
        declared.insert("large.txt".to_string(), Some(same_digest));
        merge_declared_capture(&mut files, declared);
        assert!(matches!(
            files.get("large.txt"),
            Some(Some(WorktreeFile::Text(content))) if content == "same\n"
        ));

        let changed_digest = WorktreeFile::Binary {
            sha256: sha256_hex(b"changed\n"),
        };
        let mut changed = BTreeMap::new();
        changed.insert("large.txt".to_string(), Some(changed_digest));
        merge_declared_capture(&mut files, changed);
        assert!(matches!(
            files.get("large.txt"),
            Some(Some(WorktreeFile::Binary { .. }))
        ));
    }

    /// A symbolic link that escapes the workspace is not captured and its target is never read.
    #[cfg(unix)]
    #[test]
    fn capture_worktree_snapshot_excludes_an_escaping_symlink() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-workflow-symlink")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        let outside = tempfile::TempDir::new().unwrap();
        std::fs::write(outside.path().join("secret.bin"), b"\x00\x01").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.bin"), root.join("escape.bin"))
            .unwrap();
        let snapshot = capture_worktree_snapshot(root).expect("capture baseline");
        assert!(!snapshot.contains_key("escape.bin"));
    }

    /// A directory or gitlink may be listed by git but is not a file deliverable.
    #[test]
    fn capture_worktree_snapshot_excludes_directories() {
        let scaffold = ora_test_support::GitTestScaffold::new("backend-workflow-directory")
            .expect("create Git test scaffold");
        let root = scaffold.repo_path();
        std::fs::create_dir_all(root.join("reports")).unwrap();
        std::fs::write(root.join("reports/plan.md"), "plan\n").unwrap();
        let snapshot = capture_worktree_snapshot(root).expect("capture baseline");
        assert!(snapshot.contains_key("reports/plan.md"));
        assert!(!snapshot.contains_key("reports"));
    }

    /// Status is recorded only with a full baseline and a captured current snapshot.
    #[test]
    fn file_changes_status_requires_a_full_baseline_and_current_snapshot() {
        use crate::workflow::run::objective_facts::{
            FILE_CHANGES_RECORDED, FILE_CHANGES_UNAVAILABLE,
        };
        let mut files = BTreeMap::new();
        files.insert("src/a.ts".to_string(), text("one\n"));
        let mut current = BTreeMap::new();
        current.insert("src/a.ts".to_string(), text("one\n"));
        assert_eq!(
            compute_file_changes_with_status(Some(&full(files.clone())), Some(&current)),
            (Vec::new(), FILE_CHANGES_RECORDED)
        );
        assert_eq!(
            compute_file_changes_with_status(None, Some(&current)),
            (Vec::new(), FILE_CHANGES_UNAVAILABLE)
        );
        assert_eq!(
            compute_file_changes_with_status(Some(&full(files.clone())), None),
            (Vec::new(), FILE_CHANGES_UNAVAILABLE)
        );
        let declared = WorktreeBaseline {
            files: files.clone(),
            legacy: false,
            scope: BaselineScope::Declared,
            ignored: None,
        };
        assert_eq!(
            compute_file_changes_with_status(Some(&declared), Some(&current)),
            (Vec::new(), FILE_CHANGES_UNAVAILABLE)
        );
        let mut changed = current;
        changed.insert("src/a.ts".to_string(), text("one\ntwo\n"));
        let (changes, status) =
            compute_file_changes_with_status(Some(&full(files)), Some(&changed));
        assert_eq!(status, FILE_CHANGES_RECORDED);
        assert_eq!(
            changes,
            vec![FileChange {
                path: "src/a.ts".to_string(),
                additions: 1,
                deletions: 0
            }]
        );
    }

    const GIT_ENV_CHILD_MARKER: &str = "ORA_TEST_WORKFLOW_WORKTREE_GIT_ENV_CHILD";
    const GIT_ENV_TEST_NAME: &str =
        "worktree_baseline_capture_ignores_ambient_repository_overrides";

    /// Uses lowercase variable names on Windows so the regression proves the isolation is
    /// case-insensitive wherever the operating system treats environment names that way.
    fn decoy_name(name: &str) -> String {
        if cfg!(windows) {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }

    /// Lists every file below `directory` as sorted relative paths so any write stands out.
    fn directory_files(directory: &Path) -> Vec<PathBuf> {
        fn collect(base: &Path, current: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(current)
                .unwrap_or_else(|error| panic!("read {}: {error}", current.display()))
                .filter_map(Result::ok)
            {
                let path = entry.path();
                if path.is_dir() {
                    collect(base, &path, files);
                } else {
                    files.push(
                        path.strip_prefix(base)
                            .expect("entry stays below base")
                            .to_path_buf(),
                    );
                }
            }
        }
        let mut files = Vec::new();
        collect(directory, directory, &mut files);
        files.sort();
        files
    }

    /// Captures the workflow baseline readers under the polluted child environment: both reads
    /// must return the real checkout's files, never paths resolved through the decoy repository.
    fn run_polluted_worktree_child() {
        let root = PathBuf::from(
            std::env::var_os("ORA_TEST_WORKFLOW_WORKTREE_REAL")
                .expect("fixture real repository root"),
        );
        let expected = BTreeMap::from([
            ("real-untracked.txt".to_string(), text("real untracked\n")),
            ("real.txt".to_string(), text("real tracked\n")),
        ]);
        assert_eq!(
            capture_worktree_snapshot(&root),
            Some(expected.clone()),
            "worktree snapshot must read the real repository under decoy GIT_* variables"
        );
        assert_eq!(
            capture_declared_worktree_files(&root, &declared_completion("*.txt")),
            expected,
            "declared capture must read the real repository under decoy GIT_* variables"
        );
    }

    /// Verifies the workflow baseline snapshot and declared-file capture stay in the requested
    /// checkout while the host carries all eight repository overrides, and that no decoy refs,
    /// index, objects, common directory, config, or worktree content change.
    #[test]
    fn worktree_baseline_capture_ignores_ambient_repository_overrides() {
        if std::env::var_os(GIT_ENV_CHILD_MARKER).is_some() {
            run_polluted_worktree_child();
            return;
        }

        let real = ora_test_support::GitTestScaffold::new("backend-workflow-git-env-real")
            .expect("create real Git test scaffold");
        let real_root = real.repo_path();
        real.write_file(real_root, "real.txt", "real tracked\n")
            .expect("write real tracked file");
        real.stage_all_and_commit("chore: seed real repository")
            .expect("commit real repository seed");
        real.write_file(real_root, "real-untracked.txt", "real untracked\n")
            .expect("write real untracked file");

        let decoy = ora_test_support::GitTestScaffold::new("backend-workflow-git-env-decoy")
            .expect("create decoy Git test scaffold");
        decoy
            .write_file(decoy.repo_path(), "decoy.txt", "decoy tracked\n")
            .expect("write decoy tracked file");
        decoy
            .stage_all_and_commit("chore: seed decoy repository")
            .expect("commit decoy repository seed");
        decoy
            .write_file(
                decoy.repo_path(),
                "decoy-untracked.txt",
                "decoy untracked\n",
            )
            .expect("write decoy untracked file");

        let decoy_root = decoy.sandbox_root();
        let decoy_objects = decoy_root.join("decoy-objects");
        let decoy_common = decoy_root.join("decoy-common");
        let decoy_index = decoy_root.join("decoy-index");
        let decoy_config = decoy_root.join("decoy-config");
        let decoy_ignore = decoy_root.join("decoy-ignore");
        std::fs::create_dir_all(&decoy_objects).expect("create decoy objects directory");
        std::fs::create_dir_all(&decoy_common).expect("create decoy common directory");
        let decoy_git_index = decoy.repo_path().join(".git").join("index");
        std::fs::copy(&decoy_git_index, &decoy_index).expect("copy decoy index target");
        std::fs::write(&decoy_ignore, "real-untracked.txt\n").expect("write decoy ignore file");
        // A leaked GIT_CONFIG / GIT_CONFIG_PARAMETERS / GIT_CONFIG_COUNT would hide the real
        // untracked file through core.excludesFile, so every config decoy is observable here.
        let ignore_path = decoy_ignore.to_string_lossy().replace('\\', "/");
        std::fs::write(
            &decoy_config,
            format!("[ora]\n\tdecoyfile = 1\n[core]\n\texcludesFile = {ignore_path}\n"),
        )
        .expect("write decoy config");

        let decoy_refs_before = decoy
            .run_git(["for-each-ref", "--format=%(refname) %(objectname)"])
            .expect("list decoy refs");
        let decoy_index_before = std::fs::read(&decoy_git_index).expect("read decoy git index");
        let decoy_index_target_before = std::fs::read(&decoy_index).expect("read decoy index");
        let decoy_objects_before = directory_files(&decoy.repo_path().join(".git").join("objects"));
        let decoy_config_before = std::fs::read(&decoy_config).expect("read decoy config");
        let decoy_ignore_before = std::fs::read(&decoy_ignore).expect("read decoy ignore file");

        let test_name = format!("{}::{GIT_ENV_TEST_NAME}", module_path!());
        let output = Command::new(std::env::current_exe().expect("current test executable"))
            .args([
                "--exact",
                test_name.split_once("::").expect("crate prefix").1,
                "--nocapture",
            ])
            .env(GIT_ENV_CHILD_MARKER, "1")
            .env("ORA_TEST_WORKFLOW_WORKTREE_REAL", real_root)
            .env(decoy_name("GIT_DIR"), decoy.repo_path().join(".git"))
            .env(decoy_name("GIT_WORK_TREE"), decoy.repo_path())
            .env(decoy_name("GIT_COMMON_DIR"), &decoy_common)
            .env(decoy_name("GIT_INDEX_FILE"), &decoy_index)
            .env(decoy_name("GIT_OBJECT_DIRECTORY"), &decoy_objects)
            .env(decoy_name("GIT_CONFIG"), &decoy_config)
            .env(
                decoy_name("GIT_CONFIG_PARAMETERS"),
                format!("'core.excludesFile'='{ignore_path}'"),
            )
            .env(decoy_name("GIT_CONFIG_COUNT"), "1")
            .env(decoy_name("GIT_CONFIG_KEY_0"), "core.excludesFile")
            .env(decoy_name("GIT_CONFIG_VALUE_0"), &ignore_path)
            .output()
            .expect("run polluted child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "child failed\nstdout: {stdout}\nstderr: {stderr}"
        );

        assert_eq!(
            decoy
                .run_git(["for-each-ref", "--format=%(refname) %(objectname)"])
                .expect("list decoy refs"),
            decoy_refs_before,
            "decoy repository refs changed"
        );
        assert_eq!(
            std::fs::read(&decoy_git_index).expect("read decoy git index"),
            decoy_index_before,
            "decoy repository index changed"
        );
        assert_eq!(
            std::fs::read(&decoy_index).expect("read decoy index"),
            decoy_index_target_before,
            "decoy GIT_INDEX_FILE was modified"
        );
        assert_eq!(
            directory_files(&decoy.repo_path().join(".git").join("objects")),
            decoy_objects_before,
            "decoy repository objects changed"
        );
        assert_eq!(
            std::fs::read_dir(&decoy_objects)
                .expect("read decoy objects")
                .count(),
            0,
            "decoy GIT_OBJECT_DIRECTORY was written"
        );
        assert_eq!(
            std::fs::read_dir(&decoy_common)
                .expect("read decoy common")
                .count(),
            0,
            "decoy GIT_COMMON_DIR was written"
        );
        assert_eq!(
            std::fs::read(&decoy_config).expect("read decoy config"),
            decoy_config_before,
            "decoy GIT_CONFIG was modified"
        );
        assert_eq!(
            std::fs::read(&decoy_ignore).expect("read decoy ignore file"),
            decoy_ignore_before,
            "decoy ignore file was modified"
        );
        assert_eq!(
            std::fs::read_to_string(decoy.repo_path().join("decoy.txt"))
                .expect("read decoy worktree"),
            "decoy tracked\n"
        );
        assert_eq!(
            std::fs::read_to_string(decoy.repo_path().join("decoy-untracked.txt"))
                .expect("read decoy worktree"),
            "decoy untracked\n"
        );
        assert_eq!(
            std::fs::read_to_string(real_root.join("real.txt")).expect("read real worktree"),
            "real tracked\n"
        );
        assert_eq!(
            std::fs::read_to_string(real_root.join("real-untracked.txt"))
                .expect("read real worktree"),
            "real untracked\n"
        );
    }
}
