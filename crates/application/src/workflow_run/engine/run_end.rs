//! The "run ended" fact (ADR "workflow run end attention" D1, D2).
//!
//! A run reaches `Succeeded` or `Failed` through several persistence transactions: the scheduler
//! finishing a drained run, a node failure propagating to its run, an iteration or Loop round
//! settling as failed, the run-level dispatch gate, and the debug coordinator's rejected
//! projection. Each of those writes is guarded by the run's status, so only the transaction that
//! actually moved the run out of `Pending`/`Running` reports [`RunTransition::Ended`]. The engine
//! turns that report into one [`WorkflowRunEnded`] after the commit, so a late sibling failure, a
//! duplicate scheduling wave, or a settlement against an already-ended run never announces again.

use ora_domain::{WorkflowNodeRunId, WorkflowRunId};

/// Whether one terminal-capable write moved its run out of `Pending`/`Running`.
///
/// Repositories derive it from the rows the guarded run update changed, never from a status read
/// before the write, so two racing transitions cannot both report `Ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunTransition {
    /// This transaction moved the run from `Pending`/`Running` into `Succeeded` or `Failed`.
    Ended,
    /// The run row did not change: it had already left `Pending`/`Running`, or the write only
    /// touched node rows.
    Unchanged,
}

impl RunTransition {
    /// Maps the number of run rows a status-guarded terminal update changed.
    pub fn from_changed_rows(rows: usize) -> Self {
        if rows > 0 {
            Self::Ended
        } else {
            Self::Unchanged
        }
    }
}

/// Outcome of a node or round transition that may also end its run: failing a node, or settling
/// an iteration or Loop round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEndingAdvanceResult {
    /// The transition committed; `run` reports whether the same transaction ended the run.
    Advanced {
        run: RunTransition,
    },
    /// The node run or round is no longer active (a late or duplicate report); nothing committed.
    NotRunning,
    NotFound,
}

impl RunEndingAdvanceResult {
    /// Whether the transition committed, regardless of what it did to the run.
    pub fn committed(&self) -> bool {
        matches!(self, Self::Advanced { .. })
    }
}

/// The node run whose failure ended a run, as handed over by the ending transition itself.
///
/// Never chosen afterwards from the run's failed rows: rows a `continue` iteration absorbed, rows
/// left by an earlier end, and siblings cancelled with the failure all still carry errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndingNodeRun {
    pub node_id: String,
    pub node_run_id: WorkflowNodeRunId,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowRunEndOutcome {
    Succeeded,
    /// `failed` is `None` when no single node run caused the end: the run-level dispatch gate
    /// refused the graph, or a debug projection was rejected while the run was still running.
    Failed {
        failed: Option<EndingNodeRun>,
    },
}

/// One run end committed by a transition, announced once after its commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRunEnded {
    pub run_id: WorkflowRunId,
    /// The `now` the ending transaction wrote to `finished_at`: equal when the same end is
    /// delivered again, different when a resumed, restarted, or debugged run ends once more.
    pub finished_at: i64,
    pub outcome: WorkflowRunEndOutcome,
}

/// Who drives an engine call, which decides whether a run it ends is announced.
///
/// The boot sweep reuses the runtime engine's methods before Desktop serves any command, so the
/// origin cannot be told from timing or failure kind and travels with the engine value instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionOrigin {
    /// Commands, session callbacks, and timers while Desktop serves the user.
    Live,
    /// The startup boot sweep and its reconcile pass: their run ends commit but are never
    /// announced, because the interruption happened while Ora was not running.
    BootSweep,
}

#[cfg(test)]
mod tests {
    use super::RunTransition;
    use pretty_assertions::assert_eq;

    /// Only a write that changed the guarded run row reports an end.
    #[test]
    fn run_transition_follows_the_changed_row_count() {
        assert_eq!(
            [0, 1].map(RunTransition::from_changed_rows),
            [RunTransition::Unchanged, RunTransition::Ended]
        );
    }
}
