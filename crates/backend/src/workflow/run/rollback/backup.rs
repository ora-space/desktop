//! Creates a byte-verified pre-rollback checkpoint before publishing it as a recovery source.

use super::{OpenGit, git_failure, not_resumable};
use crate::error::{BackendError, ErrorClassification};
use gitlancer::git::checkpoint_confirmation::{RestorePathState, is_recovery_attribute_path};
use gitlancer::{GitlancerError, SnapshotWorktreeRequest};
use ora_contracts::{
    PublicError, RecoveryGitUnsupportedParams, RollbackBackupFailureReason as Reason,
};
use ora_domain::WorkflowRunId;
use std::collections::{BTreeMap, HashMap};

const SCOPE_MESSAGE: &str = "ora pre-rollback recovery scope v2\n\n";

/// The snapshot commit itself carries the original-byte evidence and its fixed restore scope.
/// Publishing its alias is a single atomic Git ref replacement.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct VerifiedPath {
    pub(super) path: String,
    pub(super) sha256: Option<String>,
}

/// Binds a recovery commit to one unique attempt, even when its file tree, timestamp and scope
/// match another attempt exactly.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct ScopeMetadata {
    attempt: String,
    paths: Vec<VerifiedPath>,
}

impl VerifiedPath {
    /// Compares raw file bytes and existence; permissions are deliberately outside this promise.
    pub(super) fn matches(&self, state: &RestorePathState) -> bool {
        match state {
            RestorePathState::Missing => self.sha256.is_none(),
            RestorePathState::File { sha256, .. } => self.sha256.as_ref() == Some(sha256),
        }
    }
}

/// Creates an unpublished candidate and verifies every path under all relevant checkout contexts.
pub(super) fn candidate(
    git: &OpenGit,
    run_id: &WorkflowRunId,
    now: i64,
    steps: &[(String, Vec<String>)],
    states: &HashMap<String, RestorePathState>,
) -> Result<(String, String), BackendError> {
    let mut attributes = Vec::new();
    let mut contexts = Vec::new();
    for (target, paths) in steps {
        let mut step_attributes = Vec::new();
        for path in paths {
            if is_recovery_attribute_path(path)
                .map_err(|error| unbacked(path, Reason::UnsupportedPath, error.to_string()))?
            {
                if path.rsplit('/').next() != Some(".gitattributes")
                    || attributes.contains(&path.as_str())
                {
                    return Err(unbacked(
                        path,
                        Reason::AttributeContext,
                        "attribute path aliases or is rewritten in multiple rollback steps",
                    ));
                }
                attributes.push(path.as_str());
                // A recorded node change may already have been undone by the user. An absent
                // path that is also absent in its target cannot change the active attributes.
                // Keep it in the repeated-path check and in the verified recovery scope.
                if matches!(states.get(path), Some(RestorePathState::Missing))
                    && !git
                        .git
                        .checkpoint_regular_file(&git.worktree, target, path)
                        .map_err(|error| unbacked(path, Reason::UnsupportedPath, error))?
                {
                    continue;
                }
                step_attributes.push(path.as_str());
            }
        }
        if !step_attributes.is_empty() {
            contexts.push((target.as_str(), step_attributes));
        }
    }
    let targets = contexts
        .iter()
        .map(|(target, attributes)| (*target, attributes.as_slice()))
        .collect::<Vec<_>>();
    // Even a currently absent attribute file can require a future recovery to remove the
    // newly-created rule. Do not take a destructive plan on a Git that cannot prove that context.
    if let Some((target, [attribute, ..])) = targets.first() {
        require_attribute_source(git, target, attribute)?;
    }
    let ordered = states.iter().collect::<BTreeMap<_, _>>();
    let scope = ordered
        .iter()
        .map(|(path, state)| VerifiedPath {
            path: (*path).clone(),
            sha256: match state {
                RestorePathState::Missing => None,
                RestorePathState::File { sha256, .. } => Some(sha256.clone()),
            },
        })
        .collect::<Vec<_>>();

    // A versioned name prevents a missing or malformed scope from falling back to legacy behavior.
    let attempt = uuid::Uuid::new_v4();
    let name = format!("pre-rollback-{run_id}-v2-{now}-{attempt}");
    let metadata = ScopeMetadata {
        attempt: attempt.to_string(),
        paths: scope,
    };
    let message = format!(
        "{SCOPE_MESSAGE}{}",
        serde_json::to_string(&metadata)
            .map_err(|error| BackendError::internal("encode rollback recovery scope", error))?
    );
    #[cfg(test)]
    super::recovery::notify_snapshot_hook(&name, false);
    let oid = git
        .git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &git.worktree,
            name: &name,
            message: &message,
        })
        .map_err(|error| git_failure(format!("failed to write pre-rollback checkpoint: {error}")))?
        .commit_oid;
    #[cfg(test)]
    super::recovery::notify_snapshot_hook(&name, true);

    for (path, state) in ordered {
        verify_path(git, &oid, &targets, path, state)?;
    }
    // Prove the metadata is readable from the actual commit before publishing its alias.
    if read_scope(git, run_id, &name, &oid)?.as_ref() != Some(&metadata.paths) {
        return Err(git_failure(
            "checkpoint recovery scope could not be verified".into(),
        ));
    }
    let observed_oid = git
        .git
        .verify_checkpoint_alias(&git.worktree, &name)
        .and_then(|()| git.git.read_checkpoint_ref(&git.worktree, &name))
        .map_err(|error| {
            recovery_capability_error(&error, None).unwrap_or_else(|| {
                git_failure(format!(
                    "cannot verify recovery source readability: {error}"
                ))
            })
        })?;
    if observed_oid != oid {
        return Err(git_failure(
            "recovery source no longer points to the verified checkpoint".into(),
        ));
    }
    Ok((name, oid))
}

/// A changed attribute plan needs Git's actual tree-attribute capability before it may write.
pub(super) fn require_attribute_source(
    git: &OpenGit,
    tree: &str,
    attribute: &str,
) -> Result<(), BackendError> {
    git.git
        .require_checkpoint_attribute_source(&git.worktree, tree)
        .map_err(|error| {
            recovery_capability_error(&error, Some(attribute))
                .unwrap_or_else(|| unbacked(attribute, Reason::AttributeContext, error))
        })
}

/// Keeps unsupported Git distinct from missing, stale, or corrupted recovery sources.
pub(super) fn recovery_capability_error(
    error: &GitlancerError,
    path: Option<&str>,
) -> Option<BackendError> {
    let GitlancerError::RecoveryCapabilityUnavailable {
        version,
        minimum_version,
    } = error
    else {
        return None;
    };
    Some(BackendError::new(
        ErrorClassification::Conflict,
        PublicError::WorkflowRecoveryGitUnsupported(Box::new(RecoveryGitUnsupportedParams {
            git_version: version.clone(),
            minimum_version: (*minimum_version).to_owned(),
            path: path.map(str::to_owned),
        })),
        error.to_string(),
    ))
}

/// Verifies the snapshot for a file, using the same Git attribute and byte checks for both
/// initial rollback and explicit recovery. Absent paths must also be absent from the snapshot.
pub(super) fn verify_path(
    git: &OpenGit,
    backup: &str,
    targets: &[(&str, &[&str])],
    path: &str,
    state: &RestorePathState,
) -> Result<bool, BackendError> {
    let expected = match state {
        RestorePathState::Missing => None,
        RestorePathState::File { sha256, .. } => Some(sha256.as_str()),
    };
    let present = git
        .git
        .checkpoint_regular_file(&git.worktree, backup, path)
        .map_err(|error| unbacked(path, Reason::UnsupportedPath, error.to_string()))?;
    if present != expected.is_some() {
        return Err(unbacked(
            path,
            Reason::MissingFromCheckpoint,
            "checkpoint does not preserve the original existence of the path",
        ));
    }
    if expected.is_none() {
        return Ok(false);
    }
    let mut sources = vec![None];
    for &(target, changed_attributes) in targets {
        if git
            .git
            .verify_recovery_attributes(&git.worktree, target, backup, path, changed_attributes)
            .map_err(|error| unbacked(path, Reason::AttributeContext, error.to_string()))?
        {
            // Only a step that writes a governing attribute can change this path's
            // checkout context. A second such step can create an unverified mixture.
            if sources.len() > 1 {
                return Err(unbacked(
                    path,
                    Reason::AttributeContext,
                    "multiple rollback steps change governing attribute files",
                ));
            }
            sources.extend([Some(target), Some(backup)]);
        }
    }
    sources.sort_unstable();
    sources.dedup();
    verify_checkout_bytes(git, backup, path, expected, &sources)?;
    Ok(sources.len() > 1)
}

/// Checks the original file bytes in every attribute context that a confirmed operation may use.
pub(super) fn verify_checkout_bytes(
    git: &OpenGit,
    checkpoint: &str,
    path: &str,
    expected: Option<&str>,
    sources: &[Option<&str>],
) -> Result<(), BackendError> {
    for &source in sources {
        let restored = git
            .git
            .checkpoint_restored_sha256(&git.worktree, checkpoint, path, source)
            .map_err(|error| unbacked(path, Reason::VerificationFailed, error.to_string()))?;
        if restored.as_deref() != expected {
            return Err(unbacked(
                path,
                Reason::TransformedBytes,
                "checkpoint checkout does not reproduce the original bytes",
            ));
        }
    }
    Ok(())
}

/// Returns the fixed scope for versioned recovery checkpoints. Historical aliases deliberately
/// retain their original whole-difference behavior.
pub(super) fn read_scope(
    git: &OpenGit,
    run_id: &WorkflowRunId,
    source: &str,
    oid: &str,
) -> Result<Option<Vec<VerifiedPath>>, BackendError> {
    if !source.starts_with(&format!("pre-rollback-{run_id}-v2-")) {
        return Ok(None);
    }
    let message = git
        .git
        .checkpoint_message(&git.worktree, oid)
        .map_err(|_| not_resumable())?;
    let encoded = message
        .strip_prefix(SCOPE_MESSAGE)
        .ok_or_else(not_resumable)?;
    let metadata = serde_json::from_str::<ScopeMetadata>(encoded).map_err(|_| not_resumable())?;
    if uuid::Uuid::parse_str(&metadata.attempt).is_err()
        || !source.ends_with(&format!("-{}", metadata.attempt))
        || metadata
            .paths
            .windows(2)
            .any(|pair| pair[0].path >= pair[1].path)
    {
        return Err(not_resumable());
    }
    let scope = metadata.paths;
    Ok(Some(scope))
}

/// Carries a safe localized category and path to the client while retaining the underlying diagnostic.
pub(super) fn unbacked(
    path: &str,
    reason: Reason,
    diagnostic: impl std::fmt::Display,
) -> BackendError {
    git_failure(format!("cannot protect rollback path {path}: {diagnostic}"))
        .with_unbacked_path(path.to_owned())
        .with_unbacked_reason(reason)
}
