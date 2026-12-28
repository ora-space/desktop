//! Host-only attempt instructions and checklist capability wiring for Agent node drivers.

use super::super::interactive::{AgentSignalStore, ChecklistAttempt};
use ora_application::AgentConfig;
use ora_contracts::WorkflowRunLocale;
use ora_domain::SessionHostCapabilities;
use std::sync::Arc;

/// Joins command, verdict, handoff and checklist host instructions into one send block.
pub(crate) fn compose_attempt_instructions(
    instructions: Vec<ora_agent_runtime::AttemptInstruction>,
) -> Option<ora_agent_runtime::AttemptInstruction> {
    match instructions.len() {
        0 => None,
        1 => instructions.into_iter().next(),
        _ => Some(Box::new(move || {
            use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
            let mut texts = Vec::new();
            for instruction in &instructions {
                if let ContentBlock::Text(text) = instruction() {
                    texts.push(text.text);
                }
            }
            ContentBlock::Text(TextContent::new(texts.join("\n\n")))
        })),
    }
}

/// Returns the runtime checklist host capability when the frozen node opts into it.
pub(super) fn checklist_host_capability(config: &AgentConfig) -> SessionHostCapabilities {
    if config
        .completion
        .as_ref()
        .is_some_and(|completion| completion.checklist)
    {
        SessionHostCapabilities::WorkflowChecklist
    } else {
        SessionHostCapabilities::None
    }
}

/// Opens one checklist attempt handle when the node opts into the runtime checklist.
pub(super) fn begin_checklist_attempt(
    config: &AgentConfig,
    agent_signals: &Arc<AgentSignalStore>,
    node_run_id: &str,
    attempt_id: &str,
    locale: WorkflowRunLocale,
    payload: Option<&str>,
) -> Option<ChecklistAttempt> {
    config
        .completion
        .as_ref()
        .is_some_and(|completion| completion.checklist)
        .then(|| {
            ChecklistAttempt::begin(
                agent_signals.checklists.clone(),
                node_run_id,
                attempt_id,
                locale,
                payload,
            )
        })
}

/// Opens the checklist attempt for one physical send and returns the rotating host instruction to
/// append, so a checklist-enabled node always carries its declaration tool instruction.
pub(crate) fn open_checklist_attempt_instruction(
    config: &AgentConfig,
    agent_signals: &Arc<AgentSignalStore>,
    node_run_id: &str,
    attempt_id: &str,
    locale: WorkflowRunLocale,
    payload: Option<&str>,
) -> Option<(ChecklistAttempt, ora_agent_runtime::AttemptInstruction)> {
    let attempt = begin_checklist_attempt(
        config,
        agent_signals,
        node_run_id,
        attempt_id,
        locale,
        payload,
    )?;
    let instruction = attempt.instruction();
    Some((attempt, instruction))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::ContentBlock;
    use ora_application::WorkflowGraph;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn agent_config(checklist: bool) -> AgentConfig {
        let schema_version = if checklist { 10 } else { 4 };
        let completion = if checklist {
            json!({ "checklist": true })
        } else {
            json!({ "files": [{ "path": "reports/a.md" }] })
        };
        let graph = json!({
            "nodes": [
                {"id": "start", "data": {"kind": "start"}},
                {"id": "agent", "data": {"kind": "agent", "agentConfig": {
                    "retry": {"enabled": false, "maxRetries": 0, "initialDelaySeconds": 0},
                    "executor": {"agentCli": "open_code", "modelId": "m"},
                    "prompt": "do",
                    "interactive": true,
                    "completionSignal": "agent",
                    "schemaVersion": schema_version,
                    "completion": completion
                }}}
            ],
            "edges": [{"source": "start", "target": "agent"}]
        });
        WorkflowGraph::parse(&graph.to_string())
            .unwrap()
            .execution_node("agent")
            .unwrap()
            .agent_config
            .clone()
            .unwrap()
    }

    /// Only checklist-enabled nodes open a checklist attempt and carry the declaration tool
    /// instruction with a live per-attempt token; the tool accepts a declaration for that token.
    #[test]
    fn checklist_attempt_instruction_is_issued_only_for_enabled_nodes() {
        let store = Arc::new(AgentSignalStore::new());
        let enabled = agent_config(true);
        assert_eq!(
            checklist_host_capability(&enabled),
            SessionHostCapabilities::WorkflowChecklist
        );
        let (handle, instruction) = open_checklist_attempt_instruction(
            &enabled,
            &store,
            "node-1",
            "attempt-1",
            WorkflowRunLocale::EnUs,
            None,
        )
        .expect("enabled node receives a checklist instruction");
        let ContentBlock::Text(text) = instruction() else {
            panic!("expected checklist instruction text");
        };
        assert!(
            text.text.contains("ora_declare_workflow_checklist"),
            "{}",
            text.text
        );
        let token = text
            .text
            .split_whitespace()
            .find_map(|word| {
                uuid::Uuid::parse_str(
                    word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-')),
                )
                .ok()
            })
            .expect("attempt token in checklist instruction")
            .to_string();
        let accepted = store
            .checklists
            .accept(json!({
                "attemptToken": token,
                "items": [{"path": "reports/a.md"}]
            }))
            .expect("declaration accepted for the issued token");
        assert_eq!(
            handle.seal().map(|sealed| sealed.declaration_id),
            Some(accepted.declaration_id)
        );

        let disabled = agent_config(false);
        assert_eq!(
            checklist_host_capability(&disabled),
            SessionHostCapabilities::None
        );
        assert!(
            open_checklist_attempt_instruction(
                &disabled,
                &store,
                "node-1",
                "attempt-1",
                WorkflowRunLocale::EnUs,
                None
            )
            .is_none()
        );
    }
}
