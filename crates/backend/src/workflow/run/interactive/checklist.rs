//! Runtime deliverable checklist payload shape, validation, canonicalization and status boundaries.
//!
//! The checklist is node-run level state stored beside the per-turn completion snapshot under the
//! top-level payload key `deliverableChecklist`. Parsing here is intentionally strict and
//! fail-closed: malformed data is never coerced into a confirmed checklist.

use super::super::completion_snapshot::TurnKey;
use ora_application::AgentCompletion;
use ora_utils::hash::sha256_hex;
use ora_utils::path::RelativeGlob;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Tool name exposed on the isolated checklist endpoint.
pub(crate) const CHECKLIST_TOOL: &str = "ora_declare_workflow_checklist";
/// Top-level node-run payload key holding the authoritative checklist state.
pub(crate) const DELIVERABLE_CHECKLIST_KEY: &str = "deliverableChecklist";
/// Maximum number of checklist items one declaration may contain.
pub(crate) const MAX_CHECKLIST_ITEMS: usize = 32;
/// Maximum UTF-8 byte length of one declared checklist path or glob.
pub(crate) const MAX_CHECKLIST_PATH_BYTES: usize = 512;
/// Maximum Unicode scalar count of one trimmed item description.
pub(crate) const MAX_CHECKLIST_DESCRIPTION_CHARS: usize = 200;
/// Maximum deduplicated matching files across the whole checklist observation.
pub(crate) const MAX_CHECKLIST_MATCHED_FILES: usize = 4096;

/// One normalized checklist item. `path` is unique and is its stable identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChecklistItem {
    pub path: String,
    pub must_change: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The sealed current checklist revision with its declaration provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChecklistCurrent {
    pub revision: u32,
    pub declaration_id: String,
    pub attempt_id: String,
    pub turn_key: TurnKey,
    pub declared_at: i64,
    pub digest: String,
    pub items: Vec<ChecklistItem>,
}

/// The most recent human confirmation, including the confirmed items snapshot for display diffs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChecklistConfirmation {
    pub revision: u32,
    pub digest: String,
    pub by: String,
    pub at: i64,
    pub items: Vec<ChecklistItem>,
}

/// The most recent park observation of paths whose `mustChange` could not be judged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChecklistObservation {
    pub revision: u32,
    pub turn_key: TurnKey,
    pub undecidable_paths: Vec<String>,
}

/// Wire shape of the top-level payload object used for strict decoding.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireChecklist {
    #[serde(default)]
    current: Option<Value>,
    #[serde(default)]
    confirmation: Option<Value>,
    #[serde(default)]
    observation: Option<Value>,
}

/// Projection state boundary shared by the completion gate and read projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChecklistState {
    Missing,
    Invalid,
    Unconfirmed,
    Confirmed,
}

/// Strictly parsed checklist facts for one node-run payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChecklistView {
    pub state: ChecklistState,
    pub current: Option<ChecklistCurrent>,
    pub confirmation: Option<ChecklistConfirmation>,
    pub observation: Option<ChecklistObservation>,
}

impl ChecklistView {
    /// Returns the valid current revision when the checklist is either unconfirmed or confirmed.
    pub(crate) fn valid_current(&self) -> Option<&ChecklistCurrent> {
        match self.state {
            ChecklistState::Unconfirmed | ChecklistState::Confirmed => self.current.as_ref(),
            ChecklistState::Missing | ChecklistState::Invalid => None,
        }
    }
}

/// Returns the wall-clock epoch millisecond timestamp for a durable checklist fact.
pub(crate) fn now_epoch_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Returns whether the frozen node opted into the runtime deliverable checklist.
pub(crate) fn checklist_enabled(completion: Option<&AgentCompletion>) -> bool {
    completion.is_some_and(|completion| completion.checklist)
}

/// Parses and validates the persisted checklist, applying the fixed fail-closed state boundaries.
pub(crate) fn parse_checklist(payload: Option<&str>) -> ChecklistView {
    let missing = ChecklistView {
        state: ChecklistState::Missing,
        current: None,
        confirmation: None,
        observation: None,
    };
    let Some(payload) = payload.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
        return missing;
    };
    let Some(value) = payload.get(DELIVERABLE_CHECKLIST_KEY) else {
        return missing;
    };
    if value.is_null() {
        return missing;
    }
    let invalid = || ChecklistView {
        state: ChecklistState::Invalid,
        current: None,
        confirmation: None,
        observation: None,
    };
    let Ok(wire) = serde_json::from_value::<WireChecklist>(value.clone()) else {
        return invalid();
    };
    let Some(current_value) = wire.current else {
        return missing;
    };
    if current_value.is_null() {
        return missing;
    }
    let Ok(current) = serde_json::from_value::<ChecklistCurrent>(current_value) else {
        return invalid();
    };
    let Some(current) = validate_current(current) else {
        return invalid();
    };
    let observation = wire
        .observation
        .and_then(|value| serde_json::from_value::<ChecklistObservation>(value).ok());
    let confirmation = wire
        .confirmation
        .and_then(|value| serde_json::from_value::<ChecklistConfirmation>(value).ok())
        .and_then(validate_confirmation_structure);
    let state = if confirmation
        .as_ref()
        .is_some_and(|confirmation| confirmation_matches(confirmation, &current))
    {
        ChecklistState::Confirmed
    } else {
        ChecklistState::Unconfirmed
    };
    ChecklistView {
        state,
        current: Some(current),
        confirmation,
        observation,
    }
}

/// Validates a sealed current revision, including its canonical items and digest.
fn validate_current(mut current: ChecklistCurrent) -> Option<ChecklistCurrent> {
    if current.revision == 0
        || current.declaration_id.is_empty()
        || current.attempt_id.is_empty()
        || current.digest.is_empty()
    {
        return None;
    }
    let canonical = canonicalize_items(current.items.clone()).ok()?;
    if canonical != current.items {
        return None;
    }
    if checklist_digest(&canonical) != current.digest {
        return None;
    }
    current.items = canonical;
    Some(current)
}

/// Validates a confirmation's own structure and digest, retaining stale revisions for display.
fn validate_confirmation_structure(
    mut confirmation: ChecklistConfirmation,
) -> Option<ChecklistConfirmation> {
    if confirmation.by != "human" || confirmation.revision == 0 {
        return None;
    }
    let canonical = canonicalize_items(confirmation.items.clone()).ok()?;
    if canonical != confirmation.items || checklist_digest(&canonical) != confirmation.digest {
        return None;
    }
    confirmation.items = canonical;
    Some(confirmation)
}

/// Reports whether a structurally valid confirmation effectively confirms the current revision.
fn confirmation_matches(confirmation: &ChecklistConfirmation, current: &ChecklistCurrent) -> bool {
    confirmation.revision == current.revision
        && confirmation.digest == current.digest
        && confirmation.items == current.items
}

/// Computes the SHA-256 digest over canonical JSON items.
pub(crate) fn checklist_digest(items: &[ChecklistItem]) -> String {
    let bytes = serde_json::to_vec(items).unwrap_or_default();
    format!("sha256:{}", sha256_hex(&bytes))
}

/// Validates and normalizes one declaration's items: trims descriptions, defaults `mustChange`
/// and sorts by the unique `path`.
pub(crate) fn canonicalize_items(
    mut items: Vec<ChecklistItem>,
) -> Result<Vec<ChecklistItem>, String> {
    if items.is_empty() || items.len() > MAX_CHECKLIST_ITEMS {
        return Err(format!(
            "items must contain between 1 and {MAX_CHECKLIST_ITEMS} entries"
        ));
    }
    let mut seen = HashSet::new();
    for item in &mut items {
        validate_item_path(&item.path)?;
        if !seen.insert(item.path.clone()) {
            return Err(format!("duplicate path {}", item.path));
        }
        if let Some(description) = item.description.take() {
            let trimmed = description.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > MAX_CHECKLIST_DESCRIPTION_CHARS
                || trimmed.chars().any(char::is_control)
            {
                return Err(format!(
                    "description for {} must contain 1 to {MAX_CHECKLIST_DESCRIPTION_CHARS} printable Unicode scalars",
                    item.path
                ));
            }
            item.description = Some(trimmed.to_string());
        }
    }
    items.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(items)
}

/// Validates one checklist path or glob, including the runtime-only literal-segment rule.
pub(crate) fn validate_item_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("path must not be empty".to_string());
    }
    if path.len() > MAX_CHECKLIST_PATH_BYTES {
        return Err(format!(
            "path must not exceed {MAX_CHECKLIST_PATH_BYTES} UTF-8 bytes"
        ));
    }
    RelativeGlob::parse(path).map_err(|error| format!("invalid path {path:?}: {error}"))?;
    if !path
        .split('/')
        .any(|segment| segment.chars().any(|c| c != '*' && c != '?'))
    {
        return Err(format!(
            "path {path:?} must include at least one segment with a literal character"
        ));
    }
    Ok(())
}

/// Serializes the complete top-level checklist object for a sealed or confirmed state.
///
/// The repository writes this key by removing the old `deliverableChecklist` value before
/// `json_set`, so stale unknown fields can never survive a recursive JSON merge patch.
pub(crate) fn checklist_payload_replacement(
    current: &ChecklistCurrent,
    confirmation: Option<&ChecklistConfirmation>,
    observation: Option<&ChecklistObservation>,
) -> Value {
    json!({
        DELIVERABLE_CHECKLIST_KEY: {
            "current": current,
            "confirmation": confirmation,
            "observation": observation,
        }
    })
}

/// Builds the item snapshot stored on a confirmation from the current revision.
pub(crate) fn confirmation_snapshot(current: &ChecklistCurrent, at: i64) -> ChecklistConfirmation {
    ChecklistConfirmation {
        revision: current.revision,
        digest: current.digest.clone(),
        by: "human".to_string(),
        at,
        items: current.items.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn item(path: &str, must_change: bool, description: Option<&str>) -> ChecklistItem {
        ChecklistItem {
            path: path.to_string(),
            must_change,
            description: description.map(str::to_string),
        }
    }

    fn current(items: Vec<ChecklistItem>) -> ChecklistCurrent {
        let digest = checklist_digest(&items);
        ChecklistCurrent {
            revision: 1,
            declaration_id: "declaration".to_string(),
            attempt_id: "attempt".to_string(),
            turn_key: TurnKey {
                user_seq: 1,
                ended_seq: 2,
            },
            declared_at: 10,
            digest,
            items,
        }
    }

    #[test]
    fn canonicalizes_by_path_trims_descriptions_and_digests_description_content() {
        let items = canonicalize_items(vec![
            item("reports/b.md", false, Some("  b  ")),
            item("reports/a.md", true, None),
        ])
        .unwrap();
        assert_eq!(
            items,
            vec![
                item("reports/a.md", true, None),
                item("reports/b.md", false, Some("b"))
            ]
        );
        let reordered = canonicalize_items(vec![
            item("reports/a.md", true, None),
            item("reports/b.md", false, Some("b")),
        ])
        .unwrap();
        assert_eq!(checklist_digest(&items), checklist_digest(&reordered));
        let changed = canonicalize_items(vec![
            item("reports/a.md", true, None),
            item("reports/b.md", false, Some("B")),
        ])
        .unwrap();
        assert_ne!(checklist_digest(&items), checklist_digest(&changed));
    }

    #[test]
    fn rejects_duplicates_missing_literals_and_invalid_descriptions() {
        for items in [
            vec![],
            vec![item("a.md", false, None), item("a.md", true, None)],
            vec![item("**", false, None)],
            vec![item("*", false, None)],
            vec![item("**/*", false, None)],
            vec![item("a.md", false, Some("   "))],
            vec![item("a.md", false, Some("bad\nline"))],
            vec![item("a.md", false, Some(&"x".repeat(201)))],
        ] {
            assert!(canonicalize_items(items).is_err());
        }
        let error = canonicalize_items(vec![item("**", false, None)]).unwrap_err();
        assert!(error.contains("literal"));
    }

    #[test]
    fn parses_all_state_boundaries_and_recovers_corrupt_confirmation_as_unconfirmed() {
        let payload =
            |value: Value| serde_json::json!({ DELIVERABLE_CHECKLIST_KEY: value }).to_string();
        assert_eq!(parse_checklist(None).state, ChecklistState::Missing);
        assert_eq!(parse_checklist(Some("{}")).state, ChecklistState::Missing);
        assert_eq!(parse_checklist(Some("{bad")).state, ChecklistState::Missing);
        assert_eq!(
            parse_checklist(Some(&payload(json!({})))).state,
            ChecklistState::Missing
        );
        assert_eq!(
            parse_checklist(Some(&payload(json!({"current": {"path": "x"}})))).state,
            ChecklistState::Invalid
        );

        let valid = current(vec![item("reports/final.md", true, Some("report"))]);
        let replacement = checklist_payload_replacement(&valid, None, None);
        let missing_confirmation = parse_checklist(Some(&replacement.to_string()));
        assert_eq!(missing_confirmation.state, ChecklistState::Unconfirmed);
        assert_eq!(missing_confirmation.valid_current(), Some(&valid));

        let mut corrupt = replacement.clone();
        corrupt[DELIVERABLE_CHECKLIST_KEY]["confirmation"] = json!({
            "revision": 1, "digest": valid.digest, "by": "human", "at": 5,
            "items": [{ "path": "reports/final.md", "mustChange": true, "description": "different" }]
        });
        let view = parse_checklist(Some(&corrupt.to_string()));
        assert_eq!(view.state, ChecklistState::Unconfirmed);
        assert!(view.confirmation.is_none());

        let confirmation = confirmation_snapshot(&valid, 99);
        let confirmed = checklist_payload_replacement(&valid, Some(&confirmation), None);
        let view = parse_checklist(Some(&confirmed.to_string()));
        assert_eq!(view.state, ChecklistState::Confirmed);
        assert_eq!(view.confirmation, Some(confirmation));

        let mut tampered = confirmed;
        tampered[DELIVERABLE_CHECKLIST_KEY]["current"]["items"][0]["description"] = json!("other");
        assert_eq!(
            parse_checklist(Some(&tampered.to_string())).state,
            ChecklistState::Invalid
        );
    }
}
