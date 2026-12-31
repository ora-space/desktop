//! A persisted Pending node is not a request for human input while its signal
//! is being accepted. Keep that distinction local to the live attempt: after a
//! restart there is no worker left to finish it, so the node must be visible.

use super::attention::{DeferredAttention, ParkAttention};
use super::completion_snapshot::{AgentSignal, CompletionMeta, CompletionPolicy};
use ora_application::{ApplicationError, WorkflowRunInvalidationPublisher};
use ora_contracts::{
    GetWorkflowRunResponse, WorkflowNodeStatus, WorkflowRunStatus, WorkflowRunSummary,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunRepository};
use ora_domain::{WorkflowNodeRunId, WorkflowRunId};
use std::sync::{Arc, Mutex};

/// Carries the visibility guard across the handoff to the detached completion task.
pub(crate) struct DeferredPark {
    attention: DeferredAttention,
    attempt: Option<AttemptGuard>,
}

impl DeferredPark {
    /// Only a committed park can require another refresh if its worker disappears.
    pub(super) fn new(attention: DeferredAttention, mut attempt: Option<AttemptGuard>) -> Self {
        if let Some(guard) = &mut attempt {
            guard.refresh_on_drop = true;
        }
        Self { attention, attempt }
    }

    /// A successful completion already published the transition out of Pending.
    pub(super) fn settle<E>(
        mut self,
        outcome: &Result<super::attention::AutoAcceptOutcome, E>,
    ) -> DeferredAttention {
        if let Some(guard) = &mut self.attempt {
            guard.refresh_on_drop =
                super::attention::AutoAcceptOutcome::leaves_node_waiting(outcome);
        }
        self.attention
    }
}

impl CompletionMeta {
    /// The detached worker and the read projection must agree on eligibility.
    pub(super) fn auto_accept_signal(&self) -> Option<&AgentSignal> {
        if self.auto_accept && self.policy == CompletionPolicy::Agent {
            self.agent_signal.as_ref()
        } else {
            None
        }
    }
}

struct Attempt {
    run_id: WorkflowRunId,
    node_run_id: WorkflowNodeRunId,
    signal: AgentSignal,
}

/// The transition sink and all three run read paths share this instance.
pub(super) struct AutoAccepts {
    state: Mutex<Registry>,
    events: Arc<dyn WorkflowRunInvalidationPublisher>,
}

#[derive(Default)]
struct Registry {
    active: Vec<Arc<Attempt>>,
    revision: u64,
}

pub(super) struct AttemptGuard {
    owner: Arc<AutoAccepts>,
    attempt: Arc<Attempt>,
    refresh_on_drop: bool,
}

impl Drop for AttemptGuard {
    /// A refusal, lookup error or cancelled task can leave Pending in place
    /// without another commit. Wake readers after removing just this attempt.
    fn drop(&mut self) {
        {
            let mut state = self.owner.state();
            state
                .active
                .retain(|entry| !Arc::ptr_eq(entry, &self.attempt));
            state.revision = state.revision.wrapping_add(1);
        }
        if self.refresh_on_drop {
            self.owner
                .events
                .publish_run_invalidated(&self.attempt.run_id);
        }
    }
}

impl AutoAccepts {
    /// Binds refreshes to the same event hub as the park commit.
    pub(super) fn new(events: Arc<dyn WorkflowRunInvalidationPublisher>) -> Self {
        Self {
            state: Mutex::default(),
            events,
        }
    }

    /// Configuration alone is insufficient: a first turn, a missing signal or
    /// a vanished completer still needs the person at the keyboard.
    pub(super) fn begin(
        self: &Arc<Self>,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        attention: ParkAttention,
        meta: &CompletionMeta,
        payload: &serde_json::Value,
    ) -> Option<AttemptGuard> {
        if attention != ParkAttention::Defer {
            return None;
        }
        // A signal cannot resolve a truncated turn or any other independent blocker.
        let signal = meta.auto_accept_signal()?;
        let snapshot: ora_application::CompletionSnapshot =
            serde_json::from_value(payload.get("completion")?.clone()).ok()?;
        if snapshot.provisional
            || snapshot.turn_key != Some(signal.turn_key)
            || snapshot.blockers.iter().any(|blocker| {
                blocker.kind != ora_application::CompletionBlockerKind::AgentConfirmationPending
            })
        {
            return None;
        }
        let attempt = Arc::new(Attempt {
            run_id: run_id.clone(),
            node_run_id: node_run_id.clone(),
            signal: signal.clone(),
        });
        let mut state = self.state();
        state.active.push(attempt.clone());
        state.revision = state.revision.wrapping_add(1);
        Some(AttemptGuard {
            refresh_on_drop: false,
            owner: self.clone(),
            attempt,
        })
    }

    /// A worker can finish between the SQLite read and projection, leaving a
    /// stale Pending row but no guard. Retry once across a change without ever
    /// holding the registry lock over I/O or starving readers under heavy churn.
    pub(super) fn read<T>(
        &self,
        mut query: impl FnMut() -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        let before = self.state().revision;
        let result = query()?;
        if self.state().revision != before {
            return query();
        }
        Ok(result)
    }

    /// Keep the revision and its active entries under the same short-lived lock.
    fn state(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Only runs with a live attempt need more than the normal EXISTS projection.
    pub(super) fn project_summaries(
        &self,
        pool: &RepositoryPool,
        rows: &mut [WorkflowRunSummary],
    ) -> Result<(), ApplicationError> {
        let active = self.state().active.clone();
        if active.is_empty() {
            return Ok(());
        }
        for row in rows {
            if row.status != WorkflowRunStatus::AwaitingInput
                || !active.iter().any(|a| a.run_id.as_ref() == row.id)
            {
                continue;
            }
            let pending = SqliteWorkflowRunRepository::new(pool.clone())
                .pending_node_payloads(&WorkflowRunId::new(&row.id))
                .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
            project(
                &mut row.status,
                &active,
                pending
                    .iter()
                    .map(|(id, payload)| (id.as_str(), payload.as_deref())),
            );
        }
        Ok(())
    }

    /// The detail reader already has the pending rows in its snapshot.
    pub(super) fn project_detail(&self, detail: &mut GetWorkflowRunResponse) {
        if detail.run.status != WorkflowRunStatus::AwaitingInput {
            return;
        }
        let active = self.state().active.clone();
        project(
            &mut detail.run.status,
            &active,
            detail
                .nodes
                .iter()
                .filter(|node| node.status == WorkflowNodeStatus::Pending)
                .map(|node| (node.id.as_str(), node.payload.as_deref())),
        );
    }
}

/// Match the exact signal, including its turn key. A later park of the same
/// physical node must not be hidden by an earlier task that is still exiting.
fn project<'a>(
    status: &mut WorkflowRunStatus,
    active: &[Arc<Attempt>],
    mut pending: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) {
    if !active.is_empty()
        && pending.all(|(id, payload)| {
            active.iter().any(|a| {
                a.node_run_id.as_ref() == id
                    && CompletionMeta::from_payload(payload).auto_accept_signal() == Some(&a.signal)
            })
        })
    {
        *status = WorkflowRunStatus::Running;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::workflow::run::api::WorkflowRunApi;
    use crate::workflow::run::interactive::{AgentSignalStore, end_human_turn_with_signal};
    use crate::workflow::run::test_fixture::{
        RecordingInvalidations, TWO_AGENT_GRAPH, bind_and_park, bootstrap, end_fixture_turn,
        run_test, started_run, write_open_turn,
    };
    use agent_client_protocol_schema::v1::StopReason;
    use ora_contracts::{
        GetWorkflowRunRequest, ListWorkflowRunsByWorkflowRequest, ListWorkflowRunsRequest,
    };
    use ora_domain::WorkflowNodeStatus::{Pending, Running};
    use pretty_assertions::assert_eq;

    /// The detail refresh can overwrite the sidebar cache. All three readers must agree.
    fn assert_views(api: &WorkflowRunApi, expected: WorkflowRunStatus) {
        let detail = api
            .get(GetWorkflowRunRequest {
                run_id: "run-1".into(),
            })
            .unwrap();
        let project = api
            .list(ListWorkflowRunsRequest {
                project_id: "project-1".into(),
            })
            .unwrap();
        let workflow = api
            .list_by_workflow(ListWorkflowRunsByWorkflowRequest {
                workflow_id: "workflow-1".into(),
            })
            .unwrap();
        assert_eq!(
            [
                detail.run.status,
                project.runs[0].status,
                workflow.runs[0].status
            ],
            [expected; 3]
        );
    }

    /// Hold the actual park result instead of racing the detached worker. Only the
    /// matching signal should disappear, even across a parallel park and a later turn.
    #[test]
    fn auto_accept_hides_only_the_live_signal_until_the_attempt_exits() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, nodes) = started_run(&temp, &pool, TWO_AGENT_GRAPH);
            let left = nodes.iter().find(|n| n.node_id == "l").unwrap();
            let right = nodes.iter().find(|n| n.node_id == "r").unwrap();
            let (session, id) = bind_and_park(&pool, left);
            let commits = Arc::new(RecordingInvalidations::default());
            let events = Arc::new(RecordingInvalidations::default());
            let transitions = Arc::new(
                crate::workflow::run::transitions::WorkflowRunTransitions::with_view_events(
                    pool.clone(),
                    commits.clone(),
                    crate::git_cleanup::KeyedResourceLocks::new(),
                    events.clone(),
                ),
            );
            let api = WorkflowRunApi::new(
                pool.clone(),
                temp.path().join("skills"),
                SystemClock,
                transitions.auto_accepts.clone(),
            );
            let root = temp.path().join("sessions");
            let baselines = temp.path().join("baselines");
            let park = async |attempt: &str, signal: Option<i64>, stop: StopReason| {
                transitions
                    .transition_node_run_status(&id, Pending, Running)
                    .unwrap();
                write_open_turn(&root, session.as_ref(), "continue", "done");
                end_fixture_turn(&root, session.as_ref(), stop);
                let signals = Arc::new(AgentSignalStore::new());
                let token = signals.issue(id.as_ref(), attempt);
                if let Some(at) = signal {
                    signals.accept(&token, at).unwrap();
                }
                end_human_turn_with_signal(
                    &pool,
                    &root,
                    &baselines,
                    &transitions,
                    &id,
                    /*stop_cause*/ None,
                    CompletionPolicy::Agent,
                    /*auto_accept*/ true,
                    Some(signals),
                    Some(attempt.to_owned()),
                    /*handoff*/ None,
                    /*verdict*/ None,
                    ParkAttention::Defer,
                    /*checklist*/ None,
                    /*worktree_root*/ None,
                )
                .await
                .unwrap()
                .unwrap()
            };
            assert_views(&api, WorkflowRunStatus::AwaitingInput);
            let unsigned = park("question", /*signal*/ None, StopReason::EndTurn).await;
            assert_views(&api, WorkflowRunStatus::AwaitingInput);
            drop(unsigned);
            let truncated = park("truncated", Some(99), StopReason::MaxTokens).await;
            assert_views(&api, WorkflowRunStatus::AwaitingInput);
            drop(truncated);
            let first = park("first", Some(100), StopReason::EndTurn).await;
            assert_views(&api, WorkflowRunStatus::Running);
            transitions
                .park_node_run(
                    &run_id,
                    &right.id,
                    &serde_json::json!({}),
                    ParkAttention::Publish,
                )
                .unwrap();
            assert_views(&api, WorkflowRunStatus::AwaitingInput);
            transitions
                .transition_node_run_status(&right.id, Pending, Running)
                .unwrap();
            assert_views(&api, WorkflowRunStatus::Running);

            let second = park("second", Some(101), StopReason::EndTurn).await;
            assert_views(&api, WorkflowRunStatus::Running);
            commits.published.lock().unwrap().clear();
            // A refusal races the projection of a previously hidden wait.
            let mut worker = Some(second);
            let mut reads = 0;
            let status = transitions
                .auto_accepts
                .read(|| {
                    reads += 1;
                    let status = api
                        .get(GetWorkflowRunRequest {
                            run_id: run_id.to_string(),
                        })?
                        .run
                        .status;
                    drop(worker.take());
                    Ok(status)
                })
                .unwrap();
            assert_eq!((reads, status), (2, WorkflowRunStatus::AwaitingInput));
            assert_eq!(*events.published.lock().unwrap(), vec![run_id.to_string()]);
            assert!(commits.published.lock().unwrap().is_empty());
            // The first task still exists, but its turn no longer owns the pending node.
            assert_views(&api, WorkflowRunStatus::AwaitingInput);
            drop(first);
            assert_views(&api, WorkflowRunStatus::AwaitingInput);

            let accepted = park("accepted", Some(102), StopReason::EndTurn).await;
            transitions
                .transition_node_run_status(&id, Pending, ora_domain::WorkflowNodeStatus::Succeeded)
                .unwrap();
            events.published.lock().unwrap().clear();
            accepted.settle(&Ok::<_, ()>(
                crate::workflow::run::attention::AutoAcceptOutcome::Completed,
            ));
            assert!(events.published.lock().unwrap().is_empty());
            assert_views(&api, WorkflowRunStatus::Running);
        });
    }
}
