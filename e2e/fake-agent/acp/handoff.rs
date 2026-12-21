//! Host-injected node-handoff capability the fake agent submits for a workflow attempt.

use super::super::mcp_http::post_mcp;
use serde_json::{Value, json};

/// Host-injected node-handoff capability and its injected prompt block.
pub(super) const HANDOFF_SERVER_NAME: &str = "ora-workflow-handoff";
pub(super) const HANDOFF_BLOCK: &str = "<workflow_handoff>";
/// Prompt marker that makes the fake agent skip the host handoff tool for this turn.
pub(super) const SKIP_HANDOFF_MARKER: &str = "[fake-skip-handoff]";

/// Reads the attempt token the host appended to a workflow handoff instruction block.
pub(super) fn handoff_token(prompt: &str) -> Option<&str> {
    prompt
        .split(HANDOFF_BLOCK)
        .nth(1)?
        .lines()
        .find(|line| line.contains("attemptToken"))
        .and_then(|line| line.split_whitespace().last())
        .filter(|token| !token.is_empty())
}

/// Initializes the handoff host server and submits four legal sections for this attempt.
pub(super) fn handoff_call(endpoint: &str, token: &str) -> Value {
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
        return json!({ "tool": "ora_submit_node_handoff", "accepted": false, "error": "initialize", "detail": initialized.err().map(|error| error.to_string()) });
    }
    let response = post_mcp(
        endpoint,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "ora_submit_node_handoff",
                "arguments": {
                    "attemptToken": token,
                    "decisions": "fake decision",
                    "verified": "fake checks",
                    "deadEnds": "无",
                    "assumptions": "无"
                }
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
        "tool": "ora_submit_node_handoff",
        "accepted": accepted,
        "storage": body["storage"],
        "path": body["path"],
        "detail": response.as_ref().err().map(ToString::to_string),
    })
}
