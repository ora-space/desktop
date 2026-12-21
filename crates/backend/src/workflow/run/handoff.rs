//! Host-owned node handoff tool state, canonical text storage, and orphan cleanup.
//!
//! A handoff submission is bound to one physical Agent send by a per-attempt token: each send
//! rotates the token and clears the previous pending submission, and settlement seals the last
//! legal submission for that attempt. Text within the inline limit becomes the variable value;
//! longer text (up to the hard limit) is written once per accepted submission into the managed
//! run data directory and the variable holds a short absolute-path pointer.

use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_agent_runtime::AttemptInstruction;
use ora_application::{
    HANDOFF_HARD_MAX_CHARS, HANDOFF_INLINE_MAX_CHARS, HandoffRecord, HandoffSections,
    HandoffStatus, HandoffStorage, handoff_char_count, render_canonical_handoff,
    render_handoff_pointer,
};
use ora_contracts::WorkflowRunLocale;
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::WorkflowNodeRun;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

/// Tool name exposed on the isolated handoff endpoint.
pub(crate) const HANDOFF_TOOL: &str = "ora_submit_node_handoff";

/// Keeps late-call classification bounded in a long-running desktop process.
const MAX_REVOKED_TOKENS: usize = 4096;

/// The directory under `sessions_root` holding spilled handoff files.
pub(crate) fn handoffs_root(sessions_root: &Path) -> PathBuf {
    sessions_root.join("node-handoffs")
}

/// Numbers the attempt that follows `previous_failed` the way failure details do.
///
/// The dispatch that opens an attempt and every later human turn of the same attempt must agree on
/// this number, because provenance shells and U1 observations both read it. A first attempt with
/// no failed predecessor is attempt 1.
pub(crate) fn attempt_number_after(previous_failed: Option<&WorkflowNodeRun>) -> u32 {
    previous_failed
        .and_then(|row| row.payload.as_deref())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|payload| payload["error_detail"]["attempt"].as_u64())
        .map(|attempt| u32::try_from(attempt).unwrap_or(u32::MAX).saturating_add(1))
        .unwrap_or(1)
}

/// Reads the attempt number an earlier turn of this node attempt already persisted.
///
/// A human turn must keep the number its attempt opened with instead of restating `1`; the record
/// is written by the first settled turn of the attempt (ADR D7).
pub(crate) fn recorded_attempt_number(payload: Option<&str>) -> Option<u32> {
    let payload: Value = serde_json::from_str(payload?).ok()?;
    payload
        .get("handoff")
        .and_then(|handoff| handoff.get("attempt"))
        .and_then(Value::as_u64)
        .and_then(|attempt| u32::try_from(attempt).ok())
        .or_else(|| {
            payload
                .get("handoffObservations")
                .and_then(Value::as_array)
                .and_then(|observations| observations.last())
                .and_then(|observation| observation.get("attempt"))
                .and_then(Value::as_u64)
                .and_then(|attempt| u32::try_from(attempt).ok())
        })
}

/// Why a handoff tool call was rejected; text is stable for MCP error reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HandoffRejection {
    UnknownToken,
    StaleAttempt,
    NotAwaiting,
    InvalidArguments(String),
    TooLong,
    SpillFailed(String),
}

impl HandoffRejection {
    /// Returns the stable message reported to the Agent.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::UnknownToken => "unknown attempt token".to_string(),
            Self::StaleAttempt => "stale_attempt".to_string(),
            Self::NotAwaiting => "not_awaiting".to_string(),
            Self::InvalidArguments(detail) => format!("invalid handoff arguments: {detail}"),
            Self::TooLong => {
                format!("handoff exceeds the hard limit of {HANDOFF_HARD_MAX_CHARS} characters")
            }
            Self::SpillFailed(detail) => format!("handoff could not be stored: {detail}"),
        }
    }
}

/// Wire arguments accepted by `ora_submit_node_handoff`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubmitArguments {
    attempt_token: String,
    decisions: String,
    verified: String,
    dead_ends: String,
    assumptions: String,
}

/// Result returned to the Agent on one accepted submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandoffAccepted {
    pub(crate) storage: HandoffStorage,
    pub(crate) path: Option<PathBuf>,
}

/// One accepted canonical submission kept pending until its attempt settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandoffSubmission {
    pub(crate) sections: HandoffSections,
    pub(crate) text: String,
    pub(crate) storage: HandoffStorage,
    pub(crate) chars: usize,
    pub(crate) spill_path: Option<PathBuf>,
    pub(crate) variable_value: String,
}

impl HandoffSubmission {
    /// Builds the durable per-attempt record persisted as `payload.handoff`.
    pub(crate) fn to_record(
        &self,
        agent_cli: &str,
        attempt: u32,
        attempt_id: &str,
    ) -> HandoffRecord {
        HandoffRecord {
            status: HandoffStatus::Submitted,
            agent_cli: agent_cli.to_string(),
            attempt,
            attempt_id: attempt_id.to_string(),
            storage: Some(self.storage),
            chars: Some(self.chars),
            sections: Some(self.sections.clone()),
            spill_path: self.spill_path.as_ref().map(|path| path_text(path)),
            variable_value: Some(self.variable_value.clone()),
            excluded_reason: None,
        }
    }
}

/// Formats a managed path with native separators for display and pointer text.
fn path_text(path: &Path) -> String {
    ora_utils::path::strip_verbatim_prefix(path)
        .display()
        .to_string()
}

/// Metadata for one issued attempt token.
#[derive(Clone)]
struct TokenEntry {
    node_run_id: String,
    attempt_id: String,
    run_id: String,
    locale: WorkflowRunLocale,
}

#[derive(Clone, Copy)]
enum RevokedReason {
    StaleAttempt,
    NotAwaiting,
}

impl RevokedReason {
    fn rejection(self) -> HandoffRejection {
        match self {
            Self::StaleAttempt => HandoffRejection::StaleAttempt,
            Self::NotAwaiting => HandoffRejection::NotAwaiting,
        }
    }
}

#[derive(Default)]
struct HandoffState {
    tokens: HashMap<Uuid, TokenEntry>,
    pending: HashMap<(String, String), HandoffSubmission>,
    revoked: HashMap<Uuid, RevokedReason>,
}

/// Per-backend store for handoff attempts, tokens and pending submissions.
pub(crate) struct HandoffStore {
    root: PathBuf,
    state: Mutex<HandoffState>,
}

impl Default for HandoffStore {
    fn default() -> Self {
        Self::new(handoffs_root(&std::env::temp_dir().join("ora-node-runs")))
    }
}

impl HandoffStore {
    /// Creates a store whose spilled files live under `root`.
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            state: Mutex::default(),
        }
    }

    /// Rotates the physical-send token for an attempt and clears any unsealed pending submission.
    fn rotate(&self, entry: TokenEntry) -> Uuid {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (entry.node_run_id.clone(), entry.attempt_id.clone());
        let stale: Vec<Uuid> = state
            .tokens
            .iter()
            .filter(|(_, existing)| {
                existing.node_run_id == entry.node_run_id && existing.attempt_id == entry.attempt_id
            })
            .map(|(token, _)| *token)
            .collect();
        state.tokens.retain(|_, existing| {
            !(existing.node_run_id == entry.node_run_id && existing.attempt_id == entry.attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state.pending.remove(&key);
        let token = Uuid::new_v4();
        state.tokens.insert(token, entry);
        token
    }

    /// Records why revoked tokens can no longer be accepted, keeping the map bounded.
    fn mark_revoked(state: &mut HandoffState, tokens: Vec<Uuid>, reason: RevokedReason) {
        if state.revoked.len() + tokens.len() > MAX_REVOKED_TOKENS {
            state.revoked.clear();
        }
        for token in tokens {
            state.revoked.insert(token, reason);
        }
    }

    /// Drops one attempt's token and pending submission, classifying late calls as stale.
    pub(crate) fn revoke_attempt(&self, node_run_id: &str, attempt_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<Uuid> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
            .map(|(token, _)| *token)
            .collect();
        state.tokens.retain(|_, entry| {
            !(entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state
            .pending
            .remove(&(node_run_id.to_string(), attempt_id.to_string()));
    }

    /// Drops every token and pending submission for a node that left Running/Pending.
    pub(crate) fn revoke_node(&self, node_run_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let revoked: Vec<Uuid> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id)
            .map(|(token, _)| *token)
            .collect();
        state
            .tokens
            .retain(|_, entry| entry.node_run_id != node_run_id);
        Self::mark_revoked(&mut state, revoked, RevokedReason::NotAwaiting);
        state.pending.retain(|(node, _), _| node != node_run_id);
    }

    /// Atomically seals the last legal submission of one attempt and revokes its token.
    pub(crate) fn seal(&self, node_run_id: &str, attempt_id: &str) -> Option<HandoffSubmission> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<Uuid> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
            .map(|(token, _)| *token)
            .collect();
        state.tokens.retain(|_, entry| {
            !(entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state
            .pending
            .remove(&(node_run_id.to_string(), attempt_id.to_string()))
    }

    /// Validates and accepts one tool call, keeping the previous legal submission on rejection.
    pub(crate) fn accept(&self, arguments: Value) -> Result<HandoffAccepted, HandoffRejection> {
        let parsed: SubmitArguments = serde_json::from_value(arguments)
            .map_err(|error| HandoffRejection::InvalidArguments(error.to_string()))?;
        let token = Uuid::parse_str(&parsed.attempt_token)
            .map_err(|_| HandoffRejection::InvalidArguments("attemptToken".to_string()))?;
        let sections = HandoffSections {
            decisions: parsed.decisions,
            verified: parsed.verified,
            dead_ends: parsed.dead_ends,
            assumptions: parsed.assumptions,
        };
        sections
            .validate()
            .map_err(|error| HandoffRejection::InvalidArguments(error.to_string()))?;

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = state.tokens.get(&token).cloned() else {
            let reason = state
                .revoked
                .get(&token)
                .copied()
                .map(RevokedReason::rejection)
                .unwrap_or(HandoffRejection::UnknownToken);
            return Err(reason);
        };
        let text = render_canonical_handoff(&sections, entry.locale);
        let chars = handoff_char_count(&text);
        if chars > HANDOFF_HARD_MAX_CHARS {
            return Err(HandoffRejection::TooLong);
        }
        let (storage, spill_path, variable_value) = if chars <= HANDOFF_INLINE_MAX_CHARS {
            (HandoffStorage::Inline, None, text.clone())
        } else {
            let submission_id = Uuid::new_v4().to_string();
            let path = self
                .root
                .join(&entry.run_id)
                .join(&entry.node_run_id)
                .join(format!("{submission_id}.md"));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| HandoffRejection::SpillFailed(error.to_string()))?;
            }
            std::fs::write(&path, text.as_bytes())
                .map_err(|error| HandoffRejection::SpillFailed(error.to_string()))?;
            let pointer = render_handoff_pointer(&path, entry.locale);
            if handoff_char_count(&pointer) > HANDOFF_INLINE_MAX_CHARS {
                let _ = std::fs::remove_file(&path);
                return Err(HandoffRejection::SpillFailed(
                    "handoff pointer exceeds the inline variable limit".to_string(),
                ));
            }
            (HandoffStorage::Spilled, Some(path), pointer)
        };
        let accepted = HandoffAccepted {
            storage,
            path: spill_path.clone(),
        };
        state.pending.insert(
            (entry.node_run_id.clone(), entry.attempt_id),
            HandoffSubmission {
                sections,
                text,
                storage,
                chars,
                spill_path,
                variable_value,
            },
        );
        Ok(accepted)
    }

    /// Creates one attempt handle owned by this store.
    pub(crate) fn begin(
        self: &Arc<Self>,
        run_id: &str,
        node_run_id: &str,
        attempt_id: &str,
        locale: WorkflowRunLocale,
    ) -> HandoffAttempt {
        HandoffAttempt {
            store: self.clone(),
            entry: TokenEntry {
                node_run_id: node_run_id.to_string(),
                attempt_id: attempt_id.to_string(),
                run_id: run_id.to_string(),
                locale,
            },
            sealed: AtomicBool::new(false),
        }
    }
}

/// One live attempt handle; dropping without sealing revokes its token as stale.
pub(crate) struct HandoffAttempt {
    store: Arc<HandoffStore>,
    entry: TokenEntry,
    sealed: AtomicBool,
}

impl HandoffAttempt {
    /// Builds the host-only handoff instruction for each physical send.
    pub(crate) fn instruction(&self) -> AttemptInstruction {
        let store = self.store.clone();
        let entry = self.entry.clone();
        let locale = entry.locale;
        Box::new(move || {
            let token = store.rotate(entry.clone());
            ContentBlock::Text(TextContent::new(render_handoff_instruction(locale, &token)))
        })
    }

    /// Seals the last accepted submission for this attempt, revoking its token.
    pub(crate) fn seal(&self) -> Option<HandoffSubmission> {
        if self.sealed.swap(true, Ordering::SeqCst) {
            return None;
        }
        self.store
            .seal(&self.entry.node_run_id, &self.entry.attempt_id)
    }
}

impl Drop for HandoffAttempt {
    fn drop(&mut self) {
        if !self.sealed.load(Ordering::SeqCst) {
            self.store
                .revoke_attempt(&self.entry.node_run_id, &self.entry.attempt_id);
        }
    }
}

/// Renders the localized host-only handoff submission instruction.
fn render_handoff_instruction(locale: WorkflowRunLocale, token: &Uuid) -> String {
    match locale {
        WorkflowRunLocale::ZhCn => format!(
            "<workflow_handoff>\n在完成本步骤前，请调用宿主工具 {HANDOFF_TOOL} 提交节点交接说明，\
并原样传入本次 attemptToken：{token}\n\n四个字段都是必填且去空白后不能为空的字符串：\n\
- decisions：做了什么决定及为什么\n- verified：确认过什么（给出文件路径、URL、命令等证据指针）\n\
- deadEnds：试过但走不通的路（没有则明确写“无”）\n- assumptions：还没验证的假设（没有则明确写“无”）\n\n\
规范文本不超过 {HANDOFF_INLINE_MAX_CHARS} 字符时内联保存；超过时宿主会把完整内容落盘到运行数据区，\
变量只保留路径指针；超过 {HANDOFF_HARD_MAX_CHARS} 字符会被拒绝。同一尝试可多次提交，以最后一次合法提交为准。\
不要写入凭据、密钥或 token 等敏感信息。\n</workflow_handoff>"
        ),
        WorkflowRunLocale::EnUs => format!(
            "<workflow_handoff>\nBefore finishing this step, call the host tool {HANDOFF_TOOL} \
to submit the node handoff and pass this exact attemptToken unchanged: {token}\n\n\
All four fields are required non-empty strings after trimming:\n\
- decisions: what was decided and why\n- verified: what was confirmed (cite file paths, URLs, or commands)\n\
- deadEnds: approaches tried that did not work (write \"None\" when none)\n\
- assumptions: unverified assumptions (write \"None\" when none)\n\n\
Canonical text up to {HANDOFF_INLINE_MAX_CHARS} characters is stored inline; longer text is spilled by the host \
to a managed run data file and the variable keeps only a path pointer; text over {HANDOFF_HARD_MAX_CHARS} \
characters is rejected. Multiple legal calls in one attempt keep the last one. Do not include credentials, \
secrets, or tokens.\n</workflow_handoff>"
        ),
    }
}

/// One agent-CLI bucket of U1 handoff observations.
///
/// D7 keeps the samples in the local database and asks for a summary only when someone queries it;
/// no production entry point exists yet, so the aggregation stays test-facing until one is decided.
#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct U1Bucket {
    pub(crate) submitted: u64,
    pub(crate) missing: u64,
    pub(crate) unsupported: u64,
    pub(crate) excluded: u64,
}

#[cfg(test)]
impl U1Bucket {
    /// Compliance rate = submitted / (submitted + missing); unsupported/excluded stay separate.
    pub(crate) fn compliance_rate(&self) -> Option<f64> {
        let denominator = self.submitted + self.missing;
        (denominator > 0).then(|| self.submitted as f64 / denominator as f64)
    }
}

/// U1 observations grouped by the frozen `executor.agent_cli` bucket.
#[cfg(test)]
pub(crate) type U1Summary = std::collections::BTreeMap<String, U1Bucket>;

/// Sums per-attempt handoff records, idempotently by stable attempt id.
#[cfg(test)]
pub(crate) fn summarize_handoff_records(
    records: impl IntoIterator<Item = HandoffRecord>,
) -> U1Summary {
    let mut seen = std::collections::HashSet::new();
    let mut summary = U1Summary::new();
    for record in records {
        if !record.attempt_id.is_empty() && !seen.insert(record.attempt_id.clone()) {
            continue;
        }
        let bucket = summary.entry(record.agent_cli.clone()).or_default();
        if record.excluded_reason.is_some() {
            bucket.excluded += 1;
            continue;
        }
        match record.status {
            HandoffStatus::Submitted => bucket.submitted += 1,
            HandoffStatus::Missing => bucket.missing += 1,
            HandoffStatus::Unsupported => bucket.unsupported += 1,
        }
    }
    summary
}

/// Collects locally persisted U1 observations from run/node payloads without telemetry.
#[cfg(test)]
pub(crate) fn u1_summary(pool: &RepositoryPool) -> U1Summary {
    let payloads = SqliteWorkflowRunEngineRepository::new(pool.clone())
        .list_live_handoff_reference_payloads()
        .unwrap_or_default();
    let mut records = Vec::new();
    for payload in payloads {
        let Ok(value) = serde_json::from_str::<Value>(&payload) else {
            continue;
        };
        // Interactive payloads keep every typed turn's sample in order; `handoff` is the latest
        // view and would duplicate the final observation.
        let observations = value
            .get("handoffObservations")
            .and_then(Value::as_array)
            .cloned();
        if let Some(observations) = observations {
            for observation in observations {
                if let Ok(record) = serde_json::from_value::<HandoffRecord>(observation) {
                    records.push(record);
                }
            }
        } else if let Some(handoff) = value.get("handoff")
            && let Ok(record) = serde_json::from_value::<HandoffRecord>(handoff.clone())
        {
            records.push(record);
        }
    }
    summarize_handoff_records(records)
}

/// Deletes spilled handoff files that no live run's persisted payload references any more.
pub(crate) fn prune_orphaned_handoff_files(pool: &RepositoryPool, sessions_root: &Path) {
    let root = handoffs_root(sessions_root);
    let Some(referenced) = referenced_handoff_paths(pool) else {
        ora_logging::ora_warn!(
            "skipping handoff orphan cleanup because live references could not be read"
        );
        return;
    };
    prune_handoff_root(&root, Some(&referenced));
}

/// Deletes unreferenced spill files below `root`; `None` means references were unreadable and
/// the sweep must fail closed without deleting anything.
fn prune_handoff_root(root: &Path, referenced: Option<&[String]>) {
    let Some(referenced) = referenced else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut run_dirs = Vec::new();
    for run_entry in entries.flatten() {
        let run_path = run_entry.path();
        if !run_path.is_dir() {
            continue;
        }
        let mut node_dirs = Vec::new();
        let Ok(nodes) = std::fs::read_dir(&run_path) else {
            continue;
        };
        for node_entry in nodes.flatten() {
            let node_path = node_entry.path();
            if !node_path.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&node_path) else {
                continue;
            };
            let mut remaining = 0usize;
            for file in files.flatten() {
                let path = file.path();
                if !path.is_file() {
                    continue;
                }
                let path_display = path_text(&path);
                let is_referenced = referenced.iter().any(|candidate| {
                    candidate == &path_display || candidate.ends_with(&path_display)
                });
                if is_referenced {
                    remaining += 1;
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
            if remaining == 0 {
                let _ = std::fs::remove_dir(&node_path);
            } else {
                node_dirs.push(node_path);
            }
        }
        if node_dirs.is_empty() {
            let _ = std::fs::remove_dir(&run_path);
        } else {
            run_dirs.push(run_path);
        }
    }
}

/// Collects every path string referenced by live runs' node or run payloads.
///
/// Any database error or unparsable payload returns `None` so cleanup fails closed.
fn referenced_handoff_paths(pool: &RepositoryPool) -> Option<Vec<String>> {
    let payloads = SqliteWorkflowRunEngineRepository::new(pool.clone())
        .list_live_handoff_reference_payloads()
        .ok()?;
    collect_referenced_handoff_paths(payloads)
}

/// Extracts referenced spill paths from every payload; malformed JSON fails the whole sweep.
fn collect_referenced_handoff_paths(
    payloads: impl IntoIterator<Item = String>,
) -> Option<Vec<String>> {
    let mut references = Vec::new();
    for payload in payloads {
        if !collect_json_strings(&payload, &mut references) {
            return None;
        }
    }
    Some(references)
}

/// Collects every string anywhere in one JSON document that looks like a managed path.
fn collect_json_strings(raw: &str, out: &mut Vec<String>) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) if text.contains("node-handoffs") => {
                for line in text.lines() {
                    let line = line.trim();
                    if line.contains("node-handoffs") {
                        out.push(line.to_string());
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            Value::Object(map) => map.values().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    walk(&value, out);
    true
}

/// Removes one run's spilled handoff directory after the run is deleted.
pub(crate) fn cleanup_run_handoff_files(sessions_root: &Path, run_id: &str) {
    let _ = std::fs::remove_dir_all(handoffs_root(sessions_root).join(run_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::{HANDOFF_INLINE_MAX_CHARS, render_canonical_handoff};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tempfile::TempDir;

    fn body(
        token: Uuid,
        decisions: &str,
        verified: &str,
        dead_ends: &str,
        assumptions: &str,
    ) -> Value {
        json!({
            "attemptToken": token.to_string(),
            "decisions": decisions,
            "verified": verified,
            "deadEnds": dead_ends,
            "assumptions": assumptions,
        })
    }

    fn sections_with_total(target: usize, locale: WorkflowRunLocale) -> HandoffSections {
        let mut sections = HandoffSections {
            decisions: String::new(),
            verified: "v".to_string(),
            dead_ends: "无".to_string(),
            assumptions: "无".to_string(),
        };
        let base = handoff_char_count(&render_canonical_handoff(&sections, locale));
        assert!(base < target, "target too small: base {base}");
        sections.decisions = "x".repeat(target - base);
        assert_eq!(
            handoff_char_count(&render_canonical_handoff(&sections, locale)),
            target
        );
        sections
    }

    fn token_for(store: &HandoffStore, attempt_id: &str, locale: WorkflowRunLocale) -> Uuid {
        store.rotate(TokenEntry {
            node_run_id: "node-run-1".to_string(),
            attempt_id: attempt_id.to_string(),
            run_id: "run-1".to_string(),
            locale,
        })
    }

    fn store(temp: &TempDir) -> HandoffStore {
        HandoffStore::new(handoffs_root(temp.path()))
    }

    /// 1500 characters stay inline with no file; the sealed variable is the canonical text.
    #[test]
    fn inline_limit_is_stored_verbatim_without_a_file() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let token = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        let sections = sections_with_total(HANDOFF_INLINE_MAX_CHARS, WorkflowRunLocale::ZhCn);
        let accepted = store
            .accept(body(
                token,
                &sections.decisions,
                &sections.verified,
                &sections.dead_ends,
                &sections.assumptions,
            ))
            .unwrap();
        assert_eq!(accepted.storage, HandoffStorage::Inline);
        assert_eq!(accepted.path, None);
        let sealed = store.seal("node-run-1", "attempt-1").unwrap();
        assert_eq!(sealed.chars, HANDOFF_INLINE_MAX_CHARS);
        assert_eq!(
            sealed.variable_value,
            render_canonical_handoff(&sections, WorkflowRunLocale::ZhCn)
        );
        assert_eq!(sealed.spill_path, None);
        assert!(!handoffs_root(temp.path()).exists());
        let record = sealed.to_record("claude_code", 1, "attempt-1");
        assert_eq!(record.status, HandoffStatus::Submitted);
        assert_eq!(record.storage, Some(HandoffStorage::Inline));
        assert_eq!(record.sections, Some(sections));
        assert_eq!(
            record.variable_value(),
            Some(sealed.variable_value.as_str())
        );
    }

    /// 1501 characters spill to an absolute managed file and the variable keeps a short pointer.
    #[test]
    fn oversized_text_spills_to_an_independent_file_with_a_pointer() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let token = token_for(&store, "attempt-1", WorkflowRunLocale::EnUs);
        let sections = sections_with_total(HANDOFF_INLINE_MAX_CHARS + 1, WorkflowRunLocale::EnUs);
        let accepted = store
            .accept(body(
                token,
                &sections.decisions,
                &sections.verified,
                &sections.dead_ends,
                &sections.assumptions,
            ))
            .unwrap();
        assert_eq!(accepted.storage, HandoffStorage::Spilled);
        let path = accepted.path.clone().unwrap();
        assert!(path.is_absolute());
        assert!(path.starts_with(handoffs_root(temp.path())));
        let canonical = render_canonical_handoff(&sections, WorkflowRunLocale::EnUs);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), canonical);
        let sealed = store.seal("node-run-1", "attempt-1").unwrap();
        assert_eq!(sealed.chars, HANDOFF_INLINE_MAX_CHARS + 1);
        assert!(sealed.variable_value.contains(&path_text(&path)));
        assert!(handoff_char_count(&sealed.variable_value) <= HANDOFF_INLINE_MAX_CHARS);
        let record = sealed.to_record("claude_code", 1, "attempt-1");
        assert_eq!(record.storage, Some(HandoffStorage::Spilled));
        assert_eq!(
            record.spill_path.as_deref(),
            Some(path_text(&path).as_str())
        );
    }

    /// Exactly 10000 characters spills; 10001 is rejected without overwriting a legal submission.
    #[test]
    fn hard_limit_rejects_without_overwriting_the_previous_submission() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let token = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        let first = sections_with_total(HANDOFF_HARD_MAX_CHARS, WorkflowRunLocale::ZhCn);
        let accepted = store
            .accept(body(
                token,
                &first.decisions,
                &first.verified,
                &first.dead_ends,
                &first.assumptions,
            ))
            .unwrap();
        assert_eq!(accepted.storage, HandoffStorage::Spilled);
        let too_long = sections_with_total(HANDOFF_HARD_MAX_CHARS + 1, WorkflowRunLocale::ZhCn);
        assert_eq!(
            store.accept(body(
                token,
                &too_long.decisions,
                &too_long.verified,
                &too_long.dead_ends,
                &too_long.assumptions,
            )),
            Err(HandoffRejection::TooLong)
        );
        let sealed = store.seal("node-run-1", "attempt-1").unwrap();
        assert_eq!(sealed.chars, HANDOFF_HARD_MAX_CHARS);
    }

    /// A later inline submission wins and clears the spilled path; accepted spills write new files.
    #[test]
    fn later_submissions_replace_the_pending_view_and_spill_files_are_unique() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let token = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        let long = sections_with_total(HANDOFF_INLINE_MAX_CHARS + 10, WorkflowRunLocale::ZhCn);
        let first = store
            .accept(body(
                token,
                &long.decisions,
                &long.verified,
                &long.dead_ends,
                &long.assumptions,
            ))
            .unwrap()
            .path
            .unwrap();
        let second = store
            .accept(body(
                token,
                &long.decisions,
                &long.verified,
                &long.dead_ends,
                &long.assumptions,
            ))
            .unwrap()
            .path
            .unwrap();
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());
        store
            .accept(body(token, "决定", "已确认", "无", "无"))
            .unwrap();
        let sealed = store.seal("node-run-1", "attempt-1").unwrap();
        assert_eq!(sealed.storage, HandoffStorage::Inline);
        assert_eq!(sealed.spill_path, None);
        assert_eq!(
            sealed.variable_value,
            render_canonical_handoff(
                &HandoffSections {
                    decisions: "决定".into(),
                    verified: "已确认".into(),
                    dead_ends: "无".into(),
                    assumptions: "无".into(),
                },
                WorkflowRunLocale::ZhCn,
            )
        );
    }

    /// Resending rotates the token, clears pending submissions and rejects late old-token calls.
    #[test]
    fn token_rotation_clears_pending_and_rejects_stale_or_late_calls() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let first = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        store
            .accept(body(first, "决定", "已确认", "无", "无"))
            .unwrap();
        let second = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        assert_eq!(
            store.accept(body(first, "决定", "已确认", "无", "无")),
            Err(HandoffRejection::StaleAttempt)
        );
        assert!(store.seal("node-run-1", "attempt-1").is_none());
        let third = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        store
            .accept(body(third, "决定", "已确认", "无", "无"))
            .unwrap();
        assert!(store.seal("node-run-1", "attempt-1").is_some());
        assert_eq!(
            store.accept(body(third, "决定", "已确认", "无", "无")),
            Err(HandoffRejection::StaleAttempt)
        );
        assert_eq!(
            store.accept(body(second, "决定", "已确认", "无", "无")),
            Err(HandoffRejection::StaleAttempt)
        );

        let revoked = token_for(&store, "attempt-2", WorkflowRunLocale::ZhCn);
        store.revoke_node("node-run-1");
        assert_eq!(
            store.accept(body(revoked, "决定", "已确认", "无", "无")),
            Err(HandoffRejection::NotAwaiting)
        );
        let unknown = Uuid::new_v4();
        assert_eq!(
            store.accept(body(unknown, "决定", "已确认", "无", "无")),
            Err(HandoffRejection::UnknownToken)
        );
    }

    /// Illegal arguments never overwrite an accepted submission, and spill failures surface as errors.
    #[test]
    fn invalid_arguments_and_spill_failures_keep_the_accepted_submission() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let token = token_for(&store, "attempt-1", WorkflowRunLocale::ZhCn);
        store
            .accept(body(token, "决定", "已确认", "无", "无"))
            .unwrap();
        for invalid in [
            json!({"attemptToken": token.to_string(), "decisions": "a", "verified": "b", "deadEnds": "无"}),
            json!({"attemptToken": token.to_string(), "decisions": "a", "verified": "b", "deadEnds": "无", "assumptions": "无", "extra": 1}),
            body(token, "  ", "已确认", "无", "无"),
            body(token, "决定", "已确认", "\n", "无"),
        ] {
            assert!(matches!(
                store.accept(invalid),
                Err(HandoffRejection::InvalidArguments(_))
            ));
        }
        let sealed = store.seal("node-run-1", "attempt-1").unwrap();
        assert_eq!(
            sealed.sections,
            HandoffSections {
                decisions: "决定".into(),
                verified: "已确认".into(),
                dead_ends: "无".into(),
                assumptions: "无".into(),
            }
        );

        // A spill target whose parent cannot be created fails without producing a pending pointer.
        let blocked = temp.path().join("blocked-root");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let failing = HandoffStore::new(blocked);
        let token = token_for(&failing, "attempt-2", WorkflowRunLocale::ZhCn);
        let long = sections_with_total(HANDOFF_INLINE_MAX_CHARS + 1, WorkflowRunLocale::ZhCn);
        assert!(matches!(
            failing.accept(body(
                token,
                &long.decisions,
                &long.verified,
                &long.dead_ends,
                &long.assumptions,
            )),
            Err(HandoffRejection::SpillFailed(_))
        ));
        assert!(failing.seal("node-run-1", "attempt-2").is_none());
    }

    /// Attempt handles rotate per physical send and seal only the last legal submission.
    #[test]
    fn attempt_handle_rotates_on_each_send_and_seals_once() {
        let temp = TempDir::new().unwrap();
        let store = Arc::new(HandoffStore::new(handoffs_root(temp.path())));
        let attempt = store.begin("run-1", "node-run-1", "attempt-1", WorkflowRunLocale::EnUs);
        let instruction = attempt.instruction();
        let token_from = |instruction: &AttemptInstruction| -> Uuid {
            let ContentBlock::Text(text) = instruction() else {
                panic!("expected text instruction");
            };
            text.text
                .split_whitespace()
                .find_map(|word| {
                    Uuid::parse_str(word.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != '-'))
                        .ok()
                })
                .expect("instruction carries a token")
        };
        let first = token_from(&instruction);
        let second = token_from(&instruction);
        assert_ne!(first, second);
        assert_eq!(
            store.accept(body(first, "d", "v", "无", "无")),
            Err(HandoffRejection::StaleAttempt)
        );
        store.accept(body(second, "d", "v", "无", "无")).unwrap();
        let sealed = attempt.seal().expect("sealed submission");
        assert_eq!(
            sealed.variable_value,
            render_canonical_handoff(
                &HandoffSections {
                    decisions: "d".into(),
                    verified: "v".into(),
                    dead_ends: "无".into(),
                    assumptions: "无".into(),
                },
                WorkflowRunLocale::EnUs,
            )
        );
        assert!(attempt.seal().is_none());
        assert_eq!(
            store.accept(body(second, "d", "v", "无", "无")),
            Err(HandoffRejection::StaleAttempt)
        );
    }

    /// Auto success writes `{node}.handoff` in the completion transaction; failures keep the
    /// sealed observation on their payload without writing the variable.
    #[test]
    fn completion_writes_the_handoff_variable_and_failure_keeps_the_payload_record() {
        use crate::workflow::run::test_fixture::{AGENT_GRAPH, bootstrap, started_run};
        use ora_application::{
            NodeFailure, NodeFailureKind, WorkflowRunEngineRepository, WorkflowRunPayload,
            WorkflowRunRepository,
        };
        use ora_db::{SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(AGENT_GRAPH).unwrap();
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(6);
        config["handoff"] = json!(true);
        let (run_id, rows) = started_run(&temp, &pool, &graph.to_string());
        let agent = rows.iter().find(|row| row.node_id == "agent").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let record = json!({
            "status": "submitted",
            "agentCli": "claude_code",
            "attempt": 1,
            "attemptId": "attempt-1",
            "storage": "inline",
            "chars": 10,
            "sections": {
                "decisions": "决定", "verified": "确认", "deadEnds": "无", "assumptions": "无"
            },
            "variableValue": "canonical handoff"
        });
        repository
            .complete_node(
                &agent.id,
                Some("done".into()),
                None,
                Some("end_turn".into()),
                vec![],
                Some(&json!({ "handoff": record })),
                60,
            )
            .unwrap();
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        let payload: WorkflowRunPayload =
            serde_json::from_str(run.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload.variable_pool.values.get("agent.handoff"),
            Some(&json!("canonical handoff"))
        );
        let completed = repository.find_node_run_by_id(&agent.id).unwrap().unwrap();
        let completed_payload: serde_json::Value =
            serde_json::from_str(completed.payload.as_deref().unwrap()).unwrap();
        assert_eq!(completed_payload["handoff"]["status"], json!("submitted"));

        // A missing settlement records the observation and leaves the variable unset.
        let (temp2, pool2) = bootstrap();
        let (second_run, second_rows) = started_run(&temp2, &pool2, &graph.to_string());
        let second_agent = second_rows
            .iter()
            .find(|row| row.node_id == "agent")
            .unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool2.clone());
        let missing = json!({
            "status": "missing",
            "agentCli": "claude_code",
            "attempt": 1,
            "attemptId": "attempt-2"
        });
        repository
            .complete_node(
                &second_agent.id,
                Some("done".into()),
                None,
                Some("end_turn".into()),
                vec![],
                Some(&json!({ "handoff": missing })),
                60,
            )
            .unwrap();
        let run = SqliteWorkflowRunRepository::new(pool2.clone())
            .find_run(&second_run)
            .unwrap()
            .unwrap();
        let payload: WorkflowRunPayload =
            serde_json::from_str(run.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload.variable_pool.values.get("agent.handoff"), None);

        // A failed attempt keeps the sealed observation on the failed row and writes no variable.
        let (temp3, pool3) = bootstrap();
        let (third_run, third_rows) = started_run(&temp3, &pool3, &graph.to_string());
        let third_agent = third_rows
            .iter()
            .find(|row| row.node_id == "agent")
            .unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool3.clone());
        let mut failure = NodeFailure::new(NodeFailureKind::Session, "died");
        failure.handoff = serde_json::from_value(record).ok();
        let engine = ora_application::WorkflowRunEngine::new(
            repository.clone(),
            crate::workflow::run::test_fixture::NoopExecutor,
            crate::workflow::run::test_fixture::SeqGen::default(),
            crate::workflow::run::test_fixture::ClockAt(70),
        );
        engine
            .fail_node(&third_run, &third_agent.id, failure)
            .unwrap();
        let failed = repository
            .find_node_run_by_id(&third_agent.id)
            .unwrap()
            .unwrap();
        let failed_payload: serde_json::Value =
            serde_json::from_str(failed.payload.as_deref().unwrap()).unwrap();
        assert_eq!(failed_payload["handoff"]["status"], json!("submitted"));
        assert_eq!(
            failed_payload["error_detail"]["injects_previous_failure"],
            json!(true)
        );
        let run = SqliteWorkflowRunRepository::new(pool3.clone())
            .find_run(&third_run)
            .unwrap()
            .unwrap();
        let payload: WorkflowRunPayload =
            serde_json::from_str(run.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload.variable_pool.values.get("agent.handoff"), None);
    }

    /// Startup cleanup removes unreferenced spill files while keeping referenced ones.
    #[test]
    fn orphan_prune_removes_unreferenced_files_and_keeps_live_references() {
        use crate::workflow::run::test_fixture::{AGENT_GRAPH, bootstrap, started_run};
        use ora_application::WorkflowRunEngineRepository;
        use ora_db::SqliteWorkflowRunEngineRepository;
        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(AGENT_GRAPH).unwrap();
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(6);
        config["handoff"] = json!(true);
        let (_run_id, rows) = started_run(&temp, &pool, &graph.to_string());
        let agent = rows.iter().find(|row| row.node_id == "agent").unwrap();
        let sessions_root = temp.path().join("sessions");
        let kept = handoffs_root(&sessions_root)
            .join("run-1")
            .join("node-1")
            .join("kept.md");
        let orphan = handoffs_root(&sessions_root)
            .join("run-1")
            .join("node-1")
            .join("orphan.md");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "kept").unwrap();
        std::fs::write(&orphan, "orphan").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        repository
            .complete_node(
                &agent.id,
                Some("done".into()),
                None,
                Some("end_turn".into()),
                vec![],
                Some(&json!({
                    "handoff": {
                        "status": "submitted",
                        "agentCli": "claude_code",
                        "attempt": 1,
                        "attemptId": "attempt-1",
                        "storage": "spilled",
                        "chars": 2000,
                        "spillPath": path_text(&kept),
                        "variableValue": "pointer"
                    }
                })),
                60,
            )
            .unwrap();
        prune_orphaned_handoff_files(&pool, &sessions_root);
        assert!(kept.exists(), "referenced spill file must be kept");
        assert!(!orphan.exists(), "unreferenced spill file must be removed");
        cleanup_run_handoff_files(&sessions_root, "run-1");
        assert!(
            !kept.exists(),
            "deleting a run removes its handoff directory"
        );
    }

    /// U1 aggregates submitted/missing per agent_cli and keeps unsupported/excluded separate.
    #[test]
    fn u1_summary_buckets_by_agent_cli_and_excludes_non_samples() {
        let record =
            |agent_cli: &str, attempt_id: &str, status: HandoffStatus, excluded: Option<&str>| {
                let mut record = HandoffRecord::missing(agent_cli, 1, attempt_id);
                record.status = status;
                record.excluded_reason = excluded.map(str::to_string);
                record
            };
        let summary = summarize_handoff_records(vec![
            record("claude_code", "a1", HandoffStatus::Submitted, None),
            record("claude_code", "a2", HandoffStatus::Missing, None),
            record("claude_code", "a2", HandoffStatus::Missing, None),
            record("claude_code", "a3", HandoffStatus::Unsupported, None),
            record(
                "claude_code",
                "a4",
                HandoffStatus::Missing,
                Some("cancelled"),
            ),
            record("open_code", "b1", HandoffStatus::Submitted, None),
            record("plugin:acme/agent", "c1", HandoffStatus::Missing, None),
        ]);
        let claude = &summary["claude_code"];
        assert_eq!(
            (*claude).clone(),
            U1Bucket {
                submitted: 1,
                missing: 1,
                unsupported: 1,
                excluded: 1,
            }
        );
        assert_eq!(claude.compliance_rate(), Some(0.5));
        assert_eq!(summary["open_code"].compliance_rate(), Some(1.0));
        assert_eq!(summary["plugin:acme/agent"].compliance_rate(), Some(0.0));
    }

    /// Interactive payloads aggregate from the per-turn observation array without double counting.
    #[test]
    fn u1_summary_prefers_interactive_turn_observations() {
        let payload = json!({
            "handoff": {
                "status": "missing", "agentCli": "claude_code", "attempt": 2, "attemptId": "turn-2"
            },
            "handoffObservations": [
                {"status": "submitted", "agentCli": "claude_code", "attempt": 1, "attemptId": "turn-1", "storage": "inline", "chars": 500, "sections": {"decisions":"d","verified":"v","deadEnds":"无","assumptions":"无"}},
                {"status": "missing", "agentCli": "claude_code", "attempt": 2, "attemptId": "turn-2"}
            ]
        });
        let records = payload["handoffObservations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| serde_json::from_value::<HandoffRecord>(value.clone()).unwrap())
            .collect::<Vec<_>>();
        let summary = summarize_handoff_records(records);
        let bucket = &summary["claude_code"];
        assert_eq!((bucket.submitted, bucket.missing), (1, 1));
        assert_eq!(bucket.compliance_rate(), Some(0.5));
    }

    /// Reference extraction fails closed on malformed payloads and preserves files when skipped.
    #[test]
    fn orphan_cleanup_fails_closed_when_references_are_unreadable() {
        let valid = json!({"handoff": {"spillPath": "/data/node-handoffs/run-1/node-1/kept.md"}})
            .to_string();
        let refs = collect_referenced_handoff_paths(vec![valid]).unwrap();
        assert!(refs.contains(&"/data/node-handoffs/run-1/node-1/kept.md".to_string()));
        assert!(collect_referenced_handoff_paths(vec!["not-json".to_string()]).is_none());

        let temp = TempDir::new().unwrap();
        let root = handoffs_root(temp.path());
        let kept = root.join("run-1").join("node-1").join("kept.md");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "kept").unwrap();
        prune_handoff_root(&root, None);
        assert!(kept.exists(), "unreadable references must skip deletion");
        prune_handoff_root(&root, Some(&refs));
        assert!(
            !kept.exists(),
            "malformed-path fixture is unreferenced and pruned"
        );
    }

    /// Attempt numbering follows the last failed attempt's `attempt`; a first attempt is 1.
    #[test]
    fn attempt_number_follows_the_last_failed_attempt() {
        let failed = |payload: Option<&str>| {
            WorkflowNodeRun::new(
                ora_domain::WorkflowNodeRunId::new("nr-1"),
                ora_domain::WorkflowRunId::new("run-1"),
                ora_domain::WorkflowScopeId::new("root:run-1"),
                "agent",
                "agent",
                None,
                ora_domain::WorkflowNodeStatus::Failed,
                None,
                None,
                None,
                payload.map(str::to_string),
                Some(1),
                Some(2),
                ora_domain::AuditFields::new(1, 2, true),
            )
        };
        assert_eq!(attempt_number_after(None), 1);
        assert_eq!(attempt_number_after(Some(&failed(None))), 1);
        assert_eq!(
            attempt_number_after(Some(&failed(Some(r#"{"error_detail":{"attempt":3}}"#)))),
            4
        );
    }

    /// A human turn reads the number an earlier turn of the same attempt already persisted.
    #[test]
    fn recorded_attempt_number_reads_the_persisted_view_then_the_observations() {
        assert_eq!(recorded_attempt_number(None), None);
        assert_eq!(recorded_attempt_number(Some("{}")), None);
        assert_eq!(
            recorded_attempt_number(Some(r#"{"handoff":{"attempt":2}}"#)),
            Some(2)
        );
        assert_eq!(
            recorded_attempt_number(Some(
                r#"{"handoffObservations":[{"attempt":1},{"attempt":3}]}"#
            )),
            Some(3)
        );
    }
}
