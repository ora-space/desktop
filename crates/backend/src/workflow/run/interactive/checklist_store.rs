//! Per-attempt runtime checklist tokens, pending declarations and host-only instructions.
//!
//! Each physical send rotates its checklist-only token and clears any unsealed declaration for
//! that attempt. The park site seals the last legal declaration atomically with the turn settle;
//! cancellation and resend classify late calls with the same stable reasons as other host tools.

use super::checklist::{
    CHECKLIST_TOOL, ChecklistItem, ChecklistState, ChecklistView, canonicalize_items,
    parse_checklist,
};
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_agent_runtime::AttemptInstruction;
use ora_contracts::WorkflowRunLocale;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

/// Keeps late-call classification bounded in a long-running desktop process.
const MAX_REVOKED_TOKENS: usize = 4096;

/// Why a runtime checklist declaration was rejected; the message is stable for MCP errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChecklistRejection {
    UnknownToken,
    StaleAttempt,
    NotAwaiting,
    InvalidArguments(String),
    DuplicatePath(String),
}

impl ChecklistRejection {
    /// Returns the stable reason reported to the Agent.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::UnknownToken => "unknown attempt token".to_string(),
            Self::StaleAttempt => "stale_attempt".to_string(),
            Self::NotAwaiting => "not_awaiting".to_string(),
            Self::InvalidArguments(detail) => format!("invalid checklist arguments: {detail}"),
            Self::DuplicatePath(path) => format!("duplicate path {path}"),
        }
    }
}

/// Result returned to the Agent on one accepted declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChecklistAccepted {
    pub(crate) declaration_id: String,
}

/// The last legal declaration of one attempt, durable only when the attempt seals at park.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingDeclaration {
    pub(crate) declaration_id: String,
    pub(crate) items: Vec<ChecklistItem>,
}

/// Distinguishes an omitted `mustChange` from an explicit `null` so null is rejected.
fn present_bool<'de, D>(deserializer: D) -> Result<Option<Option<bool>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<bool>::deserialize(deserializer).map(Some)
}

/// Distinguishes an omitted description from an explicit non-string or null value.
fn present_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawChecklistItem {
    #[serde(default)]
    path: Option<Value>,
    #[serde(default, deserialize_with = "present_bool")]
    must_change: Option<Option<bool>>,
    #[serde(default, deserialize_with = "present_string")]
    description: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeclareArguments {
    #[serde(default)]
    attempt_token: Option<String>,
    #[serde(default)]
    items: Option<Vec<RawChecklistItem>>,
}

/// Converts validated wire items into canonical model items, rejecting any partial acceptance.
fn parse_declaration(arguments: Value) -> Result<(String, Vec<ChecklistItem>), ChecklistRejection> {
    let raw: DeclareArguments = serde_json::from_value(arguments)
        .map_err(|error| ChecklistRejection::InvalidArguments(error.to_string()))?;
    let token = raw
        .attempt_token
        .ok_or_else(|| ChecklistRejection::InvalidArguments("attemptToken is required".into()))?;
    let raw_items = raw
        .items
        .ok_or_else(|| ChecklistRejection::InvalidArguments("items is required".into()))?;
    let mut items = Vec::with_capacity(raw_items.len());
    for (index, raw_item) in raw_items.into_iter().enumerate() {
        let path = match raw_item.path {
            Some(Value::String(path)) => path,
            Some(_) => {
                return Err(ChecklistRejection::InvalidArguments(format!(
                    "items[{index}].path must be a string"
                )));
            }
            None => {
                return Err(ChecklistRejection::InvalidArguments(format!(
                    "items[{index}].path is required"
                )));
            }
        };
        let must_change = match raw_item.must_change {
            None => false,
            Some(Some(value)) => value,
            Some(None) => {
                return Err(ChecklistRejection::InvalidArguments(format!(
                    "items[{index}].mustChange must be a boolean"
                )));
            }
        };
        let description = match raw_item.description {
            None => None,
            Some(Some(value)) => Some(value),
            Some(None) => {
                return Err(ChecklistRejection::InvalidArguments(format!(
                    "items[{index}].description must be a string"
                )));
            }
        };
        items.push(ChecklistItem {
            path,
            must_change,
            description,
        });
    }
    let items = canonicalize_items(items).map_err(|detail| {
        if let Some(path) = detail.strip_prefix("duplicate path ") {
            ChecklistRejection::DuplicatePath(path.to_string())
        } else {
            ChecklistRejection::InvalidArguments(detail)
        }
    })?;
    Ok((token, items))
}

#[derive(Clone)]
struct TokenEntry {
    node_run_id: String,
    attempt_id: String,
}

#[derive(Clone, Copy)]
enum RevokedReason {
    StaleAttempt,
    NotAwaiting,
}

impl RevokedReason {
    fn rejection(self) -> ChecklistRejection {
        match self {
            Self::StaleAttempt => ChecklistRejection::StaleAttempt,
            Self::NotAwaiting => ChecklistRejection::NotAwaiting,
        }
    }
}

#[derive(Default)]
struct ChecklistStoreState {
    tokens: HashMap<String, TokenEntry>,
    pending: HashMap<(String, String), PendingDeclaration>,
    revoked: HashMap<String, RevokedReason>,
}

/// Per-backend store for checklist attempt tokens and pending declarations.
#[derive(Default)]
pub(crate) struct ChecklistStore {
    state: Mutex<ChecklistStoreState>,
}

impl ChecklistStore {
    /// Rotates one attempt's physical-send token and clears its unsealed pending declaration.
    fn rotate(&self, entry: TokenEntry) -> String {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<String> = state
            .tokens
            .iter()
            .filter(|(_, existing)| {
                existing.node_run_id == entry.node_run_id && existing.attempt_id == entry.attempt_id
            })
            .map(|(token, _)| token.clone())
            .collect();
        state.tokens.retain(|_, existing| {
            !(existing.node_run_id == entry.node_run_id && existing.attempt_id == entry.attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state
            .pending
            .remove(&(entry.node_run_id.clone(), entry.attempt_id.clone()));
        let token = Uuid::new_v4().to_string();
        state.tokens.insert(token.clone(), entry);
        token
    }

    /// Records why revoked tokens can no longer be accepted, keeping the map bounded.
    fn mark_revoked(state: &mut ChecklistStoreState, tokens: Vec<String>, reason: RevokedReason) {
        if state.revoked.len() + tokens.len() > MAX_REVOKED_TOKENS {
            state.revoked.clear();
        }
        for token in tokens {
            state.revoked.insert(token, reason);
        }
    }

    /// Drops one attempt's token and pending declaration, classifying late calls as stale.
    pub(crate) fn revoke_attempt(&self, node_run_id: &str, attempt_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<String> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
            .map(|(token, _)| token.clone())
            .collect();
        state.tokens.retain(|_, entry| {
            !(entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state
            .pending
            .remove(&(node_run_id.to_string(), attempt_id.to_string()));
    }

    /// Drops every token and pending declaration for a node that left Pending/Running.
    pub(crate) fn revoke_node(&self, node_run_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let revoked: Vec<String> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id)
            .map(|(token, _)| token.clone())
            .collect();
        state
            .tokens
            .retain(|_, entry| entry.node_run_id != node_run_id);
        Self::mark_revoked(&mut state, revoked, RevokedReason::NotAwaiting);
        state.pending.retain(|(node, _), _| node != node_run_id);
    }

    /// Accepts one tool call, keeping the previous legal declaration on any rejection.
    pub(crate) fn accept(&self, arguments: Value) -> Result<ChecklistAccepted, ChecklistRejection> {
        let (token, items) = parse_declaration(arguments)?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = state.tokens.get(&token).cloned() else {
            let reason = state
                .revoked
                .get(&token)
                .copied()
                .map(RevokedReason::rejection)
                .unwrap_or(ChecklistRejection::UnknownToken);
            return Err(reason);
        };
        let key = (entry.node_run_id.clone(), entry.attempt_id);
        if let Some(existing) = state.pending.get_mut(&key)
            && existing.items == items
        {
            return Ok(ChecklistAccepted {
                declaration_id: existing.declaration_id.clone(),
            });
        }
        let declaration_id = Uuid::new_v4().to_string();
        state.pending.insert(
            key,
            PendingDeclaration {
                declaration_id: declaration_id.clone(),
                items,
            },
        );
        Ok(ChecklistAccepted { declaration_id })
    }

    /// Atomically seals the last accepted declaration of one attempt and revokes its token.
    pub(crate) fn seal(&self, node_run_id: &str, attempt_id: &str) -> Option<PendingDeclaration> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<String> = state
            .tokens
            .iter()
            .filter(|(_, entry)| entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
            .map(|(token, _)| token.clone())
            .collect();
        state.tokens.retain(|_, entry| {
            !(entry.node_run_id == node_run_id && entry.attempt_id == attempt_id)
        });
        Self::mark_revoked(&mut state, stale, RevokedReason::StaleAttempt);
        state
            .pending
            .remove(&(node_run_id.to_string(), attempt_id.to_string()))
    }
}

/// A compact description of the sealed checklist attached to the host-only instruction.
fn render_current_summary(view: &ChecklistView) -> String {
    match view.state {
        ChecklistState::Missing => "missing (no valid sealed revision)".to_string(),
        ChecklistState::Invalid => {
            "invalid (fail-closed; a new declaration replaces it at revision 1)".to_string()
        }
        ChecklistState::Unconfirmed | ChecklistState::Confirmed => {
            let Some(current) = view.current.as_ref() else {
                return "missing".to_string();
            };
            let items = current
                .items
                .iter()
                .map(|item| {
                    let flag = if item.must_change {
                        " mustChange=true"
                    } else {
                        ""
                    };
                    format!("{}{flag}", item.path)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let confirmation = if view.state == ChecklistState::Confirmed {
                format!(
                    "confirmed (revision {}, human)",
                    view.confirmation
                        .as_ref()
                        .map_or(current.revision, |c| c.revision)
                )
            } else {
                "unconfirmed (including any stale confirmation)".to_string()
            };
            format!(
                "revision {}, digest {}, items [{}]; confirmation: {confirmation}",
                current.revision, current.digest, items
            )
        }
    }
}

/// Renders the localized host-only runtime checklist declaration instruction.
fn render_checklist_instruction(locale: WorkflowRunLocale, token: &str, summary: &str) -> String {
    match locale {
        WorkflowRunLocale::ZhCn => format!(
            "<workflow_checklist>\n本节点启用了运行时交付物清单。请调用宿主工具 {CHECKLIST_TOOL} 声明或修订清单，\
并原样传入本次 attemptToken： {token}\n\
当前已封存清单：{summary}\n\
- 首轮即应声明；后续只有在交付物需要变化时才修订，没有变化就不要重复声明。\n\
- items 为 1–32 个对象 {{path, mustChange?, description?}}：path 唯一、不超过 512 UTF-8 字节、\
至少一个带字面量字符的路径段；mustChange 缺省为 false，不能为 null；description 去首尾空白后 1–200 个纯文本 Unicode 标量。\
未知字段、空 items、重复 path 或超限会使整次声明被拒绝，且不会覆盖此前合法声明。\n\
- 同一尝试内以最后一次合法调用为准；上一轮因停止、超时、失败或重发被丢弃的声明未生效。\
声明只记录本尝试的意图，不代表完成信号，也不会完成节点；不要写入凭据、密钥或 token。\n\
</workflow_checklist>"
        ),
        WorkflowRunLocale::EnUs => format!(
            "<workflow_checklist>\nThis node uses the runtime deliverable checklist. Call the host tool {CHECKLIST_TOOL} \
to declare or revise the checklist and pass this exact attemptToken unchanged: {token}\n\
Current sealed checklist: {summary}\n\
- Declare on the first turn; later only revise when deliverables change, and do not redeclare when unchanged.\n\
- items are 1-32 objects {{path, mustChange?, description?}}: path is unique, at most 512 UTF-8 bytes, \
and includes at least one segment with a literal character; mustChange defaults to false and cannot be null; \
description trims to 1-200 printable Unicode scalars. Unknown fields, empty items, duplicate paths or limit \
violations reject the whole declaration without replacing the previous legal declaration.\n\
- The last legal call in one attempt wins; declarations discarded by a stopped, timed-out, failed or resent \
attempt did not take effect. A declaration is not a completion signal and never completes the node; do not \
include credentials, secrets or tokens.\n\
</workflow_checklist>"
        ),
    }
}

/// One live checklist attempt handle; dropping without sealing revokes its token as stale.
pub(crate) struct ChecklistAttempt {
    store: Arc<ChecklistStore>,
    entry: TokenEntry,
    locale: WorkflowRunLocale,
    summary: String,
}

impl ChecklistAttempt {
    /// Registers one attempt and snapshots the sealed checklist state for its instructions.
    pub(crate) fn begin(
        store: Arc<ChecklistStore>,
        node_run_id: &str,
        attempt_id: &str,
        locale: WorkflowRunLocale,
        payload: Option<&str>,
    ) -> Self {
        let summary = render_current_summary(&parse_checklist(payload));
        Self {
            store,
            entry: TokenEntry {
                node_run_id: node_run_id.to_string(),
                attempt_id: attempt_id.to_string(),
            },
            locale,
            summary,
        }
    }

    /// Builds the host-only checklist instruction for each physical send, rotating its token.
    pub(crate) fn instruction(&self) -> AttemptInstruction {
        let store = self.store.clone();
        let entry = self.entry.clone();
        let locale = self.locale;
        let summary = self.summary.clone();
        Box::new(move || {
            let token = store.rotate(entry.clone());
            ContentBlock::Text(TextContent::new(render_checklist_instruction(
                locale, &token, &summary,
            )))
        })
    }

    /// Seals the last accepted declaration for this attempt, revoking its token.
    pub(crate) fn seal(&self) -> Option<PendingDeclaration> {
        self.store
            .seal(&self.entry.node_run_id, &self.entry.attempt_id)
    }
}

impl Drop for ChecklistAttempt {
    fn drop(&mut self) {
        self.store
            .revoke_attempt(&self.entry.node_run_id, &self.entry.attempt_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn valid_item(path: &str) -> Value {
        json!({ "path": path, "mustChange": true })
    }

    /// Delivers one instruction and extracts the capability as an Agent would.
    fn send(instruction: &AttemptInstruction) -> String {
        let ContentBlock::Text(content) = instruction() else {
            panic!("expected text");
        };
        content
            .text
            .split_whitespace()
            .find_map(|word| Uuid::parse_str(word).ok())
            .expect("token in instruction")
            .to_string()
    }

    #[test]
    fn accepts_last_legal_declaration_idempotently_and_keeps_it_on_invalid_arguments() {
        let store = Arc::new(ChecklistStore::default());
        let attempt = ChecklistAttempt::begin(
            store.clone(),
            "node",
            "attempt",
            WorkflowRunLocale::EnUs,
            None,
        );
        let token = send(&attempt.instruction());
        let first = store
            .accept(json!({ "attemptToken": token, "items": [valid_item("reports/a.md")] }))
            .unwrap();
        let duplicate = store
            .accept(json!({ "attemptToken": token, "items": [valid_item("reports/a.md")] }))
            .unwrap();
        assert_eq!(first, duplicate);

        let error = store
            .accept(json!({
                "attemptToken": token,
                "items": [valid_item("reports/b.md")],
                "extra": true
            }))
            .unwrap_err();
        assert!(error.message().starts_with("invalid checklist arguments:"));
        let error = store
            .accept(json!({
                "attemptToken": token,
                "items": [valid_item("a.md"), valid_item("a.md")]
            }))
            .unwrap_err();
        assert_eq!(error.message(), "duplicate path a.md");
        let error = store
            .accept(json!({
                "attemptToken": token,
                "items": [{ "path": "a.md", "mustChange": null }]
            }))
            .unwrap_err();
        assert!(error.message().contains("mustChange must be a boolean"));

        let sealed = attempt.seal().expect("sealed");
        assert_eq!(sealed.declaration_id, first.declaration_id);
        assert_eq!(sealed.items.len(), 1);
        assert_eq!(
            store
                .accept(json!({ "attemptToken": token, "items": [valid_item("reports/a.md")] }))
                .unwrap_err(),
            ChecklistRejection::StaleAttempt
        );
    }

    #[test]
    fn rotating_instruction_revokes_the_previous_token_and_pending_declaration() {
        let store = Arc::new(ChecklistStore::default());
        let attempt = ChecklistAttempt::begin(
            store.clone(),
            "node",
            "attempt",
            WorkflowRunLocale::ZhCn,
            None,
        );
        let instruction = attempt.instruction();
        let old = send(&instruction);
        store
            .accept(json!({ "attemptToken": old, "items": [valid_item("a.md")] }))
            .unwrap();
        let new = send(&instruction);
        assert_ne!(old, new);
        assert_eq!(
            store
                .accept(json!({ "attemptToken": old, "items": [valid_item("a.md")] }))
                .unwrap_err(),
            ChecklistRejection::StaleAttempt
        );
        attempt.seal();
        assert_eq!(
            store
                .accept(json!({ "attemptToken": new, "items": [valid_item("a.md")] }))
                .unwrap_err(),
            ChecklistRejection::StaleAttempt
        );
        let missing = store
            .accept(json!({ "attemptToken": "missing", "items": [valid_item("a.md")] }))
            .unwrap_err();
        assert_eq!(missing, ChecklistRejection::UnknownToken);
    }

    #[test]
    fn instruction_carries_the_sealed_checklist_and_confirmation_state() {
        use super::super::super::completion_snapshot::TurnKey;
        use super::super::checklist::{
            ChecklistCurrent, checklist_digest, checklist_payload_replacement,
        };
        let items = vec![ChecklistItem {
            path: "reports/final.md".to_string(),
            must_change: true,
            description: None,
        }];
        let current = ChecklistCurrent {
            revision: 2,
            declaration_id: "d".into(),
            attempt_id: "a".into(),
            turn_key: TurnKey {
                user_seq: 1,
                ended_seq: 2,
            },
            declared_at: 1,
            digest: checklist_digest(&items),
            items,
        };
        let payload = checklist_payload_replacement(&current, None, None).to_string();
        let store = Arc::new(ChecklistStore::default());
        let attempt = ChecklistAttempt::begin(
            store,
            "node",
            "attempt",
            WorkflowRunLocale::EnUs,
            Some(&payload),
        );
        let ContentBlock::Text(content) = attempt.instruction()() else {
            panic!("expected text");
        };
        assert!(content.text.contains("revision 2"));
        assert!(content.text.contains("reports/final.md"));
        assert!(content.text.contains("unconfirmed"));
        assert!(content.text.contains("do not redeclare when unchanged"));
    }
}
