//! Owns cancellation and driver lifetime fencing for a committed Loop break.
use super::WorkflowRunNodeExecutor;
use ora_application::{ExecutionContext, LoopExitCleanup, WorkflowRunEngineRepository};
use ora_contracts::{StopSessionRequest, WorkflowRunCancelTeardown};
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowScopeId};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Tracks live drivers, including the window before a new session is attached to its row.
#[derive(Debug, Default)]
pub(crate) struct LoopExitTasks {
    drivers: Mutex<HashMap<WorkflowNodeRunId, DriverControl>>,
    cleanups: Mutex<HashSet<WorkflowScopeId>>,
}

/// Removes the driver fence on completion, cancellation, or task unwinding.
#[derive(Clone)]
pub(super) struct DriverGuard {
    lifetime: Arc<DriverLifetime>,
}

struct DriverLifetime {
    tasks: Arc<LoopExitTasks>,
    id: WorkflowNodeRunId,
    settlement: tokio::sync::watch::Sender<DriverSettlement>,
    startup_cancel: tokio::sync::watch::Sender<bool>,
    isolated: AtomicBool,
}

/// An ended driver only proves isolation after its unpublished session was cleaned up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DriverSettlement {
    Active,
    Isolated,
    Unverified,
}

#[derive(Debug)]
struct DriverControl {
    settlement: tokio::sync::watch::Sender<DriverSettlement>,
    startup_cancel: tokio::sync::watch::Sender<bool>,
    failed_startup: Option<(ora_domain::WorkflowRunId, std::time::Instant)>,
}

/// Pins one actual driver before the stop transaction retires its node.
pub(crate) struct DriverStopReceipt {
    settlement: tokio::sync::watch::Receiver<DriverSettlement>,
    startup_cancel: tokio::sync::watch::Sender<bool>,
}

/// A timed-out startup retains its original isolation evidence for late settlement.
pub(crate) struct DriverStopFailure {
    pub reason: String,
    receipt: DriverStopReceipt,
}

impl DriverStopFailure {
    /// True only after this same driver confirmed its own provider isolation.
    pub(crate) fn is_confirmed(&self) -> bool {
        *self.receipt.settlement.borrow() == DriverSettlement::Isolated
    }

    /// Waits for trustworthy late evidence; an ended unverified driver never confirms.
    pub(crate) async fn wait_for_confirmation(mut self) {
        if self.receipt.wait_for_isolation().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl DriverStopReceipt {
    /// Signals a readiness wait before the provider has created its session.
    pub(crate) fn cancel_startup(&self) {
        self.startup_cancel.send_replace(true);
    }

    /// Waits outside the run gate for the driver to confirm provider cleanup.
    pub(crate) async fn wait(self) -> Result<(), String> {
        self.stop().await.map_err(|failure| failure.reason)
    }

    /// Preserves the exact driver's receipt when the initial stop deadline expires.
    pub(crate) async fn stop(mut self) -> Result<(), DriverStopFailure> {
        self.cancel_startup();
        let result = tokio::time::timeout(Duration::from_secs(30), self.wait_for_isolation())
            .await
            .unwrap_or_else(|_| Err("timed out waiting for session setup to stop".to_owned()));
        result.map_err(|reason| DriverStopFailure {
            reason,
            receipt: self,
        })
    }

    /// Checks only this receipt and never treats the absence of a driver as proof.
    async fn wait_for_isolation(&mut self) -> Result<(), String> {
        loop {
            match *self.settlement.borrow_and_update() {
                DriverSettlement::Active => {}
                DriverSettlement::Isolated => return Ok(()),
                DriverSettlement::Unverified => {
                    return Err("driver ended without verified session isolation".into());
                }
            }
            self.settlement
                .changed()
                .await
                .map_err(|_| "driver stop receipt closed".to_owned())?;
        }
    }
}

impl DriverGuard {
    /// Subscribes before the session setup so cancellation can interrupt the readiness phase.
    pub(super) fn startup_cancellation(&self) -> tokio::sync::watch::Receiver<bool> {
        self.lifetime.startup_cancel.subscribe()
    }
    /// Records successful cleanup of the provider session.
    pub(super) fn mark_isolated(&mut self) {
        self.lifetime.isolated.store(true, Ordering::Release);
    }
    /// A provider session may be allocated once the startup call begins.
    pub(super) fn mark_starting(&mut self) {
        self.lifetime.isolated.store(false, Ordering::Release);
    }

    /// Registers the exact unbound attempt before publishing its failure to the scheduler.
    pub(super) fn retain_failed_startup(&self, run_id: &ora_domain::WorkflowRunId) {
        let mut drivers = self
            .lifetime
            .tasks
            .drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(control) = drivers.get_mut(&self.lifetime.id) {
            control.failed_startup = Some((run_id.clone(), std::time::Instant::now()));
        }
    }
}
impl Drop for DriverLifetime {
    /// A finished driver cannot create or mutate another session after releasing this fence.
    fn drop(&mut self) {
        let isolated = self.isolated.load(Ordering::Acquire);
        self.settlement.send_replace(if isolated {
            DriverSettlement::Isolated
        } else {
            DriverSettlement::Unverified
        });
        let mut drivers = self
            .tasks
            .drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // An unverified failed startup must not disappear merely because its driver ended.
        if isolated
            || drivers
                .get(&self.id)
                .is_none_or(|control| control.failed_startup.is_none())
        {
            drivers.remove(&self.id);
        }
    }
}
impl LoopExitTasks {
    /// Registers before spawning so cleanup never misses a not-yet-polled driver.
    pub(super) fn register(self: &Arc<Self>, id: WorkflowNodeRunId) -> DriverGuard {
        let (settlement, _) = tokio::sync::watch::channel(DriverSettlement::Active);
        let (startup_cancel, _) = tokio::sync::watch::channel(false);
        self.drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id.clone(),
                DriverControl {
                    settlement: settlement.clone(),
                    startup_cancel: startup_cancel.clone(),
                    failed_startup: None,
                },
            );
        DriverGuard {
            lifetime: Arc::new(DriverLifetime {
                tasks: self.clone(),
                id,
                settlement,
                startup_cancel,
                isolated: AtomicBool::new(false),
            }),
        }
    }

    /// Pins a live driver; absence cannot prove that an unbound attempt is stopped.
    pub(crate) fn pin(&self, id: &WorkflowNodeRunId) -> Option<DriverStopReceipt> {
        self.drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|control| DriverStopReceipt {
                settlement: control.settlement.subscribe(),
                startup_cancel: control.startup_cancel.clone(),
            })
    }

    /// Projects unsettled failed startups independently of a user-initiated cancel generation.
    pub(crate) fn failed_startup_state(&self, run_id: &str) -> Option<WorkflowRunCancelTeardown> {
        let drivers = self
            .drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = None;
        for control in drivers.values() {
            let Some((owner, started)) = &control.failed_startup else {
                continue;
            };
            if owner.as_ref() != run_id {
                continue;
            }
            match *control.settlement.borrow() {
                DriverSettlement::Isolated => {}
                DriverSettlement::Unverified => {
                    return Some(WorkflowRunCancelTeardown::StopUnconfirmed);
                }
                DriverSettlement::Active if started.elapsed() >= Duration::from_secs(30) => {
                    return Some(WorkflowRunCancelTeardown::StopUnconfirmed);
                }
                DriverSettlement::Active => state = Some(WorkflowRunCancelTeardown::Stopping),
            }
        }
        state
    }

    /// Keeps a deletion from crossing the registration of a failed startup before its
    /// terminal workflow state becomes visible.
    pub(crate) fn with_failed_startups<T>(
        &self,
        check: impl FnOnce(&HashSet<ora_domain::WorkflowRunId>) -> T,
    ) -> T {
        let drivers = self
            .drivers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let failed = drivers
            .values()
            .filter(|control| *control.settlement.borrow() != DriverSettlement::Isolated)
            .filter_map(|control| control.failed_startup.as_ref().map(|(run, _)| run.clone()))
            .collect();
        check(&failed)
    }
}

/// Starts at most one cleanup per scope; retries after restart use the same persisted fence.
pub(super) fn dispatch(
    executor: &WorkflowRunNodeExecutor,
    context: &ExecutionContext,
    parent_id: &WorkflowNodeRunId,
    scope_id: &WorkflowScopeId,
) -> LoopExitCleanup {
    let tasks = executor.loop_exit_tasks.clone();
    if !tasks
        .cleanups
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(scope_id.clone())
    {
        return LoopExitCleanup::Pending;
    }
    let executor = executor.clone();
    let parent_id = parent_id.clone();
    let scope_id = scope_id.clone();
    let run_id = context.run.id.clone();
    tokio::spawn(async move {
        let result = tokio::time::timeout(Duration::from_secs(30), drain(&executor, &scope_id))
            .await
            .unwrap_or_else(|_| Err("Loop exit timed out while stopping active sessions".into()));
        let callback = executor.callback.clone();
        let callback_scope = scope_id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            callback.finish_loop_exit(&run_id, &parent_id, &callback_scope, result)
        })
        .await;
        tasks
            .cleanups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&scope_id);
    });
    LoopExitCleanup::Pending
}

/// Rechecks attachment races until all cancelled drivers and their bound sessions are stopped.
async fn drain(
    executor: &WorkflowRunNodeExecutor,
    scope_id: &WorkflowScopeId,
) -> Result<(), String> {
    let repository = SqliteWorkflowRunEngineRepository::new(executor.pool.clone());
    let mut stopped = HashSet::new();
    let mut startup_receipts = HashMap::new();
    loop {
        let nodes = repository
            .list_node_runs_in_scope(scope_id)
            .map_err(|error| error.to_string())?;
        let cancelled: Vec<_> = nodes
            .iter()
            .filter(|node| node.status == WorkflowNodeStatus::Cancelled)
            .collect();
        // Revoke completion, task-verdict, and handoff tokens for every attempt cancelled by this
        // committed loopExit so late host tool calls fail closed immediately (ADR D3.3).
        let cancelled_ids: Vec<&str> = cancelled.iter().map(|node| node.id.as_ref()).collect();
        revoke_cancelled_attempt_tokens(&executor.agent_signals, &cancelled_ids);
        for node in &cancelled {
            if let Some(receipt) = executor.loop_exit_tasks.pin(&node.id) {
                receipt.cancel_startup();
                if node.node_type == "agent" && node.session_id.is_none() {
                    startup_receipts.entry(node.id.clone()).or_insert(receipt);
                }
            }
            if node.node_type == "script" {
                executor.script_attempts.stop_and_wait(&node.id).await?;
            }
            if let Some(session_id) = &node.session_id
                && !stopped.contains(session_id)
            {
                executor
                    .agent_runtime
                    .stop_session(StopSessionRequest {
                        session_id: session_id.to_string(),
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                stopped.insert(session_id.clone());
            }
        }
        let active = {
            let drivers = executor
                .loop_exit_tasks
                .drivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cancelled.iter().any(|node| drivers.contains_key(&node.id))
        };
        if !active {
            for receipt in startup_receipts.into_values() {
                receipt.wait().await?;
            }
            return Ok(());
        }
        // Driver callbacks acquire the run gate independently; never wait under that gate.
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Revokes completion, task-verdict, and handoff tokens for attempts cancelled by `loopExit`.
fn revoke_cancelled_attempt_tokens(
    agent_signals: &crate::workflow::run::interactive::AgentSignalStore,
    cancelled_ids: &[&str],
) {
    if cancelled_ids.is_empty() {
        return;
    }
    let _ = agent_signals
        .task_verdicts
        .cancel_nodes(cancelled_ids, || Ok::<(), ()>(()));
    for node_run_id in cancelled_ids {
        agent_signals.revoke_node(node_run_id);
        agent_signals.handoffs.revoke_node(node_run_id);
        agent_signals.checklists.revoke_node(node_run_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A late setup cleanup confirms only the driver whose original stop timed out.
    #[tokio::test(start_paused = true)]
    async fn startup_stop_receipt_keeps_late_isolation_evidence() {
        let tasks = Arc::new(LoopExitTasks::default());
        let id = WorkflowNodeRunId::new("startup");
        let mut driver = tasks.register(id.clone());
        let receipt = tasks.pin(&id).expect("active driver");
        let failure = match receipt.stop().await {
            Ok(()) => panic!("unsettled startup must time out"),
            Err(failure) => failure,
        };
        assert!(!failure.is_confirmed());
        assert!(*driver.startup_cancellation().borrow());
        driver.mark_isolated();
        drop(driver);
        assert!(failure.is_confirmed());
        failure.wait_for_confirmation().await;
        assert!(tasks.pin(&id).is_none());
    }

    /// Dropping a driver without cleanup evidence must not release an unconfirmed stop.
    #[tokio::test]
    async fn unverified_startup_driver_retirement_is_not_isolation() {
        let tasks = Arc::new(LoopExitTasks::default());
        let id = WorkflowNodeRunId::new("startup");
        let driver = tasks.register(id.clone());
        let receipt = tasks.pin(&id).expect("active driver");
        drop(driver);
        let failure = match receipt.stop().await {
            Ok(()) => panic!("unverified retirement must not prove isolation"),
            Err(failure) => failure,
        };
        assert!(!failure.is_confirmed());
    }

    /// ADR D3.3: committed loopExit revokes completion, task-verdict, and handoff tokens so
    /// late host tool calls fail closed immediately.
    #[test]
    fn loop_exit_revokes_completion_verdict_and_handoff_tokens() {
        use agent_client_protocol_schema::v1::ContentBlock;
        use ora_contracts::WorkflowRunLocale;
        use serde_json::json;

        let store = Arc::new(crate::workflow::run::interactive::AgentSignalStore::new());
        let node_run_id = "nr-loop-exit-victim";
        let attempt_id = "attempt-1";

        // 1. Issue completion token.
        let completion_token = store.issue(node_run_id, attempt_id);

        // 2. Issue task-verdict token via TaskVerdictStore::begin + instruction.
        let verdict_attempt = store
            .task_verdicts
            .begin(node_run_id, attempt_id, || Ok(true))
            .unwrap()
            .expect("verdict attempt registered");
        let verdict_block = (verdict_attempt.instruction("checks pass".into()))();
        let verdict_token = match verdict_block {
            ContentBlock::Text(text) => text
                .text
                .split_whitespace()
                .find_map(|part| {
                    uuid::Uuid::parse_str(
                        part.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != '-'),
                    )
                    .ok()
                })
                .expect("verdict token uuid"),
            other => panic!("unexpected verdict block: {other:?}"),
        };

        // 3. Issue handoff token via HandoffStore::begin + instruction.
        let handoff_attempt =
            store
                .handoffs
                .begin("run-1", node_run_id, attempt_id, WorkflowRunLocale::EnUs);
        let handoff_block = (handoff_attempt.instruction())();
        let handoff_token = match handoff_block {
            ContentBlock::Text(text) => text
                .text
                .split_whitespace()
                .find_map(|part| {
                    uuid::Uuid::parse_str(
                        part.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != '-'),
                    )
                    .ok()
                })
                .expect("handoff token uuid"),
            other => panic!("unexpected handoff block: {other:?}"),
        };

        // Revoke all three token classes for the cancelled attempt.
        revoke_cancelled_attempt_tokens(&store, &[node_run_id]);

        assert!(store.accept(&completion_token, 100).is_err());
        assert!(
            store
                .task_verdicts
                .accept_test_report(verdict_token)
                .is_err()
        );
        let handoff_err = store
            .handoffs
            .accept(json!({
                "attemptToken": handoff_token.to_string(),
                "decisions": "decided",
                "verified": "checked",
                "deadEnds": "none",
                "assumptions": "none",
            }))
            .expect_err("revoked handoff token must be rejected");
        assert!(
            !handoff_err.message().contains("Invalid"),
            "expected revocation error (not invalid arguments), got: {}",
            handoff_err.message()
        );
    }
}
