//! Workflow recovery may wait for its provider within the original node attempt.

use super::{ConnectionState, ConnectionSupervisor};
use crate::limits::SESSION_SETUP_TIMEOUT;
use crate::test_host::test_runtime;
use crate::{MemorySessionStore, RuntimeError, SessionVisibility};
use ora_contracts::{EmptyErrorParams, PublicError, StartSessionRequest};
use ora_domain::{AgentRef, SessionHostCapabilities, SessionMcpSelection};
use ora_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout};

/// Holds the supervisor in one state while exercising the production session entry points.
async fn refused_start(
    state: ConnectionState,
    visibility: SessionVisibility,
    cancel_after: Option<Duration>,
) -> (Duration, RuntimeError) {
    let root = tempdir().unwrap();
    let scheduler = Scheduler::new(chrono_tz::UTC);
    let runtime = test_runtime(
        root.path(),
        vec![],
        MemorySessionStore::default(),
        scheduler.clone(),
    );
    let manager = runtime.manager;
    let agent = AgentRef::parse("official/test.agent").unwrap();
    let (_keep_state_open, state) = watch::channel(state);
    let (shutdown, _receiver) = mpsc::unbounded_channel();
    manager
        .inner
        .connections
        .supervisors
        .write()
        .unwrap()
        .insert(
            agent.clone(),
            ConnectionSupervisor {
                label: "test.agent".into(),
                state,
                active_generation: Default::default(),
                routes: Default::default(),
                shutdown,
            },
        );
    let request = StartSessionRequest {
        workspace_id: "workspace".into(),
        agent_ref: agent.to_string(),
        model: None,
    };
    let started = Instant::now();
    let cancellation = cancel_after.map(|delay| {
        let (sender, receiver) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            sender.send_replace(true);
        });
        receiver
    });
    let result = timeout(SESSION_SETUP_TIMEOUT + Duration::from_secs(1), async {
        match visibility {
            SessionVisibility::Published => manager.start_session(request).await,
            SessionVisibility::UnpublishedWorkflow => {
                manager
                    .start_workflow_node_session_with_startup_cancellation(
                        request,
                        SessionMcpSelection::Automatic,
                        SessionHostCapabilities::None,
                        cancellation,
                    )
                    .await
            }
        }
    })
    .await
    .expect("session admission exceeded its deadline");
    let elapsed = started.elapsed();
    scheduler.shutdown().await;
    (elapsed, result.expect_err("provider has no connection"))
}

/// A retryable provider consumes the workflow readiness window and reports its last state.
#[tokio::test(start_paused = true)]
async fn unavailable_workflow_agent_fails_at_the_setup_deadline() {
    let (elapsed, error) = refused_start(
        ConnectionState::Unavailable,
        SessionVisibility::UnpublishedWorkflow,
        /*cancel_after*/ None,
    )
    .await;
    assert_eq!(elapsed, SESSION_SETUP_TIMEOUT);
    assert_eq!(
        error.public_error(),
        &PublicError::AgentRuntimeUnavailable(EmptyErrorParams {})
    );
    assert!(error.to_string().contains("Unavailable"), "{error}");
    assert!(error.is_before_provider_session());
}

/// The supervisor's terminal rejection reaches the workflow without spending the readiness window.
#[tokio::test(start_paused = true)]
async fn failing_workflow_agent_is_refused_immediately() {
    let (elapsed, error) = refused_start(
        ConnectionState::Failing,
        SessionVisibility::UnpublishedWorkflow,
        /*cancel_after*/ None,
    )
    .await;
    assert_eq!(elapsed, Duration::ZERO);
    assert_eq!(
        error.public_error(),
        &PublicError::AgentRuntimeUnavailable(EmptyErrorParams {})
    );
    assert!(error.to_string().contains("stopped retrying"), "{error}");
    assert!(error.is_before_provider_session());
}

/// An ordinary chat retains its immediate degraded-mode response.
#[tokio::test(start_paused = true)]
async fn published_session_does_not_wait_for_an_unavailable_agent() {
    let (elapsed, error) = refused_start(
        ConnectionState::Unavailable,
        SessionVisibility::Published,
        /*cancel_after*/ None,
    )
    .await;
    assert_eq!(elapsed, Duration::ZERO);
    assert_eq!(
        error.public_error(),
        &PublicError::AgentRuntimeUnavailable(EmptyErrorParams {})
    );
}

/// Workflow cancellation interrupts the readiness timeout before any provider session can exist.
#[tokio::test(start_paused = true)]
async fn cancelled_workflow_readiness_never_waits_for_the_setup_deadline() {
    let (elapsed, error) = refused_start(
        ConnectionState::Unavailable,
        SessionVisibility::UnpublishedWorkflow,
        Some(Duration::from_secs(1)),
    )
    .await;
    assert_eq!(elapsed, Duration::from_secs(1));
    assert!(error.is_workflow_start_cancelled(), "{error}");
    assert!(error.is_before_provider_session());
}
