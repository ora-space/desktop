//! Time-bounded branch-point risk inspection (tool calls after fork and workspace Git state).

use super::{AgentRuntimeHost, AgentRuntimeManager, RuntimeError};
use ora_contracts::{
    BranchWorkspaceStatus, CheckSessionBranchRiskRequest, CheckSessionBranchRiskResponse,
};
use ora_history::has_tool_calls_after_seq;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Upper bound for the background Git status probe so huge repositories never stall the UI.
const GIT_STATUS_TIMEOUT: Duration = Duration::from_secs(2);

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Reports whether creating a branch at `fork_from_seq` needs workspace non-rollback confirmation.
    pub async fn check_session_branch_risk(
        &self,
        request: CheckSessionBranchRiskRequest,
    ) -> Result<CheckSessionBranchRiskResponse, RuntimeError> {
        let session = self.find_session(&request.session_id)?;
        let has_tools_after_fork = has_tool_calls_after_seq(
            &self.inner.sessions_root,
            &request.session_id,
            request.cutoff_seq,
        )
        .map_err(|error| {
            RuntimeError::internal(
                "failed to inspect parent history for post-fork tool calls",
                error,
            )
        })?;
        let cwd = self.workspace_cwd(&session.workspace_id)?;
        let workspace_status = probe_git_status(cwd).await;
        let requires_confirmation = has_tools_after_fork
            || matches!(
                workspace_status,
                BranchWorkspaceStatus::Dirty | BranchWorkspaceStatus::Unknown
            );
        Ok(CheckSessionBranchRiskResponse {
            workspace_status,
            has_tools_after_fork,
            requires_confirmation,
        })
    }
}

/// Runs `git status --porcelain` off the async executor under a hard timeout.
async fn probe_git_status(cwd: PathBuf) -> BranchWorkspaceStatus {
    let handle = tokio::task::spawn_blocking(move || run_git_status(&cwd));
    match tokio::time::timeout(GIT_STATUS_TIMEOUT, handle).await {
        Ok(Ok(status)) => status,
        Ok(Err(_)) | Err(_) => BranchWorkspaceStatus::Unknown,
    }
}

/// Classifies one workspace directory's Git state, treating non-repositories separately.
fn run_git_status(cwd: &std::path::Path) -> BranchWorkspaceStatus {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["status", "--porcelain", "--untracked-files=normal"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => return BranchWorkspaceStatus::Unknown,
    };
    if output.status.success() {
        return if output.stdout.iter().all(u8::is_ascii_whitespace) {
            BranchWorkspaceStatus::Clean
        } else {
            BranchWorkspaceStatus::Dirty
        };
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.to_ascii_lowercase().contains("not a git repository") {
        BranchWorkspaceStatus::NotGit
    } else {
        BranchWorkspaceStatus::Unknown
    }
}
