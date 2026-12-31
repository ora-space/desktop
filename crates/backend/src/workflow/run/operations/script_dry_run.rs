use super::WorkflowRuns;
use crate::error::BackendError;
use crate::repository_work::spawn_repository_work;
use ora_application::WorkflowRepository;
use ora_contracts::{
    CancelWorkflowScriptDryRunRequest, CancelWorkflowScriptDryRunResponse,
    DryRunWorkflowScriptRequest, DryRunWorkflowScriptResponse,
};
use ora_db::SqliteWorkflowRepository;
use ora_domain::{WorkflowId, WorkflowOrigin};

impl WorkflowRuns {
    /// Runs an unsaved script node configuration against mock inputs without persisting a run.
    pub async fn dry_run_script(
        &self,
        request: DryRunWorkflowScriptRequest,
    ) -> Result<DryRunWorkflowScriptResponse, BackendError> {
        let workspace_id = request
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ora_domain::WorkspaceId::new);
        // A script has nowhere to run for a project on a server; running it without the project
        // would only produce a misleading result on this computer.
        if let Some(id) = &workspace_id
            && let Ok(crate::workspace::WorkspaceExecution::Remote(_)) =
                crate::task::workspace_execution(&self.pool, id)
        {
            return Err(crate::workspace::location_unsupported());
        }
        let origin = match request.workflow_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => {
                let repository = SqliteWorkflowRepository::new(self.pool.clone());
                let id = WorkflowId::new(id.to_owned());
                spawn_repository_work(move || {
                    repository
                        .find_workflow(&id)
                        .map(|workflow| {
                            workflow.map_or(WorkflowOrigin::Unknown, |workflow| workflow.origin)
                        })
                        .map_err(|err| {
                            BackendError::internal("failed to load dry-run workflow origin", err)
                        })
                })
                .await?
            }
            None => WorkflowOrigin::Unknown,
        };
        let workspace_cwd = workspace_id.map(|id| {
            self.agent_runtime
                .workspace_cwd(&id)
                .map_err(|err| format!("could not resolve workspace `{id}`: {err}"))
        });
        let backend = crate::workflow::run::script::LocalProcessBackend;
        let holder = crate::worktree_admission::Holder {
            kind: "script_dry_run",
            id: request.dry_run_id.clone(),
            name: "Script dry run".into(),
            status: "running",
        };
        let unscoped = if !matches!(&workspace_cwd, Some(Ok(_))) {
            Some(self.run_admissions.reserve_unscoped_work(holder.clone())?)
        } else {
            None
        };
        let admission = if let Some(Ok(path)) = &workspace_cwd {
            let owner = self.run_admissions.clone();
            let root = path.clone();
            let ticket =
                spawn_repository_work(move || owner.reserve_operation(&root, holder)).await?;
            let mut reservations = crate::workflow::run::script::ScriptReservations::new(
                self.run_admissions.clone(),
                ticket,
            );
            if let Ok(config) =
                ora_application::parse_script_config_for_dry_run(&request.script_config)
                && let Ok(cwd) = crate::workflow::run::script::resolve_working_dir(
                    path,
                    config.working_dir.as_deref(),
                )
            {
                reservations.admit_cwd(&cwd).await?;
            }
            Some(reservations)
        } else {
            None
        };
        Ok(
            crate::workflow::run::script::execute_script_dry_run_admitted(
                request,
                origin,
                workspace_cwd,
                &backend,
                &self.script_dry_runs,
                admission,
                unscoped,
            )
            .await,
        )
    }

    /// Cancels a dry-run before registration or waits for its active process tree to exit.
    pub async fn cancel_script_dry_run(
        &self,
        request: CancelWorkflowScriptDryRunRequest,
    ) -> Result<CancelWorkflowScriptDryRunResponse, BackendError> {
        let cancelled = self
            .script_dry_runs
            .cancel_and_wait(request.dry_run_id.trim())
            .await;
        Ok(CancelWorkflowScriptDryRunResponse { cancelled })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Backend, test_backend::backend_paths, workflow::run::test_fixture::seeded_workflow,
    };
    use ora_contracts::ScriptDryRunStatus;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Resolves the source from persisted workflow data and restricts even unknown IDs.
    #[tokio::test]
    async fn dry_run_script_resolves_stored_workflow_origin() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let local = seeded_workflow(
            &temp,
            &runs.pool,
            r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#,
        );
        let script_config = json!({
            "runtime": "javascript",
            "source": { "kind": "workspaceFile", "path": "script.js" },
        })
        .to_string();
        for (workflow_id, expected_message) in [
            (Some(local.workflow_id), "workspaceId is required"),
            (
                Some("unknown-workflow".to_owned()),
                "only dry-run inline scripts",
            ),
            (None, "only dry-run inline scripts"),
        ] {
            let result = runs
                .dry_run_script(DryRunWorkflowScriptRequest {
                    dry_run_id: "check-origin".to_owned(),
                    workflow_id,
                    workspace_id: None,
                    script_config: script_config.clone(),
                    mock_inputs: "{}".to_owned(),
                })
                .await
                .unwrap();
            assert_eq!(result.status, ScriptDryRunStatus::Failed);
            assert_eq!(
                result.failure_kind.as_deref(),
                Some("script_invalid_config")
            );
            assert!(result.failure_message.unwrap().contains(expected_message));
        }
    }

    /// Verifies that dry-running a failing local script with retry enabled executes only once and
    /// writes nothing to `workflow_runs`, `workflow_node_runs`, or `sessions`.
    #[tokio::test]
    async fn dry_run_script_writes_no_tables_and_ignores_retry() {
        if crate::workflow::run::script::probe_interpreter(
            ora_application::ScriptRuntime::JavaScript,
        )
        .is_err()
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let local = seeded_workflow(
            &temp,
            &runs.pool,
            r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#,
        );
        let db_path = temp.path().join("ora.sqlite3");
        let table_counts = || -> (i64, i64, i64) {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let workflow_runs: i64 = conn
                .query_row("SELECT COUNT(*) FROM workflow_runs", [], |row| row.get(0))
                .unwrap();
            let workflow_node_runs: i64 = conn
                .query_row("SELECT COUNT(*) FROM workflow_node_runs", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let sessions: i64 = conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            (workflow_runs, workflow_node_runs, sessions)
        };
        let before = table_counts();
        let attempts_file = temp.path().join("dry-run-attempts.txt");
        let script_config = json!({
            "runtime": "javascript",
            "source": {
                "kind": "inline",
                "code": "const fs = require('fs');\nfunction main(inputs) {\n  fs.appendFileSync(inputs.attemptsPath, 'attempt\\n');\n  process.exit(7);\n}\n"
            },
            "retry": {
                "enabled": true,
                "maxRetries": 3,
                "initialDelaySeconds": 1
            }
        })
        .to_string();

        let request = DryRunWorkflowScriptRequest {
            dry_run_id: "no-persist-no-retry".to_owned(),
            workflow_id: Some(local.workflow_id),
            workspace_id: None,
            script_config,
            mock_inputs: json!({
                "attemptsPath": attempts_file.to_string_lossy()
            })
            .to_string(),
        };
        let permit = backend
            .try_install_update(&backend.update_impact())
            .expect("idle update confirmation");
        let refused = runs.dry_run_script(request.clone()).await.unwrap_err();
        assert!(matches!(
            refused.public_error(),
            ora_contracts::PublicError::WorkspaceBusy(_)
        ));
        assert!(!attempts_file.exists());
        drop(permit);
        let result = runs.dry_run_script(request).await.unwrap();

        assert_eq!(result.status, ScriptDryRunStatus::Failed);
        assert_eq!(result.failure_kind.as_deref(), Some("script_non_zero_exit"));
        assert_eq!(result.exit_code, Some(7));
        let recorded = std::fs::read_to_string(&attempts_file).unwrap();
        assert_eq!(recorded.lines().count(), 1);
        assert_eq!(table_counts(), before);
    }
    #[tokio::test]
    async fn dry_run_admits_actual_nested_checkout_before_process_start() {
        use crate::worktree_admission::{Holder, WorktreeRegion};
        let temp = tempfile::tempdir().unwrap();
        let root = crate::workflow::run::test_fixture::init_git_workspace(&temp);
        assert!(
            std::process::Command::new("git")
                .current_dir(&root)
                .args(["worktree", "add", "--quiet", "--detach", "nested"])
                .status()
                .unwrap()
                .success()
        );
        let nested = root.join("nested");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let script_config = json!({"runtime":"javascript","source":{"kind":"inline","code":"const fs = require('fs'); async function main() { fs.writeFileSync('entered', 'actual nested cwd'); while (!fs.existsSync('release')) await new Promise(resolve => setTimeout(resolve, 20)); return {}; }"},"workingDir":"nested","outputs":[],"timeoutMs":10000,"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}});
        let graph = json!({"nodes":[{"id":"start","data":{"kind":"start"}},{"id":"s1","data":{"kind":"script","scriptConfig":script_config.clone()}},{"id":"out","data":{"kind":"output"}}],"edges":[{"source":"start","target":"s1"},{"source":"s1","target":"out"}]}).to_string();
        let local = seeded_workflow(&temp, &runs.pool, &graph);
        let gate = runs.worktree_admission_for_test();
        let exclusive = gate
            .try_exclusive(
                WorktreeRegion::resolve(&nested).unwrap(),
                Holder {
                    kind: "run",
                    id: "recovery".into(),
                    name: "Recovery".into(),
                    status: "recovering",
                },
            )
            .unwrap();
        let run = runs
            .create(ora_contracts::CreateWorkflowRunRequest {
                workspace_id: local.workspace_id.clone(),
                workflow_id: local.workflow_id.clone(),
                locale: ora_contracts::WorkflowRunLocale::EnUs,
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
        runs.start(ora_contracts::StartWorkflowRunRequest {
            run_id: run.clone(),
        })
        .unwrap();
        let await_terminal = |id: String| {
            let runs = runs.clone();
            async move {
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    loop {
                        let status = runs
                            .get(ora_contracts::GetWorkflowRunRequest { run_id: id.clone() })
                            .unwrap()
                            .run
                            .status;
                        if matches!(
                            status,
                            ora_contracts::WorkflowRunStatus::Succeeded
                                | ora_contracts::WorkflowRunStatus::Failed
                        ) {
                            break status;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap()
            }
        };
        assert_eq!(
            await_terminal(run.clone()).await,
            ora_contracts::WorkflowRunStatus::Failed
        );
        assert!(!nested.join("entered").exists());
        let request = DryRunWorkflowScriptRequest {
            dry_run_id: "nested-dry-run".into(),
            workflow_id: Some(local.workflow_id),
            workspace_id: Some(local.workspace_id),
            script_config: script_config.to_string(),
            mock_inputs: "{}".into(),
        };
        let error = runs.dry_run_script(request.clone()).await.unwrap_err();
        assert!(matches!(
            error.public_error(),
            ora_contracts::PublicError::WorkspaceBusy(_)
        ));
        assert!(!nested.join("entered").exists());
        drop(exclusive);
        runs.restart(ora_contracts::RestartWorkflowRunRequest {
            run_id: run.clone(),
        })
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !nested.join("entered").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let impact = backend.update_impact();
        assert!(matches!(&impact, crate::UpdateImpact::Known { work }
            if work.len() == 1 && work[0].kind == "run" && work[0].id == run));
        // A real nested script has two physical reservations but one confirmed work identity.
        // Installation freezes the next dry-run at the public operation without stopping this one.
        let permit = backend
            .try_install_update(&impact)
            .expect("confirmed workflow work");
        let rejected = runs.dry_run_script(request.clone()).await.unwrap_err();
        assert!(matches!(
            rejected.public_error(),
            ora_contracts::PublicError::WorkspaceBusy(_)
        ));
        drop(permit);
        assert!(
            gate.try_exclusive(
                WorktreeRegion::resolve(&nested).unwrap(),
                Holder {
                    kind: "run",
                    id: "nested-recovery".into(),
                    name: "Nested recovery".into(),
                    status: "recovering"
                }
            )
            .is_err()
        );
        std::fs::write(nested.join("release"), "").unwrap();
        assert_eq!(
            await_terminal(run).await,
            ora_contracts::WorkflowRunStatus::Succeeded
        );
        assert_eq!(
            std::fs::read_to_string(nested.join("entered")).unwrap(),
            "actual nested cwd"
        );
        std::fs::remove_file(nested.join("entered")).unwrap();

        let result = runs.dry_run_script(request).await.unwrap();
        assert_eq!(result.status, ScriptDryRunStatus::Succeeded);
        assert_eq!(
            std::fs::read_to_string(nested.join("entered")).unwrap(),
            "actual nested cwd"
        );
    }
}
