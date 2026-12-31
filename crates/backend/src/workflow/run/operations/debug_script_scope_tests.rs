//! Candidate confirmation must include both outcomes of a rerun failure-routing node.
use super::*;
use pretty_assertions::assert_eq;

/// The currently inactive failure route is still a potential outcome after a debug rerun.
#[test]
fn debug_rerun_previews_probes_and_confirms_both_fail_branch_routes() {
    run_test(async {
        let temp = TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        runs.set_interpreter_probe_for_test(always_available_interpreter);
        let graph = json!({"schemaVersion":3,"graph":{
            "nodes":[
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{"kind":"script","failureStrategy":"failBranch",
                    "scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main() { return {}; }"}}}},
                {"id":"normal","data":{"kind":"script",
                    "scriptConfig":{"runtime":"bash","source":{"kind":"inline","code":"exit 0"}}}},
                {"id":"fallback","data":{"kind":"script",
                    "scriptConfig":{"runtime":"python","source":{"kind":"inline","code":"def main():\n    return {}"}}}}
            ],
            "edges":[{"source":"start","target":"s1"},
                {"source":"s1","target":"normal"},
                {"source":"s1","target":"fallback","sourceHandle":"fail"}]
        }});
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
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
        let materials = |preview_id| {
            runs.preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id,
            })
            .unwrap()
        };
        let confirm = |preview_id, confirmations| {
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id,
                confirmations,
            })
        };
        let pairs = |items: Vec<ora_contracts::WorkflowScriptConfirmationItem>| {
            items
                .into_iter()
                .map(|item| WorkflowScriptNodeConfirmation {
                    node_id: item.node_id,
                    fingerprint: item.fingerprint.unwrap(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            confirm(None, pairs(materials(None).scripts))
                .unwrap()
                .confirmed_count,
            3
        );
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        let fixture = ScriptDebugFixture {
            _temp: temp,
            backend,
            runs: runs.clone(),
            run_id: run_id.clone(),
            script_path: PathBuf::new(),
        };
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let selected = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .unwrap()
            .id;
        let request = PreviewWorkflowDebugRequest {
            run_id: run_id.clone(),
            selection: WorkflowDebugSelection::NodeRunId(selected),
            base_revision: 0,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/scriptConfig/timeoutMs".into(),
                value: json!(35_000),
            }],
        };
        runs.set_interpreter_probe_for_test(|runtime| match runtime {
            ScriptRuntime::Python => Err(AdapterError::InterpreterNotFound { runtime: "python" }),
            other => always_available_interpreter(other),
        });
        assert_eq!(
            runs.debug_preview(request.clone())
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_script_interpreter_not_found"
        );
        // The normal downstream uses a distinct interpreter from the edited source and the
        // failure branch, so missing normal-route probing cannot be masked by either.
        runs.set_interpreter_probe_for_test(|runtime| match runtime {
            ScriptRuntime::Bash => Err(AdapterError::InterpreterNotFound { runtime: "bash" }),
            other => always_available_interpreter(other),
        });
        let missing_normal = runs.debug_preview(request.clone()).unwrap_err();
        let error = serde_json::to_value(missing_normal.public_error()).unwrap();
        assert_eq!(error["code"], "workflow_script_interpreter_not_found");
        assert_eq!(error["params"]["nodeId"], "normal");
        assert_eq!(error["params"]["runtime"], "bash");
        runs.set_interpreter_probe_for_test(always_available_interpreter);
        let preview = runs.debug_preview(request).unwrap();
        let candidate = materials(Some(preview.preview_id.clone()));
        let mut node_ids = candidate
            .scripts
            .iter()
            .map(|item| item.node_id.as_str())
            .collect::<Vec<_>>();
        node_ids.sort_unstable();
        assert_eq!(node_ids, vec!["fallback", "normal", "s1"]);
        let full = pairs(candidate.scripts);
        let fallback_fp = full
            .iter()
            .find(|item| item.node_id == "fallback")
            .unwrap()
            .fingerprint
            .clone();
        for omitted in ["normal", "fallback"] {
            let partial = full
                .iter()
                .filter(|item| item.node_id != omitted)
                .cloned()
                .collect();
            assert_eq!(
                confirm(Some(preview.preview_id.clone()), partial)
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_script_origin_blocked"
            );
        }
        assert_eq!(
            confirm(Some(preview.preview_id.clone()), full)
                .unwrap()
                .confirmed_count,
            3
        );
        fixture
            .runs
            .debug_commit(fixture.commit_request(&preview, "rerun-fork"))
            .await
            .unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        // The succeeded fork is outside the next debug plan. Its inactive fallback must
        // no longer be consulted by the run-level gate when rerunning only the normal node.
        let db = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
        assert_eq!(db.execute("DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='fallback' AND fingerprint=?2", rusqlite::params![seeded.workflow_id, fallback_fp]).unwrap(),1);
        drop(db);
        let normal = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "normal")
            .unwrap();
        let normal_edit = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(normal.id),
                base_revision: 1,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/timeoutMs".into(),
                    value: json!(40_000),
                }],
            })
            .unwrap();
        let material = materials(Some(normal_edit.preview_id.clone()));
        assert_eq!(
            material
                .scripts
                .iter()
                .map(|item| item.node_id.as_str())
                .collect::<Vec<_>>(),
            vec!["normal"]
        );
        confirm(
            Some(normal_edit.preview_id.clone()),
            pairs(material.scripts),
        )
        .unwrap();
        fixture
            .runs
            .debug_commit(fixture.commit_request(&normal_edit, "rerun-normal"))
            .await
            .unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
    });
}

/// Local env edits are exact values in the persisted operation history and replayed config.
#[test]
fn local_script_env_edit_is_persisted_and_visible_in_history() {
    run_test(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::Local).await;
        let selected = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .unwrap()
            .id;
        let patch = vec![WorkflowDebugPatch::Replace {
            path: "/scriptConfig/env".into(),
            value: json!({"EDITOR_DEBUG_VALUE":"example"}),
        }];
        let preview = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(selected.clone()),
                base_revision: 0,
                patch: patch.clone(),
            })
            .unwrap();
        assert_eq!(
            fixture
                .runs
                .debug_commit(fixture.commit_request(&preview, "env-edit"))
                .await
                .unwrap()
                .phase,
            WorkflowDebugPhase::Applied { revision: 1 }
        );
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let detail = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        let revised = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1" && node.id != selected)
            .unwrap();
        let history = fixture
            .runs
            .debug_history(GetWorkflowDebugHistoryRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].patch, patch);
        let attempt = fixture
            .runs
            .debug_attempt(ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: fixture.run_id.clone(),
                node_run_id: revised.id,
            })
            .unwrap();
        assert_eq!(
            attempt.configuration.unwrap()["scriptConfig"]["env"],
            json!({"EDITOR_DEBUG_VALUE":"example"})
        );
    });
}

/// Switching snapshots after a script edit must confirm and execute the new graph, while the
/// historical attempt and its patch remain bound to the old baseline.
#[test]
fn resume_snapshot_switch_confirms_new_script_and_retains_old_revision_history() {
    run_test(async {
        use ora_contracts::{
            GetDraftRequest, GetWorkflowDebugAttemptRequest, PublishWorkflowRequest,
            ResumeWorkflowRunRequest, UpdateDraftRequest,
            WorkflowRunScriptConfirmationIntent::Resume,
        };
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        let original = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        let old_attempt = original
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .unwrap();
        let workflow_id = original.run.workflow_id;
        let failed_code = "function main() { throw new Error('edited failure'); }";
        let patch = vec![WorkflowDebugPatch::Replace {
            path: "/scriptConfig/source".into(),
            value: json!({"kind":"inline","code":failed_code}),
        }];
        let preview = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(old_attempt.id),
                base_revision: 0,
                patch: patch.clone(),
            })
            .unwrap();
        let materials = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
            })
            .unwrap();
        fixture
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: fixture.run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(preview.preview_id.clone()),
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: materials.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
        fixture
            .runs
            .debug_commit(fixture.commit_request(&preview, "failed-edit"))
            .await
            .unwrap();
        assert_eq!(fixture.wait_for_terminal().await, WorkflowRunStatus::Failed);
        let failed = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        let failed_attempt = failed
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1")
            .unwrap();
        let workflows = fixture.backend.workflows();
        let mut graph: serde_json::Value = serde_json::from_str(
            &workflows
                .get_draft(GetDraftRequest {
                    workflow_id: workflow_id.clone(),
                })
                .unwrap()
                .snapshot
                .graph,
        )
        .unwrap();
        let new_code = "function main() { return { val: 'new-snapshot' }; }";
        let inner = if graph.get("graph").is_some() {
            &mut graph["graph"]
        } else {
            &mut graph
        };
        inner["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|node| node["id"] == "s1")
            .unwrap()["data"]["scriptConfig"]["source"]["code"] = json!(new_code);
        workflows
            .update_draft(UpdateDraftRequest {
                workflow_id: workflow_id.clone(),
                graph: graph.to_string(),
            })
            .unwrap();
        let published = workflows
            .publish(PublishWorkflowRequest {
                workflow_id,
                version: None,
            })
            .unwrap();
        let snapshot_id = published.snapshot.id;
        let new_material = fixture
            .runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: Some(ora_contracts::ResumeRollbackMode::Keep),
                run_id: fixture.run_id.clone(),
                intent: Some(Resume),
                snapshot_id: Some(snapshot_id.clone()),
                preview_id: None,
            })
            .unwrap();
        assert_eq!(new_material.scripts.len(), 1);
        assert_eq!(
            new_material.scripts[0].inline_code.as_deref(),
            Some(new_code)
        );
        assert!(!new_material.scripts[0].confirmed);
        let resume = || {
            fixture.runs.resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                script_confirmation_fingerprint: new_material.resume_plan_fingerprint.clone(),
                run_id: fixture.run_id.clone(),
                rollback: Some(ora_contracts::ResumeRollbackMode::Keep),
                snapshot_id: Some(snapshot_id.clone()),
            })
        };
        assert_eq!(
            resume().unwrap_err().public_error().code(),
            "workflow_script_origin_blocked"
        );
        fixture
            .runs
            .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: Some(ora_contracts::ResumeRollbackMode::Keep),
                resume_plan_fingerprint: new_material.resume_plan_fingerprint.clone(),
                run_id: fixture.run_id.clone(),
                intent: Some(Resume),
                snapshot_id: Some(snapshot_id.clone()),
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: new_material.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
        resume().unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let updated = fixture
            .runs
            .get(GetWorkflowRunRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert!(updated.nodes.iter().any(|node| {
            node.node_id == "s1"
                && node
                    .output
                    .as_deref()
                    .is_some_and(|output| output.contains("new-snapshot"))
        }));
        let historical = fixture
            .runs
            .debug_attempt(GetWorkflowDebugAttemptRequest {
                run_id: fixture.run_id.clone(),
                node_run_id: failed_attempt.id,
            })
            .unwrap();
        assert_eq!(
            historical.configuration.unwrap()["scriptConfig"]["source"]["code"],
            json!(failed_code)
        );
        let history = fixture
            .runs
            .debug_history(GetWorkflowDebugHistoryRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert_eq!(history.entries[0].patch, patch);
    });
}

/// A change after start acceptance must be checked at actual dispatch, without routing an
/// origin-policy failure through the workflow's script failure branch.
#[test]
fn late_workspace_file_change_is_rejected_without_failure_route_or_allowed_if_confirmed() {
    run_test(async {
        for approved_late_bytes in [false, true] {
            let temp = TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let old = "require('fs').writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:'old'}));";
            let late = "require('fs').writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:'late'}));";
            let writer = format!(
                "function main() {{ require('fs').writeFileSync('task.js', {}); return {{}}; }}",
                serde_json::to_string(late).unwrap()
            );
            let graph = json!({"schemaVersion":3,"graph":{
                "nodes":[
                    {"id":"start","data":{"kind":"start"}},
                    {"id":"writer","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":writer}}}},
                    {"id":"target","data":{"kind":"script","failureStrategy":"failBranch","scriptConfig":{"runtime":"javascript","source":{"kind":"workspaceFile","path":"task.js"},"outputs":[{"name":"val","valueType":"string"}]}}},
                    {"id":"sibling","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main() { require('fs').writeFileSync('sibling-marker', 'dispatched'); return {}; }"}}}},
                    {"id":"fallback","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main() { return {}; }"}}}}
                ],
                "edges":[{"source":"start","target":"writer"},{"source":"writer","target":"target"},{"source":"writer","target":"sibling"},{"source":"target","target":"fallback","sourceHandle":"fail"}]
            }});
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let path = temp.path().join("fixture-project").join("task.js");
            let run_id = runs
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
            let confirm_current = || {
                let materials = runs
                    .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                        rollback: None,
                        run_id: run_id.clone(),
                        intent: None,
                        snapshot_id: None,
                        preview_id: None,
                    })
                    .unwrap();
                runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                    rollback: None,
                    resume_plan_fingerprint: None,
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                    confirmations: materials
                        .scripts
                        .into_iter()
                        .map(|item| WorkflowScriptNodeConfirmation {
                            node_id: item.node_id,
                            fingerprint: item.fingerprint.unwrap(),
                        })
                        .collect(),
                })
                .unwrap();
            };
            if approved_late_bytes {
                std::fs::write(&path, late).unwrap();
                confirm_current();
            }
            std::fs::write(&path, old).unwrap();
            confirm_current();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            let fixture = ScriptDebugFixture {
                _temp: temp,
                backend,
                runs: runs.clone(),
                run_id: run_id.clone(),
                script_path: path.clone(),
            };
            assert_eq!(
                fixture.wait_for_terminal().await,
                if approved_late_bytes {
                    WorkflowRunStatus::Succeeded
                } else {
                    WorkflowRunStatus::Failed
                }
            );
            assert_eq!(std::fs::read_to_string(path).unwrap(), late);
            let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
            if approved_late_bytes {
                assert!(
                    fixture
                        ._temp
                        .path()
                        .join("fixture-project")
                        .join("sibling-marker")
                        .exists()
                );
            }
            assert!(
                !detail
                    .nodes
                    .iter()
                    .any(|node| node.node_id == "fallback" && node.started_at.is_some())
            );
            let target = detail
                .nodes
                .iter()
                .find(|node| node.node_id == "target")
                .unwrap();
            if approved_late_bytes {
                assert!(
                    target
                        .output
                        .as_deref()
                        .is_some_and(|output| output.contains("late"))
                );
            } else {
                assert_eq!(target.status, ora_contracts::WorkflowNodeStatus::Failed);
                assert!(
                    target
                        .error
                        .as_deref()
                        .is_some_and(|error| error.contains("confirm"))
                );
            }
        }
    });
}

/// A confirmed inline script can lose its trust record after start but before a later wave.
/// No sibling in that wave may dispatch even if its own confirmation remains valid.
#[test]
fn run_wave_rejects_unconfirmed_inline_script_before_any_sibling_dispatch() {
    run_test(async {
        for after_debug in [false, true] {
            let temp = TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let writer = "function main() { const fs = require('fs'); fs.writeFileSync('wave-ready', 'ready'); while (!fs.existsSync('wave-release')) { Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20); } return {}; }";
            let graph = json!({"nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"writer","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":writer},"timeoutMs":30000}}},
            {"id":"target","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main() { require('fs').writeFileSync('target-marker', 'ran'); return {}; }"}}}},
            {"id":"sibling","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"function main() { require('fs').writeFileSync('sibling-marker', 'ran'); return {}; }"}}}}
        ], "edges":[{"source":"start","target":"writer"},{"source":"writer","target":"target"},{"source":"writer","target":"sibling"}]});
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let root = temp.path().join("fixture-project");
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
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
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: preview
                    .scripts
                    .into_iter()
                    .map(|item| WorkflowScriptNodeConfirmation {
                        node_id: item.node_id,
                        fingerprint: item.fingerprint.unwrap(),
                    })
                    .collect(),
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !root.join("wave-ready").exists() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                root.join("wave-ready").exists(),
                "initial script must reach its gate"
            );
            if after_debug {
                std::fs::write(root.join("wave-release"), "release").unwrap();
                let fixture = ScriptDebugFixture {
                    _temp: temp,
                    backend,
                    runs,
                    run_id,
                    script_path: PathBuf::new(),
                };
                assert_eq!(
                    fixture.wait_for_terminal().await,
                    WorkflowRunStatus::Succeeded
                );
                for marker in ["wave-ready", "target-marker", "sibling-marker"] {
                    std::fs::remove_file(root.join(marker)).unwrap();
                }
                let writer = fixture
                    .runs
                    .get(GetWorkflowRunRequest {
                        run_id: fixture.run_id.clone(),
                    })
                    .unwrap()
                    .nodes
                    .into_iter()
                    .find(|node| node.node_id == "writer")
                    .unwrap()
                    .id;
                let preview = fixture
                    .runs
                    .debug_preview(PreviewWorkflowDebugRequest {
                        run_id: fixture.run_id.clone(),
                        selection: WorkflowDebugSelection::NodeRunId(writer),
                        base_revision: 0,
                        patch: vec![WorkflowDebugPatch::Replace {
                            path: "/scriptConfig/timeoutMs".into(),
                            value: json!(35_000),
                        }],
                    })
                    .unwrap();
                let candidate = fixture
                    .runs
                    .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                        run_id: fixture.run_id.clone(),
                        preview_id: Some(preview.preview_id.clone()),
                        rollback: None,
                        intent: None,
                        snapshot_id: None,
                    })
                    .unwrap();
                fixture
                    .runs
                    .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                        run_id: fixture.run_id.clone(),
                        preview_id: Some(preview.preview_id.clone()),
                        rollback: None,
                        intent: None,
                        snapshot_id: None,
                        resume_plan_fingerprint: None,
                        confirmations: candidate
                            .scripts
                            .into_iter()
                            .map(|item| WorkflowScriptNodeConfirmation {
                                node_id: item.node_id,
                                fingerprint: item.fingerprint.unwrap(),
                            })
                            .collect(),
                    })
                    .unwrap();
                let store = ora_db::workflow_debug::WorkflowDebugStore::new(
                    fixture.runs.pool_for_test().clone(),
                );
                store
                    .claim(&fixture.commit_request(&preview, "wave-after-debug"))
                    .unwrap();
                store
                    .apply_after_stop(&fixture.run_id, "wave-after-debug", 600, |tx, preview| {
                        crate::workflow::run::debug::strategy::settle(
                            tx,
                            &fixture.run_id,
                            600,
                            preview,
                        )
                    })
                    .unwrap();
                let db =
                    rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
                assert_eq!(db.execute("DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='target'", [&seeded.workflow_id]).unwrap(), 1);
                drop(db);
                drop(store);
                let ScriptDebugFixture {
                    _temp: temp,
                    backend,
                    runs,
                    run_id,
                    ..
                } = fixture;
                drop(runs);
                drop(backend);
                let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "workflow::run::operations::debug_script_confirmation_tests::debug_script_scope_tests::script_debug_boot_worker", "--nocapture"])
                .env("ORA_SCRIPT_DEBUG_BOOT_ROOT", temp.path())
                .env("ORA_SCRIPT_DEBUG_BOOT_RUN", &run_id)
                .env("ORA_SCRIPT_DEBUG_BOOT_EXPECT_SUCCESS", "no")
                .env("ORA_SCRIPT_DEBUG_BOOT_WAVE", "yes")
                .output().unwrap();
                assert!(
                    result.status.success()
                        && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                    "{} {}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                );
                for marker in ["target-marker", "sibling-marker"] {
                    assert!(
                        !root.join(marker).exists(),
                        "no script in the rejected wave may run"
                    );
                }
                continue;
            }
            let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            assert_eq!(db.execute("DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='target'", [&seeded.workflow_id]).unwrap(), 1);
            drop(db);
            std::fs::write(root.join("wave-release"), "release").unwrap();
            let fixture = ScriptDebugFixture {
                _temp: temp,
                backend,
                runs: runs.clone(),
                run_id: run_id.clone(),
                script_path: PathBuf::new(),
            };
            assert_eq!(fixture.wait_for_terminal().await, WorkflowRunStatus::Failed);
            assert!(!root.join("target-marker").exists());
            assert!(!root.join("sibling-marker").exists());
            let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
            assert!(
                !detail
                    .nodes
                    .iter()
                    .any(|node| node.node_id == "sibling" && node.started_at.is_some())
            );
        }
    });
}
/// Boot resumes an applied operation from durable state, rechecking the active revision even
/// when no dispatch was claimed before the original process exited.
#[test]
fn applied_script_edit_at_boot_uses_effective_revision_gate() {
    run_test(async {
        for keep_confirmation in [true, false] {
            let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
            let selected = fixture
                .runs
                .get(GetWorkflowRunRequest {
                    run_id: fixture.run_id.clone(),
                })
                .unwrap()
                .nodes
                .into_iter()
                .find(|node| node.node_id == "s1")
                .unwrap()
                .id;
            let preview = fixture.runs.debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(), selection: WorkflowDebugSelection::NodeRunId(selected),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/source".into(),
                    value: json!({"kind":"inline","code":"function main() { return { val: 'boot-revised' }; }"}),
                }],
            }).unwrap();
            let materials = fixture
                .runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,
                    run_id: fixture.run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: Some(preview.preview_id.clone()),
                })
                .unwrap();
            let fingerprint = materials.scripts[0].fingerprint.clone().unwrap();
            fixture
                .runs
                .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                    rollback: None,
                    resume_plan_fingerprint: None,
                    run_id: fixture.run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: Some(preview.preview_id.clone()),
                    confirmations: vec![WorkflowScriptNodeConfirmation {
                        node_id: "s1".into(),
                        fingerprint: fingerprint.clone(),
                    }],
                })
                .unwrap();
            let store = ora_db::workflow_debug::WorkflowDebugStore::new(
                fixture.runs.pool_for_test().clone(),
            );
            store
                .claim(&fixture.commit_request(&preview, "before-exit"))
                .unwrap();
            let now = 600;
            store
                .apply_after_stop(&fixture.run_id, "before-exit", now, |tx, preview| {
                    crate::workflow::run::debug::strategy::settle(tx, &fixture.run_id, now, preview)
                })
                .unwrap();
            assert!(store.has_dispatch(&fixture.run_id).unwrap());
            if !keep_confirmation {
                let db =
                    rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
                assert_eq!(db.execute("DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='s1' AND fingerprint=?2",
                    rusqlite::params![materials.workflow_id, fingerprint]).unwrap(), 1);
            }
            let ScriptDebugFixture {
                _temp: temp,
                backend,
                runs,
                run_id,
                ..
            } = fixture;
            drop(store);
            drop(runs);
            drop(backend);
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "workflow::run::operations::debug_script_confirmation_tests::debug_script_scope_tests::script_debug_boot_worker", "--nocapture"])
                .env("ORA_SCRIPT_DEBUG_BOOT_ROOT", temp.path())
                .env("ORA_SCRIPT_DEBUG_BOOT_RUN", &run_id)
                .env("ORA_SCRIPT_DEBUG_BOOT_EXPECT_SUCCESS", if keep_confirmation { "yes" } else { "no" })
                .output().unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
    });
}

/// Child process starts the production backend with only its persisted directory.
#[test]
fn script_debug_boot_worker() {
    let Some(root) = std::env::var_os("ORA_SCRIPT_DEBUG_BOOT_ROOT") else {
        return;
    };
    run_test(async {
        let root = PathBuf::from(root);
        let run_id = std::env::var("ORA_SCRIPT_DEBUG_BOOT_RUN").unwrap();
        let expect_success =
            std::env::var("ORA_SCRIPT_DEBUG_BOOT_EXPECT_SUCCESS").unwrap() == "yes";
        let backend = Backend::open(backend_paths(root.as_path(), root.as_path())).unwrap();
        let runs = backend.workflow_runs();
        let started = Instant::now();
        let detail = loop {
            let detail = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            if matches!(
                detail.run.status,
                WorkflowRunStatus::Succeeded | WorkflowRunStatus::Failed
            ) {
                break detail;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "boot did not finish the debug operation"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert_eq!(
            detail.run.status,
            if expect_success {
                WorkflowRunStatus::Succeeded
            } else {
                WorkflowRunStatus::Failed
            }
        );
        if std::env::var_os("ORA_SCRIPT_DEBUG_BOOT_WAVE").is_some() {
            assert!(
                detail
                    .run
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("contains unconfirmed script node(s)")),
                "expected the script confirmation gate to reject the wave: {:?}",
                detail.run.error
            );
            assert_eq!(
                runs.debug_history(GetWorkflowDebugHistoryRequest { run_id })
                    .unwrap()
                    .entries[0]
                    .operation
                    .phase,
                WorkflowDebugPhase::Applied { revision: 1 }
            );
            return;
        }
        let revised_output = detail.nodes.iter().any(|node| {
            node.node_id == "s1"
                && node
                    .output
                    .as_deref()
                    .is_some_and(|output| output.contains("boot-revised"))
        });
        assert_eq!(revised_output, expect_success);
        assert_eq!(
            runs.debug_history(GetWorkflowDebugHistoryRequest { run_id })
                .unwrap()
                .entries[0]
                .operation
                .phase,
            WorkflowDebugPhase::Applied { revision: 1 }
        );
    });
}

/// Persist an applied revision, let a different backend claim a real script attempt, and reopen
/// the same database. Exercise both ordinary interruption and the durable stopping fence.
#[test]
fn claimed_debug_script_restart_never_redispatches_and_preserves_stopping_fence() {
    run_test(async {
        for stopping in [false, true] {
            let fixture = start_confirmed_inline_script_run(WorkflowOrigin::Local).await;
            let selected = fixture
                .runs
                .get(GetWorkflowRunRequest {
                    run_id: fixture.run_id.clone(),
                })
                .unwrap()
                .nodes
                .into_iter()
                .find(|node| node.node_id == "s1")
                .unwrap()
                .id;
            let preview = fixture.runs.debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(), selection: WorkflowDebugSelection::NodeRunId(selected), base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/source".into(),
                    value: json!({"kind":"inline","code":"async function main() { require('fs').appendFileSync('claimed-script-marker', 'run\\n'); await new Promise(r => setTimeout(r, 30000)); return {val:'unexpected'}; }"}),
                }],
            }).unwrap();
            let store = ora_db::workflow_debug::WorkflowDebugStore::new(
                fixture.runs.pool_for_test().clone(),
            );
            store
                .claim(&fixture.commit_request(&preview, "claim-revision"))
                .unwrap();
            store
                .apply_after_stop(&fixture.run_id, "claim-revision", 600, |tx, preview| {
                    crate::workflow::run::debug::strategy::settle(tx, &fixture.run_id, 600, preview)
                })
                .unwrap();
            let ScriptDebugFixture {
                _temp: temp,
                backend,
                runs,
                run_id,
                ..
            } = fixture;
            drop(store);
            drop(runs);
            drop(backend);
            for verify in [false, true] {
                let result = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "workflow::run::operations::debug_script_confirmation_tests::debug_script_scope_tests::script_claimed_restart_worker", "--nocapture"])
                    .env("ORA_SCRIPT_RESTART_ROOT", temp.path())
                    .env("ORA_SCRIPT_RESTART_RUN", &run_id)
                    .env("ORA_SCRIPT_RESTART_STOPPING", if stopping { "yes" } else { "no" })
                    .env("ORA_SCRIPT_RESTART_VERIFY", if verify { "yes" } else { "no" })
                    .output().unwrap();
                assert!(
                    result.status.success()
                        && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                    "{} {}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            assert_eq!(
                std::fs::read(temp.path().join("fixture-project/claimed-script-marker")).unwrap(),
                b"run\n"
            );
        }
    });
}

#[test]
fn script_claimed_restart_worker() {
    let Some(root) = std::env::var_os("ORA_SCRIPT_RESTART_ROOT") else {
        return;
    };
    run_test(async {
        let root = PathBuf::from(root);
        let run_id = std::env::var("ORA_SCRIPT_RESTART_RUN").unwrap();
        let stopping = std::env::var("ORA_SCRIPT_RESTART_STOPPING").unwrap() == "yes";
        let verify = std::env::var("ORA_SCRIPT_RESTART_VERIFY").unwrap() == "yes";
        let backend = Backend::open(backend_paths(&root, &root)).unwrap();
        let runs = backend.workflow_runs();
        let marker = root.join("fixture-project/claimed-script-marker");
        let started = Instant::now();
        if !verify {
            while !marker.exists() {
                assert!(started.elapsed() < Duration::from_secs(10));
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let detail = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            let claimed = detail
                .nodes
                .iter()
                .find(|node| {
                    node.node_id == "s1"
                        && node.status == ora_contracts::WorkflowNodeStatus::Running
                })
                .unwrap();
            if stopping {
                let preview = runs
                    .debug_preview(PreviewWorkflowDebugRequest {
                        run_id: run_id.clone(),
                        selection: WorkflowDebugSelection::NodeRunId(claimed.id.clone()),
                        base_revision: 1,
                        patch: vec![WorkflowDebugPatch::Replace {
                            path: "/scriptConfig/timeoutMs".into(),
                            value: json!(20_000),
                        }],
                    })
                    .unwrap();
                let store =
                    ora_db::workflow_debug::WorkflowDebugStore::new(runs.pool_for_test().clone());
                store
                    .claim(&CommitWorkflowDebugRequest {
                        run_id: run_id.clone(),
                        preview_id: preview.preview_id,
                        request_id: "stopping-revision".into(),
                    })
                    .unwrap();
            }
            // Physically stop the process before exiting the fixture; leave its durable attempt
            // uncompleted as it would be after an interrupted Desktop process.
            runs.script_attempts_for_test()
                .stop_and_wait(&ora_domain::WorkflowNodeRunId::new(&claimed.id))
                .await
                .unwrap();
            let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
            assert!(detail.nodes.iter().any(|node| node.id == claimed.id
                && node.status == ora_contracts::WorkflowNodeStatus::Running));
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let detail = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            let history = runs
                .debug_history(GetWorkflowDebugHistoryRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            if stopping {
                if let Some(operation) = history
                    .entries
                    .iter()
                    .find(|entry| entry.operation.request_id == "stopping-revision")
                {
                    if let WorkflowDebugPhase::StopFailed {
                        unsettled_node_run_ids,
                        ..
                    } = &operation.operation.phase
                    {
                        assert_eq!(unsettled_node_run_ids.len(), 1);
                        assert!(
                            detail
                                .nodes
                                .iter()
                                .any(|node| node.id == unsettled_node_run_ids[0]
                                    && node.status == ora_contracts::WorkflowNodeStatus::Running)
                        );
                        assert!(
                            runs.restart(ora_contracts::RestartWorkflowRunRequest {
                                run_id: run_id.clone()
                            })
                            .is_err()
                        );
                        break;
                    }
                }
            } else if detail.run.status == WorkflowRunStatus::Failed {
                assert!(detail.nodes.iter().any(|node| {
                    node.node_id == "s1"
                        && node
                            .error
                            .as_deref()
                            .is_some_and(|error| error.contains("interrupted_by_restart"))
                }));
                assert_eq!(
                    history.entries[0].operation.phase,
                    WorkflowDebugPhase::Applied { revision: 1 }
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "restart did not settle the durable script boundary"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(std::fs::read(marker).unwrap(), b"run\n");
    });
}

#[path = "debug_script_container_tests.rs"]
mod debug_script_container_tests;
