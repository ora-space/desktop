use std::sync::Arc;

use agent_client_protocol_schema::v1::McpServer;
use ora_agent_runtime::HostTools as _;
use ora_contracts::{EmptyErrorParams, PublicError};
use ora_domain::{SessionId, WorkspaceLocation};
use ora_remote::{AskpassProgram, HelperPackages, SshClient, Timing};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::RemoteAgents;
use crate::AppEventHub;
use crate::remote_connection::fake_store::FakeStore;
use crate::remote_connection::{RemoteConnectionSetup, RemoteConnections};
use crate::workspace::execution_tests::{seed_project, seeding_pool, ssh_location};

/// Only the sessions of a server project get the tools, each with a key of its own.
#[tokio::test]
async fn only_server_projects_get_the_tools() {
    let directory = TempDir::new().expect("create backend directory");
    let pool = seeding_pool(directory.path());
    let remote = seed_project(&pool, "remote", ssh_location("/srv/app"));
    let path = directory.path().to_string_lossy().into_owned();
    let local = seed_project(&pool, "local", WorkspaceLocation::LocalFilesystem { path });
    let agents = RemoteAgents::unattached(pool.clone());
    let (first, second) = (SessionId::new("first"), SessionId::new("second"));

    let too_early = agents.servers(&first, &remote).await.expect_err("refused");
    assert_eq!(
        too_early.public_error(),
        &PublicError::RemoteToolsUnavailable(EmptyErrorParams {})
    );

    agents.attach(RemoteConnections::open(
        pool,
        AppEventHub::new().publisher(),
        RemoteConnectionSetup {
            credential_store: Arc::new(FakeStore::default()),
            client: SshClient::new(AskpassProgram::new(b"", Vec::new())),
            packages: HelperPackages::default(),
            timing: Timing::default(),
        },
    ));
    assert_eq!(agents.servers(&second, &local).await.expect("local"), []);
    assert_eq!(agents.introduction(&second).await, None);

    let served = agents.servers(&first, &remote).await.expect("remote");
    let again = agents.servers(&first, &remote).await.expect("again");
    assert_eq!(served, again, "a running agent keeps what it uses");
    let other = agents.servers(&second, &remote).await.expect("other");
    let key = |servers: &[McpServer]| match servers {
        [McpServer::Http(http)] => (http.name.clone(), http.headers[0].value.clone()),
        other => panic!("one HTTP server expected: {other:?}"),
    };
    assert_eq!(key(&served).0, "ora-remote");
    assert_ne!(key(&served).1, key(&other).1);

    let introduction = agents.introduction(&first).await.expect("introduction");
    assert!(introduction.contains("the server \"Build server\", in the directory /srv/app"));
}
