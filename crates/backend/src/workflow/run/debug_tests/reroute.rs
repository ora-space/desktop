use super::*;
use ora_application::WorkflowRunPayload;
use pretty_assertions::assert_eq;

/// Both joins initially run through C. After C switches, only the join on the
/// independent Condition's selected port survives. The old foreach and its member retire.
#[test]
fn terminal_reroute_preserves_legacy_side_decision_and_drops_inactive_region() {
    run_test(async {
        let condition = |id| {
            json!({"id": id, "data": {"kind": "condition", "cases": [
                {"id": "yes", "logic": "and", "conditions": [
                    {"variableSelector": ["start", "flag"], "operator": "is", "value": true}
                ]}
            ]}})
        };
        let agent = |id| {
            json!({"id": id, "data": {"kind": "agent", "agentConfig": {
                "executor": {"agentCli": "c", "modelId": "m"}, "prompt": "work"
            }}})
        };
        let mut member = agent("member");
        member["parentId"] = json!("iter");
        let mut graph = json!({
            "nodes": [
                {"id": "start", "data": {"kind": "start", "inputVariables": [
                    {"name": "flag", "valueType": "boolean"}, {"name": "items", "valueType": "array[object]"}
                ]}},
                condition("c"), condition("side"), agent("kept_join"), agent("dropped_join"), agent("b"),
                {"id": "iter", "data": {"kind": "iteration", "iterationConfig": {
                    "iteratorSelector": ["start", "items"], "collectSelector": ["member", "output"],
                    "errorStrategy": "continue", "maxIterations": 5
                }}}, member
            ],
            "edges": [
                {"source": "start", "target": "c"}, {"source": "start", "target": "side"},
                {"source": "c", "sourceHandle": "yes", "target": "kept_join"},
                {"source": "c", "sourceHandle": "yes", "target": "dropped_join"},
                {"source": "c", "sourceHandle": "yes", "target": "iter"},
                {"source": "iter", "target": "member"},
                {"source": "c", "sourceHandle": "else", "target": "b"},
                {"source": "side", "sourceHandle": "yes", "target": "kept_join"},
                {"source": "side", "sourceHandle": "else", "target": "dropped_join"}
            ]
        });
        // Deferred history-only skills in the discarded branch must not prevent the reroute.
        for node in graph["nodes"].as_array_mut().unwrap() {
            if matches!(node["id"].as_str(), Some("dropped_join" | "member")) {
                node["data"]["agentConfig"]["skills"] =
                    json!([{"skillId":"local:discarded","enabled":true}]);
            } else if matches!(node["id"].as_str(), Some("b" | "kept_join")) {
                node["data"]["agentConfig"]["skills"] =
                    json!([{"skillId":"local:needed","enabled":true}]);
            }
        }
        let inputs = [
            ("flag".into(), json!(true)),
            ("items".into(), json!([{"id": 1}])),
        ]
        .into();
        let f = Fixture::with_inputs(Arc::new(NoSessions), &graph.to_string(), inputs);
        let complete = |id: &str, value: &str| {
            f.engine
                .complete_node(
                    &f.run_id,
                    &f.row(id).id,
                    Some(value.into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();
        };
        for id in ["kept_join", "dropped_join", "member"] {
            complete(id, "old");
        }
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
        let side_attempt = f.row("side").id;

        // Persist the historical representation of the side decision, then enter
        // through the normal preview and commit APIs as a reopened run would.
        let db = rusqlite::Connection::open(f._temp.path().join("repository.sqlite3")).unwrap();
        let raw: String = db
            .query_row(
                "SELECT payload FROM workflow_runs WHERE id=?1",
                [f.run_id.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        let mut payload: WorkflowRunPayload = serde_json::from_str(&raw).unwrap();
        let selected = payload.condition_decisions.remove("side").unwrap();
        payload
            .variable_pool
            .declare("side.selected_branch_id", "string", "side");
        payload
            .variable_pool
            .set("side.selected_branch_id", "side", json!(selected))
            .unwrap();
        db.execute(
            "UPDATE workflow_runs SET payload=?1 WHERE id=?2",
            (serde_json::to_string(&payload).unwrap(), f.run_id.as_ref()),
        )
        .unwrap();

        let preview = f.coordinator.preview(serde_json::from_value(json!({
            "runId": f.run_id, "nodeRunId": f.row("c").id, "baseRevision": 0,
            "patch": [{"op": "replace", "path": "/cases/0/conditions/0/value", "value": false}]
        })).unwrap()).unwrap();
        assert_eq!(preview.impact.schedule, ["c", "b", "kept_join"]);
        for id in ["kept_join", "dropped_join", "iter", "member"] {
            assert!(
                preview
                    .impact
                    .invalidate
                    .contains(&f.row(id).id.to_string()),
                "{id}"
            );
        }
        let request = f.commit_request(&preview, "reroute");
        let dependencies = f.store.effective_claim_dependencies(&request).unwrap();
        assert_eq!(
            dependencies.node_ids,
            std::collections::BTreeSet::from(["b".into(), "c".into(), "kept_join".into()])
        );
        let rows_before = super::node_runs(&f.pool, &f.run_id);
        let rejected = f.coordinator.commit(request.clone()).await.unwrap_err();
        assert_eq!(rejected.public_error().code(), "workflow_skill_not_found");
        assert_eq!(super::node_runs(&f.pool, &f.run_id), rows_before);
        assert!(f.store.existing_operation(&request).unwrap().is_none());

        // The new route and still-active join both freeze the exact available identity.
        use ora_application::SkillRepository;
        use ora_domain::{AuditFields, Namespace, Skill, SkillId};
        let directory = f._temp.path().join("skills").join("needed");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("SKILL.md"),
            "---\nname: needed\ndescription: needed\n---\n",
        )
        .unwrap();
        ora_db::SqliteSkillRepository::new(f.pool.clone())
            .create_skill(
                Skill::new(
                    SkillId::new("exact-needed"),
                    Namespace::local(),
                    "needed",
                    "needed",
                    AuditFields::new(1, 1, /*is_deleted*/ false),
                )
                .unwrap(),
            )
            .unwrap();
        let operation = f.coordinator.commit(request).await.unwrap();
        assert_eq!(operation.phase, WorkflowDebugPhase::Applied { revision: 1 });
        let row = SqliteWorkflowRunRepository::new(f.pool.clone())
            .find_run(&f.run_id)
            .unwrap()
            .unwrap();
        let payload: WorkflowRunPayload =
            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
        for id in ["b", "kept_join"] {
            assert_eq!(
                payload.skill_receipt.bindings_for_node(id)[0]
                    .catalog_skill_id
                    .as_deref(),
                Some("exact-needed")
            );
        }
        for id in ["dropped_join", "member"] {
            assert!(payload.skill_receipt.bindings_for_node(id).is_empty());
        }
        complete("b", "new branch");
        assert_eq!(f.run_status(), WorkflowRunStatus::Running);
        complete("kept_join", "new join");
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
        assert_eq!(f.row("side").id, side_attempt);
        assert_eq!(f.row("kept_join").output.as_deref(), Some("new join"));
        assert_eq!(
            ["kept_join", "dropped_join", "member", "b"].map(|id| dispatched(&f.executor, id)),
            [2, 1, 1, 1]
        );
    });
}

/// Recomputing a producer before a Condition leaves both routes possible until it executes.
#[test]
fn unresolved_branch_missing_skill_rejects_before_claim() {
    run_test(async {
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"producer","data":{"kind":"agent","agentConfig":{
                    "executor":{"agentCli":"c","modelId":"m"},"prompt":"old"}}},
                {"id":"check","data":{"kind":"condition","cases":[{
                    "id":"yes","logic":"and","conditions":[{
                        "variableSelector":["producer","output"],"operator":"is","value":"old"
                    }]
                }]}},
                {"id":"old","data":{"kind":"agent","agentConfig":{
                    "executor":{"agentCli":"c","modelId":"m"},"prompt":"old route",
                    "skills":[{"skillId":"local:unavailable","enabled":true}]}}},
                {"id":"new","data":{"kind":"agent","agentConfig":{
                    "executor":{"agentCli":"c","modelId":"m"},"prompt":"new route"}}}
            ],
            "edges":[{"source":"start","target":"producer"},
                {"source":"producer","target":"check"},
                {"source":"check","sourceHandle":"yes","target":"old"},
                {"source":"check","sourceHandle":"else","target":"new"}]
        });
        let f = Fixture::with_graph(Arc::new(NoSessions), &graph.to_string());
        let original = f
            .executor
            .records()
            .into_iter()
            .find(|record| record.node_id == "producer")
            .unwrap();
        f.store
            .record_agent_dispatch(
                f.run_id.as_ref(),
                &original.node_run_id,
                &json!({"variablePool": original.variable_pool}),
            )
            .unwrap();
        for id in ["producer", "old"] {
            f.engine
                .complete_node(
                    &f.run_id,
                    &f.row(id).id,
                    Some("old".into()),
                    None,
                    None,
                    vec![],
                )
                .unwrap();
        }
        assert_eq!(f.run_status(), WorkflowRunStatus::Succeeded);
        let preview = f.preview(&f.row("producer").id.to_string(), 0);
        assert!(preview.impact.predicted_branch.is_none());
        let request = f.commit_request(&preview, "unknown-route");
        let dependencies = f.store.effective_claim_dependencies(&request).unwrap();
        assert!(dependencies.node_ids.contains("old"));
        assert!(dependencies.node_ids.contains("new"));
        let rejected = f.coordinator.commit(request.clone()).await.unwrap_err();
        assert_eq!(rejected.public_error().code(), "workflow_skill_not_found");
        assert!(f.store.existing_operation(&request).unwrap().is_none());
    });
}
