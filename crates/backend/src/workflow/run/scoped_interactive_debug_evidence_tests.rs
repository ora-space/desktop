//! Scoped interactive Agent local debug, snapshot revision, and rollback evidence (V26–V27).

use super::completion_snapshot::{
    CompletionMeta, CompletionPolicy, CompletionSnapshot, TurnKey, TurnOrigin,
    completion_payload_with_meta,
};
use super::debug::strategy;
use super::interactive::{
    CompletionApproval, HumanTurnAdmission, admit_human_stop, begin_human_turn,
    claim_node_for_completion, prepare_completion, revalidate_completion,
};
use super::retry_tests::{Harness, agent, graph, retry};
use super::test_fixture::{init_git_workspace, locks, recording_transitions, run_test};
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    SessionRepository, WorkflowRunEngineRepository, WorkflowRunPayload, WorkflowRunRepository,
};
use ora_contracts::{
    CommitWorkflowDebugRequest, EmptyErrorParams, GetWorkflowDebugAttemptRequest, PublicError,
    WorkflowDebugPhase,
};
use ora_db::workflow_debug::WorkflowDebugStore;
use ora_db::{SqliteSessionRepository, SqliteWorkflowRunRepository};
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeStatus,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

fn bind_session(h: &Harness, node_run_id: &ora_domain::WorkflowNodeRunId, session_id: &str) {
    let workspace_id = h
        .repository()
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .workspace
        .id;
    let session = Session {
        id: SessionId::new(session_id),
        workspace_id,
        agent_ref: AgentRef::parse("claude").unwrap(),
        agent_session_id: session_id.to_owned(),
        title: None,
        status: SessionStatus::Running,
        history_state: HistoryState::Writable,
        mcp_selection: SessionMcpSelection::Automatic,
        host_capabilities: SessionHostCapabilities::default(),
        lineage: None,
        entry_id: None,
        edited_from_id: None,
        branch_number: None,
        edit_accepted: None,
        manual_title: None,
        audit_fields: AuditFields::new(100, 100, false),
    };
    SqliteSessionRepository::new(h.pool.clone())
        .create_session(session)
        .unwrap();
    h.repository()
        .bind_node_run_session(node_run_id, &SessionId::new(session_id), 100)
        .unwrap();
}

fn write_session_history(sessions_root: &std::path::Path, session_id: &str, text: &str) {
    let history_path = ora_history::history_path(sessions_root, session_id).unwrap();
    std::fs::create_dir_all(history_path.parent().unwrap()).unwrap();
    let user_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:00+08:00",
        0,
        ora_history::HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::UserMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(
                        agent_client_protocol_schema::v1::ContentBlock::Text(
                            agent_client_protocol_schema::v1::TextContent::new("continue"),
                        ),
                    ),
                ),
            ),
            tool_timing: None,
        },
    );
    let assistant_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:01+08:00",
        1,
        ora_history::HistoryRecord::Update {
            update: Box::new(
                agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(
                    agent_client_protocol_schema::v1::ContentChunk::new(
                        agent_client_protocol_schema::v1::ContentBlock::Text(
                            agent_client_protocol_schema::v1::TextContent::new(text),
                        ),
                    ),
                ),
            ),
            tool_timing: None,
        },
    );
    let ended_line = ora_history::HistoryLine::new(
        "2026-12-23T10:00:02+08:00",
        2,
        ora_history::HistoryRecord::TurnEnded {
            stop_reason: agent_client_protocol_schema::v1::StopReason::EndTurn,
            ended_by: None,
            failure: None,
        },
    );
    let content = [user_line, assistant_line, ended_line]
        .iter()
        .map(|l| serde_json::to_string(l).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(history_path, content).unwrap();
}

fn interactive_park_snapshot(output_digest: &str) -> Value {
    let snapshot = CompletionSnapshot {
        user_seq: Some(0),
        turn_key: Some(TurnKey {
            user_seq: 0,
            ended_seq: 2,
        }),
        stop_reason: Some("end_turn".to_string()),
        turn_origin: Some(TurnOrigin::Human),
        stop_cause: None,
        park_kind: None,
        blockers: Vec::new(),
        warnings: Vec::new(),
        output_digest: Some(output_digest.to_string()),
        provisional: false,
    };
    let meta = CompletionMeta {
        policy: CompletionPolicy::Agent,
        ..CompletionMeta::default()
    };
    completion_payload_with_meta(&snapshot, &meta)
}

fn foreach_interactive_graph() -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("iter");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["prompt"] = json!("initial prompt");
    worker["data"]["agentConfig"]["failureBlock"] = json!({
        "criteria": "checks pass"
    });
    let nodes = vec![
        json!({
            "id": "start",
            "data": {
                "kind": "start",
                "inputVariables": [{ "name": "items", "valueType": "array[string]" }]
            }
        }),
        json!({
            "id": "iter",
            "data": {
                "kind": "iteration",
                "iterationConfig": {
                    "iteratorSelector": ["start", "items"],
                    "collectSelector": ["worker", "output"],
                    "errorStrategy": "continue",
                    "maxIterations": 10
                }
            }
        }),
        worker,
        json!({
            "id": "out",
            "data": {
                "kind": "output",
                "outputs": [{ "name": "result", "variableSelector": ["iter", "output"] }]
            }
        }),
    ];
    graph(
        nodes,
        &[("start", "iter"), ("iter", "worker"), ("iter", "out")],
    )
}

fn while_interactive_graph() -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("loop");
    worker["data"]["containerId"] = json!("loop");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["prompt"] = json!("initial round prompt");
    let nodes = vec![
        json!({"id": "start", "data": {"kind": "start"}}),
        json!({
            "id": "loop",
            "data": {
                "kind": "loop",
                "loopConfig": {
                    "maxIterations": 3,
                    "maxIterationsBehavior": "fail",
                    "variables": [{
                        "name": "draft",
                        "valueType": "string",
                        "initial": { "kind": "constant", "value": "seed" },
                        "feedback": ["worker", "output"]
                    }],
                    "until": {
                        "logic": "and",
                        "conditions": [{
                            "variableSelector": ["worker", "output"],
                            "operator": "equals",
                            "value": "done"
                        }]
                    },
                    "outputs": [{ "name": "result", "variableSelector": ["worker", "output"] }]
                }
            }
        }),
        json!({
            "id": "entry",
            "parentId": "loop",
            "data": { "kind": "start", "containerId": "loop" }
        }),
        worker,
        json!({
            "id": "out",
            "data": {
                "kind": "output",
                "outputs": [{ "name": "result", "variableSelector": ["loop", "result"] }]
            }
        }),
    ];
    let mut doc: Value = serde_json::from_str(&graph(
        nodes,
        &[("start", "loop"), ("entry", "worker"), ("loop", "out")],
    ))
    .unwrap();
    doc["schemaVersion"] = json!(2);
    for edge in doc["edges"].as_array_mut().unwrap() {
        if edge["source"] == "entry" {
            edge["data"] = json!({"containerId": "loop"});
        }
    }
    doc.to_string()
}

/// V26 & V27: a local debug edit on a parked `foreach` interactive member fences and retires the
/// old attempt, rejects continue/complete on it, preserves the settled item 0 prefix without
/// reopening it, and admits the replacement attempt's next turn from the revised graph.
#[test]
fn scoped_foreach_debug_edit_fences_retires_rejects_writes_and_reads_revised_graph() {
    run_test(async {
        let h = Harness::pending(&foreach_interactive_graph());
        let worktree = init_git_workspace(&h.temp);
        let sessions_root = h.temp.path().join("sessions");
        let baselines_root = h.temp.path().join("baselines");
        std::fs::create_dir_all(&sessions_root).unwrap();
        std::fs::create_dir_all(&baselines_root).unwrap();

        let repo = h.repository();
        let detail_repo = SqliteWorkflowRunRepository::new(h.pool.clone());

        let mut inputs = BTreeMap::new();
        inputs.insert("items".to_string(), json!(["item-0", "item-1"]));
        repo.update_run_input(&h.run_id, None, inputs, 100).unwrap();
        h.engine.start(&h.run_id).unwrap();

        // Settle item 0 cleanly.
        let item0 = h.rows_of("worker").into_iter().next().unwrap();
        assert_eq!(item0.iteration, Some(0));
        bind_session(&h, &item0.id, "sess-item0");
        h.engine
            .complete_node(
                &h.run_id,
                &item0.id,
                Some("done-0".into()),
                None,
                None,
                vec![],
            )
            .unwrap();

        // Item 1 is now Running; record dispatch input evidence, bind its session, and park in Pending.
        let store = WorkflowDebugStore::new(h.pool.clone());
        let item1_v0 = h
            .rows_of("worker")
            .into_iter()
            .find(|r| r.iteration == Some(1) && r.status == WorkflowNodeStatus::Running)
            .unwrap();
        let payload: WorkflowRunPayload = serde_json::from_str(
            repo.find_execution_context(&h.run_id)
                .unwrap()
                .unwrap()
                .run
                .payload
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert!(
            store
                .record_agent_dispatch(
                    h.run_id.as_ref(),
                    item1_v0.id.as_ref(),
                    &json!({ "variablePool": payload.variable_pool }),
                )
                .unwrap()
        );
        bind_session(&h, &item1_v0.id, "sess-item1-v0");
        repo.park_node_run(&item1_v0.id, &interactive_park_snapshot("sha256:v0"), 115)
            .unwrap();
        let parked_v0 = repo.find_node_run_by_id(&item1_v0.id).unwrap().unwrap();

        // Preview and claim a debug edit changing prompt + failureBlock criteria.
        let preview_req = serde_json::from_value(json!({
            "runId": h.run_id.as_ref(),
            "nodeRunId": item1_v0.id.as_ref(),
            "baseRevision": 0,
            "patch": [
                { "op": "replace", "path": "/agentConfig/prompt", "value": "revised prompt" },
                { "op": "replace", "path": "/agentConfig/failureBlock/criteria", "value": "revised checks pass" }
            ]
        }))
        .unwrap();
        let preview = store.preview(&preview_req, strategy::plan).unwrap();
        assert!(preview.impact.invalidate.contains(&item1_v0.id.to_string()));
        assert!(
            !preview.impact.invalidate.contains(&item0.id.to_string()),
            "settled item 0 must not be invalidated by editing item 1"
        );

        store
            .claim(&CommitWorkflowDebugRequest {
                run_id: h.run_id.to_string(),
                preview_id: preview.preview_id,
                request_id: "edit-foreach-item1".into(),
            })
            .unwrap();

        // During the stopping fence, all write entrypoints on item1_v0 must fail closed.
        let (run_locks, completing) = locks();
        let (transitions, _) = recording_transitions(&h.pool);
        let rejected = PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {});

        assert_eq!(
            claim_node_for_completion(
                &h.pool,
                &run_locks,
                &completing,
                &h.run_id,
                "worker",
                Some(item1_v0.id.as_ref()),
                &CompletionApproval::PLAIN,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            prepare_completion(
                &h.pool,
                &sessions_root,
                &baselines_root,
                &worktree,
                &h.run_id,
                ("worker", &item1_v0.id),
                CompletionApproval::FORCE,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            revalidate_completion(&h.pool, &h.run_id, ("worker", &item1_v0.id))
                .unwrap_err()
                .public_error(),
            &rejected
        );
        assert_eq!(
            begin_human_turn(
                &h.pool,
                &run_locks,
                &completing,
                &transitions,
                "sess-item1-v0"
            )
            .await
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert!(
            admit_human_stop(
                &h.pool,
                &run_locks,
                "sess-item1-v0",
                Some(item1_v0.id.as_ref())
            )
            .is_err(),
            "fenced attempt must reject human stop"
        );

        // Apply the debug revision and redispatch.
        let applied = store
            .apply_after_stop(h.run_id.as_ref(), "edit-foreach-item1", 120, |tx, p| {
                strategy::settle(tx, h.run_id.as_ref(), 120, p)
            })
            .unwrap();
        assert_eq!(applied.phase, WorkflowDebugPhase::Applied { revision: 1 });

        // The retired row keeps its session, payload and output for read-only history.
        let retired = repo
            .find_node_run_by_session_id(&SessionId::new("sess-item1-v0"))
            .unwrap()
            .unwrap();
        assert!(retired.audit_fields.is_deleted);
        assert_eq!(
            (&retired.id, &retired.payload, &retired.output),
            (&parked_v0.id, &parked_v0.payload, &parked_v0.output)
        );
        let attempt_info = store
            .attempt(&GetWorkflowDebugAttemptRequest {
                run_id: h.run_id.to_string(),
                node_run_id: item1_v0.id.to_string(),
            })
            .unwrap();
        assert!(attempt_info.superseded);
        assert!(
            admit_human_stop(
                &h.pool,
                &run_locks,
                "sess-item1-v0",
                Some(item1_v0.id.as_ref())
            )
            .is_err()
        );
        assert_eq!(
            begin_human_turn(
                &h.pool,
                &run_locks,
                &completing,
                &transitions,
                "sess-item1-v0"
            )
            .await
            .unwrap_err()
            .public_error(),
            &rejected
        );

        // Resume dispatches a fresh attempt for item 1 under revision 1 without reopening item 0.
        h.engine.resume(&h.run_id).unwrap();
        let detail = detail_repo.get_run_detail(&h.run_id).unwrap().unwrap();
        let item0_after = detail
            .nodes
            .iter()
            .find(|r| r.id == item0.id)
            .expect("settled item 0 row preserved");
        assert_eq!(item0_after.status, WorkflowNodeStatus::Succeeded);
        let item0_rows: Vec<_> = detail
            .nodes
            .iter()
            .filter(|r| r.node_id == "worker" && r.iteration == Some(0))
            .collect();
        assert_eq!(item0_rows.len(), 1, "item 0 must never be reopened");

        let item1_v1 = detail
            .nodes
            .iter()
            .find(|r| {
                r.node_id == "worker"
                    && r.iteration == Some(1)
                    && r.status == WorkflowNodeStatus::Running
            })
            .expect("new item 1 attempt dispatched under revision 1");
        assert_ne!(item1_v1.id, item1_v0.id);

        let revised = repo
            .revised_graph(&h.run_id, &item1_v1.id)
            .unwrap()
            .expect("debug revision must resolve for new item 1 attempt");
        let revised_cfg = revised
            .execution_node("worker")
            .unwrap()
            .agent_config
            .as_ref()
            .unwrap();
        assert_eq!(revised_cfg.prompt, "revised prompt");
        assert_eq!(
            revised_cfg.failure_block_criteria.as_deref(),
            Some("revised checks pass")
        );

        // Bind a fresh session to item1_v1 with durable history and park it with a passed verdict.
        bind_session(&h, &item1_v1.id, "sess-item1-v1");
        write_session_history(&sessions_root, "sess-item1-v1", "done");
        let digest = format!("sha256:{}", ora_utils::hash::sha256_hex(b"done"));
        let mut revised_payload = completion_payload_with_meta(
            &CompletionSnapshot {
                user_seq: Some(0),
                turn_key: Some(TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                }),
                stop_reason: Some("end_turn".to_string()),
                turn_origin: Some(TurnOrigin::Human),
                stop_cause: None,
                park_kind: None,
                blockers: Vec::new(),
                warnings: Vec::new(),
                output_digest: Some(digest.clone()),
                provisional: false,
            },
            &CompletionMeta {
                policy: CompletionPolicy::Agent,
                agent_signal: Some(super::completion_snapshot::AgentSignal {
                    signal_id: "sig-revised".to_string(),
                    requested_at: 132,
                    turn_key: TurnKey {
                        user_seq: 0,
                        ended_seq: 2,
                    },
                }),
                confirmation: Some(super::completion_snapshot::CompletionConfirmation {
                    by: super::completion_snapshot::ConfirmationBy::Human,
                    at: 134,
                }),
                auto_accept: false,
            },
        );
        revised_payload["completion"]["taskVerdict"] = json!({
            "status": "passed",
            "criteriaSnapshot": "revised checks pass",
            "reason": "revised checks ok",
            "unmetCriteria": [],
            "evaluatedAt": 134,
            "turnKey": { "userSeq": 0, "endedSeq": 2 },
            "outputDigest": digest,
            "declaredFiles": []
        });
        repo.park_node_run(&item1_v1.id, &revised_payload, 135)
            .unwrap();

        let prepared = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree,
            &h.run_id,
            ("worker", &item1_v1.id),
            CompletionApproval::PLAIN,
        )
        .expect("the replacement attempt completes with its own passed verdict");
        assert_eq!(prepared.node_run_id, item1_v1.id);

        // A ready replacement must not make the retired attempt eligible for completion.
        assert_eq!(
            claim_node_for_completion(
                &h.pool,
                &run_locks,
                &completing,
                &h.run_id,
                "worker",
                Some(item1_v0.id.as_ref()),
                &CompletionApproval::PLAIN,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            prepare_completion(
                &h.pool,
                &sessions_root,
                &baselines_root,
                &worktree,
                &h.run_id,
                ("worker", &item1_v0.id),
                CompletionApproval::FORCE,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            revalidate_completion(&h.pool, &h.run_id, ("worker", &item1_v0.id))
                .unwrap_err()
                .public_error(),
            &rejected
        );

        // The next turn is admitted from the revised configuration, not the frozen one.
        let HumanTurnAdmission::Workflow {
            node_run_id,
            verdict_config,
            ..
        } = begin_human_turn(
            &h.pool,
            &run_locks,
            &completing,
            &transitions,
            "sess-item1-v1",
        )
        .await
        .unwrap()
        else {
            panic!("expected a workflow turn");
        };
        assert_eq!(node_run_id, item1_v1.id);
        assert_eq!(
            verdict_config.map(|(criteria, _)| criteria).as_deref(),
            Some("revised checks pass")
        );

        // Completing item 1 collects item 0's settled result exactly once.
        h.engine
            .complete_node(
                &h.run_id,
                &item1_v1.id,
                Some("done".into()),
                None,
                None,
                vec![],
            )
            .unwrap();
        let output: Value = serde_json::from_str(h.run().output.as_deref().unwrap()).unwrap();
        assert_eq!(output, json!({"result": ["done-0", "done"]}));
    });
}

/// V26 & V27: a local debug edit on round 1 of a `while` interactive member preserves committed
/// round 0 without reopening it, rejects stop/continue/complete on the superseded round-1 attempt,
/// and dispatches a fresh round-1 attempt with the revised prompt.
#[test]
fn scoped_while_debug_revision_preserves_committed_rounds_and_rejects_superseded_stop() {
    run_test(async {
        let h = Harness::start(&while_interactive_graph());
        let worktree = init_git_workspace(&h.temp);
        let sessions_root = h.temp.path().join("sessions");
        let baselines_root = h.temp.path().join("baselines");
        std::fs::create_dir_all(&sessions_root).unwrap();
        std::fs::create_dir_all(&baselines_root).unwrap();
        let repo = h.repository();
        let detail_repo = SqliteWorkflowRunRepository::new(h.pool.clone());

        // Complete round 0 cleanly (output != "done", so while enters round 1).
        let r0 = h.rows_of("worker").into_iter().next().unwrap();
        bind_session(&h, &r0.id, "sess-loop-r0");
        h.engine
            .complete_node(
                &h.run_id,
                &r0.id,
                Some("round-0-draft".into()),
                None,
                None,
                vec![],
            )
            .unwrap();

        // Round 1 worker is now Running; record dispatch input evidence, bind session, and park in Pending.
        let store = WorkflowDebugStore::new(h.pool.clone());
        let r1_v0 = h
            .rows_of("worker")
            .into_iter()
            .find(|r| r.id != r0.id && r.status == WorkflowNodeStatus::Running)
            .unwrap();
        assert_ne!(r1_v0.scope_id, r0.scope_id);
        let r1_detail = detail_repo.get_run_detail(&h.run_id).unwrap().unwrap();
        let r1_scope = r1_detail
            .scopes
            .iter()
            .find(|s| s.id == r1_v0.scope_id)
            .unwrap();
        let scope_state: Value = serde_json::from_str(&r1_scope.state).unwrap();
        assert!(
            store
                .record_agent_dispatch(
                    h.run_id.as_ref(),
                    r1_v0.id.as_ref(),
                    &json!({ "variablePool": scope_state["variablePool"] }),
                )
                .unwrap()
        );
        bind_session(&h, &r1_v0.id, "sess-loop-r1-v0");
        repo.park_node_run(&r1_v0.id, &interactive_park_snapshot("sha256:r1v0"), 115)
            .unwrap();

        // Preview and apply debug edit on round 1 worker.
        let preview_req = serde_json::from_value(json!({
            "runId": h.run_id.as_ref(),
            "nodeRunId": r1_v0.id.as_ref(),
            "baseRevision": 0,
            "patch": [
                { "op": "replace", "path": "/agentConfig/prompt", "value": "round1 revised" }
            ]
        }))
        .unwrap();
        let preview = store.preview(&preview_req, strategy::plan).unwrap();
        assert!(preview.impact.invalidate.contains(&r1_v0.id.to_string()));
        assert!(
            !preview.impact.invalidate.contains(&r0.id.to_string()),
            "committed round 0 must stay untouched"
        );

        store
            .claim(&CommitWorkflowDebugRequest {
                run_id: h.run_id.to_string(),
                preview_id: preview.preview_id,
                request_id: "edit-while-r1".into(),
            })
            .unwrap();
        let applied = store
            .apply_after_stop(h.run_id.as_ref(), "edit-while-r1", 120, |tx, p| {
                strategy::settle(tx, h.run_id.as_ref(), 120, p)
            })
            .unwrap();
        assert_eq!(applied.phase, WorkflowDebugPhase::Applied { revision: 1 });

        // Superseded round 1 attempt rejects stop and continue.
        let run_locks = Arc::new(KeyedResourceLocks::new());
        let (_, completing) = locks();
        let (transitions, _) = recording_transitions(&h.pool);
        let rejected = PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {});
        assert_eq!(
            admit_human_stop(
                &h.pool,
                &run_locks,
                "sess-loop-r1-v0",
                Some(r1_v0.id.as_ref())
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            begin_human_turn(
                &h.pool,
                &run_locks,
                &completing,
                &transitions,
                "sess-loop-r1-v0"
            )
            .await
            .unwrap_err()
            .public_error(),
            &rejected
        );

        // Resume dispatches a fresh round 1 attempt under revision 1 while round 0 stays committed.
        h.engine.resume(&h.run_id).unwrap();
        let detail = detail_repo.get_run_detail(&h.run_id).unwrap().unwrap();
        let r0_after = detail.nodes.iter().find(|r| r.id == r0.id).unwrap();
        assert_eq!(r0_after.status, WorkflowNodeStatus::Succeeded);
        let r0_scope = |detail: &ora_domain::WorkflowRunDetail| {
            let scope = detail.scopes.iter().find(|s| s.id == r0.scope_id).unwrap();
            (scope.status, scope.state.clone())
        };
        assert_eq!(r0_scope(&detail), r0_scope(&r1_detail));
        let r0_scope_rows: Vec<_> = detail
            .nodes
            .iter()
            .filter(|r| r.node_id == "worker" && r.scope_id == r0.scope_id)
            .collect();
        assert_eq!(
            r0_scope_rows.len(),
            1,
            "committed round 0 must not be reopened"
        );

        let r1_v1 = detail
            .nodes
            .iter()
            .find(|r| r.node_id == "worker" && r.status == WorkflowNodeStatus::Running)
            .expect("new round 1 attempt dispatched");
        assert_ne!(r1_v1.id, r1_v0.id);
        let revised = repo
            .revised_graph(&h.run_id, &r1_v1.id)
            .unwrap()
            .expect("debug revision must resolve for new round 1 attempt");
        assert_eq!(
            revised
                .execution_node("worker")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .prompt,
            "round1 revised"
        );

        // Preserved round 1 scope carries round 0's feedback value into the new round 1 attempt.
        let r1_scope_after = detail
            .scopes
            .iter()
            .find(|s| s.id == r1_v1.scope_id)
            .unwrap();
        assert!(
            r1_scope_after.state.contains("round-0-draft"),
            "round 0 feedback must remain preserved across round 1 debug revision, got: {}",
            r1_scope_after.state
        );

        // Park the replacement and confirm it can prepare completion, so the old-ID checks
        // below cannot pass merely because the current attempt is still Running.
        bind_session(&h, &r1_v1.id, "sess-loop-r1-v1");
        write_session_history(&sessions_root, "sess-loop-r1-v1", "done");
        let digest = format!("sha256:{}", ora_utils::hash::sha256_hex(b"done"));
        repo.park_node_run(&r1_v1.id, &interactive_park_snapshot(&digest), 135)
            .unwrap();
        let prepared = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree,
            &h.run_id,
            ("worker", &r1_v1.id),
            CompletionApproval::FORCE,
        )
        .expect("the replacement round 1 attempt is eligible for completion");
        assert_eq!(prepared.node_run_id, r1_v1.id);

        // Superseded round 1 attempt rejects all completion entrypoints after replacement is dispatched.
        assert_eq!(
            claim_node_for_completion(
                &h.pool,
                &run_locks,
                &completing,
                &h.run_id,
                "worker",
                Some(r1_v0.id.as_ref()),
                &CompletionApproval::PLAIN,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            prepare_completion(
                &h.pool,
                &sessions_root,
                &baselines_root,
                &worktree,
                &h.run_id,
                ("worker", &r1_v0.id),
                CompletionApproval::FORCE,
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
        assert_eq!(
            revalidate_completion(&h.pool, &h.run_id, ("worker", &r1_v0.id))
                .unwrap_err()
                .public_error(),
            &rejected
        );
    });
}

/// V26: a claimed debug edit stops admitting the user's stop for an in-flight interactive turn,
/// and the retired attempt stays unstoppable after the revision applies.
#[test]
fn scoped_debug_edit_rejects_stopping_an_in_flight_turn() {
    for is_while in [false, true] {
        let h = if is_while {
            Harness::start(&while_interactive_graph())
        } else {
            let h = Harness::pending(&foreach_interactive_graph());
            let inputs = BTreeMap::from([("items".to_string(), json!(["item-0"]))]);
            h.repository()
                .update_run_input(&h.run_id, None, inputs, 100)
                .unwrap();
            h.engine.start(&h.run_id).unwrap();
            h
        };
        let repo = h.repository();
        let worker = h.running("worker");
        bind_session(&h, &worker.id, "sess-in-flight");
        let pool = if is_while {
            let detail = SqliteWorkflowRunRepository::new(h.pool.clone())
                .get_run_detail(&h.run_id)
                .unwrap()
                .unwrap();
            let scope = detail
                .scopes
                .iter()
                .find(|s| s.id == worker.scope_id)
                .unwrap();
            serde_json::from_str::<Value>(&scope.state).unwrap()["variablePool"].clone()
        } else {
            let payload: WorkflowRunPayload =
                serde_json::from_str(h.run().payload.as_deref().unwrap()).unwrap();
            json!(payload.variable_pool)
        };
        let store = WorkflowDebugStore::new(h.pool.clone());
        assert!(
            store
                .record_agent_dispatch(
                    h.run_id.as_ref(),
                    worker.id.as_ref(),
                    &json!({ "variablePool": pool }),
                )
                .unwrap()
        );
        let run_locks = locks().0;
        admit_human_stop(
            &h.pool,
            &run_locks,
            "sess-in-flight",
            Some(worker.id.as_ref()),
        )
        .expect("an in-flight turn is stoppable before the edit");

        let request = serde_json::from_value(json!({
            "runId": h.run_id.as_ref(), "nodeRunId": worker.id.as_ref(), "baseRevision": 0,
            "patch": [{ "op": "replace", "path": "/agentConfig/prompt", "value": "revised" }]
        }))
        .unwrap();
        let preview = store.preview(&request, strategy::plan).unwrap();
        assert_eq!(preview.impact.stop, vec![worker.id.to_string()]);
        store
            .claim(&CommitWorkflowDebugRequest {
                run_id: h.run_id.to_string(),
                preview_id: preview.preview_id,
                request_id: "edit".into(),
            })
            .unwrap();
        // The row is still `Running`, so only the debug fence can reject the stop here.
        assert_eq!(
            repo.find_node_run_by_id(&worker.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Running
        );
        let rejected = PublicError::WorkflowNodeNotAwaitingInput(EmptyErrorParams {});
        assert_eq!(
            admit_human_stop(
                &h.pool,
                &run_locks,
                "sess-in-flight",
                Some(worker.id.as_ref())
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );

        let applied = store
            .apply_after_stop(h.run_id.as_ref(), "edit", 120, |tx, p| {
                strategy::settle(tx, h.run_id.as_ref(), 120, p)
            })
            .unwrap();
        assert_eq!(applied.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(
            admit_human_stop(
                &h.pool,
                &run_locks,
                "sess-in-flight",
                Some(worker.id.as_ref())
            )
            .unwrap_err()
            .public_error(),
            &rejected
        );
    }
}
