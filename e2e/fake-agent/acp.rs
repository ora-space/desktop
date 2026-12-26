//! Minimal but complete ACP agent behavior behind the plugin's `agent/acp` channel.

use super::journal::{
    record_acp_call, record_completion_call, record_handoff_call, record_mcp_call, record_prompt,
    record_setup_call,
};
use super::mcp_http::post_mcp;
mod gates;
mod handoff;
use agent_client_protocol_schema::v1::*;
use handoff::{HANDOFF_SERVER_NAME, SKIP_HANDOFF_MARKER, handoff_call, handoff_token};
use ora_plugin_protocol::{
    AgentModel, INTERNAL_ERROR_CODE, INVALID_PARAMS_CODE, JSON_RPC_VERSION, METHOD_NOT_FOUND_CODE,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

const MODEL_CONFIG_ID: &str = "model";

/// Marker file that makes `session/load` fail, standing in for an agent that lost the session.
///
/// A file rather than an environment variable because the host gives a plugin process no
/// environment of its own, and a test must not mutate its own.
const LOAD_REFUSAL_MARKER: &str = "refuse_session_load";

/// Prompt marker `[fail-times:N]`: the first N prompts carrying it answer with a JSON-RPC error.
///
/// Stands in for an agent whose session breaks a set number of times, so workflow tests can
/// drive automatic retries through the real session driver.
const FAIL_TIMES_MARKER: &str = "[fail-times:";

/// Prompt marker `[fail-delay-ms:N]`: hold the prompt this long before the planned failure.
const FAIL_DELAY_MARKER: &str = "[fail-delay-ms:";

/// Journal of prompts failed on purpose, one marker per line, so the count survives new
/// sessions and a restarted plugin process alike.
const PROMPT_FAILURE_JOURNAL: &str = "prompt_failures.txt";

/// Marker file making `initialize` advertise `sessionCapabilities.additionalDirectories`.
const ADDITIONAL_DIRECTORIES_MARKER: &str = "advertise_additional_directories";

/// Prompt marker that keeps the fake agent alive and silent after it receives the prompt.
const SILENT_MARKER: &str = "[fake-agent-silent]";
/// Prompt marker that makes the fake agent process exit after recording prompt receipt.
const CRASH_MARKER: &str = "[fake-agent-crash]";
/// Prompt marker that keeps the process alive and silent until the owning stream is dropped.
const DROP_MARKER: &str = "[fake-agent-drop]";
/// Prompt marker that makes the fake agent skip the host completion tool for this turn.
const SKIP_COMPLETION_MARKER: &str = "[fake-agent-skip-completion]";

/// Host-injected completion capability this agent must call when the step is done.
const COMPLETION_SERVER_NAME: &str = "ora-workflow-completion";
/// Prompt block the host appends to a workflow attempt with its single-use attempt token.
const COMPLETION_BLOCK: &str = "<workflow_completion>";

/// Prefix a workflow task's deterministic answer carries so tests can tell the fake's replies
/// from user-authored template text.
const REPLY_PREFIX: &str = "Fake agent received: ";

/// Directive a scenario embeds in the task instructions to make the fake answer with exact
/// text (including JSON for structured-output nodes): `FAKE_REPLY: <text>`.
const REPLY_DIRECTIVE: &str = "FAKE_REPLY: ";

/// Marker line the workflow prompt assembler emits before the node's task instructions.
const TASK_INSTRUCTIONS_MARKER: &str = "Task instructions:\n";
/// Same marker for the zh-CN prompt copy. The assembler appends the half-width colon itself
/// (`writeln!(text, "{}:\n{prompt}", copy.task_instructions)`), so this must not use the
/// full-width `：` or Chinese runs never match and fall back to the whole-prompt echo.
const TASK_INSTRUCTIONS_MARKER_ZH: &str = "任务要求:\n";

/// Boundary every assembled workflow step block ends with. The host appends its injected
/// context (workflow overview, previous-failure summaries, structured-output contracts) only
/// after this boundary, so text beyond it is never user-authored task content.
const STEP_BLOCK_END: &str = "\n</current_workflow_step>";

/// One fake session retained for the life of the plugin process.
#[derive(Debug, Clone)]
struct FakeSession {
    cwd: PathBuf,
    additional_directories: Vec<PathBuf>,
    model: String,
    title: Option<String>,
    active: bool,
    /// Holds the first marked send and ends its replacement without any updates.
    empty_retry_pending: bool,
    /// Loopback URL of the host completion capability delivered beside the plugin servers.
    completion_endpoint: Option<String>,
    verdict_endpoint: Option<String>,
    handoff_endpoint: Option<String>,
}

/// One successfully handled ACP request plus notifications that must precede its response.
struct AcpCallResult {
    notifications: Vec<Value>,
    result: Value,
}

/// A JSON-RPC failure rendered inside the opaque ACP channel.
struct AcpError {
    code: i64,
    message: String,
}

impl AcpError {
    /// Classifies malformed method parameters without terminating the plugin process.
    fn invalid_params(method: &str, error: impl std::fmt::Display) -> Self {
        Self {
            code: INVALID_PARAMS_CODE,
            message: format!("invalid {method} params: {error}"),
        }
    }

    /// Reports a request whose session identity is not known to this process.
    fn unknown_session(session_id: &str) -> Self {
        Self {
            code: -32004,
            message: format!("unknown session {session_id}"),
        }
    }
}

/// Deterministic abnormal prompt behaviors the E2E suite can request through prompt markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptMode {
    /// The prompt was received, but no update or terminal response will be produced.
    Silent,
    /// The prompt was received, then the whole plugin process exits abruptly.
    Crash,
    /// The process stays alive and silent until the prompt owner drops its stream.
    Drop,
}

/// Stateful ACP peer that implements the capabilities advertised during initialization.
#[derive(Default)]
pub(super) struct FakeAcpAgent {
    sessions: BTreeMap<String, FakeSession>,
    next_session_id: u64,
    /// Held requests allow lifecycle tests to observe a real in-flight ACP cancellation.
    pending_prompts: BTreeMap<String, Value>,
}

impl FakeAcpAgent {
    /// Accepts one complete ACP JSON-RPC frame and returns frames to forward to the host.
    pub(super) fn handle_frame(&mut self, frame: Value) -> Vec<Value> {
        let Some(object) = frame.as_object() else {
            return Vec::new();
        };
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return Vec::new();
        };
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = object.get("id").cloned() else {
            return self.handle_notification(method, params);
        };

        // Held fixtures keep the request open until ACP cancel. The legacy hold still emits its
        // first update so lifecycle tests can observe an in-flight turn; abnormal modes stay
        // silent and only journal prompt receipt, which is the test's synchronization point.
        let held_prompt = if method == AGENT_METHOD_NAMES.session_prompt {
            serde_json::from_value::<PromptRequest>(params.clone())
                .ok()
                .and_then(|request| {
                    let session_id = request.session_id.to_string();
                    let prompt = prompt_text(&request.prompt);
                    let first_empty_retry = prompt.contains("[fake-empty-retry]")
                        && self
                            .sessions
                            .get(&session_id)
                            .is_some_and(|session| !session.empty_retry_pending);
                    if first_empty_retry || prompt.contains("[hold-for-cancel]") {
                        Some((session_id, None))
                    } else {
                        prompt_mode(&prompt).map(|mode| (session_id, Some(mode)))
                    }
                })
        } else {
            None
        };

        match self.handle_request(method, params) {
            Ok(mut call) => {
                if let Some((session_id, mode)) = held_prompt {
                    // Abnormal modes are deliberately silent: dropping the generated notification
                    // is what makes "received the prompt but produced nothing" literal.
                    if mode.is_some() {
                        call.notifications.clear();
                    }
                    self.pending_prompts.insert(session_id, id);
                    return call.notifications;
                }
                call.notifications.push(json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": id,
                    "result": call.result,
                }));
                call.notifications
            }
            Err(error) => vec![json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": id,
                "error": {
                    "code": error.code,
                    "message": error.message,
                },
            })],
        }
    }

    /// Dispatches every ACP request implemented by the fake agent.
    fn handle_request(&mut self, method: &str, params: Value) -> Result<AcpCallResult, AcpError> {
        if method == AGENT_METHOD_NAMES.initialize {
            let request: InitializeRequest = parse_params(method, params)?;
            let mut session_capabilities = SessionCapabilities::new()
                .list(SessionListCapabilities::new())
                .delete(SessionDeleteCapabilities::new())
                .close(SessionCloseCapabilities::new());
            if Path::new(ADDITIONAL_DIRECTORIES_MARKER).exists()
                && let Ok(with_cap) = serde_json::from_value::<SessionCapabilities>(json!({
                    "list": {},
                    "delete": {},
                    "close": {},
                    "additionalDirectories": {},
                }))
            {
                session_capabilities = with_cap;
            }
            let capabilities = AgentCapabilities::new()
                .load_session(!Path::new("disable_load").exists())
                .mcp_capabilities(
                    McpCapabilities::new().http(!Path::new("disable_http_mcp").exists()),
                )
                .session_capabilities(session_capabilities);
            return success(
                InitializeResponse::new(request.protocol_version)
                    .agent_capabilities(capabilities)
                    .agent_info(Implementation::new("ora-fake-agent", "1.0.0")),
            );
        }
        if method == AGENT_METHOD_NAMES.session_new {
            let request: NewSessionRequest = parse_params(method, params)?;
            // Exercise the scheduler before admission, without sending any user prompt.
            if let Ok(count) = std::fs::read_to_string("fail_setup_count")
                && let Ok(remaining) = count.parse::<usize>()
                && remaining > 0
            {
                std::fs::write("fail_setup_count", (remaining - 1).to_string())
                    .map_err(|error| AcpError::invalid_params(method, error))?;
                return Err(AcpError::invalid_params(method, "planned setup refusal"));
            }
            self.next_session_id += 1;
            let session_id = format!("fake-session-{}", self.next_session_id);
            // A test-only provider refusal after receiving the actual host MCP injection.
            if Path::new("reject_verdict_injection").exists()
                && host_endpoint(&request.mcp_servers, "ora-workflow-task-verdict").is_some()
            {
                record_mcp_call(method, &session_id, &request.mcp_servers);
                return Err(AcpError::invalid_params(
                    method,
                    "injected task verdict MCP rejection",
                ));
            }
            let model = default_model_id().to_string();
            record_setup_call(
                method,
                &session_id,
                &request.additional_directories,
                request.meta.as_ref(),
            );
            self.sessions.insert(
                session_id.clone(),
                FakeSession {
                    cwd: request.cwd,
                    additional_directories: request.additional_directories,
                    model: model.clone(),
                    title: None,
                    active: true,
                    empty_retry_pending: false,
                    completion_endpoint: host_endpoint(
                        &request.mcp_servers,
                        COMPLETION_SERVER_NAME,
                    ),
                    verdict_endpoint: host_endpoint(
                        &request.mcp_servers,
                        "ora-workflow-task-verdict",
                    ),
                    handoff_endpoint: host_endpoint(&request.mcp_servers, HANDOFF_SERVER_NAME),
                },
            );
            record_acp_call(method, &session_id);
            gates::hold_session_new(self.next_session_id);
            record_mcp_call(method, &session_id, &request.mcp_servers);
            return success(
                NewSessionResponse::new(session_id).config_options(config_options(&model)),
            );
        }
        if method == AGENT_METHOD_NAMES.session_load {
            let request: LoadSessionRequest = parse_params(method, params)?;
            let session_id = request.session_id.to_string();
            record_setup_call(
                method,
                &session_id,
                &request.additional_directories,
                request.meta.as_ref(),
            );
            record_acp_call(method, &session_id);
            record_mcp_call(method, &session_id, &request.mcp_servers);
            if Path::new(LOAD_REFUSAL_MARKER).exists() {
                return Err(AcpError::unknown_session(&session_id));
            }
            let session = self
                .sessions
                .entry(session_id)
                .or_insert_with(|| FakeSession {
                    cwd: request.cwd.clone(),
                    additional_directories: request.additional_directories.clone(),
                    model: default_model_id().to_string(),
                    title: None,
                    active: true,
                    empty_retry_pending: false,
                    completion_endpoint: None,
                    verdict_endpoint: None,
                    handoff_endpoint: None,
                });
            session.cwd = request.cwd;
            session.additional_directories = request.additional_directories;
            session.completion_endpoint =
                host_endpoint(&request.mcp_servers, COMPLETION_SERVER_NAME);
            session.verdict_endpoint =
                host_endpoint(&request.mcp_servers, "ora-workflow-task-verdict");
            session.handoff_endpoint = host_endpoint(&request.mcp_servers, HANDOFF_SERVER_NAME);
            session.active = true;
            return success(
                LoadSessionResponse::new().config_options(config_options(&session.model)),
            );
        }
        if method == AGENT_METHOD_NAMES.session_list {
            let request: ListSessionsRequest = parse_params(method, params)?;
            let sessions = self
                .sessions
                .iter()
                .filter(|(_, session)| request.cwd.as_ref().is_none_or(|cwd| cwd == &session.cwd))
                .map(|(session_id, session)| {
                    SessionInfo::new(session_id.clone(), session.cwd.clone())
                        .additional_directories(session.additional_directories.clone())
                        .title(session.title.clone())
                })
                .collect();
            return success(ListSessionsResponse::new(sessions));
        }
        if method == AGENT_METHOD_NAMES.session_close {
            let request: CloseSessionRequest = parse_params(method, params)?;
            let session_id = request.session_id.to_string();
            gates::observe_cleanup(method, &session_id, true)?;
            let session = self
                .sessions
                .get_mut(&session_id)
                .ok_or_else(|| AcpError::unknown_session(&session_id))?;
            session.active = false;
            return success(CloseSessionResponse::new());
        }
        if method == AGENT_METHOD_NAMES.session_delete {
            let request: DeleteSessionRequest = parse_params(method, params)?;
            let session_id = request.session_id.to_string();
            gates::observe_cleanup(method, &session_id, false)?;
            if self.sessions.remove(&session_id).is_none() {
                return Err(AcpError::unknown_session(&session_id));
            }
            return success(DeleteSessionResponse::new());
        }
        if method == AGENT_METHOD_NAMES.session_set_config_option {
            if Path::new("reject_model_selection").exists() {
                return Err(AcpError::invalid_params(method, "model denied"));
            }
            let request: SetSessionConfigOptionRequest = parse_params(method, params)?;
            let session_id = request.session_id.to_string();
            let model = request
                .value
                .as_value_id()
                .map(ToString::to_string)
                .ok_or_else(|| AcpError::invalid_params(method, "model must be a value id"))?;
            if request.config_id.to_string() != MODEL_CONFIG_ID
                || !models().iter().any(|candidate| candidate.id == model)
            {
                return Err(AcpError::invalid_params(
                    method,
                    format!("unsupported model {model}"),
                ));
            }
            let session = self
                .sessions
                .get_mut(&session_id)
                .ok_or_else(|| AcpError::unknown_session(&session_id))?;
            session.model = model;
            return success(SetSessionConfigOptionResponse::new(config_options(
                &session.model,
            )));
        }
        if method == AGENT_METHOD_NAMES.session_prompt {
            return self.prompt(method, params);
        }
        Err(AcpError {
            code: METHOD_NOT_FOUND_CODE,
            message: format!("unknown ACP method {method}"),
        })
    }

    /// Settles a held prompt only when the host sends the corresponding ACP cancellation.
    fn handle_notification(&mut self, method: &str, params: Value) -> Vec<Value> {
        if method == AGENT_METHOD_NAMES.session_cancel
            && let Ok(request) = parse_params::<CancelNotification>(method, params)
            && let Some(id) = self.pending_prompts.remove(&request.session_id.to_string())
        {
            let gate = Path::new("hold_session_cancel");
            if gate.exists() {
                record_acp_call(method, request.session_id.0.as_ref());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            let mut frames = Vec::new();
            if self
                .sessions
                .get(request.session_id.0.as_ref())
                .is_some_and(|session| session.empty_retry_pending)
            {
                frames.push(json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "method": CLIENT_METHOD_NAMES.session_update,
                    "params": SessionNotification::new(request.session_id, SessionUpdate::AgentMessageChunk(
                        ContentChunk::new(ContentBlock::Text(TextContent::new("[Session Error] Request was aborted.")))
                    )),
                }));
            }
            frames.push(json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": id,
                "result": PromptResponse::new(StopReason::Cancelled),
            }));
            return frames;
        }
        Vec::new()
    }

    /// Streams one deterministic assistant message before completing the prompt turn.
    ///
    /// A real agent answers the task, not the prompt: the reply is the task-instruction text
    /// (with variables already rendered), so node outputs, collected values, and loop feedback
    /// stay production-realistic instead of embedding the injected workflow-context blocks.
    /// Prompts without a workflow step block (direct sessions, held fixtures) keep the legacy
    /// whole-prompt echo.
    fn prompt(&mut self, method: &str, params: Value) -> Result<AcpCallResult, AcpError> {
        let request: PromptRequest = parse_params(method, params)?;
        let session_id = request.session_id.to_string();
        record_acp_call(method, &session_id);
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or_else(|| AcpError::unknown_session(&session_id))?;
        if !session.active {
            return Err(AcpError::invalid_params(method, "session is closed"));
        }

        let prompt = prompt_text(&request.prompt);
        record_prompt(&session_id, &prompt);
        // A non-idempotent write with no corresponding session/update.
        if prompt.contains("[silent-write]") {
            let mut effects = OpenOptions::new()
                .create(true)
                .append(true)
                .open("silent-writes.txt")
                .map_err(|error| AcpError::invalid_params(method, error))?;
            writeln!(effects, "{session_id}")
                .map_err(|error| AcpError::invalid_params(method, error))?;
        }
        let late_tool = prompt.contains("[late-child-tool]");
        let mut notifications = Vec::new();
        if prompt.contains("[fake-empty-retry]") {
            session.empty_retry_pending = !session.empty_retry_pending;
            if late_tool {
                // The old child finishes after cancellation. Its ACP delta omits ownership.
                let update = if session.empty_retry_pending {
                    json!({
                        "sessionUpdate": "tool_call", "toolCallId": "abandoned",
                        "title": "Child tool", "status": "pending",
                        "_meta": {"opencode/child-session": {"id":"child","parentID":"parent","depth":1}}
                    })
                } else {
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"abandoned","status":"completed"})
                };
                notifications.push(json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "method": CLIENT_METHOD_NAMES.session_update,
                    "params": {"sessionId": request.session_id, "update": update}
                }));
            }
            if !session.empty_retry_pending {
                return Ok(AcpCallResult {
                    notifications,
                    result: serde_json::to_value(PromptResponse::new(StopReason::EndTurn))
                        .map_err(|error| AcpError::invalid_params(method, error))?,
                });
            }
        }
        if let Some(mode) = prompt_mode(&prompt)
            && mode == PromptMode::Crash
        {
            // An abrupt exit of the whole plugin process is a session crash, not a prompt
            // stream the test dropped; the journal write above is already flushed.
            std::process::exit(17);
        }
        // Silent and drop modes return a normal result to this frame handler, which discards
        // its notifications and holds the request until ACP cancel. This keeps the process
        // alive for drop mode and produces no update or terminal end for silent mode.
        if let Some(delay) = prompt_delay(&prompt) {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        if prompt.contains("[unknown-once]") && planned_prompt_failure("[fail-times:1]").is_some() {
            return Err(AcpError {
                code: INTERNAL_ERROR_CODE,
                message: "unknown session".into(),
            });
        }
        if let Some(error) = planned_prompt_failure(&prompt) {
            return Err(error);
        }
        // A real agent reports completion through the host capability before it ends the turn. The
        // fake does the same whenever the attempt carried a token, and a marker lets a scenario
        // exercise the missing-signal gate instead.
        let completion_endpoint = session.completion_endpoint.clone();
        if !prompt.contains(SKIP_COMPLETION_MARKER)
            && let Some(token) = completion_token(&prompt)
            && let Some(endpoint) = completion_endpoint.as_deref()
        {
            record_completion_call(completion_call(endpoint, token));
        }
        if let Some(endpoint) = session.verdict_endpoint.as_deref()
            && let Some(token) = prompt.lines().find_map(|line| {
                line.split_once("this exact attemptToken: ")
                    .map(|(_, token)| token.trim())
            })
            && !prompt.contains("[fake-skip-verdict]")
        {
            let passed = !prompt.contains("[fake-fail-verdict]")
                || prompt.contains("[fake-pass-after-retry]");
            let reason = if passed {
                "Checks passed"
            } else {
                "Checks failed"
            };
            let unmet = if passed {
                Vec::new()
            } else {
                vec!["All checks pass"]
            };
            let _ = post_mcp(
                endpoint,
                &json!({
                    "jsonrpc":"2.0", "id":1, "method":"tools/call",
                    "params":{"name":"ora_report_task_verdict", "arguments":{
                        "attemptToken":token,"passed":passed,"reason":reason,"unmetCriteria":unmet
                    }}
                }),
            );
        }
        if let Some(endpoint) = session.handoff_endpoint.as_deref()
            && let Some(token) = handoff_token(&prompt)
            && !prompt.contains(SKIP_HANDOFF_MARKER)
        {
            record_handoff_call(handoff_call(endpoint, token));
        }
        let response = fake_reply(&prompt);
        if session.title.is_none() {
            let title = prompt
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("Fake agent session")
                .chars()
                .take(80)
                .collect();
            session.title = Some(title);
        }
        let notification = SessionNotification::new(
            request.session_id,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(response),
            ))),
        );
        notifications.push(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": notification,
        }));
        let stop_reason = if prompt.contains("[fake-max-tokens]") {
            StopReason::MaxTokens
        } else if prompt.contains("[fake-max-turn-requests]") {
            StopReason::MaxTurnRequests
        } else {
            StopReason::EndTurn
        };
        Ok(AcpCallResult {
            notifications,
            result: serde_json::to_value(PromptResponse::new(stop_reason))
                .map_err(|error| AcpError::invalid_params(method, error))?,
        })
    }
}

/// Models exposed through both plugin discovery and each ACP session's model selector.
pub(super) fn models() -> Vec<AgentModel> {
    [
        ("anthropic/claude-sonnet-4", "claude-sonnet-4"),
        ("anthropic/claude-opus-4", "claude-opus-4"),
        ("openai/gpt-5", "gpt-5"),
        ("google/gemini-2.5-pro", "gemini-2.5-pro"),
        ("deepseek/deepseek-chat", "deepseek-chat"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (id, display_name))| AgentModel {
        id: id.to_string(),
        display_name: display_name.to_string(),
        default: index == 0,
    })
    .collect()
}

/// Builds the ACP model selector with the current session value highlighted.
fn config_options(current_model: &str) -> Vec<SessionConfigOption> {
    if std::path::Path::new("no_session_models").exists() {
        return Vec::new();
    }
    let choices = models()
        .into_iter()
        .map(|model| SessionConfigSelectOption::new(model.id, model.display_name))
        .collect::<Vec<_>>();
    vec![
        SessionConfigOption::select(MODEL_CONFIG_ID, "Model", current_model.to_string(), choices)
            .category(SessionConfigOptionCategory::Model),
    ]
}

/// Reads `[fail-delay-ms:N]` so a test can attach a load follower during the first attempt.
fn prompt_delay(prompt: &str) -> Option<u64> {
    let start = prompt.find(FAIL_DELAY_MARKER)?;
    let length = prompt[start..].find(']')? + 1;
    prompt[start + FAIL_DELAY_MARKER.len()..start + length - 1]
        .parse()
        .ok()
}

/// Fails this prompt when it carries `[fail-times:N]` and fewer than N prompts with the same
/// marker have failed so far.
fn planned_prompt_failure(prompt: &str) -> Option<AcpError> {
    let start = prompt.find(FAIL_TIMES_MARKER)?;
    let length = prompt[start..].find(']')? + 1;
    let marker = &prompt[start..start + length];
    let times: usize = marker[FAIL_TIMES_MARKER.len()..length - 1].parse().ok()?;
    let failed = std::fs::read_to_string(PROMPT_FAILURE_JOURNAL)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == marker)
        .count();
    if failed >= times {
        return None;
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(PROMPT_FAILURE_JOURNAL)
    {
        let _ = writeln!(file, "{marker}");
    }
    Some(AcpError {
        code: INTERNAL_ERROR_CODE,
        message: format!(
            "fake agent failed prompt {} of {times} on purpose",
            failed + 1
        ),
    })
}

/// Joins the text blocks of one ACP prompt for mode detection and deterministic replies.
fn prompt_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| {
            if let ContentBlock::Text(text) = block {
                Some(text.text.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Reads the abnormal mode a test requested through one of the explicit prompt markers.
fn prompt_mode(prompt: &str) -> Option<PromptMode> {
    if prompt.contains(SILENT_MARKER) {
        Some(PromptMode::Silent)
    } else if prompt.contains(CRASH_MARKER) {
        Some(PromptMode::Crash)
    } else if prompt.contains(DROP_MARKER) {
        Some(PromptMode::Drop)
    } else {
        None
    }
}

/// Returns the one model marked as the discovery default.
fn default_model_id() -> &'static str {
    "anthropic/claude-sonnet-4"
}

/// Builds the fake's deterministic answer for one rendered prompt.
///
/// Precedence: a retry (previous-failure block after the step block) always answers
/// `"{\"ok\":true}"` so structured-output resume flows converge; an explicit `FAKE_REPLY:`
/// directive in the task instructions answers with exactly that text (exact equals-conditions,
/// JSON answers); a workflow task answers with the task-instruction text so outputs stay
/// production-realistic; anything else keeps the legacy whole-prompt echo (direct sessions,
/// held fixtures).
fn fake_reply(prompt: &str) -> String {
    // Only text after the step block counts as a retry signal: the assembler appends the
    // previous-failure summary after `</current_workflow_step>`, while a task template that
    // merely quotes the failure heading must not trigger the retry answer.
    if prompt_after_step_block(prompt)
        .is_some_and(|tail| tail.contains("## Previous attempt") || tail.contains("## 上一次尝试"))
    {
        return r#"{"ok":true}"#.to_string();
    }
    if prompt.trim().is_empty() {
        return "Fake agent completed the prompt.".to_string();
    }
    let Some(task) = task_instructions(prompt) else {
        return format!("{REPLY_PREFIX}{prompt}");
    };
    if let Some(rest) = task.strip_prefix(REPLY_DIRECTIVE) {
        return rest.to_string();
    }
    format!("{REPLY_PREFIX}{task}")
}

/// Extracts the workflow step's task instructions (the user-authored prompt template with
/// variables already rendered) from an assembled workflow prompt.
///
/// A missing end boundary returns `None` on purpose: falling back to the legacy whole-prompt
/// echo makes exact-equality scenarios fail loudly when the assembler wording drifts, instead
/// of silently swallowing the injected context blocks that follow the step block.
fn task_instructions(prompt: &str) -> Option<&str> {
    let marker = if prompt.contains(TASK_INSTRUCTIONS_MARKER) {
        TASK_INSTRUCTIONS_MARKER
    } else if prompt.contains(TASK_INSTRUCTIONS_MARKER_ZH) {
        TASK_INSTRUCTIONS_MARKER_ZH
    } else {
        return None;
    };
    let start = prompt.rfind(marker)? + marker.len();
    let end = prompt[start..]
        .find(STEP_BLOCK_END)
        .map(|offset| start + offset)?;
    Some(&prompt[start..end])
}

/// Returns the host-injected text after the workflow step block, if the prompt carries one.
fn prompt_after_step_block(prompt: &str) -> Option<&str> {
    let end = prompt.rfind(STEP_BLOCK_END)? + STEP_BLOCK_END.len();
    Some(&prompt[end..])
}

/// Deserializes method parameters while preserving the method in diagnostics.
fn parse_params<Params: DeserializeOwned>(method: &str, params: Value) -> Result<Params, AcpError> {
    serde_json::from_value(params).map_err(|error| AcpError::invalid_params(method, error))
}

/// Serializes a typed ACP response with no preceding notifications.
fn success<Response: Serialize>(response: Response) -> Result<AcpCallResult, AcpError> {
    let result = serde_json::to_value(response).map_err(|error| AcpError {
        code: INTERNAL_ERROR_CODE,
        message: format!("failed to encode ACP response: {error}"),
    })?;
    Ok(AcpCallResult {
        notifications: Vec::new(),
        result,
    })
}

/// Finds the named loopback capability in one session's MCP list.
fn host_endpoint(servers: &[McpServer], name: &str) -> Option<String> {
    servers.iter().find_map(|server| match server {
        McpServer::Http(server) if server.name == name => Some(server.url.to_string()),
        _ => None,
    })
}

/// Reads the attempt token the host appended to a workflow prompt.
fn completion_token(prompt: &str) -> Option<&str> {
    prompt
        .split(COMPLETION_BLOCK)
        .nth(1)?
        .lines()
        .find_map(|line| line.split("attemptToken unchanged:").nth(1))
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

/// Initializes the host server, then calls the completion tool with this attempt's token.
fn completion_call(endpoint: &str, token: &str) -> serde_json::Value {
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
        != Some(COMPLETION_SERVER_NAME)
    {
        return json!({ "tool": "ora_complete_workflow_step", "accepted": false, "error": "initialize", "detail": initialized.err().map(|error| error.to_string()) });
    }
    let response = post_mcp(
        endpoint,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "ora_complete_workflow_step",
                "arguments": { "attemptToken": token }
            }
        }),
    );
    let accepted = response
        .as_ref()
        .ok()
        .and_then(|message| message["result"]["isError"].as_bool())
        .is_some_and(|is_error| !is_error);
    let signal_id = response
        .as_ref()
        .ok()
        .and_then(|message| message["result"]["content"][0]["text"].as_str())
        .and_then(|text| text.strip_prefix("accepted:"))
        .unwrap_or_default();
    json!({
        "tool": "ora_complete_workflow_step",
        "accepted": accepted,
        "signalId": signal_id,
        "detail": response.as_ref().err().map(ToString::to_string),
    })
}
