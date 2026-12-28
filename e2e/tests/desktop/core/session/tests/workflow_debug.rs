//! Run-page debug commands through the real scheduler, SQLite store and fake ACP process.
use super::workflow_resume::run_case;
use super::workflow_retry::{Published, TestError, prompt_texts, single_agent_graph, worker};
use super::{acp_calls, agent_ref};
use crate::setup::DesktopTestSetup;
use ora_contracts::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{fs, time::Duration};

/// Each graph binds once, even when it came from a different installation.
#[test]
fn workflow_routes_portable_models_before_prompt() -> Result<(), TestError> {
    run_case(async {
        for (agent, model, expected) in [
            (
                agent_ref().to_string(),
                "retired",
                "anthropic/claude-sonnet-4",
            ),
            (
                "foreign/missing".to_owned(),
                "retired",
                "anthropic/claude-sonnet-4",
            ),
            (agent_ref().to_string(), "openai/gpt-5", "openai/gpt-5"),
            (format!(" {} ", agent_ref()), "openai/gpt-5", "openai/gpt-5"),
        ] {
            let setup = DesktopTestSetup::new()?;
            let graph = single_agent_graph(json!({
                "executor":{"agentCli":agent,"modelId":model},"prompt":"check routing"
            }));
            let published = Published::new(&setup, graph)?;
            let run = published.start_run(None)?;
            let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
            assert_eq!(
                worker(&detail)?.1["effectiveExecutor"],
                json!({"agentCli":agent_ref(),"modelId":expected})
            );
            let route = worker(&detail)?.1["executorRoute"].clone();
            assert_eq!(
                route["requested"],
                json!({"agentCli":agent,"modelId":model})
            );
            assert_eq!(
                route["skipped"]
                    .as_array()
                    .ok_or("missing route exclusions")?
                    .len(),
                usize::from(model == "retired")
            );
            assert_eq!(prompt_texts(&published.package_root)?.len(), 1);
        }
        Ok(())
    })
}

/// Incomplete author intent is a repair request, unlike a complete foreign pair.
#[test]
fn workflow_rejects_incomplete_executors_before_prompt() -> Result<(), TestError> {
    run_case(async {
        for executor in [
            json!(null),
            json!({"agentCli": "@auto", "modelId": "@auto"}),
            json!({"agentCli": agent_ref(), "modelId": "@auto"}),
            json!({"agentCli": "@auto", "modelId": "known"}),
            json!({"agentCli": agent_ref()}),
            json!({"agentCli": " ", "modelId": "known"}),
            json!({"agentCli": agent_ref(), "modelId": "  "}),
        ] {
            let setup = DesktopTestSetup::new()?;
            let graph = single_agent_graph(json!({"executor": executor, "prompt": "never send"}));
            let published = Published::new(&setup, graph)?;
            let Err(error) = published.start_run(None) else {
                return Err("invalid executor was dispatched".into());
            };
            let error = error
                .downcast_ref::<ora_backend::BackendError>()
                .ok_or("backend error")?;
            let PublicError::WorkflowExecutorRequired(params) = error.public_error() else {
                return Err(format!("unexpected error: {error:?}").into());
            };
            assert_eq!(params.nodes, ["worker"]);
            assert!(prompt_texts(&published.package_root)?.is_empty());
        }
        Ok(())
    })
}

/// A deliberate whole-run restart rechecks the author's preference rather
/// than persisting the temporary binding from a previous attempt.
#[test]
fn workflow_restart_rechecks_the_restored_model() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let original = "openai/gpt-5";
        let graph = single_agent_graph(json!({
            "executor":{"agentCli":agent_ref(),"modelId":original},
            "prompt":"[observe-model] review"
        }));
        let published = Published::new(&setup, graph)?;
        let marker = published.package_root.join("retire_gpt");
        fs::write(&marker, "")?;
        let run = published.start_run(None)?;
        for (index, expected) in ["anthropic/claude-sonnet-4", original]
            .into_iter()
            .enumerate()
        {
            if index == 1 {
                fs::remove_file(&marker)?;
                published.runs.restart(RestartWorkflowRunRequest {
                    run_id: run.clone(),
                })?;
            }
            let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
            let payload = worker(&detail)?.1;
            assert_eq!(payload["executorRoute"]["requested"]["modelId"], original);
            assert_eq!(payload["effectiveExecutor"]["modelId"], expected);
            assert_eq!(
                fs::read_to_string(published.package_root.join("observed-model.txt"))?,
                expected
            );
            assert_eq!(prompt_texts(&published.package_root)?.len(), index + 1);
        }
        Ok(())
    })
}

/// Managed defaults can run even if the agent rejects every external model change.
#[test]
fn workflow_routes_leave_an_already_selected_model_untouched() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor":{"agentCli":agent_ref(),"modelId":"anthropic/claude-sonnet-4"},
            "prompt":"use the current model"
        }));
        let published = Published::new(&setup, graph)?;
        fs::write(published.package_root.join("reject_model_selection"), "")?;
        let run = published.start_run(None)?;
        published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        assert_eq!(prompt_texts(&published.package_root)?.len(), 1);
        Ok(())
    })
}

/// A listed model rejected during setup must never fall back to the old current value.
#[test]
fn workflow_routes_stop_on_rejected_selection() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(
            json!({"executor":{"agentCli":agent_ref(),"modelId":"openai/gpt-5"},"prompt":"must not send"}),
        );
        let published = Published::new(&setup, graph)?;
        fs::write(published.package_root.join("reject_model_selection"), "")?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert!(worker(&detail)?.1["effectiveExecutor"].is_null());
        assert!(prompt_texts(&published.package_root)?.is_empty());
        Ok(())
    })
}

/// An author's explicit restriction prevents even a ready local fallback from receiving data.
#[test]
fn workflow_routes_respect_agent_restrictions() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor":{"agentCli":"foreign/missing","modelId":"retired","onlyAgent":true},
            "prompt":"must not be sent"
        }));
        let published = Published::new(&setup, graph)?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_eq!(
            worker(&detail)?.1["executorRoute"]["reason"],
            json!("unavailable")
        );
        assert!(prompt_texts(&published.package_root)?.is_empty());
        Ok(())
    })
}

/// A provider can confirm the original close after the first cleanup grace has elapsed.
#[test]
fn late_provider_close_releases_the_original_cancel_fence() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
            "prompt": "must not start after cancellation"
        }));
        let published = Published::new(&setup, graph)?;
        let startup = published.package_root.join("hold_session_new");
        let close = published.package_root.join("hold_session_cleanup");
        fs::write(&startup, "")?;
        fs::write(&close, "")?;
        fs::write(published.package_root.join("observe_session_close"), "")?;
        fs::write(published.package_root.join("reject_session_delete"), "")?;
        let run = published.start_run(None)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !acp_calls(&published.package_root)
                .iter()
                .any(|call| call.starts_with("session/new "))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let release = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while published.detail(&run)?.run.status != WorkflowRunStatus::Cancelled {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok::<_, TestError>(())
            })
            .await??;
            fs::remove_file(startup)?;
            tokio::time::timeout(Duration::from_secs(5), async {
                while !acp_calls(&published.package_root)
                    .iter()
                    .any(|call| call.starts_with("session/close "))
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            tokio::time::sleep(Duration::from_secs(6)).await;
            assert_eq!(
                published.detail(&run)?.cancel_teardown,
                Some(WorkflowRunCancelTeardown::Stopping)
            );
            fs::remove_file(close)?;
            Ok::<_, TestError>(())
        };
        let (cancelled, released) = tokio::join!(
            published.runs.cancel(CancelWorkflowRunRequest {
                run_id: run.clone()
            }),
            release
        );
        released?;
        assert_eq!(cancelled?.run.status, WorkflowRunStatus::Cancelled);
        assert_eq!(published.detail(&run)?.cancel_teardown, None);
        assert!(
            published
                .backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|runtime| runtime.agent_ref == agent_ref()
                    && runtime.status == AgentStatus::Ready)
        );
        assert!(
            !acp_calls(&published.package_root)
                .iter()
                .any(|call| call.starts_with("session/prompt "))
        );
        Ok(())
    })
}

/// The workflow reports a real model-setup failure even if its unpublished provider refuses
/// cleanup. The same driver keeps the independent cleanup alive until the provider exits.
#[test]
fn setup_failure_is_reported_even_while_provider_cleanup_remains_unconfirmed()
-> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "fixture-model-does-not-exist"},
            "prompt": "must not reach the provider"
        }));
        let published = Published::new(&setup, graph)?;
        fs::write(published.package_root.join("no_session_models"), "")?;
        fs::write(published.package_root.join("observe_session_close"), "")?;
        fs::write(published.package_root.join("reject_session_cleanup"), "")?;
        let run = published.start_run(None)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !acp_calls(&published.package_root)
                .iter()
                .any(|call| call.starts_with("session/delete "))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let detail = published.settle(&run, WorkflowRunStatus::Failed).await?;
        let (node, payload) = worker(&detail)?;
        assert_eq!(node.status, WorkflowNodeStatus::Failed);
        assert_eq!(
            payload["error_detail"]["kind"],
            json!("workflow_model_not_found")
        );
        let error = published
            .runs
            .restart(RestartWorkflowRunRequest {
                run_id: run.clone(),
            })
            .err()
            .ok_or("restart admitted while original provider cleanup was unconfirmed")?;
        assert_eq!(
            error.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert_eq!(
            published
                .runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: None,
                    run_id: run.clone(),
                    rollback: Some(ResumeRollbackMode::Keep),
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
                .err()
                .ok_or("resume admitted before provider isolation")?
                .public_error()
                .code(),
            "workflow_run_cancel_teardown_pending"
        );
        assert_eq!(
            published.detail(&run)?.run.status,
            WorkflowRunStatus::Failed
        );
        let delete_run = published
            .runs
            .delete(DeleteWorkflowRunRequest {
                run_id: run.clone(),
            })
            .err()
            .ok_or("failed run was deleted before provider isolation")?;
        assert_eq!(
            delete_run.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        let delete_workflow = published
            .backend
            .workflows()
            .delete(DeleteWorkflowRequest {
                workflow_id: detail.run.workflow_id.clone(),
            })
            .err()
            .ok_or("workflow was deleted before provider isolation")?;
        assert_eq!(
            delete_workflow.public_error().code(),
            "workflow_active_runs"
        );
        assert!(
            !acp_calls(&published.package_root)
                .iter()
                .any(|call| call.starts_with("session/prompt "))
        );
        published
            .backend
            .plugins()
            .stop(StopPluginRequest {
                plugin_id: agent_ref(),
            })
            .await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if published.detail(&run)?.cancel_teardown.is_none() {
                    return Ok::<_, TestError>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        fs::remove_file(published.package_root.join("reject_session_cleanup"))?;
        published
            .backend
            .plugins()
            .activate(ActivatePluginRequest {
                plugin_id: agent_ref(),
            })
            .await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !published
                .backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|runtime| {
                    runtime.agent_ref == agent_ref() && runtime.status == AgentStatus::Ready
                })
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, TestError>(())
        })
        .await??;
        published.runs.restart(RestartWorkflowRunRequest {
            run_id: run.clone(),
        })?;
        let restarted = published.settle(&run, WorkflowRunStatus::Failed).await?;
        let (restarted_node, restarted_payload) = worker(&restarted)?;
        assert_ne!(restarted_node.id, node.id);
        assert_eq!(
            restarted_payload["error_detail"]["kind"],
            json!("workflow_model_not_found")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while published.detail(&run)?.cancel_teardown.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, TestError>(())
        })
        .await??;
        published
            .backend
            .workflows()
            .delete(DeleteWorkflowRequest {
                workflow_id: detail.run.workflow_id,
            })?;
        published
            .runs
            .delete(DeleteWorkflowRunRequest { run_id: run })?;
        Ok(())
    })
}

/// A transient SQLite failure after confirmed provider close cannot strand the run.
#[test]
fn failed_startup_retries_local_cleanup_after_provider_isolated() -> Result<(), TestError> {
    failed_startup_recovers_local_cleanup(false)
}

/// Another local deletion can win while the isolated startup is waiting to retry its cleanup.
#[test]
fn failed_startup_recovers_when_session_is_already_deleted() -> Result<(), TestError> {
    failed_startup_recovers_local_cleanup(true)
}

fn failed_startup_recovers_local_cleanup(delete_externally: bool) -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "fixture-model-does-not-exist"},
            "prompt": "must not reach the provider"
        }));
        let published = Published::new(&setup, graph)?;
        fs::write(published.package_root.join("no_session_models"), "")?;
        fs::write(published.package_root.join("observe_session_close"), "")?;
        let database = rusqlite::Connection::open(
            setup.backend_paths().app_data_directory.join("ora.sqlite3"),
        )?;
        database.execute_batch(
            "CREATE TABLE failed_cleanup_witness (attempt INTEGER);
            CREATE TRIGGER fail_unpublished_session_delete BEFORE UPDATE OF is_deleted ON sessions
            WHEN NEW.is_deleted = 1 BEGIN
                INSERT INTO failed_cleanup_witness VALUES (1);
                SELECT RAISE(FAIL, 'injected session delete failure');
            END;",
        )?;
        let run = published.start_run(None)?;
        let failed = published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_eq!(
            worker(&failed)?.1["error_detail"]["kind"],
            json!("workflow_model_not_found")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while database.query_row("SELECT count(*) FROM failed_cleanup_witness", [], |row| {
                row.get::<_, i64>(0)
            })? == 0
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, TestError>(())
        })
        .await??;
        // The close request is observed; while SQLite rejects deletion the original row
        // must remain and recovery must be fenced.
        let remaining: i64 = database.query_row(
            "SELECT count(*) FROM sessions WHERE is_deleted = 0",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(remaining, 1);
        assert_eq!(
            published.detail(&run)?.cancel_teardown,
            Some(WorkflowRunCancelTeardown::Stopping)
        );
        let error = published
            .runs
            .restart(RestartWorkflowRunRequest {
                run_id: run.clone(),
            })
            .err()
            .ok_or("local cleanup failure did not fence restart")?;
        assert_eq!(
            error.public_error().code(),
            "workflow_run_cancel_teardown_pending"
        );
        let original_close_calls = acp_calls(&published.package_root)
            .iter()
            .filter(|call| call.starts_with("session/close "))
            .count();
        assert!(original_close_calls > 0);
        database.execute_batch("DROP TRIGGER fail_unpublished_session_delete;")?;
        if delete_externally {
            // Reproduce the durable row state left by a concurrent project/worktree
            // cascade while leaving this test run readable for its recovery assertions.
            assert_eq!(
                database.execute(
                    "UPDATE sessions SET is_deleted = 1 WHERE is_deleted = 0",
                    []
                )?,
                1
            );
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while published.detail(&run)?.cancel_teardown.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, TestError>(())
        })
        .await??;
        let remaining: i64 = database.query_row(
            "SELECT count(*) FROM sessions WHERE is_deleted = 0",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(remaining, 0);
        assert_eq!(
            acp_calls(&published.package_root)
                .iter()
                .filter(|call| call.starts_with("session/close "))
                .count(),
            original_close_calls
        );
        published.runs.restart(RestartWorkflowRunRequest {
            run_id: run.clone(),
        })?;
        let restarted = published.settle(&run, WorkflowRunStatus::Failed).await?;
        assert_ne!(worker(&restarted)?.0.id, worker(&failed)?.0.id);
        assert_eq!(
            worker(&restarted)?.1["error_detail"]["kind"],
            json!("workflow_model_not_found")
        );
        Ok(())
    })
}

/// A close error cannot release cancellation; the original process exit supplies late evidence.
#[test]
fn cancelled_startup_waits_for_exit_after_provider_rejects_cleanup() -> Result<(), TestError> {
    super::current_thread_runtime()?.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(60),
            cancelled_startup_with_unconfirmed_cleanup(false),
        )
        .await?
    })
}

/// The same boundary holds when the original provider never answers session/close.
#[test]
fn cancelled_startup_waits_for_exit_after_provider_close_timeout() -> Result<(), TestError> {
    super::current_thread_runtime()?.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(45),
            cancelled_startup_with_unconfirmed_cleanup(true),
        )
        .await?
    })
}

async fn cancelled_startup_with_unconfirmed_cleanup(hold_close: bool) -> Result<(), TestError> {
    let setup = DesktopTestSetup::new()?;
    let graph = single_agent_graph(json!({
        "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
        "prompt": "must not start after cancellation"
    }));
    let published = Published::new(&setup, graph)?;
    let gate = published.package_root.join("hold_session_new");
    fs::write(&gate, "")?;
    fs::write(published.package_root.join("observe_session_close"), "")?;
    fs::write(published.package_root.join("reject_session_cleanup"), "")?;
    if hold_close {
        fs::write(published.package_root.join("hold_session_cleanup"), "")?;
    }
    let run = published.start_run(None)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !acp_calls(&published.package_root)
            .iter()
            .any(|call| call.starts_with("session/new "))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let check_and_stop = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if published.detail(&run)?.run.status == WorkflowRunStatus::Cancelled {
                    fs::remove_file(&gate)?;
                    return Ok::<_, TestError>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !acp_calls(&published.package_root)
                .iter()
                .any(|call| call.starts_with("session/close "))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let (expected_teardown, expected_error) = if hold_close {
            // Both bounded protocol calls have elapsed while the provider has refused to reply.
            tokio::time::sleep(Duration::from_secs(11)).await;
            (
                WorkflowRunCancelTeardown::Stopping,
                "workflow_run_cancel_teardown_pending",
            )
        } else {
            tokio::time::timeout(Duration::from_secs(3), async {
                while !acp_calls(&published.package_root)
                    .iter()
                    .any(|call| call.starts_with("session/delete "))
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            // The public cancel operation has a finite deadline. Its failed receipt must
            // continue fencing the run until this same provider generation really exits.
            tokio::time::timeout(Duration::from_secs(35), async {
                loop {
                    if published.detail(&run)?.cancel_teardown
                        == Some(WorkflowRunCancelTeardown::StopUnconfirmed)
                    {
                        return Ok::<_, TestError>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            (
                WorkflowRunCancelTeardown::StopUnconfirmed,
                "workflow_run_cancel_teardown_unconfirmed",
            )
        };
        let detail = published.detail(&run)?;
        assert_eq!(detail.cancel_teardown, Some(expected_teardown));
        let error = published
            .runs
            .restart(RestartWorkflowRunRequest {
                run_id: run.clone(),
            })
            .err()
            .ok_or("provider close was never confirmed")?;
        assert_eq!(error.public_error().code(), expected_error);
        published
            .backend
            .plugins()
            .stop(StopPluginRequest {
                plugin_id: agent_ref(),
            })
            .await?;
        Ok::<_, TestError>(())
    };
    let (cancelled, stopped) = tokio::join!(
        published.runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone()
        }),
        check_and_stop
    );
    stopped?;
    assert_eq!(cancelled?.run.status, WorkflowRunStatus::Cancelled);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if published.detail(&run)?.cancel_teardown.is_none() {
                return Ok::<_, TestError>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert!(
        !acp_calls(&published.package_root)
            .iter()
            .any(|call| call.starts_with("session/prompt "))
    );
    Ok(())
}

/// Starting from the visible attempt must change only the new dispatch, even after a retry.
#[test]
fn editing_a_finished_worker_dispatches_the_new_prompt_once() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
            "prompt": "first debug prompt"
        }));
        let published = Published::new(&setup, graph)?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let (old, _) = worker(&detail)?;
        let selection = WorkflowDebugSelection::NodeRunId(old.id.clone());
        let context = published
            .runs
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: run.clone(),
                selection: selection.clone(),
            })?;
        assert_eq!(
            Some(&context.target.scope_id),
            detail.root_scope_id.as_ref()
        );
        let effective: Value = serde_json::from_str(&context.graph)?;
        let node = effective["nodes"]
            .as_array()
            .and_then(|nodes| nodes.iter().find(|n| n["id"] == "worker"))
            .ok_or("selected worker missing from the effective graph")?;
        assert_eq!(node["data"]["agentConfig"]["prompt"], "first debug prompt");
        let preview = published.runs.debug_preview(PreviewWorkflowDebugRequest {
            run_id: run.clone(),
            selection,
            base_revision: context.base_revision,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/agentConfig/prompt".into(),
                value: json!("second debug prompt"),
            }],
        })?;
        assert!(preview.impact.invalidate.contains(&old.id));
        let request = CommitWorkflowDebugRequest {
            run_id: run.clone(),
            preview_id: preview.preview_id,
            request_id: "confirm-once".into(),
        };
        let receipt = published.runs.debug_commit(request.clone()).await?;
        assert_eq!(receipt.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(published.runs.debug_commit(request).await?, receipt);
        let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let (new, _) = worker(&detail)?;
        assert_ne!(old.id, new.id);
        let prompts = prompt_texts(&published.package_root)?;
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].contains("second debug prompt"));
        let attempt = |id| {
            published
                .runs
                .debug_attempt(GetWorkflowDebugAttemptRequest {
                    run_id: run.clone(),
                    node_run_id: id,
                })
        };
        assert!(attempt(old.id)?.superseded);
        assert_eq!(attempt(new.id)?.revision, Some(1));
        let history = published
            .runs
            .debug_history(GetWorkflowDebugHistoryRequest { run_id: run })?;
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].operation, receipt);
        Ok(())
    })
}

/// A debug edit must quiesce a real driver before its first provider response becomes visible.
#[test]
fn editing_a_worker_during_session_new_waits_for_isolation() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
            "prompt": "retired debug prompt"
        }));
        let mut graph: Value = serde_json::from_str(&graph)?;
        let mut next = graph["nodes"][1].clone();
        next["id"] = json!("next");
        next["data"]["agentConfig"]["prompt"] = json!("next prompt");
        graph["nodes"]
            .as_array_mut()
            .ok_or("missing nodes")?
            .push(next);
        graph["edges"] = json!([
            {"source": "start", "target": "worker"},
            {"source": "worker", "target": "next"},
            {"source": "next", "target": "output"}
        ]);
        let published = Published::new(&setup, graph.to_string())?;
        let gate = published.package_root.join("hold_session_new");
        fs::write(&gate, "2")?;
        let run = published.start_run(None)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while acp_calls(&published.package_root)
                .iter()
                .filter(|call| call.starts_with("session/new "))
                .count()
                < 2
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let detail = published.detail(&run)?;
        let old = detail
            .nodes
            .iter()
            .find(|node| node.node_id == "worker")
            .ok_or("missing running worker")?;
        let active = detail
            .nodes
            .iter()
            .find(|node| node.node_id == "next")
            .ok_or("missing downstream worker")?;
        assert!(active.session_id.is_none());
        let selection = WorkflowDebugSelection::NodeRunId(old.id.clone());
        let context = published
            .runs
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: run.clone(),
                selection: selection.clone(),
            })?;
        let preview = published.runs.debug_preview(PreviewWorkflowDebugRequest {
            run_id: run.clone(),
            selection,
            base_revision: context.base_revision,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/agentConfig/prompt".into(),
                value: json!("replacement debug prompt"),
            }],
        })?;
        let request = CommitWorkflowDebugRequest {
            run_id: run.clone(),
            preview_id: preview.preview_id,
            request_id: "confirm-during-session-new".into(),
        };
        let stop_observed = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let detail = published.detail(&run)?;
                    if detail.nodes.iter().any(|node| {
                        node.id == active.id && node.status == WorkflowNodeStatus::Cancelled
                    }) {
                        fs::remove_file(&gate)?;
                        return Ok::<_, TestError>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?
        };
        let (receipt, release) = tokio::join!(published.runs.debug_commit(request), stop_observed,);
        release?;
        assert_eq!(receipt?.phase, WorkflowDebugPhase::Applied { revision: 1 });
        published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let prompts = prompt_texts(&published.package_root)?;
        assert_eq!(prompts.len(), 3);
        assert!(prompts[0].contains("retired debug prompt"));
        assert!(prompts[1].contains("replacement debug prompt"));
        assert!(prompts[2].contains("next prompt"));
        Ok(())
    })
}

/// An explicit Loop break drains the other member while its provider is still creating a session.
#[test]
fn loop_break_stops_a_member_during_session_new() -> Result<(), TestError> {
    run_case(loop_break_during_session_new(false))
}

/// A whole-run cancel must inherit the in-flight isolation of a member already cancelled by Loop.
#[test]
fn whole_run_cancel_inherits_loop_break_startup_fence() -> Result<(), TestError> {
    run_case(loop_break_during_session_new(true))
}

async fn loop_break_during_session_new(cancel_entire_run: bool) -> Result<(), TestError> {
    let setup = DesktopTestSetup::new()?;
    let package_root = super::install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
    let journal = package_root.join("acp_calls.txt");
    let code = format!(
        "function main() {{ const fs = require('fs'); const until = Date.now() + 4000; while (Date.now() < until) {{ if (fs.existsSync({0}) && fs.readFileSync({0}, 'utf8').includes('session/new')) return {{ result: 'done' }}; Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10); }} throw new Error('agent never reached session/new'); }}",
        json!(journal)
    );
    let graph = json!({
        "schemaVersion": 2,
        "nodes": [
            {"id":"start","data":{"kind":"start"}},
            {"id":"loop","data":{"kind":"loop","loopConfig":{"maxIterations":2,"variables":[],"until":{"logic":"and","conditions":[]},"outputs":[{"name":"result","variableSelector":["writer","result"]}]}}},
            {"id":"entry","data":{"kind":"start","containerId":"loop"}},
            {"id":"slow","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":agent_ref(),"modelId":"anthropic/claude-sonnet-4"},"prompt":"must never reach the agent"}}},
            {"id":"writer","data":{"kind":"script","containerId":"loop","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":code},"outputs":[{"name":"result","valueType":"string"}],"timeoutMs":8000,"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}}}},
            {"id":"exit","data":{"kind":"loopExit","containerId":"loop"}},
            {"id":"out","data":{"kind":"output","outputs":[{"name":"result","variableSelector":["loop","result"]}]}}
        ],
        "edges":[
            {"source":"start","target":"loop"},{"source":"loop","target":"out"},
            {"source":"entry","target":"slow"},{"source":"entry","target":"writer"},
            {"source":"writer","target":"exit"}
        ]
    });
    let published = Published::new_local(&setup, graph.to_string())?;
    let gate = published.package_root.join("hold_session_new");
    fs::write(&gate, "")?;
    fs::write(published.package_root.join("observe_session_close"), "")?;
    let run = published.start_run(None)?;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let detail = published.detail(&run)?;
            if detail
                .nodes
                .iter()
                .any(|node| node.node_id == "slow" && node.status == WorkflowNodeStatus::Cancelled)
            {
                return Ok::<_, TestError>(());
            }
            if detail.run.status == WorkflowRunStatus::Failed {
                return Err(format!("loop failed before break: {:?}", detail.nodes).into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    if cancel_entire_run {
        let release = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let detail = published.detail(&run)?;
                    if detail.run.status == WorkflowRunStatus::Cancelled {
                        assert_eq!(
                            detail.cancel_teardown,
                            Some(WorkflowRunCancelTeardown::Stopping)
                        );
                        let rejected = published
                            .runs
                            .restart(RestartWorkflowRunRequest {
                                run_id: run.clone(),
                            })
                            .err()
                            .ok_or("restart crossed Loop member cleanup")?;
                        assert_eq!(
                            rejected.public_error().code(),
                            "workflow_run_cancel_teardown_pending"
                        );
                        fs::remove_file(&gate)?;
                        return Ok::<_, TestError>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?
        };
        let (cancelled, released) = tokio::join!(
            published.runs.cancel(CancelWorkflowRunRequest {
                run_id: run.clone()
            }),
            release
        );
        released?;
        assert_eq!(cancelled?.run.status, WorkflowRunStatus::Cancelled);
        assert_eq!(published.detail(&run)?.cancel_teardown, None);
    } else {
        fs::remove_file(&gate)?;
        published.settle(&run, WorkflowRunStatus::Succeeded).await?;
    }
    let calls = acp_calls(&published.package_root);
    assert!(
        calls.iter().any(|call| call.starts_with("session/close ")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.starts_with("session/prompt ")),
        "{calls:?}"
    );
    Ok(())
}
