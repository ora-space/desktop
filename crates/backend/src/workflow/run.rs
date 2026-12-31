//! Backend composition and runtime adapters for workflow runs.

mod admission;
#[cfg(test)]
mod aggregator_persistence_tests;
mod api;
pub(crate) mod attention;
mod auto_accept;
mod checkpoint;
mod completion_snapshot;
#[cfg(test)]
mod control_checkpoint_tests;
mod debug;
#[cfg(test)]
mod debug_tests;
mod diagnosis;
mod engine;
mod executor;
mod handoff;
pub(crate) mod interactive;
#[cfg(test)]
mod iteration_tests;
mod last_failure;
#[cfg(test)]
pub(crate) mod late_cancel_tests;
#[cfg(test)]
mod loop_exit_tests;
#[cfg(test)]
mod loop_limit_tests;
#[cfg(test)]
mod loop_resume_tests;
#[cfg(test)]
mod mixed_scope_tests;
mod objective_facts;
mod operations;
#[cfg(feature = "test-support")]
mod owner_stream_drop;
mod precheck;
pub(super) mod prerequisites;
mod prompt;
mod prompt_provenance;
mod recovery;
#[cfg(test)]
mod resume_gap_tests;
#[cfg(test)]
mod resume_tests;
#[cfg(test)]
mod retry_composite_tests;
#[cfg(test)]
mod retry_edge_tests;
#[cfg(test)]
mod retry_history_tests;
#[cfg(test)]
mod retry_review_tests;
#[cfg(test)]
mod retry_rollback_tests;
#[cfg(test)]
mod retry_tests;
mod retry_timer;
#[cfg(test)]
mod retry_timer_tests;
mod rollback;
#[cfg(test)]
mod rollback_content_tests;
#[cfg(test)]
mod rollback_tests;
#[cfg(test)]
mod rollback_tree_order_tests;
#[cfg(test)]
mod run_end_tests;
#[cfg(test)]
mod scoped_boot_coexistence_tests;
#[cfg(test)]
mod scoped_history_rollback_tests;
#[cfg(test)]
mod scoped_interactive_debug_evidence_tests;
#[cfg(test)]
mod scoped_interactive_evidence_tests;
#[cfg(test)]
mod scoped_interactive_mcp_evidence_tests;
#[cfg(test)]
mod scoped_interactive_tests;
#[cfg(test)]
mod scoped_ledger_round_tests;
#[cfg(test)]
mod scoped_recovery_cancel_tests;
#[cfg(test)]
mod scoped_recovery_termination_tests;
#[cfg(test)]
mod scoped_verdict_gates_tests;
pub(crate) mod script;
#[cfg(test)]
mod script_confirmation_tests;
#[cfg(test)]
mod script_engine_tests;
#[cfg(test)]
mod script_wave_measurement;
mod snapshot_switch;
#[cfg(test)]
mod snapshot_switch_tests;
#[cfg(test)]
mod task_verdict_evidence;
#[cfg(test)]
pub(crate) mod test_fixture;
mod transitions;
#[cfg(test)]
mod unused_tests;
#[cfg(test)]
mod whole_checkpoint_order_tests;
mod worktree;

pub(crate) use admission::RunAdmissions;
pub(crate) use engine::build_workflow_run_engine;
pub(crate) use handoff::{cleanup_run_handoff_files, handoffs_root, prune_orphaned_handoff_files};
pub use operations::WorkflowRuns;
pub(crate) use operations::{RunCancelFences, WorkflowRunSetup};
pub(crate) use recovery::{prune_orphaned_baselines, run_workflow_run_boot_sweep};
