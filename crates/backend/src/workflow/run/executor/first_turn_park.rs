//! First-turn parking for an interactive Agent node.
//!
//! The park is deliberately separate from the node driver: reading the whole session history is
//! file I/O and the transition sink takes the per-run gate, so both run on a blocking worker and
//! the snapshot is derived before the gate is taken (ADR D3 steps 1 and 4).

use super::super::completion_snapshot::{
    CompletionMeta, CompletionPolicy, CompletionSnapshotExt, StopCause, TurnOrigin,
    derive_completion_snapshot, exclude_non_sample_handoff, unknown_completion_snapshot,
    with_file_check_warning,
};
use super::super::interactive::{
    AgentSignalStore, InteractiveVerdictPark, checklist_enabled,
    completion_payload_with_task_verdict_and_declared, now_epoch_millis, seal_checklist_at_park,
};
use super::super::transitions::WorkflowRunTransitions;
use super::NodeExecutionError;
use ora_application::HandoffRecord;
use ora_application::{
    AgentCompletion, AgentCompletionSignal, AgentOutputContract, RepositoryError,
};
use ora_domain::{SessionId, WorkflowNodeRunId, WorkflowRunId};
use ora_history::read_session_history;
use ora_logging::ora_warn;
use std::path::PathBuf;
use std::sync::Arc;

/// The frozen facts one first-turn park needs, grouped so the park entry stays readable.
pub(super) struct FirstTurnPark {
    pub sessions_root: PathBuf,
    pub run_id: WorkflowRunId,
    pub node_run_id: WorkflowNodeRunId,
    pub session_id: SessionId,
    pub output_contract: Option<AgentOutputContract>,
    pub completion: Option<AgentCompletion>,
    pub completion_signal: AgentCompletionSignal,
    pub agent_signals: Arc<AgentSignalStore>,
    pub attempt_id: Option<String>,
    pub auto_accept: bool,
    pub baseline_available: bool,
    pub baselines_root: PathBuf,
    pub worktree_root: PathBuf,
    pub existing_payload: Option<String>,
    /// Sealed checklist declaration of this attempt, when checklist is enabled.
    pub checklist: Option<super::super::interactive::PendingDeclaration>,
    /// Sealed handoff observation; included in the park payload only when the turn settled.
    pub handoff: Option<HandoffRecord>,
    pub verdict: Option<InteractiveVerdictPark>,
    pub stop_cause: Option<StopCause>,
}

/// Drives one interactive node's first-turn park off the async runtime.
pub(super) async fn park_first_interactive_turn(
    transitions: Arc<WorkflowRunTransitions>,
    park: FirstTurnPark,
) -> Result<(), NodeExecutionError> {
    let FirstTurnPark {
        sessions_root,
        run_id,
        node_run_id,
        session_id,
        output_contract,
        completion,
        completion_signal,
        agent_signals,
        attempt_id,
        auto_accept,
        baseline_available,
        handoff,
        verdict,
        stop_cause,
        baselines_root,
        worktree_root,
        existing_payload,
        checklist,
    } = park;
    tokio::task::spawn_blocking(move || {
        let policy = match completion_signal {
            AgentCompletionSignal::Agent => CompletionPolicy::Agent,
            AgentCompletionSignal::EndTurn => CompletionPolicy::EndTurn,
        };
        let snapshot = with_file_check_warning(
            match read_session_history(&sessions_root, session_id.as_ref()) {
                Ok(history) => derive_completion_snapshot(
                    &history,
                    output_contract.as_ref(),
                    false,
                    TurnOrigin::Workflow,
                    stop_cause,
                ),
                Err(error) => {
                    ora_warn!(
                        node_run_id = %node_run_id,
                        error = %error,
                        "failed to read session history while parking; recording an unknown completion snapshot"
                    );
                    unknown_completion_snapshot(
                        false,
                        TurnOrigin::Workflow,
                        Some(StopCause::Unknown),
                    )
                }
            },
            completion.as_ref(),
            baseline_available,
        );
        // Bind only the settlement this attempt produced; a late tool call after the turn changed
        // cannot attach its signal to a newer turn.
        let agent_signal = attempt_id.as_deref().and_then(|attempt| {
            let turn_key = snapshot.turn_key?;
            agent_signals.bind(&format!("{node_run_id}"), attempt, turn_key)
        });
        if let Some(attempt) = attempt_id.as_deref() {
            agent_signals.revoke_attempt(&format!("{node_run_id}"), attempt);
            agent_signals
                .checklists
                .revoke_attempt(node_run_id.as_ref(), attempt);
        }
        let meta = CompletionMeta {
            policy,
            agent_signal,
            confirmation: None,
            auto_accept,
        };
        let snapshot = snapshot.with_agent_signal_gate(&meta);
        // Seal the checklist before computing taskVerdict.declaredFiles so the bound set includes
        // the declaration this turn settled, never the previous revision.
        let checklist_outcome = seal_checklist_at_park(
            existing_payload.as_deref(),
            checklist,
            attempt_id.as_deref(),
            &snapshot,
            now_epoch_millis(),
            completion.as_ref(),
            &node_run_id,
            &baselines_root,
            Some(&worktree_root),
        );
        let declared_files_override = checklist_enabled(completion.as_ref()).then(|| {
            if checklist_outcome.current.is_some() {
                checklist_outcome.declared_digests.clone()
            } else {
                None
            }
        });
        let mut payload_snapshot = snapshot.clone();
        for warning in &checklist_outcome.warnings {
            if !payload_snapshot
                .warnings
                .iter()
                .any(|existing| existing == warning)
            {
                payload_snapshot.warnings.push(warning.clone());
            }
        }
        let mut payload = completion_payload_with_task_verdict_and_declared(
            payload_snapshot,
            &meta,
            verdict.as_ref(),
            completion.as_ref(),
            declared_files_override,
        );
        if let Some(patch) = checklist_outcome.payload_patch
            && let (Some(payload), serde_json::Value::Object(patch)) =
                (payload.as_object_mut(), patch)
        {
            payload.extend(patch);
        }
        // Only a settled (typed) turn seals handoff state into payload.handoff; a provisional or
        // turn_unknown park discards the pending submission and keeps the previous persisted view.
        if snapshot.turn_key.is_some()
            && let Some(record) = handoff
        {
            let record = exclude_non_sample_handoff(record, &snapshot);
            if let (serde_json::Value::Object(map), Ok(value)) =
                (&mut payload, serde_json::to_value(&record))
            {
                map.insert("handoff".to_string(), value.clone());
                map.insert(
                    "handoffObservations".to_string(),
                    serde_json::Value::Array(vec![value]),
                );
            }
        }
        transitions
            // The opening turn never auto-accepts (completion-signal ADR D4), so it announces now.
            .park_node_run(
                &run_id,
                &node_run_id,
                &payload,
                crate::workflow::run::attention::ParkAttention::Publish,
            )
            .map_err(NodeExecutionError::from)
    })
    .await
    .map_err(|source| {
        NodeExecutionError::Repository(RepositoryError::from_message(format!(
            "interactive park did not complete: {source}"
        )))
    })?
    .map(|_advanced| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::completion_snapshot::{
        CompletionBlockerKind, FILE_CHECK_UNAVAILABLE, parse_completion_snapshot,
    };
    use crate::workflow::run::test_fixture::{
        attention_transitions, bootstrap, init_git_workspace, recording_transitions, run_test,
        started_run, write_settled_turn,
    };
    use agent_client_protocol_schema::v1::ContentBlock;
    use ora_application::{GetWorkflowRunHandler, WorkflowGraph, WorkflowRunEngineRepository};
    use ora_contracts::{AttentionFact, AttentionKind, AttentionTarget};
    use ora_contracts::{
        GetWorkflowRunRequest, WorkflowNodeStatus as ContractNodeStatus, WorkflowRunLocale,
    };
    use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
    use ora_domain::{SessionId, WorkflowNodeStatus};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::sync::Arc;

    const FIRST_TURN_GRAPH: &str = r#"{"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"agent","data":{"kind":"agent","agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"do","interactive":true,"schemaVersion":4,"completion":{"files":[{"path":"reports/keep.md","mustChange":true}]}}}}
    ],"edges":[{"source":"start","target":"agent"}]}"#;

    /// First-turn wiring: the issued attempt token accepts a declaration, the sealed declaration
    /// goes through the production first-turn park, and SQLite reads back `current` revision 1.
    #[test]
    fn first_turn_park_seals_the_declared_checklist_into_sqlite() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, FIRST_TURN_GRAPH);
            let agent = node_runs
                .iter()
                .find(|node| node.node_id == "agent")
                .expect("agent node");
            let sessions_root = temp.path().join("sessions");
            write_settled_turn(&sessions_root, "session-1", "go", "done");
            let workspace = init_git_workspace(&temp);
            let (transitions, _recording) = recording_transitions(&pool);
            let agent_signals = Arc::new(AgentSignalStore::new());
            let attempt_id = "first-turn".to_string();
            let attempt = super::super::super::interactive::ChecklistAttempt::begin(
                agent_signals.checklists.clone(),
                agent.id.as_ref(),
                &attempt_id,
                WorkflowRunLocale::EnUs,
                None,
            );
            let ContentBlock::Text(text) = attempt.instruction()() else {
                panic!("expected checklist instruction text");
            };
            let token = text
                .text
                .split_whitespace()
                .find_map(|word| {
                    uuid::Uuid::parse_str(
                        word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-')),
                    )
                    .ok()
                })
                .expect("checklist token in first-turn instruction")
                .to_string();
            agent_signals
                .checklists
                .accept(json!({
                    "attemptToken": token,
                    "items": [{"path": "reports/summary.md", "description": "summary"}]
                }))
                .expect("first-turn declaration accepted");
            let pending = attempt
                .seal()
                .expect("settled first-turn declaration seals");

            park_first_interactive_turn(
                transitions,
                FirstTurnPark {
                    sessions_root,
                    run_id: run_id.clone(),
                    node_run_id: agent.id.clone(),
                    session_id: SessionId::new("session-1"),
                    output_contract: None,
                    completion: Some(AgentCompletion {
                        files: Vec::new(),
                        checklist: true,
                    }),
                    completion_signal: AgentCompletionSignal::Agent,
                    agent_signals: agent_signals.clone(),
                    attempt_id: Some(attempt_id),
                    auto_accept: false,
                    baseline_available: true,
                    baselines_root: temp.path().join("baselines"),
                    worktree_root: workspace,
                    existing_payload: None,
                    checklist: Some(pending),
                    handoff: None,
                    verdict: None,
                    stop_cause: None,
                },
            )
            .await
            .expect("first turn parks through the production transition sink");

            let parked = SqliteWorkflowRunEngineRepository::new(pool.clone())
                .find_node_run_by_id(&agent.id)
                .unwrap()
                .unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
            let payload: serde_json::Value =
                serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
            let checklist = &payload["deliverableChecklist"];
            assert_eq!(checklist["current"]["revision"], 1);
            assert_eq!(checklist["current"]["attemptId"], "first-turn");
            assert_eq!(
                checklist["current"]["items"],
                json!([{
                    "path": "reports/summary.md",
                    "mustChange": false,
                    "description": "summary"
                }])
            );
            assert_eq!(checklist["observation"]["revision"], 1);
            assert!(checklist["confirmation"].is_null());
            // Sealing revoked the token: a late declaration from the same token is rejected.
            assert_eq!(
                agent_signals
                    .checklists
                    .accept(json!({
                        "attemptToken": token,
                        "items": [{"path": "reports/summary.md"}]
                    }))
                    .unwrap_err()
                    .message(),
                "stale_attempt"
            );
        });
    }

    /// The opening turn never auto-accepts, so its park announces the waiting node at once, keyed
    /// to the turn that settled (notification ADR D2, D9).
    #[test]
    fn the_first_turn_park_announces_the_waiting_node() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, FIRST_TURN_GRAPH);
            let agent = node_runs
                .iter()
                .find(|node| node.node_id == "agent")
                .expect("agent node");
            let sessions_root = temp.path().join("sessions");
            write_settled_turn(&sessions_root, "session-1", "go", "done");
            // The settled turn's `TurnEnded` line is the last one written.
            let ended_seq = read_session_history(&sessions_root, "session-1")
                .expect("fixture history")
                .next_seq
                - 1;
            let (transitions, recording) = attention_transitions(&pool);
            // The realistic auto-accept setup: the agent policy, with the opening turn's signal
            // already accepted, so only the first-turn rule keeps the fact from being deferred.
            let agent_signals = Arc::new(AgentSignalStore::new());
            let attempt_id = "first-turn".to_string();
            let token = agent_signals.issue(agent.id.as_ref(), &attempt_id);
            agent_signals.accept(&token, /*requested_at*/ 1).unwrap();

            park_first_interactive_turn(
                transitions,
                FirstTurnPark {
                    sessions_root,
                    run_id: run_id.clone(),
                    node_run_id: agent.id.clone(),
                    session_id: SessionId::new("session-1"),
                    output_contract: None,
                    completion: None,
                    completion_signal: AgentCompletionSignal::Agent,
                    agent_signals,
                    attempt_id: Some(attempt_id),
                    auto_accept: true,
                    baseline_available: true,
                    baselines_root: temp.path().join("baselines"),
                    worktree_root: temp.path().join("fixture-project"),
                    existing_payload: None,
                    checklist: None,
                    handoff: None,
                    verdict: None,
                    stop_cause: None,
                },
            )
            .await
            .expect("first turn parks through the production transition sink");

            assert_eq!(
                recording.published.lock().unwrap().clone(),
                vec![AttentionFact {
                    key: format!("node:{}:turn{ended_seq}", agent.id),
                    target: AttentionTarget::WorkflowNode {
                        run_id: run_id.to_string(),
                        node_id: "agent".to_string(),
                        node_run_id: Some(agent.id.to_string()),
                    },
                    kind: AttentionKind::NodeAwaitingInput,
                }]
            );
        });
    }

    /// A signaled opening turn without a report blocks and publishes a turn-scoped fact.
    #[test]
    fn opening_turn_missing_verdict_parks_and_announces_the_exact_turn() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, FIRST_TURN_GRAPH);
            let agent = node_runs
                .iter()
                .find(|node| node.node_id == "agent")
                .expect("agent node");
            let sessions_root = temp.path().join("sessions");
            write_settled_turn(&sessions_root, "session-1", "go", "done");
            // The settled turn's `TurnEnded` line is the last one written.
            let ended_seq = read_session_history(&sessions_root, "session-1")
                .expect("fixture history")
                .next_seq
                - 1;
            let (transitions, recording) = attention_transitions(&pool);
            // The realistic auto-accept setup: the agent policy, with the opening turn's signal
            // already accepted, so only the first-turn rule keeps the fact from being deferred.
            let agent_signals = Arc::new(AgentSignalStore::new());
            let attempt_id = "first-turn".to_string();
            let token = agent_signals.issue(agent.id.as_ref(), &attempt_id);
            agent_signals.accept(&token, /*requested_at*/ 1).unwrap();

            park_first_interactive_turn(
                transitions,
                FirstTurnPark {
                    sessions_root,
                    run_id: run_id.clone(),
                    node_run_id: agent.id.clone(),
                    session_id: SessionId::new("session-1"),
                    output_contract: None,
                    completion: None,
                    completion_signal: AgentCompletionSignal::Agent,
                    agent_signals,
                    attempt_id: Some(attempt_id),
                    auto_accept: true,
                    baseline_available: true,
                    baselines_root: temp.path().join("baselines"),
                    worktree_root: temp.path().join("fixture-project"),
                    existing_payload: None,
                    checklist: None,
                    handoff: None,
                    verdict: Some(InteractiveVerdictPark {
                        criteria: "checks pass".into(),
                        verdict: None,
                        workspace_root: None,
                        evaluated_at: 1,
                    }),
                    stop_cause: None,
                },
            )
            .await
            .expect("first turn parks through the production transition sink");

            use ora_application::WorkflowRunEngineRepository;
            let repository = ora_db::SqliteWorkflowRunEngineRepository::new(pool.clone());
            let parked = repository.find_node_run_by_id(&agent.id).unwrap().unwrap();
            let payload: serde_json::Value =
                serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
            assert_eq!(payload["completion"]["taskVerdict"]["status"], "missing");
            let snapshot = parse_completion_snapshot(parked.payload.as_deref()).unwrap();
            assert_eq!(
                snapshot.park_kind,
                Some(crate::workflow::run::completion_snapshot::ParkKind::AwaitingUser)
            );
            assert!(
                snapshot
                    .blockers
                    .iter()
                    .any(|blocker| blocker.kind == CompletionBlockerKind::TaskVerdictMissing)
            );

            assert_eq!(
                recording.published.lock().unwrap().clone(),
                vec![AttentionFact {
                    key: format!("node:{}:task_blocked:turn{ended_seq}", agent.id),
                    target: AttentionTarget::WorkflowNode {
                        run_id: run_id.to_string(),
                        node_id: "agent".to_string(),
                        node_run_id: Some(agent.id.to_string()),
                    },
                    kind: AttentionKind::NodeTaskBlocked,
                }]
            );
        });
    }

    /// The production first-turn park records the missing-baseline warning in the read projection.
    #[test]
    fn missing_baseline_warning_is_visible_after_the_first_turn_park() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, FIRST_TURN_GRAPH);
            let agent = node_runs
                .iter()
                .find(|node| node.node_id == "agent")
                .expect("agent node");
            assert_eq!(agent.status, WorkflowNodeStatus::Running);
            let sessions_root = temp.path().join("sessions");
            let baseline_path = temp
                .path()
                .join("baselines")
                .join(format!("{}.json", agent.id));
            assert!(
                !baseline_path.exists(),
                "the warning must describe a physically missing baseline"
            );

            write_settled_turn(&sessions_root, "session-1", "go", "done");
            let graph = WorkflowGraph::parse(FIRST_TURN_GRAPH).expect("parse graph");
            let completion = graph
                .node("agent")
                .and_then(|node| node.agent_config.as_ref())
                .and_then(|config| config.completion.clone());
            let (transitions, _recording) = recording_transitions(&pool);
            park_first_interactive_turn(
                transitions,
                FirstTurnPark {
                    sessions_root: sessions_root.clone(),
                    run_id: run_id.clone(),
                    node_run_id: agent.id.clone(),
                    session_id: SessionId::new("session-1"),
                    output_contract: None,
                    completion,
                    completion_signal: AgentCompletionSignal::EndTurn,
                    agent_signals: Arc::new(AgentSignalStore::new()),
                    attempt_id: None,
                    auto_accept: false,
                    baseline_available: false,
                    baselines_root: temp.path().join("baselines"),
                    worktree_root: temp.path().join("fixture-project"),
                    existing_payload: None,
                    checklist: None,
                    handoff: None,
                    verdict: None,
                    stop_cause: None,
                },
            )
            .await
            .expect("first turn parks through the production transition sink");

            // Read through the same get projection Desktop uses, not just the persisted payload.
            let projection = GetWorkflowRunHandler::new(Arc::new(
                SqliteWorkflowRunRepository::new(pool.clone()),
            ));
            let detail = projection
                .handle(GetWorkflowRunRequest {
                    run_id: run_id.to_string(),
                })
                .expect("run detail");
            let node = detail
                .nodes
                .iter()
                .find(|node| node.node_id == "agent")
                .expect("projected agent node");
            assert_eq!(node.status, ContractNodeStatus::Pending);
            let snapshot =
                parse_completion_snapshot(node.payload.as_deref()).expect("park snapshot");
            assert_eq!(snapshot.turn_origin, Some(TurnOrigin::Workflow));
            assert!(
                snapshot
                    .blockers
                    .iter()
                    .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnconfirmed),
                "an EndTurn opening turn still waits for explicit confirmation"
            );
            assert_eq!(
                snapshot
                    .warnings
                    .iter()
                    .filter(|warning| *warning == FILE_CHECK_UNAVAILABLE)
                    .count(),
                1,
                "the missing mustChange baseline warns once in the projection snapshot"
            );
        });
    }
}
