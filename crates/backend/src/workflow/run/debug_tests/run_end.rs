//! Run-end facts around debug confirmations (ADR "workflow run end attention" D2).
//!
//! A debugged run announces an end only when a commit moves it out of `Running`: an in-scope
//! failure or success after the reopen, or a projection rejected while the run was still running
//! (`foreach::boundaries::run_end`). Restoring the prior terminal outcome after the edited scope
//! drains is not a new end.

use super::*;
use ora_application::{
    EndingNodeRun, NodeFailure, NodeFailureKind, WorkflowRunEndOutcome, WorkflowRunEnded,
};
use pretty_assertions::assert_eq;

impl Fixture {
    /// The persisted finish time of the run, which every announced end must carry.
    pub(super) fn finished_at(&self) -> i64 {
        SqliteWorkflowRunRepository::new(self.pool.clone())
            .find_run(&self.run_id)
            .unwrap()
            .unwrap()
            .finished_at
            .expect("terminal run")
    }

    /// The end announced for this run ending now, at its persisted finish time, with `outcome`.
    pub(super) fn ended(&self, outcome: WorkflowRunEndOutcome) -> WorkflowRunEnded {
        WorkflowRunEnded {
            run_id: self.run_id.clone(),
            finished_at: self.finished_at(),
            outcome,
        }
    }

    /// Completes the running row of `node_id` through the engine.
    fn complete(&self, node_id: &str) {
        let row = node_runs(&self.pool, &self.run_id)
            .into_iter()
            .find(|row| row.node_id == node_id && row.status == WorkflowNodeStatus::Running)
            .unwrap();
        self.engine
            .complete_node(
                &self.run_id,
                &row.id,
                Some("done".into()),
                None,
                None,
                vec![],
            )
            .unwrap();
    }

    /// Fails `row` through the engine's callback entry point.
    pub(super) fn fail(&self, row: &WorkflowNodeRun) {
        self.engine
            .fail_node(
                &self.run_id,
                &row.id,
                NodeFailure::new(NodeFailureKind::Session, "agent exploded"),
            )
            .unwrap();
    }
}

/// The failure outcome naming `row`.
pub(super) fn failed_on(row: &WorkflowNodeRun) -> WorkflowRunEndOutcome {
    WorkflowRunEndOutcome::Failed {
        failed: Some(EndingNodeRun {
            node_id: row.node_id.clone(),
            node_run_id: row.id.clone(),
        }),
    }
}

/// Debugging a run that already succeeded reopens it: the revised attempt's failure or success
/// ends it again and is announced once, with its own finish time.
#[test]
fn a_reopened_terminal_run_announces_only_its_new_end() {
    run_test(async {
        for revised_fails in [true, false] {
            let f = Fixture::new(Arc::new(NoSessions));
            f.complete("s");
            f.complete("x");
            let first = f.ended(WorkflowRunEndOutcome::Succeeded);

            let x = f.row("x");
            let preview = f.preview(x.id.as_ref(), 0);
            assert_eq!(
                f.coordinator
                    .commit(f.commit_request(&preview, "again"))
                    .await
                    .unwrap()
                    .phase,
                WorkflowDebugPhase::Applied { revision: 1 }
            );
            assert_eq!(f.run_events.run_ends(), vec![first.clone()]);
            let revised = f.row("x");
            assert_ne!(revised.id, x.id);
            let outcome = if revised_fails {
                f.fail(&revised);
                failed_on(&revised)
            } else {
                f.complete("x");
                WorkflowRunEndOutcome::Succeeded
            };
            assert_eq!(f.run_events.run_ends(), vec![first, f.ended(outcome)]);
        }
    });
}

/// After the edited scope of a failed run drains, the run returns to its prior failure: that is
/// the old end restored, not a new one.
#[test]
fn restoring_the_prior_outcome_after_a_debug_announces_nothing() {
    run_test(async {
        let f = Fixture::new(Arc::new(NoSessions));
        let (x, s) = (f.row("x"), f.row("s"));
        f.complete("s");
        f.fail(&x);
        let first = f.ended(failed_on(&x));

        let preview = f.preview(s.id.as_ref(), 0);
        assert_eq!(
            f.coordinator
                .commit(f.commit_request(&preview, "edit-s"))
                .await
                .unwrap()
                .phase,
            WorkflowDebugPhase::Applied { revision: 1 }
        );
        f.complete("s");
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
        assert_eq!(f.run_events.run_ends(), vec![first]);
    });
}
