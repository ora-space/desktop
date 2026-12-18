//! Covers restoring a session's recorder across a restart and the history state it settles.

use crate::MemorySessionStore;
use crate::host::SessionStore;
use crate::test_host::test_runtime;
use ora_contracts::{EmptyErrorParams, PublicError, RespondToPermissionRequest};
use ora_domain::{
    AgentRef, AuditFields, HistoryState, PluginId, Session, SessionId, SessionMcpSelection,
    SessionStatus, WorkspaceId,
};
use ora_logging::with_trace_logging;
use ora_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const SESSION_ID: &str = "session-1";
const AGENT: &str = "official/test.agent";

/// Restoring an actor for a session whose history cannot be read degrades the row and still
/// reaches the command loop instead of failing internally before the degraded state is persisted.
#[test]
fn restoring_an_actor_for_unreadable_history_degrades_the_session() {
    with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build test runtime")
            .block_on(async {
                let temporary = TempDir::new().expect("create test directory");
                let scheduler = Scheduler::new(chrono_tz::UTC);
                let store = MemorySessionStore::default();
                let plugin_id = PluginId::parse(AGENT).expect("agent plugin id");
                let session = store
                    .create_session(Session::new(
                        SessionId::new(SESSION_ID),
                        WorkspaceId::new("workspace-1"),
                        AgentRef::for_plugin(&plugin_id),
                        "provider-1",
                        SessionStatus::Stopped,
                        SessionMcpSelection::Automatic,
                        AuditFields::new(1, 1, false),
                    ))
                    .expect("seed session");
                let runtime = test_runtime(
                    temporary.path(),
                    vec![plugin_id],
                    store.clone(),
                    scheduler.clone(),
                );
                // A non-empty directory at the history path makes reading the file fail on every
                // platform, and leaves a positive metadata length for Unix readers to hit.
                let history_file =
                    ora_history::history_path(&temporary.path().join("sessions"), SESSION_ID)
                        .expect("history path");
                std::fs::create_dir_all(&history_file).expect("block history file");
                std::fs::write(history_file.join("occupied"), b"x")
                    .expect("keep blocked history directory non-empty");

                // A permission response restores the stored session's actor before it reaches a
                // command that needs no provider, so the restored actor is observable here.
                let result = runtime
                    .manager
                    .respond_to_permission(RespondToPermissionRequest {
                        session_id: session.id.to_string(),
                        permission_request_id: "missing".to_string(),
                        option_id: "allow".to_string(),
                    })
                    .await;
                let stored = store
                    .find_session(&session.id)
                    .expect("read stored session")
                    .expect("stored session");

                assert_eq!(
                    result
                        .map(drop)
                        .map_err(|error| error.public_error().clone()),
                    Err(PublicError::PermissionRequestNotPending(
                        EmptyErrorParams {}
                    )),
                );
                assert!(
                    matches!(
                        &stored.history_state,
                        HistoryState::Degraded { reason } if !reason.is_empty()
                    ),
                    "{:?}",
                    stored.history_state,
                );
                drop(runtime);
                scheduler.shutdown().await;
            })
    });
}
