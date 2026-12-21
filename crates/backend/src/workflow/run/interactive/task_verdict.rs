//! Owns the active token and most recent legal verdict for each physical Agent send.

use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_agent_runtime::AttemptInstruction;
use ora_application::RepositoryError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub(super) const TOOL_NAME: &str = "ora_report_task_verdict";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Report {
    attempt_token: Uuid,
    passed: bool,
    reason: String,
    #[serde(default)]
    unmet_criteria: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Verdict {
    pub verdict_id: Uuid,
    pub passed: bool,
    pub reason: String,
    pub unmet_criteria: Vec<String>,
}

#[derive(Default)]
struct Attempt {
    node_run_id: String,
    token: Option<Uuid>,
    verdict: Option<Verdict>,
}

#[derive(Default)]
pub(crate) struct TaskVerdictStore {
    // The owner ID identifies one executor attempt. Re-sends replace its token and verdict
    // together so a previous physical prompt can never report against the new one.
    attempts: Mutex<HashMap<Uuid, Attempt>>,
}

pub(crate) struct TaskVerdictAttempt {
    store: Arc<TaskVerdictStore>,
    id: Uuid,
}

impl TaskVerdictStore {
    #[cfg(test)]
    /// Reports a legal verdict through the same acceptance path as the host MCP tool.
    pub(crate) fn accept_test_report(&self, attempt_token: Uuid) -> Result<Uuid, &'static str> {
        self.accept(Report {
            attempt_token,
            passed: true,
            reason: "checks pass".into(),
            unmet_criteria: Vec::new(),
        })
    }

    /// Registers one executor-owned attempt, which is retired even if its task is dropped.
    pub(crate) fn begin(
        self: &Arc<Self>,
        node_run_id: &str,
        is_running: impl FnOnce() -> Result<bool, RepositoryError>,
    ) -> Result<Option<TaskVerdictAttempt>, RepositoryError> {
        let id = Uuid::new_v4();
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !is_running()? {
            return Ok(None);
        }
        attempts.insert(
            id,
            Attempt {
                node_run_id: node_run_id.to_owned(),
                ..Attempt::default()
            },
        );
        Ok(Some(TaskVerdictAttempt {
            store: self.clone(),
            id,
        }))
    }

    /// Serializes durable cancellation with report acceptance and new attempt registration.
    pub(crate) fn cancel_nodes<T, E>(
        &self,
        node_run_ids: &[&str],
        cancel: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = cancel()?;
        attempts.retain(|_, attempt| !node_run_ids.contains(&attempt.node_run_id.as_str()));
        Ok(result)
    }

    /// Replaces the accepted verdict only after all fields and the live token are valid.
    pub(super) fn accept(&self, report: Report) -> Result<Uuid, &'static str> {
        let reason = report.reason.trim();
        if reason.is_empty() || reason.chars().count() > 2000 {
            return Err("reason must contain 1 to 2000 characters");
        }
        if report.unmet_criteria.len() > 20
            || report
                .unmet_criteria
                .iter()
                .any(|entry| entry.chars().count() > 500)
        {
            return Err("unmetCriteria accepts at most 20 entries of up to 500 characters");
        }

        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attempt = attempts
            .values_mut()
            .find(|attempt| attempt.token == Some(report.attempt_token))
            .ok_or("stale_attempt")?;
        let verdict_id = Uuid::new_v4();
        attempt.verdict = Some(Verdict {
            verdict_id,
            passed: report.passed,
            reason: reason.to_owned(),
            unmet_criteria: report.unmet_criteria,
        });
        Ok(verdict_id)
    }
}

impl TaskVerdictAttempt {
    /// Builds host-only instructions afresh for each physical send. A delayed send after the
    /// executor has retired the attempt can no longer mint a live token.
    pub(crate) fn instruction(&self, criteria: String) -> AttemptInstruction {
        let store = self.store.clone();
        let id = self.id;
        let criteria = serde_json::Value::String(criteria).to_string();
        Box::new(move || {
            let token = Uuid::new_v4();
            if let Some(attempt) = store
                .attempts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(&id)
            {
                attempt.token = Some(token);
                attempt.verdict = None;
            }
            ContentBlock::Text(TextContent::new(format!(
                "After completing the task, assess its result against these success criteria \
                 (JSON string): {criteria}\nCall {TOOL_NAME} with passed, reason, any \
                 unmetCriteria, and this exact attemptToken: {token}"
            )))
        })
    }

    /// Removes the capability and retrieves the final accepted verdict under the same lock.
    pub(crate) fn seal(self) -> Option<Verdict> {
        self.store
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id)?
            .verdict
    }
}

impl Drop for TaskVerdictAttempt {
    fn drop(&mut self) {
        self.store
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Delivers the host instruction and extracts the capability as an Agent would.
    fn send(instruction: &AttemptInstruction) -> Uuid {
        let ContentBlock::Text(content) = instruction() else {
            panic!("expected a text instruction");
        };
        content
            .text
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// Illegal, superseded and retired calls cannot overwrite the last accepted verdict.
    #[test]
    fn seals_only_the_latest_valid_verdict_for_the_current_physical_send() {
        let store = Arc::new(TaskVerdictStore::default());
        let attempt = store.begin("node", || Ok(true)).unwrap().unwrap();
        let instruction = attempt.instruction("All checks pass".into());
        let initial = send(&instruction);
        let current = send(&instruction);
        let report = |attempt_token, passed, reason: &str| Report {
            attempt_token,
            passed,
            reason: reason.into(),
            unmet_criteria: Vec::new(),
        };
        assert_eq!(
            store.accept(report(initial, true, "stale")),
            Err("stale_attempt")
        );
        store.accept(report(current, true, "first")).unwrap();
        let verdict_id = store.accept(report(current, false, "second")).unwrap();
        assert!(store.accept(report(current, true, " ")).is_err());
        assert_eq!(
            attempt.seal(),
            Some(Verdict {
                verdict_id,
                passed: false,
                reason: "second".into(),
                unmet_criteria: Vec::new(),
            })
        );
        assert_eq!(
            store.accept(report(current, true, "late")),
            Err("stale_attempt")
        );
        assert_eq!(
            store.accept(report(send(&instruction), true, "after seal")),
            Err("stale_attempt")
        );
    }

    /// A callback racing cancellation cannot report after the durable transition commits.
    #[test]
    fn cancellation_retires_only_the_pinned_node_and_blocks_late_registration() {
        let store = Arc::new(TaskVerdictStore::default());
        let attempt = store.begin("cancelled", || Ok(true)).unwrap().unwrap();
        let other = store.begin("other", || Ok(true)).unwrap().unwrap();
        let instruction = attempt.instruction("checks pass".into());
        let token = send(&instruction);
        let other_token = send(&other.instruction("checks pass".into()));
        let report = |attempt_token| Report {
            attempt_token,
            passed: true,
            reason: "checks pass".into(),
            unmet_criteria: Vec::new(),
        };
        store.accept(report(token)).unwrap();
        std::thread::scope(|scope| {
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let report_store = &store;
            let make_report = &report;
            let late = store
                .cancel_nodes(&["cancelled"], || {
                    let late = scope.spawn(move || {
                        started_tx.send(()).unwrap();
                        report_store.accept(make_report(token))
                    });
                    started_rx.recv().unwrap();
                    Ok::<_, ()>(late)
                })
                .unwrap();
            assert_eq!(late.join().unwrap(), Err("stale_attempt"));
        });
        assert!(store.begin("cancelled", || Ok(false)).unwrap().is_none());
        assert_eq!(
            store.accept(report(send(&instruction))),
            Err("stale_attempt")
        );
        assert_eq!(attempt.seal(), None);
        store
            .cancel_nodes(&["cancelled"], || Ok::<_, ()>(()))
            .unwrap();
        assert!(store.accept(report(other_token)).is_ok());
    }
}
