//! Whitelist shape validation for `script` node debug patches.
//!
//! Unlike legacy node types whose historical `Recorded` patches defer some shape checks to
//! `WorkflowGraph::parse`, every script patch path added by ADR `20261216-debug-script-configuration`
//! enforces full validation across preview, commit, and recorded replay (D1 / Invariant 4).

use super::{DebugPatchReason, DebugRejection};
use ora_contracts::WorkflowDebugReason as Reason;
use serde_json::{Value, json};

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

/// Enforces patch-only shape restrictions before the application parser validates values.
pub(super) fn validate_and_canonicalize(
    path: &str,
    field: &str,
    value: &Value,
) -> Result<Value, DebugRejection> {
    let mut canonical = value.clone();
    match field {
        "runtime" | "workingDir" => {
            if field == "workingDir" && value.is_null() {
                return Ok(Value::Null);
            }
            let text = value
                .as_str()
                .ok_or_else(|| invalid(path, Reason::ExpectedText))?
                .trim();
            canonical = if field == "workingDir" && text.is_empty() {
                Value::Null
            } else {
                json!(text)
            };
        }
        "source" => {
            let source = canonical
                .as_object_mut()
                .ok_or_else(|| invalid(path, Reason::ExpectedObject))?;
            match source.get("kind").and_then(Value::as_str).map(str::trim) {
                Some("inline") => {
                    only_members(path, source, &["kind", "code"])?;
                    source.insert("kind".into(), json!("inline"));
                }
                Some("workspaceFile") => {
                    only_members(path, source, &["kind", "path", "args"])?;
                    if let Some(text) = source.get("path").and_then(Value::as_str) {
                        source.insert("path".into(), json!(text.trim()));
                    }
                    source.insert("kind".into(), json!("workspaceFile"));
                    source.entry("args").or_insert_with(|| json!([]));
                }
                _ => {
                    return Err(invalid(
                        path,
                        DebugPatchReason::Validation(
                            "scriptConfig.source.kind must be `inline` or `workspaceFile`".into(),
                        ),
                    ));
                }
            }
        }
        "inputs" => {
            let inputs = canonical
                .as_array_mut()
                .ok_or_else(|| invalid(path, Reason::ExpectedSelector))?;
            for entry in inputs {
                let input = entry
                    .as_object_mut()
                    .ok_or_else(|| invalid(path, Reason::ExpectedObject))?;
                only_members(path, input, &["name", "variableSelector"])?;
                if let Some(name) = input.get("name").and_then(Value::as_str) {
                    input.insert("name".into(), json!(name.trim()));
                }
            }
        }
        "timeoutMs" => {
            if !value.is_u64() {
                return Err(invalid(path, Reason::ExpectedInteger));
            }
        }
        "retry" | "env" => {
            let object = value
                .as_object()
                .ok_or_else(|| invalid(path, Reason::ExpectedObject))?;
            if field == "retry" {
                only_members(
                    path,
                    object,
                    &["enabled", "maxRetries", "initialDelaySeconds"],
                )?;
            }
        }
        _ => return Err(invalid(path, Reason::FieldNotEditable)),
    }
    Ok(canonical)
}

/// Rejects members the regular graph parser may ignore for backwards compatibility.
fn only_members(
    path: &str,
    value: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), DebugRejection> {
    if let Some(field) = value.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid(
            path,
            DebugPatchReason::Validation(format!("unexpected field `{field}`")),
        ));
    }
    Ok(())
}

/// Attaches a patch validation reason to the edited JSON pointer.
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
