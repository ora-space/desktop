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
