//! Resolves the ordered file restore operations and their script review material.

use super::{OpenGit, RollbackPlan, git_failure, not_resumable, open_git};
use crate::error::BackendError;
use gitlancer::git::checkpoint_confirmation::RestorePathState;
use gitlancer::{ChangedSinceRequest, GitlancerError};
use ora_contracts::{
    PreviewRollbackRecoveryResponse, ResumeRollbackMode, RollbackRecoveryChange,
    RollbackRecoveryOperation,
};
use ora_domain::WorkflowRunId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Describes the files the rollback will overwrite or delete, in terms of their final checkpoint.
pub(in crate::workflow::run) struct PreparedRollback {
    pub(super) git: Option<OpenGit>,
    sources: HashMap<String, (String, String)>,
    workspace_prefix: PathBuf,
    pub(super) steps: Vec<(String, Vec<String>)>,
    plan_fingerprint: String,
}

pub(super) struct FileConfirmation {
    pub(super) preview: PreviewRollbackRecoveryResponse,
    pub(super) paths: HashMap<String, RestorePathState>,
    pub(super) physical: ora_utils::path::PhysicalDirectory,
}

impl PreparedRollback {
    /// Identifies the ordered, resolved restore plan for confirmation and replay checks.
    pub(in crate::workflow::run) fn plan_fingerprint(&self) -> &str {
        &self.plan_fingerprint
    }

    /// Binds the exact rollback plan to the real checkout and the observed contents of every path.
    pub(super) fn confirm_files(
        &self,
        run_id: &WorkflowRunId,
        generation: &str,
    ) -> Result<FileConfirmation, BackendError> {
        let git = self.git.as_ref().ok_or_else(not_resumable)?;
        let root = git.worktree.worktree_root().as_path();
        let physical = ora_utils::path::PhysicalDirectory::open(root)
            .map_err(|error| git_failure(error.to_string()))?;
        let mut paths = HashMap::new();
        let mut changes = Vec::new();
        let mut fingerprint = Vec::new();
        for (checkpoint, step) in &self.steps {
            for path in step {
                let state = capture_rollback_path(git, path)?;
                let operation = if git
                    .git
                    .checkpoint_regular_file(&git.worktree, checkpoint, path)
                    .map_err(|error| {
                        super::backup::unbacked(
                            path,
                            ora_contracts::RollbackBackupFailureReason::UnsupportedPath,
                            error,
                        )
                    })? {
                    RollbackRecoveryOperation::Restore
                } else {
                    RollbackRecoveryOperation::Delete
                };
                let bytes = match &state {
                    RestorePathState::File { sha256, readonly } => {
                        (Some(sha256.clone()), Some(*readonly))
                    }
                    RestorePathState::Missing => (None, None),
                };
                if let Some(previous) = paths.insert(path.clone(), state.clone())
                    && previous != state
                {
                    return Err(not_resumable());
                }
                fingerprint.push((path.clone(), operation, bytes));
                changes.push(RollbackRecoveryChange {
                    path: path.clone(),
                    operation,
                });
            }
        }
        let data = serde_json::to_vec(&(
            run_id,
            generation,
            self.plan_fingerprint(),
            physical.confirmation_identity(),
            fingerprint,
        ))
        .map_err(|error| {
            BackendError::internal("failed to encode rollback file confirmation", error)
        })?;
        Ok(FileConfirmation {
            preview: PreviewRollbackRecoveryResponse {
                changes,
                confirmation: ora_utils::hash::sha256_hex(&data),
            },
            paths,
            physical,
        })
    }

    /// True when rollback changes an ancestor entry, such as a directory symlink.
    pub(in crate::workflow::run) fn affects_ancestor(&self, path: &str) -> bool {
        let key = rollback_script_path(&self.workspace_prefix.join(path).to_string_lossy());
        key.match_indices('/')
            .any(|(index, _)| self.sources.contains_key(&key[..index]))
    }
    /// Returns the expected restored content for a selected path, or None when rollback leaves it alone.
    pub(in crate::workflow::run) fn read(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<Option<String>>, GitlancerError> {
        let key = rollback_script_path(&self.workspace_prefix.join(path).to_string_lossy());
        let Some((restore_path, checkpoint)) = self.sources.get(&key) else {
            return Ok(None);
        };
        // Git applies working-tree attributes when restoring a blob. A plan that also rewrites
        // governing attributes cannot safely preview the later filtered bytes using today's rules.
        if Path::new(restore_path)
            .ancestors()
            .skip(1)
            .any(|directory| {
                self.sources.contains_key(&rollback_script_path(
                    &directory.join(".gitattributes").to_string_lossy(),
                ))
            })
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "rollback changes the entry's Git attributes",
            )
            .into());
        }
        let git = self
            .git
            .as_ref()
            .ok_or_else(|| std::io::Error::other("restore plan has no Git worktree"))?;
        git.git
            .read_restored_file(&git.worktree, checkpoint, restore_path, max_bytes)
            .map(Some)
    }
}

/// Normalizes portable relative paths for lookup against Git's slash-separated paths.
pub(super) fn rollback_script_path(path: &str) -> String {
    let normalized = Path::new(path)
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// Resolves the same restore paths and precedence used by apply_rollback without restoring files.
pub(in crate::workflow::run) fn prepare_rollback(
    workspace_root: Option<&Path>,
    plan: &RollbackPlan,
    mode: ResumeRollbackMode,
) -> Result<PreparedRollback, BackendError> {
    if !plan.resumable()
        || (mode == ResumeRollbackMode::NodeFiles && !plan.node_files_available())
        || (mode == ResumeRollbackMode::Checkpoint && !plan.checkpoint_available)
    {
        return Err(not_resumable());
    }
    let mut sources = HashMap::new();
    let mut steps = Vec::new();
    let git = (mode != ResumeRollbackMode::Keep)
        .then(|| open_git(workspace_root.ok_or_else(not_resumable)?))
        .transpose()?;
    // Git reports paths relative to the checkout, while script sources are workspace-relative.
    // Preserve that distinction for workspaces located inside a repository subdirectory.
    let workspace_prefix = if let Some(git) = &git {
        let workspace = workspace_root
            .ok_or_else(not_resumable)?
            .canonicalize()
            .map_err(|error| git_failure(error.to_string()))?;
        let checkout = git
            .worktree
            .worktree_root()
            .as_path()
            .canonicalize()
            .map_err(|error| git_failure(error.to_string()))?;
        workspace
            .strip_prefix(checkout)
            .map_err(|error| git_failure(error.to_string()))?
            .to_path_buf()
    } else {
        PathBuf::new()
    };
    match mode {
        ResumeRollbackMode::NodeFiles => {
            for node in plan.failed.iter().rev() {
                if let Some(checkpoint) = &node.checkpoint {
                    let paths = node
                        .node_file_changes
                        .iter()
                        .map(|change| change.path.clone())
                        .collect::<Vec<_>>();
                    if !paths.is_empty() {
                        steps.push((checkpoint.clone(), paths));
                    }
                    for change in &node.node_file_changes {
                        sources.insert(
                            rollback_script_path(&change.path),
                            (change.path.clone(), checkpoint.clone()),
                        );
                    }
                }
            }
        }
        ResumeRollbackMode::Checkpoint => {
            let checkpoint = plan.checkpoint_oid.as_deref().ok_or_else(not_resumable)?;
            let git = git.as_ref().ok_or_else(not_resumable)?;
            let paths = git
                .git
                .restore_all_paths(ChangedSinceRequest {
                    worktree: &git.worktree,
                    commit_oid: checkpoint,
                })
                .map_err(|error| git_failure(error.to_string()))?;
            for path in &paths {
                sources.insert(
                    rollback_script_path(path),
                    (path.clone(), checkpoint.to_string()),
                );
            }
            steps.push((checkpoint.to_string(), paths));
        }
        ResumeRollbackMode::Keep => {}
    }
    let paths: std::collections::BTreeMap<_, _> = sources.iter().collect();
    let failed: Vec<_> = plan
        .failed
        .iter()
        .map(|node| (&node.node_run_id, &node.checkpoint))
        .collect();
    let fingerprint = serde_json::json!({"mode": mode, "checkpoint": plan.checkpoint_oid, "failed": failed, "paths": paths, "steps": steps});
    let plan_fingerprint = ora_utils::hash::sha256_hex(fingerprint.to_string().as_bytes());
    Ok(PreparedRollback {
        git,
        sources,
        workspace_prefix,
        steps,
        plan_fingerprint,
    })
}

/// Captures the current path, refusing anything rooted in a newly nested checkout.
pub(super) fn capture_rollback_path(
    git: &OpenGit,
    path: &str,
) -> Result<RestorePathState, BackendError> {
    RestorePathState::capture(&git.worktree, path).map_err(|error| {
        super::backup::unbacked(
            path,
            ora_contracts::RollbackBackupFailureReason::UnsupportedPath,
            error,
        )
    })
}
