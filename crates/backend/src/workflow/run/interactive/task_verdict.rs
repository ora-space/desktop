//! Owns the active token and most recent legal verdict for each physical Agent send.

use super::super::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionMeta, CompletionPolicy, CompletionSnapshot,
    TurnKey, completion_payload_with_meta,
};
use super::super::worktree::observe_declared_worktree_files;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_agent_runtime::AttemptInstruction;
use ora_application::{AgentCompletion, RepositoryError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub(super) const TOOL_NAME: &str = "ora_report_task_verdict";

/// The frozen criteria and sealed verdict from one physical interactive turn.
pub(crate) struct InteractiveVerdictPark {
    pub criteria: String,
    pub verdict: Option<Verdict>,
    pub workspace_root: Option<PathBuf>,
    pub evaluated_at: i64,
}

/// Captures the frozen criteria and the last valid report without retaining the token.
pub(crate) fn task_verdict_snapshot(
    criteria: &str,
    verdict: Option<&Verdict>,
    evaluated_at: i64,
) -> serde_json::Value {
    match verdict {
        Some(verdict) => serde_json::json!({
            "status": if verdict.passed { "passed" } else { "failed" },
            "criteriaSnapshot": criteria,
            "reason": verdict.reason,
            "unmetCriteria": verdict.unmet_criteria,
            "verdictId": verdict.verdict_id,
            "evaluatedAt": evaluated_at,
        }),
        None => serde_json::json!({
            "status": "missing",
            "reason": "task_verdict_missing",
            "unmetCriteria": [],
            "evaluatedAt": evaluated_at,
            "criteriaSnapshot": criteria,
        }),
    }
}

/// Both park and prepare consume only a normal, fully identified, explicitly signaled turn.
pub(super) fn is_interactive_verdict_turn(
    snapshot: &CompletionSnapshot,
    signal_matches: bool,
) -> bool {
    signal_matches
        && snapshot.turn_key.is_some()
        && snapshot.stop_reason.as_deref() == Some("end_turn")
        && !snapshot.provisional
        && !snapshot
            .blockers
            .iter()
            .any(|blocker| blocker.kind == CompletionBlockerKind::TurnUnknown)
}

/// Materializes the current turn's verdict and blockers before the guarded park commits.
/// Unsignaled or abnormal turns discard their report and explicitly clear any previous turn.
#[cfg(test)]
pub(crate) fn completion_payload_with_task_verdict(
    snapshot: CompletionSnapshot,
    meta: &CompletionMeta,
    park: Option<&InteractiveVerdictPark>,
    completion: Option<&AgentCompletion>,
) -> serde_json::Value {
    completion_payload_with_task_verdict_and_declared(
        snapshot, meta, park, completion, /*declared_files*/ None,
    )
}

/// Builds the park payload with an explicit declared-files binding when the checklist gate
/// already computed it; `Some(None)` records an incomplete binding as JSON null (fail-closed)
/// instead of letting an empty array prove equality at completion time.
pub(crate) fn completion_payload_with_task_verdict_and_declared(
    mut snapshot: CompletionSnapshot,
    meta: &CompletionMeta,
    park: Option<&InteractiveVerdictPark>,
    completion: Option<&AgentCompletion>,
    declared_files_override: Option<Option<BTreeMap<String, String>>>,
) -> serde_json::Value {
    let Some(park) = park else {
        return completion_payload_with_meta(&snapshot, meta);
    };
    let signal_matches = meta.policy == CompletionPolicy::Agent
        && snapshot.turn_key.is_some()
        && meta
            .agent_signal
            .as_ref()
            .is_some_and(|signal| Some(signal.turn_key) == snapshot.turn_key);
    if !is_interactive_verdict_turn(&snapshot, signal_matches) {
        let mut payload = completion_payload_with_meta(&snapshot, meta);
        payload["completion"]["taskVerdict"] = serde_json::Value::Null;
        return payload;
    }
    let mut verdict =
        task_verdict_snapshot(&park.criteria, park.verdict.as_ref(), park.evaluated_at);
    verdict["turnKey"] = serde_json::json!(snapshot.turn_key);
    // Park payloads use recursive JSON merge patches. Null clears absent fields, and an array
    // replaces the previous observation as a whole, including paths removed since the last turn.
    verdict["verdictId"] = serde_json::json!(park.verdict.as_ref().map(|report| report.verdict_id));
    verdict["outputDigest"] = serde_json::Value::Null;
    verdict["declaredFiles"] = serde_json::Value::Null;
    if park.verdict.is_some() {
        verdict["outputDigest"] = serde_json::json!(snapshot.output_digest);
        let declared_files = match declared_files_override {
            Some(declared_files) => declared_files,
            None => match completion {
                None => Some(BTreeMap::new()),
                Some(completion) => park.workspace_root.as_ref().and_then(|root| {
                    observe_declared_worktree_files(root, completion).content_digests()
                }),
            },
        };
        verdict["declaredFiles"] =
            serde_json::json!(declared_files.map(|files| files.into_iter().collect::<Vec<_>>()));
    }
    match verdict["status"].as_str() {
        Some("failed") => snapshot.blockers.push(CompletionBlocker::new(
            CompletionBlockerKind::TaskVerdictFailed,
        )),
        Some("missing") => snapshot.blockers.push(CompletionBlocker::new(
            CompletionBlockerKind::TaskVerdictMissing,
        )),
        _ => {}
    }
    let mut payload = completion_payload_with_meta(&snapshot, meta);
    payload["completion"]["taskVerdict"] = verdict;
    payload
}

/// The live completion gate consumes the verdict parked for the same settled turn. A passed
/// verdict cannot authorize changed, unreadable or incompletely observed declared files.
pub(super) fn interactive_verdict_blocker(
    payload: Option<&str>,
    snapshot: &CompletionSnapshot,
    declared_files: Option<&BTreeMap<String, String>>,
) -> Option<CompletionBlockerKind> {
    let verdict = payload
        .and_then(|payload| serde_json::from_str::<serde_json::Value>(payload).ok())
        .and_then(|payload| payload.get("completion")?.get("taskVerdict").cloned());
    let Some(verdict) = verdict else {
        return Some(CompletionBlockerKind::TaskVerdictMissing);
    };
    match verdict["status"].as_str() {
        Some("failed") => {
            let turn_key = serde_json::from_value::<TurnKey>(verdict["turnKey"].clone()).ok();
            Some(if turn_key.is_some() && turn_key == snapshot.turn_key {
                CompletionBlockerKind::TaskVerdictFailed
            } else {
                CompletionBlockerKind::TaskVerdictMissing
            })
        }
        Some("passed") => {
            let turn_key = serde_json::from_value::<TurnKey>(verdict["turnKey"].clone()).ok();
            let parked_files =
                serde_json::from_value::<Vec<(String, String)>>(verdict["declaredFiles"].clone())
                    .ok()
                    .map(|files| files.into_iter().collect::<BTreeMap<_, _>>());
            let matches = turn_key.is_some()
                && turn_key == snapshot.turn_key
                && snapshot.output_digest.is_some()
                && verdict["outputDigest"].as_str() == snapshot.output_digest.as_deref()
                && parked_files.is_some()
                && parked_files.as_ref() == declared_files;
            (!matches).then_some(CompletionBlockerKind::TaskVerdictExpired)
        }
        _ => Some(CompletionBlockerKind::TaskVerdictMissing),
    }
}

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
    token: Option<Uuid>,
    verdict: Option<Verdict>,
}

#[derive(Default)]
pub(crate) struct TaskVerdictStore {
    // The owner ID identifies one executor attempt. Re-sends replace its token and verdict
    // together so a previous physical prompt can never report against the new one.
    attempts: Mutex<HashMap<(String, String), Attempt>>,
    physical_sends: Mutex<()>,
}

pub(crate) struct TaskVerdictAttempt {
    store: Arc<TaskVerdictStore>,
    id: (String, String),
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
        attempt_id: &str,
        is_running: impl FnOnce() -> Result<bool, RepositoryError>,
    ) -> Result<Option<TaskVerdictAttempt>, RepositoryError> {
        let id = (node_run_id.to_owned(), attempt_id.to_owned());
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !is_running()? {
            return Ok(None);
        }
        attempts.insert(id.clone(), Attempt::default());
        Ok(Some(TaskVerdictAttempt {
            store: self.clone(),
            id,
        }))
    }

    /// Serializes physical sends, other host tool calls and settlement against cancellation.
    pub(crate) fn serialize_host_attempt<T>(&self, operation: impl FnOnce() -> T) -> T {
        let _guard = self
            .physical_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        operation()
    }

    /// Serializes durable cancellation with report acceptance and new attempt registration.
    pub(crate) fn cancel_nodes<T, E>(
        &self,
        node_run_ids: &[&str],
        cancel: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let _guard = self
            .physical_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = cancel()?;
        attempts.retain(|(node, _), _| !node_run_ids.contains(&node.as_str()));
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
    /// A late physical send must not reissue another host tool after this attempt was cancelled.
    pub(crate) fn guard_instruction(&self, instruction: AttemptInstruction) -> AttemptInstruction {
        let store = self.store.clone();
        let id = self.id.clone();
        Box::new(move || {
            store.serialize_host_attempt(|| {
                let active = store
                    .attempts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&id);
                if active {
                    instruction()
                } else {
                    ContentBlock::Text(TextContent::new(""))
                }
            })
        })
    }
    /// Builds host-only instructions afresh for each physical send. A delayed send after the
    /// executor has retired the attempt can no longer mint a live token.
    pub(crate) fn instruction(&self, criteria: String) -> AttemptInstruction {
        let store = self.store.clone();
        let id = self.id.clone();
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

    /// The park consumes a report only with the same turn's explicit completion intention.
    #[test]
    fn interactive_park_consumes_only_a_normal_signaled_turn() {
        use super::super::super::completion_snapshot::{
            AgentSignal, ParkKind, TurnOrigin, unknown_completion_snapshot,
        };
        use serde_json::json;

        let turn = TurnKey {
            user_seq: 3,
            ended_seq: 7,
        };
        let mut snapshot = unknown_completion_snapshot(false, TurnOrigin::Human, None);
        snapshot.turn_key = Some(turn);
        snapshot.stop_reason = Some("end_turn".into());
        snapshot.output_digest = Some("digest".into());
        snapshot.blockers.clear();
        snapshot.park_kind = None;
        let meta = CompletionMeta {
            policy: CompletionPolicy::Agent,
            agent_signal: Some(AgentSignal {
                signal_id: "signal".into(),
                requested_at: 1,
                turn_key: turn,
            }),
            confirmation: None,
            auto_accept: true,
        };
        let make_park = |passed: Option<bool>| InteractiveVerdictPark {
            criteria: "checks pass".into(),
            verdict: passed.map(|passed| Verdict {
                verdict_id: Uuid::nil(),
                passed,
                reason: "result".into(),
                unmet_criteria: if passed { vec![] } else { vec!["tests".into()] },
            }),
            workspace_root: None,
            evaluated_at: 2,
        };
        for (passed, status, blocker) in [
            (Some(true), "passed", None),
            (Some(false), "failed", Some("task_verdict_failed")),
            (None, "missing", Some("task_verdict_missing")),
        ] {
            let payload = completion_payload_with_task_verdict(
                snapshot.clone(),
                &meta,
                Some(&make_park(passed)),
                None,
            );
            assert_eq!(payload["completion"]["taskVerdict"]["status"], status);
            assert_eq!(payload["completion"]["taskVerdict"]["turnKey"], json!(turn));
            assert_eq!(payload["completion"]["parkKind"], "awaiting_user");
            let mut kinds = vec![json!("agent_confirmation_pending")];
            if let Some(blocker) = blocker {
                kinds.push(json!(blocker));
            }
            let actual: Vec<_> = payload["completion"]["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|blocker| blocker["kind"].clone())
                .collect();
            assert_eq!(actual.len(), kinds.len());
            assert!(kinds.iter().all(|kind| actual.contains(kind)));
            if passed.is_some() {
                assert_eq!(
                    payload["completion"]["taskVerdict"]["declaredFiles"],
                    json!([])
                );
                assert_eq!(
                    payload["completion"]["taskVerdict"]["outputDigest"],
                    "digest"
                );
            }
        }
        let unsignaled = CompletionMeta {
            agent_signal: None,
            ..meta.clone()
        };
        let payload = completion_payload_with_task_verdict(
            snapshot.clone(),
            &unsignaled,
            Some(&make_park(Some(false))),
            None,
        );
        assert!(payload["completion"]["taskVerdict"].is_null());
        assert_eq!(
            payload["completion"]["blockers"],
            json!([{ "kind": "agent_signal_pending" }])
        );
        let mut truncated = snapshot.clone();
        truncated.stop_reason = Some("max_tokens".into());
        truncated.blockers = vec![CompletionBlocker::new(CompletionBlockerKind::TurnTruncated)];
        truncated.park_kind = Some(ParkKind::Abnormal);
        let payload = completion_payload_with_task_verdict(
            truncated,
            &meta,
            Some(&make_park(Some(false))),
            None,
        );
        assert!(payload["completion"]["taskVerdict"].is_null());
        assert_eq!(
            payload["completion"]["blockers"],
            json!([{ "kind": "turn_truncated" }])
        );
        let mut corrupted = snapshot.clone();
        corrupted.blockers = vec![CompletionBlocker::new(CompletionBlockerKind::TurnUnknown)];
        corrupted.park_kind = Some(ParkKind::Abnormal);
        assert!(!is_interactive_verdict_turn(&corrupted, true));
        let payload = completion_payload_with_task_verdict(
            corrupted,
            &meta,
            Some(&make_park(Some(false))),
            None,
        );
        assert!(payload["completion"]["taskVerdict"].is_null());
        assert_eq!(
            payload["completion"]["blockers"],
            json!([{ "kind": "turn_unknown" }])
        );
        snapshot.blockers = vec![CompletionBlocker::new(
            CompletionBlockerKind::StructuredInvalid,
        )];
        snapshot.park_kind = Some(ParkKind::Abnormal);
        let payload = completion_payload_with_task_verdict(
            snapshot,
            &meta,
            Some(&make_park(Some(false))),
            None,
        );
        assert_eq!(payload["completion"]["parkKind"], "abnormal");
        assert_eq!(
            payload["completion"]["blockers"],
            json!([{ "kind": "structured_invalid" }, { "kind": "task_verdict_failed" }])
        );
    }
    /// A passed verdict attests only to its own settled turn, output and full file observation.
    #[test]
    fn interactive_verdict_requires_the_same_turn_output_and_complete_files() {
        use super::super::super::completion_snapshot::{TurnOrigin, unknown_completion_snapshot};
        use serde_json::json;

        let mut snapshot = unknown_completion_snapshot(false, TurnOrigin::Human, None);
        let turn = TurnKey {
            user_seq: 3,
            ended_seq: 7,
        };
        snapshot.turn_key = Some(turn);
        snapshot.output_digest = Some("same-output".to_owned());
        let files = BTreeMap::from([("report.md".to_owned(), "same-bytes".to_owned())]);
        let mut payload = json!({"completion": {"taskVerdict": {
            "status": "passed", "turnKey": turn, "outputDigest": "same-output", "declaredFiles": files.iter().collect::<Vec<_>>(),
        }}});
        let check = |payload: &serde_json::Value, files: Option<&BTreeMap<String, String>>| {
            interactive_verdict_blocker(Some(&payload.to_string()), &snapshot, files)
        };
        assert_eq!(check(&payload, Some(&files)), None);
        assert_eq!(
            check(&payload, None),
            Some(CompletionBlockerKind::TaskVerdictExpired)
        );
        assert_eq!(
            check(&payload, Some(&BTreeMap::new())),
            Some(CompletionBlockerKind::TaskVerdictExpired)
        );
        payload["completion"]["taskVerdict"]["declaredFiles"] = json!(null);
        assert_eq!(
            check(&payload, None),
            Some(CompletionBlockerKind::TaskVerdictExpired)
        );
        payload["completion"]["taskVerdict"]["declaredFiles"] =
            json!(files.iter().collect::<Vec<_>>());
        payload["completion"]["taskVerdict"]["outputDigest"] = json!("earlier-output");
        assert_eq!(
            check(&payload, Some(&files)),
            Some(CompletionBlockerKind::TaskVerdictExpired)
        );
        payload["completion"]["taskVerdict"]["outputDigest"] = json!("same-output");
        payload["completion"]["taskVerdict"]["turnKey"] = json!({"userSeq": 0, "endedSeq": 2});
        assert_eq!(
            check(&payload, Some(&files)),
            Some(CompletionBlockerKind::TaskVerdictExpired)
        );
        payload["completion"]["taskVerdict"]["status"] = json!("failed");
        payload["completion"]["taskVerdict"]["turnKey"] = json!(turn);
        assert_eq!(
            check(&payload, None),
            Some(CompletionBlockerKind::TaskVerdictFailed)
        );
        payload["completion"]["taskVerdict"] = json!(null);
        assert_eq!(
            check(&payload, Some(&files)),
            Some(CompletionBlockerKind::TaskVerdictMissing)
        );
    }
    /// Both host-owned tokens rotate on the same physical resend, invalidating both old calls.
    #[test]
    fn combined_instruction_renews_both_tools_together() {
        let signals = Arc::new(super::super::AgentSignalStore::new());
        let attempt = signals
            .task_verdicts
            .begin("node", "attempt", || Ok(true))
            .unwrap()
            .unwrap();
        let instruction = crate::workflow::run::executor::compose_attempt_instructions(vec![
            signals.prompt_instruction("node".into(), "attempt".into()),
            attempt.instruction("checks pass".into()),
        ])
        .unwrap();
        let instruction = attempt.guard_instruction(instruction);
        let send_tokens = || {
            let ContentBlock::Text(content) = instruction() else {
                panic!("expected text");
            };
            let tokens: Vec<_> = content
                .text
                .split_whitespace()
                .filter_map(|part| Uuid::parse_str(part).ok())
                .collect();
            assert_eq!(tokens.len(), 2);
            (tokens[0], tokens[1])
        };
        let (old_signal, old_verdict) = send_tokens();
        let (signal, verdict) = send_tokens();
        assert_ne!(old_signal, signal);
        assert_ne!(old_verdict, verdict);
        assert!(
            signals
                .accept(&old_signal.to_string(), /*requested_at*/ 1)
                .is_err()
        );
        assert!(
            signals
                .task_verdicts
                .accept_test_report(old_verdict)
                .is_err()
        );
        assert!(
            signals
                .accept(&signal.to_string(), /*requested_at*/ 2)
                .is_ok()
        );
        assert!(signals.task_verdicts.accept_test_report(verdict).is_ok());
        assert!(attempt.seal().unwrap().passed);
        let ContentBlock::Text(retired) = instruction() else {
            panic!("expected text");
        };
        assert!(retired.text.is_empty());
    }
    /// Illegal, superseded and retired calls cannot overwrite the last accepted verdict.
    #[test]
    fn seals_only_the_latest_valid_verdict_for_the_current_physical_send() {
        let store = Arc::new(TaskVerdictStore::default());
        let attempt = store
            .begin("node", "attempt", || Ok(true))
            .unwrap()
            .unwrap();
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
        let attempt = store
            .begin("cancelled", "attempt", || Ok(true))
            .unwrap()
            .unwrap();
        let other = store
            .begin("other", "attempt", || Ok(true))
            .unwrap()
            .unwrap();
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
        assert!(
            store
                .begin("cancelled", "attempt", || Ok(false))
                .unwrap()
                .is_none()
        );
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
