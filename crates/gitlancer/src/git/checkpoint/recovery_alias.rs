//! Direct recovery-source refs and feature probes for the system Git.

use super::{checkpoint_ref, worktree_cwd};
use crate::{
    Git, GitCommand, GitEnv, GitExecError, GitIntent, GitRunner, GitlancerError, WorktreeHandle,
};
use ora_utils::fs::read_regular_file_bounded_no_follow;
use ora_utils::path::{
    PhysicalDirectory, check_directory_without_symlinks, has_multiple_hard_links,
    normalize_absolute,
};
use std::io::{self, ErrorKind};
use std::path::PathBuf;

const CHECKPOINT_PREFIX: &str = "refs/ora/checkpoints/";
const REF_LIMIT: usize = 4096;

impl<R: GitRunner> Git<R> {
    /// Probes the actual executable, since distributions may backport individual Git options.
    pub fn require_checkpoint_attribute_source(
        &self,
        worktree: &WorktreeHandle,
        tree: &str,
    ) -> Result<(), GitlancerError> {
        let result = self.runner().run(&GitCommand::new(
            worktree_cwd(worktree),
            vec![format!("--attr-source={tree}"), "--version".into()],
            GitEnv::default().with_english_messages(),
            GitIntent::ReadOnly,
        ));
        match result {
            Ok(_) => Ok(()),
            Err(error) if option_unavailable(&error, "attr-source") => {
                Err(self.recovery_capability_unavailable(worktree, "2.41"))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Checks source readability before the caller can replace its last recovery alias or write files.
    /// The candidate name is unique; a separate probe never becomes the eligible latest source.
    pub fn verify_checkpoint_alias(
        &self,
        worktree: &WorktreeHandle,
        target: &str,
    ) -> Result<(), GitlancerError> {
        let probe = format!("recovery-probe-{target}");
        self.set_checkpoint_alias(worktree, &probe, target)?;
        let observed = self.checkpoint_alias_target(worktree, &probe);
        let cleanup = self.runner().run(&GitCommand::new(
            worktree_cwd(worktree),
            vec![
                "symbolic-ref".into(),
                "--delete".into(),
                checkpoint_ref(&probe),
            ],
            GitEnv::default(),
            GitIntent::Mutating,
        ));
        if observed? != target {
            return Err(invalid_ref(
                "recovery alias did not resolve to the exact candidate",
            ));
        }
        cleanup?;
        Ok(())
    }

    /// Publishes an alias atomically through Git. Prefer a regular loose symref on files backends
    /// so old Git readers can verify its direct target without following a filesystem link.
    pub fn set_checkpoint_alias(
        &self,
        worktree: &WorktreeHandle,
        name: &str,
        target: &str,
    ) -> Result<(), GitlancerError> {
        self.runner().run(&GitCommand::new(
            worktree_cwd(worktree),
            vec![
                "-c".into(),
                "core.preferSymlinkRefs=false".into(),
                "symbolic-ref".into(),
                checkpoint_ref(name),
                checkpoint_ref(target),
            ],
            GitEnv::default(),
            GitIntent::Mutating,
        ))?;
        Ok(())
    }

    /// Reads the direct target, rejecting symbolic chains rather than granting recovery eligibility
    /// to the recursively resolved leaf. Modern Git supplies the direct observation natively.
    pub fn checkpoint_alias_target(
        &self,
        worktree: &WorktreeHandle,
        name: &str,
    ) -> Result<String, GitlancerError> {
        let reference = checkpoint_ref(name);
        let native = self.runner().run_strict_utf8_bounded(
            &GitCommand::new(
                worktree_cwd(worktree),
                vec![
                    "symbolic-ref".into(),
                    "--no-recurse".into(),
                    reference.clone(),
                ],
                GitEnv::default().with_english_messages(),
                GitIntent::ReadOnly,
            ),
            REF_LIMIT,
            REF_LIMIT,
        );
        let target = match native {
            Ok(output) => output.stdout.trim_end_matches(['\r', '\n']).to_owned(),
            Err(error) if option_unavailable(&error, "no-recurse") => {
                self.read_files_alias(worktree, &reference)?
            }
            Err(error) => return Err(error.into()),
        };
        let name = target
            .strip_prefix(CHECKPOINT_PREFIX)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid_ref("checkpoint alias has an invalid target"))?;
        // Even the native non-recursive lookup can return a symbolic target. Recovery sources
        // must be immutable checkpoint refs rather than another mutable alias.
        match self.runner().run_bounded(
            &GitCommand::new(
                worktree_cwd(worktree),
                vec!["symbolic-ref".into(), "--quiet".into(), target.clone()],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            REF_LIMIT,
            REF_LIMIT,
        ) {
            Err(GitExecError::NonZeroExit { code: Some(1), .. }) => Ok(name.to_owned()),
            Ok(_) => Err(invalid_ref(
                "checkpoint alias points to another symbolic ref",
            )),
            Err(error) => Err(error.into()),
        }
    }

    /// Old Git's normal symbolic-ref lookup is recursive. Read the files backend's loose
    /// direct ref and cross-check it with Git's recursive observation. A different result means
    /// there is an intermediate ref, or the alias changed during observation.
    fn read_files_alias(
        &self,
        worktree: &WorktreeHandle,
        reference: &str,
    ) -> Result<String, GitlancerError> {
        self.runner().run(&GitCommand::new(
            worktree_cwd(worktree),
            vec!["check-ref-format".into(), reference.into()],
            GitEnv::default(),
            GitIntent::ReadOnly,
        ))?;
        let paths = self.runner().run_strict_utf8_bounded(
            &GitCommand::new(
                worktree_cwd(worktree),
                vec![
                    "rev-parse".into(),
                    "--path-format=absolute".into(),
                    "--git-common-dir".into(),
                    "--git-path".into(),
                    reference.into(),
                ],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            /*max_stdout_bytes*/ 32768,
            REF_LIMIT,
        )?;
        let mut lines = paths.stdout.lines();
        let common = lines
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| invalid_ref("missing Git common directory"))?;
        let path = lines
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| invalid_ref("missing Git ref path"))?;
        let expected_common = self.checkout_git_directory(worktree.repo_root().as_path())?;
        if lines.next().is_some()
            || !common.is_absolute()
            || !path.is_absolute()
            || normalize_absolute(&path) != normalize_absolute(&common.join(reference))
            || PhysicalDirectory::open(&common)? != PhysicalDirectory::open(&expected_common)?
        {
            return Err(self.recovery_capability_unavailable(worktree, "2.39"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| invalid_ref("missing Git ref parent"))?;
        // Reject redirected ref storage. The current proof deliberately supports only loose,
        // ordinary files in the real common directory (including linked-worktree callers).
        match check_directory_without_symlinks(parent) {
            Err(error) if error.kind() == ErrorKind::InvalidInput => {
                return Err(self.recovery_capability_unavailable(worktree, "2.39"));
            }
            other => other?,
        }
        #[cfg(windows)]
        ora_utils::path::check_windows_relative_spelling(&common, std::path::Path::new(reference))?;
        let parent_identity = PhysicalDirectory::open(parent)?;
        if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Err(self.recovery_capability_unavailable(worktree, "2.39"));
        }
        if has_multiple_hard_links(&path)? {
            return Err(invalid_ref("recovery alias has multiple hard links"));
        }
        let bytes = read_regular_file_bounded_no_follow(&path, REF_LIMIT)?;
        let target = std::str::from_utf8(&bytes)
            .map_err(|_| invalid_ref("non-UTF-8 recovery alias"))?
            .strip_prefix("ref: ")
            .and_then(|value| value.strip_suffix('\n'))
            .filter(|value| value.starts_with(CHECKPOINT_PREFIX) && !value.contains(['\n', '\r']))
            .ok_or_else(|| invalid_ref("malformed direct recovery alias"))?;
        let git_target = self.runner().run_strict_utf8_bounded(
            &GitCommand::new(
                worktree_cwd(worktree),
                vec!["symbolic-ref".into(), reference.into()],
                GitEnv::default(),
                GitIntent::ReadOnly,
            ),
            REF_LIMIT,
            REF_LIMIT,
        )?;
        check_directory_without_symlinks(parent)?;
        #[cfg(windows)]
        ora_utils::path::check_windows_relative_spelling(&common, std::path::Path::new(reference))?;
        if git_target.stdout.trim_end_matches(['\r', '\n']) != target
            || PhysicalDirectory::open(parent)? != parent_identity
            || has_multiple_hard_links(&path)?
            || read_regular_file_bounded_no_follow(&path, REF_LIMIT)? != bytes
        {
            return Err(invalid_ref(
                "recovery alias changed or points through a symbolic chain",
            ));
        }
        Ok(target.to_owned())
    }

    /// Includes the actual executable version for actionable diagnostics without using it as a gate.
    fn recovery_capability_unavailable(
        &self,
        worktree: &WorktreeHandle,
        minimum_version: &'static str,
    ) -> GitlancerError {
        let version = self
            .runner()
            .run_bounded(
                &GitCommand::new(
                    worktree_cwd(worktree),
                    vec!["--version".into()],
                    GitEnv::default(),
                    GitIntent::ReadOnly,
                ),
                /*max_stdout_bytes*/ 256,
                REF_LIMIT,
            )
            .map(|output| {
                output
                    .stdout
                    .trim()
                    .strip_prefix("git version ")
                    .unwrap_or("unknown")
                    .to_owned()
            })
            .unwrap_or_else(|_| "unknown".to_owned());
        GitlancerError::RecoveryCapabilityUnavailable {
            version,
            minimum_version,
        }
    }
}

/// Only an explicit unsupported-option diagnostic selects the compatibility path.
fn option_unavailable(error: &GitExecError, option: &str) -> bool {
    matches!(error, GitExecError::NonZeroExit { code: Some(129), stderr, .. }
        if stderr.lines().any(|line| line.contains("unknown option") && line.contains(option)))
}

/// Reports invalid or inconsistent ref observations without exposing their contents.
fn invalid_ref(message: &str) -> GitlancerError {
    io::Error::new(ErrorKind::InvalidData, message).into()
}
