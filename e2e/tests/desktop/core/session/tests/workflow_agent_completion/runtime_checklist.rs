//! Runtime deliverable checklist wiring from the real first-turn and human-continuation callers.
//!
//! The host issues the checklist instruction and its attempt token in the prompt; the fake agent
//! declares through the loopback checklist endpoint; the production park seals the declaration and
//! each revision is read back from SQLite after the turn settles. The human confirmation and force
//! paths live in the sibling `runtime_checklist_confirmation` module.

use super::*;
use pretty_assertions::assert_eq;

/// A v10 interactive Agent graph that opts into the host-owned runtime checklist.
pub(super) fn runtime_checklist_graph(prompt: &str) -> Value {
    let mut graph = completion_graph(prompt, "agent", false);
    let config = &mut graph["nodes"][1]["data"]["agentConfig"];
    config["schemaVersion"] = json!(10);
    config["completion"] = json!({ "checklist": true });
    graph
}

/// Reads every prompt the fake agent served, in order.
fn prompts(package_root: &std::path::Path) -> Result<Vec<Value>, serde_json::Error> {
    std::fs::read_to_string(package_root.join("acp_prompts.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(serde_json::from_str)
        .collect()
}

/// Reads the host checklist declarations the fake agent journaled.
fn checklist_calls(package_root: &std::path::Path) -> Result<Vec<Value>, serde_json::Error> {
    std::fs::read_to_string(package_root.join("mcp_checklist_calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(serde_json::from_str)
        .collect()
}

/// Reads the raw node-run payload SQLite stores, independent of the projected DTO.
pub(super) fn stored_payload(
    setup: &DesktopTestSetup,
    node_run_id: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let database = rusqlite::Connection::open_with_flags(
        setup.backend_paths().app_data_directory.join("ora.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let payload: String = database.query_row(
        "SELECT payload FROM workflow_node_runs WHERE id=?1",
        [node_run_id],
        |row| row.get(0),
    )?;
    Ok(serde_json::from_str(&payload)?)
}

/// Reads back the sealed checklist section of one parked node run from SQLite.
pub(super) fn stored_checklist(
    setup: &DesktopTestSetup,
    node_run_id: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(stored_payload(setup, node_run_id)?["deliverableChecklist"].clone())
}

/// First-turn and human-continuation declarations travel from the issued host instruction through
/// the loopback checklist tool and the production park into SQLite: revision 1, then revision 2.
#[test]
fn runtime_checklist_declares_on_the_first_turn_and_revises_on_human_continuation() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package_root = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let reports = setup.root().join("workspace").join("reports");
        std::fs::create_dir_all(&reports)?;
        std::fs::write(reports.join("summary.md"), "summary")?;
        std::fs::write(reports.join("kept.md"), "kept")?;
        let run_id = start_run_graph(
            &backend,
            &workspace,
            runtime_checklist_graph(
                "prepare the release notes [fake-checklist:reports/summary.md|reports/kept.md+]",
            ),
        )?;

        // First turn: the node driver opened the checklist attempt and put its tool and token in
        // the prompt the agent received; the agent declared two items through the real endpoint.
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending && node.session_id.is_some()
        })
        .await?;
        let sent = prompts(&package_root)?;
        assert_eq!(sent.len(), 1, "one first-turn prompt: {sent:?}");
        let first_prompt = sent[0]["prompt"].as_str().ok_or("first prompt text")?;
        assert!(
            first_prompt.contains("ora_declare_workflow_checklist"),
            "the first-turn prompt must carry the declaration tool instruction: {first_prompt}"
        );
        assert!(
            first_prompt.contains("<workflow_checklist>"),
            "the first-turn prompt must carry the checklist block: {first_prompt}"
        );
        let first_calls = checklist_calls(&package_root)?;
        assert_eq!(
            first_calls.len(),
            1,
            "one declaration per turn: {first_calls:?}"
        );
        assert_eq!(first_calls[0]["accepted"], json!(true), "{first_calls:?}");
        let first_declaration = first_calls[0]["declarationId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("an accepted declaration reports its declaration id")?
            .to_string();

        // Revision 1 is sealed into the parked row: the declared items, provenance and the
        // observation of this turn, with no human confirmation yet.
        let first_stored = stored_checklist(&setup, &parked.id)?;
        let first_current = &first_stored["current"];
        assert_eq!(first_current["revision"], 1, "{first_stored}");
        assert_eq!(
            first_current["declarationId"],
            json!(first_declaration),
            "{first_stored}"
        );
        assert_eq!(
            first_current["items"],
            json!([
                { "path": "reports/kept.md", "mustChange": true },
                { "path": "reports/summary.md", "mustChange": false }
            ]),
            "{first_stored}"
        );
        assert_eq!(first_stored["observation"]["revision"], 1, "{first_stored}");
        assert!(first_stored["confirmation"].is_null(), "{first_stored}");
        assert_eq!(
            payload(&parked)["deliverableChecklist"],
            first_stored,
            "the projected payload carries the same sealed checklist"
        );
        let first_declared_at = first_current["declaredAt"].as_i64().ok_or("declaredAt")?;
        let first_turn_key = payload(&parked)["completion"]["turnKey"].clone();

        // Human continuation: the turn caller admits the human message on the same parked node,
        // reopens a checklist attempt showing the sealed revision and issues a new token.
        let session = parked.session_id.as_deref().ok_or("parked session")?;
        say(
            &backend,
            session,
            "also cover the review notes [fake-checklist:reports/summary.md|reports/review.md+]",
        )
        .await?;
        let revised = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
                && payload(node)["completion"]["turnKey"] != first_turn_key
        })
        .await?;
        assert_eq!(revised.id, parked.id, "the human turn revises the same row");
        let sent = prompts(&package_root)?;
        assert_eq!(sent.len(), 2, "one human-continuation prompt: {sent:?}");
        let second_prompt = sent[1]["prompt"].as_str().ok_or("second prompt text")?;
        assert!(
            second_prompt.contains("ora_declare_workflow_checklist"),
            "the continuation prompt must carry the declaration tool instruction: {second_prompt}"
        );
        assert!(
            second_prompt.contains("Current sealed checklist: revision 1"),
            "the continuation instruction must show the sealed revision: {second_prompt}"
        );
        let all_calls = checklist_calls(&package_root)?;
        assert_eq!(all_calls.len(), 2, "one more declaration: {all_calls:?}");
        assert_eq!(all_calls[1]["accepted"], json!(true), "{all_calls:?}");
        let second_declaration = all_calls[1]["declarationId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("the revised declaration reports its declaration id")?
            .to_string();
        assert_ne!(
            second_declaration, first_declaration,
            "a revised declaration is a new sealed revision"
        );

        // Revision 2 replaced revision 1 in SQLite: new items, new provenance, rewritten
        // observation; the earlier revision and its declaration id are no longer current.
        let second_stored = stored_checklist(&setup, &revised.id)?;
        let second_current = &second_stored["current"];
        assert_eq!(second_current["revision"], 2, "{second_stored}");
        assert_eq!(
            second_current["declarationId"],
            json!(second_declaration),
            "{second_stored}"
        );
        assert_eq!(
            second_current["items"],
            json!([
                { "path": "reports/review.md", "mustChange": true },
                { "path": "reports/summary.md", "mustChange": false }
            ]),
            "{second_stored}"
        );
        assert_ne!(
            second_current["digest"], first_current["digest"],
            "changed items change the sealed digest"
        );
        assert_ne!(
            second_current["attemptId"], first_current["attemptId"],
            "the continuation is a different checklist attempt"
        );
        assert!(
            second_current["declaredAt"].as_i64().ok_or("declaredAt")? >= first_declared_at,
            "{second_stored}"
        );
        assert_eq!(
            second_stored["observation"]["revision"], 2,
            "{second_stored}"
        );
        assert!(
            second_stored["confirmation"].is_null(),
            "declaring is not a human confirmation: {second_stored}"
        );
        assert_eq!(
            payload(&revised)["deliverableChecklist"],
            second_stored,
            "the projected payload carries the revised sealed checklist"
        );
        Ok(())
    })
}
