use super::{
    COMPACT_CONTEXT_ARGS, DiffRequest, DiffResponse, DiffScope, MAX_DIFF_BYTES,
    MAX_DIFF_STDERR_BYTES, REVIEW_DIFF_BYTES, build_tracked_diff_command, build_untracked_command,
    isolated_git_dir, map_bounded_diff_error,
};
use crate::domain::refs::CommitId;
use crate::error::{DomainError, GitlancerError};
use crate::exec::command::GitCommand;
use crate::exec::runner::GitRunner;
use crate::git::Git;
use crate::git::checkpoint::{ChangeStatus, ChangedPath};
use crate::parse::checkpoint::parse_name_status_z;
use std::collections::BTreeMap;
use std::path::{Component, Path};

/// One entry in the review list, with the source path for a rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
}

/// Changed paths from the same Git comparison used for a workspace patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFilesResponse {
    pub head_commit_id: CommitId,
    pub files: Vec<DiffFile>,
}

impl<R: GitRunner> Git<R> {
    /// Lists changed paths without generating or reading the patch bodies.
    pub fn diff_files(
        &self,
        request: DiffRequest<'_>,
    ) -> Result<DiffFilesResponse, GitlancerError> {
        self.changed_files(request, &["--name-status", "-z"])
    }

    /// Index writes must also account for gitlinks hidden by diff.ignoreSubmodules
    /// or .gitmodules and intent-to-add entries omitted by the review diff.
    pub(crate) fn staged_files_for_restore(
        &self,
        worktree: &crate::domain::worktree::WorktreeHandle,
    ) -> Result<DiffFilesResponse, GitlancerError> {
        self.changed_files(
            DiffRequest {
                worktree,
                scope: DiffScope::Staged,
                base_commit_id: None,
            },
            &[
                "--name-status",
                "-z",
                "--ignore-submodules=none",
                "--ita-visible-in-index",
            ],
        )
    }

    fn changed_files(
        &self,
        request: DiffRequest<'_>,
        output: &[&str],
    ) -> Result<DiffFilesResponse, GitlancerError> {
        let head_commit_id = self.diff_head(request.worktree)?;
        // Resolve the comparison and its response label from the same revision.
        let tracked = self.review_paths(
            &build_tracked_diff_command(&request, &[], output, head_commit_id.as_str()),
            MAX_DIFF_BYTES,
        )?;
        let mut files = BTreeMap::new();
        for ChangedPath { path, status, .. } in parse_name_status_z(&tracked)? {
            let (status, old_path) = match status {
                ChangeStatus::Added => ("A".to_string(), None),
                ChangeStatus::Modified => ("M".to_string(), None),
                ChangeStatus::Deleted => ("D".to_string(), None),
                ChangeStatus::Renamed { from } => ("R".to_string(), Some(from)),
                ChangeStatus::Other(code) => (code, None),
            };
            files.insert(
                path.clone(),
                DiffFile {
                    path,
                    old_path,
                    status,
                },
            );
        }
        if includes_untracked(request.scope) {
            let paths = self.review_paths(
                &build_untracked_command(request.worktree, &[]),
                MAX_DIFF_BYTES,
            )?;
            for path in paths.split_terminator('\0') {
                files.entry(path.to_owned()).or_insert_with(|| DiffFile {
                    path: path.to_owned(),
                    old_path: None,
                    status: "A".to_owned(),
                });
            }
        }
        Ok(DiffFilesResponse {
            head_commit_id,
            files: files.into_values().collect(),
        })
    }

    /// Reads a compact patch for the selected path, including the source side of a rename.
    pub fn diff_file(
        &self,
        request: DiffRequest<'_>,
        path: &str,
        old_path: Option<&str>,
    ) -> Result<DiffResponse, GitlancerError> {
        validate_review_path(&request, path)?;
        if let Some(old_path) = old_path {
            validate_review_path(&request, old_path)?;
        }
        let head_commit_id = self.diff_head(request.worktree)?;
        let mut command = build_tracked_diff_command(
            &request,
            &[],
            COMPACT_CONTEXT_ARGS,
            head_commit_id.as_str(),
        );
        command.args.extend(preview_pathspecs(path, old_path));
        let mut patch = self.review_output(&command, REVIEW_DIFF_BYTES)?;
        if includes_untracked(request.scope) {
            let mut command = build_untracked_command(request.worktree, &[]);
            command
                .args
                .extend(["--".to_string(), format!(":(top,literal){path}")]);
            let paths = self.review_paths(&command, MAX_DIFF_BYTES)?;
            // Git's literal pathspec also matches a directory prefix. Only a
            // path returned verbatim by ls-files may reach the no-index reader.
            if paths
                .split_terminator('\0')
                .any(|candidate| candidate == path)
            {
                self.append_untracked(
                    request.worktree,
                    path,
                    &isolated_git_dir(),
                    COMPACT_CONTEXT_ARGS,
                    REVIEW_DIFF_BYTES,
                    &mut patch,
                )?;
            }
        }
        Ok(DiffResponse {
            head_commit_id,
            patch,
        })
    }

    /// Applies the patch budget and size-error mapping to every review read.
    /// Paths can feed index writes. Never substitute invalid bytes with another file's name.
    fn review_paths(
        &self,
        command: &GitCommand,
        max_bytes: usize,
    ) -> Result<String, GitlancerError> {
        self.runner()
            .run_strict_utf8_bounded(command, max_bytes, MAX_DIFF_STDERR_BYTES)
            .map(|output| output.stdout)
            .map_err(|error| map_bounded_diff_error(error, max_bytes))
    }

    fn review_output(
        &self,
        command: &GitCommand,
        max_bytes: usize,
    ) -> Result<String, GitlancerError> {
        self.runner()
            .run_bounded(command, max_bytes, MAX_DIFF_STDERR_BYTES)
            .map(|output| output.stdout)
            .map_err(|error| map_bounded_diff_error(error, max_bytes))
    }
}

/// Checks that a preview selection names a repository-relative file path.
fn validate_review_path(request: &DiffRequest<'_>, path: &str) -> Result<(), GitlancerError> {
    let relative = Path::new(path);
    // Path::components drops trailing slashes, which Git treats as directory selectors.
    if path.is_empty()
        || path.contains('\0')
        || path.ends_with('/')
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(DomainError::PathOutsideWorktree {
            path: relative.to_path_buf(),
            worktree: request.worktree.worktree_root().as_path().to_path_buf(),
        }
        .into());
    }
    Ok(())
}

/// Keeps literal prefixes available for Git's tree pruning while excluding directory contents.
fn preview_pathspecs(path: &str, old_path: Option<&str>) -> Vec<String> {
    if let Some(old_path) = old_path
        && (is_git_descendant(path, old_path) || is_git_descendant(old_path, path))
    {
        // Excluding either directory here would also remove an explicit rename candidate.
        return vec![exact_pathspec(path), exact_pathspec(old_path)];
    }

    [Some(path), old_path]
        .into_iter()
        .flatten()
        .flat_map(|path| {
            // An explicit recursive glob ignores the caller's default pathspec mode.
            [
                format!(":(top,literal){path}"),
                format!(":(top,glob,exclude){}/**", escape_pathspec(path)),
            ]
        })
        .collect()
}

/// Git reports slash-delimited repository paths on every platform.
fn is_git_descendant(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|suffix| suffix.starts_with('/'))
}

/// Anchors a preview path so Git can pair rename candidates without including descendants.
fn exact_pathspec(path: &str) -> String {
    // Force glob matching from the first byte. Git otherwise accepts a
    // literal prefix followed by a slash as a directory match.
    let escaped = escape_pathspec(path);
    let anchor = if escaped.starts_with('\\') { "" } else { "\\" };
    format!(":(top,glob){anchor}{escaped}")
}

/// Quotes Git wildmatch metacharacters without changing repository path bytes.
fn escape_pathspec(path: &str) -> String {
    let mut pattern = String::new();
    for character in path.chars() {
        if matches!(character, '\\' | '*' | '?' | '[') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
}

/// Only comparisons against the live worktree include untracked files.
fn includes_untracked(scope: DiffScope) -> bool {
    matches!(scope, DiffScope::Branch | DiffScope::Unstaged)
}

#[cfg(test)]
mod tests {
    use super::preview_pathspecs;
    use pretty_assertions::assert_eq;

    /// Pins the literal include used for pruning and the component boundary for renames.
    #[test]
    fn preview_uses_literal_includes_except_for_nested_renames() {
        assert_eq!(
            preview_pathspecs("dir/new[1].txt", /*old_path*/ None),
            [
                ":(top,literal)dir/new[1].txt",
                r":(top,glob,exclude)dir/new\[1].txt/**",
            ],
        );
        assert_eq!(
            preview_pathspecs("dir/new.txt", Some("dir/new")),
            [
                ":(top,literal)dir/new.txt",
                ":(top,glob,exclude)dir/new.txt/**",
                ":(top,literal)dir/new",
                ":(top,glob,exclude)dir/new/**",
            ],
        );
        for (path, old_path) in [("dir/file", "dir"), ("dir", "dir/file")] {
            assert_eq!(
                preview_pathspecs(path, Some(old_path)),
                [
                    format!(r":(top,glob)\{path}"),
                    format!(r":(top,glob)\{old_path}"),
                ],
            );
        }
    }
}
