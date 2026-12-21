use super::*;
use pretty_assertions::assert_eq;

/// B owns the collection. A starts at item entry or waits for B to commit.
fn batch(collect: &str, a_predecessor: &str) -> Fixture {
    let agent = |id: &str| {
        json!({"id":id,"parentId":"iter","data":{"kind":"agent",
            "agentConfig":{"prompt":"old","executor":{"agentCli":"c","modelId":"m"},
                "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0}}}})
    };
    let mut b = agent("b");
    if collect == "structured_output" {
        b["data"]["agentConfig"]["outputContract"] = json!({"type":"structured",
                "textExposure":"includeFinalText","schema":{"type":"object"}});
    }
    let graph = json!({"nodes":[
            {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[string]"}]}},
            {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","items"],"collectSelector":["b",collect],"errorStrategy":"continue"}}},
            agent("a"),b],
            "edges":[{"source":"start","target":"iter"},{"source":a_predecessor,"target":"a"},{"source":"iter","target":"b"}]});
    Fixture::with_inputs(
        Arc::new(NoSessions),
        &graph.to_string(),
        [("items".into(), json!(["first", "second"]))].into(),
    )
}

/// A retained producer can finish after its peer's dispatch. The next item overwrites
/// the same variable before the user returns to edit the first item.
#[test]
fn foreach_reuses_the_parallel_producers_committed_item_output() {
    run_test(async {
        let f = batch("output", "iter");
        let selected = active(&f, "a");
        evidence(&f, &selected, &payload(&f).variable_pool);
        complete(&f, "a", "old");
        let retained = active(&f, "b");
        complete(&f, "b", "first B");
        complete(&f, "a", "old");
        complete(&f, "b", "second B");

        let preview = f.preview(selected.id.as_ref(), 0);
        assert!(preview.impact.keep.contains(&retained.id.to_string()));
        f.coordinator
            .commit(f.commit_request(&preview, "parallel"))
            .await
            .unwrap();
        complete(&f, "a", "edited");
        assert_eq!(
            payload(&f).iteration_ledger["iter"][&0].to_envelope()["output"],
            json!("first B")
        );
        complete(&f, "a", "edited again");
        complete(&f, "b", "new second B");
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
        assert_eq!(
            payload(&f).variable_pool.values["iter.output"],
            json!(["first B", "new second B"])
        );
        assert_eq!(
            (dispatched(&f.executor, "a"), dispatched(&f.executor, "b")),
            (4, 3)
        );
        let old = f
            .store
            .attempt(&ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: f.run_id.to_string(),
                node_run_id: selected.id.to_string(),
            })
            .unwrap();
        assert!(old.superseded);
    });
}

/// The original structured value is provable only if the first item settled
/// successfully. B's final text is different, and the live pool belongs to item two.
#[test]
fn foreach_preview_keeps_a_proven_object_or_recomputes_its_producer() {
    for settled in [true, false] {
        run_test(async {
            let f = batch("structured_output", "iter");
            let selected = active(&f, "a");
            let producer = active(&f, "b");
            evidence(&f, &selected, &payload(&f).variable_pool);
            let publish = |value| {
                f.engine
                    .complete_node(
                        &f.run_id,
                        &active(&f, "b").id,
                        Some("final text".into()),
                        Some(json!({"value":value})),
                        None,
                        vec![],
                    )
                    .unwrap()
            };
            publish(1);
            if settled {
                complete(&f, "a", "old");
            } else {
                f.engine
                    .fail_node(
                        &f.run_id,
                        &selected.id,
                        NodeFailure::new(NodeFailureKind::Session, "first failed"),
                    )
                    .unwrap();
            }
            complete(&f, "a", "second");
            publish(2);
            let preview = f.preview(selected.id.as_ref(), 0);
            assert_eq!(
                preview.impact.keep.contains(&producer.id.to_string()),
                settled
            );
            assert_eq!(
                preview.impact.invalidate.contains(&producer.id.to_string()),
                !settled
            );
            if !settled {
                assert!(preview.impact.schedule.contains(&"b".to_owned()));
            }
            f.coordinator
                .commit(f.commit_request(&preview, "recompute"))
                .await
                .unwrap();
            complete(&f, "a", "edited");
            if !settled {
                publish(3);
            }
            complete(&f, "a", "edited again");
            publish(4);
            let first = if settled { 1 } else { 3 };
            assert_eq!(
                payload(&f).variable_pool.values["iter.output"],
                json!([{"value":first},{"value":4}])
            );
            assert_eq!(
                (dispatched(&f.executor, "a"), dispatched(&f.executor, "b")),
                (4, if settled { 3 } else { 4 })
            );
            let old = f
                .store
                .attempt(&ora_contracts::GetWorkflowDebugAttemptRequest {
                    run_id: f.run_id.to_string(),
                    node_run_id: producer.id.to_string(),
                })
                .unwrap();
            assert_eq!(old.superseded, !settled);
            assert_eq!(old.output.as_deref(), Some("final text"));
        });
    }
}

/// A's dispatch records both B's success and a value in the shared pool. Until
/// this item settles, neither fact binds the structured value to B's attempt.
#[test]
fn foreach_preview_recomputes_a_collection_known_only_from_the_dispatch_snapshot() {
    run_test(async {
        let f = batch("structured_output", "b");
        let producer = active(&f, "b");
        f.engine
            .complete_node(
                &f.run_id,
                &producer.id,
                Some("text".into()),
                Some(json!({"value":1})),
                None,
                vec![],
            )
            .unwrap();
        let target = active(&f, "a");
        let pool = payload(&f).variable_pool;
        assert_eq!(pool.values["b.structured_output"], json!({"value":1}));
        evidence(&f, &target, &pool);
        bind(&f, &target);

        let preview = f.preview(target.id.as_ref(), 0);
        assert!(preview.impact.invalidate.contains(&producer.id.to_string()));
        assert!(preview.impact.schedule.iter().any(|node| node == "b"));
    });
}

/// A parked item retains a successful prefix when a snapshot resumes it with a shorter source.
#[test]
fn shortened_source_keeps_current_foreach_script_in_run_wave() {
    run_test(async {
        let barrier = Arc::new(super::super::super::lifecycle::StopBarrier::default());
        let agent = |id| {
            json!({"id":id,"data":{"kind":"agent","agentConfig":{
            "executor":{"agentCli":"c","modelId":"m"},"prompt":"work","retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0}}}})
        };
        let mut member = agent("member");
        member["parentId"] = json!("iter");
        let mut tail = agent("tail");
        tail["parentId"] = json!("iter");
        let mut graph = json!({
            "nodes":[{"id":"start","data":{"kind":"start","inputVariables":[
                {"name":"items","valueType":"array[string]"},{"name":"short","valueType":"array[string]"}]}},
                agent("sibling"),
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{
                    "iteratorSelector":["start","items"],"collectSelector":["tail","output"],
                    "maxIterations":5,"errorStrategy":"continue"
                }}},member,{"id":"script","parentId":"iter","data":{"kind":"script","scriptConfig":{
                    "runtime":"javascript","source":{"kind":"inline","code":"function main() { return { val: 'ok' }; }"},
                    "outputs":[{"name":"val","valueType":"string"}]
                }}},tail],
            "edges":[{"source":"start","target":"sibling"},{"source":"start","target":"iter"},
                {"source":"iter","target":"member"},{"source":"member","target":"script"},
                {"source":"script","target":"tail"}]
        });
        let f = Fixture::with_inputs(
            barrier.clone(),
            &json!({"schemaVersion":3,"graph":graph}).to_string(),
            [
                ("items".into(), json!(["first", "second"])),
                ("short".into(), json!(["first"])),
            ]
            .into(),
        );
        let owner = active(&f, "iter").id;
        let finish_script = || {
            let script = active(&f, "script");
            f.engine
                .complete_node(
                    &f.run_id,
                    &script.id,
                    Some("ok".into()),
                    Some(json!({"val":"ok"})),
                    None,
                    vec![],
                )
                .unwrap();
            script
        };
        complete(&f, "member", "first");
        finish_script();
        complete(&f, "tail", "first");
        let kept = active(&f, "member");
        assert_eq!(kept.iteration, Some(1));
        complete(&f, "member", "second");
        let script = finish_script();
        bind(&f, &active(&f, "tail"));
        let edit = f
            .coordinator
            .preview(
                serde_json::from_value(json!({
                    "runId":f.run_id,"nodeRunId":script.id,"baseRevision":0,
                    "patch":[{"op":"replace","path":"/scriptConfig/source","value":{
                        "kind":"inline","code":"function main() { return { val: 'edited' }; }"
                    }}]
                }))
                .unwrap(),
            )
            .unwrap();
        assert!(edit.impact.keep.contains(&kept.id.to_string()));
        let (applied, ()) = tokio::join!(
            f.coordinator.commit(f.commit_request(&edit, "park")),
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
            applied.unwrap().phase,
            WorkflowDebugPhase::Applied { revision: 1 }
        );
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);

        graph["nodes"][2]["data"]["iterationConfig"]["iteratorSelector"] =
            json!(["start", "short"]);
        use crate::workflow::run::{snapshot_switch, snapshot_switch_tests::publish_version};
        publish_version(
            &f.pool,
            "snapshot-2",
            "v2",
            &json!({"schemaVersion":3,"graph":graph}).to_string(),
            50,
        );
        let context = snapshot_switch::load_context(&f.pool, &f.run_id).unwrap();
        let target = context.published.as_ref().unwrap();
        let basis = snapshot_switch::check_switch(&f.pool, &context, target).unwrap();
        SqliteWorkflowRunEngineRepository::new(f.pool.clone())
            .snapshot_resume(
                &context.run,
                &context.current,
                target,
                Some((&basis, &Default::default())),
                52,
            )
            .unwrap()
            .unwrap();
        assert_eq!(active(&f, "iter").id, owner);
        assert!(
            node_runs(&f.pool, &f.run_id)
                .iter()
                .any(|row| row.id == kept.id && row.status == WorkflowNodeStatus::Succeeded)
        );
        assert_eq!(
            payload(&f).variable_pool.values["start.short"],
            json!(["first"])
        );
        let scripts = f
            .store
            .effective_scripts_for_run_wave(f.run_id.as_ref())
            .unwrap();
        assert_eq!(
            scripts
                .iter()
                .map(|entry| entry.node.id.as_str())
                .collect::<Vec<_>>(),
            ["script"]
        );
        // The recording fixture constructed the accepted snapshot with a local origin. Model
        // an imported historical run with a missing confirmation record, then exercise the
        // production run-wave and exact per-attempt gates against its persisted state.
        use crate::workflow::run::script::{
            ConfirmedScriptExecutionGate, compute_node_fingerprint,
        };
        use ora_application::{ScriptExecutionGate, WorkflowGraph, WorkflowRunWavePayload};
        let db = rusqlite::Connection::open(f._temp.path().join("repository.sqlite3")).unwrap();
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
        drop(db);
        let repo = SqliteWorkflowRunEngineRepository::new(f.pool.clone());
        let context = repo.find_execution_context(&f.run_id).unwrap().unwrap();
        let live_graph = WorkflowGraph::parse(&target.graph).unwrap();
        assert!(!context.workflow_origin.is_local());
        let gate = Arc::new(ConfirmedScriptExecutionGate::new(f.pool.clone()));
        let wave = WorkflowRunWavePayload::new(context.run.payload.as_deref());
        assert_eq!(
            gate.check_run_wave(&context, &live_graph, &wave)
                .unwrap_err()
                .kind,
            NodeFailureKind::ScriptOriginBlocked
        );
        let script_node = &scripts[0].node;
        assert_eq!(
            gate.check_dispatch(&context, script_node).unwrap_err().kind,
            NodeFailureKind::ScriptOriginBlocked
        );
        let fingerprint = compute_node_fingerprint(script_node, None).unwrap();
        ora_db::SqliteWorkflowScriptConfirmationRepository::new(f.pool.clone())
            .confirm_all(
                &context.run.workflow_id,
                f.run_id.as_ref(),
                &[("script".into(), fingerprint)],
                53,
            )
            .unwrap();
        assert_eq!(
            gate.check_run_wave(&context, &live_graph, &wave).unwrap(),
            Some(())
        );
        gate.check_dispatch(&context, script_node).unwrap();

        let engine = WorkflowRunEngine::with_run_events(
            repo,
            f.executor.clone(),
            UuidWorkflowNodeRunIdGenerator::new(),
            SystemClock,
            f.run_events.clone(),
        )
        .with_script_gate(gate);
        engine.resume(&f.run_id).unwrap();
        assert_eq!(active(&f, "script").iteration, Some(1));
        engine
            .complete_node(
                &f.run_id,
                &active(&f, "script").id,
                Some("ok".into()),
                Some(json!({"val":"ok"})),
                None,
                vec![],
            )
            .unwrap();
        // A settled script in this sole remaining item has no further dispatch obligation.
        let db = rusqlite::Connection::open(f._temp.path().join("repository.sqlite3")).unwrap();
        db.execute(
            "DELETE FROM workflow_script_confirmations WHERE node_id='script'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(
            f.store
                .effective_scripts_for_run_wave(f.run_id.as_ref())
                .unwrap()
                .is_empty()
        );
        for (node, output) in [("tail", "second"), ("sibling", "ok")] {
            engine
                .complete_node(
                    &f.run_id,
                    &active(&f, node).id,
                    Some(output.into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();
        }
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
        assert!(
            f.store
                .effective_scripts_for_run_wave(f.run_id.as_ref())
                .unwrap()
                .is_empty()
        );
    });
}
