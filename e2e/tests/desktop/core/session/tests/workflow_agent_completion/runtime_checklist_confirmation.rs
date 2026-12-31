//! Human confirmation and forced completion of a runtime checklist through the production Backend.
//!
//! Every case starts from a real declaration: the fake agent calls the loopback checklist tool, the
//! park seals the revision, and the `confirm_workflow_node_checklist` command or `complete_node`
//! then runs against that parked row. Checklist state is read back from SQLite so a projected DTO
//! cannot hide what the completion gate actually consulted.

use super::runtime_checklist::{runtime_checklist_graph, stored_checklist, stored_payload};
use super::*;
use pretty_assertions::assert_eq;

/// Sends the checklist confirmation for the revision and digest the case supplies.
async fn confirm_checklist(
    backend: &Backend,
    parked: &WorkflowNodeRun,
    revision: u32,
    digest: &str,
) -> Result<WorkflowRun, BackendError> {
    backend
        .workflow_runs()
        .confirm_workflow_node_checklist(ConfirmWorkflowNodeChecklistRequest {
            run_id: parked.run_id.clone(),
            node_id: parked.node_id.clone(),
            node_run_id: parked.id.clone(),
            revision,
            digest: digest.to_string(),
        })
        .await
        .map(|response| response.run)
}

/// Reads the blocker kinds of a rejected completion in the order the backend listed them.
fn rejection_kinds(error: &BackendError) -> Result<Vec<WorkflowNodeCompletionBlockerKind>, String> {
    match error.public_error() {
        PublicError::WorkflowNodeIncomplete(params) => {
            Ok(params.blockers.iter().map(|blocker| blocker.kind).collect())
        }
        other => Err(format!("unexpected rejection: {other:?}")),
    }
}

/// Parks the first turn of a checklist-enabled node after the agent declared the given items.
async fn parked_with_declaration(
    setup: &DesktopTestSetup,
    backend: &Backend,
    workspace_id: &str,
    marker: &str,
) -> Result<WorkflowNodeRun, Box<dyn std::error::Error>> {
    let run_id = start_run_graph(
        backend,
        workspace_id,
        runtime_checklist_graph(&format!(
            "prepare the release notes [fake-checklist:{marker}]"
        )),
    )?;
    let parked = wait_for_node(backend, &run_id, "agent", |node| {
        node.status == WorkflowNodeStatus::Pending
            && node.session_id.is_some()
            && payload(node)["deliverableChecklist"]["current"]["revision"].is_u64()
    })
    .await?;
    assert_eq!(
        stored_checklist(setup, &parked.id)?["confirmation"],
        Value::Null,
        "parking a declaration never confirms it"
    );
    Ok(parked)
}

/// Reads the current sealed revision and digest the confirmation must bind to.
fn current_revision_and_digest(parked: &WorkflowNodeRun) -> (u32, String) {
    let current = &payload(parked)["deliverableChecklist"]["current"];
    (
        current["revision"].as_u64().unwrap_or_default() as u32,
        current["digest"].as_str().unwrap_or_default().to_string(),
    )
}

/// Completes the opening turn once the checklist no longer blocks it.
async fn complete_opening_turn(
    backend: &Backend,
    parked: &WorkflowNodeRun,
) -> Result<(), BackendError> {
    let signal_id = payload(parked)["agentSignal"]["signalId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    complete(
        backend,
        &parked.run_id,
        Some(true),
        false,
        Some(ConfirmAgentCompletion { signal_id }),
    )
    .await
}

/// The sealed revision is read back through the real command: a stale digest is refused, the
/// matching confirmation is written without touching the completion snapshot, and the plain
/// completion then succeeds with the confirmation still attached.
#[test]
fn runtime_checklist_confirmation_binds_the_revision_and_unlocks_plain_completion() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seeded_workspace(&setup, &backend)?;
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        std::fs::write(reports.join("summary.md"), "summary")?;
        let parked =
            parked_with_declaration(&setup, &backend, &workspace_id, "reports/summary.md").await?;
        let (revision, digest) = current_revision_and_digest(&parked);
        assert_eq!(revision, 1, "the opening turn seals revision 1");
        let parked_payload = payload(&parked);
        assert_eq!(
            blocker_kinds(&parked_payload),
            vec!["turn_unconfirmed", "agent_confirmation_pending"],
            "checklist blockers are live completion checks, not part of the parked snapshot"
        );
        assert_eq!(
            parked_payload["completion"]["parkKind"],
            json!("awaiting_user")
        );

        // Unconfirmed: a plain completion is refused and names the unconfirmed revision next to
        // the opening-turn gates, without writing anything.
        let unconfirmed = complete(&backend, &parked.run_id, None, false, None)
            .await
            .err()
            .ok_or("an unconfirmed checklist cannot complete")?;
        assert_eq!(
            rejection_kinds(&unconfirmed)?,
            vec![
                WorkflowNodeCompletionBlockerKind::TurnUnconfirmed,
                WorkflowNodeCompletionBlockerKind::ChecklistConfirmationPending,
                WorkflowNodeCompletionBlockerKind::AgentConfirmationPending,
            ],
            "{unconfirmed:?}"
        );

        // The confirmation binds to the exact revision and digest: a stale digest or revision is
        // refused with the actual values, and nothing is written.
        for (stale_revision, stale_digest) in [
            (revision, "stale-digest".to_string()),
            (revision + 1, digest.clone()),
        ] {
            let changed = confirm_checklist(&backend, &parked, stale_revision, &stale_digest)
                .await
                .err()
                .ok_or("a stale checklist confirmation must be refused")?;
            assert_eq!(
                changed.public_error(),
                &PublicError::WorkflowNodeChecklistChanged(Box::new(
                    WorkflowNodeChecklistChangedParams {
                        node_id: "agent".to_string(),
                        expected_revision: stale_revision,
                        expected_digest: stale_digest,
                        actual_revision: Some(revision),
                        actual_digest: Some(digest.clone()),
                    }
                )),
                "{changed:?}"
            );
            assert_eq!(
                stored_checklist(&setup, &parked.id)?["confirmation"],
                Value::Null,
                "a refused confirmation writes nothing"
            );
        }

        // The matching confirmation returns the refreshed run and writes only the confirmation:
        // the node keeps waiting, the snapshot and the sealed revision are untouched.
        let confirmed_run = confirm_checklist(&backend, &parked, revision, &digest).await?;
        assert_eq!(confirmed_run.id, parked.run_id);
        assert_eq!(confirmed_run.status, WorkflowRunStatus::AwaitingInput);
        let waiting = wait_for_node(&backend, &parked.run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["deliverableChecklist"]["confirmation"]["by"] == json!("human")
        })
        .await?;
        assert_eq!(
            waiting.id, parked.id,
            "confirming does not create a node run"
        );
        let stored = stored_checklist(&setup, &parked.id)?;
        let confirmation = &stored["confirmation"];
        assert_eq!(confirmation["by"], json!("human"), "{stored}");
        let confirmed_at = confirmation["at"].as_i64().ok_or("confirmation time")?;
        assert_eq!(
            confirmation["items"], stored["current"]["items"],
            "the confirmation snapshots the items of the revision it binds"
        );
        assert_eq!(
            stored["current"],
            parked_payload["deliverableChecklist"]["current"]
        );
        assert_eq!(
            stored["observation"], parked_payload["deliverableChecklist"]["observation"],
            "confirmation is not a new observation"
        );
        let waiting_payload = payload(&waiting);
        assert_eq!(
            waiting_payload["completion"], parked_payload["completion"],
            "confirmation does not rewrite the parked completion snapshot"
        );
        assert!(
            waiting_payload.get("completion_forced").is_none(),
            "confirmation is never a forced completion"
        );

        // Repeating the same confirmation is idempotent: the time and the snapshot stay as written.
        confirm_checklist(&backend, &waiting, revision, &digest).await?;
        let repeated = stored_checklist(&setup, &parked.id)?;
        assert_eq!(
            repeated["confirmation"]["at"],
            json!(confirmed_at),
            "{repeated}"
        );
        assert_eq!(repeated["confirmation"]["items"], confirmation["items"]);

        // The ordinary completion now crosses every gate and keeps the human confirmation.
        complete_opening_turn(&backend, &waiting).await?;
        let finished = wait_for_run_end(&backend, &parked.run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("agent node")?;
        assert_eq!(agent.status, WorkflowNodeStatus::Succeeded);
        let completed = payload(agent);
        assert_eq!(completed["requester"], json!("agent"));
        assert_eq!(completed["confirmation"]["by"], json!("human"));
        assert!(
            completed.get("completion_forced").is_none(),
            "a confirmed checklist completes ordinarily: {completed}"
        );
        assert_eq!(
            completed["deliverableChecklist"]["confirmation"], stored["confirmation"],
            "completion keeps the confirmation exactly as the command wrote it"
        );
        Ok(())
    })
}

/// A confirmed checklist still checks its items: the missing file blocks the plain completion,
/// and completing the file lets the same plain request succeed without force.
#[test]
fn runtime_checklist_confirmed_items_block_until_present_then_plain_completion_succeeds()
-> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seeded_workspace(&setup, &backend)?;
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        let parked =
            parked_with_declaration(&setup, &backend, &workspace_id, "reports/missing.md").await?;
        let (revision, digest) = current_revision_and_digest(&parked);
        confirm_checklist(&backend, &parked, revision, &digest).await?;
        let confirmed = wait_for_node(&backend, &parked.run_id, "agent", |node| {
            payload(node)["deliverableChecklist"]["confirmation"]["by"] == json!("human")
        })
        .await?;

        // The confirmation does not lift the item check, and force is not what the retry uses.
        let before_rejection = stored_payload(&setup, &parked.id)?;
        assert!(
            before_rejection.get("completion_forced").is_none(),
            "{before_rejection}"
        );
        let missing = complete_opening_turn(&backend, &confirmed)
            .await
            .err()
            .ok_or("a confirmed checklist still requires its items")?;
        assert_eq!(
            rejection_kinds(&missing)?,
            vec![WorkflowNodeCompletionBlockerKind::ChecklistItemMissing],
            "{missing:?}"
        );
        // The refusal writes nothing: SQLite still holds the row as read before the request,
        // with no forced-completion audit and the sealed revision and confirmation untouched.
        let after_rejection = stored_payload(&setup, &parked.id)?;
        assert!(
            after_rejection.get("completion_forced").is_none(),
            "a refused completion leaves no audit: {after_rejection}"
        );
        assert_eq!(
            after_rejection["deliverableChecklist"]["confirmation"],
            before_rejection["deliverableChecklist"]["confirmation"],
            "{after_rejection}"
        );
        assert_eq!(
            after_rejection["deliverableChecklist"]["current"],
            before_rejection["deliverableChecklist"]["current"],
            "{after_rejection}"
        );

        std::fs::write(reports.join("missing.md"), "added")?;
        complete_opening_turn(&backend, &confirmed).await?;
        let finished = wait_for_run_end(&backend, &parked.run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("agent node")?;
        let completed = payload(agent);
        assert_eq!(completed["requester"], json!("agent"));
        assert_eq!(completed["confirmation"]["by"], json!("human"));
        assert!(
            completed.get("completion_forced").is_none(),
            "the retry after producing the file is an ordinary completion: {completed}"
        );
        Ok(())
    })
}

/// Force on the opening turn overrides the unconfirmed checklist through the narrowed
/// `confirmInitialTurn + force` rule and audits the override without writing a confirmation.
#[test]
fn runtime_checklist_force_on_the_opening_turn_audits_the_override_without_confirming() -> TestResult
{
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace_id = seeded_workspace(&setup, &backend)?;
        // The declared item exists, so the audit below names only the gates force actually covers.
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        std::fs::write(reports.join("summary.md"), "summary")?;
        let parked =
            parked_with_declaration(&setup, &backend, &workspace_id, "reports/summary.md").await?;
        let sealed = stored_checklist(&setup, &parked.id)?;
        let gates = vec![
            WorkflowNodeCompletionBlockerKind::TurnUnconfirmed,
            WorkflowNodeCompletionBlockerKind::ChecklistConfirmationPending,
            WorkflowNodeCompletionBlockerKind::AgentConfirmationPending,
        ];

        // Force alone still cannot lift the opening turn's own confirmation gate.
        let forced_only = complete(&backend, &parked.run_id, None, true, None)
            .await
            .err()
            .ok_or("force without the opening confirmation is refused")?;
        assert_eq!(rejection_kinds(&forced_only)?, gates, "{forced_only:?}");

        // The checklist branch admits the combination on the first turn and audits exactly the
        // blockers it covered; the sealed checklist never gains a confirmation.
        complete(&backend, &parked.run_id, Some(true), true, None).await?;
        let finished = wait_for_run_end(&backend, &parked.run_id).await?;
        assert_eq!(finished.run.status, WorkflowRunStatus::Succeeded);
        let agent = finished
            .nodes
            .iter()
            .find(|node| node.node_id == "agent")
            .ok_or("agent node")?;
        let completed = payload(agent);
        // The opening turn carried a valid agent signal, so the requester stays bound to it.
        assert_eq!(completed["requester"], json!("agent"), "{completed}");
        assert!(
            completed.get("confirmation").is_none(),
            "force records no completion confirmation either: {completed}"
        );
        assert_eq!(
            completed["completion_forced"]["blockers"],
            json!([
                { "kind": "checklist_confirmation_pending" },
                { "kind": "agent_confirmation_pending" }
            ]),
            "the audit lists the covered gates in gate order and omits the confirmed opening turn"
        );
        let stored = stored_checklist(&setup, &parked.id)?;
        assert_eq!(
            stored["confirmation"],
            Value::Null,
            "force overrides the checklist gate without confirming it: {stored}"
        );
        assert_eq!(
            stored["current"], sealed["current"],
            "force leaves the sealed revision untouched"
        );
        Ok(())
    })
}
