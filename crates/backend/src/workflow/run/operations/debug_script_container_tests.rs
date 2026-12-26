//! Candidate presentation must merge identical fingerprints but retain distinct breakpoints.
use super::*;
use pretty_assertions::assert_eq;

/// Two physical suffix positions with identical candidate configuration display once and save
/// one exact workflow/node/fingerprint key. Editing the file invalidates those reviewed bytes.
#[test]
fn debug_candidate_deduplicates_container_breakpoints_and_rejects_stale_entry_bytes() {
    run_test(async {
        let temp = TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = json!({"nodes":[
            {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[number]"}]}},
            {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","items"],"collectSelector":["member","val"]}}},
            {"id":"member","parentId":"iter","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"workspaceFile","path":"task.js"},"outputs":[{"name":"val","valueType":"number"}]}}},
            {"id":"out","data":{"kind":"output"}},
            {"id":"independent","data":{"kind":"condition","cases":[{"id":"yes","logic":"and","conditions":[{"variableSelector":["start","input"],"operator":"is","value":"go"}]}]}}
        ],"edges":[{"source":"start","target":"iter"},{"source":"iter","target":"member"},{"source":"iter","target":"out"},{"source":"start","target":"independent"},{"source":"independent","sourceHandle":"yes","target":"out"}]});
        let graph = json!({"schemaVersion":3,"graph":graph});
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::Unknown);
        let file = temp.path().join("fixture-project").join("task.js");
        let code =
            "require('fs').writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:1}));";
        std::fs::write(&file, code).unwrap();
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some("go".into()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.update_input(ora_contracts::UpdateWorkflowRunInputRequest {
            run_id: run_id.clone(),
            input: Some("go".into()),
            variables: [("items".into(), json!([1, 2, 3]))].into(),
        })
        .unwrap();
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
        let confirm = |preview_id, fingerprint| {
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "member".into(),
                    fingerprint,
                }],
            })
        };
        confirm(
            None,
            materials(None).scripts[0].fingerprint.clone().unwrap(),
        )
        .unwrap();
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        let fixture = ScriptDebugFixture {
            _temp: temp,
            backend,
            runs: runs.clone(),
            run_id: run_id.clone(),
            script_path: file.clone(),
        };
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let db = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
        let persisted: (i64, i64) = db.query_row(
            "SELECT json_extract(s.graph,'$.schemaVersion'), (
                SELECT COUNT(*) FROM workflow_debug_attempts a JOIN workflow_node_runs n ON n.id=a.node_run_id
                 WHERE n.run_id=r.id AND n.node_id='member' AND a.container_attempt IS NOT NULL
             ) FROM workflow_runs r JOIN workflow_snapshots s ON s.id=r.snapshot_id WHERE r.id=?1",
            [&run_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(persisted, (3, 3));
        drop(db);
        let member = |index| {
            runs.get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "member" && node.iteration == Some(index))
            .unwrap()
            .id
        };
        let preview = |index, revision| {
            runs.debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(member(index)),
                base_revision: revision,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/timeoutMs".into(),
                    value: json!(35_000),
                }],
            })
            .unwrap()
        };
        let later = preview(2, 0);
        let later_material = materials(Some(later.preview_id.clone()));
        let original_fp = later_material.scripts[0].fingerprint.clone().unwrap();
        assert_eq!(
            confirm(Some(later.preview_id.clone()), original_fp.clone())
                .unwrap()
                .confirmed_count,
            1
        );
        fixture
            .runs
            .debug_commit(fixture.commit_request(&later, "later"))
            .await
            .unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        std::fs::write(file.with_file_name("alternate.js"), code).unwrap();
        let different = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(member(1)),
                base_revision: 1,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/source".into(),
                    value: json!({"kind":"workspaceFile","path":"alternate.js"}),
                }],
            })
            .unwrap();
        let combinations = materials(Some(different.preview_id.clone())).scripts;
        assert_eq!(combinations.len(), 2);
        assert_ne!(combinations[0].fingerprint, combinations[1].fingerprint);
        assert_eq!(
            combinations
                .iter()
                .map(|item| item.timeout_ms)
                .collect::<Vec<_>>(),
            vec![60_000, 35_000]
        );
        assert_eq!(
            confirm(
                Some(different.preview_id.clone()),
                combinations[0].fingerprint.clone().unwrap()
            )
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: Some(different.preview_id),
                confirmations: combinations
                    .into_iter()
                    .map(|item| WorkflowScriptNodeConfirmation {
                        node_id: item.node_id,
                        fingerprint: item.fingerprint.unwrap()
                    })
                    .collect(),
            })
            .unwrap()
            .confirmed_count,
            2
        );
        let earlier = preview(1, 1);
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(runs.pool_for_test().clone());
        assert_eq!(
            store
                .effective_scripts_for_preview(&run_id, &earlier.preview_id)
                .unwrap()
                .len(),
            2
        );
        let candidate = materials(Some(earlier.preview_id.clone()));
        assert_eq!(candidate.scripts.len(), 1);
        let item = &candidate.scripts[0];
        assert_eq!(item.file_content.as_deref(), Some(code));
        assert_eq!(item.fingerprint.as_deref(), Some(original_fp.as_str()));
        assert!(item.confirmed);
        assert!(
            item.applicable_scope
                .as_deref()
                .is_some_and(|scope| scope.contains(','))
        );
        let changed_code = format!("// changed\n{code}");
        std::fs::write(&file, &changed_code).unwrap();
        assert_eq!(
            confirm(Some(earlier.preview_id.clone()), original_fp)
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_script_origin_blocked"
        );
        let refreshed = materials(Some(earlier.preview_id.clone()));
        assert_eq!(refreshed.scripts.len(), 1);
        assert_eq!(
            refreshed.scripts[0].file_content.as_deref(),
            Some(changed_code.as_str())
        );
        assert!(!refreshed.scripts[0].confirmed);
        let new_fp = refreshed.scripts[0].fingerprint.clone().unwrap();
        assert_eq!(
            confirm(Some(earlier.preview_id), new_fp.clone())
                .unwrap()
                .confirmed_count,
            1
        );
        let conn = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='member' AND fingerprint=?2", rusqlite::params![seeded.workflow_id,new_fp], |row| row.get(0)).unwrap();
        assert_eq!(count, 1);
        drop(conn);
        // A failed member edit that has already begun dispatch is rebuilt by ordinary failure
        // recovery. The old container's timeout and source edits must stay historical.
        let old_owner = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "iter")
            .unwrap()
            .id;
        let failure_edit = runs.debug_preview(PreviewWorkflowDebugRequest {
            run_id: run_id.clone(), selection: WorkflowDebugSelection::NodeRunId(member(2)), base_revision: 1,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/scriptConfig/source".into(), value: json!({"kind":"inline","code":"function main() { throw new Error('member failed'); }"}),
            }],
        }).unwrap();
        let failure_material = materials(Some(failure_edit.preview_id.clone()));
        confirm(
            Some(failure_edit.preview_id.clone()),
            failure_material.scripts[0].fingerprint.clone().unwrap(),
        )
        .unwrap();
        fixture
            .runs
            .debug_commit(fixture.commit_request(&failure_edit, "fail-member"))
            .await
            .unwrap();
        assert_eq!(fixture.wait_for_terminal().await, WorkflowRunStatus::Failed);
        let repair = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: run_id.clone(),
                intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Resume),
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        assert_eq!(repair.scripts.len(), 1);
        let item = &repair.scripts[0];
        assert_eq!(item.file_content.as_deref(), Some(changed_code.as_str()));
        assert_eq!(item.timeout_ms, 60_000);
        let resume = || {
            runs.resume_from_failure(ora_contracts::ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                script_confirmation_fingerprint: None,
                run_id: run_id.clone(),
                rollback: None,
                snapshot_id: None,
            })
        };
        assert_eq!(
            resume().unwrap_err().public_error().code(),
            "workflow_script_origin_blocked"
        );
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,
            run_id: run_id.clone(),
            intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Resume),
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: item.node_id.clone(),
                fingerprint: item.fingerprint.clone().unwrap(),
            }],
        })
        .unwrap();
        runs.set_interpreter_probe_for_test(|runtime| match runtime {
            ScriptRuntime::JavaScript => Err(AdapterError::InterpreterNotFound {
                runtime: "javascript",
            }),
            other => always_available_interpreter(other),
        });
        assert_eq!(
            resume().unwrap_err().public_error().code(),
            "workflow_script_interpreter_not_found"
        );
        runs.set_interpreter_probe_for_test(always_available_interpreter);
        resume().unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let new_owner = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.node_id == "iter")
            .unwrap()
            .id;
        assert_ne!(old_owner, new_owner);

        // Simulate the precise independent-failure race between claim and settlement. The
        // production strategy parks the new edit without reopening the terminal run, and the
        // next ordinary recovery must continue this same physical container at item one.
        let db = rusqlite::Connection::open(fixture._temp.path().join("ora.sqlite3")).unwrap();
        db.execute(
            "UPDATE workflow_runs SET run_status=1,finished_at=NULL WHERE id=?1",
            [&run_id],
        )
        .unwrap();
        let parked_code = "function main() { return { val: 9 }; }";
        let parked = runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(member(1)),
                base_revision: 2,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/source".into(),
                    value: json!({"kind":"inline","code":parked_code}),
                }],
            })
            .unwrap();
        let parked_material = materials(Some(parked.preview_id.clone()));
        let parked_fp = parked_material.scripts[0].fingerprint.clone().unwrap();
        confirm(Some(parked.preview_id.clone()), parked_fp.clone()).unwrap();
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(runs.pool_for_test().clone());
        store
            .claim(&fixture.commit_request(&parked, "parked-member"))
            .unwrap();
        db.execute(
            "UPDATE workflow_runs SET run_status=3,error='independent failure' WHERE id=?1",
            [&run_id],
        )
        .unwrap();
        db.execute("UPDATE workflow_node_runs SET status=3,error='independent failure' WHERE run_id=?1 AND node_id='independent' AND is_deleted=0", [&run_id]).unwrap();
        let now = 1_000;
        store
            .apply_after_stop(&run_id, "parked-member", now, |tx, preview| {
                crate::workflow::run::debug::strategy::settle(tx, &run_id, now, preview)
            })
            .unwrap();
        assert_eq!(fixture.wait_for_terminal().await, WorkflowRunStatus::Failed);
        assert_eq!(db.execute("DELETE FROM workflow_script_confirmations WHERE workflow_id=?1 AND node_id='member' AND fingerprint=?2", rusqlite::params![seeded.workflow_id,parked_fp]).unwrap(),1);
        drop(db);
        let continued = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: run_id.clone(),
                intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Resume),
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        assert_eq!(continued.scripts.len(), 1);
        assert_eq!(
            continued.scripts[0].inline_code.as_deref(),
            Some(parked_code)
        );
        assert!(!continued.scripts[0].confirmed);
        assert_eq!(
            resume().unwrap_err().public_error().code(),
            "workflow_script_origin_blocked"
        );
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,
            run_id: run_id.clone(),
            intent: Some(ora_contracts::WorkflowRunScriptConfirmationIntent::Resume),
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "member".into(),
                fingerprint: parked_fp,
            }],
        })
        .unwrap();
        runs.set_interpreter_probe_for_test(|runtime| match runtime {
            ScriptRuntime::JavaScript => Err(AdapterError::InterpreterNotFound {
                runtime: "javascript",
            }),
            other => always_available_interpreter(other),
        });
        assert_eq!(
            resume().unwrap_err().public_error().code(),
            "workflow_script_interpreter_not_found"
        );
        runs.set_interpreter_probe_for_test(always_available_interpreter);
        resume().unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let recovered = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        assert_eq!(
            recovered
                .nodes
                .iter()
                .find(|node| node.node_id == "iter")
                .unwrap()
                .id,
            new_owner
        );
        let recovered_outputs = recovered
            .nodes
            .iter()
            .filter(|node| {
                node.node_id == "member" && node.iteration.is_some_and(|index| index >= 1)
            })
            .collect::<Vec<_>>();
        assert_eq!(recovered_outputs.len(), 2);
        assert!(recovered_outputs.iter().all(|node| {
            node.output
                .as_deref()
                .is_some_and(|output| output.contains('9'))
        }));

        // An explicit whole-run restart opens a new root and container. The prior member's
        // inline edit remains historical; all new items must actually run the entry file.
        let old_member = recovered_outputs[0].id.clone();
        runs.restart(ora_contracts::RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let restarted = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        let restarted_owner = restarted
            .nodes
            .iter()
            .find(|node| node.node_id == "iter")
            .unwrap();
        assert_ne!(restarted_owner.id, new_owner);
        let members = restarted
            .nodes
            .iter()
            .filter(|node| node.node_id == "member")
            .collect::<Vec<_>>();
        assert_eq!(members.len(), 3);
        for node in members {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(node.output.as_deref().unwrap()).unwrap()
                    ["val"],
                json!(1),
            );
        }
        let history = runs
            .debug_attempt(ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: run_id.clone(),
                node_run_id: old_member,
            })
            .unwrap()
            .configuration
            .unwrap();
        assert_eq!(history["scriptConfig"]["source"]["code"], parked_code);
    });
}

/// Equivalent explicit defaults and whole-object replacements preserve the precise fingerprint
/// through candidate preview, accepted edit, and the attempt's historical replay.
#[test]
fn equivalent_script_defaults_and_working_dir_clear_keep_exact_fingerprint() {
    run_test(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::FileImport).await;
        let original = fixture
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
        let material = |preview_id| {
            fixture
                .runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,
                    run_id: fixture.run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id,
                })
                .unwrap()
                .scripts
                .remove(0)
        };
        let before = material(None);
        let effective = fixture
            .runs
            .debug_attempt(ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: fixture.run_id.clone(),
                node_run_id: original.clone(),
            })
            .unwrap()
            .configuration
            .unwrap();
        let config = &effective["scriptConfig"];
        let preview = |patch| {
            fixture.runs.debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(original.clone()),
                base_revision: 0,
                patch,
            })
        };
        for field in ["runtime", "source", "inputs", "timeoutMs", "retry", "env"] {
            let err = preview(vec![WorkflowDebugPatch::Replace {
                path: format!("/scriptConfig/{field}"),
                value: serde_json::Value::Null,
            }])
            .unwrap_err();
            assert_eq!(err.public_error().code(), "workflow_debug_patch_invalid");
        }
        let patch = [
            "runtime",
            "source",
            "inputs",
            "workingDir",
            "timeoutMs",
            "retry",
            "env",
        ]
        .into_iter()
        .map(|field| WorkflowDebugPatch::Replace {
            path: format!("/scriptConfig/{field}"),
            value: config[field].clone(),
        })
        .collect::<Vec<_>>();
        assert!(config["workingDir"].is_null());
        let accepted = preview(patch.clone()).unwrap();
        let candidate = material(Some(accepted.preview_id.clone()));
        assert_eq!(candidate.fingerprint, before.fingerprint);
        assert!(candidate.confirmed);
        fixture
            .runs
            .debug_commit(fixture.commit_request(&accepted, "defaults"))
            .await
            .unwrap();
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
        let new_attempt = detail
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s1" && node.id != original)
            .unwrap();
        let replay = fixture
            .runs
            .debug_attempt(ora_contracts::GetWorkflowDebugAttemptRequest {
                run_id: fixture.run_id.clone(),
                node_run_id: new_attempt.id,
            })
            .unwrap();
        assert_eq!(replay.configuration.unwrap()["scriptConfig"], *config);
        let history = fixture
            .runs
            .debug_history(GetWorkflowDebugHistoryRequest {
                run_id: fixture.run_id.clone(),
            })
            .unwrap();
        assert_eq!(history.entries[0].patch, patch);
    });
}

/// A local workspace script is exempt from confirmation and runs at its original path.
#[test]
fn local_workspace_script_executes_original_entry_path() {
    run_test(async {
        let temp = TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = json!({"nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"local","data":{"kind":"script","scriptConfig":{"runtime":"javascript","source":{"kind":"workspaceFile","path":"task.js"},"outputs":[{"name":"val","valueType":"string"}]}}}
        ],"edges":[{"source":"start","target":"local"}]});
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        let path = temp.path().join("fixture-project").join("task.js");
        std::fs::write(
            &path,
            r#"const path = require('path');
if (path.resolve(__filename) !== path.resolve(process.cwd(), 'task.js')) process.exit(42);
require('fs').writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:'original-path'}));"#,
        )
        .unwrap();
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
        let materials = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        assert!(!materials.requires_confirmation);
        assert!(materials.scripts.is_empty());
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        let fixture = ScriptDebugFixture {
            _temp: temp,
            backend,
            runs: runs.clone(),
            run_id: run_id.clone(),
            script_path: path,
        };
        assert_eq!(
            fixture.wait_for_terminal().await,
            WorkflowRunStatus::Succeeded
        );
        let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
        assert!(detail.nodes.iter().any(|node| {
            node.node_id == "local"
                && node
                    .output
                    .as_deref()
                    .is_some_and(|output| output.contains("original-path"))
        }));
    });
}
/// Bindings must be valid at the selected attempt's recorded input position.
#[test]
fn debug_preview_reports_invalid_script_input_binding_path() {
    run_test(async {
        let fixture = start_confirmed_inline_script_run(WorkflowOrigin::Unknown).await;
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
        for selector in [
            json!(["missing", "value"]),
            json!(["start", "input", "missing"]),
        ] {
            let err = fixture
                .runs
                .debug_preview(PreviewWorkflowDebugRequest {
                    run_id: fixture.run_id.clone(),
                    selection: WorkflowDebugSelection::NodeRunId(selected.clone()),
                    base_revision: 0,
                    patch: vec![WorkflowDebugPatch::Replace {
                        path: "/scriptConfig/inputs".into(),
                        value: json!([{"name":"arg","variableSelector":selector}]),
                    }],
                })
                .unwrap_err();
            assert!(
                matches!(err.public_error(), ora_contracts::PublicError::WorkflowDebugPatchInvalid(params) if params.path == "/scriptConfig/inputs"),
                "{err:?}"
            );
        }
        let err = fixture
            .runs
            .debug_preview(PreviewWorkflowDebugRequest {
                run_id: fixture.run_id.clone(),
                selection: WorkflowDebugSelection::NodeRunId(selected),
                base_revision: 0,
                patch: vec![WorkflowDebugPatch::Replace {
                    path: "/scriptConfig/env".into(),
                    value: json!({"CUSTOM":"example"}),
                }],
            })
            .unwrap_err();
        assert!(
            matches!(err.public_error(), ora_contracts::PublicError::WorkflowDebugPatchInvalid(params) if params.path == "/scriptConfig/env")
        );
    });
}
