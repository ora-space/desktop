//! Session-level reclaim through the production actor, router and a fake provider: which
//! registration ends reclaim, which do not, and that each reclaim is over before the session goes
//! on.
//!
//! Evidence for specs/test-cases/node/agent-runtime/agent-background-process-reclaim.md
//! "Every Registration End Reclaims And A Kept Registration Never Does".

use super::*;
use ora_plugin_lifecycle::SessionProcesses;
use pretty_assertions::assert_eq;

const SESSION: &str = "reclaimed";
const GENERATION: &str = "host-session-1";

/// The scope a registration of `provider_session_id` that started at `tick` reclaims.
fn scope(provider_session_id: &str, tick: u64) -> SessionProcesses {
    SessionProcesses {
        plugin_id: PluginId::parse("official/test.agent").unwrap().canonical(),
        generation_mark: GENERATION.to_string(),
        session_mark_env: "TEST_SESSION_ID".to_string(),
        provider_session_id: provider_session_id.to_string(),
        registration_started: tick,
    }
}

impl Fixture {
    /// A fixture whose plugin generation carries a mark, so its registrations reclaim.
    async fn marked() -> Self {
        let fixture = Self::with_load_support(/*load_session_supported*/ true).await;
        fixture
            .plugin
            .record_generation_mark(GENERATION.to_string());
        fixture
    }

    /// The reclaims the host was asked for so far.
    fn reclaims(&self) -> Vec<SessionProcesses> {
        self.manager.inner.connections.plugin_host.reclaims()
    }

    /// Restores the seeded session through `session/load` and runs one turn to its end.
    async fn restore_and_finish_a_turn(&mut self) {
        let manager = self.manager.clone();
        let admission = tokio::spawn(async move { manager.prompt_session(prompt(SESSION)).await });
        let load = self.next_frame().await;
        assert_eq!(load["method"], "session/load");
        self.agent
            .send(AgentInput::RawFrame(
                json!({"jsonrpc": "2.0", "id": load["id"], "result": {}}),
            ))
            .unwrap();
        let mut stream = admission.await.unwrap().unwrap();
        assert_eq!(self.next_frame().await["method"], "session/prompt");
        self.agent
            .send(AgentInput::Finish(SESSION.to_owned(), StopReason::EndTurn))
            .unwrap();
        assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
    }
}

/// A finished turn keeps the registration and reclaims nothing; stopping the session ends it, and
/// the stop returns only once the reclaim ran.
#[test]
fn a_finished_turn_keeps_the_registration_and_a_stop_reclaims_it() {
    run_case(async {
        let mut fixture = Fixture::marked().await;
        fixture.seed_session(SESSION);
        fixture.restore_and_finish_a_turn().await;
        let after_turn = fixture.reclaims();
        fixture
            .manager
            .stop_session(ora_contracts::StopSessionRequest {
                session_id: SESSION.to_string(),
            })
            .await
            .unwrap();
        assert_eq!(
            (after_turn, fixture.reclaims()),
            (Vec::new(), vec![scope(SESSION, 0)])
        );
        fixture.shutdown().await;
    });
}

/// How a restore of a known provider session fails.
#[derive(Clone, Copy, Debug)]
enum RestoreFailure {
    Refused,
    TimedOut,
    AskedPermission,
}

/// A restore that fails, by an error, a timeout or a permission request, ends its registration:
/// the reclaim runs before the replacement's `session/new` is sent, which then starts a
/// registration of its own.
#[test]
fn a_failed_restore_is_reclaimed_before_the_replacement_session_starts() {
    for failure in [
        RestoreFailure::Refused,
        RestoreFailure::TimedOut,
        RestoreFailure::AskedPermission,
    ] {
        run_case(async {
            let mut fixture = Fixture::marked().await;
            fixture.seed_session(SESSION);
            let manager = fixture.manager.clone();
            let admission =
                tokio::spawn(async move { manager.prompt_session(prompt(SESSION)).await });
            let load = fixture.next_frame().await;
            assert_eq!(load["method"], "session/load");
            match failure {
                RestoreFailure::Refused => fixture
                    .agent
                    .send(AgentInput::RawFrame(json!({
                        "jsonrpc": "2.0", "id": load["id"],
                        "error": {"code": -32000, "message": "unknown session"},
                    })))
                    .unwrap(),
                // Nothing answers; the paused clock runs the setup window out.
                RestoreFailure::TimedOut => {}
                RestoreFailure::AskedPermission => fixture
                    .agent
                    .send(AgentInput::Permission {
                        session_id: SESSION.to_string(),
                        tool_call: json!({"toolCallId": "call-1"}),
                    })
                    .unwrap(),
            }
            let mut replacement = fixture.next_frame().await;
            // A timed-out restore is cancelled before the replacement.
            while replacement["method"] != "session/new" {
                replacement = fixture.next_frame().await;
            }
            let at_replacement = fixture.reclaims();
            fixture
                .agent
                .send(AgentInput::RawFrame(json!({
                    "jsonrpc": "2.0", "id": replacement["id"],
                    "result": {"sessionId": "rebuilt"},
                })))
                .unwrap();
            let mut stream = admission.await.unwrap().unwrap();
            assert_eq!(fixture.next_frame().await["method"], "session/prompt");
            fixture
                .agent
                .send(AgentInput::Finish(
                    "rebuilt".to_owned(),
                    StopReason::EndTurn,
                ))
                .unwrap();
            assert_eq!(completion(&mut stream).await, StopReason::EndTurn);
            fixture
                .manager
                .stop_session(ora_contracts::StopSessionRequest {
                    session_id: SESSION.to_string(),
                })
                .await
                .unwrap();
            assert_eq!(
                (format!("{failure:?}"), at_replacement, fixture.reclaims()),
                (
                    format!("{failure:?}"),
                    vec![scope(SESSION, 0)],
                    vec![scope(SESSION, 0), scope("rebuilt", 1)]
                )
            );
            fixture.shutdown().await;
        });
    }
}

/// Losing the connection while idle ends the registration without `session/close`, and is
/// reclaimed all the same.
#[test]
fn an_idle_connection_loss_reclaims_the_registration() {
    run_case(async {
        let mut fixture = Fixture::marked().await;
        fixture.seed_session(SESSION);
        fixture.restore_and_finish_a_turn().await;
        fixture.agent.send(AgentInput::Disconnect).unwrap();
        while fixture.reclaims().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(fixture.reclaims(), vec![scope(SESSION, 0)]);
        fixture.shutdown().await;
    });
}

/// A plugin generation without a mark, as on a host that does not reclaim, arms nothing.
#[test]
fn an_unmarked_generation_reclaims_nothing() {
    run_case(async {
        let mut fixture = Fixture::with_load_support(/*load_session_supported*/ true).await;
        fixture.seed_session(SESSION);
        fixture.restore_and_finish_a_turn().await;
        fixture
            .manager
            .stop_session(ora_contracts::StopSessionRequest {
                session_id: SESSION.to_string(),
            })
            .await
            .unwrap();
        assert_eq!(fixture.reclaims(), Vec::new());
        fixture.shutdown().await;
    });
}
