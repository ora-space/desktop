//! Coordination for human interaction with workflow node sessions.

mod agent_signal;
mod checklist;
mod checklist_confirm;
#[cfg(test)]
mod checklist_tests;
mod checklist_eval;
mod checklist_store;
mod task_verdict;
pub(crate) use task_verdict::{
    InteractiveVerdictPark, TaskVerdictAttempt, completion_payload_with_task_verdict,
    task_verdict_snapshot,
};
mod auto_accept_attention;
mod blocked_completion;
#[cfg(test)]
mod cleanup_tests;
mod completion;
mod completion_files;
pub(crate) use completion_files::completion_file_changes_with_status;
mod completion_server;
#[cfg(test)]
mod completion_tests;
#[cfg(test)]
mod inactivity_tests;
mod session;
mod turns;
#[cfg(test)]
mod turns_tests;

use ora_domain::WorkflowNodeRunId;
use std::collections::HashSet;

pub(crate) use agent_signal::AgentSignalStore;
pub(crate) use checklist::{
    CHECKLIST_TOOL, ChecklistConfirmation, ChecklistCurrent, ChecklistItem, ChecklistObservation,
    ChecklistState, ChecklistView, DELIVERABLE_CHECKLIST_KEY, checklist_enabled, now_epoch_millis,
    parse_checklist,
};
pub(crate) use checklist_eval::{
    ChecklistEvaluation, ChecklistParkOutcome, combined_completion, evaluate_checklist,
    observation_completion_patch, seal_checklist_at_park,
};
pub(crate) use checklist_confirm::confirm_checklist_blocking;
pub(crate) use checklist_store::{ChecklistAttempt, ChecklistStore, PendingDeclaration};
pub(crate) use completion::{
    CompletionApproval, claim_node_for_completion, merge_completion_patch, prepare_completion,
    revalidate_completion, signal_fingerprint,
};
pub(crate) use completion_server::CompletionMcpServer;
#[cfg(test)]
pub(crate) use session::{HumanTurnAdmission, admit_human_stop};
#[allow(unused_imports)]
// `end_human_turn` is the test-facing wrapper; production uses the signal variant.
pub(crate) use session::{begin_human_turn, end_human_turn, end_human_turn_with_signal};
pub(crate) use turns::WorkflowSessionTurns;
#[cfg(test)]
pub(crate) use turns::{restore_admitted_turn, settle_ended_workflow_turn};

/// Tracks node runs currently claimed by an in-process manual completion.
///
/// This transient gate prevents a follow-up prompt from racing a completion without introducing a
/// persisted state that could outlive the backend process.
pub(crate) type CompletingNodeRuns = std::sync::Mutex<HashSet<WorkflowNodeRunId>>;
