//! Host-injected runtime deliverable checklist capability the fake agent declares for an attempt.

use super::super::mcp_http::post_mcp;
use serde_json::{Value, json};

/// Host-injected runtime checklist capability and the prompt block carrying its token.
pub(super) const CHECKLIST_SERVER_NAME: &str = "ora-workflow-checklist";
pub(super) const CHECKLIST_BLOCK: &str = "<workflow_checklist>";
/// Host tool the instruction names; the isolated endpoint exposes nothing else.
const CHECKLIST_TOOL: &str = "ora_declare_workflow_checklist";
/// Prompt marker carrying the items this turn declares: `[fake-checklist:a.md|b.md+]`.
///
/// A trailing `+` marks `mustChange: true`, matching the graph's `completion.checklist` opt-in.
const CHECKLIST_MARKER: &str = "[fake-checklist:";

/// Reads the attempt token the host appended to a workflow checklist instruction block.
pub(super) fn checklist_token(prompt: &str) -> Option<&str> {
    prompt
        .split(CHECKLIST_BLOCK)
        .nth(1)?
        .lines()
        .find(|line| line.contains("attemptToken"))
        .and_then(|line| line.split_whitespace().last())
        .map(|token| token.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-')))
        .filter(|token| !token.is_empty())
}

/// Builds the declaration items a prompt marker asks for, or nothing when it carries no marker.
fn requested_items(prompt: &str) -> Option<Value> {
    let start = prompt.find(CHECKLIST_MARKER)? + CHECKLIST_MARKER.len();
    let end = start + prompt[start..].find(']')?;
    let items: Vec<Value> = prompt[start..end]
        .split('|')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.strip_suffix('+') {
            Some(path) => json!({ "path": path, "mustChange": true }),
            None => json!({ "path": entry }),
        })
        .collect();
    (!items.is_empty()).then_some(Value::Array(items))
}

/// Initializes the checklist host server and declares this turn's items with the attempt token.
pub(super) fn checklist_call(endpoint: &str, token: &str, items: Value) -> Value {
    let initialized = post_mcp(
        endpoint,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {} }
        }),
    );
    if initialized
        .as_ref()
        .ok()
        .and_then(|message| message["result"]["serverInfo"]["name"].as_str())
        .is_none()
    {
        return json!({ "tool": CHECKLIST_TOOL, "accepted": false, "error": "initialize", "detail": initialized.err().map(|error| error.to_string()) });
    }
    let response = post_mcp(
        endpoint,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": CHECKLIST_TOOL,
                "arguments": { "attemptToken": token, "items": items }
            }
        }),
    );
    let accepted = response
        .as_ref()
        .ok()
        .and_then(|message| message["result"]["isError"].as_bool())
        .is_some_and(|is_error| !is_error);
    let body = response
        .as_ref()
        .ok()
        .and_then(|message| message["result"]["content"][0]["text"].as_str())
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or(Value::Null);
    json!({
        "tool": CHECKLIST_TOOL,
        "accepted": accepted,
        "declarationId": body["declarationId"],
        "items": items,
        "detail": response.as_ref().err().map(ToString::to_string),
    })
}

/// Calls the checklist tool when this prompt carries an instruction block and a test marker.
pub(super) fn declare_requested_checklist(prompt: &str, endpoint: Option<&str>) -> Option<Value> {
    let endpoint = endpoint?;
    if !prompt.contains(CHECKLIST_BLOCK) {
        return None;
    }
    let token = checklist_token(prompt)?;
    let items = requested_items(prompt)?;
    Some(checklist_call(endpoint, token, items))
}
