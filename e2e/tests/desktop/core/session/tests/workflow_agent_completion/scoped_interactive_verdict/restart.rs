//! Starts the workflow in a separate OS process and reopens its durable Desktop data.

use super::super::remaining_evidence::{physical_token, probe_mcp};
use super::*;
use ora_history::read_session_history;
use pretty_assertions::assert_eq;
use std::{fs, path::PathBuf, process::Command};

const FIRST_PROCESS_ROOT: &str = "ORA_TEST_SCOPED_INTERACTIVE_FIRST_PROCESS_ROOT";

fn restart_at_failed_verdict(container: Container, test_name: &str) -> TestResult {
    if let Some(root) = std::env::var_os(FIRST_PROCESS_ROOT) {
        return current_thread_runtime()?.block_on(async {
            let setup = DesktopTestSetup::in_shared_root(root.into())?;
            let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
            let backend = open_ready_backend(&setup)?;
            let workspace = seeded_workspace(&setup, &backend)?;
            let run_id = start_run_graph(&backend, &workspace, container.graph()?)?;
            let first = wait_for_verdict(&backend, &run_id, "failed", |_| true).await?;
            assert_blocked(&backend, &first, 1)?;
            fs::write(
                setup.root().join("parked.json"),
                serde_json::to_vec(&(first, package))?,
            )?;
            Ok(())
        });
    }

    let setup = DesktopTestSetup::new()?;
    let exact = format!(
        "{}::{test_name}",
        module_path!().split_once("::").ok_or("test module")?.1
    );
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", &exact])
        .env(FIRST_PROCESS_ROOT, setup.root())
        .status()?;
    assert!(
        status.success(),
        "the first Desktop process must park successfully"
    );
    let (first, package): (WorkflowNodeRun, PathBuf) =
        serde_json::from_slice(&fs::read(setup.root().join("parked.json"))?)?;
    let previous_endpoint = fs::read_to_string(package.join("verdict_endpoint.txt"))?;
    let previous_completion = fs::read_to_string(package.join("completion_endpoint.txt"))?;

    current_thread_runtime()?.block_on(async {
        let backend = open_ready_backend(&setup)?;
        let restored = wait_for_verdict(&backend, &first.run_id, "failed", |r| r.id == first.id).await?;
        assert!(same_position(&first, &restored));
        assert_eq!(restored.session_id, first.session_id);
        assert_eq!(payload(&restored)["completion"], payload(&first)["completion"]);
        assert_blocked(&backend, &restored, 1)?;
        let session_id = restored.session_id.as_deref().ok_or("missing restored session")?;
        let history = read_session_history(&setup.backend_paths().app_data_directory.join("sessions"), session_id)?;
        let original_reply = history.lines.iter().any(|line| {
            matches!(&line.record, ora_history::HistoryRecord::Update { update, .. }
                if matches!(update.as_ref(), agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(_))
                    && serde_json::to_string(update).is_ok_and(|json| json.contains("[fake-fail-verdict]")))
        });
        assert!(original_reply, "the original Agent reply must remain in the restored session history");
        drain_load(backend.sessions().load(LoadSessionRequest { session_id: session_id.into() })).await?;
        let passed = repair(&backend, &restored, FIRST_REPAIR).await?;
        // Replay must recognize the repair even if every opening record is lost.
        let repaired = read_session_history(&setup.backend_paths().app_data_directory.join("sessions"), session_id)?;
        let mut human_blocks = repaired.lines.iter().skip(history.lines.len()).filter_map(|line| {
            let ora_history::HistoryRecord::Update { update, .. } = &line.record else { return None };
            let agent_client_protocol_schema::v1::SessionUpdate::UserMessageChunk(chunk) = update.as_ref() else { return None };
            Some(&chunk.message_id)
        });
        let first_id = human_blocks.next().ok_or("missing repair message")?;
        assert!(first_id.as_ref().is_some_and(|id| id.to_string().starts_with("ora:workflow-follow-up:")));
        assert!(human_blocks.all(|id| id == first_id));
        let journal = fs::read_to_string(package.join("acp_prompts.jsonl"))?;
        let prompts = journal.lines().map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 2, "opening the new process must not replay the parked turn");
        let endpoint = fs::read_to_string(package.join("verdict_endpoint.txt"))?;
        let completion = fs::read_to_string(package.join("completion_endpoint.txt"))?;
        assert!(endpoint != previous_endpoint && completion != previous_completion);
        let old_token = physical_token(&prompts[0])?;
        assert!(old_token != physical_token(&prompts[1])?, "the reopened attempt reused its verdict token");
        let rejected = probe_mcp(&endpoint, &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "ora_report_task_verdict", "arguments": {
                "attemptToken": old_token, "passed": false, "reason": "stale report", "unmetCriteria": []
            }}
        })).await?;
        assert_eq!(rejected["result"]["content"][0]["text"], "stale_attempt");
        let completion_token = |entry: &Value| {
            entry["prompt"].as_str()
                .and_then(|prompt| prompt.lines().find_map(|line| line.split_once("pass this attemptToken unchanged: ")))
                .map(|(_, token)| token.to_owned())
                .ok_or("missing completion token")
        };
        let old_completion_token = completion_token(&prompts[0])?;
        assert!(old_completion_token != completion_token(&prompts[1])?, "the reopened attempt reused its completion token");
        let rejected = probe_mcp(&completion, &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "ora_complete_workflow_step", "arguments": {"attemptToken": old_completion_token}}
        })).await?;
        assert_eq!(rejected["result"]["content"][0]["text"], "unknown attempt token");
        backend.workflow_runs().complete_node(approval(&passed, /*confirm_initial*/ false)?).await?;

        let second = wait_for_verdict(&backend, &first.run_id, "failed", |r| r.id != first.id).await?;
        assert_blocked(&backend, &second, 2)?;
        let passed = repair(&backend, &second, SECOND_REPAIR).await?;
        backend.workflow_runs().complete_node(approval(&passed, /*confirm_initial*/ false)?).await?;
        assert_finished(&wait_for_run_end(&backend, &first.run_id).await?, container, &first, &second)
    })
}

#[test]
fn foreach_interactive_verdict_survives_a_new_desktop_process() -> TestResult {
    restart_at_failed_verdict(
        Container::Foreach,
        "foreach_interactive_verdict_survives_a_new_desktop_process",
    )
}

#[test]
fn while_interactive_verdict_survives_a_new_desktop_process() -> TestResult {
    restart_at_failed_verdict(
        Container::While,
        "while_interactive_verdict_survives_a_new_desktop_process",
    )
}
