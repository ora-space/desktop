//! Resolves the ordered file restore operations and their script review material.

use super::{OpenGit, RollbackPlan, git_failure, not_resumable, open_git};
use crate::error::BackendError;
use gitlancer::{ChangedSinceRequest, GitlancerError};
use ora_contracts::ResumeRollbackMode;
use std::collections::HashMap;
use std::path::Path;

/// Describes the files the rollback will overwrite or delete, in terms of their final checkpoint.
pub(in crate::workflow::run) struct PreparedRollback {
    pub(super) git: Option<OpenGit>,
    sources: HashMap<String, (String, String)>,
    pub(super) steps: Vec<(String, Vec<String>)>,
    plan_fingerprint: String,
}

impl PreparedRollback {
    /// Identifies the ordered, resolved restore plan for confirmation and replay checks.
    pub(in crate::workflow::run) fn plan_fingerprint(&self) -> &str {
        &self.plan_fingerprint
    }

    /// True when rollback changes an ancestor entry, such as a directory symlink.
    pub(in crate::workflow::run) fn affects_ancestor(&self, path: &str) -> bool {
        let key = rollback_script_path(path);
        key.match_indices('/')
            .any(|(index, _)| self.sources.contains_key(&key[..index]))
    }
    /// Returns the expected restored content for a selected path, or None when rollback leaves it alone.
    pub(in crate::workflow::run) fn read(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<Option<String>>, GitlancerError> {
        let Some((restore_path, checkpoint)) = self.sources.get(&rollback_script_path(path)) else {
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
fn rollback_script_path(path: &str) -> String {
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
        steps,
        plan_fingerprint,
    })
}
