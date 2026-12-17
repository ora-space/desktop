//! Whitelist shape validation for `script` node debug patches.
//!
//! Unlike legacy node types whose historical `Recorded` patches defer some shape checks to
//! `WorkflowGraph::parse`, every script patch path added by ADR `20261216-debug-script-configuration`
//! enforces full validation across preview, commit, and recorded replay (D1 / Invariant 4).

use super::{DebugPatchReason, DebugRejection};
use ora_application::validate_workspace_relative_path;
use ora_contracts::WorkflowDebugReason as Reason;
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_INLINE_SCRIPT_BYTES: usize = 64 * 1024;
const MIN_SCRIPT_TIMEOUT_MS: u64 = 1_000;
const MAX_SCRIPT_TIMEOUT_MS: u64 = 3_600_000;
const MAX_RETRIES_LIMIT: u32 = 5;
const INITIAL_DELAY_LIMIT_SECONDS: u32 = 300;

/// Returns whether `parts` matches one of the 7 mutually non-prefix script patch paths.
pub(super) fn is_allowed_path(parts: &[&str]) -> bool {
    matches!(
        parts,
        [
            "",
            "scriptConfig",
            "runtime" | "source" | "inputs" | "workingDir" | "timeoutMs" | "retry" | "env"
        ]
    )
}

/// Validates a whitelisted script patch value and returns its canonical replacement value.
pub(super) fn validate_and_canonicalize(
    path: &str,
    field: &str,
    value: &Value,
) -> Result<Value, DebugRejection> {
    match field {
        "runtime" => validate_runtime(path, value),
        "source" => validate_source(path, value),
        "inputs" => validate_inputs(path, value),
        "workingDir" => validate_working_dir(path, value),
        "timeoutMs" => validate_timeout_ms(path, value),
        "retry" => validate_retry(path, value),
        "env" => validate_env(path, value),
        _ => Err(invalid(path, Reason::FieldNotEditable)),
    }
}

fn validate_runtime(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(runtime) = value.as_str().map(str::trim) else {
        return Err(invalid(path, Reason::ExpectedText));
    };
    if !matches!(runtime, "python" | "javascript" | "bash" | "powershell") {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(format!("unsupported script runtime `{runtime}`")),
        ));
    }
    Ok(Value::String(runtime.to_string()))
}

fn validate_source(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(obj) = value.as_object() else {
        return Err(invalid(path, Reason::ExpectedObject));
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str).map(str::trim) else {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(
                "scriptConfig.source.kind must be `inline` or `workspaceFile`".into(),
            ),
        ));
    };
    match kind {
        "inline" => {
            for key in obj.keys() {
                if key != "kind" && key != "code" {
                    return Err(invalid(
                        path,
                        DebugPatchReason::Validation(format!(
                            "inline script source does not allow field `{key}`"
                        )),
                    ));
                }
            }
            let Some(code) = obj.get("code").and_then(Value::as_str) else {
                return Err(invalid(path, Reason::ExpectedText));
            };
            if code.trim().is_empty() {
                return Err(invalid(
                    path,
                    DebugPatchReason::Validation("inline script code must not be empty".into()),
                ));
            }
            if code.len() > MAX_INLINE_SCRIPT_BYTES {
                return Err(invalid(
                    path,
                    DebugPatchReason::Validation(format!(
                        "inline script code exceeds {MAX_INLINE_SCRIPT_BYTES} bytes"
                    )),
                ));
            }
            Ok(json!({ "kind": "inline", "code": code }))
        }
        "workspaceFile" => {
            for key in obj.keys() {
                if key != "kind" && key != "path" && key != "args" {
                    return Err(invalid(
                        path,
                        DebugPatchReason::Validation(format!(
                            "workspaceFile script source does not allow field `{key}`"
                        )),
                    ));
                }
            }
            let Some(raw_path) = obj.get("path").and_then(Value::as_str) else {
                return Err(invalid(path, Reason::ExpectedText));
            };
            let trimmed = raw_path.trim();
            validate_workspace_relative_path("script", "source.path", trimmed)
                .map_err(|err| invalid(path, DebugPatchReason::Validation(err.to_string())))?;
            let args = match obj.get("args") {
                None => Vec::new(),
                Some(raw_args) => {
                    let Some(items) = raw_args.as_array() else {
                        return Err(invalid(
                            path,
                            DebugPatchReason::Validation(
                                "scriptConfig.source.args must be an array of strings".into(),
                            ),
                        ));
                    };
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(arg) = item.as_str() else {
                            return Err(invalid(
                                path,
                                DebugPatchReason::Validation(
                                    "scriptConfig.source.args must contain only strings".into(),
                                ),
                            ));
                        };
                        out.push(arg.to_string());
                    }
                    out
                }
            };
            Ok(json!({
                "kind": "workspaceFile",
                "path": trimmed,
                "args": args,
            }))
        }
        other => Err(invalid(
            path,
            DebugPatchReason::Validation(format!("unsupported script source kind `{other}`")),
        )),
    }
}

fn validate_inputs(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(items) = value.as_array() else {
        return Err(invalid(
            path,
            DebugPatchReason::Validation("scriptConfig.inputs must be an array".into()),
        ));
    };
    let mut seen = HashSet::new();
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(invalid(path, Reason::ExpectedObject));
        };
        for key in obj.keys() {
            if key != "name" && key != "variableSelector" {
                return Err(invalid(
                    path,
                    DebugPatchReason::Validation(format!(
                        "scriptConfig.inputs entry does not allow field `{key}`"
                    )),
                ));
            }
        }
        let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim) else {
            return Err(invalid(path, Reason::ExpectedText));
        };
        if !is_valid_identifier(name) {
            return Err(invalid(
                path,
                DebugPatchReason::Validation(format!("invalid script input name `{name}`")),
            ));
        }
        if !seen.insert(name.to_string()) {
            return Err(invalid(
                path,
                DebugPatchReason::Validation(format!("duplicate script input name `{name}`")),
            ));
        }
        let Some(parts) = obj.get("variableSelector").and_then(Value::as_array) else {
            return Err(invalid(path, Reason::ExpectedSelector));
        };
        let mut selector = Vec::with_capacity(parts.len());
        for part in parts {
            let Some(segment) = part.as_str() else {
                return Err(invalid(path, Reason::ExpectedSelector));
            };
            selector.push(segment.to_string());
        }
        if ora_application::VariableSelector::try_from_parts(&selector).is_none() {
            return Err(invalid(path, Reason::ExpectedSelector));
        }
        normalized.push(json!({
            "name": name,
            "variableSelector": selector,
        }));
    }
    Ok(Value::Array(normalized))
}

fn validate_working_dir(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let Some(raw) = value.as_str() else {
        return Err(invalid(path, Reason::ExpectedText));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }
    validate_workspace_relative_path("script", "workingDir", trimmed)
        .map_err(|err| invalid(path, DebugPatchReason::Validation(err.to_string())))?;
    Ok(Value::String(trimmed.to_string()))
}

fn validate_timeout_ms(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(ms) = value.as_u64() else {
        return Err(invalid(path, Reason::ExpectedInteger));
    };
    if !(MIN_SCRIPT_TIMEOUT_MS..=MAX_SCRIPT_TIMEOUT_MS).contains(&ms) {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(format!(
                "timeoutMs must be between {MIN_SCRIPT_TIMEOUT_MS} and {MAX_SCRIPT_TIMEOUT_MS}"
            )),
        ));
    }
    Ok(json!(ms))
}

fn validate_retry(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(obj) = value.as_object() else {
        return Err(invalid(path, Reason::ExpectedObject));
    };
    for key in obj.keys() {
        if key != "enabled" && key != "maxRetries" && key != "initialDelaySeconds" {
            return Err(invalid(
                path,
                DebugPatchReason::Validation(format!(
                    "scriptConfig.retry does not allow field `{key}`"
                )),
            ));
        }
    }
    let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) else {
        return Err(invalid(
            path,
            DebugPatchReason::Validation("scriptConfig.retry.enabled must be a boolean".into()),
        ));
    };
    let Some(max_retries) = obj
        .get("maxRetries")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v <= MAX_RETRIES_LIMIT)
    else {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(format!(
                "scriptConfig.retry.maxRetries must be an integer between 0 and {MAX_RETRIES_LIMIT}"
            )),
        ));
    };
    let Some(initial_delay_seconds) = obj
        .get("initialDelaySeconds")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| (1..=INITIAL_DELAY_LIMIT_SECONDS).contains(&v))
    else {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(format!(
                "scriptConfig.retry.initialDelaySeconds must be an integer between 1 and {INITIAL_DELAY_LIMIT_SECONDS}"
            )),
        ));
    };
    Ok(json!({
        "enabled": enabled,
        "maxRetries": max_retries,
        "initialDelaySeconds": initial_delay_seconds,
    }))
}

fn validate_env(path: &str, value: &Value) -> Result<Value, DebugRejection> {
    let Some(obj) = value.as_object() else {
        return Err(invalid(path, Reason::ExpectedObject));
    };
    let mut normalized = serde_json::Map::with_capacity(obj.len());
    for (key, val) in obj {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(invalid(
                path,
                DebugPatchReason::Validation(format!(
                    "env contains an invalid variable name `{key}`"
                )),
            ));
        }
        let Some(text) = val.as_str() else {
            return Err(invalid(path, Reason::ExpectedText));
        };
        normalized.insert(key.clone(), Value::String(text.to_string()));
    }
    Ok(Value::Object(normalized))
}

fn is_valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn invalid(path: &str, reason: impl Into<DebugPatchReason>) -> DebugRejection {
    DebugRejection::InvalidPatch {
        path: path.into(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow_debug::normalize;
    use pretty_assertions::assert_eq;

    /// Verifies the 7 mutually non-prefix whitelisted paths and rejects frozen fields.
    #[test]
    fn whitelist_accepts_only_seven_non_prefix_paths_and_rejects_frozen_fields() {
        let allowed = [
            "/scriptConfig/runtime",
            "/scriptConfig/source",
            "/scriptConfig/inputs",
            "/scriptConfig/workingDir",
            "/scriptConfig/timeoutMs",
            "/scriptConfig/retry",
            "/scriptConfig/env",
        ];
        for path in allowed {
            let parts: Vec<_> = path.split('/').collect();
            assert!(is_allowed_path(&parts), "expected allowed: {path}");
        }
        // None of the allowed paths may be a prefix of another.
        for (i, a) in allowed.iter().enumerate() {
            for (j, b) in allowed.iter().enumerate() {
                if i != j {
                    assert!(
                        !b.starts_with(&format!("{a}/")),
                        "whitelist path `{a}` is a prefix of `{b}`"
                    );
                }
            }
        }
        for frozen in [
            "/scriptConfig",
            "/scriptConfig/outputs",
            "/scriptConfig/executionProfile",
            "/scriptConfig/source/code",
            "/scriptConfig/retry/enabled",
            "/failureStrategy",
            "/id",
        ] {
            let parts: Vec<_> = frozen.split('/').collect();
            assert!(!is_allowed_path(&parts), "expected rejected: {frozen}");
        }
    }

    /// Only `/scriptConfig/workingDir` accepts null; all other whitelisted paths reject null.
    #[test]
    fn only_working_dir_accepts_null() {
        assert_eq!(
            validate_and_canonicalize("/scriptConfig/workingDir", "workingDir", &Value::Null)
                .unwrap(),
            Value::Null
        );
        for (path, field) in [
            ("/scriptConfig/runtime", "runtime"),
            ("/scriptConfig/source", "source"),
            ("/scriptConfig/inputs", "inputs"),
            ("/scriptConfig/timeoutMs", "timeoutMs"),
            ("/scriptConfig/retry", "retry"),
            ("/scriptConfig/env", "env"),
        ] {
            assert!(
                validate_and_canonicalize(path, field, &Value::Null).is_err(),
                "expected null rejection for {path}"
            );
        }
    }

    /// Rejects cross-kind source members and normalizes omitted workspaceFile args to [].
    #[test]
    fn source_validation_rejects_cross_kind_members_and_normalizes_args() {
        assert!(
            validate_and_canonicalize(
                "/scriptConfig/source",
                "source",
                &json!({ "kind": "inline", "code": "print(1)", "path": "a.py" }),
            )
            .is_err()
        );
        assert!(
            validate_and_canonicalize(
                "/scriptConfig/source",
                "source",
                &json!({ "kind": "workspaceFile", "path": "scripts/run.py", "code": "x" }),
            )
            .is_err()
        );
        assert_eq!(
            validate_and_canonicalize(
                "/scriptConfig/source",
                "source",
                &json!({ "kind": "workspaceFile", "path": "scripts/run.py" }),
            )
            .unwrap(),
            json!({ "kind": "workspaceFile", "path": "scripts/run.py", "args": [] })
        );
    }

    /// Expanding omitted defaults produces the same normalized JSON as explicit defaults.
    #[test]
    fn normalization_matches_explicit_defaults() {
        let mut minimal = json!({
            "kind": "script",
            "scriptConfig": {
                "runtime": "python",
                "source": { "kind": "workspaceFile", "path": "scripts/run.py" }
            }
        });
        let mut explicit = json!({
            "kind": "script",
            "scriptConfig": {
                "runtime": "python",
                "source": { "kind": "workspaceFile", "path": "scripts/run.py", "args": [] },
                "inputs": [],
                "workingDir": null,
                "timeoutMs": 60_000,
                "retry": { "enabled": false, "maxRetries": 2, "initialDelaySeconds": 5 },
                "env": {}
            }
        });
        normalize::data(&mut minimal);
        normalize::data(&mut explicit);
        assert_eq!(minimal, explicit);
    }
}
