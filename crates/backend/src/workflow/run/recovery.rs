//! Best-effort recovery of workflow runs and their owned baseline side files.

use super::engine::{ConcreteWorkflowRunEngine, reconcile_running_workflow_runs};
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    Clock, CompositeRegion, NodeType, RepositoryError, TransitionOrigin, WorkflowGraph,
    WorkflowRunEndOutcome, WorkflowRunEnded, WorkflowRunEngineRepository,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId};
use ora_logging::ora_error;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

/// Fails runs interrupted by a previous process, then reconciles the survivors.
///
/// The caller must invoke this only after proving no other live process is still executing
/// these runs. Desktop does that by holding `instance.lock` in the application data directory
/// for its whole lifetime: the operating system releases the lock when that process exits or
/// crashes, so acquiring it means the previous owner is gone. A second live process must not
/// call this sweep. A heartbeat or a stored process id is the wrong proof — a busy process can
/// miss a heartbeat, and a process id can be reused by an unrelated program.
///
/// Runs that were `Running` or `Failed` when the process died have their interrupted node runs
/// marked `Failed` with `interrupted_by_restart`. The sweep is graph-aware for composite
/// regions (ADR "iteration composite runtime" D2): a `Running` iteration row is handed back to
/// its runtime instead of being failed — its interrupted round rows fail, the run survives, and
/// the runtime settles the interrupted round as a failed round on the next advance. Surviving
/// `Running` runs are then reconciled: stalled ones resume scheduling, and invalid `Pending`
/// nodes fail closed. The sweep is idempotent and best-effort so a storage failure cannot block
/// startup.
///
/// A debug confirmation left `stopping` by the crash is finished after its run is swept: the
/// sweep skips the attempts and containers that the confirmation fences, then the confirmation
/// applies or records a failed stop (ADR "debug from a selected execution" D5.5). An applied
/// confirmation reopens its round, item or terminal run without dispatching, so it must not be
/// swept as interrupted work; reconcile then dispatches its unclaimed positions. A container it
/// reopened stays exempt from the sweep only until something is dispatched in it again.
///
/// If out-of-scope work was interrupted too, the sweep fails the run as before
/// (`interrupted_by_restart`); the confirmation then applies to the failed run, keeps its edit
/// parked, and ordinary recovery performs it. If sweeping one run fails, its confirmation is
/// deliberately left `stopping`, so the fence keeps holding and the next boot sweeps first again;
/// until then that run does nothing in this process and can only be cancelled.
///
/// No run end committed anywhere in the sweep is announced (ADR "workflow run end attention" D1,
/// D2): the interruption happened while Ora was not running. The sweep's own failures write the
/// repository directly, and every engine call — reconcile, and the debug recovery's rejected
/// projection — goes through a `BootSweep` view of the engine, so the origin is explicit per call
/// rather than inferred from timing. Work the sweep dispatched reports back through the live
/// engine's callbacks and announces its later end normally.
pub(crate) fn run_workflow_run_boot_sweep(
    pool: &RepositoryPool,
    engine: &Arc<ConcreteWorkflowRunEngine>,
    run_locks: &Arc<KeyedResourceLocks>,
    clock: SystemClock,
) {
    let engine = Arc::new(engine.for_origin(TransitionOrigin::BootSweep));
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_ids = match repository.list_recoverable_runs() {
        Ok(run_ids) => run_ids,
        Err(error) => {
            ora_error!(error = %error, "workflow run boot sweep failed to list recoverable runs");
            return;
        }
    };
    for run_id in &run_ids {
        let _gate = run_locks.acquire_exclusive(run_id.as_ref());
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(pool.clone());
        let now = clock.now_timestamp_millis();
        // Sweep while an accepted confirmation still fences its old attempts, and only then
        // finish it. Its apply reopens the selected round or item (and a terminal run) without
        // dispatching yet; sweeping afterwards would fail that reopened, never-dispatched work as
        // interrupted and rewrite the run's outcome to `interrupted_by_restart`.
        // A round or item reopened by an edit applied before this boot, and not dispatched
        // since, is not interrupted work either.
        let protected = match store
            .protected_attempts(run_id.as_ref())
            .and_then(|mut ids| {
                ids.extend(store.reopened_containers(run_id.as_ref())?);
                Ok(ids)
            }) {
            Ok(ids) => ids,
            Err(error) => {
                ora_error!(run_id=%run_id,error=%error,"could not read the debug fence before sweep");
                continue;
            }
        };
        if let Err(error) = sweep_except(&repository, run_id, now, &protected) {
            // Leave the confirmation stopping: its fence keeps holding until a later boot can
            // sweep the run first.
            ora_error!(run_id = %run_id, error = %error, "workflow run boot sweep failed to sweep one run");
            continue;
        }
        match store.recover_stopping(run_id.as_ref(), now, |tx, preview| {
            super::debug::strategy::settle(tx, run_id.as_ref(), now, preview)
        }) {
            // A rejected projection fails no single node run.
            Ok(transition) => engine.report_run_end(
                transition,
                WorkflowRunEnded {
                    run_id: run_id.clone(),
                    finished_at: now,
                    outcome: WorkflowRunEndOutcome::Failed { failed: None },
                },
            ),
            Err(error) => {
                ora_error!(run_id=%run_id,error=%error,"could not recover debug intent after sweep");
            }
        }
    }
    reconcile_running_workflow_runs(&engine, run_locks, pool);
}

/// The crash-sweep decision for one recoverable run.
#[derive(Debug, PartialEq, Eq)]
enum SweepDecision {
    /// Nothing to do: the run has no `Running` row (parked awaiting input or terminal).
    Skip,
    /// The interrupted rows all sit inside the region of a still-`Running` composite node: they
    /// fail as interrupted while the composite row and the run survive for the runtime to
    /// settle the round (ADR "iteration composite runtime" D2).
    AbsorbIntoComposite(Vec<WorkflowNodeRunId>),
    /// Fail everything non-terminal together with the run (the pre-composite behavior).
    FailRun,
    /// Invalid durable waiting state can fail even when no executing row remains.
    InvalidPending,
}

/// Applies the crash sweep to one recoverable run.
#[cfg(test)]
pub(super) fn sweep_one_run(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    now: i64,
) -> Result<(), RepositoryError> {
    sweep_except(repository, run_id, now, &Default::default())
}

/// Ordinary recovery still owns interrupted work outside the debug stop list.
fn sweep_except(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    now: i64,
    protected: &std::collections::HashSet<WorkflowNodeRunId>,
) -> Result<(), RepositoryError> {
    match decide_sweep(repository, run_id, protected)? {
        SweepDecision::Skip => Ok(()),
        SweepDecision::AbsorbIntoComposite(interrupted) => {
            repository.fail_interrupted_node_runs(run_id, &interrupted, now)
        }
        SweepDecision::FailRun => {
            repository.fail_orphaned_node_runs(std::slice::from_ref(run_id), now)
        }
        SweepDecision::InvalidPending => repository.fail_invalid_pending_run(run_id, now),
    }
}

/// Decides how one recoverable run survives the crash, by persisted rows plus graph structure.
fn decide_sweep(
    repository: &SqliteWorkflowRunEngineRepository,
    run_id: &WorkflowRunId,
    protected: &std::collections::HashSet<WorkflowNodeRunId>,
) -> Result<SweepDecision, RepositoryError> {
    let node_runs = repository.list_node_runs(run_id)?;
    let context = repository.find_execution_context(run_id)?;
    let graph = context
        .as_ref()
        .and_then(|context| WorkflowGraph::parse(&context.graph_json).ok());
    // Without a parseable graph, a running or parked row cannot prove a valid waiting position.
    let Some(graph) = graph else {
        if node_runs
            .iter()
            .any(|row| row.status == WorkflowNodeStatus::Pending && !protected.contains(&row.id))
        {
            return Ok(SweepDecision::InvalidPending);
        }
        return Ok(
            if node_runs.iter().any(|row| {
                row.status == WorkflowNodeStatus::Running && !protected.contains(&row.id)
            }) {
                SweepDecision::FailRun
            } else {
                SweepDecision::Skip
            },
        );
    };
    let waiting = stable_waiting_nodes(repository, &graph, &node_runs)?;
    if node_runs.iter().any(|row| {
        row.status == WorkflowNodeStatus::Pending
            && !protected.contains(&row.id)
            && !waiting.contains(&row.id)
    }) {
        return Ok(SweepDecision::InvalidPending);
    }
    let exiting_loops = pending_loop_exits(repository, &node_runs)?;
    let retry_waiting_loops = loops_only_waiting(repository, &node_runs, &waiting)?;
    let running: Vec<&WorkflowNodeRun> = node_runs
        .iter()
        .filter(|node_run| {
            node_run.status == WorkflowNodeStatus::Running
                && !exiting_loops.contains(&node_run.id)
                && !retry_waiting_loops.contains(&node_run.id)
                && !protected.contains(&node_run.id)
                && !is_scheduled_script_retry_wait(node_run)
        })
        .collect();
    // No `Running` row means the run was parked awaiting input (or already terminal): the
    // human-owned pause survives the restart untouched.
    if running.is_empty() {
        return Ok(SweepDecision::Skip);
    }
    let running_composites: Vec<&CompositeRegion> = running
        .iter()
        .filter(|node_run| is_composite_row(node_run))
        .filter_map(|node_run| graph.region(&node_run.node_id))
        .collect();
    if running_composites.is_empty() {
        return Ok(SweepDecision::FailRun);
    }
    // Every non-composite `Running` row must sit inside the region of a still-`Running`
    // composite node; an interrupted outer row fails the run (Run propagation).
    let mut interrupted = Vec::new();
    for node_run in &running {
        if is_composite_row(node_run) {
            continue;
        }
        let inside_running_composite = graph.region_owner(&node_run.node_id).is_some_and(|owner| {
            running_composites
                .iter()
                .any(|region| region.owner_id == owner)
        });
        if !inside_running_composite {
            return Ok(SweepDecision::FailRun);
        }
        interrupted.push(node_run.id.clone());
    }
    Ok(SweepDecision::AbsorbIntoComposite(interrupted))
}

/// Pending breaks contain no runnable child work; recovery must resume their cleanup instead of failing the parent.
pub(super) fn pending_loop_exits(
    repository: &SqliteWorkflowRunEngineRepository,
    nodes: &[WorkflowNodeRun],
) -> Result<std::collections::HashSet<WorkflowNodeRunId>, RepositoryError> {
    let mut ids = std::collections::HashSet::new();
    for node in nodes
        .iter()
        .filter(|node| node.node_type == "loop" && node.status == WorkflowNodeStatus::Running)
    {
        if let Some(scope) = repository.find_active_loop_round(&node.id)?
            && serde_json::from_str::<ora_application::LoopRoundExecutionState>(&scope.state)
                .is_ok_and(|state| state.exit.is_some())
        {
            ids.insert(node.id.clone());
        }
    }
    Ok(ids)
}

/// Recognizes interactive waits under their existing completion contract.
pub(super) fn is_interactive_awaiting_input(node: &WorkflowNodeRun, graph: &WorkflowGraph) -> bool {
    node.status == WorkflowNodeStatus::Pending
        && node.node_type == "agent"
        && node.session_id.is_some()
        && graph
            .execution_node(&node.node_id)
            .and_then(|node| node.agent_config.as_ref())
            .is_some_and(|config| config.interactive)
}

/// A persisted task block only protects an active execution position with a valid candidate.
/// The same authoritative repository admission is consumed by boot sweep and reconcile.
pub(super) fn stable_waiting_nodes(
    repository: &SqliteWorkflowRunEngineRepository,
    graph: &WorkflowGraph,
    nodes: &[WorkflowNodeRun],
) -> Result<std::collections::HashSet<WorkflowNodeRunId>, RepositoryError> {
    let mut waiting = std::collections::HashSet::new();
    for node in nodes
        .iter()
        .filter(|row| row.status == WorkflowNodeStatus::Pending)
    {
        let revised = repository.revised_graph(&node.run_id, &node.id)?;
        if is_interactive_awaiting_input(node, revised.as_ref().unwrap_or(graph))
            || repository.active_task_block_position(&node.id)?
        {
            waiting.insert(node.id.clone());
        }
    }
    Ok(waiting)
}

/// A running Loop owner is only coordinating if its active round has a stable wait or a
/// persisted retry timer, and no child is actually executing. Preserve that scope on restart.
pub(super) fn loops_only_waiting(
    repository: &SqliteWorkflowRunEngineRepository,
    nodes: &[WorkflowNodeRun],
    waiting: &std::collections::HashSet<WorkflowNodeRunId>,
) -> Result<std::collections::HashSet<WorkflowNodeRunId>, RepositoryError> {
    let mut ids = std::collections::HashSet::new();
    for node in nodes
        .iter()
        .filter(|node| node.node_type == "loop" && node.status == WorkflowNodeStatus::Running)
    {
        let Some(scope) = repository.find_active_loop_round(&node.id)? else {
            continue;
        };
        let scope_nodes = repository.list_node_runs_in_scope(&scope.id)?;
        let has_wait = scope_nodes.iter().any(|child| {
            (waiting.contains(&child.id)
                && ora_application::BlockedTaskVerdict::from_payload(child.payload.as_deref())
                    .is_some())
                || is_scheduled_script_retry_wait(child)
        });
        let has_execution = scope_nodes.iter().any(|child| {
            child.status == WorkflowNodeStatus::Running && !is_scheduled_script_retry_wait(child)
        });
        if has_wait && !has_execution {
            ids.insert(node.id.clone());
        }
    }
    Ok(ids)
}

/// Whether a `Running` row is a script retry already scheduled before restart (previous attempt
/// ended; backoff timer is waiting to dispatch). Unlike an in-flight script process, a scheduled
/// script retry survives Desktop restart and is re-armed/woken during reconcile.
pub(super) fn is_scheduled_script_retry_wait(node_run: &WorkflowNodeRun) -> bool {
    node_run.node_type == "script"
        && node_run.status == WorkflowNodeStatus::Running
        && node_run.started_at.is_none()
        && node_run
            .payload
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .is_some_and(|v| v[ora_application::RETRY_WAIT_KEY].is_object())
}

/// Whether one row belongs to a composite runtime (the row's node resolves to a composite kind).
fn is_composite_row(node_run: &WorkflowNodeRun) -> bool {
    NodeType::from_str(&node_run.node_type)
        .map(NodeType::is_composite)
        .unwrap_or(false)
}

/// Deletes worktree-baseline side files whose node run is missing or no longer awaiting input.
///
/// Baselines exist only while an interactive node awaits input; a crash between a node's terminal
/// commit and its baseline deletion, or a node that failed without cleanup, leaves orphaned side
/// files that this sweep reclaims at the next boot.
pub(crate) fn prune_orphaned_baselines(pool: &RepositoryPool, baselines_root: &Path) {
    let Ok(entries) = std::fs::read_dir(baselines_root) else {
        return;
    };
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let node_run_id = ora_domain::WorkflowNodeRunId::new(name);
        let still_awaiting = repository
            .find_node_run_by_id(&node_run_id)
            .map(|node_run| {
                node_run.is_some_and(|node| node.status == ora_domain::WorkflowNodeStatus::Pending)
            })
            .unwrap_or(false);
        if !still_awaiting {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::test_fixture::{bootstrap, seeded_pending_run};
    use ora_application::WorkflowRunEngine;
    use ora_db::SqliteWorkflowRunEngineRepository;
    use ora_domain::WorkflowNodeStatus;
    use pretty_assertions::assert_eq;

    /// An ordinary automatic row that lost its driver but has no durable task gate cannot
    /// leave a root run waiting indefinitely merely because no Running row remains.
    #[test]
    fn invalid_pending_without_running_rows_fails_closed_on_boot() {
        use crate::workflow::run::test_fixture::{AGENT_GRAPH, started_run};
        let (temp, pool) = bootstrap();
        let (run, rows) = started_run(&temp, &pool, AGENT_GRAPH);
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let agent = rows.iter().find(|row| row.node_type == "agent").unwrap();
        repository
            .transition_node_run_status(
                &agent.id,
                WorkflowNodeStatus::Running,
                WorkflowNodeStatus::Pending,
                45,
            )
            .unwrap();
        for _ in 0..2 {
            sweep_one_run(&repository, &run, 50).unwrap();
            let context = repository.find_execution_context(&run).unwrap().unwrap();
            assert_eq!(context.run.status, ora_domain::WorkflowRunStatus::Failed);
            assert_eq!(
                repository
                    .find_node_run_by_id(&agent.id)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowNodeStatus::Failed,
            );
        }
    }

    /// A task gate survives alone, but a crash with another generating root settles all rows.
    #[test]
    fn task_verdict_parked_with_interrupted_parallel_node_fails_on_boot() {
        use crate::workflow::run::test_fixture::{TWO_AGENT_GRAPH, started_run};
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(TWO_AGENT_GRAPH).unwrap();
        graph["nodes"][1]["data"]["agentConfig"]["schemaVersion"] = serde_json::json!(5);
        graph["nodes"][1]["data"]["agentConfig"]["failureBlock"] =
            serde_json::json!({"criteria":"checks pass"});
        let (run, rows) = started_run(&temp, &pool, &graph.to_string());
        let parked = rows.iter().find(|row| row.node_id == "l").unwrap();
        let generating = rows.iter().find(|row| row.node_id == "r").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool);
        repository.park_node_run(&parked.id, &serde_json::json!({
            "taskVerdict":{"status":"missing"},
            "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[{"path":"changed.rs","additions":1,"deletions":0}]}
        }), 50).unwrap();
        assert_eq!(
            repository
                .find_node_run_by_id(&generating.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Running
        );
        sweep_one_run(&repository, &run, 60).unwrap();
        sweep_one_run(&repository, &run, 70).unwrap();
        for node in [parked, generating] {
            let recovered = repository.find_node_run_by_id(&node.id).unwrap().unwrap();
            assert_eq!(recovered.status, WorkflowNodeStatus::Failed);
            let payload: serde_json::Value =
                serde_json::from_str(recovered.payload.as_deref().unwrap()).unwrap();
            assert_eq!(payload["error_detail"]["kind"], "interrupted_by_restart");
            if node.id == parked.id {
                assert_eq!(
                    payload["blockedOutcome"]["fileChanges"],
                    serde_json::json!([{"path":"changed.rs","additions":1,"deletions":0}])
                );
            }
        }
        assert_eq!(
            repository
                .find_execution_context(&run)
                .unwrap()
                .unwrap()
                .run
                .status,
            ora_domain::WorkflowRunStatus::Failed
        );
    }

    /// A run whose only interrupted rows sit inside a running iteration's region keeps the run
    /// and the composite row alive: the interrupted round settles as a failed ledger entry under
    /// `continue`, the remaining round still executes, and the node completes with the ledger
    /// projection (ADR "iteration composite runtime" D2, D4).
    #[test]
    fn a_crashed_round_inside_a_running_iteration_is_absorbed_not_failed() {
        crate::workflow::run::test_fixture::run_test(async {
            let (temp, pool) = bootstrap();
            let graph = r#"{"nodes":[
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[object]"}]}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{
                    "iteratorSelector":["start","prs"],"collectSelector":["fix","output"],"errorStrategy":"continue","maxIterations":5}}},
                {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"fix"}}},
                {"id":"out","data":{"kind":"output"}}
            ],"edges":[
                {"source":"start","target":"iter"},
                {"source":"iter","target":"fix"},
                {"source":"iter","target":"out"}
            ]}"#;
            let run_id = seeded_pending_run_with_source(&temp, &pool, graph);
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let executor = crate::workflow::run::test_fixture::RecordingExecutor::default();
            let engine = Arc::new(WorkflowRunEngine::new(
                repository.clone(),
                executor.clone(),
                ora_application::UuidWorkflowNodeRunIdGenerator::new(),
                crate::clock::SystemClock,
            ));
            engine.start(&run_id).unwrap();
            assert_eq!(executor.records().len(), 1);

            // Round 0 completed before the crash; round 1's agent was still running.
            let round_zero = repository
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "fix" && row.iteration == Some(0))
                .expect("round 0 row");
            engine
                .complete_node(
                    &run_id,
                    &round_zero.id,
                    Some("fixed round zero".to_string()),
                    None,
                    None,
                    Vec::new(),
                )
                .unwrap();
            assert_eq!(executor.records().len(), 2);
            // The process "crashed" — run the real boot sweep and reconcile path.
            let locks = crate::workflow::run::test_fixture::locks().0;
            sweep_one_run(&repository, &run_id, 50).unwrap();
            drop(engine);
            let restarted_engine = Arc::new(WorkflowRunEngine::new(
                repository.clone(),
                executor.clone(),
                ora_application::UuidWorkflowNodeRunIdGenerator::new(),
                crate::clock::SystemClock,
            ));
            crate::workflow::run::engine::reconcile_running_workflow_runs(
                &restarted_engine,
                &locks,
                &pool,
            );

            // Reconcile starts the remaining round from persisted facts; finish that row to drive
            // the composite through its terminal projection.
            let round_two = repository
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "fix" && row.iteration == Some(2))
                .expect("round 2 row");
            assert_eq!(executor.records().len(), 3);
            restarted_engine
                .complete_node(
                    &run_id,
                    &round_two.id,
                    Some("fixed round two".to_string()),
                    None,
                    None,
                    Vec::new(),
                )
                .unwrap();

            // The sweep failed only the interrupted round row; the composite row and the run
            // survived, and reconcile drove them to the settled outcome: the interrupted
            // round became a failed ledger entry, the completed round was never re-run, and
            // the node finished with the ledger projection.
            let context = repository
                .find_execution_context(&run_id)
                .unwrap()
                .expect("run context");
            assert_eq!(context.run.status, ora_domain::WorkflowRunStatus::Succeeded);
            let node_runs = repository.list_node_runs(&run_id).unwrap();
            let fix_rounds: Vec<(Option<u32>, WorkflowNodeStatus)> = node_runs
                .iter()
                .filter(|row| row.node_id == "fix")
                .map(|row| (row.iteration, row.status))
                .collect();
            assert_eq!(
                fix_rounds,
                vec![
                    (Some(0), WorkflowNodeStatus::Succeeded),
                    (Some(1), WorkflowNodeStatus::Failed),
                    (Some(2), WorkflowNodeStatus::Succeeded),
                ]
            );
            let iter_row = node_runs
                .iter()
                .find(|row| row.node_id == "iter")
                .expect("iteration row");
            assert_eq!(iter_row.status, WorkflowNodeStatus::Succeeded);

            let payload: ora_application::WorkflowRunPayload =
                serde_json::from_str(context.run.payload.as_deref().unwrap()).unwrap();
            assert_eq!(
                payload.variable_pool.values.get("iter.output").unwrap(),
                &serde_json::json!(["fixed round zero", "fixed round two"])
            );
            assert_eq!(
                payload
                    .variable_pool
                    .values
                    .get("iter.failed_count")
                    .unwrap(),
                &serde_json::json!(1)
            );
            let entries = payload
                .variable_pool
                .values
                .get("iter.entries")
                .unwrap()
                .as_array()
                .unwrap();
            assert_eq!(entries.len(), 3);
            assert_eq!(entries[0]["status"], serde_json::json!("succeeded"));
            assert_eq!(entries[1]["status"], serde_json::json!("failed"));
            assert_eq!(entries[2]["status"], serde_json::json!("succeeded"));
        });
    }

    /// A crashed round under `fail` is first recorded by the composite runtime, then stops the
    /// iteration and run without starting any later round.
    #[test]
    fn a_crashed_round_inside_a_fail_iteration_fails_the_node_and_the_run() {
        crate::workflow::run::test_fixture::run_test(async {
            let (temp, pool) = bootstrap();
            let graph = r#"{"nodes":[
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[object]"}]}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{
                    "iteratorSelector":["start","prs"],"collectSelector":["fix","output"],"errorStrategy":"fail","maxIterations":5}}},
                {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"fix"}}},
                {"id":"out","data":{"kind":"output"}}
            ],"edges":[
                {"source":"start","target":"iter"},
                {"source":"iter","target":"fix"},
                {"source":"iter","target":"out"}
            ]}"#;
            let run_id = seeded_pending_run_with_source(&temp, &pool, graph);
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let engine = Arc::new(WorkflowRunEngine::new(
                repository.clone(),
                crate::workflow::run::test_fixture::NoopExecutor,
                ora_application::UuidWorkflowNodeRunIdGenerator::new(),
                crate::clock::SystemClock,
            ));
            engine.start(&run_id).unwrap();
            let round_zero = repository
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|row| row.node_id == "fix" && row.iteration == Some(0))
                .expect("round 0 row");
            engine
                .complete_node(
                    &run_id,
                    &round_zero.id,
                    Some("fixed round zero".to_string()),
                    None,
                    None,
                    Vec::new(),
                )
                .unwrap();

            let locks = crate::workflow::run::test_fixture::locks().0;
            sweep_one_run(&repository, &run_id, 50).unwrap();
            crate::workflow::run::engine::reconcile_running_workflow_runs(&engine, &locks, &pool);

            let context = repository
                .find_execution_context(&run_id)
                .unwrap()
                .expect("run context");
            assert_eq!(context.run.status, ora_domain::WorkflowRunStatus::Failed);
            let node_runs = repository.list_node_runs(&run_id).unwrap();
            let fix_rounds: Vec<(Option<u32>, WorkflowNodeStatus)> = node_runs
                .iter()
                .filter(|row| row.node_id == "fix")
                .map(|row| (row.iteration, row.status))
                .collect();
            assert_eq!(
                fix_rounds,
                vec![
                    (Some(0), WorkflowNodeStatus::Succeeded),
                    (Some(1), WorkflowNodeStatus::Failed),
                ]
            );
            assert_eq!(
                node_runs
                    .iter()
                    .find(|row| row.node_id == "iter")
                    .expect("iteration row")
                    .status,
                WorkflowNodeStatus::Failed
            );
            assert!(
                node_runs.iter().all(|row| row.iteration != Some(2)),
                "fail strategy must not start a later round"
            );
            let payload: ora_application::WorkflowRunPayload =
                serde_json::from_str(context.run.payload.as_deref().unwrap()).unwrap();
            assert!(
                payload.variable_pool.values.get("iter.output").is_none(),
                "failed iteration must not expose a successful output projection"
            );
        });
    }

    /// A run with an interrupted outer agent row fails whole, like the pre-composite sweep.
    #[test]
    fn an_interrupted_outer_row_still_fails_the_run() {
        crate::workflow::run::test_fixture::run_test(async {
            let (temp, pool) = bootstrap();
            let run_id = seeded_pending_run(
                &temp,
                &pool,
                crate::workflow::run::test_fixture::TWO_AGENT_GRAPH,
            );
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let engine = WorkflowRunEngine::new(
                repository.clone(),
                crate::workflow::run::test_fixture::NoopExecutor,
                crate::workflow::run::test_fixture::SeqGen::default(),
                crate::workflow::run::test_fixture::ClockAt(40),
            );
            engine.start(&run_id).unwrap();
            sweep_one_run(&repository, &run_id, 50).unwrap();
            let context = repository.find_execution_context(&run_id).unwrap().unwrap();
            assert_eq!(context.run.status, ora_domain::WorkflowRunStatus::Failed);
            let node_runs = repository.list_node_runs(&run_id).unwrap();
            assert!(
                node_runs
                    .iter()
                    .filter(|row| row.status == WorkflowNodeStatus::Running)
                    .next()
                    .is_none()
            );
        });
    }

    /// Seeds a run whose Start variable `prs` carries a three-element array source.
    fn seeded_pending_run_with_source(
        temp: &tempfile::TempDir,
        pool: &ora_db::RepositoryPool,
        graph: &str,
    ) -> WorkflowRunId {
        let run_id = seeded_pending_run(temp, pool, graph);
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let mut variables = std::collections::BTreeMap::new();
        variables.insert(
            "prs".to_string(),
            serde_json::json!([{ "id": 1 }, { "id": 2 }, { "id": 3 }]),
        );
        repository
            .update_run_input(&run_id, Some("kickoff".to_string()), variables, 35)
            .unwrap();
        run_id
    }
}
