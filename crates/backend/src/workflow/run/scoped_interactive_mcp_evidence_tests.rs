//! Direct combination evidence for scoped interactive Agent HTTP MCP endpoints, verdict/file
//! expiry, auto-accept attention, audited `force` on `structured_invalid`, wave boundaries, and
//! boot recovery coexistence (V09–V14, V18, V21).

use super::attention::ParkAttention;
use super::completion_snapshot::{
    AgentSignal, CompletionConfirmation, CompletionMeta, CompletionPolicy, CompletionSnapshot,
    ConfirmationBy, TurnKey, TurnOrigin, completion_payload_with_meta,
};
use super::handoff::HANDOFF_TOOL;
use super::interactive::{
    AgentSignalStore, CompletionApproval, CompletionMcpServer, InteractiveVerdictPark,
    prepare_completion, settle_ended_workflow_turn,
};
use super::recovery::sweep_one_run;
use super::retry_tests::{Harness, agent, graph, retry};
use super::test_fixture::{
    ClockAt, NoopExecutor, SeqGen, attention_transitions, init_git_workspace, run_test,
    seeded_workflow,
};
use crate::{Backend, test_backend::backend_paths};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, SessionUpdate, StopReason, TextContent,
};
use ora_application::{
    NodeFailure, NodeFailureKind, SessionRepository, WorkflowRunEngine,
    WorkflowRunEngineRepository, WorkflowRunRepository,
};
use ora_contracts::{
    AttentionFact, AttentionKind, AttentionTarget, CreateWorkflowRunRequest, PublicError,
    WorkflowNodeCompletionBlockerKind, WorkflowRunLocale,
};
use ora_db::{RepositoryPool, SqliteSessionRepository, SqliteWorkflowRunRepository};
use ora_domain::{
    AgentRef, AuditFields, HistoryState, Session, SessionHostCapabilities, SessionId,
    SessionMcpSelection, SessionStatus, WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus,
    WorkflowRun, WorkflowRunId, WorkflowRunStatus,
};
use ora_history::{HistoryLine, HistoryRecord};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const COMPLETION_TOOL: &str = "ora_complete_workflow_step";

/// Posts one JSON-RPC request to the loopback `CompletionMcpServer` and returns `(status, json)`.
fn post_mcp_once(url: &str, body: &Value) -> std::io::Result<(u16, Value)> {
    let rest = url.strip_prefix("http://").expect("http url");
    let (addr, path) = rest.split_once('/').expect("host/path");
    let payload = body.to_string();
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "POST /{path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let (head, body_text) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("http framing"))?;
    let status = head
        .lines()
        .next()
        .ok_or_else(|| std::io::Error::other("http status line"))?
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("http status code"))?
        .parse::<u16>()
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let parsed =
        serde_json::from_str(body_text).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok((status, parsed))
}

fn post_mcp(url: &str, body: &Value) -> (u16, Value) {
    let mut last_err = None;
    for attempt in 0..3 {
        match post_mcp_once(url, body) {
            Ok(res) => return res,
            Err(err) => {
                last_err = Some(err);
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(20 * (attempt as u64 + 1)));
                }
            }
        }
    }
    panic!("post_mcp failed after 3 attempts: {last_err:?}");
}

/// Reads the current persisted `WorkflowRun` row for a harness.
fn current_run(h: &Harness) -> WorkflowRun {
    SqliteWorkflowRunRepository::new(h.pool.clone())
        .find_run(&h.run_id)
        .unwrap()
        .unwrap()
}

/// Creates a live session with completion + verdict + handoff capabilities and binds it.
fn bind_session(h: &Harness, node_run_id: &WorkflowNodeRunId, id: &str) {
    let repo = h.repository();
    let workspace_id = repo
        .find_execution_context(&h.run_id)
        .unwrap()
        .unwrap()
        .workspace
        .id;
    let caps = SessionHostCapabilities::WorkflowCompletion
        .union(SessionHostCapabilities::WorkflowTaskVerdict)
        .union(SessionHostCapabilities::WorkflowHandoff);
    SqliteSessionRepository::new(h.pool.clone())
        .create_session(Session {
            id: SessionId::new(id),
            workspace_id,
            agent_ref: AgentRef::parse("claude").unwrap(),
            agent_session_id: id.to_owned(),
            title: None,
            status: SessionStatus::Running,
            history_state: HistoryState::Writable,
            mcp_selection: SessionMcpSelection::Automatic,
            host_capabilities: caps,
            lineage: None,
            entry_id: None,
            edited_from_id: None,
            branch_number: None,
            edit_accepted: None,
            manual_title: None,
            audit_fields: AuditFields::new(100, 100, false),
        })
        .unwrap();
    repo.bind_node_run_session(node_run_id, &SessionId::new(id), 100)
        .unwrap();
}

/// Writes a minimal durable JSONL session transcript matching `TurnKey { user_seq: 0, ended_seq: 2 }`.
fn write_turn_history(sessions_root: &Path, session_id: &str, assistant_text: &str) {
    let history_path = ora_history::history_path(sessions_root, session_id).unwrap();
    std::fs::create_dir_all(history_path.parent().unwrap()).unwrap();
    let lines = [
        HistoryLine::new(
            "2026-12-24T10:00:00+08:00",
            0,
            HistoryRecord::Update {
                update: Box::new(SessionUpdate::UserMessageChunk(ContentChunk::new(
                    ContentBlock::Text(TextContent::new("complete step")),
                ))),
                tool_timing: None,
            },
        ),
        HistoryLine::new(
            "2026-12-24T10:00:01+08:00",
            1,
            HistoryRecord::Update {
                update: Box::new(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    ContentBlock::Text(TextContent::new(assistant_text)),
                ))),
                tool_timing: None,
            },
        ),
        HistoryLine::new(
            "2026-12-24T10:00:02+08:00",
            2,
            HistoryRecord::TurnEnded {
                stop_reason: StopReason::EndTurn,
                ended_by: None,
                failure: None,
            },
        ),
    ];
    let serialized = lines
        .iter()
        .map(|line| serde_json::to_string(line).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(history_path, serialized).unwrap();
}

/// Builds a v9 scoped interactive graph with optional `declared_file`, `output_schema`, and
/// outer/region siblings.
fn scoped_graph(
    is_while: bool,
    declared_file: Option<&str>,
    output_schema: Option<Value>,
    with_outer_peer: bool,
    with_region_sibling: bool,
) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    if let Some(path) = declared_file {
        worker["data"]["agentConfig"]["completion"] = json!({
            "files": [{ "path": path, "mustChange": false }]
        });
    }
    if let Some(schema) = output_schema {
        worker["data"]["agentConfig"]["outputContract"] = json!({
            "type": "structured",
            "textExposure": "includeFinalText",
            "schema": schema
        });
    }

    let mut nodes = vec![json!({"id": "start", "data": {"kind": "start"}})];
    let mut edges = vec![("start", "container"), ("container", "out")];
    if with_outer_peer {
        nodes.push(agent("outer_peer", retry(false, 0, 0)));
        edges.push(("start", "outer_peer"));
        nodes.push(agent("outer_next", retry(false, 0, 0)));
        edges.push(("outer_peer", "outer_next"));
    }

    if is_while {
        worker["data"]["containerId"] = json!("container");
        nodes.push(json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
            "maxIterations": 3,
            "maxIterationsBehavior": "fail",
            "variables": [{
                "name": "draft",
                "valueType": "string",
                "initial": {"kind": "constant", "value": "seed"},
                "feedback": ["worker", "output"]
            }],
            "until": {"logic": "and", "conditions": [
                {"variableSelector": ["worker", "output"], "operator": "equals", "value": "raw non-json answer"}
            ]},
            "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
        }}}));
        nodes.push(json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}));
        edges.push(("entry", "worker"));
        if with_region_sibling {
            let mut sibling = agent("sibling", retry(false, 0, 0));
            sibling["parentId"] = json!("container");
            sibling["data"]["containerId"] = json!("container");
            nodes.push(sibling);
            edges.push(("entry", "sibling"));
            let mut next = agent("sibling_next", retry(false, 0, 0));
            next["parentId"] = json!("container");
            next["data"]["containerId"] = json!("container");
            nodes.push(next);
            edges.push(("sibling", "sibling_next"));
        }
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "result", "variableSelector": ["container", "result"]}
        ]}}));
    } else {
        nodes[0]["data"]["inputVariables"] =
            json!([{"name": "items", "valueType": "array[string]"}]);
        nodes.push(
            json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
                "iteratorSelector": ["start", "items"],
                "collectSelector": ["worker", "output"],
                "errorStrategy": "continue",
                "maxIterations": 10
            }}}),
        );
        edges.push(("container", "worker"));
        if with_region_sibling {
            let mut sibling = agent("sibling", retry(false, 0, 0));
            sibling["parentId"] = json!("container");
            nodes.push(sibling);
            edges.push(("container", "sibling"));
            let mut next = agent("sibling_next", retry(false, 0, 0));
            next["parentId"] = json!("container");
            nodes.push(next);
            edges.push(("sibling", "sibling_next"));
        }
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "collected", "variableSelector": ["container", "output"]}
        ]}}));
    }
    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

/// Starts a `foreach` harness with the provided string items.
fn start_foreach(graph_json: &str, items: &[&str]) -> Harness {
    let h = Harness::pending(graph_json);
    h.repository()
        .update_run_input(
            &h.run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(items))]),
            35,
        )
        .unwrap();
    h.engine.start(&h.run_id).unwrap();
    h
}

/// V09, V12, V14: real loopback HTTP MCP endpoints (`/mcp/{token}`, `/mcp/verdict/{token}`,
/// `/mcp/handoff/{token}`) isolate tools across endpoints, rotate all three per-attempt tokens on
/// same-`nodeRunId` continuation, and reject stale turn-1 tokens with `stale_attempt` without
/// overwriting turn-2 verdict or handoff.
#[test]
fn scoped_http_mcp_endpoints_isolate_rotate_and_reject_stale_tokens() {
    let store = Arc::new(AgentSignalStore::new());
    let server = CompletionMcpServer::start(store.clone()).unwrap();

    // Turn 1 on scoped attempt `nr-scoped-1`: issue all three per-attempt tokens via their instructions.
    let extract_uuid = |block: ContentBlock| -> String {
        let ContentBlock::Text(text) = block else {
            panic!("expected text instruction");
        };
        text.text
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .find(|part| uuid::Uuid::parse_str(part).is_ok())
            .expect("uuid token in instruction")
            .to_string()
    };
    let sig_t1 = store.issue("nr-scoped-1", "turn-1");
    let verdict_h1 = store
        .task_verdicts
        .begin("nr-scoped-1", "turn-1", || Ok(true))
        .unwrap()
        .unwrap();
    let verdict_t1 = extract_uuid(verdict_h1.instruction("checks pass".into())());
    let handoff_h1 =
        store
            .handoffs
            .begin("run-1", "nr-scoped-1", "turn-1", WorkflowRunLocale::EnUs);
    let handoff_t1 = extract_uuid(handoff_h1.instruction()());

    // Cross-endpoint isolation: calling a tool on the wrong endpoint fails with unknown tool.
    let (_, wrong_ep) = post_mcp(
        &server.endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "ora_report_task_verdict", "arguments": { "attemptToken": verdict_t1, "passed": true, "reason": "ok" } }
        }),
    );
    assert_eq!(wrong_ep["error"]["code"], json!(-32602));
    let (_, wrong_ep_verdict) = post_mcp(
        &server.verdict_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 101, "method": "tools/call",
            "params": { "name": COMPLETION_TOOL, "arguments": { "attemptToken": sig_t1 } }
        }),
    );
    assert_eq!(wrong_ep_verdict["error"]["code"], json!(-32602));
    let (_, wrong_ep_handoff) = post_mcp(
        &server.handoff_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 102, "method": "tools/call",
            "params": { "name": "ora_report_task_verdict", "arguments": { "attemptToken": verdict_t1, "passed": true, "reason": "ok" } }
        }),
    );
    assert_eq!(wrong_ep_handoff["error"]["code"], json!(-32602));

    // Turn 1 valid calls over real loopback HTTP succeed on each dedicated endpoint.
    let (s1, r1) = post_mcp(
        &server.endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": COMPLETION_TOOL, "arguments": { "attemptToken": sig_t1 } }
        }),
    );
    assert_eq!(s1, 200);
    assert_eq!(r1["result"]["isError"], json!(false));

    let (s2, r2) = post_mcp(
        &server.verdict_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "ora_report_task_verdict",
                "arguments": {
                    "attemptToken": verdict_t1,
                    "passed": false,
                    "reason": "tests missing",
                    "unmetCriteria": ["checks pass"]
                }
            }
        }),
    );
    assert_eq!(s2, 200);
    assert_eq!(r2["result"]["isError"], json!(false));

    let (s3, r3) = post_mcp(
        &server.handoff_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": HANDOFF_TOOL,
                "arguments": {
                    "attemptToken": handoff_t1,
                    "decisions": "turn-1 draft",
                    "verified": "initial check",
                    "deadEnds": "none",
                    "assumptions": "none"
                }
            }
        }),
    );
    assert_eq!(s3, 200);
    assert_eq!(r3["result"]["isError"], json!(false));

    // Continuation turn 2 on the SAME `nodeRunId`: revoke turn-1 handles & signal, then issue fresh tokens.
    drop(verdict_h1);
    drop(handoff_h1);
    store.revoke_attempt("nr-scoped-1", "turn-1");
    let sig_t2 = store.issue("nr-scoped-1", "turn-2");
    let verdict_h2 = store
        .task_verdicts
        .begin("nr-scoped-1", "turn-2", || Ok(true))
        .unwrap()
        .unwrap();
    let verdict_t2 = extract_uuid(verdict_h2.instruction("checks pass".into())());
    let handoff_h2 =
        store
            .handoffs
            .begin("run-1", "nr-scoped-1", "turn-2", WorkflowRunLocale::EnUs);
    let handoff_t2 = extract_uuid(handoff_h2.instruction()());

    // Turn 2 submits passed verdict + final handoff + completion signal.
    let (_, r2_sig) = post_mcp(
        &server.endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": COMPLETION_TOOL, "arguments": { "attemptToken": sig_t2 } }
        }),
    );
    assert_eq!(r2_sig["result"]["isError"], json!(false));
    let (_, r2_verdict) = post_mcp(
        &server.verdict_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {
                "name": "ora_report_task_verdict",
                "arguments": {
                    "attemptToken": verdict_t2,
                    "passed": true,
                    "reason": "all checks passed"
                }
            }
        }),
    );
    assert_eq!(r2_verdict["result"]["isError"], json!(false));
    let (_, r2_handoff) = post_mcp(
        &server.handoff_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": HANDOFF_TOOL,
                "arguments": {
                    "attemptToken": handoff_t2,
                    "decisions": "turn-2 final",
                    "verified": "all checks verified",
                    "deadEnds": "none",
                    "assumptions": "none"
                }
            }
        }),
    );
    assert_eq!(r2_handoff["result"]["isError"], json!(false));
    // Resubmitting within the same turn replaces the earlier handoff.
    let (_, resubmitted) = post_mcp(
        &server.handoff_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {
                "name": HANDOFF_TOOL,
                "arguments": {
                    "attemptToken": handoff_t2,
                    "decisions": "turn-2 resubmitted",
                    "verified": "all checks verified",
                    "deadEnds": "none",
                    "assumptions": "none"
                }
            }
        }),
    );
    assert_eq!(resubmitted["result"]["isError"], json!(false));

    // Late stale turn-1 calls on all three endpoints are rejected and never overwrite turn 2.
    let (_, stale_sig) = post_mcp(
        &server.endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": COMPLETION_TOOL, "arguments": { "attemptToken": sig_t1 } }
        }),
    );
    assert_eq!(stale_sig["result"]["isError"], json!(true));
    assert_eq!(
        stale_sig["result"]["content"][0]["text"],
        json!("stale_attempt")
    );

    let (_, stale_verdict) = post_mcp(
        &server.verdict_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": {
                "name": "ora_report_task_verdict",
                "arguments": {
                    "attemptToken": verdict_t1,
                    "passed": false,
                    "reason": "stale overwrite attempt",
                    "unmetCriteria": ["stale"]
                }
            }
        }),
    );
    assert_eq!(stale_verdict["result"]["isError"], json!(true));
    assert_eq!(
        stale_verdict["result"]["content"][0]["text"],
        json!("stale_attempt")
    );

    let (_, stale_handoff) = post_mcp(
        &server.handoff_endpoint(),
        &json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": {
                "name": HANDOFF_TOOL,
                "arguments": {
                    "attemptToken": handoff_t1,
                    "decisions": "stale handoff",
                    "verified": "stale",
                    "deadEnds": "none",
                    "assumptions": "none"
                }
            }
        }),
    );
    assert_eq!(stale_handoff["result"]["isError"], json!(true));
    assert_eq!(
        stale_handoff["result"]["content"][0]["text"],
        json!("stale_attempt")
    );

    // Turn 2's verdict and handoff remain intact.
    let final_verdict = verdict_h2.seal().expect("turn 2 verdict kept");
    assert!(final_verdict.passed);
    assert_eq!(final_verdict.reason, "all checks passed");
    let final_handoff = handoff_h2.seal().expect("turn 2 handoff kept");
    assert!(
        final_handoff.text.contains("turn-2 resubmitted"),
        "expected turn-2 handoff text, got {}",
        final_handoff.text
    );
}

/// V09, V10: in both `foreach` and `while`, `prepare_completion` accepts a passed verdict with
/// matching declared files, fails closed with `task_verdict_expired` when a declared file changes
/// or is deleted, fails with `task_verdict_missing` when absent, and refuses to lift
/// `task_verdict_failed` via `CompletionApproval::CONFIRM`.
#[test]
fn scoped_interactive_verdict_file_expiry_and_initial_confirmation_boundaries() {
    for is_while in [false, true] {
        let raw = scoped_graph(is_while, Some("report.md"), None, false, false);
        let h = if is_while {
            Harness::start(&raw)
        } else {
            start_foreach(&raw, &["item-1"])
        };
        let repo = h.repository();
        let worker = h.running("worker");
        let sess_id = if is_while {
            "sess-v10-while"
        } else {
            "sess-v10-foreach"
        };
        bind_session(&h, &worker.id, sess_id);

        let sessions_root = h.temp.path().join("sessions");
        let baselines_root = h.temp.path().join("baselines");
        let worktree_root = init_git_workspace(&h.temp);
        std::fs::create_dir_all(&baselines_root).unwrap();
        write_turn_history(&sessions_root, sess_id, "deliverable ready");
        let file_path = worktree_root.join("report.md");
        std::fs::write(&file_path, "v1 content").unwrap();
        let file_digest = ora_utils::hash::sha256_hex(b"v1 content");
        let output_digest = format!(
            "sha256:{}",
            ora_utils::hash::sha256_hex(b"deliverable ready")
        );

        let build_payload = |turn_origin: TurnOrigin, verdict: Option<Value>| {
            let snapshot = CompletionSnapshot {
                user_seq: Some(0),
                turn_key: Some(TurnKey {
                    user_seq: 0,
                    ended_seq: 2,
                }),
                stop_reason: Some("end_turn".to_string()),
                turn_origin: Some(turn_origin),
                stop_cause: None,
                park_kind: None,
                blockers: Vec::new(),
                warnings: Vec::new(),
                output_digest: Some(output_digest.clone()),
                provisional: false,
            };
            let mut payload = completion_payload_with_meta(
                &snapshot,
                &CompletionMeta {
                    policy: CompletionPolicy::Agent,
                    agent_signal: Some(AgentSignal {
                        signal_id: "sig-1".to_string(),
                        requested_at: 190,
                        turn_key: TurnKey {
                            user_seq: 0,
                            ended_seq: 2,
                        },
                    }),
                    confirmation: Some(CompletionConfirmation {
                        by: ConfirmationBy::Human,
                        at: 195,
                    }),
                    auto_accept: false,
                },
            );
            payload["completion"]["taskVerdict"] = verdict.unwrap_or(Value::Null);
            payload
        };

        let passed_verdict = json!({
            "status": "passed",
            "criteriaSnapshot": "checks pass",
            "reason": "verified",
            "unmetCriteria": [],
            "evaluatedAt": 195,
            "turnKey": { "userSeq": 0, "endedSeq": 2 },
            "outputDigest": output_digest,
            "declaredFiles": [["report.md", file_digest]]
        });

        // 1. Passed verdict + unchanged declared file -> accepted.
        repo.park_node_run(
            &worker.id,
            &build_payload(TurnOrigin::Human, Some(passed_verdict.clone())),
            200,
        )
        .unwrap();
        let ok = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .expect("passed verdict with matching declared file must succeed");
        assert_eq!(ok.output.as_deref(), Some("deliverable ready"));

        // 2. Declared file modified on disk -> `task_verdict_expired`.
        std::fs::write(&file_path, "mutated after verdict").unwrap();
        let err_modified = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = err_modified.public_error() else {
            panic!(
                "expected WorkflowNodeIncomplete, got {:?}",
                err_modified.public_error()
            );
        };
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired),
            "expected task_verdict_expired, got {:?}",
            params.blockers
        );

        // 3. Declared file deleted -> fail-closed `task_verdict_expired`.
        std::fs::remove_file(&file_path).unwrap();
        let err_deleted = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = err_deleted.public_error() else {
            panic!(
                "expected WorkflowNodeIncomplete, got {:?}",
                err_deleted.public_error()
            );
        };
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictExpired),
            "expected task_verdict_expired on missing file, got {:?}",
            params.blockers
        );
        std::fs::write(&file_path, "v1 content").unwrap();

        // 4. Failed verdict on opening turn: `CompletionApproval::CONFIRM` cannot lift it.
        let failed_verdict = json!({
            "status": "failed",
            "criteriaSnapshot": "checks pass",
            "reason": "still failing",
            "unmetCriteria": ["checks pass"],
            "evaluatedAt": 195,
            "turnKey": { "userSeq": 0, "endedSeq": 2 },
            "outputDigest": output_digest,
            "declaredFiles": [["report.md", file_digest]]
        });
        assert!(
            repo.repair_node_payload(
                &worker.id,
                &build_payload(TurnOrigin::Workflow, Some(failed_verdict)),
                210,
            )
            .unwrap()
        );
        let err_confirm = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::CONFIRM,
        )
        .unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = err_confirm.public_error() else {
            panic!(
                "expected WorkflowNodeIncomplete, got {:?}",
                err_confirm.public_error()
            );
        };
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictFailed),
            "initial confirmation must not lift task_verdict_failed: {:?}",
            params.blockers
        );

        // 5. Missing verdict -> `task_verdict_missing`.
        assert!(
            repo.repair_node_payload(&worker.id, &build_payload(TurnOrigin::Human, None), 220)
                .unwrap()
        );
        let err_missing = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = err_missing.public_error() else {
            panic!(
                "expected WorkflowNodeIncomplete, got {:?}",
                err_missing.public_error()
            );
        };
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictMissing),
            "expected task_verdict_missing, got {:?}",
            params.blockers
        );
    }
}

/// V11: deferred attention (`ParkAttention::Defer`) for a rejected `task_verdict_failed` park
/// publishes one identity-only `AttentionRequired` (`NodeTaskBlocked`) carrying exact `nodeRunId`
/// without leaking report text on a valid `Pending` park, and publishing the deferred attention is
/// a silent no-op once sibling failure cancels the park. `autoAcceptAgentCompletion` is not enabled
/// in this fixture; the real auto-accept rejection callback remains an open gap for V11.
#[test]
fn scoped_deferred_attention_announces_once_and_stays_silent_when_invalidated() {
    let raw = scoped_graph(false, None, None, false, true);
    let h = start_foreach(&raw, &["a"]);
    let worker = h.running("worker");
    let sibling = h.running("sibling");
    bind_session(&h, &worker.id, "sess-v11-foreach");

    let (transitions, recording) = attention_transitions(&h.pool);
    let park_payload = json!({
        "completion": {
            "turnKey": { "userSeq": 1, "endedSeq": 2 },
            "blockers": [{ "kind": "task_verdict_failed" }],
            "taskVerdict": {
                "status": "failed",
                "reason": "secret private verdict text",
                "unmetCriteria": ["secret criterion"]
            }
        }
    });
    let deferred = transitions
        .park_node_run(&h.run_id, &worker.id, &park_payload, ParkAttention::Defer)
        .unwrap()
        .deferred
        .expect("deferred attention recorded");

    // Valid park -> publishes exactly one identity-only fact.
    assert!(transitions.publish_deferred_attention(&deferred).unwrap());
    let expected = AttentionFact {
        key: format!("node:{}:task_blocked:turn2", worker.id),
        target: AttentionTarget::WorkflowNode {
            run_id: h.run_id.to_string(),
            node_id: "worker".to_string(),
            node_run_id: Some(worker.id.to_string()),
        },
        kind: AttentionKind::NodeTaskBlocked,
    };
    assert_eq!(recording.published.lock().unwrap().as_slice(), &[expected]);

    // Sibling fails -> cancels worker's Pending row; deferred attention for a cancelled park stays silent.
    h.engine
        .fail_node(
            &h.run_id,
            &sibling.id,
            NodeFailure::new(NodeFailureKind::Session, "boom"),
        )
        .unwrap();
    assert_eq!(
        h.repository()
            .find_node_run_by_id(&worker.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Cancelled
    );
    assert!(!transitions.publish_deferred_attention(&deferred).unwrap());
    assert_eq!(recording.published.lock().unwrap().len(), 1);
}

/// V11: a real `autoAcceptAgentCompletion` rejection driven through production
/// `settle_ended_workflow_turn` + `WorkflowRuns::auto_complete_node` keeps the scoped node in the
/// same `Pending` park and publishes exactly one identity-only `AttentionRequired` fact; when the
/// sibling has already cancelled the park, auto-accept publishes nothing and the committed
/// `Cancelled` state/evidence is preserved.
#[test]
fn scoped_auto_accept_real_rejection_announces_once_and_stays_silent_when_invalidated() {
    run_test(async {
        use tempfile::TempDir;

        let bind_backend_session = |pool: &RepositoryPool,
                                    run_id: &WorkflowRunId,
                                    node_run_id: &WorkflowNodeRunId,
                                    id: &str| {
            let repo = ora_db::SqliteWorkflowRunEngineRepository::new(pool.clone());
            let workspace_id = repo
                .find_execution_context(run_id)
                .unwrap()
                .unwrap()
                .workspace
                .id;
            let caps = SessionHostCapabilities::WorkflowCompletion
                .union(SessionHostCapabilities::WorkflowTaskVerdict)
                .union(SessionHostCapabilities::WorkflowHandoff);
            SqliteSessionRepository::new(pool.clone())
                .create_session(Session {
                    id: SessionId::new(id),
                    workspace_id,
                    agent_ref: AgentRef::parse("claude").unwrap(),
                    agent_session_id: id.to_owned(),
                    title: None,
                    status: SessionStatus::Running,
                    history_state: HistoryState::Writable,
                    mcp_selection: SessionMcpSelection::Automatic,
                    host_capabilities: caps,
                    lineage: None,
                    entry_id: None,
                    edited_from_id: None,
                    branch_number: None,
                    edit_accepted: None,
                    manual_title: None,
                    audit_fields: AuditFields::new(100, 100, false),
                })
                .unwrap();
            repo.bind_node_run_session(node_run_id, &SessionId::new(id), 100)
                .unwrap();
        };

        let prepare_failed_turn = |signals: &Arc<AgentSignalStore>,
                                   worker_id: &WorkflowNodeRunId,
                                   workspace_root: &Path|
         -> InteractiveVerdictPark {
            let server = CompletionMcpServer::start(signals.clone()).unwrap();
            let sig_token = signals.issue(worker_id.as_ref(), "attempt-1");
            let (_, sig_resp) = post_mcp(
                &server.endpoint(),
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": COMPLETION_TOOL, "arguments": { "attemptToken": sig_token } }
                }),
            );
            assert_eq!(sig_resp["result"]["isError"], json!(false));
            let verdict_handle = signals
                .task_verdicts
                .begin(worker_id.as_ref(), "attempt-1", || Ok(true))
                .unwrap()
                .unwrap();
            let verdict_token =
                extract_attempt_token(verdict_handle.instruction("checks pass".into())());
            let (_, verdict_resp) = post_mcp(
                &server.verdict_endpoint(),
                &json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {
                        "name": "ora_report_task_verdict",
                        "arguments": {
                            "attemptToken": verdict_token,
                            "passed": false,
                            "reason": "secret private verdict text",
                            "unmetCriteria": ["secret criterion"]
                        }
                    }
                }),
            );
            assert_eq!(verdict_resp["result"]["isError"], json!(false));
            let failed_verdict = verdict_handle.seal().expect("failed verdict");
            InteractiveVerdictPark {
                criteria: "checks pass".to_string(),
                verdict: Some(failed_verdict),
                workspace_root: Some(workspace_root.to_path_buf()),
                evaluated_at: 195,
            }
        };

        for is_while in [false, true] {
            let temp = TempDir::new().unwrap();
            let worktree = init_git_workspace(&temp);
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let pool = runs.pool_for_test();
            let mut graph_doc: Value =
                serde_json::from_str(&scoped_graph(is_while, None, None, false, false)).unwrap();
            let worker_node = graph_doc["nodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|node| node["id"] == "worker")
                .unwrap();
            worker_node["data"]["agentConfig"]["autoAcceptAgentCompletion"] = json!(true);
            let raw = graph_doc.to_string();
            let seeded = seeded_workflow(&temp, &pool, &raw);
            let created = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    allow_agent_switch: None,
                    preferred_agent: None,
                    inject_last_failure: None,
                })
                .unwrap();
            let run_id = WorkflowRunId::new(&created.run.id);
            let repo = ora_db::SqliteWorkflowRunEngineRepository::new(pool.clone());
            if !is_while {
                repo.update_run_input(
                    &run_id,
                    Some("kickoff".into()),
                    BTreeMap::from([("items".into(), json!(["a"]))]),
                    35,
                )
                .unwrap();
            }
            let engine =
                WorkflowRunEngine::new(repo.clone(), NoopExecutor, SeqGen::default(), ClockAt(40));
            engine.start(&run_id).unwrap();
            let worker = repo
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "worker")
                .expect("worker");
            let sess_id = format!(
                "sess-v11-auto-{}",
                if is_while { "while" } else { "foreach" }
            );
            bind_backend_session(&pool, &run_id, &worker.id, &sess_id);
            let sessions_root = temp.path().join("sessions");
            let baselines_root = sessions_root.join("node-baselines");
            write_turn_history(&sessions_root, &sess_id, "raw answer");

            let signals = runs.agent_signals();
            let verdict_park = prepare_failed_turn(&signals, &worker.id, &worktree);
            let (transitions, recording) = attention_transitions(&pool);
            settle_ended_workflow_turn(
                &pool,
                &sessions_root,
                &baselines_root,
                &transitions,
                &worker.id,
                None,
                CompletionPolicy::Agent,
                /*auto_accept*/ true,
                Some(signals.clone()),
                Some("attempt-1".to_string()),
                None,
                Some(verdict_park),
                Some(Arc::downgrade(&runs)),
                None,
                None,
            )
            .await
            .unwrap();

            // The spawned production auto-accept claims, is rejected by `task_verdict_failed`,
            // and leaves the node waiting; the deferred fact is announced exactly once.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while recording.published.lock().unwrap().is_empty()
                && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let expected = AttentionFact {
                key: format!("node:{}:task_blocked:turn2", worker.id),
                target: AttentionTarget::WorkflowNode {
                    run_id: run_id.to_string(),
                    node_id: "worker".to_string(),
                    node_run_id: Some(worker.id.to_string()),
                },
                kind: AttentionKind::NodeTaskBlocked,
            };
            assert_eq!(recording.published.lock().unwrap().as_slice(), &[expected]);
            let parked = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
            let payload = parked.payload.as_deref().unwrap();
            assert!(
                payload.contains("task_verdict_failed"),
                "payload: {payload}"
            );
            assert!(
                payload.contains("secret private verdict text"),
                "parked snapshot keeps the stored verdict: {payload}"
            );
            let published = recording.published.lock().unwrap();
            assert!(
                !serde_json::to_string(&*published)
                    .unwrap()
                    .contains("secret"),
                "attention fact must stay identity-only"
            );
        }

        // Invalidated park: the sibling fails before the auto-accept turn parks, so the park is
        // compensated to Cancelled and the production auto-accept path publishes no attention.
        let temp = TempDir::new().unwrap();
        let worktree = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let pool = runs.pool_for_test();
        let mut graph_doc: Value =
            serde_json::from_str(&scoped_graph(false, None, None, false, true)).unwrap();
        let worker_node = graph_doc["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|node| node["id"] == "worker")
            .unwrap();
        worker_node["data"]["agentConfig"]["autoAcceptAgentCompletion"] = json!(true);
        let raw = graph_doc.to_string();
        let seeded = seeded_workflow(&temp, &pool, &raw);
        let created = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap();
        let run_id = WorkflowRunId::new(&created.run.id);
        let repo = ora_db::SqliteWorkflowRunEngineRepository::new(pool.clone());
        repo.update_run_input(
            &run_id,
            Some("kickoff".into()),
            BTreeMap::from([("items".into(), json!(["a"]))]),
            35,
        )
        .unwrap();
        let engine =
            WorkflowRunEngine::new(repo.clone(), NoopExecutor, SeqGen::default(), ClockAt(40));
        engine.start(&run_id).unwrap();
        let rows = repo.list_node_runs(&run_id).unwrap();
        let worker = rows
            .iter()
            .find(|row| row.node_id == "worker")
            .unwrap()
            .clone();
        let sibling = rows
            .iter()
            .find(|row| row.node_id == "sibling")
            .unwrap()
            .clone();
        let sess_id = "sess-v11-auto-invalidated";
        bind_backend_session(&pool, &run_id, &worker.id, sess_id);
        let sessions_root = temp.path().join("sessions");
        let baselines_root = sessions_root.join("node-baselines");
        write_turn_history(&sessions_root, sess_id, "raw answer");
        let signals = runs.agent_signals();
        let verdict_park = prepare_failed_turn(&signals, &worker.id, &worktree);
        engine
            .fail_node(
                &run_id,
                &sibling.id,
                NodeFailure::new(NodeFailureKind::Session, "sibling boom"),
            )
            .unwrap();
        let (transitions, recording) = attention_transitions(&pool);
        settle_ended_workflow_turn(
            &pool,
            &sessions_root,
            &baselines_root,
            &transitions,
            &worker.id,
            None,
            CompletionPolicy::Agent,
            /*auto_accept*/ true,
            Some(signals.clone()),
            Some("attempt-1".to_string()),
            None,
            Some(verdict_park),
            Some(Arc::downgrade(&runs)),
            None,
            None,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            recording.published.lock().unwrap().is_empty(),
            "invalidated park must not publish attention"
        );
        let cancelled = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
        assert_eq!(cancelled.status, WorkflowNodeStatus::Cancelled);
        assert!(
            cancelled
                .payload
                .as_deref()
                .unwrap()
                .contains("task_verdict_failed"),
            "cancelled park keeps its evidence snapshot"
        );
    });
}

/// V13: explicit `force` in both `foreach` and `while` records overridden blockers (`structured_invalid`
/// + `task_verdict_failed`), preserves raw output with `structured_output: None`, and advances the
/// scoped downstream cleanly.
#[test]
fn scoped_interactive_force_audits_blockers_preserves_raw_output_and_advances_downstream() {
    let schema = json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"]
    });
    for is_while in [false, true] {
        let raw = scoped_graph(is_while, None, Some(schema.clone()), false, false);
        let h = if is_while {
            Harness::start(&raw)
        } else {
            start_foreach(&raw, &["item-1"])
        };
        let repo = h.repository();
        let worker = h.running("worker");
        let sess_id = if is_while {
            "sess-v13-while"
        } else {
            "sess-v13-foreach"
        };
        bind_session(&h, &worker.id, sess_id);

        let sessions_root = h.temp.path().join("sessions");
        let baselines_root = h.temp.path().join("baselines");
        let worktree_root = init_git_workspace(&h.temp);
        std::fs::create_dir_all(&baselines_root).unwrap();
        write_turn_history(&sessions_root, sess_id, "raw non-json answer");
        let output_digest = format!(
            "sha256:{}",
            ora_utils::hash::sha256_hex(b"raw non-json answer")
        );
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
            output_digest: Some(output_digest.clone()),
            provisional: false,
        };
        let mut payload = completion_payload_with_meta(
            &snapshot,
            &CompletionMeta {
                policy: CompletionPolicy::Agent,
                agent_signal: Some(AgentSignal {
                    signal_id: "sig-force".to_string(),
                    requested_at: 190,
                    turn_key: TurnKey {
                        user_seq: 0,
                        ended_seq: 2,
                    },
                }),
                confirmation: Some(CompletionConfirmation {
                    by: ConfirmationBy::Human,
                    at: 195,
                }),
                auto_accept: false,
            },
        );
        payload["completion"]["taskVerdict"] = json!({
            "status": "failed",
            "criteriaSnapshot": "checks pass",
            "reason": "bad json and criteria failed",
            "unmetCriteria": ["checks pass"],
            "evaluatedAt": 195,
            "turnKey": { "userSeq": 0, "endedSeq": 2 },
            "outputDigest": output_digest,
            "declaredFiles": []
        });
        repo.park_node_run(&worker.id, &payload, 200).unwrap();

        // Non-force is rejected with both structured_invalid and task_verdict_failed.
        let err = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::PLAIN,
        )
        .unwrap_err();
        let PublicError::WorkflowNodeIncomplete(params) = err.public_error() else {
            panic!(
                "expected WorkflowNodeIncomplete, got {:?}",
                err.public_error()
            );
        };
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::StructuredInvalid)
        );
        assert!(
            params
                .blockers
                .iter()
                .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictFailed)
        );

        // Explicit FORCE succeeds, preserves raw output, omits structured_output, and audits overrides.
        let prepared = prepare_completion(
            &h.pool,
            &sessions_root,
            &baselines_root,
            &worktree_root,
            &h.run_id,
            ("worker", &worker.id),
            CompletionApproval::FORCE,
        )
        .expect("explicit interactive force must accept structured_invalid + verdict_failed");
        assert_eq!(prepared.output.as_deref(), Some("raw non-json answer"));
        assert!(prepared.structured_output.is_none());
        let audit = prepared.payload_patch.expect("force audit patch");
        let overridden: Vec<&str> = audit["completion_forced"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|blocker| blocker["kind"].as_str())
            .collect();
        assert!(overridden.contains(&"structured_invalid"));
        assert!(overridden.contains(&"task_verdict_failed"));

        // Committing the forced completion advances the scoped container and downstream `out`.
        h.engine
            .complete_node_with_payload_patch(
                &h.run_id,
                &worker.id,
                prepared.output,
                prepared.structured_output,
                None,
                vec![],
                Some(audit),
            )
            .unwrap();
        let committed = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
        let payload: Value = serde_json::from_str(committed.payload.as_deref().unwrap()).unwrap();
        let persisted: Vec<&str> = payload["completion_forced"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|blocker| blocker["kind"].as_str())
            .collect();
        assert!(persisted.contains(&"structured_invalid"));
        assert!(persisted.contains(&"task_verdict_failed"));
        let run = current_run(&h);
        assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        if is_while {
            assert_eq!(
                run.output.as_deref(),
                Some(r#"{"result":"raw non-json answer"}"#)
            );
        } else {
            assert_eq!(
                run.output.as_deref(),
                Some(r#"{"collected":["raw non-json answer"]}"#)
            );
        }
    }
}

/// V18, V21: outer independent branches and `while` same-round independent siblings remain
/// executable while a scoped interactive node is parked, whereas `foreach` holds its wave boundary
/// (no next item dispatched) both live and across boot sweep.
#[test]
fn scoped_interactive_wave_boundaries_and_boot_recovery_preserve_independent_branches() {
    // 1. while: outer_peer and same-round sibling complete independently while worker stays Pending.
    let hw = Harness::start(&scoped_graph(true, None, None, true, true));
    let repow = hw.repository();
    let w_worker = hw.running("worker");
    let w_sibling = hw.running("sibling");
    let w_outer = hw.running("outer_peer");
    bind_session(&hw, &w_worker.id, "sess-v18-while");
    let snap = completion_payload_with_meta(
        &CompletionSnapshot {
            user_seq: Some(1),
            turn_key: Some(TurnKey {
                user_seq: 1,
                ended_seq: 2,
            }),
            stop_reason: Some("end_turn".to_string()),
            turn_origin: Some(TurnOrigin::Human),
            stop_cause: None,
            park_kind: None,
            blockers: Vec::new(),
            warnings: Vec::new(),
            output_digest: Some("d1".to_string()),
            provisional: false,
        },
        &CompletionMeta {
            policy: CompletionPolicy::Agent,
            ..CompletionMeta::default()
        },
    );
    repow.park_node_run(&w_worker.id, &snap, 110).unwrap();

    hw.engine
        .complete_node(
            &hw.run_id,
            &w_outer.id,
            Some("outer-ok".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    hw.engine
        .complete_node(
            &hw.run_id,
            &w_sibling.id,
            Some("sib-ok".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    // Both successors became ready only after the park, so these rows prove new dispatches.
    let next = [hw.running("outer_next"), hw.running("sibling_next")];
    assert_eq!(next[1].scope_id, w_worker.scope_id);
    for row in &next {
        hw.complete(&row.id, "next-ok", 120);
    }
    // With no executing sibling left, a boot sweep must keep the loop round and its wait.
    sweep_one_run(&repow, &hw.run_id, 200).unwrap();
    assert_eq!(current_run(&hw).status, WorkflowRunStatus::Running);
    assert_eq!(
        repow
            .find_node_run_by_id(&w_worker.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );

    // 2. foreach: outer_peer completes and boot sweep preserves item-0 Pending without advancing item 1.
    let hf = start_foreach(&scoped_graph(false, None, None, true, true), &["a", "b"]);
    let repof = hf.repository();
    let f_worker = hf.running("worker");
    let f_outer = hf.running("outer_peer");
    bind_session(&hf, &f_worker.id, "sess-v21-foreach");
    repof.park_node_run(&f_worker.id, &snap, 110).unwrap();
    // Crash after both peers succeeded but before their successors were dispatched.
    let db = rusqlite::Connection::open(hf.temp.path().join("repository.sqlite3")).unwrap();
    for id in [&f_outer.id, &hf.running("sibling").id] {
        db.execute(
            "UPDATE workflow_node_runs SET status = 2, output = 'ok', finished_at = 115 WHERE id = ?1",
            [id.as_ref()],
        )
        .unwrap();
    }

    sweep_one_run(&repof, &hf.run_id, 200).unwrap();
    let engine = Arc::new(ora_application::WorkflowRunEngine::new(
        hf.repository(),
        super::retry_tests::DispatchLog::default(),
        ora_application::UuidWorkflowNodeRunIdGenerator::new(),
        crate::clock::SystemClock,
    ));
    super::engine::reconcile_running_workflow_runs(
        &engine,
        &super::test_fixture::locks().0,
        &hf.pool,
    );
    // The outer branch resumes, while the parked item holds back its own ready successor.
    hf.running("outer_next");
    assert!(hf.rows_of("sibling_next").is_empty());
    assert_eq!(current_run(&hf).status, WorkflowRunStatus::Running);
    assert_eq!(
        repof
            .find_node_run_by_id(&f_worker.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );
    assert!(
        !repof
            .list_node_runs(&hf.run_id)
            .unwrap()
            .iter()
            .any(|node| node.iteration == Some(1)),
        "foreach must hold its wave boundary across boot sweep while item 0 is Pending"
    );
}

/// Builds a v9 scoped interactive graph with both `failureBlock` and `handoff: true`, collecting
/// `worker.handoff` into the container output (`foreach` collect / `while` outputs).
fn handoff_scoped_graph(is_while: bool, until_value: &str) -> String {
    let mut worker = agent("worker", retry(false, 0, 0));
    worker["parentId"] = json!("container");
    worker["data"]["agentConfig"]["schemaVersion"] = json!(9);
    worker["data"]["agentConfig"]["interactive"] = json!(true);
    worker["data"]["agentConfig"]["completionSignal"] = json!("agent");
    worker["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    worker["data"]["agentConfig"]["handoff"] = json!(true);

    let mut nodes = vec![json!({"id": "start", "data": {"kind": "start"}})];
    let mut edges = vec![("start", "container"), ("container", "out")];

    if is_while {
        worker["data"]["containerId"] = json!("container");
        nodes.push(json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
            "maxIterations": 2,
            "maxIterationsBehavior": "fail",
            "variables": [{
                "name": "draft",
                "valueType": "string",
                "initial": {"kind": "constant", "value": "seed"},
                "feedback": ["worker", "output"]
            }],
            "until": {"logic": "and", "conditions": [
                {"variableSelector": ["worker", "output"], "operator": "equals", "value": until_value}
            ]},
            "outputs": [{"name": "result", "variableSelector": ["worker", "handoff"]}]
        }}}));
        nodes.push(json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}));
        edges.push(("entry", "worker"));
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "result", "variableSelector": ["container", "result"]}
        ]}}));
    } else {
        nodes[0]["data"]["inputVariables"] =
            json!([{"name": "items", "valueType": "array[string]"}]);
        nodes.push(
            json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
                "iteratorSelector": ["start", "items"],
                "collectSelector": ["worker", "handoff"],
                "errorStrategy": "continue",
                "maxIterations": 10
            }}}),
        );
        edges.push(("container", "worker"));
        nodes.push(worker);
        nodes.push(json!({"id": "out", "data": {"kind": "output", "outputs": [
            {"name": "collected", "variableSelector": ["container", "output"]}
        ]}}));
    }
    let mut doc: Value = serde_json::from_str(&graph(nodes, &edges)).unwrap();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

/// Extracts the UUID attempt token from an instruction text block.
fn extract_attempt_token(block: ContentBlock) -> String {
    let ContentBlock::Text(text) = block else {
        panic!("expected text instruction");
    };
    text.text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|part| uuid::Uuid::parse_str(part).is_ok())
        .expect("uuid token in instruction")
        .to_string()
}

/// Reads the persisted `worker.handoff` variable from the node's owning scope: the run pool for
/// root-scoped `foreach` attempts, or the round scope state for `while` attempts.
fn owner_scope_handoff(h: &Harness, worker: &WorkflowNodeRun) -> Option<Value> {
    let scope_id = worker.scope_id.as_ref();
    if scope_id.starts_with("root:") {
        let run = current_run(h);
        let payload: Value = serde_json::from_str(run.payload.as_deref()?).ok()?;
        payload["variablePool"]["values"]["worker.handoff"]
            .as_str()
            .map(|value| json!(value))
    } else {
        let detail = SqliteWorkflowRunRepository::new(h.pool.clone())
            .get_run_detail(&h.run_id)
            .ok()??;
        let scope = detail
            .scopes
            .into_iter()
            .find(|scope| scope.id.as_ref() == scope_id)?;
        let state: Value = serde_json::from_str(&scope.state).ok()?;
        state["variablePool"]["values"]["worker.handoff"]
            .as_str()
            .map(|value| json!(value))
    }
}

/// V14: in both `foreach` and `while`, an interactive Agent with `failureBlock` + `handoff: true`
/// coexists; the handoff is sealed per turn (turn-1 token goes stale, turn-2 wins) and is committed
/// to the owning scope only on legal completion or explicit `force` (never while waiting/blocked),
/// isolating each item/round and propagating through the container output.
#[test]
fn scoped_interactive_failure_block_and_handoff_commit_per_turn_to_owning_scope() {
    for is_while in [false, true] {
        for force in [false, true] {
            let raw = handoff_scoped_graph(is_while, "deliverable-0");
            let items: &[&str] = if !is_while && !force {
                &["item-a", "item-b"]
            } else {
                &["item-a"]
            };
            let h = if is_while {
                Harness::start(&raw)
            } else {
                start_foreach(&raw, items)
            };
            let repo = h.repository();
            let store = Arc::new(AgentSignalStore::new());
            let server = CompletionMcpServer::start(store.clone()).unwrap();
            let sessions_root = h.temp.path().join("sessions");
            let baselines_root = h.temp.path().join("baselines");
            let worktree_root = init_git_workspace(&h.temp);
            std::fs::create_dir_all(&baselines_root).unwrap();

            let mut expected_handoffs = Vec::new();
            for (index, _item) in items.iter().enumerate() {
                let worker = h.running("worker");
                if !is_while {
                    assert_eq!(worker.iteration, Some(index as u32));
                }
                let sess_id = format!(
                    "sess-v14-{}-{}-{index}",
                    if is_while { "while" } else { "foreach" },
                    if force { "force" } else { "legal" }
                );
                bind_session(&h, &worker.id, &sess_id);
                let assistant_text = format!("deliverable-{index}");
                write_turn_history(&sessions_root, &sess_id, &assistant_text);
                let output_digest = format!(
                    "sha256:{}",
                    ora_utils::hash::sha256_hex(assistant_text.as_bytes())
                );

                // Turn 1 submits a handoff over the real loopback handoff endpoint; dropping the
                // handle revokes turn-1's token as stale on continuation.
                let turn1 = store.handoffs.begin(
                    h.run_id.as_ref(),
                    worker.id.as_ref(),
                    "turn-1",
                    WorkflowRunLocale::EnUs,
                );
                let turn1_token = extract_attempt_token(turn1.instruction()());
                let (_, turn1_resp) = post_mcp(
                    &server.handoff_endpoint(),
                    &json!({
                        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": {
                            "name": HANDOFF_TOOL,
                            "arguments": {
                                "attemptToken": turn1_token,
                                "decisions": format!("turn-1 draft handoff {index}"),
                                "verified": "initial check",
                                "deadEnds": "none",
                                "assumptions": "none"
                            }
                        }
                    }),
                );
                assert_eq!(turn1_resp["result"]["isError"], json!(false));
                drop(turn1);

                // Turn 2 on the same nodeRunId/Session issues a fresh token and wins the seal.
                let turn2 = store.handoffs.begin(
                    h.run_id.as_ref(),
                    worker.id.as_ref(),
                    "turn-2",
                    WorkflowRunLocale::EnUs,
                );
                let turn2_token = extract_attempt_token(turn2.instruction()());
                let (_, turn2_resp) = post_mcp(
                    &server.handoff_endpoint(),
                    &json!({
                        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                        "params": {
                            "name": HANDOFF_TOOL,
                            "arguments": {
                                "attemptToken": turn2_token,
                                "decisions": format!("turn-2 final handoff {index}"),
                                "verified": "all checks verified",
                                "deadEnds": "none",
                                "assumptions": "none"
                            }
                        }
                    }),
                );
                assert_eq!(turn2_resp["result"]["isError"], json!(false));

                // A late turn-1 submission is rejected with `stale_attempt` and keeps turn-2 intact.
                let (_, stale_resp) = post_mcp(
                    &server.handoff_endpoint(),
                    &json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": HANDOFF_TOOL,
                            "arguments": {
                                "attemptToken": turn1_token,
                                "decisions": "stale overwrite attempt",
                                "verified": "stale",
                                "deadEnds": "none",
                                "assumptions": "none"
                            }
                        }
                    }),
                );
                assert_eq!(stale_resp["result"]["isError"], json!(true));
                assert_eq!(
                    stale_resp["result"]["content"][0]["text"],
                    json!("stale_attempt")
                );

                let submission = turn2.seal().expect("turn-2 handoff must seal");
                let record = submission.to_record("claude", 1, "turn-2");
                let expected_handoff = record
                    .variable_value()
                    .expect("submitted handoff carries a variable value")
                    .to_string();
                assert!(
                    expected_handoff.contains(&format!("turn-2 final handoff {index}")),
                    "expected turn-2 handoff text, got {expected_handoff}"
                );
                assert!(
                    !expected_handoff.contains("turn-1 draft handoff"),
                    "turn-1 handoff must not leak into turn-2 record: {expected_handoff}"
                );
                let record_json = serde_json::to_value(&record).unwrap();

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
                    output_digest: Some(output_digest.clone()),
                    provisional: false,
                };
                let mut payload = completion_payload_with_meta(
                    &snapshot,
                    &CompletionMeta {
                        policy: CompletionPolicy::Agent,
                        agent_signal: Some(AgentSignal {
                            signal_id: "sig-v14".to_string(),
                            requested_at: 190,
                            turn_key: TurnKey {
                                user_seq: 0,
                                ended_seq: 2,
                            },
                        }),
                        confirmation: Some(CompletionConfirmation {
                            by: ConfirmationBy::Human,
                            at: 195,
                        }),
                        auto_accept: false,
                    },
                );
                payload["completion"]["taskVerdict"] = json!({
                    "status": if force { "failed" } else { "passed" },
                    "criteriaSnapshot": "checks pass",
                    "reason": if force { "criteria failed" } else { "checks passed" },
                    "unmetCriteria": if force { json!(["checks pass"]) } else { json!([]) },
                    "evaluatedAt": 195,
                    "turnKey": { "userSeq": 0, "endedSeq": 2 },
                    "outputDigest": output_digest,
                    "declaredFiles": []
                });
                payload["handoff"] = record_json;
                repo.park_node_run(&worker.id, &payload, 200).unwrap();

                // Waiting never writes the handoff into the scope before a settled completion.
                assert!(
                    owner_scope_handoff(&h, &worker).is_none(),
                    "parking must not commit worker.handoff into the owning scope"
                );

                if force {
                    let err = prepare_completion(
                        &h.pool,
                        &sessions_root,
                        &baselines_root,
                        &worktree_root,
                        &h.run_id,
                        ("worker", &worker.id),
                        CompletionApproval::PLAIN,
                    )
                    .unwrap_err();
                    let PublicError::WorkflowNodeIncomplete(params) = err.public_error() else {
                        panic!(
                            "expected WorkflowNodeIncomplete, got {:?}",
                            err.public_error()
                        );
                    };
                    assert!(
                        params
                            .blockers
                            .iter()
                            .any(|b| b.kind == WorkflowNodeCompletionBlockerKind::TaskVerdictFailed),
                        "failed verdict must block non-forced completion: {:?}",
                        params.blockers
                    );
                    assert!(
                        owner_scope_handoff(&h, &worker).is_none(),
                        "rejected completion must not commit worker.handoff"
                    );
                }

                let approval = if force {
                    CompletionApproval::FORCE
                } else {
                    CompletionApproval::PLAIN
                };
                let prepared = prepare_completion(
                    &h.pool,
                    &sessions_root,
                    &baselines_root,
                    &worktree_root,
                    &h.run_id,
                    ("worker", &worker.id),
                    approval,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "interactive {} completion with failureBlock + handoff must prepare: {error:?}",
                        if force { "force" } else { "legal" }
                    )
                });
                assert_eq!(prepared.output.as_deref(), Some(assistant_text.as_str()));
                let patch = prepared
                    .payload_patch
                    .clone()
                    .expect("handoff payload patch");
                assert_eq!(patch["handoff"]["status"], json!("submitted"));
                assert_eq!(patch["handoff"]["attemptId"], json!("turn-2"));
                assert_eq!(
                    patch["handoff"]["variableValue"].as_str(),
                    Some(expected_handoff.as_str())
                );
                if force {
                    let overridden: Vec<&str> = patch["completion_forced"]["blockers"]
                        .as_array()
                        .expect("force audit blockers")
                        .iter()
                        .filter_map(|blocker| blocker["kind"].as_str())
                        .collect();
                    assert!(overridden.contains(&"task_verdict_failed"));
                } else {
                    assert!(patch.get("completion_forced").is_none());
                }
                assert!(
                    owner_scope_handoff(&h, &worker).is_none(),
                    "preparing the patch must not commit worker.handoff before the node completes"
                );

                h.engine
                    .complete_node_with_payload_patch(
                        &h.run_id,
                        &worker.id,
                        prepared.output,
                        prepared.structured_output,
                        None,
                        vec![],
                        Some(patch),
                    )
                    .unwrap();

                let is_last = index + 1 == items.len();
                let committed = repo.find_node_run_by_id(&worker.id).unwrap().unwrap();
                assert_eq!(committed.status, WorkflowNodeStatus::Succeeded);
                let committed_payload: Value =
                    serde_json::from_str(committed.payload.as_deref().unwrap()).unwrap();
                assert_eq!(committed_payload["handoff"]["status"], json!("submitted"));
                assert_eq!(committed_payload["handoff"]["attemptId"], json!("turn-2"));
                assert_eq!(
                    committed_payload["handoff"]["variableValue"].as_str(),
                    Some(expected_handoff.as_str())
                );
                if force {
                    assert!(committed_payload["completion_forced"].is_object());
                }
                if !is_last {
                    // Advancing `foreach` clears the settled item's member values before item 1.
                    assert!(
                        owner_scope_handoff(&h, &worker).is_none(),
                        "next foreach item must not inherit the previous item's handoff scope"
                    );
                } else {
                    assert_eq!(
                        owner_scope_handoff(&h, &worker),
                        Some(json!(expected_handoff)),
                        "final attempt's turn-2 handoff must land in its owning scope"
                    );
                }
                expected_handoffs.push(expected_handoff);
            }

            let run = current_run(&h);
            assert_eq!(run.status, WorkflowRunStatus::Succeeded);
            let output: Value = serde_json::from_str(run.output.as_deref().unwrap()).unwrap();
            if is_while {
                assert_eq!(output["result"], json!(expected_handoffs[0]));
            } else {
                assert_eq!(
                    output["collected"],
                    serde_json::to_value(&expected_handoffs).unwrap()
                );
            }
            assert!(
                !run.output
                    .as_deref()
                    .unwrap()
                    .contains("turn-1 draft handoff"),
                "container output must expose only the sealed turn-2 handoff"
            );
        }
    }
}
