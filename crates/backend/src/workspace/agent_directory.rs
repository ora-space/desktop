//! Local directories for Agents whose project lives on a server.

use crate::BackendError;
use ora_domain::WorkspaceId;
use std::path::PathBuf;

/// Owns one local directory per remote Workspace.
///
/// An Agent process has to start somewhere on this computer. A directory of its own means that a
/// relative path meant for the server lands here instead of in the user's files. It is not a
/// sandbox, and it is not the project: only the Agent runtime may use it.
#[derive(Debug, Clone)]
pub(crate) struct AgentDirectories {
    root: PathBuf,
}

impl AgentDirectories {
    /// Keeps the directories under one application-owned absolute root.
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Returns the Workspace's directory, creating it on first use.
    ///
    /// The path depends only on the Workspace, because some Agents file their conversations under
    /// the directory they started in and would lose them if it moved.
    pub(crate) fn ensure(&self, workspace_id: &WorkspaceId) -> Result<PathBuf, BackendError> {
        let directory = self.root.join(workspace_id.as_ref());
        std::fs::create_dir_all(&directory).map_err(|source| {
            BackendError::internal("failed to create the agent working directory", source)
        })?;
        Ok(directory)
    }
}

#[cfg(test)]
mod tests {
    use super::AgentDirectories;
    use ora_domain::WorkspaceId;
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// The Agent's directory is empty at first, survives use, and is not shared between Workspaces.
    #[test]
    fn an_agent_directory_is_stable_and_private_to_its_workspace() {
        let temporary = TempDir::new().expect("create application directory");
        let root = temporary.path().join("agents");
        let first = WorkspaceId::new("workspace-1");
        let directory = AgentDirectories::new(root.clone())
            .ensure(&first)
            .expect("create agent directory");
        assert_eq!(
            std::fs::read_dir(&directory)
                .expect("list agent directory")
                .count(),
            0,
        );

        std::fs::write(directory.join("note"), "kept").expect("write into agent directory");
        // A fresh value stands for the application after a restart.
        let reopened = AgentDirectories::new(root);
        assert_eq!(reopened.ensure(&first).expect("reopen"), directory);
        assert_eq!(
            std::fs::read_to_string(directory.join("note")).expect("read back"),
            "kept",
        );
        assert_ne!(
            reopened
                .ensure(&WorkspaceId::new("workspace-2"))
                .expect("create second agent directory"),
            directory,
        );
    }
}
