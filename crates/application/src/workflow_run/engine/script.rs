use super::failure::{NodeFailure, NodeFailureKind};
use super::graph::GraphError;
use super::retry::{AgentRetryPolicy, INITIAL_DELAY_LIMIT_SECONDS, MAX_RETRIES_LIMIT};
use super::variable_pool::VariableSelector;
use super::variable_value::is_supported_variable_type;
use ora_domain::WorkflowOrigin;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path};

/// Default execution timeout for one script attempt (60 seconds).
pub const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 60_000;
/// Minimum accepted execution timeout (1 second).
pub const MIN_SCRIPT_TIMEOUT_MS: u64 = 1_000;
/// Maximum accepted execution timeout (1 hour).
pub const MAX_SCRIPT_TIMEOUT_MS: u64 = 3_600_000;
/// Maximum inline script source size (256 KiB).
pub const MAX_INLINE_SCRIPT_BYTES: usize = 256 * 1024;
/// Default retry count for a Script node when retry is enabled without explicit override.
pub const DEFAULT_SCRIPT_MAX_RETRIES: u32 = 2;
/// Default initial backoff for a Script node when retry is enabled without explicit override.
pub const DEFAULT_SCRIPT_INITIAL_DELAY_SECONDS: u32 = 5;

const RESERVED_SCRIPT_OUTPUT_NAMES: &[&str] = &[
    "output",
    "stdout",
    "stderr",
    "exitCode",
    "structured_output",
];

/// Semantic script runtime supported by a Script workflow node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptRuntime {
    Python,
    #[serde(rename = "javascript")]
    JavaScript,
    Bash,
    #[serde(rename = "powershell")]
    PowerShell,
}

impl ScriptRuntime {
    /// Returns the stable wire name persisted in workflow definitions.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::Bash => "bash",
            Self::PowerShell => "powershell",
        }
    }

    /// Returns whether this runtime uses a `main(inputs)` function wrapper instead of direct shell execution.
    pub const fn is_function_style(self) -> bool {
        matches!(self, Self::Python | Self::JavaScript)
    }
}

/// Where a Script node obtains its executable source code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScriptSource {
    /// Script text stored directly inside the workflow node definition.
    Inline { code: String },
    /// Relative path to a script file inside the run's workspace directory.
    WorkspaceFile {
        path: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

/// One named input passed from the workflow variable pool into a Script node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptInputBinding {
    pub name: String,
    pub variable_selector: VariableSelector,
}

/// One declared business output variable a Script node extracts from its JSON result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputField {
    pub name: String,
    pub value_type: String,
}

/// Validated execution configuration of a `NodeType::Script` workflow node.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptConfig {
    pub runtime: ScriptRuntime,
    pub source: ScriptSource,
    pub inputs: Vec<ScriptInputBinding>,
    pub outputs: Vec<ScriptOutputField>,
    pub timeout_ms: u64,
    pub working_dir: Option<String>,
    pub env: BTreeMap<String, String>,
    pub retry: AgentRetryPolicy,
    /// Reserved execution profile metadata for future sandbox or Cloud backends.
    pub execution_profile: Option<Value>,
}

impl ScriptConfig {
    /// Default retry policy for script nodes: disabled by default to avoid re-running side effects.
    pub const fn default_retry_policy() -> AgentRetryPolicy {
        AgentRetryPolicy {
            enabled: false,
            max_retries: DEFAULT_SCRIPT_MAX_RETRIES,
            initial_delay_seconds: DEFAULT_SCRIPT_INITIAL_DELAY_SECONDS,
        }
    }

    /// Builds a JSON Schema object covering the node's declared business outputs, if any.
    pub fn output_schema(&self) -> Option<Value> {
        if self.outputs.is_empty() {
            return None;
        }
        let mut properties = Map::new();
        let mut required = Vec::with_capacity(self.outputs.len());
        for field in &self.outputs {
            properties.insert(
                field.name.clone(),
                schema_for_variable_type(&field.value_type),
            );
            required.push(Value::String(field.name.clone()));
        }
        Some(json!({
            "type": "object",
            "properties": properties,
            "required": required,
        }))
    }
}

/// A script node declared environment variables in a workflow without local provenance.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "The workflow was imported or its origin is unknown. Script node {node_title:?} cannot use custom environment variables {keys:?}. Remove them in the editor and pass business parameters through scriptConfig.inputs."
)]
pub struct ScriptEnvironmentError {
    pub node_id: String,
    pub node_title: String,
    pub keys: Vec<String>,
}

impl From<ScriptEnvironmentError> for NodeFailure {
    /// Reports unsupported environment entries as a non-retryable script configuration error.
    fn from(error: ScriptEnvironmentError) -> Self {
        Self::new(NodeFailureKind::ScriptInvalidConfig, error.to_string())
    }
}

/// Rejects every custom environment key when the workflow provenance is non-local or unknown.
pub fn validate_script_environment(
    origin: WorkflowOrigin,
    node_id: &str,
    node_title: &str,
    env: &BTreeMap<String, String>,
) -> Result<(), ScriptEnvironmentError> {
    if origin.is_local() || env.is_empty() {
        return Ok(());
    }
    Err(ScriptEnvironmentError {
        node_id: node_id.to_string(),
        node_title: if node_title.trim().is_empty() {
            node_id.to_string()
        } else {
            node_title.to_string()
        },
        keys: env.keys().cloned().collect(),
    })
}

/// Deserializes the script configuration without changing the authored workflow.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireScriptConfig {
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    source: Option<WireScriptSource>,
    #[serde(default)]
    inputs: Vec<WireScriptInputBinding>,
    #[serde(default)]
    outputs: Vec<WireScriptOutputField>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    working_dir: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    retry: Option<Value>,
    #[serde(default)]
    execution_profile: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireScriptSource {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireScriptInputBinding {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    variable_selector: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireScriptOutputField {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    value_type: Option<String>,
}

/// Checks whether `name` is a valid, non-reserved business output variable name.
///
/// Shared by graph parsing and editor dry-run schema sync so both enforce the exact same
/// identifier and reserved-name boundary.
pub fn validate_script_output_name(name: &str) -> Result<(), &'static str> {
    if !is_valid_identifier(name) {
        return Err("output name must match [A-Za-z_][A-Za-z0-9_]*");
    }
    if RESERVED_SCRIPT_OUTPUT_NAMES.contains(&name) {
        return Err("output name is reserved by script system outputs");
    }
    Ok(())
}

/// Parses and validates an unsaved editor `scriptConfig` JSON payload for single-node dry-run.
///
/// Shares runtime, source, output, timeout, working-directory, and environment validation with
/// formal graph parsing while relaxing `inputs[].variableSelector` because dry-run supplies
/// inputs directly from `mockInputs`.
pub fn parse_script_config_for_dry_run(raw_json: &str) -> Result<ScriptConfig, GraphError> {
    let wire: WireScriptConfig = serde_json::from_str(raw_json).map_err(|err| {
        invalid_script("dry-run", format!("scriptConfig is not valid JSON: {err}"))
    })?;
    parse_script_config_inner(
        "dry-run",
        Some(wire),
        /*require_input_selectors*/ false,
    )
}

/// Validates the same script configuration accepted by a workflow graph, including input bindings.
pub fn validate_workflow_script_config(raw: &Value) -> Result<(), GraphError> {
    let wire = WireScriptConfig::deserialize(raw)
        .map_err(|err| invalid_script("script", format!("invalid scriptConfig: {err}")))?;
    parse_script_config("script", Some(wire)).map(|_| ())
}

/// Parses and validates `data.scriptConfig` for one `NodeType::Script` node.
pub(super) fn parse_script_config(
    node_id: &str,
    wire: Option<WireScriptConfig>,
) -> Result<ScriptConfig, GraphError> {
    parse_script_config_inner(node_id, wire, /*require_input_selectors*/ true)
}

fn parse_script_config_inner(
    node_id: &str,
    wire: Option<WireScriptConfig>,
    require_input_selectors: bool,
) -> Result<ScriptConfig, GraphError> {
    let Some(wire) = wire else {
        return Err(invalid_script(node_id, "missing scriptConfig"));
    };
    let runtime = parse_runtime(node_id, wire.runtime.as_deref())?;
    let source = parse_source(node_id, wire.source)?;
    let inputs = parse_inputs(node_id, wire.inputs, require_input_selectors)?;
    let outputs = parse_outputs(node_id, wire.outputs)?;
    let timeout_ms = wire.timeout_ms.unwrap_or(DEFAULT_SCRIPT_TIMEOUT_MS);
    if !(MIN_SCRIPT_TIMEOUT_MS..=MAX_SCRIPT_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(invalid_script(
            node_id,
            format!(
                "timeoutMs must be between {MIN_SCRIPT_TIMEOUT_MS} and {MAX_SCRIPT_TIMEOUT_MS}"
            ),
        ));
    }
    let working_dir = match wire.working_dir {
        Some(dir) if !dir.trim().is_empty() => {
            let trimmed = dir.trim();
            validate_workspace_relative_path(node_id, "workingDir", trimmed)?;
            Some(trimmed.to_string())
        }
        _ => None,
    };
    for key in wire.env.keys() {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(invalid_script(
                node_id,
                format!("env contains an invalid variable name `{key}`"),
            ));
        }
    }
    let retry = parse_script_retry_policy(node_id, wire.retry.as_ref())?;
    Ok(ScriptConfig {
        runtime,
        source,
        inputs,
        outputs,
        timeout_ms,
        working_dir,
        env: wire.env,
        retry,
        execution_profile: wire.execution_profile,
    })
}

/// Validates that a relative path stays within the workspace without traversal or absolute roots.
pub fn validate_workspace_relative_path(
    node_id: &str,
    field: &str,
    raw: &str,
) -> Result<(), GraphError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(invalid_script(
            node_id,
            format!("{field} must be non-empty"),
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') || has_windows_drive_prefix(raw) {
        return Err(invalid_script(
            node_id,
            format!("{field} must be a workspace-relative path, got `{raw}`"),
        ));
    }
    // Normalize Windows separators so traversal checks behave identically across platforms.
    let normalized = raw.replace('\\', "/");
    for component in Path::new(&normalized).components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(invalid_script(
                    node_id,
                    format!("{field} must not escape the workspace: `{raw}`"),
                ));
            }
        }
    }
    Ok(())
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn parse_runtime(node_id: &str, value: Option<&str>) -> Result<ScriptRuntime, GraphError> {
    match value.map(str::trim) {
        Some("python") => Ok(ScriptRuntime::Python),
        Some("javascript") => Ok(ScriptRuntime::JavaScript),
        Some("bash") => Ok(ScriptRuntime::Bash),
        Some("powershell") => Ok(ScriptRuntime::PowerShell),
        Some(other) => Err(invalid_script(
            node_id,
            format!("unsupported script runtime `{other}`"),
        )),
        None => Err(invalid_script(node_id, "missing script runtime")),
    }
}

fn parse_source(node_id: &str, wire: Option<WireScriptSource>) -> Result<ScriptSource, GraphError> {
    let Some(wire) = wire else {
        return Err(invalid_script(node_id, "missing script source"));
    };
    match wire.kind.as_deref().map(str::trim) {
        Some("inline") => {
            let code = wire.code.unwrap_or_default();
            if code.trim().is_empty() {
                return Err(invalid_script(
                    node_id,
                    "inline script code must not be empty",
                ));
            }
            if code.len() > MAX_INLINE_SCRIPT_BYTES {
                return Err(invalid_script(
                    node_id,
                    format!("inline script code exceeds {MAX_INLINE_SCRIPT_BYTES} bytes"),
                ));
            }
            Ok(ScriptSource::Inline { code })
        }
        Some("workspaceFile") => {
            let path = wire.path.unwrap_or_default();
            let trimmed = path.trim();
            validate_workspace_relative_path(node_id, "source.path", trimmed)?;
            Ok(ScriptSource::WorkspaceFile {
                path: trimmed.to_string(),
                args: wire.args,
            })
        }
        Some(other) => Err(invalid_script(
            node_id,
            format!("unsupported script source kind `{other}`"),
        )),
        None => Err(invalid_script(node_id, "missing script source kind")),
    }
}

fn parse_inputs(
    node_id: &str,
    wire: Vec<WireScriptInputBinding>,
    require_input_selectors: bool,
) -> Result<Vec<ScriptInputBinding>, GraphError> {
    let mut seen = HashSet::new();
    let mut inputs = Vec::with_capacity(wire.len());
    for entry in wire {
        let name = entry.name.unwrap_or_default();
        let trimmed = name.trim();
        if !is_valid_identifier(trimmed) {
            return Err(invalid_script(
                node_id,
                format!("invalid script input name `{trimmed}`"),
            ));
        }
        if !seen.insert(trimmed.to_string()) {
            return Err(invalid_script(
                node_id,
                format!("duplicate script input name `{trimmed}`"),
            ));
        }
        // Dry-runs use Mock inputs in place of upstream bindings, but still validate names.
        if !require_input_selectors {
            continue;
        }
        let selector =
            VariableSelector::try_from_parts(&entry.variable_selector).ok_or_else(|| {
                invalid_script(
                    node_id,
                    format!("script input `{trimmed}` has an invalid variableSelector"),
                )
            })?;
        inputs.push(ScriptInputBinding {
            name: trimmed.to_string(),
            variable_selector: selector,
        });
    }
    Ok(inputs)
}

fn parse_outputs(
    node_id: &str,
    wire: Vec<WireScriptOutputField>,
) -> Result<Vec<ScriptOutputField>, GraphError> {
    let mut seen = HashSet::new();
    let mut outputs = Vec::with_capacity(wire.len());
    for entry in wire {
        let name = entry.name.unwrap_or_default();
        let trimmed = name.trim();
        if let Err(reason) = validate_script_output_name(trimmed) {
            return Err(invalid_script(
                node_id,
                format!("script output `{trimmed}` is invalid: {reason}"),
            ));
        }
        if !seen.insert(trimmed.to_string()) {
            return Err(invalid_script(
                node_id,
                format!("duplicate script output name `{trimmed}`"),
            ));
        }
        let value_type = entry.value_type.unwrap_or_default();
        let value_type = value_type.trim();
        if !is_supported_variable_type(value_type) {
            return Err(invalid_script(
                node_id,
                format!("script output `{trimmed}` has unsupported valueType `{value_type}`"),
            ));
        }
        outputs.push(ScriptOutputField {
            name: trimmed.to_string(),
            value_type: value_type.to_string(),
        });
    }
    Ok(outputs)
}

fn parse_script_retry_policy(
    node_id: &str,
    raw: Option<&Value>,
) -> Result<AgentRetryPolicy, GraphError> {
    let Some(raw) = raw else {
        return Ok(ScriptConfig::default_retry_policy());
    };
    if raw.is_null() {
        return Ok(ScriptConfig::default_retry_policy());
    }
    let Some(object) = raw.as_object() else {
        return Err(GraphError::InvalidRetry {
            node_id: node_id.to_string(),
            reason: "scriptConfig.retry must be an object".to_string(),
        });
    };
    let enabled = object
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| GraphError::InvalidRetry {
            node_id: node_id.to_string(),
            reason: "scriptConfig.retry.enabled must be a boolean".to_string(),
        })?;
    let max_retries = object
        .get("maxRetries")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v <= MAX_RETRIES_LIMIT)
        .ok_or_else(|| GraphError::InvalidRetry {
            node_id: node_id.to_string(),
            reason: format!(
                "scriptConfig.retry.maxRetries must be an integer between 0 and {MAX_RETRIES_LIMIT}"
            ),
        })?;
    let initial_delay_seconds = object
        .get("initialDelaySeconds")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| (1..=INITIAL_DELAY_LIMIT_SECONDS).contains(&v))
        .ok_or_else(|| GraphError::InvalidRetry {
            node_id: node_id.to_string(),
            reason: format!(
                "scriptConfig.retry.initialDelaySeconds must be an integer between 1 and {INITIAL_DELAY_LIMIT_SECONDS}"
            ),
        })?;
    Ok(AgentRetryPolicy {
        enabled,
        max_retries,
        initial_delay_seconds,
    })
}

fn is_valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn schema_for_variable_type(value_type: &str) -> Value {
    json!({ "type": value_type })
}

fn invalid_script(node_id: &str, reason: impl Into<String>) -> GraphError {
    GraphError::InvalidScript {
        node_id: node_id.to_string(),
        reason: reason.into(),
    }
}
