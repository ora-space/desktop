use super::*;
use pretty_assertions::assert_eq;

/// Without a parked edit, downstream failure restarts the entire failed member's container.
#[test]
fn ordinary_resume_retries_an_absorbed_failure_without_a_debug_edit() {
    run_test(async {
        let f = batch_graph(Arc::new(NoSessions), true);
        let owner = active(&f, "iter").id;
        complete(&f, "sibling", "ok");
        let fail = |node: &str| {
            f.engine
                .fail_node(
                    &f.run_id,
                    &active(&f, node).id,
                    NodeFailure::new(NodeFailureKind::Session, "failed"),
                )
                .unwrap();
        };
        fail("member");
        for value in ["two", "three", "four", "five"] {
            complete(&f, "member", value);
        }
        assert_eq!(
            payload(&f).variable_pool.values["iter.failed_count"],
            json!(1)
        );
        fail("consumer");
        assert_eq!(
            f.engine.resume_from_failure(&f.run_id).unwrap(),
            ora_application::ResumeWorkflowRunResult::Resumed
        );
        assert_eq!(dispatched(&f.executor, "member"), 6);
        assert_ne!(active(&f, "iter").id, owner);
        assert_eq!(active(&f, "member").iteration, Some(0));
        let expected = ["one", "two", "three", "four", "five"];
        for value in expected {
            complete(&f, "member", value);
        }
        let values = payload(&f).variable_pool.values;
        assert_eq!(values["iter.failed_count"], json!(0));
        assert_eq!(values["iter.output"], json!(expected));
        for value in expected {
            complete(&f, "consumer", value);
        }
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
    });
}

/// A completed owner must reopen on an explicit recovery after the run failed during quiescence.
#[test]
fn ordinary_resume_replays_a_parked_member_before_dispatching_its_consumer() {
    run_test(park_and_recover(false, false));
}

#[test]
fn ordinary_resume_preserves_a_settled_failure_in_the_replay_prefix() {
    run_test(park_and_recover(true, false));
}

#[test]
fn editing_the_failed_sibling_keeps_the_reactivated_foreach_in_scope() {
    run_test(park_and_recover(false, true));
}

async fn park_and_recover(failed_prefix: bool, debug_sibling: bool) {
    let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
    let f = if debug_sibling {
        let mut graph = batch_definition(true);
        graph["nodes"][2]["data"]["agentConfig"]["skills"] =
            json!([{"skillId":"local:parked-member","enabled":true}]);
        let f = Fixture::with_inputs(
            barrier.clone(),
            &graph.to_string(),
            [
                ("items".into(), json!(["a", "b", "c", "d", "e"])),
                ("objects".into(), json!([{"label":"new"}])),
            ]
            .into(),
        );
        f.install_debug_skill("parked-member");
        f
    } else {
        batch_graph(barrier.clone(), true)
    };
    let owner = active(&f, "iter").id;
    let first_row = active(&f, "member").id;
    if failed_prefix {
        f.engine
            .fail_node(
                &f.run_id,
                &first_row,
                NodeFailure::new(NodeFailureKind::Session, "absorbed"),
            )
            .unwrap();
    } else {
        complete(&f, "member", "one");
    }
    let sibling = active(&f, "sibling");
    evidence(&f, &sibling, &payload(&f).variable_pool);
    complete(&f, "member", "two");
    let third = active(&f, "member");
    evidence(&f, &third, &payload(&f).variable_pool);
    for value in ["old3", "old4", "old5"] {
        complete(&f, "member", value);
    }
    let consumer = active(&f, "consumer");
    bind(&f, &consumer);
    let preview = f.preview(third.id.as_ref(), 0);
    let (op, ()) = tokio::join!(
        f.coordinator.commit(f.commit_request(&preview, "park")),
        async {
            barrier.entered.notified().await;
            f.engine
                .fail_node(
                    &f.run_id,
                    &active(&f, "sibling").id,
                    NodeFailure::new(NodeFailureKind::Session, "independent"),
                )
                .unwrap();
            barrier.release.notify_one();
        }
    );
    assert_eq!(
        op.unwrap().phase,
        WorkflowDebugPhase::Applied { revision: 1 }
    );
    assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
    assert_eq!(f.row("iter").status, WorkflowNodeStatus::Succeeded);
    assert_eq!(
        payload(&f).variable_pool.values["iter.output"],
        if failed_prefix {
            json!(["two", "old3", "old4", "old5"])
        } else {
            json!(["one", "two", "old3", "old4", "old5"])
        }
    );
    assert_eq!(dispatched(&f.executor, "member"), 5);
    if debug_sibling {
        f.defer_debug_skill("member", "parked-member");
        let edit = f.preview(sibling.id.as_ref(), 1);
        for node in ["sibling", "iter", "member", "next", "consumer"] {
            assert!(edit.impact.schedule.iter().any(|id| id == node));
        }
        let request = f.commit_request(&edit, "fix-independent");
        let dependencies = f.store.effective_claim_dependencies(&request).unwrap();
        assert!(
            f.store
                .effective_scripts_for_preview(f.run_id.as_ref(), &edit.preview_id)
                .unwrap()
                .is_empty()
        );
        for node in ["member", "consumer"] {
            assert!(dependencies.node_ids.contains(node));
        }
        let rejected = f.coordinator.commit(request.clone()).await.unwrap_err();
        assert_eq!(rejected.public_error().code(), "workflow_skill_not_found");
        assert!(f.store.existing_operation(&request).unwrap().is_none());
        f.restore_debug_skill_file("parked-member");
        f.coordinator.commit(request).await.unwrap();
        complete(&f, "sibling", "recovered");
        assert_eq!(f.run_status(), WorkflowRunStatus::Running);
    } else {
        assert_eq!(
            f.engine.resume_from_failure(&f.run_id).unwrap(),
            ora_application::ResumeWorkflowRunResult::Resumed
        );
    }
    assert_eq!(active(&f, "iter").id, owner);
    for (index, item, value) in [(2, "c", "new3"), (3, "d", "new4"), (4, "e", "new5")] {
        let row = active(&f, "member");
        assert_eq!(row.iteration, Some(index));
        assert_eq!(payload(&f).variable_pool.values["iter.item"], json!(item));
        assert!(!payload(&f).variable_pool.values.contains_key("iter.output"));
        assert_eq!(dispatched(&f.executor, "consumer"), 1);
        let graph = f
            .store
            .revised_graph(f.run_id.as_ref(), row.id.as_ref())
            .unwrap()
            .unwrap();
        assert_eq!(
            graph
                .node("member")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .prompt,
            "new"
        );
        complete(&f, "member", value);
    }
    assert_eq!(dispatched(&f.executor, "member"), 8);
    let records = f.executor.records();
    let dispatch = records
        .iter()
        .rev()
        .find(|r| r.node_id == "consumer")
        .unwrap();
    let input: WorkflowRunPayload =
        serde_json::from_str(dispatch.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        input.variable_pool.values["iter.output"],
        if failed_prefix {
            json!(["two", "new3", "new4", "new5"])
        } else {
            json!(["one", "two", "new3", "new4", "new5"])
        }
    );
    if !debug_sibling {
        complete(&f, "sibling", "recovered");
    }
    assert_eq!(
        payload(&f).variable_pool.values["iter.failed_count"],
        json!(u32::from(failed_prefix))
    );
    assert!(
        node_runs(&f.pool, &f.run_id)
            .iter()
            .any(|row| row.id == first_row)
    );
    for _ in input.variable_pool.values["iter.output"]
        .as_array()
        .unwrap()
    {
        complete(&f, "consumer", "ok");
    }
    assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
}

/// A projection failure after real quiescence cannot replace an independently committed outcome.
#[test]
fn projection_failure_preserves_the_independent_error_and_finish_time() {
    run_test(async {
        let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
        let f = batch_graph(barrier.clone(), true);
        let target = active(&f, "member");
        bind(&f, &target);
        evidence(&f, &target, &payload(&f).variable_pool);
        let preview = f.preview(target.id.as_ref(), 0);
        let load = || {
            SqliteWorkflowRunRepository::new(f.pool.clone())
                .find_run(&f.run_id)
                .unwrap()
                .unwrap()
        };
        let (receipt, prior) = tokio::join!(
            f.coordinator
                .commit(f.commit_request(&preview, "lost-evidence")),
            async {
                barrier.entered.notified().await;
                f.engine
                    .fail_node(
                        &f.run_id,
                        &active(&f, "sibling").id,
                        NodeFailure::new(NodeFailureKind::Session, "independent"),
                    )
                    .unwrap();
                rusqlite::Connection::open(f._temp.path().join("repository.sqlite3")).unwrap().execute(
                "DELETE FROM workflow_debug_documents WHERE node_run_id=?1 AND kind='dispatch'",[target.id.as_ref()]).unwrap();
                let prior = load();
                barrier.release.notify_one();
                prior
            }
        );
        assert!(
            matches!(receipt.unwrap().phase,WorkflowDebugPhase::StopFailed{ reason,.. } if reason.contains("missing_input_evidence"))
        );
        let after = load();
        assert_eq!(after.status, WorkflowRunStatus::Failed);
        assert_eq!(
            (after.error, after.finished_at),
            (prior.error, prior.finished_at)
        );
        assert_eq!(dispatched(&f.executor, "member"), 1);
    });
}

/// A parked Condition edit retires its own item's route but preserves the settled prefix.
#[test]
fn terminal_condition_replay_keeps_only_prior_item_routes() {
    run_test(async {
        let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
        let f = Fixture::with_inputs(
            barrier.clone(),
            &route_graph(),
            [("items".into(), json!(["a", "a"]))].into(),
        );
        complete(&f, "fix", "first");
        let fix = active(&f, "fix");
        bind(&f, &fix);
        let gate = node_runs(&f.pool, &f.run_id)
            .into_iter()
            .find(|r| r.node_id == "gate" && r.iteration == Some(1))
            .unwrap();
        let preview = f.coordinator.preview(serde_json::from_value(json!({"runId":f.run_id.as_ref(),"nodeRunId":gate.id.as_ref(),"baseRevision":0,"patch":[{"op":"replace","path":"/cases/0/conditions/0/value","value":"b"}]})).unwrap()).unwrap();
        let before = payload(&f).iteration_condition_decisions;
        assert_eq!(before["gate#1"], "match");
        let (op, ()) = tokio::join!(
            f.coordinator
                .commit(f.commit_request(&preview, "retire-route")),
            async {
                barrier.entered.notified().await;
                f.engine
                    .fail_node(
                        &f.run_id,
                        &active(&f, "sibling").id,
                        NodeFailure::new(NodeFailureKind::Session, "independent"),
                    )
                    .unwrap();
                barrier.release.notify_one();
            }
        );
        assert_eq!(
            op.unwrap().phase,
            WorkflowDebugPhase::Applied { revision: 1 }
        );
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
        let routes = payload(&f).iteration_condition_decisions;
        assert_eq!(routes["gate#0"], before["gate#0"]);
        assert!(!routes.contains_key("gate#1"));
    });
}

/// A retained prefix script must be confirmed only if some later item can still dispatch it.
/// Drive the reverse race with the recording engine, then exercise the real WorkflowRuns APIs.
#[test]
fn parked_foreach_script_confirmation_stops_at_the_last_item() {
    use crate::test_backend::backend_paths;
    use crate::workflow::run::script::{AdapterError, ResolvedInterpreter};
    use ora_contracts::{
        ConfirmWorkflowRunScriptsRequest, PreviewWorkflowRunScriptConfirmationRequest,
        WorkflowDebugSelection, WorkflowScriptNodeConfirmation,
    };
    use std::path::PathBuf;

    run_test(async {
        for item_count in [1, 2] {
            let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
            let mut graph = batch_definition(true);
            graph["nodes"].as_array_mut().unwrap().push(json!({
                "id":"prefix","parentId":"iter","data":{"kind":"script","scriptConfig":{
                    "runtime":"javascript","source":{"kind":"workspaceFile","path":"scripts/prefix.js"},
                    "outputs":[{"name":"val","valueType":"string"}]
                }}
            }));
            for edge in graph["edges"].as_array_mut().unwrap() {
                if edge["source"] == "iter" && edge["target"] == "member" {
                    edge["target"] = json!("prefix");
                }
            }
            graph["edges"]
                .as_array_mut()
                .unwrap()
                .push(json!({"source":"prefix","target":"member"}));
            let temp = tempfile::tempdir().unwrap();
            let backend = crate::Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let pool = runs.pool_for_test().clone();
            let items: Vec<_> = (0..item_count)
                .map(|index| json!(index.to_string()))
                .collect();
            let f = Fixture::with_storage(
                barrier.clone(),
                &graph.to_string(),
                [
                    ("items".into(), json!(items)),
                    ("objects".into(), json!([{"label":"new"}])),
                ]
                .into(),
                temp,
                pool,
            );
            let dir = f._temp.path().join("fixture-project").join("scripts");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("prefix.js"),
                "function main() { return { val: 'original' }; }",
            )
            .unwrap();
            let sibling = active(&f, "sibling");
            evidence(&f, &sibling, &payload(&f).variable_pool);
            let mut selected = None;
            for _ in 0..item_count {
                let prefix = active(&f, "prefix");
                f.engine
                    .complete_node(
                        &f.run_id,
                        &prefix.id,
                        Some("prefix".into()),
                        Some(json!({"val":"prefix"})),
                        None,
                        vec![],
                    )
                    .unwrap();
                let rows = node_runs(&f.pool, &f.run_id);
                let member = rows
                    .iter()
                    .find(|row| {
                        row.node_id == "member" && row.status == WorkflowNodeStatus::Running
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        panic!(
                            "member did not dispatch: {:?}",
                            rows.iter()
                                .map(|row| (&row.node_id, row.status, &row.error))
                                .collect::<Vec<_>>()
                        )
                    });
                if selected.is_none() {
                    evidence(&f, &member, &payload(&f).variable_pool);
                    selected = Some(member.id.clone());
                }
                complete(&f, "member", "old");
            }
            bind(&f, &active(&f, "consumer"));
            let selected = selected.unwrap();
            let first = f.preview(selected.as_ref(), 0);
            let (parked, ()) = tokio::join!(
                f.coordinator.commit(f.commit_request(&first, "park")),
                async {
                    barrier.entered.notified().await;
                    f.engine
                        .fail_node(
                            &f.run_id,
                            &sibling.id,
                            NodeFailure::new(NodeFailureKind::Session, "independent"),
                        )
                        .unwrap();
                    barrier.release.notify_one();
                }
            );
            assert_eq!(
                parked.unwrap().phase,
                WorkflowDebugPhase::Applied { revision: 1 }
            );
            assert_eq!(f.run_status(), WorkflowRunStatus::Failed);

            // The recording engine builds history locally; exercise imported-workflow confirmation on the parked state.
            let db = rusqlite::Connection::open(f._temp.path().join("ora.sqlite3")).unwrap();
            db.execute(
                "UPDATE workflows SET origin='file_import' WHERE id='workflow-1'",
                [],
            )
            .unwrap();
            db.execute(
                "UPDATE workflow_snapshots SET origin='file_import' WHERE workflow_id='workflow-1'",
                [],
            )
            .unwrap();

            let original = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    run_id: f.run_id.to_string(),
                    intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Restart),
                    snapshot_id: None,
                    preview_id: None,
                    rollback: None,
                })
                .unwrap();
            assert_eq!(original.scripts.len(), 1);
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                run_id: f.run_id.to_string(),
                intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Restart),
                snapshot_id: None,
                preview_id: None,
                rollback: None,
                resume_plan_fingerprint: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "prefix".into(),
                    fingerprint: original.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            // The old approved file changed after the retained last item completed.
            std::fs::write(
                dir.join("prefix.js"),
                "function main() { return { val: 'updated' }; }",
            )
            .unwrap();
            let edit = ora_contracts::PreviewWorkflowDebugRequest {
                run_id: f.run_id.to_string(),
                selection: WorkflowDebugSelection::NodeRunId(sibling.id.to_string()),
                base_revision: 1,
                patch: vec![ora_contracts::WorkflowDebugPatch::Replace {
                    path: "/agentConfig/prompt".into(),
                    value: json!("fixed"),
                }],
            };
            runs.set_interpreter_probe_for_test(|_| {
                Err(AdapterError::InterpreterNotFound {
                    runtime: "javascript",
                })
            });
            if item_count == 2 {
                let rejected = runs.debug_preview(edit.clone()).unwrap_err();
                assert_eq!(
                    rejected.public_error().code(),
                    "workflow_script_interpreter_not_found"
                );
                runs.set_interpreter_probe_for_test(|runtime| {
                    Ok(ResolvedInterpreter {
                        program: PathBuf::from(runtime.as_str()),
                        prefix_args: Vec::new(),
                        display_name: runtime.as_str().into(),
                    })
                });
            }
            let preview = runs.debug_preview(edit).unwrap();
            let material = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    run_id: f.run_id.to_string(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: Some(preview.preview_id.clone()),
                    rollback: None,
                })
                .unwrap();
            let request = f.commit_request(&preview, "recover");
            if item_count == 1 {
                assert!(material.scripts.is_empty());
                assert_eq!(
                    runs.debug_commit(request).await.unwrap().phase,
                    WorkflowDebugPhase::Applied { revision: 2 }
                );
            } else {
                assert_eq!(material.scripts.len(), 1);
                assert_eq!(material.scripts[0].node_id, "prefix");
                let rejected = runs.debug_commit(request.clone()).await.unwrap_err();
                assert_eq!(
                    rejected.public_error().code(),
                    "workflow_script_origin_blocked"
                );
                assert!(f.store.existing_operation(&request).unwrap().is_none());
            }
            drop(backend);
        }
    });
}
