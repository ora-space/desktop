//! Run-owned admission for explicitly retrying a parked automatic Agent.

use super::*;
use crate::error::ErrorClassification;
use ora_domain::{WorkflowNodeRunId, WorkflowRunId};

impl WorkflowRuns {
    /// Replaces and dispatches a single blocked attempt under the run's scheduling gate.
    pub async fn retry_blocked_node(
        &self,
        request: RetryBlockedWorkflowNodeRequest,
    ) -> Result<RetryBlockedWorkflowNodeResponse, BackendError> {
        let prompt = request
            .additional_prompt
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if prompt.is_some_and(|text| text.chars().count() > 4000) {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "additionalPrompt exceeds 4000 characters",
            ));
        }
        let prompt = prompt.map(str::to_owned);
        let pool = self.pool.clone();
        let run_locks = self.run_locks.clone();
        let cancel_fences = self.cancel_fences.clone();
        let admissions = self.run_admissions.clone();
        let completing = self.completing_node_runs.clone();
        let engine = self.engine.clone();
        spawn_repository_work(move || {
            let run_id = WorkflowRunId::new(&request.run_id);
            let _gate = run_locks.acquire_exclusive(run_id.as_ref());
            cancel_fences.ensure_open(run_id.as_ref())?;
            admissions.check_update_admission()?;
            let previous = WorkflowNodeRunId::new(&request.node_run_id);
            if completing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&previous)
            {
                return Err(ApplicationError::WorkflowNodeNotAwaitingInput {
                    node_id: request.node_run_id,
                }
                .into());
            }
            // A deleted workflow takes precedence over stale attempt or executor errors.
            // The write transaction checks again in case deletion races admission.
            ora_db::SqliteWorkflowRunRepository::new(pool.clone())
                .ensure_workflow_live(run_id.as_ref())
                .map_err(BackendError::from_debug_store)?;
            let repository = SqliteWorkflowRunEngineRepository::new(pool);
            let store_error = |source| ApplicationError::WorkflowRunRepository { source };
            let rejected = || ApplicationError::WorkflowNodeNotAwaitingInput {
                node_id: request.node_run_id.clone(),
            };
            let parked = repository
                .find_node_run_by_id(&previous)
                .map_err(store_error)?
                .filter(|row| {
                    row.run_id == run_id
                        && row.node_type == "agent"
                        && row.status == ora_domain::WorkflowNodeStatus::Pending
                })
                .ok_or_else(rejected)?;
            let context = repository
                .find_execution_context(&run_id)
                .map_err(store_error)?
                .ok_or_else(rejected)?;
            let graph = super::super::interactive::effective_graph_for_attempt(
                &repository,
                &run_id,
                &previous,
                &context.graph_json,
            )?;
            let node = graph.execution_node(&parked.node_id).ok_or_else(rejected)?;
            super::super::precheck::validate_executors(std::iter::once(node))?;
            let next = WorkflowNodeRunId::new(uuid::Uuid::new_v4().to_string());
            let row = repository
                .retry_blocked_agent(
                    &run_id,
                    &previous,
                    &next,
                    prompt.as_deref(),
                    SystemClock.now_timestamp_millis(),
                )
                .map_err(super::super::debug::store_error)?
                .ok_or_else(rejected)?;
            engine.dispatch_blocked_retry(&row)?;
            Ok(RetryBlockedWorkflowNodeResponse {
                node_run_id: next.to_string(),
            })
        })
        .await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::test_fixture::{AGENT_GRAPH, bootstrap, started_run};
    use ora_application::{
        BlockedTaskVerdict, NodeAutoRetry, NodeFailure, NodeFailureKind, NodeRetryToSchedule,
        ScheduleNodeRetryResult, WorkflowRetryRepository, WorkflowRunEngineRepository,
        retry_chain_from_payload,
    };
    use ora_domain::WorkflowNodeStatus;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Retry retires the blocked attempt, preserves its rollback chain and rejects stale ids.
    #[test]
    fn task_verdict_retry_replaces_only_the_blocked_attempt() {
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(AGENT_GRAPH).unwrap();
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(5);
        config["failureBlock"] = json!({ "criteria": "checks pass" });
        let (run, rows) = started_run(&temp, &pool, &graph.to_string());
        let blocked = rows.iter().find(|row| row.node_id == "agent").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool);
        repository.park_node_run(&blocked.id, &json!({
            "auto_retry": {"retry":2,"max_retries":2},
            "taskVerdict": {"status":"failed", "reason":"checks failed"},
            "file_changes_status": "recorded",
            "handoff": {
                "status": "submitted", "agentCli": "claude_code", "attempt": 1,
                "attemptId": "attempt-1", "storage": "inline", "chars": 10,
                "sections": {"decisions":"d","verified":"v","deadEnds":"无","assumptions":"无"},
                "variableValue": "canonical"
            },
            "blockedOutcome": {
                "output":"candidate", "outputContractSatisfied":true, "stopReason":"end_turn",
                "fileChanges":[{"path":"changed.rs","additions":2,"deletions":1}]
            }
        }), 50).unwrap();
        let parked = repository
            .find_node_run_by_id(&blocked.id)
            .unwrap()
            .unwrap();
        assert_eq!(parked.status, WorkflowNodeStatus::Pending);
        assert_eq!(
            NodeAutoRetry::from_payload(parked.payload.as_deref()),
            Some(NodeAutoRetry {
                retry: 2,
                max_retries: 2
            })
        );
        assert!(matches!(
            BlockedTaskVerdict::from_payload(parked.payload.as_deref()),
            Some(BlockedTaskVerdict::Failed)
        ));
        let next = WorkflowNodeRunId::new("replacement");
        let replacement = repository
            .retry_blocked_agent(&run, &blocked.id, &next, Some("check again"), 60)
            .unwrap()
            .unwrap();
        assert_eq!(replacement.status, WorkflowNodeStatus::Running);
        assert_eq!(
            NodeAutoRetry::from_payload(replacement.payload.as_deref()),
            None
        );
        assert_eq!(
            retry_chain_from_payload(replacement.payload.as_deref()),
            vec![blocked.id.to_string()]
        );
        let prior = repository
            .find_last_failed_attempt(
                &run,
                "agent",
                /*iteration*/ None,
                &replacement.scope_id,
            )
            .unwrap()
            .unwrap();
        assert_eq!(prior.output.as_deref(), Some("candidate"));
        let payload: serde_json::Value =
            serde_json::from_str(prior.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["file_changes"],
            json!([{"path":"changed.rs","additions":2,"deletions":1}])
        );
        assert_eq!(payload["handoff"]["status"], json!("submitted"));
        assert_eq!(payload["file_changes_status"], json!("recorded"));
        assert_eq!(
            payload["error_detail"]["injects_previous_failure"],
            json!(true)
        );
        assert!(
            repository
                .retry_blocked_agent(
                    &run,
                    &blocked.id,
                    &WorkflowNodeRunId::new("stale"),
                    None,
                    70
                )
                .unwrap()
                .is_none()
        );
        let automatic = WorkflowNodeRunId::new("automatic-replacement");
        assert_eq!(
            repository
                .schedule_node_retry(
                    &next,
                    &NodeFailure::new(NodeFailureKind::Session, "technical failure"),
                    &NodeRetryToSchedule {
                        node_run_id: automatic.clone(),
                        retry: 1,
                        max_retries: 2,
                        delay_ms: 100,
                        due_at: 180
                    },
                    80
                )
                .unwrap(),
            ScheduleNodeRetryResult::Scheduled,
        );
        let automatic_row = repository.find_node_run_by_id(&automatic).unwrap().unwrap();
        let automatic_payload: serde_json::Value =
            serde_json::from_str(automatic_row.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            automatic_payload["taskRetryAdditionalPrompt"],
            json!("check again")
        );
        assert_eq!(
            retry_chain_from_payload(automatic_row.payload.as_deref()),
            vec![blocked.id.to_string(), next.to_string()]
        );
        let start = rows.iter().find(|row| row.node_id == "start").unwrap();
        assert_eq!(
            repository
                .find_node_run_by_id(&start.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Succeeded
        );
    }
}
