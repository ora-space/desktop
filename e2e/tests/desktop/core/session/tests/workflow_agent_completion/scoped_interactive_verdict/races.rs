//! Runs competing public actions against the same active execution position.

use super::super::super::abnormal_support::wait_for_prompt_marker;
use super::*;
use pretty_assertions::assert_eq;

fn competing_actions(container: Container) -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_run_graph(&backend, &workspace, container.graph()?)?;
        let first = wait_for_verdict(&backend, &run_id, "failed", |_| true).await?;
        let passed = repair(&backend, &first, FIRST_REPAIR).await?;
        let stale_approval = approval(&passed, /*confirm_initial*/ false)?;
        let session_id = first.session_id.clone().ok_or("missing session")?;
        let stop = CancelSessionPromptRequest {
            session_id: session_id.clone(),
            node_run_id: Some(first.id.clone()),
            turn_id: None,
        };

        let stream = backend
            .sessions()
            .prompt(PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id,
                prompt: vec![ContentBlock::Text(TextContent::new("[fake-agent-silent]"))],
                record_prompt: Some(vec![ContentBlock::Text(TextContent::new("Hold this turn"))]),
                selected_skills: Vec::new(),
                model: None,
            })
            .await?;
        wait_for_node(&backend, &run_id, "agent", |r| {
            r.id == first.id && r.status == WorkflowNodeStatus::Running
        })
        .await?;
        wait_for_prompt_marker(&package, "[fake-agent-silent]").await?;
        // The new continuation owns this position. Its stop and an approval from the previous
        // turn must leave this same row waiting, with no business output or successor.
        let runs = backend.workflow_runs();
        let (old_confirm, stopped) =
            tokio::join!(runs.complete_node(stale_approval.clone()), async {
                backend.sessions().cancel_prompt(stop.clone())
            },);
        assert!(old_confirm.is_err());
        stopped?;
        drain_prompt(async { Ok(stream) }).await?;
        let stopped = wait_for_node(&backend, &run_id, "agent", |r| {
            r.id == first.id && r.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert!(blocker_kinds(&payload(&stopped)).contains(&"turn_stopped"));
        assert_eq!(payload(&stopped)["completion"]["stopCause"], "user_stopped");
        let view = detail(&backend, &run_id)?;
        assert_eq!(view.run.status, WorkflowRunStatus::AwaitingInput);
        assert!(stopped.output.is_none());
        assert!(
            !view
                .nodes
                .iter()
                .any(|r| r.node_id == "consumer" || r.node_id == "output")
        );

        let repaired = repair(&backend, &stopped, FIRST_REPAIR).await?;
        let rejected = runs
            .complete_node(stale_approval)
            .await
            .err()
            .ok_or("the previous turn's approval must not complete the repaired turn")?;
        assert!(matches!(
            rejected.public_error(),
            PublicError::WorkflowNodeSignalChanged(_)
        ));
        let confirm = approval(&repaired, /*confirm_initial*/ false)?;
        let (left, right) = tokio::join!(
            runs.complete_node(confirm.clone()),
            runs.complete_node(confirm.clone()),
        );
        assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
        let second = wait_for_verdict(&backend, &run_id, "failed", |r| r.id != first.id).await?;
        assert!(
            backend
                .workflow_runs()
                .complete_node(confirm)
                .await
                .is_err()
        );
        assert!(backend.sessions().cancel_prompt(stop).is_err());
        assert_blocked(&backend, &second, 2)?;
        let passed = repair(&backend, &second, SECOND_REPAIR).await?;
        backend
            .workflow_runs()
            .complete_node(approval(&passed, /*confirm_initial*/ false)?)
            .await?;
        assert_finished(
            &wait_for_run_end(&backend, &run_id).await?,
            container,
            &first,
            &second,
        )
    })
}

#[test]
fn foreach_interactive_verdict_competing_actions_settle_once() -> TestResult {
    competing_actions(Container::Foreach)
}

#[test]
fn while_interactive_verdict_competing_actions_settle_once() -> TestResult {
    competing_actions(Container::While)
}
