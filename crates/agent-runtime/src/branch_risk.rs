//! Time-bounded branch-point risk inspection (tool calls after fork and workspace Git state).

use super::{AgentRuntimeHost, AgentRuntimeManager, RuntimeError};
use gitlancer::{CliGitRunner, GitCommand, GitEnv, GitExecError, GitIntent, GitRunner};
use ora_contracts::{
    BranchWorkspaceStatus, CheckSessionBranchRiskRequest, CheckSessionBranchRiskResponse,
};
use ora_history::has_tool_calls_after_seq;
use std::time::Duration;

/// Upper bound for background branch risk probes so huge repositories never stall the UI.
const BRANCH_RISK_TIMEOUT: Duration = Duration::from_secs(2);
/// Bounded output capture for the workspace status probe.
const GIT_STATUS_MAX_STDOUT_BYTES: usize = 256 * 1024;
const GIT_STATUS_MAX_STDERR_BYTES: usize = 64 * 1024;

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Reports whether creating a branch at `cutoff_seq` needs workspace non-rollback confirmation.
    pub async fn check_session_branch_risk(
        &self,
        request: CheckSessionBranchRiskRequest,
    ) -> Result<CheckSessionBranchRiskResponse, RuntimeError> {
        let session = self.find_session(&request.session_id)?;
        let sessions_root = self.inner.sessions_root.clone();
        let session_id = request.session_id.clone();
        let cutoff_seq = request.cutoff_seq;
        let cwd = self.workspace_cwd(&session.workspace_id)?;

        let tool_scan = tokio::task::spawn_blocking(move || {
            has_tool_calls_after_seq(&sessions_root, &session_id, cutoff_seq)
        });
        let status_probe = tokio::task::spawn_blocking(move || probe_git_status(&cwd));

        let has_tools_after_fork = match tokio::time::timeout(BRANCH_RISK_TIMEOUT, tool_scan).await
        {
            Ok(Ok(Ok(has_tools))) => Some(has_tools),
            Ok(Ok(Err(error))) => {
                return Err(RuntimeError::internal(
                    "failed to inspect parent history for post-fork tool calls",
                    error,
                ));
            }
            // Timeout or task failure leaves the tool-call check unknown: require confirmation.
            Ok(Err(_)) | Err(_) => None,
        };
        let workspace_status = match status_probe.await {
            Ok(status) => status,
            Err(_) => BranchWorkspaceStatus::Unknown,
        };
        let requires_confirmation = match has_tools_after_fork {
            Some(has_tools) => {
                has_tools
                    || matches!(
                        workspace_status,
                        BranchWorkspaceStatus::Dirty | BranchWorkspaceStatus::Unknown
                    )
            }
            None => true,
        };
        Ok(CheckSessionBranchRiskResponse {
            workspace_status,
            has_tools_after_fork: has_tools_after_fork.unwrap_or(false),
            requires_confirmation,
        })
    }
}

/// Classifies one workspace directory's Git state through gitlancer, isolating inherited
/// repository overrides and killing Git at the timeout deadline.
fn probe_git_status(cwd: &std::path::Path) -> BranchWorkspaceStatus {
    let command = GitCommand::new(
        cwd.to_path_buf(),
        vec![
            "status".to_string(),
            "--porcelain".to_string(),
            "--untracked-files=normal".to_string(),
        ],
        GitEnv::default().with_english_messages(),
        GitIntent::ReadOnly,
    )
    .with_time_limit(BRANCH_RISK_TIMEOUT);
    match CliGitRunner.run_strict_utf8_bounded(
        &command,
        GIT_STATUS_MAX_STDOUT_BYTES,
        GIT_STATUS_MAX_STDERR_BYTES,
    ) {
        Ok(output) => {
            if output.stdout.trim().is_empty() {
                BranchWorkspaceStatus::Clean
            } else {
                BranchWorkspaceStatus::Dirty
            }
        }
        Err(GitExecError::NonZeroExit { stderr, .. }) => {
            if stderr.to_ascii_lowercase().contains("not a git repository") {
                BranchWorkspaceStatus::NotGit
            } else {
                BranchWorkspaceStatus::Unknown
            }
        }
        Err(_) => BranchWorkspaceStatus::Unknown,
    }
}
