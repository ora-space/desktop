//! A project whose SSH connection was deleted stays, with its sessions, so that they can still be
//! read. Nothing can be done on its server any more, so nothing new begins in it.

use crate::BackendError;
use crate::task::remote_workspace;
use crate::workspace::connection_deleted;
use ora_db::{RepositoryPool, SqliteRemoteConnectionRepository};
use ora_domain::WorkspaceId;

/// Refuses work in a Workspace on a server whose connection was deleted. Anything else that is
/// wrong with the Workspace is left to whoever uses it next, who reports it as before.
pub(crate) fn refuse_deleted_connection(
    pool: &RepositoryPool,
    workspace: &WorkspaceId,
) -> Result<(), BackendError> {
    let Ok(Some(remote)) = remote_workspace(pool, workspace) else {
        return Ok(());
    };
    let connection = SqliteRemoteConnectionRepository::new(pool.clone())
        .find(&remote.connection_id)
        .map_err(|error| BackendError::internal("read the SSH connection of a project", error))?;
    if connection.is_some() {
        return Ok(());
    }
    Err(connection_deleted())
}

#[cfg(test)]
mod tests {
    use super::refuse_deleted_connection;
    use crate::workspace::execution_tests::{seed_project, seeding_pool, ssh_location};
    use ora_contracts::{EmptyErrorParams, PublicError};
    use ora_db::SqliteRemoteConnectionRepository;
    use ora_domain::{RemoteConnectionId, WorkspaceLocation};
    use tempfile::TempDir;

    /// Only a project whose connection is gone is refused; one on this computer never is.
    #[test]
    fn work_is_refused_once_the_connection_is_deleted() {
        let directory = TempDir::new().expect("create directory");
        let pool = seeding_pool(directory.path());
        let on_server = seed_project(&pool, "remote", ssh_location("/srv/app"));
        let here = WorkspaceLocation::LocalFilesystem {
            path: directory.path().to_string_lossy().into_owned(),
        };
        let on_this_computer = seed_project(&pool, "local", here);
        refuse_deleted_connection(&pool, &on_server).expect("connection exists");

        SqliteRemoteConnectionRepository::new(pool.clone())
            .delete(&RemoteConnectionId::new("connection-1"), 2, true)
            .expect("delete");
        let refused = refuse_deleted_connection(&pool, &on_server).expect_err("deleted");
        assert_eq!(
            refused.public_error(),
            &PublicError::RemoteConnectionDeleted(EmptyErrorParams {})
        );
        refuse_deleted_connection(&pool, &on_this_computer).expect("not on a server");
    }
}
