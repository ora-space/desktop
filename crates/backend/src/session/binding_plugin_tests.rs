//! Observes every host-to-plugin frame in a real local Deno fixture, without a provider or network.
use super::*;
use pretty_assertions::assert_eq;
use std::time::Duration;

const OBSERVER: &str = r#"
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
const seen = [];
let heldPrompt;
send({jsonrpc: "2.0", method: "ora/register", params: {
  methods: ["probe/control", "probe/snapshot", "probe/release", "agent/start", "agent/stop", "agent/list_models"],
  emits: ["agent/acp"]
}});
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
    if (heldPrompt !== undefined) {
      send({jsonrpc: "2.0", method: "agent/acp", params: {
        jsonrpc: "2.0", id: heldPrompt, result: {stopReason: "cancelled"}
      }});
      heldPrompt = undefined;
    }
    send({jsonrpc: "2.0", id: message.id, result: {}});
    continue;
  }
  seen.push(message);
  if (message.method === "agent/acp") {
    const request = message.params;
    if (request.method === "session/prompt" &&
        request.params.prompt.some(block => block.text === "hold until explicitly released")) {
      heldPrompt = request.id;
      continue;
    }
    if (request.method === "session/prompt" &&
        request.params.prompt.some(block => block.text === "reply for receipt")) {
      send({jsonrpc: "2.0", method: "agent/acp", params: {
        jsonrpc: "2.0", method: "session/update", params: {sessionId: request.params.sessionId,
          update: {sessionUpdate: "agent_message_chunk", content: {type: "text", text: "received"}}}
      }});
    }
    if (request.id !== undefined) send({jsonrpc: "2.0", method: "agent/acp", params: {
      jsonrpc: "2.0", id: request.id, result: request.method === "initialize"
        ? {protocolVersion: 1, agentCapabilities: {loadSession: true}}
        : request.method === "session/new" ? {sessionId: "unexpected-side-effect-session"}
        : request.method === "session/prompt" ? {stopReason: "end_turn"} : {}
    }});
    continue;
  }
  if (message.id !== undefined) send({jsonrpc: "2.0", id: message.id,
    result: message.method === "agent/list_models" ? {models: []}
      : message.method === "agent/start" ? {protocol: "acp", acpVersion: 1} : {}});
}
"#;

/// Positive control and ordered snapshot requests make the absence of plugin traffic observable.
#[test]
fn diagnostic_queries_do_not_start_stopped_plugins_or_call_a_running_generation() {
    run_test(async {
        let fixture = Fixture::stopped();
        // Isolate the cold query from discovery's ordinary background agent startup.
        // Stopped here detects direct lifecycle/gateway starts while ordinary supervision
        // is suspended; the running phase below observes traffic with supervision enabled.
        fixture
            .sessions
            .agent_runtime
            .suspend_plugin_agent("official/ora-space.observer");
        let package = fixture
            ._temporary
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join("ora-space.observer")
            .join("1.0.0");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("main.js"), OBSERVER).unwrap();
        std::fs::write(package.join("orax.toml"), "resolver = 1\nidentifier = \"ora-space.observer\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Diagnostic wire observer\"\n").unwrap();
        fixture.plugins.scan(ScanPluginsRequest {}).await.unwrap();
        let plugin_id = ora_domain::PluginId::parse("official/ora-space.observer").unwrap();
        let gateway = fixture.plugins.gateway();
        assert!(gateway.installed_plugin(&plugin_id).is_some());
        let agent = AgentRef::for_plugin(&plugin_id);
        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                agent.clone(),
                "provider-session",
                2,
            )
            .unwrap();
        let mut initial = meta(&fixture, "provider-session");
        initial.agent_ref = agent.clone();
        let other = AgentRef::parse("missing/other").unwrap();
        let mut segments = history(
            &fixture,
            vec![
                HistoryRecord::Meta(initial),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: agent.clone(),
                    to: other.clone(),
                    agent_session_id: "other-session".into(),
                }),
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: other,
                    to: agent.clone(),
                    agent_session_id: "provider-session".into(),
                }),
            ],
        );
        segments[2].current = true;
        assert_eq!(
            fixture
                .plugins
                .list_installed(ListInstalledPluginsRequest {})
                .unwrap()
                .plugins[0]
                .runtime,
            PluginRuntimeStatus::Stopped
        );
        let cold = fixture
            .sessions
            .bindings(GetSessionBindingsRequest {
                session_ids: vec!["session-1".into()],
            })
            .await
            .unwrap();
        assert_eq!(
            cold,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: "session-1".into(),
                    history: BindingHistoryState::Readable,
                    segments,
                    file_limit_exceeded: None,
                }]
            }
        );
        assert_eq!(
            fixture
                .plugins
                .list_installed(ListInstalledPluginsRequest {})
                .unwrap()
                .plugins[0]
                .runtime,
            PluginRuntimeStatus::Stopped
        );

        // Resume normal supervision and wait for ACP readiness before taking the wire baseline.
        fixture
            .sessions
            .agent_runtime
            .resume_plugin_agent("official/ora-space.observer");
        fixture.sessions.agent_runtime.sync_plugin_agents();
        let runtime =
            crate::agent_runtime::AgentRuntime::new(fixture.sessions.agent_runtime.clone());
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if runtime
                    .status(GetAgentRuntimeStatusRequest {})
                    .unwrap()
                    .statuses
                    .iter()
                    .any(|entry| {
                        entry.agent_ref == "official/ora-space.observer"
                            && entry.status == AgentStatus::Ready
                    })
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("ordinary agent startup reached ACP readiness");
        let lease = gateway
            .ensure_running(&plugin_id, Duration::from_secs(15))
            .await
            .expect("real observer process registered");
        lease
            .invoke(
                "probe/control",
                serde_json::json!({"canary": "observer-is-live"}),
            )
            .await
            .unwrap();
        let before = lease
            .invoke("probe/snapshot", serde_json::json!({}))
            .await
            .unwrap();
        assert!(
            before
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["method"] == "probe/control"
                    && message["params"]["canary"] == "observer-is-live")
        );
        let root = fixture._temporary.path().join("sessions");
        let path = ora_history::history_path(&root, "session-1").unwrap();
        let mut observations = Vec::new();
        for mode in ["readable", "corrupt", "unavailable", "empty"] {
            match mode {
                "corrupt" => std::fs::write(&path, b"broken\n").unwrap(),
                "unavailable" => std::fs::remove_file(&path).unwrap(),
                "empty" => {
                    std::fs::write(&path, b"").unwrap();
                    fixture
                        .sessions
                        .repository
                        .update_session_binding(&SessionId::new("session-1"), agent.clone(), "", 3)
                        .unwrap();
                }
                _ => {}
            }
            let response = tokio::time::timeout(
                Duration::from_secs(10),
                fixture.sessions.bindings(GetSessionBindingsRequest {
                    session_ids: vec!["session-1".into(), "missing".into()],
                }),
            )
            .await
            .unwrap()
            .unwrap();
            observations.push(response);
        }
        // Allow asynchronously scheduled query side effects to reach the wire observer.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let after = lease
            .invoke("probe/snapshot", serde_json::json!({}))
            .await
            .unwrap();
        let generation = gateway.connection(&plugin_id).unwrap().key();
        fixture
            .sessions
            .agent_runtime
            .suspend_plugin_agent("official/ora-space.observer");
        gateway.stop_if_idle(&plugin_id).await.unwrap();
        assert_eq!(
            before, after,
            "all frames, including ACP and lifecycle requests, stay unchanged"
        );
        assert_eq!(generation, lease.key());
        for (response, state) in observations.iter().zip([
            BindingHistoryState::Readable,
            BindingHistoryState::Incomplete,
            BindingHistoryState::Unavailable,
            // An empty file carries no Meta, so it is incomplete rather than unbound.
            BindingHistoryState::Incomplete,
        ]) {
            assert!(
                matches!(&response.sessions[0], SessionBindings::NotFound { session_id } if session_id == "missing")
            );
            assert!(
                matches!(&response.sessions[1], SessionBindings::Available { history, .. } if *history == state)
            );
        }
        assert!(
            matches!(&observations[3].sessions[1], SessionBindings::Available { segments, .. } if segments.is_empty())
        );
    });
}

/// Starts the real local ACP observer used by admission tests and waits for the runtime to be ready.
async fn install_admission_observer(fixture: &Fixture) {
    let package = fixture
        ._temporary
        .path()
        .join("plugins/installed/official/ora-space.observer/1.0.0");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("main.js"), OBSERVER).unwrap();
    std::fs::write(package.join("orax.toml"), "resolver = 1\nidentifier = \"ora-space.observer\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Admission wire observer\"\n").unwrap();
    fixture.plugins.scan(ScanPluginsRequest {}).await.unwrap();
    fixture.sessions.agent_runtime.sync_plugin_agents();
    let runtime = crate::agent_runtime::AgentRuntime::new(fixture.sessions.agent_runtime.clone());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if runtime
                .status(GetAgentRuntimeStatusRequest {})
                .unwrap()
                .statuses
                .iter()
                .any(|status| {
                    status.agent_ref == "official/ora-space.observer"
                        && status.status == AgentStatus::Ready
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

/// Sends an actual ACP prompt through the composed Desktop runtime and defers its correlated
/// terminal response after cancellation. The physical gate must track the provider, not the UI.
#[test]
fn real_agent_prompt_reserves_worktree_until_late_cancelled_response() {
    run_test(async {
        use crate::worktree_admission::{Holder, WorktreeRegion};
        let fixture = Fixture::stopped();
        use crate::workflow::run::test_fixture::{CONTROL_GRAPH, seeded_workflow};
        let pool = DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(&fixture.database),
                &default_migration_catalog().unwrap(),
            )
            .unwrap();
        let seeded = seeded_workflow(&fixture._temporary, &pool, CONTROL_GRAPH);
        let run_id = fixture
            .runs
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
            .unwrap()
            .run
            .id;
        // This fixture records a cancelled run before any file-plan evaluation. Its public
        // recovery call must reach the same worktree gate as the actual Desktop session.
        rusqlite::Connection::open(&fixture.database)
            .unwrap()
            .execute(
                "UPDATE workflow_runs SET run_status=?1 WHERE id=?2",
                rusqlite::params![
                    ora_domain::WorkflowRunStatus::Cancelled.database_value(),
                    &run_id
                ],
            )
            .unwrap();
        let resume = || {
            fixture.runs.resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run_id.clone(),
                rollback: Some(ResumeRollbackMode::Checkpoint),
                rollback_confirmation: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
        };
        install_admission_observer(&fixture).await;
        let workspace_id = fixture
            .sessions
            .get(GetSessionRequest {
                session_id: "session-1".into(),
            })
            .unwrap()
            .session
            .workspace_id;
        let started = fixture
            .sessions
            .start(StartSessionRequest {
                workspace_id,
                agent_ref: "official/ora-space.observer".into(),
                model: None,
            })
            .await
            .unwrap();
        let id = started.session.id;
        let gateway = fixture.plugins.gateway();
        let plugin = ora_domain::PluginId::parse("official/ora-space.observer").unwrap();
        let lease = gateway
            .ensure_running(&plugin, Duration::from_secs(15))
            .await
            .unwrap();
        let mut stream = fixture
            .sessions
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: id.clone(),
                prompt: vec![agent_client_protocol_schema::v1::ContentBlock::Text(
                    agent_client_protocol_schema::v1::TextContent::new(
                        "hold until explicitly released",
                    ),
                )],
                model: None,
                record_prompt: None,
                selected_skills: vec![],
            })
            .await
            .unwrap();

        let observe = |method: &'static str| {
            let lease = &lease;
            async move {
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let seen = lease
                            .invoke("probe/snapshot", serde_json::json!({}))
                            .await
                            .unwrap();
                        if seen
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|frame| frame["params"]["method"] == method)
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        observe("session/prompt").await;
        let admission = fixture.runs.worktree_admission_for_test();
        let impact = admission.update_impact();
        assert!(matches!(&impact, crate::UpdateImpact::Known { work }
            if work.len() == 1 && work[0].kind == "session" && work[0].id == id));
        let crate::UpdateImpact::Known { work: mut original } = impact.clone() else {
            unreachable!("the active session has known impact");
        };
        fixture
            .sessions
            .rename(RenameSessionRequest {
                session_id: id.clone(),
                title: "Renamed during execution".into(),
            })
            .await
            .unwrap();
        crate::worktree_admission::describe_update_work(&pool, &mut original);
        assert_eq!(original[0].name, "Renamed during execution");
        assert!(matches!(&impact, crate::UpdateImpact::Known { work }
            if work[0].identity == original[0].identity));
        let region = WorktreeRegion::resolve(fixture._temporary.path()).unwrap();
        let recovery = Holder {
            kind: "run",
            id: "recovery".into(),
            name: "Recovery".into(),
            status: "recovering",
        };
        let assert_busy = || {
            let busy = admission
                .try_exclusive(region.clone(), recovery.clone())
                .unwrap_err();
            assert!(busy.holders.iter().any(|holder| holder.id == id));
            let rejected = resume().unwrap_err();
            assert!(
                matches!(rejected.public_error(), PublicError::WorkspaceBusy(params)
                if params.holders.iter().any(|holder| holder.id == id))
            );
        };
        assert_busy();
        let update_permit = admission
            .try_install_update(&impact)
            .expect("confirmed active turn");
        let rejected = fixture
            .sessions
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: id.clone(),
                prompt: vec![agent_client_protocol_schema::v1::ContentBlock::Text(
                    agent_client_protocol_schema::v1::TextContent::new(
                        "must not dispatch during update",
                    ),
                )],
                model: None,
                record_prompt: None,
                selected_skills: vec![],
            })
            .await;
        assert!(
            matches!(rejected, Err(error) if matches!(error.public_error(), PublicError::WorkspaceBusy(_)))
        );
        fixture
            .sessions
            .cancel_prompt(CancelSessionPromptRequest {
                session_id: id.clone(),
                node_run_id: None,
                turn_id: None,
            })
            .unwrap();
        observe("session/cancel").await;
        // A cancellation can finish the UI stream after the bounded grace period, but the
        // missing provider response still owns the physical reservation.
        tokio::time::timeout(Duration::from_secs(10), async {
            while stream.recv().await.is_some() {}
        })
        .await
        .unwrap();
        assert!(
            matches!(admission.update_impact(), crate::UpdateImpact::Known { work } if work.iter().any(|item| item.id == id))
        );
        drop(update_permit);
        assert_busy();
        lease
            .invoke("probe/release", serde_json::json!({}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if admission
                    .try_exclusive(region.clone(), recovery.clone())
                    .is_ok()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if let Err(error) = resume() {
            assert!(!matches!(
                error.public_error(),
                PublicError::WorkspaceBusy(_)
            ));
        }
    });
}

/// A late script exits in the same actual Git checkout as a cancelled but unsettled Agent turn.
/// Its ordinary cancel fence opens, while the Agent independently blocks another run's actual
/// rollback until the correlated provider response arrives.
#[test]
fn late_script_fence_opens_while_same_checkout_agent_holds_exclusive_recovery() {
    run_test(async {
        use crate::workflow::run::late_cancel_tests::{
            EvidenceDelivery, install_late_tree_backend, prepare_cancelled_recovery,
            rollback_and_restore, script_graph, terminate, wait_open,
        };
        use crate::workflow::run::test_fixture::{init_git_workspace, seeded_workflow};
        use crate::worktree_admission::{Holder, WorktreeRegion};
        let fixture = Fixture::stopped();
        let root = init_git_workspace(&fixture._temporary);
        let pool = DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(&fixture.database),
                &default_migration_catalog().unwrap(),
            )
            .unwrap();
        let seeded = seeded_workflow(&fixture._temporary, &pool, &script_graph(1));
        let runs = &fixture.runs;
        let mut entered = install_late_tree_backend(runs, EvidenceDelivery::Available);
        let start = || {
            let id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id.clone(),
                    workflow_id: seeded.workflow_id.clone(),
                    locale: WorkflowRunLocale::EnUs,
                    snapshot_id: None,
                    kickoff_input: None,
                    name: None,
                    allow_agent_switch: None,
                    preferred_agent: None,
                    inject_last_failure: None,
                })
                .unwrap()
                .run
                .id;
            runs.start(StartWorkflowRunRequest { run_id: id.clone() })
                .unwrap();
            id
        };
        let script = start();
        let script_tree = tokio::time::timeout(Duration::from_secs(30), entered.recv())
            .await
            .unwrap()
            .unwrap();
        let recovering = start();
        let recovery_tree = tokio::time::timeout(Duration::from_secs(30), entered.recv())
            .await
            .unwrap()
            .unwrap();

        install_admission_observer(&fixture).await;
        let agent = fixture
            .sessions
            .start(StartSessionRequest {
                workspace_id: seeded.workspace_id.clone(),
                agent_ref: "official/ora-space.observer".into(),
                model: None,
            })
            .await
            .unwrap()
            .session
            .id;
        let gateway = fixture.plugins.gateway();
        let plugin = ora_domain::PluginId::parse("official/ora-space.observer").unwrap();
        let lease = gateway
            .ensure_running(&plugin, Duration::from_secs(15))
            .await
            .unwrap();
        let mut stream = fixture
            .sessions
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: agent.clone(),
                prompt: vec![agent_client_protocol_schema::v1::ContentBlock::Text(
                    agent_client_protocol_schema::v1::TextContent::new(
                        "hold until explicitly released",
                    ),
                )],
                model: None,
                record_prompt: None,
                selected_skills: vec![],
            })
            .await
            .unwrap();
        let observe = |method: &'static str| {
            let lease = &lease;
            async move {
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        let seen = lease
                            .invoke("probe/snapshot", serde_json::json!({}))
                            .await
                            .unwrap();
                        if seen
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|frame| frame["params"]["method"] == method)
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        observe("session/prompt").await;
        fixture
            .sessions
            .cancel_prompt(CancelSessionPromptRequest {
                session_id: agent.clone(),
                node_run_id: None,
                turn_id: None,
            })
            .unwrap();
        observe("session/cancel").await;
        tokio::time::timeout(Duration::from_secs(15), async {
            while stream.recv().await.is_some() {}
        })
        .await
        .unwrap();

        let script_tree = script_tree.report();
        let recovery_tree = recovery_tree.report();
        for id in [&script, &recovering] {
            runs.cancel(CancelWorkflowRunRequest { run_id: id.clone() })
                .await
                .unwrap();
            assert_eq!(
                runs.get(GetWorkflowRunRequest { run_id: id.clone() })
                    .unwrap()
                    .cancel_teardown,
                Some(WorkflowRunCancelTeardown::StopUnconfirmed)
            );
        }
        terminate(recovery_tree).await;
        wait_open(runs, &recovering).await;
        // The recovering run owns no remaining obligation. Prepare one valid, fixed public plan,
        // then prove the exact same request is rejected by each actual opposing lease.
        let request = prepare_cancelled_recovery(&root, &fixture.database, runs, &recovering);
        let before = runs
            .get(GetWorkflowRunRequest {
                run_id: recovering.clone(),
            })
            .unwrap();
        let refs = crate::workflow::run::late_cancel_tests::git_refs(&root);
        let file = root.join("README.md");
        let rejected = runs.resume_from_failure(request.clone()).unwrap_err();
        assert!(
            matches!(rejected.public_error(),PublicError::WorkspaceBusy(params)
            if params.holders.iter().any(|h| h.id==agent) && params.holders.iter().any(|h| h.id==script))
        );
        terminate(script_tree).await;
        wait_open(runs, &script).await;
        // Worktree and run fence settle independently. Observe the remaining Agent through the
        // same public request, with no script holder left to mask the Agent's actual reservation.
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let rejected = runs.resume_from_failure(request.clone()).unwrap_err();
                let PublicError::WorkspaceBusy(params) = rejected.public_error() else {
                    panic!("{rejected:?}");
                };
                assert!(params.holders.iter().any(|h| h.id == agent));
                if params.holders.iter().all(|h| h.id == agent) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: recovering.clone()
            })
            .unwrap(),
            before
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"manual original\n");
        assert_eq!(
            crate::workflow::run::late_cancel_tests::git_refs(&root),
            refs
        );

        lease
            .invoke("probe/release", serde_json::json!({}))
            .await
            .unwrap();
        let region = WorktreeRegion::resolve(&root).unwrap();
        let holder = Holder {
            kind: "run",
            id: "probe".into(),
            name: "Recovery".into(),
            status: "recovering",
        };
        let admission = runs.worktree_admission_for_test();
        tokio::time::timeout(Duration::from_secs(15), async {
            while admission
                .try_exclusive(region.clone(), holder.clone())
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        rollback_and_restore(&root, &fixture.database, runs, request);
    });
}

/// Observe the real transport, not the number of optimistic rows in a chat view.
#[test]
fn managed_chat_duplicate_after_acceptance_does_not_send_a_second_prompt() {
    run_test(async {
        let fixture = Fixture::stopped();
        install_admission_observer(&fixture).await;
        let sessions = &fixture.sessions;
        let start = StartManagedRequest {
            intent_id: "draft-42".into(),
            agent_ref: "official/ora-space.observer".into(),
            model: None,
        };
        let first = sessions.start_managed(start.clone()).await.expect("start");
        let second = sessions
            .start_managed(start.clone())
            .await
            .expect("reconcile created");
        assert_eq!(first.session.id, second.session.id);
        let chat = sessions
            .managed_repo()
            .managed_for_intent("draft-42")
            .unwrap()
            .unwrap();
        assert_eq!(first.session.workspace_id, chat.workspace_id);
        let cwd = crate::managed_chat::verified(&sessions.managed.root, &chat).unwrap();
        let request = PromptSessionRequest {
            queued: false,
            managed_intent_id: Some(start.intent_id.clone()),
            message_id: None,
            session_id: first.session.id.clone(),
            prompt: vec![agent_client_protocol_schema::v1::ContentBlock::Text(
                agent_client_protocol_schema::v1::TextContent::new("first turn"),
            )],
            model: None,
            record_prompt: None,
            selected_skills: vec![],
        };
        let mut stream = sessions.prompt(request.clone()).await.expect("first send");
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(event) = stream.recv().await {
                event.expect("prompt event");
            }
        })
        .await
        .expect("settled");
        assert!(sessions.prompt(request).await.is_err());
        assert!(sessions.start_managed(start).await.is_err());
        assert_eq!(
            sessions
                .managed_repo()
                .managed_for_intent("draft-42")
                .unwrap()
                .unwrap()
                .delivery,
            "accepted"
        );
        // The observer completed with EndTurn and no text. Even if the receipt
        // is lost, durable completion must not require manual confirmation.
        rusqlite::Connection::open(&fixture.database)
            .unwrap()
            .execute(
                "UPDATE managed_chats SET delivery='unknown' WHERE intent_id='draft-42'",
                [],
            )
            .unwrap();
        sessions
            .list_managed(ListManagedRequest { measure: None })
            .await
            .unwrap();
        assert_eq!(
            sessions
                .managed_repo()
                .managed_for_intent("draft-42")
                .unwrap()
                .unwrap()
                .delivery,
            "accepted"
        );
        let gateway = fixture.plugins.gateway();
        let plugin = ora_domain::PluginId::parse("official/ora-space.observer").unwrap();
        let lease = gateway
            .ensure_running(&plugin, Duration::from_secs(15))
            .await
            .unwrap();
        let frames = lease
            .invoke("probe/snapshot", serde_json::json!({}))
            .await
            .unwrap();
        let frames = frames.as_array().unwrap();
        let count = |method: &str| {
            frames
                .iter()
                .filter(|f| f["params"]["method"] == method)
                .count()
        };
        assert_eq!(count("session/new"), 1);
        assert_eq!(count("session/prompt"), 1);
        let created = frames
            .iter()
            .find(|f| f["params"]["method"] == "session/new")
            .unwrap();
        assert_eq!(
            std::path::Path::new(created["params"]["params"]["cwd"].as_str().unwrap()),
            cwd
        );
    });
}

#[test]
fn managed_chat_reconciles_only_proven_replies_and_closes_ambiguous_intents_without_replay() {
    run_test(async {
        let fixture = Fixture::stopped();
        install_admission_observer(&fixture).await;
        let sessions = &fixture.sessions;
        let first = sessions
            .start_managed(StartManagedRequest {
                intent_id: "unresolved".into(),
                agent_ref: "official/ora-space.observer".into(),
                model: None,
            })
            .await
            .unwrap();
        let id = first.session.id;
        let repo = sessions.managed_repo();
        let delivery = || {
            repo.managed_for_intent("unresolved")
                .unwrap()
                .unwrap()
                .delivery
        };
        assert!(repo.mark_managed_sending("unresolved", &id).unwrap());
        let request = PromptSessionRequest {
            queued: false,
            managed_intent_id: None,
            message_id: None,
            session_id: id.clone(),
            prompt: vec![agent_client_protocol_schema::v1::ContentBlock::Text(
                agent_client_protocol_schema::v1::TextContent::new("reply for receipt"),
            )],
            model: None,
            record_prompt: None,
            selected_skills: vec![],
        };
        let inventory = || sessions.list_managed(ListManagedRequest { measure: None });
        inventory().await.unwrap();
        assert_eq!(delivery(), "unknown");
        assert!(sessions.prompt(request.clone()).await.is_err());
        let ack = |intent: &str| {
            sessions.acknowledge_managed(AcknowledgeManagedRequest {
                session_id: id.clone(),
                intent_id: intent.into(),
            })
        };
        assert!(ack("wrong").await.is_err());
        ack("unresolved").await.unwrap();
        assert_eq!(delivery(), "acknowledged");
        let mut replay = request.clone();
        replay.managed_intent_id = Some("unresolved".into());
        assert!(sessions.prompt(replay.clone()).await.is_err());
        let mut stream = sessions.prompt(request).await.unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(event) = stream.recv().await {
                event.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(delivery(), "acknowledged");
        // Simulate loss of only the receipt with the completed reply still durable.
        rusqlite::Connection::open(&fixture.database)
            .unwrap()
            .execute(
                "UPDATE managed_chats SET delivery='unknown' WHERE intent_id='unresolved'",
                [],
            )
            .unwrap();
        inventory().await.unwrap();
        assert_eq!(delivery(), "accepted");
        assert!(sessions.prompt(replay).await.is_err());
    });
}
