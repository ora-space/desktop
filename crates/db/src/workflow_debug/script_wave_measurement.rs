use super::*;
use pretty_assertions::assert_eq;
use std::time::{Duration, Instant};

/// A completed foreach member must not settle the live container or a root script.
#[test]
fn wave_scope_ignores_foreach_member_history_and_observes_current_settlement() {
    let (_temp, _, store) = fixture();
    seed_foreach(&store, /*count*/ 30);
    let ids = || {
        store
            .effective_scripts_for_run_wave("other")
            .unwrap()
            .into_iter()
            .map(|entry| entry.node.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(), vec!["script"]);
    store
        .pool
        .with_connection(|db| {
            db.execute(
                "UPDATE workflow_node_runs SET status=2 WHERE id='container'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(ids(), Vec::<String>::new());
}

/// Measures the actual SQLite-backed wave scope as the foreach ledger grows.
/// Run this fixture on each revision with --ignored --nocapture in the same build profile.
#[test]
#[ignore = "manual wave scope timing measurement"]
fn foreach_wave_scope_read_growth() {
    for count in [0, 30, 100, 300, 1000] {
        let (_temp, _, store) = fixture();
        seed_foreach(&store, count);
        let mut samples = Vec::new();
        for _ in 0..200 {
            let start = Instant::now();
            let entries = store.effective_scripts_for_run_wave("other").unwrap();
            samples.push(start.elapsed());
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].node.id, "script");
        }
        samples.sort_unstable();
        let mean = samples.iter().sum::<Duration>() / samples.len() as u32;
        println!(
            "{count:4} members: median {:?}, mean {:?}",
            samples[samples.len() / 2],
            mean
        );
    }
}

/// Seeds a running foreach, its persisted input and ledger, and a preserved root script.
fn seed_foreach(store: &WorkflowDebugStore, count: u32) {
    let config = json!({"runtime":"javascript","source":{"kind":"inline","code":"// script"},"outputs":[{"name":"val","valueType":"string"}]});
    let graph = json!({
        "nodes": [
            {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[string]"}]}},
            {"id":"prefix","data":{"kind":"script","scriptConfig":config}},
            {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","items"],"collectSelector":["script","val"]}}},
            {"id":"script","parentId":"iter","data":{"kind":"script","scriptConfig":config}},
            {"id":"out","data":{"kind":"output","outputs":[{"name":"result","variableSelector":["iter","output"]}]}}
        ],
        "edges": [
            {"source":"start","target":"prefix"},{"source":"prefix","target":"iter"},
            {"source":"iter","target":"script"},{"source":"iter","target":"out"}
        ]
    });
    store
        .pool
        .with_connection(|db| {
            bind_graph(db, graph)?;
            insert_attempt(db, "start", "start", "start", /*index*/ None)?;
            db.execute(
                "UPDATE workflow_node_runs SET status=2 WHERE id='start'",
                [],
            )?;
            insert_attempt(db, "prefix", "prefix", "script", /*index*/ None)?;
            db.execute(
                "UPDATE workflow_node_runs SET status=2 WHERE id='prefix'",
                [],
            )?;
            insert_attempt(db, "container", "iter", "iteration", /*index*/ None)?;
            let output = "x".repeat(1024);
            let mut payload = ora_application::WorkflowRunPayload::default();
            payload
                .variable_pool
                .declare("start.items", "array[string]", "start");
            // Keep one future item eligible at every measurement size.
            payload
                .variable_pool
                .set(
                    "start.items",
                    "start",
                    json!((0..=count).map(|i| i.to_string()).collect::<Vec<_>>()),
                )
                .unwrap();
            for i in 0..count {
                let id = format!("member-{i}");
                insert_attempt(db, &id, "script", "script", Some(i))?;
                db.execute(
                    "UPDATE workflow_node_runs SET status=2,output=?2 WHERE id=?1",
                    params![id, output],
                )?;
                payload
                    .record_round_outcome(
                        "iter",
                        i,
                        ora_application::RoundOutcome::Succeeded {
                            item: json!(i.to_string()),
                            output: json!(output),
                        },
                    )
                    .unwrap();
            }
            db.execute(
                "UPDATE workflow_runs SET payload=?1 WHERE id='other'",
                [serde_json::to_string(&payload)?],
            )?;
            Ok(())
        })
        .unwrap();
}

/// A continuing Loop uses its own latest round and preserves all later revision breakpoints.
#[test]
fn wave_scope_replays_live_loop_round_and_future_breakpoints() {
    let (_temp, _, store) = fixture();
    let graph = json!({"schemaVersion":2,"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"loop","data":{"kind":"loop","loopConfig":{
            "maxIterations":5,"variables":[],
            "until":{"logic":"and","conditions":[{"variableSelector":["script","val"],"operator":"equals","value":"done"}]},
            "outputs":[{"name":"result","variableSelector":["script","val"]}]}}},
        {"id":"entry","data":{"kind":"start","containerId":"loop"}},
        {"id":"script","data":{"kind":"script","containerId":"loop","scriptConfig":{
            "runtime":"javascript","source":{"kind":"inline","code":"// script"},
            "outputs":[{"name":"val","valueType":"string"}]}}}],
        "edges":[{"source":"start","target":"loop"},{"source":"entry","target":"script"}]});
    store.pool.with_connection(|db| {
        bind_graph(db, graph)?;
        insert_attempt(db, "live-loop", "loop", "loop", /*index*/ None)?;
        for (id, round, status) in [("round1", 1, 2), ("round3", 3, 1)] {
            db.execute("INSERT INTO workflow_execution_scopes(id,run_id,parent_loop_node_run_id,round_index,status,state,created_at,updated_at)
                VALUES(?1,'other','live-loop',?2,?3,'{}',1,1)", params![id, round, status])?;
        }
        for (revision, round, timeout) in [(1, 1, 30_000), (2, 4, 40_000)] {
            let id = format!("patch-{revision}");
            let patch = json!([{"op":"replace","path":"/scriptConfig/timeoutMs","value":timeout}]);
            let plan = json!({"target":{"nodeId":"script","containerNodeRunId":"live-loop","round":round}});
            db.execute("INSERT INTO workflow_debug_previews(id,run_id,snapshot_id,root_scope,node_type,read_nodes,read_facts,base_revision,patch,plan)
                VALUES(?1,'other','selected','root:other','script','[]','[]',?2,?3,?4)", params![id, revision - 1, patch.to_string(), plan.to_string()])?;
            db.execute("INSERT INTO workflow_debug_operations(run_id,request_id,preview_id,state,revision,prior_status)
                VALUES('other',?1,?1,'applied',?2,1)", params![id, revision])?;
        }
        Ok(())
    }).unwrap();
    let entries = store.effective_scripts_for_run_wave("other").unwrap();
    let actual: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                entry.applicable_scope.as_deref(),
                entry.node.script_config.as_ref().unwrap().timeout_ms,
            )
        })
        .collect();
    assert_eq!(
        actual,
        vec![(Some("round 3"), 30_000), (Some("round 4+"), 40_000)]
    );
}

/// The current transaction determines eligibility even if the engine's payload was superseded.
#[test]
fn wave_scope_reuses_only_an_exact_current_payload() {
    use ora_application::{WorkflowRunPayload, WorkflowRunWavePayload};
    let (_temp, _, store) = fixture();
    seed_foreach(&store, /*count*/ 30);
    let raw: String = store
        .pool
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT payload FROM workflow_runs WHERE id='other'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    let hint = WorkflowRunWavePayload::new(Some(&raw));
    let scope = |hint: &WorkflowRunWavePayload<'_>| {
        store.effective_scripts_for_run_wave_with_payload("other", hint)
    };
    assert_eq!(
        scope(&hint).unwrap(),
        store.effective_scripts_for_run_wave("other").unwrap()
    );
    assert_eq!(
        scope(&WorkflowRunWavePayload::new(Some("invalid"))).unwrap(),
        scope(&hint).unwrap()
    );
    let mut changed: WorkflowRunPayload = serde_json::from_str(&raw).unwrap();
    changed
        .variable_pool
        .set("start.items", "start", json!([]))
        .unwrap();
    store
        .pool
        .with_connection(|db| {
            db.execute(
                "UPDATE workflow_runs SET payload=?1 WHERE id='other'",
                [serde_json::to_string(&changed)?],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(scope(&hint).unwrap(), Vec::<EffectiveScriptEntry>::new());
    // A stale or invalid hint must not turn a malformed current payload into the default state.
    let mut malformed: Value = serde_json::from_str(&raw).unwrap();
    malformed["variablePool"] = json!(true);
    store
        .pool
        .with_connection(|db| {
            db.execute(
                "UPDATE workflow_runs SET payload=?1 WHERE id='other'",
                [malformed.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(scope(&hint).is_err());
}

/// Compares transaction-local payload parsing against reusing the engine's parsed wave input.
#[test]
#[ignore = "manual wave payload timing measurement"]
fn foreach_wave_scope_payload_reuse_growth() {
    use ora_application::WorkflowRunWavePayload;
    for count in [0, 30, 100, 300, 1000] {
        let (_temp, _, store) = fixture();
        seed_foreach(&store, count);
        let raw: String = store
            .pool
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT payload FROM workflow_runs WHERE id='other'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        let hint = WorkflowRunWavePayload::new(Some(&raw));
        let mut full = Vec::new();
        let mut reused = Vec::new();
        for _ in 0..200 {
            let start = Instant::now();
            let expected = store.effective_scripts_for_run_wave("other").unwrap();
            full.push(start.elapsed());
            let start = Instant::now();
            let actual = store
                .effective_scripts_for_run_wave_with_payload("other", &hint)
                .unwrap();
            reused.push(start.elapsed());
            assert_eq!(expected, actual);
            assert_eq!(actual.len(), 1);
        }
        full.sort_unstable();
        reused.sort_unstable();
        println!(
            "{count:4} members: full median {:?}, reused median {:?}",
            full[full.len() / 2],
            reused[reused.len() / 2]
        );
    }
}
