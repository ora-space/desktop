//! Direct combination evidence for the real production continuation handoff path (V14):
//! the same interactive `Session` continues through `WorkflowSessionTurns::prompt` and its turn
//! cleanup seals `HandoffAttempt::seal()` into the parked `payload.handoff` inside a scoped
//! container, then commits that handoff to the owning scope only on legal completion.

use super::run_test;
use crate::Backend;
use crate::test_backend::backend_paths;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_application::{WorkflowRepository, WorkflowRunEngineRepository, WorkflowRunRepository};
use ora_contracts::{
    AgentStatus, CompleteWorkflowNodeRequest, ConfirmAgentCompletion, CreateProjectRequest,
    CreateWorkflowRunRequest, GetAgentRuntimeStatusRequest, ListWorkspacesRequest,
    NodeCompletionRequester, PromptSessionRequest, ScanPluginsRequest, StartWorkflowRunRequest,
    WorkflowRunLocale,
};
use ora_db::{
    SqliteWorkflowRepository, SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository,
};
use ora_domain::{
    AuditFields, Namespace, Workflow, WorkflowId, WorkflowNodeStatus, WorkflowRunId,
    WorkflowSnapshot, WorkflowSnapshotId,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const PLUGIN_ID: &str = "official/ora-space.handoff-observer";

const HANDOFF_OBSERVER: &str = r#"
function send(value) {
  const payload = new TextEncoder().encode(JSON.stringify(value));
  const frame = new Uint8Array(payload.length + 5);
  new DataView(frame.buffer).setUint32(0, payload.length + 1);
  frame[4] = 1;
  frame.set(payload, 5);
  let offset = 0;
  while (offset < frame.length) offset += Deno.stdout.writeSync(frame.subarray(offset));
}
async function read(size) {
  const bytes = new Uint8Array(size);
  let offset = 0;
  while (offset < size) {
    const count = await Deno.stdin.read(bytes.subarray(offset));
    if (count === null) Deno.exit(0);
    offset += count;
  }
  return bytes;
}
const MODEL = "model-1";
const CONFIG_OPTIONS = [{
  id: "model",
  name: "Model",
  type: "select",
  category: "model",
  currentValue: MODEL,
  options: [{ value: MODEL, name: "Model 1" }],
}];
const seen = [];
let handoffUrl = null;
let verdictUrl = null;
let createdSessions = 0;
let heldPrompt = undefined;
let heldText = "";
send({jsonrpc: "2.0", method: "ora/register", params: {
  methods: ["probe/snapshot", "probe/release", "agent/start", "agent/stop", "agent/list_models"],
  emits: ["agent/acp"]
}});
function rememberMcp(params) {
  for (const server of (params && params.mcpServers) || []) {
    if (server.name === "ora-workflow-handoff") handoffUrl = server.url;
    if (server.name === "ora-workflow-task-verdict") verdictUrl = server.url;
  }
}
function finishHeldPrompt() {
  if (heldPrompt === undefined) return;
  const isFinal = heldText.includes("final turn");
  send({jsonrpc: "2.0", method: "agent/acp", params: {
    jsonrpc: "2.0", method: "session/update", params: {
      sessionId: heldSessionId,
      update: {
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: isFinal ? "final turn output" : "initial turn output" }
      }
    }
  }});
  send({jsonrpc: "2.0", method: "agent/acp", params: {
    jsonrpc: "2.0", id: heldPrompt, result: { stopReason: "end_turn" }
  }});
  heldPrompt = undefined;
  heldSessionId = null;
}
let heldSessionId = null;
while (true) {
  const size = new DataView((await read(4)).buffer).getUint32(0);
  const frame = await read(size);
  if (frame[0] !== 1) throw new Error("unexpected transport tag");
  const message = JSON.parse(new TextDecoder().decode(frame.subarray(1)));
  if (message.method === "ora/shutdown") Deno.exit(0);
  if (message.method === "probe/snapshot") {
    send({jsonrpc: "2.0", id: message.id, result: seen});
    continue;
  }
  if (message.method === "probe/release") {
    finishHeldPrompt();
    send({jsonrpc: "2.0", id: message.id, result: {}});
    continue;
  }
  if (message.method === "agent/list_models") {
    send({jsonrpc: "2.0", id: message.id, result: {models: [{id: MODEL, displayName: "Model 1", default: true}]}});
    continue;
  }
  if (message.method === "agent/start") {
    send({jsonrpc: "2.0", id: message.id, result: {protocol: "acp", acpVersion: 1}});
    continue;
  }
  if (message.method === "agent/stop") {
    send({jsonrpc: "2.0", id: message.id, result: {}});
    continue;
  }
  seen.push(message);
  if (message.method === "agent/acp") {
    const request = message.params;
    const method = request.method;
    let result = {};
    if (method === "initialize") {
      result = {
        protocolVersion: 1,
        agentCapabilities: { loadSession: true, mcpCapabilities: { http: true } }
      };
    } else if (method === "session/new") {
      rememberMcp(request.params || {});
      createdSessions += 1;
      result = {
        sessionId: `provider-session-${createdSessions}`,
        configOptions: CONFIG_OPTIONS
      };
    } else if (method === "session/load") {
      rememberMcp(request.params || {});
      result = { configOptions: CONFIG_OPTIONS };
    } else if (method === "session/set_config_option") {
      result = { configOptions: CONFIG_OPTIONS };
    } else if (method === "session/prompt") {
      const prompt = (request.params && request.params.prompt) || [];
      heldText = prompt.map((block) => (block && block.text) || "").filter(Boolean).join("\n");
      heldPrompt = request.id;
      heldSessionId = request.params.sessionId;
      continue;
    }
    if (request.id !== undefined) {
      send({jsonrpc: "2.0", method: "agent/acp", params: {
        jsonrpc: "2.0", id: request.id, result
      }});
    }
    continue;
  }
  if (message.id !== undefined) {
    send({jsonrpc: "2.0", id: message.id, result: {}});
  }
}
"#;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=ora-test",
            "-c",
            "user.email=ora-test@example.com",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn scoped_handoff_graph(is_while: bool) -> String {
    let mut worker = json!({
        "id": "worker",
        "parentId": "container",
        "data": {
            "kind": "agent",
            "title": "Worker",
            "agentConfig": {
                "schemaVersion": 9,
                "retry": { "enabled": false, "maxRetries": 0, "initialDelaySeconds": 0 },
                "executor": { "agentCli": PLUGIN_ID, "modelId": "model-1" },
                "prompt": "initial turn",
                "interactive": true,
                "completionSignal": "agent",
                "failureBlock": { "criteria": "checks pass" },
                "handoff": true
            }
        }
    });
    if is_while {
        worker["data"]["containerId"] = json!("container");
    }
    let mut nodes = vec![json!({"id": "start", "data": {"kind": "start"}})];
    let mut edges = vec![("start", "container"), ("container", "out")];
    if is_while {
        nodes.push(json!({
            "id": "container",
            "data": {
                "kind": "loop",
                "title": "While",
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
                            "value": "final turn output"
                        }]
                    },
                    "outputs": [{ "name": "result", "variableSelector": ["worker", "handoff"] }]
                }
            }
        }));
        nodes.push(json!({
            "id": "entry",
            "parentId": "container",
            "data": { "kind": "start", "containerId": "container" }
        }));
        edges.push(("entry", "worker"));
        nodes.push(worker);
        nodes.push(json!({
            "id": "out",
            "data": { "kind": "output", "outputs": [
                { "name": "result", "variableSelector": ["container", "result"] }
            ]}
        }));
    } else {
        nodes[0]["data"]["inputVariables"] = json!([{
            "name": "items", "valueType": "array[string]"
        }]);
        nodes.push(json!({
            "id": "container",
            "data": {
                "kind": "iteration",
                "title": "ForEach",
                "iterationConfig": {
                    "iteratorSelector": ["start", "items"],
                    "collectSelector": ["worker", "handoff"],
                    "errorStrategy": "continue",
                    "maxIterations": 10
                }
            }
        }));
        edges.push(("container", "worker"));
        nodes.push(worker);
        nodes.push(json!({
            "id": "out",
            "data": { "kind": "output", "outputs": [
                { "name": "collected", "variableSelector": ["container", "output"] }
            ]}
        }));
    }
    let mut doc = json!({ "nodes": nodes, "edges": [] });
    doc["edges"] = edges
        .into_iter()
        .map(|(source, target)| json!({"source": source, "target": target}))
        .collect();
    if is_while {
        doc["schemaVersion"] = json!(2);
    }
    doc.to_string()
}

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

fn extract_text_token(prompt_params: &Value, marker: &str) -> Option<String> {
    let text = prompt_params["prompt"]
        .as_array()?
        .iter()
        .filter_map(|block| block["text"].as_str())
        .find(|block| block.contains(marker))?;
    let rest = &text[text.find(marker)? + marker.len()..];
    rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|part| uuid::Uuid::parse_str(part).is_ok())
        .map(str::to_string)
}

fn prompt_has_marker(prompt_params: &Value, marker: &str) -> bool {
    prompt_params["prompt"].as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .any(|text| text.contains(marker))
    })
}

fn mcp_url(seen: &Value, server_name: &str) -> Option<String> {
    seen.as_array()?
        .iter()
        .rev()
        .filter(|message| message["method"] == "agent/acp")
        .filter_map(|message| message["params"]["params"]["mcpServers"].as_array())
        .flatten()
        .find(|server| server["name"] == server_name)
        .and_then(|server| server["url"].as_str().map(str::to_string))
}

type ObserverLease =
    ora_plugin_lifecycle::PluginGenerationLease<ora_plugin_lifecycle::DenoPluginRuntime>;

async fn wait_for_next_prompt(lease: &ObserverLease, previous_count: usize) -> (Value, Value) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let seen = lease.invoke("probe/snapshot", json!({})).await.unwrap();
        let prompts: Vec<Value> = seen
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| {
                message["method"] == "agent/acp" && message["params"]["method"] == "session/prompt"
            })
            .cloned()
            .collect();
        if prompts.len() > previous_count {
            return (seen, prompts[previous_count]["params"]["params"].clone());
        }
        assert!(
            Instant::now() < deadline,
            "no prompt after {previous_count}: {seen}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_worker<F>(
    repo: &SqliteWorkflowRunRepository,
    run_id: &WorkflowRunId,
    log_path: &Path,
    ready: F,
) -> ora_domain::WorkflowNodeRun
where
    F: Fn(&ora_domain::WorkflowNodeRun, Option<&Value>) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rows = repo.list_node_runs(run_id).expect("list node runs");
        if let Some(worker) = rows.iter().find(|row| row.node_id == "worker") {
            let payload = worker
                .payload
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
            if ready(worker, payload.as_ref()) {
                return worker.clone();
            }
            if worker.status == WorkflowNodeStatus::Failed {
                let log = std::fs::read_to_string(log_path).unwrap_or_default();
                panic!(
                    "worker failed; payload={:?}\nplugin log:\n{log}",
                    worker.payload
                );
            }
        }
        if Instant::now() >= deadline {
            let log = std::fs::read_to_string(log_path).unwrap_or_default();
            panic!(
                "timed out waiting for worker; rows={:?}\nplugin log:\n{log}",
                rows.iter()
                    .map(|row| (row.node_id.clone(), row.status, row.payload.clone()))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn real_continuation_prompt_seals_turn_handoff_into_scoped_parked_payload() {
    run_test(async {
        for is_while in [false, true] {
            let temp = tempfile::TempDir::new().unwrap();
            let temp_root = temp.path();
            let backend = Backend::open(backend_paths(temp_root, temp_root)).unwrap();
            backend
                .projects()
                .create(CreateProjectRequest {
                    name: "Session fixture".to_string(),
                    main_workspace_path: temp_root.to_string_lossy().into_owned(),
                })
                .unwrap();
            let workspace_id = backend
                .workspaces()
                .list(ListWorkspacesRequest {})
                .unwrap()
                .workspaces
                .remove(0)
                .id;
            let sessions = backend.sessions();
            let plugins = backend.plugins();
            let runs = backend.workflow_runs();
            git(temp_root, &["init", "--initial-branch=main"]);
            git(temp_root, &["config", "core.autocrlf", "false"]);
            std::fs::write(temp_root.join("README.md"), "seed\n").unwrap();
            git(temp_root, &["add", "README.md"]);
            git(temp_root, &["commit", "-m", "seed"]);

            let package =
                temp_root.join("plugins/installed/official/ora-space.handoff-observer/1.0.0");
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(package.join("main.js"), HANDOFF_OBSERVER).unwrap();
            std::fs::write(
                package.join("orax.toml"),
                "resolver = 1\nidentifier = \"ora-space.handoff-observer\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Scoped interactive handoff observer\"\n",
            )
            .unwrap();
            plugins.scan(ScanPluginsRequest {}).await.unwrap();
            sessions.agent_runtime.sync_plugin_agents();
            let runtime = crate::agent_runtime::AgentRuntime::new(sessions.agent_runtime.clone());
            let ready_deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let statuses = runtime
                    .status(GetAgentRuntimeStatusRequest {})
                    .unwrap()
                    .statuses;
                if statuses.iter().any(|status| {
                    status.agent_ref == PLUGIN_ID && status.status == AgentStatus::Ready
                }) {
                    break;
                }
                assert!(
                    Instant::now() < ready_deadline,
                    "observer agent did not become ready: {statuses:?}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let plugin_id = ora_domain::PluginId::parse(PLUGIN_ID).unwrap();
            let gateway = plugins.gateway();
            let lease = gateway
                .ensure_running(&plugin_id, Duration::from_secs(15))
                .await
                .unwrap();

            let pool = sessions.pool.clone();
            let graph = scoped_handoff_graph(is_while);
            let workflow_repo = SqliteWorkflowRepository::new(pool.clone());
            let workflow = Workflow::new(
                WorkflowId::new("workflow-1"),
                Namespace::local(),
                "Scoped handoff workflow".to_string(),
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap();
            let draft = WorkflowSnapshot::new(
                WorkflowSnapshotId::new("draft"),
                workflow.id.clone(),
                "draft",
                &graph,
                10,
                Some(10),
                false,
            );
            workflow_repo
                .create_workflow(workflow.clone(), draft)
                .unwrap();
            let snapshot = WorkflowSnapshot::new(
                WorkflowSnapshotId::new("snapshot-1"),
                workflow.id.clone(),
                "v1",
                &graph,
                20,
                None,
                false,
            );
            workflow_repo
                .publish_snapshot(
                    &workflow.id,
                    snapshot.id.clone(),
                    snapshot.version.clone(),
                    snapshot.created_at,
                )
                .unwrap();

            let created = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id,
                    workflow_id: "workflow-1".to_string(),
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
            if !is_while {
                SqliteWorkflowRunEngineRepository::new(pool.clone())
                    .update_run_input(
                        &run_id,
                        Some("kickoff".to_string()),
                        BTreeMap::from([("items".to_string(), json!(["item-0"]))]),
                        35,
                    )
                    .unwrap();
            }
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.to_string(),
            })
            .unwrap();

            // First turn: production `drive_agent_node` builds the HandoffAttempt and delivers
            // its token in the prompt. The observer holds the prompt until the test submits the
            // real loopback handoff call, then releases the turn to its production cleanup.
            let (seen1, prompt1) = wait_for_next_prompt(&lease, 0).await;
            assert!(
                prompt_has_marker(&prompt1, "<workflow_handoff>"),
                "missing handoff instruction: {prompt1:?}"
            );
            let handoff1_token =
                extract_text_token(&prompt1, "<workflow_handoff>").expect("turn-1 handoff token");
            let handoff_url = mcp_url(&seen1, "ora-workflow-handoff").expect("handoff endpoint");
            let (_, turn1_resp) = post_mcp(
                &handoff_url,
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {
                        "name": "ora_submit_node_handoff",
                        "arguments": {
                            "attemptToken": handoff1_token,
                            "decisions": "turn-1 draft handoff",
                            "verified": "initial check",
                            "deadEnds": "None",
                            "assumptions": "None"
                        }
                    }
                }),
            );
            assert_eq!(
                turn1_resp["result"]["isError"],
                json!(false),
                "{turn1_resp}"
            );
            lease.invoke("probe/release", json!({})).await.unwrap();

            let plugin_log =
                temp_root.join("plugins/logs/official/ora-space.handoff-observer/plugin.log");
            let run_repo = SqliteWorkflowRunRepository::new(pool.clone());
            let first = wait_for_worker(&run_repo, &run_id, &plugin_log, |row, payload| {
                row.status == WorkflowNodeStatus::Pending
                    && row.session_id.is_some()
                    && payload.is_some_and(|payload| {
                        payload["handoff"]["status"] == json!("submitted")
                            && payload["handoff"]["variableValue"]
                                .as_str()
                                .is_some_and(|text| text.contains("turn-1 draft handoff"))
                    })
            })
            .await;
            let first_payload: Value =
                serde_json::from_str(first.payload.as_deref().unwrap()).unwrap();
            assert_eq!(first_payload["handoff"]["attempt"], json!(1));
            let turn1_attempt_id = first_payload["handoff"]["attemptId"]
                .as_str()
                .unwrap()
                .to_string();
            let session_id = first.session_id.clone().unwrap().to_string();

            // Continue on the SAME bound Session through production `WorkflowSessionTurns::prompt`.
            let mut stream = sessions
                .prompt(PromptSessionRequest {
                    message_id: None,
                    queued: false,
                    managed_intent_id: None,
                    session_id: session_id.clone(),
                    prompt: vec![ContentBlock::Text(TextContent::new("final turn"))],
                    record_prompt: None,
                    selected_skills: Vec::new(),
                    model: None,
                })
                .await
                .expect("continuation prompt admitted");
            let (seen2, prompt2) = wait_for_next_prompt(&lease, 1).await;
            assert!(prompt_has_marker(&prompt2, "final turn"));
            let completion_token = extract_text_token(&prompt2, "<workflow_completion>")
                .expect("turn-2 completion token");
            let handoff2_token =
                extract_text_token(&prompt2, "<workflow_handoff>").expect("turn-2 handoff token");
            let verdict_token = extract_text_token(&prompt2, "ora_report_task_verdict")
                .expect("turn-2 verdict token");
            let completion_url =
                mcp_url(&seen2, "ora-workflow-completion").expect("completion endpoint");
            let handoff_url = mcp_url(&seen2, "ora-workflow-handoff").expect("handoff endpoint");
            let verdict_url =
                mcp_url(&seen2, "ora-workflow-task-verdict").expect("verdict endpoint");
            let (_, turn2_completion_resp) = post_mcp(
                &completion_url,
                &json!({
                    "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                    "params": {
                        "name": "ora_complete_workflow_step",
                        "arguments": { "attemptToken": completion_token }
                    }
                }),
            );
            assert_eq!(
                turn2_completion_resp["result"]["isError"],
                json!(false),
                "{turn2_completion_resp}"
            );
            let (_, turn2_handoff_resp) = post_mcp(
                &handoff_url,
                &json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {
                        "name": "ora_submit_node_handoff",
                        "arguments": {
                            "attemptToken": handoff2_token,
                            "decisions": "turn-2 final handoff",
                            "verified": "all checks verified",
                            "deadEnds": "None",
                            "assumptions": "None"
                        }
                    }
                }),
            );
            assert_eq!(
                turn2_handoff_resp["result"]["isError"],
                json!(false),
                "{turn2_handoff_resp}"
            );
            let (_, turn2_verdict_resp) = post_mcp(
                &verdict_url,
                &json!({
                    "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": {
                        "name": "ora_report_task_verdict",
                        "arguments": {
                            "attemptToken": verdict_token,
                            "passed": true,
                            "reason": "checks passed"
                        }
                    }
                }),
            );
            assert_eq!(
                turn2_verdict_resp["result"]["isError"],
                json!(false),
                "{turn2_verdict_resp}"
            );
            lease.invoke("probe/release", json!({})).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                while stream.recv().await.is_some() {}
            })
            .await
            .expect("continuation stream completed");
            drop(stream);

            let second = wait_for_worker(&run_repo, &run_id, &plugin_log, |row, payload| {
                row.status == WorkflowNodeStatus::Pending
                    && payload.is_some_and(|payload| {
                        payload["handoff"]["status"] == json!("submitted")
                            && payload["handoff"]["variableValue"]
                                .as_str()
                                .is_some_and(|text| text.contains("turn-2 final handoff"))
                    })
            })
            .await;
            assert_eq!(second.id, first.id, "same node row continues the session");
            let second_payload: Value =
                serde_json::from_str(second.payload.as_deref().unwrap()).unwrap();
            let handoff = &second_payload["handoff"];
            // A human continuation belongs to the same node attempt row; per-turn sealing is
            // distinguished by the fresh attemptId and the replaced turn-2 observation.
            assert_eq!(handoff["attempt"], json!(1));
            let turn2_attempt_id = handoff["attemptId"].as_str().unwrap();
            assert_ne!(turn2_attempt_id, turn1_attempt_id);
            let variable_value = handoff["variableValue"].as_str().unwrap();
            assert!(variable_value.contains("turn-2 final handoff"));
            assert!(!variable_value.contains("turn-1 draft handoff"));
            assert_eq!(
                second_payload["completion"]["taskVerdict"]["status"],
                json!("passed")
            );
            let observations = second_payload["handoffObservations"]
                .as_array()
                .expect("per-turn handoff observations");
            assert_eq!(observations.len(), 2);
            assert!(observations[0].to_string().contains("turn-1 draft handoff"));
            assert!(observations[1].to_string().contains("turn-2 final handoff"));

            let signal_id = second_payload["agentSignal"]["signalId"]
                .as_str()
                .unwrap()
                .to_string();
            let completed = runs
                .complete_node(CompleteWorkflowNodeRequest {
                    node_run_id: Some(second.id.to_string()),
                    run_id: run_id.to_string(),
                    node_id: "worker".to_string(),
                    force: false,
                    confirm_initial_turn: None,
                    confirm_agent_completion: Some(ConfirmAgentCompletion { signal_id }),
                    requester: Some(NodeCompletionRequester::Human),
                })
                .await
                .expect("legal completion with sealed turn-2 handoff and passed verdict");
            assert_eq!(
                completed.run.status,
                ora_contracts::WorkflowRunStatus::Succeeded
            );
            let output: Value =
                serde_json::from_str(completed.run.output.as_deref().unwrap()).unwrap();
            if is_while {
                assert!(
                    output["result"]
                        .as_str()
                        .unwrap()
                        .contains("turn-2 final handoff")
                );
                assert!(
                    !output["result"]
                        .as_str()
                        .unwrap()
                        .contains("turn-1 draft handoff")
                );
            } else {
                assert!(
                    output["collected"][0]
                        .as_str()
                        .unwrap()
                        .contains("turn-2 final handoff")
                );
                assert!(
                    !output["collected"][0]
                        .as_str()
                        .unwrap()
                        .contains("turn-1 draft handoff")
                );
            }
        }
    });
}
