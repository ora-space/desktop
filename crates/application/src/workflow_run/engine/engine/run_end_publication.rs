//! The single place that decides whether a committed run end is announced (ADR "workflow run
//! end attention" D2): every terminal path reports what its transaction did to the run, and
//! only an end this transition caused, outside the boot sweep, reaches the run-events port.
use super::*;
use crate::workflow_run::engine::run_end::{
    EndingNodeRun, RunEndingAdvanceResult, RunTransition, TransitionOrigin, WorkflowRunEndOutcome,
    WorkflowRunEnded,
};

impl<R, G, C> WorkflowRunEngine<R, G, C>
where
    R: Clone,
    G: Clone,
    C: Clone,
{
    /// Returns this engine driven from `origin`, sharing every port with `self`.
    ///
    /// The boot sweep calls the same scheduling methods as live commands, so it takes a
    /// `BootSweep` view for exactly the calls it makes; callbacks and timers keep using the live
    /// engine, which is why work the sweep dispatched announces its later end normally.
    pub fn for_origin(&self, origin: TransitionOrigin) -> Self {
        Self {
            origin,
            ..self.clone()
        }
    }
}

impl<R, G, C> WorkflowRunEngine<R, G, C> {
    /// Announces `ended` after its commit when `transition` says that commit ended the run and
    /// this engine is not driven by the boot sweep.
    ///
    /// Public for the debug coordinator, whose rejected projection fails a still-running run in
    /// its own transaction but must still be announced from this one decision point.
    pub fn report_run_end(&self, transition: RunTransition, ended: WorkflowRunEnded) {
        match (transition, self.origin) {
            (RunTransition::Ended, TransitionOrigin::Live) => {
                self.run_events.publish_run_ended(&ended);
            }
            (RunTransition::Ended, TransitionOrigin::BootSweep) | (RunTransition::Unchanged, _) => {
            }
        }
    }

    /// Announces a failed run when a node or round transition reported that it ended the run,
    /// naming `failed` as the node run the ending transition handled.
    pub(super) fn report_failed_advance(
        &self,
        run_id: &WorkflowRunId,
        result: RunEndingAdvanceResult,
        failed: EndingNodeRun,
        now: i64,
    ) {
        match result {
            RunEndingAdvanceResult::Advanced { run } => self.report_run_end(
                run,
                WorkflowRunEnded {
                    run_id: run_id.clone(),
                    finished_at: now,
                    outcome: WorkflowRunEndOutcome::Failed {
                        failed: Some(failed),
                    },
                },
            ),
            RunEndingAdvanceResult::NotRunning | RunEndingAdvanceResult::NotFound => {}
        }
    }
}

/// Names one persisted node run as the run's ending attempt.
pub(super) fn ending(node_run: &WorkflowNodeRun) -> EndingNodeRun {
    EndingNodeRun {
        node_id: node_run.node_id.clone(),
        node_run_id: node_run.id.clone(),
    }
}
