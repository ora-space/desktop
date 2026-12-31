//! The two directories of a workspace. They are the same for a local project, but the Agent of a
//! server project runs in a local directory of its own, which is never the project's.

use super::*;
use crate::host::SessionDirectory;

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Resolves the directory Agent processes of a workspace run in.
    pub(crate) fn session_directory(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SessionDirectory, RuntimeError> {
        self.inner.directory.session_directory(workspace_id)
    }

    /// Resolves a workspace's local project directory without consulting a Task projection.
    pub fn workspace_cwd(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        self.inner.directory.workspace_cwd(workspace_id)
    }
}
