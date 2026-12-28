//! End-to-end backend coverage for runtime deliverable checklist gating, sealing and confirmation.

use super::checklist::{
    ChecklistItem, ChecklistState, canonicalize_items, checklist_digest,
    checklist_payload_replacement, confirmation_snapshot, parse_checklist,
};
use super::checklist_confirm::confirm_checklist_blocking;
use super::checklist_eval::seal_checklist_at_park;
use super::checklist_store::PendingDeclaration;
use super::completion::{CompletionApproval, prepare_completion};
use super::{ChecklistAttempt, settle_ended_workflow_turn};
use crate::workflow::run::completion_snapshot::{
    AgentSignal, CompletionBlocker, CompletionBlockerKind, CompletionConfirmation, CompletionMeta,
    CompletionPolicy, CompletionSnapshot, ConfirmationBy, ParkKind, StopCause, TurnKey, TurnOrigin,
    completion_payload_with_meta, parse_completion_snapshot,
};
use crate::workflow::run::test_fixture::{
    bind_and_park, end_fixture_turn, init_git_workspace, locks, recording_transitions, run_git,
    run_test, started_run, write_open_turn, write_settled_turn,
};
use crate::workflow::run::worktree::{
    capture_completion_baseline, declared_capture_count, persist_worktree_baseline,
    reset_declared_capture_count, worktree_baseline_path,
};
use crate::{Backend, test_backend::backend_paths};
use agent_client_protocol_schema::v1::StopReason;
use ora_application::{AdvanceWorkflowRunResult, WorkflowGraph, WorkflowRunEngineRepository};
use ora_contracts::{
    CancelWorkflowRunRequest, CompleteWorkflowNodeRequest, ConfirmAgentCompletion,
    ConfirmWorkflowNodeChecklistRequest, PublicError, WorkflowNodeCompletionBlockerKind,
    WorkflowRunLocale,
};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus};
use ora_utils::hash::sha256_hex;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;

const CHECKLIST_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"agent","data":{"kind":"agent","agentConfig":{
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
        "executor":{"agentCli":"open_code","modelId":"m"},
        "prompt":"do","interactive":true,"completionSignal":"agent","schemaVersion":10,
        "completion":{"checklist":true}
    }}}
],"edges":[{"source":"start","target":"agent"}]}"#;

const CHECKLIST_VERDICT_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"agent","data":{"kind":"agent","agentConfig":{
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
        "executor":{"agentCli":"open_code","modelId":"m"},
        "prompt":"do","interactive":true,"completionSignal":"agent","schemaVersion":10,
        "completion":{"checklist":true,"files":[{"path":"reports/static.md"}]},
        "failureBlock":{"criteria":"checks pass"}
    }}}
],"edges":[{"source":"start","target":"agent"}]}"#;

const STATIC_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"agent","data":{"kind":"agent","agentConfig":{
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
        "executor":{"agentCli":"open_code","modelId":"m"},
        "prompt":"do","interactive":true,"completionSignal":"agent","schemaVersion":4,
        "completion":{"files":[{"path":"reports/needed.md"}]}
    }}}
],"edges":[{"source":"start","target":"agent"}]}"#;

const STATIC_MUST_CHANGE_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"agent","data":{"kind":"agent","agentConfig":{
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
        "executor":{"agentCli":"open_code","modelId":"m"},
        "prompt":"do","interactive":true,"completionSignal":"agent","schemaVersion":4,
        "completion":{"files":[{"path":"reports/needed.md","mustChange":true}]}
    }}}
],"edges":[{"source":"start","target":"agent"}]}"#;

struct Fixture {
    temp: TempDir,
    runs: Arc<crate::workflow::run::WorkflowRuns>,
    run_id: WorkflowRunId,
    node_run_id: WorkflowNodeRunId,
    workspace: PathBuf,
    sessions_root: PathBuf,
    baselines_root: PathBuf,
}

fn fixture_on(graph: &str, files: &[(&str, &str)]) -> Fixture {
    let temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&temp);
    for (path, content) in files {
        let file = workspace.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    run_git(&workspace, &["add", "-A"]);
    run_git(
        &workspace,
        &["commit", "--allow-empty", "-m", "seed deliverables"],
    );
    let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
    let runs = backend.workflow_runs();
    let (run_id, nodes) = started_run(&temp, runs.pool_for_test(), graph);
    let node = nodes.iter().find(|node| node.node_id == "agent").unwrap();
    let (_, node_run_id) = bind_and_park(runs.pool_for_test(), node);
    let sessions_root = temp.path().join("sessions");
    let baselines_root = sessions_root.join("node-baselines");
    let parsed = WorkflowGraph::parse(graph).unwrap();
    let completion = parsed
        .execution_node("agent")
        .and_then(|node| node.agent_config.as_ref())
        .and_then(|config| config.completion.as_ref());
    let baseline = capture_completion_baseline(&workspace, completion).expect("baseline");
    persist_worktree_baseline(&baselines_root, &node_run_id, &baseline).expect("persist baseline");
    Fixture {
        temp,
        runs,
        run_id,
        node_run_id,
        workspace,
        sessions_root,
        baselines_root,
    }
}

fn checklist_completion() -> ora_application::AgentCompletion {
    WorkflowGraph::parse(CHECKLIST_GRAPH)
        .unwrap()
        .execution_node("agent")
        .unwrap()
        .agent_config
        .as_ref()
        .unwrap()
        .completion
        .clone()
        .unwrap()
}

fn settled_snapshot(blockers: Vec<CompletionBlockerKind>) -> CompletionSnapshot {
    CompletionSnapshot {
        user_seq: Some(0),
        turn_key: Some(TurnKey {
            user_seq: 0,
            ended_seq: 2,
        }),
        stop_reason: Some("end_turn".to_string()),
        turn_origin: Some(TurnOrigin::Human),
        stop_cause: None,
        park_kind: None,
        blockers: blockers.into_iter().map(CompletionBlocker::new).collect(),
        warnings: Vec::new(),
        output_digest: Some(format!("sha256:{}", sha256_hex(b"done"))),
        provisional: false,
    }
}

fn seed_gate(
    fixture: &Fixture,
    blockers: Vec<CompletionBlockerKind>,
    confirmation: Option<ConfirmationBy>,
) {
    write_settled_turn(&fixture.sessions_root, "session-1", "go", "done");
    let turn_key = TurnKey {
        user_seq: 0,
        ended_seq: 2,
    };
    let meta = CompletionMeta {
        policy: CompletionPolicy::Agent,
        agent_signal: Some(AgentSignal {
            signal_id: "signal-1".to_string(),
            requested_at: 1,
            turn_key,
        }),
        confirmation: confirmation.map(|by| CompletionConfirmation { by, at: 1 }),
        auto_accept: false,
    };
    let snapshot = settled_snapshot(blockers);
    SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
        .repair_node_payload(
            &fixture.node_run_id,
            &completion_payload_with_meta(&snapshot, &meta),
            60,
        )
        .unwrap();
}

fn seed_current(fixture: &Fixture, raw_items: Vec<ChecklistItem>, confirmation: Option<&str>) {
    let items = canonicalize_items(raw_items).unwrap();
    let digest = checklist_digest(&items);
    let current = super::checklist::ChecklistCurrent {
        revision: 1,
        declaration_id: "declaration-1".to_string(),
        attempt_id: "attempt-1".to_string(),
        turn_key: TurnKey {
            user_seq: 0,
            ended_seq: 2,
        },
        declared_at: 100,
        digest,
        items,
    };
    let confirmation = confirmation.map(|_| confirmation_snapshot(&current, 150));
    let patch = checklist_payload_replacement(&current, confirmation.as_ref(), None);
    assert!(
        SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .repair_node_payload(&fixture.node_run_id, &patch, 100)
            .unwrap()
    );
}

fn item(path: &str, must_change: bool) -> ChecklistItem {
    ChecklistItem {
        path: path.to_string(),
        must_change,
        description: None,
    }
}

fn prepare(
    fixture: &Fixture,
    approval: CompletionApproval,
) -> Result<super::completion::PreparedCompletion, crate::BackendError> {
    prepare_completion(
        fixture.runs.pool_for_test(),
        &fixture.sessions_root,
        &fixture.baselines_root,
        &fixture.workspace,
        &fixture.run_id,
        ("agent", &fixture.node_run_id),
        approval,
    )
}

/// Missing, unconfirmed, missing-item and unchanged-item blockers coexist; confirming clears only
/// the confirmation blocker and fixing workspace files lets a plain retry succeed.
#[test]
fn completion_gate_checks_items_for_unconfirmed_revision_and_confirmation_flow() {
    run_test(async {
        let fixture = fixture_on(
            CHECKLIST_GRAPH,
            &[
                ("reports/changed.md", "old\n"),
                ("reports/unchanged.md", "same\n"),
            ],
        );
        // Capture the baseline before simulating the node's edits.
        let parsed = WorkflowGraph::parse(CHECKLIST_GRAPH).unwrap();
        let completion = parsed
            .execution_node("agent")
            .and_then(|node| node.agent_config.as_ref())
            .and_then(|config| config.completion.as_ref());
        let baseline = capture_completion_baseline(&fixture.workspace, completion).unwrap();
        persist_worktree_baseline(&fixture.baselines_root, &fixture.node_run_id, &baseline)
            .unwrap();
        std::fs::write(fixture.workspace.join("reports/changed.md"), "new\n").unwrap();
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));

        // Missing checklist fails closed with checklist_missing.
        let error = prepare(&fixture, CompletionApproval::PLAIN).unwrap_err();
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowNodeIncomplete(ora_contracts::WorkflowNodeIncompleteParams {
                node_id: "agent".to_string(),
                blockers: vec![ora_contracts::WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::ChecklistMissing,
                    message: None,
                    params: None,
                }],
            })
        );
        let no_locks = locks();
        let missing_confirm = confirm_checklist_blocking(
            fixture.runs.pool_for_test(),
            &no_locks.0,
            &no_locks.1,
            &ConfirmWorkflowNodeChecklistRequest {
                run_id: fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                node_run_id: fixture.node_run_id.to_string(),
                revision: 1,
                digest: "sha256:anything".to_string(),
            },
        )
        .unwrap_err();
        assert_eq!(
            missing_confirm.public_error(),
            &PublicError::WorkflowNodeIncomplete(ora_contracts::WorkflowNodeIncompleteParams {
                node_id: "agent".to_string(),
                blockers: vec![ora_contracts::WorkflowNodeCompletionBlocker {
                    kind: WorkflowNodeCompletionBlockerKind::ChecklistMissing,
                    message: None,
                    params: None,
                }],
            })
        );

        seed_current(
            &fixture,
            vec![
                item("reports/unchanged.md", true),
                item("reports/missing.md", false),
                item("reports/changed.md", true),
            ],
            None,
        );
        let error = prepare(&fixture, CompletionApproval::PLAIN).unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = error.public_error() else {
            panic!("expected incomplete: {:?}", error.public_error());
        };
        assert_eq!(
            params
                .blockers
                .iter()
                .map(|blocker| (blocker.kind, blocker.params.clone()))
                .collect::<Vec<_>>(),
            vec![
                (
                    WorkflowNodeCompletionBlockerKind::ChecklistConfirmationPending,
                    None
                ),
                (
                    WorkflowNodeCompletionBlockerKind::ChecklistItemMissing,
                    Some(ora_contracts::WorkflowNodeCompletionBlockerParams {
                        path: Some("reports/missing.md".to_string())
                    })
                ),
                (
                    WorkflowNodeCompletionBlockerKind::ChecklistItemUnchanged,
                    Some(ora_contracts::WorkflowNodeCompletionBlockerParams {
                        path: Some("reports/unchanged.md".to_string())
                    })
                ),
            ]
        );
        // Checklist blockers never enter the persisted completion snapshot.
        let stored = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let snapshot = parse_completion_snapshot(stored.payload.as_deref()).unwrap();
        assert!(snapshot.blockers.is_empty());
        let view = parse_checklist(stored.payload.as_deref());
        let current = view.valid_current().unwrap().clone();
        let digest = current.digest.clone();

        // Confirmation accepts matching revision+digest, is idempotent, and rejects stale values.
        let locks = locks();
        let stale = confirm_checklist_blocking(
            fixture.runs.pool_for_test(),
            &locks.0,
            &locks.1,
            &ConfirmWorkflowNodeChecklistRequest {
                run_id: fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                node_run_id: fixture.node_run_id.to_string(),
                revision: 0,
                digest: digest.clone(),
            },
        )
        .unwrap_err();
        assert!(matches!(
            stale.public_error(),
            PublicError::WorkflowNodeChecklistChanged(_)
        ));
        let request = ConfirmWorkflowNodeChecklistRequest {
            run_id: fixture.run_id.to_string(),
            node_id: "agent".to_string(),
            node_run_id: fixture.node_run_id.to_string(),
            revision: 1,
            digest: digest.clone(),
        };
        assert!(
            confirm_checklist_blocking(fixture.runs.pool_for_test(), &locks.0, &locks.1, &request)
                .unwrap()
        );
        let confirmed =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap();
        let first = parse_checklist(confirmed.payload.as_deref());
        assert_eq!(first.state, ChecklistState::Confirmed);
        let first_at = first.confirmation.as_ref().unwrap().at;
        assert!(
            !confirm_checklist_blocking(fixture.runs.pool_for_test(), &locks.0, &locks.1, &request)
                .unwrap()
        );
        let repeated = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            parse_checklist(repeated.payload.as_deref())
                .confirmation
                .unwrap()
                .at,
            first_at
        );

        // A completion claim in progress rejects confirmation.
        locks.1.lock().unwrap().insert(fixture.node_run_id.clone());
        let blocked = confirm_checklist_blocking(
            fixture.runs.pool_for_test(),
            &locks.0,
            &locks.1,
            &ConfirmWorkflowNodeChecklistRequest {
                run_id: fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                node_run_id: fixture.node_run_id.to_string(),
                revision: 2,
                digest: digest.clone(),
            },
        )
        .unwrap_err();
        assert!(matches!(
            blocked.public_error(),
            PublicError::WorkflowNodeNotAwaitingInput(_)
        ));
        locks.1.lock().unwrap().remove(&fixture.node_run_id);

        // Confirmed but failing items still block; fixing the workspace lets a plain retry succeed.
        let error = prepare(&fixture, CompletionApproval::PLAIN).unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = error.public_error() else {
            panic!("expected incomplete");
        };
        assert_eq!(params.blockers.len(), 2);
        assert!(params.blockers.iter().all(|blocker| matches!(
            blocker.kind,
            WorkflowNodeCompletionBlockerKind::ChecklistItemMissing
                | WorkflowNodeCompletionBlockerKind::ChecklistItemUnchanged
        )));
        std::fs::write(
            fixture.workspace.join("reports/missing.md"),
            "created later\n",
        )
        .unwrap();
        std::fs::write(
            fixture.workspace.join("reports/unchanged.md"),
            "now changed\n",
        )
        .unwrap();
        let prepared = prepare(&fixture, CompletionApproval::PLAIN).unwrap();
        assert_eq!(prepared.output.as_deref(), Some("done"));
        let patch = prepared.payload_patch.unwrap_or_default();
        assert!(patch.get("completion_forced").is_none());
    });
}

fn force_approval() -> CompletionApproval {
    CompletionApproval {
        confirm_initial_turn: false,
        force: true,
        confirm_agent_completion: None,
        auto_confirm: false,
    }
}

fn opening_force_approval() -> CompletionApproval {
    CompletionApproval {
        confirm_initial_turn: true,
        force: true,
        confirm_agent_completion: None,
        auto_confirm: false,
    }
}

#[test]
fn force_covers_checklist_blockers_and_first_turn_rule_is_narrowed_only_for_checklist() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/unchanged.md", "same\n")]);
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));
        seed_current(&fixture, vec![item("reports/unchanged.md", true)], None);
        let prepared = prepare(&fixture, force_approval()).unwrap();
        let patch = prepared.payload_patch.unwrap();
        let audit = &patch["completion_forced"];
        assert_eq!(audit["by"], "human");
        let kinds: Vec<&str> = audit["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|blocker| blocker["kind"].as_str().unwrap())
            .collect();
        assert!(kinds.contains(&"checklist_confirmation_pending"));
        assert!(kinds.contains(&"checklist_item_unchanged"));
        assert!(patch["deliverableChecklist"]["confirmation"].is_null());
        let stored = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let view = parse_checklist(stored.payload.as_deref());
        assert_eq!(view.state, ChecklistState::Unconfirmed);
        assert!(view.confirmation.is_none());

        // Checklist-enabled opening turn with checklist blockers can be confirmed and forced.
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/unchanged.md", "same\n")]);
        write_settled_turn(&fixture.sessions_root, "session-1", "go", "done");
        let meta = CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(AgentSignal {
                signal_id: "signal-1".to_string(),
                requested_at: 1,
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
            }),
            confirmation: None,
            auto_accept: false,
        };
        SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .repair_node_payload(
                &fixture.node_run_id,
                &completion_payload_with_meta(
                    &settled_snapshot(vec![CompletionBlockerKind::TurnUnconfirmed]),
                    &meta,
                ),
                60,
            )
            .unwrap();
        let prepared = prepare(&fixture, opening_force_approval()).unwrap();
        let patch = prepared.payload_patch.unwrap();
        let kinds: Vec<&str> = patch["completion_forced"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|blocker| blocker["kind"].as_str().unwrap())
            .collect();
        assert!(kinds.contains(&"checklist_missing"));
        assert!(kinds.contains(&"agent_confirmation_pending"));
        assert!(!kinds.contains(&"turn_unconfirmed"));

        // Once checklist passes, only agent_confirmation_pending remains; the combination is rejected.
        seed_current(&fixture, vec![item("README.md", false)], Some("confirmed"));
        let error = prepare(&fixture, opening_force_approval()).unwrap_err();
        assert_eq!(
            error.public_error(),
            &PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );

        // A node without checklist keeps the original signaled opening-turn rejection.
        let static_fixture = fixture_on(STATIC_GRAPH, &[]);
        write_settled_turn(&static_fixture.sessions_root, "session-1", "go", "done");
        let meta = CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(AgentSignal {
                signal_id: "signal-1".to_string(),
                requested_at: 1,
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
            }),
            confirmation: None,
            auto_accept: false,
        };
        SqliteWorkflowRunEngineRepository::new(static_fixture.runs.pool_for_test().clone())
            .repair_node_payload(
                &static_fixture.node_run_id,
                &completion_payload_with_meta(
                    &settled_snapshot(vec![CompletionBlockerKind::TurnUnconfirmed]),
                    &meta,
                ),
                60,
            )
            .unwrap();
        let error = prepare(&static_fixture, opening_force_approval()).unwrap_err();
        assert_eq!(
            error.public_error(),
            &PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );
    });
}

/// Auto-accept cannot confirm the checklist; rejection leaves the node Pending and a confirmation
/// never retriggers auto-accept.
#[test]
fn auto_accept_rejects_checklist_blockers_and_confirmation_does_not_retrigger() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("README.md", "seed\n")]);
        seed_gate(&fixture, Vec::new(), None);
        let meta = CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(AgentSignal {
                signal_id: "signal-1".to_string(),
                requested_at: 1,
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
            }),
            confirmation: None,
            auto_accept: true,
        };
        SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .repair_node_payload(
                &fixture.node_run_id,
                &completion_payload_with_meta(&settled_snapshot(Vec::new()), &meta),
                60,
            )
            .unwrap();
        let outcome = fixture
            .runs
            .auto_complete_node(&fixture.node_run_id)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            crate::workflow::run::attention::AutoAcceptOutcome::Failed
        ));
        let node = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(node.status, ora_domain::WorkflowNodeStatus::Pending);

        seed_current(&fixture, vec![item("README.md", false)], None);
        let outcome = fixture
            .runs
            .auto_complete_node(&fixture.node_run_id)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            crate::workflow::run::attention::AutoAcceptOutcome::Failed
        ));
        let current = parse_checklist(
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap()
                .payload
                .as_deref(),
        )
        .valid_current()
        .unwrap()
        .clone();
        let response = fixture
            .runs
            .confirm_workflow_node_checklist(ConfirmWorkflowNodeChecklistRequest {
                run_id: fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                node_run_id: fixture.node_run_id.to_string(),
                revision: current.revision,
                digest: current.digest,
            })
            .await
            .unwrap();
        assert_eq!(response.run.id, fixture.run_id.to_string());
        let node = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(node.status, ora_domain::WorkflowNodeStatus::Pending);
        assert_eq!(
            parse_checklist(node.payload.as_deref()).state,
            ChecklistState::Confirmed
        );

        let response = fixture
            .runs
            .complete_node(CompleteWorkflowNodeRequest {
                node_run_id: Some(fixture.node_run_id.to_string()),
                run_id: fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                force: false,
                confirm_initial_turn: None,
                confirm_agent_completion: Some(ConfirmAgentCompletion {
                    signal_id: "signal-1".to_string(),
                }),
                requester: None,
            })
            .await
            .expect("manual completion after confirmation succeeds");
        assert_eq!(
            response.run.status,
            ora_contracts::WorkflowRunStatus::Succeeded
        );
    });
}

/// Parking seals the pending declaration atomically, is idempotent on equal digests, preserves an
/// existing confirmation as stale on revision changes and rebuilds corrupt state at revision 1.
#[test]
fn park_sealing_is_idempotent_replaces_corrupt_state_and_records_observation() {
    let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/a.md", "same\n")]);
    let completion = checklist_completion();
    let snapshot = settled_snapshot(Vec::new());
    let attempt_id = "attempt-1";
    let pending = |description: &str| PendingDeclaration {
        declaration_id: "declaration-1".to_string(),
        items: canonicalize_items(vec![ChecklistItem {
            path: "reports/a.md".to_string(),
            must_change: true,
            description: Some(description.to_string()),
        }])
        .unwrap(),
    };
    let sealed = seal_checklist_at_park(
        None,
        Some(pending("  first report  ")),
        Some(attempt_id),
        &snapshot,
        100,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        Some(&fixture.workspace),
    );
    let patch = sealed.payload_patch.unwrap();
    assert_eq!(patch["deliverableChecklist"]["current"]["revision"], 1);
    assert_eq!(
        patch["deliverableChecklist"]["current"]["items"][0]["description"],
        "first report"
    );
    assert!(patch["deliverableChecklist"]["confirmation"].is_null());
    assert_eq!(
        patch["deliverableChecklist"]["observation"]["undecidablePaths"],
        serde_json::json!([])
    );
    let first = parse_checklist(Some(&patch_string(&patch)));
    let current = first.valid_current().unwrap().clone();
    let confirmation = confirmation_snapshot(&current, 77);
    let with_confirmation = checklist_payload_replacement(&current, Some(&confirmation), None);

    // Same digest after order/whitespace-only changes is a no-op and preserves confirmation.
    let same = seal_checklist_at_park(
        Some(&with_confirmation.to_string()),
        Some(pending("first report")),
        Some(attempt_id),
        &snapshot,
        200,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        Some(&fixture.workspace),
    );
    let parsed = parse_checklist(Some(&patch_string(&same.payload_patch.unwrap())));
    assert_eq!(parsed.state, ChecklistState::Confirmed);
    assert_eq!(parsed.valid_current().unwrap().revision, 1);
    assert_eq!(parsed.confirmation.as_ref().unwrap().at, 77);

    // A changed description creates revision 2 and retains the old confirmation as stale.
    let changed = seal_checklist_at_park(
        Some(&with_confirmation.to_string()),
        Some(pending("second report")),
        Some(attempt_id),
        &snapshot,
        300,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        Some(&fixture.workspace),
    );
    let parsed = parse_checklist(Some(&patch_string(&changed.payload_patch.unwrap())));
    assert_eq!(parsed.state, ChecklistState::Unconfirmed);
    let current = parsed.valid_current().unwrap();
    assert_eq!(current.revision, 2);
    assert_eq!(parsed.confirmation.as_ref().unwrap().revision, 1);

    // Provisional turns discard the pending declaration and keep the existing payload untouched.
    let mut provisional = snapshot.clone();
    provisional.provisional = true;
    let unsettled = seal_checklist_at_park(
        Some(&with_confirmation.to_string()),
        Some(pending("third report")),
        Some(attempt_id),
        &provisional,
        400,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        Some(&fixture.workspace),
    );
    assert!(unsettled.payload_patch.is_none());

    // Corrupt existing current is replaced wholesale at revision 1 with confirmation cleared.
    let corrupt = serde_json::json!({
        "deliverableChecklist": {"current": {"revision": 9, "broken": true}}
    })
    .to_string();
    let rebuilt = seal_checklist_at_park(
        Some(&corrupt),
        Some(pending("rebuilt")),
        Some(attempt_id),
        &snapshot,
        500,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        Some(&fixture.workspace),
    );
    let parsed = parse_checklist(Some(&patch_string(&rebuilt.payload_patch.unwrap())));
    assert_eq!(parsed.state, ChecklistState::Unconfirmed);
    assert_eq!(parsed.valid_current().unwrap().revision, 1);
    assert!(parsed.confirmation.is_none());

    // A missing baseline records the mustChange path as undecidable in the park observation.
    let missing_baselines = fixture.temp.path().join("missing-baselines");
    let observed = seal_checklist_at_park(
        None,
        Some(pending("no baseline")),
        Some(attempt_id),
        &snapshot,
        600,
        Some(&completion),
        &fixture.node_run_id,
        &missing_baselines,
        Some(&fixture.workspace),
    );
    let patch = observed.payload_patch.unwrap();
    assert_eq!(
        patch["deliverableChecklist"]["observation"]["undecidablePaths"],
        serde_json::json!(["reports/a.md"])
    );
    assert!(
        observed
            .warnings
            .iter()
            .any(|warning| warning == "file_check_unavailable")
    );

    // An unresolvable worktree keeps every mustChange path visible as undecidable instead of
    // clearing the observation or treating the binding as complete.
    let unavailable = seal_checklist_at_park(
        None,
        Some(pending("no worktree")),
        Some(attempt_id),
        &snapshot,
        700,
        Some(&completion),
        &fixture.node_run_id,
        &fixture.baselines_root,
        None,
    );
    let patch = unavailable.payload_patch.unwrap();
    assert_eq!(
        patch["deliverableChecklist"]["observation"]["undecidablePaths"],
        serde_json::json!(["reports/a.md"])
    );
    assert!(unavailable.declared_digests.is_none());
    assert!(
        unavailable
            .warnings
            .iter()
            .any(|warning| warning == "file_check_unavailable")
    );
}

/// Real SQLite writes replace the whole checklist key, recovering corrupt payloads and fields.
#[test]
fn checklist_replacement_clears_unknown_fields_through_real_sqlite_writes() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/a.md", "same\n")]);
        let repository =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
        let completion = checklist_completion();
        let snapshot = settled_snapshot(Vec::new());
        let pending = PendingDeclaration {
            declaration_id: "declaration-1".to_string(),
            items: canonicalize_items(vec![ChecklistItem {
                path: "reports/a.md".to_string(),
                must_change: true,
                description: Some("report".to_string()),
            }])
            .unwrap(),
        };

        // Corrupt current + top-level unknown keys survive the seeding write, then a real park
        // replacement must remove them and recover revision 1.
        let corrupt = serde_json::json!({
            "deliverableChecklist": {
                "current": {"revision": 9, "broken": true},
                "confirmation": {"corrupt": true},
                "observation": {"bad": true},
                "unknownTop": true
            }
        });
        repository
            .repair_node_payload(&fixture.node_run_id, &corrupt, 50)
            .unwrap();
        let raw = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap()
            .payload
            .unwrap();
        assert_eq!(parse_checklist(Some(&raw)).state, ChecklistState::Invalid);
        let sealed = seal_checklist_at_park(
            Some(&raw),
            Some(pending.clone()),
            Some("attempt-1"),
            &snapshot,
            100,
            Some(&completion),
            &fixture.node_run_id,
            &fixture.baselines_root,
            Some(&fixture.workspace),
        );
        repository
            .transition_node_run_status(
                &fixture.node_run_id,
                ora_domain::WorkflowNodeStatus::Pending,
                ora_domain::WorkflowNodeStatus::Running,
                60,
            )
            .unwrap();
        repository
            .park_node_run(&fixture.node_run_id, &sealed.payload_patch.unwrap(), 70)
            .unwrap();
        let parked = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
        assert!(payload["deliverableChecklist"].get("unknownTop").is_none());
        assert!(
            payload["deliverableChecklist"]["current"]
                .get("broken")
                .is_none()
        );
        let view = parse_checklist(parked.payload.as_deref());
        assert_eq!(view.state, ChecklistState::Unconfirmed);
        let current = view.valid_current().unwrap().clone();
        assert_eq!(current.revision, 1);

        // A corrupt confirmation with unknown fields is replaced by the real confirmation write.
        let corrupt_confirmation = serde_json::json!({
            "deliverableChecklist": {
                "current": current,
                "confirmation": {
                    "revision": current.revision,
                    "digest": current.digest,
                    "by": "robot",
                    "at": 1,
                    "items": current.items,
                    "staleField": true
                },
                "observation": null
            }
        });
        repository
            .repair_node_payload(&fixture.node_run_id, &corrupt_confirmation, 80)
            .unwrap();
        let locked = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            parse_checklist(locked.payload.as_deref()).state,
            ChecklistState::Unconfirmed
        );
        let locks = locks();
        let request = ConfirmWorkflowNodeChecklistRequest {
            run_id: fixture.run_id.to_string(),
            node_id: "agent".to_string(),
            node_run_id: fixture.node_run_id.to_string(),
            revision: current.revision,
            digest: current.digest.clone(),
        };
        assert!(
            confirm_checklist_blocking(fixture.runs.pool_for_test(), &locks.0, &locks.1, &request)
                .unwrap()
        );
        let confirmed = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(confirmed.payload.as_deref().unwrap()).unwrap();
        assert!(
            payload["deliverableChecklist"]["confirmation"]
                .get("staleField")
                .is_none()
        );
        assert_eq!(
            parse_checklist(confirmed.payload.as_deref()).state,
            ChecklistState::Confirmed
        );

        // Completion-time observation repair also replaces a corrupt observation object.
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));
        seed_current(
            &fixture,
            vec![item("reports/a.md", true)],
            Some("confirmed"),
        );
        let current = parse_checklist(
            repository
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap()
                .payload
                .as_deref(),
        )
        .valid_current()
        .unwrap()
        .clone();
        let corrupt_observation = serde_json::json!({
            "deliverableChecklist": {
                "current": current,
                "confirmation": confirmation_snapshot(&current, 150),
                "observation": {
                    "revision": 1,
                    "turnKey": {"userSeq": 0, "endedSeq": 2},
                    "undecidablePaths": [],
                    "staleObservation": true
                }
            }
        });
        repository
            .repair_node_payload(&fixture.node_run_id, &corrupt_observation, 90)
            .unwrap();
        std::fs::remove_file(
            fixture
                .baselines_root
                .join(format!("{}.json", fixture.node_run_id)),
        )
        .unwrap();
        let prepared = prepare(&fixture, CompletionApproval::PLAIN).unwrap();
        let patch = prepared.payload_patch.unwrap();
        assert_eq!(
            patch["deliverableChecklist"]["observation"]["undecidablePaths"],
            serde_json::json!(["reports/a.md"])
        );
        let repaired = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(repaired.payload.as_deref().unwrap()).unwrap();
        assert!(
            payload["deliverableChecklist"]["observation"]
                .get("staleObservation")
                .is_none()
        );
        let view = parse_checklist(repaired.payload.as_deref());
        assert_eq!(
            view.observation
                .as_ref()
                .map(|observation| observation.undecidable_paths.clone()),
            Some(vec!["reports/a.md".to_string()])
        );
    });
}

fn patch_string(patch: &serde_json::Value) -> String {
    patch.to_string()
}

/// Confirmation rejects disabled nodes, wrong identities and corrupt/divergent confirmation state.
#[test]
fn confirmation_errors_are_fail_closed_and_corrupt_confirmation_is_repaired() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("README.md", "seed\n")]);
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));
        seed_current(&fixture, vec![item("README.md", false)], None);
        let current = parse_checklist(
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap()
                .payload
                .as_deref(),
        )
        .valid_current()
        .unwrap()
        .clone();
        let locks = locks();

        let wrong_node = confirm_checklist_blocking(
            fixture.runs.pool_for_test(),
            &locks.0,
            &locks.1,
            &ConfirmWorkflowNodeChecklistRequest {
                run_id: fixture.run_id.to_string(),
                node_id: "other".to_string(),
                node_run_id: fixture.node_run_id.to_string(),
                revision: 1,
                digest: current.digest.clone(),
            },
        )
        .unwrap_err();
        assert!(matches!(
            wrong_node.public_error(),
            PublicError::WorkflowNodeNotAwaitingInput(_)
        ));

        // A structurally corrupt confirmation is still unconfirmed and can be replaced.
        let corrupt = serde_json::json!({
            "current": current,
            "confirmation": {"revision": 1, "digest": current.digest, "by": "robot", "at": 1, "items": current.items},
            "observation": null
        });
        SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .repair_node_payload(
                &fixture.node_run_id,
                &serde_json::json!({"deliverableChecklist": corrupt}),
                100,
            )
            .unwrap();
        let node = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            parse_checklist(node.payload.as_deref()).state,
            ChecklistState::Unconfirmed
        );
        let request = ConfirmWorkflowNodeChecklistRequest {
            run_id: fixture.run_id.to_string(),
            node_id: "agent".to_string(),
            node_run_id: fixture.node_run_id.to_string(),
            revision: 1,
            digest: current.digest.clone(),
        };
        assert!(
            confirm_checklist_blocking(fixture.runs.pool_for_test(), &locks.0, &locks.1, &request)
                .unwrap()
        );
        let node = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let view = parse_checklist(node.payload.as_deref());
        assert_eq!(view.state, ChecklistState::Confirmed);
        assert_eq!(view.confirmation.unwrap().items, current.items);

        // Disabled checklist nodes are not awaiting a checklist confirmation.
        let static_fixture = fixture_on(STATIC_GRAPH, &[]);
        seed_gate(&static_fixture, Vec::new(), Some(ConfirmationBy::Human));
        let disabled = confirm_checklist_blocking(
            static_fixture.runs.pool_for_test(),
            &locks.0,
            &locks.1,
            &ConfirmWorkflowNodeChecklistRequest {
                run_id: static_fixture.run_id.to_string(),
                node_id: "agent".to_string(),
                node_run_id: static_fixture.node_run_id.to_string(),
                revision: 1,
                digest: "sha256:any".to_string(),
            },
        )
        .unwrap_err();
        assert!(matches!(
            disabled.public_error(),
            PublicError::WorkflowNodeNotAwaitingInput(_)
        ));
    });
}

/// Task verdict binding uses the combined sealed checklist union static files and expires on change.
#[test]
fn task_verdict_binding_covers_sealed_checklist_items_and_expires_when_they_change() {
    run_test(async {
        let fixture = fixture_on(
            CHECKLIST_VERDICT_GRAPH,
            &[("reports/a.md", "a\n"), ("reports/static.md", "s\n")],
        );
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));
        seed_current(
            &fixture,
            vec![item("reports/a.md", false)],
            Some("confirmed"),
        );
        let parsed = WorkflowGraph::parse(CHECKLIST_VERDICT_GRAPH).unwrap();
        let completion = parsed
            .execution_node("agent")
            .and_then(|node| node.agent_config.as_ref())
            .and_then(|config| config.completion.as_ref())
            .cloned()
            .unwrap();
        let stored = SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        let view = parse_checklist(stored.payload.as_deref());
        let current = view.valid_current().unwrap();
        let combined =
            super::checklist_eval::combined_completion(Some(&completion), Some(&current.items))
                .unwrap();
        let snapshot = settled_snapshot(Vec::new());
        let meta = CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(AgentSignal {
                signal_id: "signal-1".to_string(),
                requested_at: 1,
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
            }),
            confirmation: Some(CompletionConfirmation {
                by: ConfirmationBy::Human,
                at: 1,
            }),
            auto_accept: false,
        };
        let park = super::task_verdict::InteractiveVerdictPark {
            criteria: "checks pass".to_string(),
            verdict: Some(super::task_verdict::Verdict {
                verdict_id: uuid::Uuid::new_v4(),
                passed: true,
                reason: "ok".to_string(),
                unmet_criteria: Vec::new(),
            }),
            workspace_root: Some(fixture.workspace.clone()),
            evaluated_at: 2,
        };
        let mut payload = super::task_verdict::completion_payload_with_task_verdict(
            snapshot,
            &meta,
            Some(&park),
            Some(&combined),
        );
        let declared = payload["completion"]["taskVerdict"]["declaredFiles"]
            .as_array()
            .unwrap();
        let paths: Vec<&str> = declared
            .iter()
            .map(|entry| entry[0].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"reports/a.md"));
        assert!(paths.contains(&"reports/static.md"));
        let replacement = checklist_payload_replacement(current, view.confirmation.as_ref(), None);
        if let serde_json::Value::Object(object) = replacement {
            if let serde_json::Value::Object(mut payload_object) = payload {
                payload_object.extend(object);
                payload = serde_json::Value::Object(payload_object);
            }
        }
        SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone())
            .repair_node_payload(&fixture.node_run_id, &payload, 100)
            .unwrap();
        prepare(&fixture, CompletionApproval::PLAIN)
            .expect("matching combined observation passes the verdict gate");
        std::fs::write(fixture.workspace.join("reports/a.md"), "changed\n").unwrap();
        let error = prepare(&fixture, CompletionApproval::PLAIN).unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = error.public_error() else {
            panic!("expected incomplete");
        };
        assert!(
            params.blockers.iter().any(
                |blocker| blocker.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired
            )
        );
    });
}

/// Whole-list 4096 deduplicated cap counts before digesting and keeps other items visible.
#[test]
fn whole_list_cap_and_ignored_baseline_rules_degrade_per_item() {
    let temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&temp);
    let reports = workspace.join("reports");
    std::fs::create_dir_all(&reports).unwrap();
    for index in 0..2048 {
        std::fs::write(reports.join(format!("a-{index:04}.md")), "a").unwrap();
        std::fs::write(reports.join(format!("b-{index:04}.md")), "b").unwrap();
    }
    let completion = checklist_completion();
    let baseline = capture_completion_baseline(&workspace, Some(&completion)).unwrap();
    let baselines = temp.path().join("baselines");
    std::fs::create_dir_all(&baselines).unwrap();
    let node_run_id = WorkflowNodeRunId::new("cap-node");
    persist_worktree_baseline(&baselines, &node_run_id, &baseline).unwrap();
    std::fs::write(reports.join("a-0000.md"), "changed").unwrap();
    let view = |items: Vec<ChecklistItem>| {
        let items = canonicalize_items(items).unwrap();
        let digest = checklist_digest(&items);
        super::checklist::ChecklistView {
            state: ChecklistState::Confirmed,
            current: Some(super::checklist::ChecklistCurrent {
                revision: 1,
                declaration_id: "d".to_string(),
                attempt_id: "a".to_string(),
                turn_key: TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                },
                declared_at: 1,
                digest,
                items,
            }),
            confirmation: None,
            observation: None,
        }
    };

    // Exactly 4096 deduplicated matches stay fully enumerated: the changed item passes, the
    // unchanged item is judged unchanged, and only 4096 files are read.
    reset_declared_capture_count();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![item("reports/a-*", true), item("reports/b-*", true)]),
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    assert_eq!(declared_capture_count(), 4096);
    assert!(evaluation.undecidable_paths.is_empty());
    assert!(evaluation.warnings.is_empty());
    assert_eq!(
        evaluation
            .blockers
            .iter()
            .map(|blocker| (blocker.kind, blocker.params["path"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        vec![(CompletionBlockerKind::ChecklistItemUnchanged, "reports/b-*")]
    );

    // mustChange=false items check existence only and never read files or emit warnings.
    reset_declared_capture_count();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![item("reports/a-*", false), item("reports/b-*", false)]),
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    assert_eq!(declared_capture_count(), 0);
    assert!(evaluation.blockers.is_empty());
    assert!(evaluation.undecidable_paths.is_empty());
    assert!(evaluation.warnings.is_empty());

    // One extra matching file pushes the second item over 4096: the first item stays fully
    // enumerated, the over-quota item degrades only its mustChange judgment, a missing item still
    // reports checklist_item_missing, and the exceeded item's files are never read/digested.
    std::fs::write(reports.join("b-2048.md"), "b").unwrap();
    reset_declared_capture_count();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![
            item("reports/a-*", true),
            item("reports/b-*", true),
            item("z-missing.md", false),
        ]),
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    assert_eq!(declared_capture_count(), 2048);
    assert_eq!(
        evaluation.undecidable_paths,
        vec!["reports/b-*".to_string()]
    );
    assert!(
        evaluation
            .warnings
            .iter()
            .any(|warning| warning == "file_check_unavailable")
    );
    assert_eq!(
        evaluation
            .blockers
            .iter()
            .map(|blocker| blocker.kind)
            .collect::<Vec<_>>(),
        vec![CompletionBlockerKind::ChecklistItemMissing]
    );
    assert_eq!(
        evaluation.blockers[0].params,
        serde_json::json!({"path":"z-missing.md"})
    );
    assert!(evaluation.declared_digests.is_none());

    // The task-verdict binding fails closed without reading the over-quota item.
    reset_declared_capture_count();
    let bound = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![item("reports/a-*", true), item("reports/b-*", true)]),
        &node_run_id,
        &baselines,
        &workspace,
        true,
    );
    assert_eq!(declared_capture_count(), 2048);
    assert!(bound.declared_digests.is_none());

    // A mustChange=false wide pattern over the cap is existence-only: no warning/undecidable/read.
    reset_declared_capture_count();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![item("reports/**", false)]),
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    assert_eq!(declared_capture_count(), 0);
    assert!(evaluation.blockers.is_empty());
    assert!(evaluation.undecidable_paths.is_empty());
    assert!(evaluation.warnings.is_empty());

    // A file ignored at node start and later made visible cannot be treated as a new change.
    let ignored_temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&ignored_temp);
    std::fs::write(workspace.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(workspace.join("ignored.txt"), "old\n").unwrap();
    let baseline = capture_completion_baseline(&workspace, Some(&completion)).unwrap();
    let baselines = workspace.join(".baselines");
    std::fs::create_dir_all(&baselines).unwrap();
    persist_worktree_baseline(&baselines, &node_run_id, &baseline).unwrap();
    std::fs::write(workspace.join(".gitignore"), "").unwrap();
    std::fs::write(workspace.join("ignored.txt"), "changed\n").unwrap();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view(vec![item("ignored.txt", true)]),
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    assert_eq!(
        evaluation.undecidable_paths,
        vec!["ignored.txt".to_string()]
    );
    assert!(evaluation.blockers.is_empty());
}

/// Builds one sealed `current` revision with the given items and revision number.
fn current_revision(
    revision: u32,
    items: Vec<ChecklistItem>,
    confirmation: Option<&str>,
) -> serde_json::Value {
    let items = canonicalize_items(items).unwrap();
    let digest = checklist_digest(&items);
    let current = super::checklist::ChecklistCurrent {
        revision,
        declaration_id: format!("declaration-{revision}"),
        attempt_id: "attempt-1".to_string(),
        turn_key: TurnKey {
            user_seq: 0,
            ended_seq: 2,
        },
        declared_at: 100,
        digest,
        items,
    };
    let confirmation = confirmation.map(|_| confirmation_snapshot(&current, 150));
    checklist_payload_replacement(&current, confirmation.as_ref(), None)
}

/// A node without the checklist keeps the pre-checklist baseline shape so an older Desktop can
/// still restore it, and its static `mustChange` gate keeps rejecting the unchanged file.
#[test]
fn non_checklist_park_writes_old_reader_baseline_and_static_must_change_still_rejects() {
    run_test(async {
        let fixture = fixture_on(STATIC_MUST_CHANGE_GRAPH, &[("reports/needed.md", "same\n")]);
        // The persisted side file must stay in the version-2 shape the old binary reads (it only
        // matches versions 1 and 2 and knows no `ignored` field); a version-3 file is unavailable
        // there and silently drops the static `mustChange` comparison.
        let raw = std::fs::read(worktree_baseline_path(
            &fixture.baselines_root,
            &fixture.node_run_id,
        ))
        .unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(stored["version"], 2, "{stored}");
        assert!(stored.get("ignored").is_none(), "{stored}");
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        #[allow(dead_code)]
        enum OldStoredBaseline {
            Legacy(BTreeMap<String, Option<String>>),
            Versioned {
                version: u32,
                #[serde(default)]
                scope: Option<String>,
                files: BTreeMap<String, serde_json::Value>,
            },
        }
        let old = serde_json::from_slice::<OldStoredBaseline>(&raw).unwrap();
        let OldStoredBaseline::Versioned { version, files, .. } = old else {
            panic!("old reader cannot restore the parked baseline: {stored}")
        };
        assert!(matches!(version, 1 | 2));
        assert!(files.contains_key("reports/needed.md"));

        // An old binary restoring this parked node still rejects the unchanged static file.
        seed_gate(&fixture, Vec::new(), Some(ConfirmationBy::Human));
        let error = prepare(&fixture, CompletionApproval::PLAIN).unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = error.public_error() else {
            panic!("expected incomplete: {:?}", error.public_error());
        };
        assert_eq!(
            params
                .blockers
                .iter()
                .map(|blocker| (blocker.kind, blocker.params.clone()))
                .collect::<Vec<_>>(),
            vec![(
                WorkflowNodeCompletionBlockerKind::FileUnchanged,
                Some(ora_contracts::WorkflowNodeCompletionBlockerParams {
                    path: Some("reports/needed.md".to_string())
                })
            )]
        );
    });
}

/// A late park of an already cancelled attempt keeps its late verdict evidence but never writes
/// or rewrites `deliverableChecklist`, so the sealed revision and confirmation stay intact.
#[test]
fn late_park_of_cancelled_attempt_keeps_verdict_evidence_without_rewriting_checklist() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_VERDICT_GRAPH, &[("reports/static.md", "same\n")]);
        let repository =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
        seed_current(
            &fixture,
            vec![item("reports/static.md", true)],
            Some("confirmed"),
        );
        let sealed: serde_json::Value = serde_json::from_str(
            repository
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap()
                .payload
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            parse_checklist(Some(&sealed.to_string())).state,
            ChecklistState::Confirmed
        );

        // The cancellation commits first; the settled turn's declaration was already taken from
        // memory, so its late park arrives with blocked-verdict evidence and a new revision.
        assert_eq!(
            repository
                .transition_node_run_status(
                    &fixture.node_run_id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Cancelled,
                    200,
                )
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );
        let late = serde_json::json!({
            "taskVerdict": {"status": "failed", "reason": "late verdict"},
            "completion": {"turnKey": {"userSeq": 0, "endedSeq": 9}, "blockers": []},
            "deliverableChecklist": current_revision(2, vec![item("reports/other.md", true)], None)["deliverableChecklist"]
        });
        assert_eq!(
            repository
                .park_node_run(&fixture.node_run_id, &late, 210)
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );

        let cancelled = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(cancelled.status, WorkflowNodeStatus::Cancelled);
        let payload: serde_json::Value =
            serde_json::from_str(cancelled.payload.as_deref().unwrap()).unwrap();
        // Late verdict evidence is still recorded on the cancelled row...
        assert_eq!(payload["taskVerdict"]["status"], "failed");
        assert_eq!(payload["completion"]["turnKey"]["endedSeq"], 9);
        // ...but the sealed checklist and its human confirmation are untouched.
        assert_eq!(
            payload["deliverableChecklist"],
            sealed["deliverableChecklist"]
        );
        let view = parse_checklist(cancelled.payload.as_deref());
        assert_eq!(view.state, ChecklistState::Confirmed);
        assert_eq!(view.valid_current().unwrap().revision, 1);
    });
}

/// A park that loses its execution position is compensated to Cancelled: it keeps the late
/// evidence but restores the checklist sealed before the park instead of leaking a new revision.
#[test]
fn compensated_cancelled_park_restores_previously_sealed_checklist() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_VERDICT_GRAPH, &[("reports/static.md", "same\n")]);
        let repository =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
        seed_current(
            &fixture,
            vec![item("reports/static.md", true)],
            Some("confirmed"),
        );
        let sealed_raw = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap()
            .payload
            .unwrap();
        let sealed: serde_json::Value = serde_json::from_str(&sealed_raw).unwrap();
        // The attempt is Running again (a follow-up turn) while the run has already failed.
        assert_eq!(
            repository
                .transition_node_run_status(
                    &fixture.node_run_id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Running,
                    180,
                )
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );
        let db = rusqlite::Connection::open(fixture.temp.path().join("ora.sqlite3")).unwrap();
        db.execute(
            "UPDATE workflow_runs SET run_status = ?1, error = 'sibling failed', finished_at = 190 WHERE id = ?2",
            rusqlite::params![
                ora_domain::WorkflowRunStatus::Failed.database_value(),
                fixture.run_id.as_ref()
            ],
        )
        .unwrap();
        drop(db);

        let completion = checklist_completion();
        let sealed_park = seal_checklist_at_park(
            Some(sealed_raw.as_str()),
            Some(PendingDeclaration {
                declaration_id: "declaration-2".to_string(),
                items: canonicalize_items(vec![item("reports/other.md", true)]).unwrap(),
            }),
            Some("attempt-2"),
            &settled_snapshot(Vec::new()),
            220,
            Some(&completion),
            &fixture.node_run_id,
            &fixture.baselines_root,
            Some(&fixture.workspace),
        );
        assert_eq!(
            repository
                .park_node_run(
                    &fixture.node_run_id,
                    &sealed_park.payload_patch.unwrap(),
                    230
                )
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );
        let compensated = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(compensated.status, WorkflowNodeStatus::Cancelled);
        let payload: serde_json::Value =
            serde_json::from_str(compensated.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["deliverableChecklist"],
            sealed["deliverableChecklist"]
        );
        assert_eq!(
            parse_checklist(compensated.payload.as_deref()).state,
            ChecklistState::Confirmed
        );
    });
}

/// A stale park that carries no checklist replacement at all (provisional snapshot) still keeps
/// the sealed checklist and human confirmation when the node is compensated to Cancelled.
#[test]
fn compensated_cancelled_park_without_checklist_patch_keeps_sealed_checklist() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_VERDICT_GRAPH, &[("reports/static.md", "same\\n")]);
        let repository =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
        seed_current(
            &fixture,
            vec![item("reports/static.md", false)],
            Some("confirmed"),
        );
        let sealed: serde_json::Value = serde_json::from_str(
            repository
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap()
                .payload
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            repository
                .transition_node_run_status(
                    &fixture.node_run_id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Running,
                    180,
                )
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );
        let db = rusqlite::Connection::open(fixture.temp.path().join("ora.sqlite3")).unwrap();
        db.execute(
            "UPDATE workflow_runs SET run_status = ?1, error = \x27sibling failed\x27, finished_at = 190 WHERE id = ?2",
            rusqlite::params![
                WorkflowRunStatus::Failed.database_value(),
                fixture.run_id.as_ref()
            ],
        )
        .unwrap();
        drop(db);

        // A provisional late park: its patch has completion facts but no deliverableChecklist key.
        let snapshot = CompletionSnapshot {
            user_seq: Some(0),
            turn_key: Some(TurnKey {
                user_seq: 0,
                ended_seq: 2,
            }),
            stop_reason: Some("cancelled".to_string()),
            turn_origin: Some(TurnOrigin::Human),
            stop_cause: Some(StopCause::StreamDropped),
            park_kind: Some(ParkKind::Abnormal),
            blockers: vec![CompletionBlocker::new(CompletionBlockerKind::TurnUnknown)],
            warnings: Vec::new(),
            output_digest: None,
            provisional: true,
        };
        let payload = completion_payload_with_meta(
            &snapshot,
            &CompletionMeta {
                policy: CompletionPolicy::Agent,
                agent_signal: None,
                confirmation: None,
                auto_accept: false,
            },
        );
        assert!(payload.get("deliverableChecklist").is_none());
        assert_eq!(
            repository
                .park_node_run(&fixture.node_run_id, &payload, 230)
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );

        let compensated = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(compensated.status, WorkflowNodeStatus::Cancelled);
        let payload: serde_json::Value =
            serde_json::from_str(compensated.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["deliverableChecklist"],
            sealed["deliverableChecklist"]
        );
        assert_eq!(
            parse_checklist(compensated.payload.as_deref()).state,
            ChecklistState::Confirmed
        );
    });
}

/// A later item that only re-observes already digested paths is still judged after another item
/// exceeded the whole-list quota; the over-quota item's new paths never poison that judgment.
#[test]
fn fully_observed_item_after_over_quota_item_is_still_judged() {
    let temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&temp);
    let bulk = workspace.join("reports");
    std::fs::create_dir_all(&bulk).unwrap();
    for index in 0..4096 {
        std::fs::write(bulk.join(format!("a-{index:04}-bulk.md")), "same").unwrap();
    }
    // Sorts between the bulk glob and the literal file matched by it: the over-quota item's own
    // new path never belongs to any earlier fully observed item.
    std::fs::write(bulk.join("a--extra-0.md"), "extra").unwrap();
    let completion = checklist_completion();
    let baseline = capture_completion_baseline(&workspace, Some(&completion)).unwrap();
    let baselines = temp.path().join("baselines");
    std::fs::create_dir_all(&baselines).unwrap();
    let node_run_id = WorkflowNodeRunId::new("cap-overlap-node");
    persist_worktree_baseline(&baselines, &node_run_id, &baseline).unwrap();
    let items = canonicalize_items(vec![
        item("reports/a-*-bulk.md", true),
        item("reports/a--extra-*", true),
        item("reports/a-0000-bulk.md", true),
    ])
    .unwrap();
    let digest = checklist_digest(&items);
    let view = super::checklist::ChecklistView {
        state: ChecklistState::Confirmed,
        current: Some(super::checklist::ChecklistCurrent {
            revision: 1,
            declaration_id: "d".to_string(),
            attempt_id: "a".to_string(),
            turn_key: TurnKey {
                user_seq: 0,
                ended_seq: 2,
            },
            declared_at: 1,
            digest,
            items,
        }),
        confirmation: None,
        observation: None,
    };
    reset_declared_capture_count();
    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &view,
        &node_run_id,
        &baselines,
        &workspace,
        false,
    );
    // Only the first item's 4096 files are digested; the over-quota item's extra path is not read.
    assert_eq!(declared_capture_count(), 4096);
    // The second item degrades only its own mustChange judgment...
    assert_eq!(
        evaluation.undecidable_paths,
        vec!["reports/a--extra-*".to_string()]
    );
    // ...while the third item, fully covered by the first item's observation, is still judged.
    // (The fully observed first item is judged unchanged as well.)
    assert_eq!(
        evaluation
            .blockers
            .iter()
            .map(|blocker| (blocker.kind, blocker.params.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                CompletionBlockerKind::ChecklistItemUnchanged,
                serde_json::json!({"path": "reports/a-*-bulk.md"})
            ),
            (
                CompletionBlockerKind::ChecklistItemUnchanged,
                serde_json::json!({"path": "reports/a-0000-bulk.md"})
            )
        ]
    );
    assert!(
        evaluation
            .warnings
            .iter()
            .any(|warning| warning == "file_check_unavailable")
    );
}

/// Builds the sealed-and-confirmed projection used by evaluation-only tests.
fn confirmed_view(items: Vec<ChecklistItem>) -> super::checklist::ChecklistView {
    let items = canonicalize_items(items).unwrap();
    let digest = checklist_digest(&items);
    super::checklist::ChecklistView {
        state: ChecklistState::Confirmed,
        current: Some(super::checklist::ChecklistCurrent {
            revision: 1,
            declaration_id: "d".to_string(),
            attempt_id: "a".to_string(),
            turn_key: TurnKey {
                user_seq: 0,
                ended_seq: 2,
            },
            declared_at: 1,
            digest,
            items,
        }),
        confirmation: None,
        observation: None,
    }
}

/// Unrelated workspace entries that are not portable paths (a nested repository Git lists with a
/// trailing slash, a reserved device name in an ignored directory) never degrade checklist items
/// or the task-verdict binding.
#[test]
fn unrelated_nested_repository_and_reserved_paths_do_not_degrade_checklist_items() {
    let temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&temp);
    std::fs::create_dir_all(workspace.join("reports")).unwrap();
    std::fs::write(workspace.join("reports/kept.md"), "same\n").unwrap();
    std::fs::write(workspace.join("reports/changed.md"), "old\n").unwrap();
    std::fs::write(workspace.join(".gitignore"), "node_modules/\n").unwrap();
    // An untracked nested repository: Git lists it as `vendor/inner/` with a trailing slash.
    let nested = workspace.join("vendor/inner");
    std::fs::create_dir_all(&nested).unwrap();
    run_git(&nested, &["init", "--initial-branch=main"]);
    std::fs::write(nested.join("file.txt"), "nested\n").unwrap();
    // A reserved device name inside an ignored directory, recorded only in the Git index so the
    // fixture stays portable to hosts that refuse to create such a file on disk.
    let blob = temp.path().join("reserved-blob.txt");
    std::fs::write(&blob, "reserved").unwrap();
    let hash = String::from_utf8(
        std::process::Command::new("git")
            .current_dir(&workspace)
            .args(["hash-object", "-w"])
            .arg(&blob)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    run_git(
        &workspace,
        &[
            "-c",
            "core.protectNTFS=false",
            "-c",
            "core.protectWindows=false",
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{},node_modules/aux.js", hash.trim()),
        ],
    );
    let completion = checklist_completion();
    let baseline = capture_completion_baseline(&workspace, Some(&completion)).unwrap();
    let baselines = temp.path().join("baselines");
    std::fs::create_dir_all(&baselines).unwrap();
    let node_run_id = WorkflowNodeRunId::new("nested-repo-node");
    persist_worktree_baseline(&baselines, &node_run_id, &baseline).unwrap();
    std::fs::write(workspace.join("reports/changed.md"), "new\n").unwrap();

    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &confirmed_view(vec![
            item("reports/kept.md", true),
            item("reports/changed.md", true),
        ]),
        &node_run_id,
        &baselines,
        &workspace,
        true,
    );
    assert!(
        evaluation.undecidable_paths.is_empty(),
        "{:?}",
        evaluation.undecidable_paths
    );
    assert!(evaluation.warnings.is_empty(), "{:?}", evaluation.warnings);
    assert_eq!(
        evaluation
            .blockers
            .iter()
            .map(|blocker| (blocker.kind, blocker.params.clone()))
            .collect::<Vec<_>>(),
        vec![(
            CompletionBlockerKind::ChecklistItemUnchanged,
            serde_json::json!({"path": "reports/kept.md"})
        )]
    );
    // The combined observation stays complete because every matched path was readable.
    let digests = evaluation.declared_digests.expect("binding stays usable");
    assert!(digests.contains_key("reports/kept.md"));
    assert!(digests.contains_key("reports/changed.md"));
}

#[cfg(windows)]
fn lock_unreadable(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    // Share mode 0 makes any later open for reading fail with a sharing violation.
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

#[cfg(unix)]
struct UnreadableGuard(std::path::PathBuf);

#[cfg(unix)]
impl Drop for UnreadableGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o644));
    }
}

#[cfg(unix)]
fn lock_unreadable(path: &std::path::Path) -> UnreadableGuard {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    UnreadableGuard(path.to_path_buf())
}

/// One item whose matched file cannot be read degrades only that item: another item's unchanged
/// file is still reported as `checklist_item_unchanged`, while the task-verdict binding fails
/// closed because the combined checklist observation is incomplete.
#[test]
fn unreadable_checklist_item_does_not_hide_another_unchanged_item() {
    let temp = TempDir::new().unwrap();
    let workspace = init_git_workspace(&temp);
    std::fs::create_dir_all(workspace.join("reports")).unwrap();
    std::fs::write(workspace.join("reports/kept.md"), "same\n").unwrap();
    std::fs::write(workspace.join("reports/locked.md"), "locked\n").unwrap();
    let completion = checklist_completion();
    let baseline = capture_completion_baseline(&workspace, Some(&completion)).unwrap();
    let baselines = temp.path().join("baselines");
    std::fs::create_dir_all(&baselines).unwrap();
    let node_run_id = WorkflowNodeRunId::new("unreadable-node");
    persist_worktree_baseline(&baselines, &node_run_id, &baseline).unwrap();
    let _guard = lock_unreadable(&workspace.join("reports/locked.md"));

    let evaluation = super::checklist_eval::evaluate_checklist(
        Some(&completion),
        &confirmed_view(vec![
            item("reports/kept.md", true),
            item("reports/locked.md", true),
        ]),
        &node_run_id,
        &baselines,
        &workspace,
        true,
    );
    assert_eq!(
        evaluation
            .blockers
            .iter()
            .map(|blocker| (blocker.kind, blocker.params.clone()))
            .collect::<Vec<_>>(),
        vec![(
            CompletionBlockerKind::ChecklistItemUnchanged,
            serde_json::json!({"path": "reports/kept.md"})
        )]
    );
    assert_eq!(
        evaluation.undecidable_paths,
        vec!["reports/locked.md".to_string()]
    );
    assert!(
        evaluation
            .warnings
            .iter()
            .any(|warning| warning == "file_check_unavailable")
    );
    assert!(evaluation.declared_digests.is_none());
}

/// Extracts the rotating checklist attempt token from a rendered host instruction.
fn attempt_token(instruction: ora_agent_runtime::AttemptInstruction) -> String {
    let agent_client_protocol_schema::v1::ContentBlock::Text(text) = instruction() else {
        panic!("expected checklist instruction text");
    };
    text.text
        .split_whitespace()
        .find_map(|word| {
            uuid::Uuid::parse_str(
                word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-')),
            )
            .ok()
        })
        .expect("checklist token in instruction")
        .to_string()
}

/// Human continuation wiring: the issued token accepts a declaration, the sealed declaration
/// travels through the ended-turn park, and SQLite reads back the new `current` revision while
/// the earlier human confirmation is kept as stale history.
#[test]
fn human_continuation_declaration_parks_a_new_revision_into_sqlite() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/a.md", "same\n")]);
        let repository =
            SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
        seed_current(
            &fixture,
            vec![item("reports/a.md", false)],
            Some("confirmed"),
        );
        let previous = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            parse_checklist(previous.payload.as_deref()).state,
            ChecklistState::Confirmed
        );
        assert_eq!(
            repository
                .transition_node_run_status(
                    &fixture.node_run_id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Running,
                    150,
                )
                .unwrap(),
            AdvanceWorkflowRunResult::Advanced
        );
        write_open_turn(&fixture.sessions_root, "session-1", "go", "done");
        end_fixture_turn(&fixture.sessions_root, "session-1", StopReason::EndTurn);
        let (transitions, _recording) = recording_transitions(fixture.runs.pool_for_test());
        let agent_signals = fixture.runs.agent_signals();
        // A human continuation turn receives a fresh instruction with the sealed state.
        let attempt = ChecklistAttempt::begin(
            agent_signals.checklists.clone(),
            fixture.node_run_id.as_ref(),
            "attempt-2",
            WorkflowRunLocale::EnUs,
            previous.payload.as_deref(),
        );
        let token = attempt_token(attempt.instruction());
        agent_signals
            .checklists
            .accept(serde_json::json!({
                "attemptToken": token,
                "items": [
                    {"path": "reports/a.md"},
                    {"path": "reports/b.md", "description": "revised deliverable"}
                ]
            }))
            .expect("human continuation declaration accepted");
        let pending = attempt.seal().expect("settled declaration seals");

        settle_ended_workflow_turn(
            fixture.runs.pool_for_test(),
            &fixture.sessions_root,
            &fixture.baselines_root,
            &transitions,
            &fixture.node_run_id,
            None,
            CompletionPolicy::Agent,
            false,
            Some(agent_signals.clone()),
            Some("attempt-2".to_string()),
            None,
            None,
            None,
            Some(pending),
            Some(fixture.workspace.clone()),
        )
        .await
        .expect("ended human turn parks through the production sink");

        let parked = repository
            .find_node_run_by_id(&fixture.node_run_id)
            .unwrap()
            .unwrap();
        assert_eq!(parked.status, WorkflowNodeStatus::Pending);
        let view = parse_checklist(parked.payload.as_deref());
        assert_eq!(view.state, ChecklistState::Unconfirmed);
        let current = view.valid_current().expect("new revision sealed");
        assert_eq!(current.revision, 2);
        assert_eq!(current.attempt_id, "attempt-2");
        assert_eq!(
            current.items,
            vec![
                item("reports/a.md", false),
                ChecklistItem {
                    path: "reports/b.md".to_string(),
                    must_change: false,
                    description: Some("revised deliverable".to_string()),
                }
            ]
        );
        // The earlier confirmation stays stored as stale history and no longer confirms revision 2.
        let confirmation = view
            .confirmation
            .expect("old confirmation kept for display");
        assert_eq!(confirmation.revision, 1);
        let observation = view.observation.expect("park observation rewritten");
        assert_eq!(observation.revision, 2);
        assert_eq!(
            agent_signals
                .checklists
                .accept(serde_json::json!({
                    "attemptToken": token,
                    "items": [{"path": "reports/a.md"}]
                }))
                .unwrap_err()
                .message(),
            "stale_attempt"
        );
    });
}

/// Cancelling a run revokes the live checklist token with the committed cancellation, so the old
/// token can no longer declare anything for the cancelled node.
#[test]
fn cancelling_the_run_rejects_the_old_checklist_token() {
    run_test(async {
        let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/a.md", "same\n")]);
        let agent_signals = fixture.runs.agent_signals();
        // Keep the live attempt handle alive: its own Drop must not be what revokes the token.
        let attempt = ChecklistAttempt::begin(
            agent_signals.checklists.clone(),
            fixture.node_run_id.as_ref(),
            "attempt-cancel",
            WorkflowRunLocale::EnUs,
            None,
        );
        let token = attempt_token(attempt.instruction());
        agent_signals
            .checklists
            .accept(serde_json::json!({
                "attemptToken": token,
                "items": [{"path": "reports/a.md"}]
            }))
            .expect("live token accepts before cancel");

        fixture
            .runs
            .cancel(CancelWorkflowRunRequest {
                run_id: fixture.run_id.to_string(),
            })
            .await
            .expect("run cancels");

        let rejected = agent_signals
            .checklists
            .accept(serde_json::json!({
                "attemptToken": token,
                "items": [{"path": "reports/a.md"}]
            }))
            .expect_err("cancelled run rejects the old checklist token");
        assert_eq!(rejected.message(), "not_awaiting");
        drop(attempt);
    });
}

/// Non-settled stops (`cancelled` / `max_tokens` / `refusal`) discard the pending declaration and
/// keep the previously sealed checklist revision and human confirmation untouched.
#[test]
fn non_settled_stops_do_not_seal_declarations_or_rewrite_the_checklist() {
    run_test(async {
        for (stop, expected_stop_reason) in [
            (StopReason::Cancelled, "cancelled"),
            (StopReason::MaxTokens, "max_tokens"),
            (StopReason::Refusal, "refusal"),
        ] {
            let fixture = fixture_on(CHECKLIST_GRAPH, &[("reports/a.md", "same\n")]);
            let repository =
                SqliteWorkflowRunEngineRepository::new(fixture.runs.pool_for_test().clone());
            seed_current(
                &fixture,
                vec![item("reports/a.md", false)],
                Some("confirmed"),
            );
            let before = repository
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap();
            let before_payload: serde_json::Value =
                serde_json::from_str(before.payload.as_deref().unwrap()).unwrap();
            assert_eq!(
                repository
                    .transition_node_run_status(
                        &fixture.node_run_id,
                        WorkflowNodeStatus::Pending,
                        WorkflowNodeStatus::Running,
                        150,
                    )
                    .unwrap(),
                AdvanceWorkflowRunResult::Advanced
            );
            write_open_turn(&fixture.sessions_root, "session-1", "go", "partial");
            end_fixture_turn(&fixture.sessions_root, "session-1", stop);
            let (transitions, _recording) = recording_transitions(fixture.runs.pool_for_test());
            let agent_signals = fixture.runs.agent_signals();
            let attempt = ChecklistAttempt::begin(
                agent_signals.checklists.clone(),
                fixture.node_run_id.as_ref(),
                "attempt-2",
                WorkflowRunLocale::EnUs,
                before.payload.as_deref(),
            );
            let token = attempt_token(attempt.instruction());
            agent_signals
                .checklists
                .accept(serde_json::json!({
                    "attemptToken": token,
                    "items": [
                        {"path": "reports/a.md"},
                        {"path": "reports/b.md"}
                    ]
                }))
                .expect("declaration accepted before the turn settles");
            let pending = attempt
                .seal()
                .expect("pending declaration taken from memory");

            settle_ended_workflow_turn(
                fixture.runs.pool_for_test(),
                &fixture.sessions_root,
                &fixture.baselines_root,
                &transitions,
                &fixture.node_run_id,
                None,
                CompletionPolicy::Agent,
                false,
                Some(agent_signals),
                Some("attempt-2".to_string()),
                None,
                None,
                None,
                Some(pending),
                Some(fixture.workspace.clone()),
            )
            .await
            .expect("ended turn parks");

            let parked = repository
                .find_node_run_by_id(&fixture.node_run_id)
                .unwrap()
                .unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
            let after: serde_json::Value =
                serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
            assert_eq!(
                after["deliverableChecklist"], before_payload["deliverableChecklist"],
                "a {expected_stop_reason} stop must not rewrite the sealed checklist"
            );
            let view = parse_checklist(parked.payload.as_deref());
            assert_eq!(view.state, ChecklistState::Confirmed);
            assert_eq!(view.valid_current().unwrap().revision, 1);
            assert_eq!(
                after["completion"]["stopReason"],
                serde_json::json!(expected_stop_reason)
            );
        }
    });
}

/// An incomplete checklist binding is written as null and always expires a parked passed verdict.
#[test]
fn incomplete_checklist_binding_writes_null_declared_files_and_fails_closed() {
    let snapshot = settled_snapshot(Vec::new());
    let meta = CompletionMeta {
        policy: CompletionPolicy::Agent,
        agent_signal: Some(AgentSignal {
            signal_id: "signal-1".to_string(),
            requested_at: 1,
            turn_key: TurnKey {
                user_seq: 0,
                ended_seq: 2,
            },
        }),
        confirmation: Some(CompletionConfirmation {
            by: ConfirmationBy::Human,
            at: 1,
        }),
        auto_accept: false,
    };
    let park = super::task_verdict::InteractiveVerdictPark {
        criteria: "checks pass".to_string(),
        verdict: Some(super::task_verdict::Verdict {
            verdict_id: uuid::Uuid::new_v4(),
            passed: true,
            reason: "ok".to_string(),
            unmet_criteria: Vec::new(),
        }),
        workspace_root: None,
        evaluated_at: 2,
    };
    let payload = super::task_verdict::completion_payload_with_task_verdict_and_declared(
        snapshot.clone(),
        &meta,
        Some(&park),
        None,
        Some(None),
    );
    assert_eq!(
        payload["completion"]["taskVerdict"]["declaredFiles"],
        serde_json::Value::Null
    );
    assert_eq!(
        super::task_verdict::interactive_verdict_blocker(
            Some(&payload.to_string()),
            &snapshot,
            None
        ),
        Some(CompletionBlockerKind::TaskVerdictExpired)
    );
    assert_eq!(
        super::task_verdict::interactive_verdict_blocker(
            Some(&payload.to_string()),
            &snapshot,
            Some(&std::collections::BTreeMap::new())
        ),
        Some(CompletionBlockerKind::TaskVerdictExpired)
    );
}
