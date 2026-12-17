use super::script::{ScriptConfig, validate_script_output_name};
use super::structured_output::validate_against_schema;
use super::variable_value::workflow_value_matches_type;
use serde_json::Value;
use std::collections::HashSet;

/// Overall Schema validation outcome for a single-node script dry-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptDryRunSchemaStatus {
    /// The node declares no business output fields.
    NotDeclared,
    /// `ORA_OUTPUT_FILE` satisfies every declared output field and type.
    Valid,
    /// `ORA_OUTPUT_FILE` is missing or violates the declared output Schema.
    Invalid,
}

/// Per-field Schema comparison status between declared outputs and `ORA_OUTPUT_FILE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptDryRunFieldStatus {
    /// Declared field exists in `raw_output` and matches its declared type.
    Matched,
    /// Declared field is missing from `raw_output`.
    Missing,
    /// Declared field exists in `raw_output` but does not satisfy its declared type.
    TypeMismatch,
    /// Top-level field returned in `raw_output` that is not currently declared in `outputs`.
    Extra,
}

/// One field-level Schema comparison entry returned by a script dry-run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDryRunFieldCheck {
    pub name: String,
    pub status: ScriptDryRunFieldStatus,
    pub declared_type: Option<String>,
    pub inferred_type: Option<String>,
    pub syncable: bool,
    pub skip_reason: Option<String>,
}

/// Complete Schema validation and field comparison report for a script dry-run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDryRunSchemaReport {
    pub status: ScriptDryRunSchemaStatus,
    pub message: Option<String>,
    pub fields: Vec<ScriptDryRunFieldCheck>,
}

/// Infers the workflow variable value type for a JSON value returned in `ORA_OUTPUT_FILE`.
///
/// Numbers default to `"number"` rather than `"integer"` so a single integer sample does not
/// over-constrain subsequent floating-point outputs; authors can still narrow to `"integer"`.
pub fn infer_script_output_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "any",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Object(_) => "object",
        Value::Array(items) => {
            if items.is_empty() {
                "array[any]"
            } else if items.iter().all(Value::is_string) {
                "array[string]"
            } else if items.iter().all(Value::is_number) {
                "array[number]"
            } else if items.iter().all(Value::is_object) {
                "array[object]"
            } else {
                "array[any]"
            }
        }
    }
}

/// Validates `raw_output` against `config.output_schema()` and builds per-field comparison rows
/// used by the editor inspector to show mismatches and sync outputs back to `scriptConfig`.
pub fn inspect_script_output_schema(
    config: &ScriptConfig,
    raw_output: Option<&Value>,
) -> ScriptDryRunSchemaReport {
    let raw_object = raw_output.and_then(Value::as_object);
    let mut fields = Vec::new();
    let mut declared_names = HashSet::with_capacity(config.outputs.len());

    for declared in &config.outputs {
        declared_names.insert(declared.name.as_str());
        match raw_object.and_then(|obj| obj.get(&declared.name)) {
            None => fields.push(ScriptDryRunFieldCheck {
                name: declared.name.clone(),
                status: ScriptDryRunFieldStatus::Missing,
                declared_type: Some(declared.value_type.clone()),
                inferred_type: None,
                syncable: false,
                skip_reason: None,
            }),
            Some(value) => {
                let matched = workflow_value_matches_type(value, &declared.value_type);
                // Preserve an already-matching declared type (such as `integer` or `any`) on sync.
                let inferred = if matched {
                    declared.value_type.clone()
                } else {
                    infer_script_output_type(value).to_string()
                };
                fields.push(ScriptDryRunFieldCheck {
                    name: declared.name.clone(),
                    status: if matched {
                        ScriptDryRunFieldStatus::Matched
                    } else {
                        ScriptDryRunFieldStatus::TypeMismatch
                    },
                    declared_type: Some(declared.value_type.clone()),
                    inferred_type: Some(inferred),
                    syncable: true,
                    skip_reason: None,
                });
            }
        }
    }

    if let Some(obj) = raw_object {
        for (key, value) in obj {
            if declared_names.contains(key.as_str()) {
                continue;
            }
            let inferred = infer_script_output_type(value).to_string();
            match validate_script_output_name(key) {
                Ok(()) => fields.push(ScriptDryRunFieldCheck {
                    name: key.clone(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some(inferred),
                    syncable: true,
                    skip_reason: None,
                }),
                Err(reason) => fields.push(ScriptDryRunFieldCheck {
                    name: key.clone(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some(inferred),
                    syncable: false,
                    skip_reason: Some(reason.to_string()),
                }),
            }
        }
    }

    let Some(schema) = config.output_schema() else {
        return ScriptDryRunSchemaReport {
            status: ScriptDryRunSchemaStatus::NotDeclared,
            message: None,
            fields,
        };
    };

    let Some(candidate) = raw_output else {
        return ScriptDryRunSchemaReport {
            status: ScriptDryRunSchemaStatus::Invalid,
            message: Some(
                "script declares output variables but produced no JSON object result".to_string(),
            ),
            fields,
        };
    };

    match validate_against_schema(candidate, &schema) {
        Ok(()) => ScriptDryRunSchemaReport {
            status: ScriptDryRunSchemaStatus::Valid,
            message: None,
            fields,
        },
        Err(err) => ScriptDryRunSchemaReport {
            status: ScriptDryRunSchemaStatus::Invalid,
            message: Some(err.to_string()),
            fields,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow_run::engine::script::parse_script_config_for_dry_run;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn dry_run_config_allows_unbound_input_selectors_and_enforces_guardrails() {
        let valid = json!({
            "runtime": "python",
            "source": { "kind": "inline", "code": "def main(inputs):\n    return {'ok': True}\n" },
            "inputs": [{ "name": "user_text", "variableSelector": [] }],
            "outputs": [{ "name": "ok", "valueType": "boolean" }],
            "timeoutMs": 5000
        });
        let config = parse_script_config_for_dry_run(&valid.to_string()).expect("valid config");
        assert_eq!(config.inputs.len(), 0);
        assert_eq!(config.outputs.len(), 1);
        assert_eq!(config.timeout_ms, 5000);

        for invalid_inputs in [
            json!([{ "name": "invalid name" }]),
            json!([{ "name": "user_text" }, { "name": "user_text" }]),
        ] {
            let mut invalid = valid.clone();
            invalid["inputs"] = invalid_inputs;
            assert!(parse_script_config_for_dry_run(&invalid.to_string()).is_err());
        }

        let escaping = json!({
            "runtime": "bash",
            "source": { "kind": "workspaceFile", "path": "../escape.sh" }
        });
        assert!(parse_script_config_for_dry_run(&escaping.to_string()).is_err());

        let reserved_output = json!({
            "runtime": "python",
            "source": { "kind": "inline", "code": "def main(inputs): return {}" },
            "outputs": [{ "name": "stdout", "valueType": "string" }]
        });
        assert!(parse_script_config_for_dry_run(&reserved_output.to_string()).is_err());
    }

    #[test]
    fn infers_workflow_variable_types_for_all_json_shapes() {
        assert_eq!(infer_script_output_type(&json!("hello")), "string");
        assert_eq!(infer_script_output_type(&json!(true)), "boolean");
        assert_eq!(infer_script_output_type(&json!(42)), "number");
        assert_eq!(infer_script_output_type(&json!(3.14)), "number");
        assert_eq!(infer_script_output_type(&json!({ "a": 1 })), "object");
        assert_eq!(infer_script_output_type(&json!(null)), "any");
        assert_eq!(infer_script_output_type(&json!([])), "array[any]");
        assert_eq!(
            infer_script_output_type(&json!(["a", "b"])),
            "array[string]"
        );
        assert_eq!(infer_script_output_type(&json!([1, 2.5])), "array[number]");
        assert_eq!(
            infer_script_output_type(&json!([{ "id": 1 }])),
            "array[object]"
        );
        assert_eq!(infer_script_output_type(&json!(["a", 1])), "array[any]");
    }

    #[test]
    fn inspects_matched_missing_mismatch_extra_and_reserved_fields() {
        let config = parse_script_config_for_dry_run(
            &json!({
                "runtime": "python",
                "source": { "kind": "inline", "code": "def main(inputs): return {}" },
                "outputs": [
                    { "name": "count", "valueType": "integer" },
                    { "name": "title", "valueType": "string" },
                    { "name": "missing_field", "valueType": "boolean" }
                ]
            })
            .to_string(),
        )
        .expect("config");

        let raw = json!({
            "count": 3,
            "title": 123,
            "tags": ["a", "b"],
            "stdout": "reserved",
            "bad-key": 1,
            " padded ": 2
        });

        let report = inspect_script_output_schema(&config, Some(&raw));
        assert_eq!(report.status, ScriptDryRunSchemaStatus::Invalid);
        assert!(report.message.is_some());
        assert_eq!(
            report.fields,
            vec![
                ScriptDryRunFieldCheck {
                    name: "count".to_string(),
                    status: ScriptDryRunFieldStatus::Matched,
                    declared_type: Some("integer".to_string()),
                    inferred_type: Some("integer".to_string()),
                    syncable: true,
                    skip_reason: None,
                },
                ScriptDryRunFieldCheck {
                    name: "title".to_string(),
                    status: ScriptDryRunFieldStatus::TypeMismatch,
                    declared_type: Some("string".to_string()),
                    inferred_type: Some("number".to_string()),
                    syncable: true,
                    skip_reason: None,
                },
                ScriptDryRunFieldCheck {
                    name: "missing_field".to_string(),
                    status: ScriptDryRunFieldStatus::Missing,
                    declared_type: Some("boolean".to_string()),
                    inferred_type: None,
                    syncable: false,
                    skip_reason: None,
                },
                ScriptDryRunFieldCheck {
                    name: "tags".to_string(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some("array[string]".to_string()),
                    syncable: true,
                    skip_reason: None,
                },
                ScriptDryRunFieldCheck {
                    name: "stdout".to_string(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some("string".to_string()),
                    syncable: false,
                    skip_reason: Some(
                        "output name is reserved by script system outputs".to_string()
                    ),
                },
                ScriptDryRunFieldCheck {
                    name: "bad-key".to_string(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some("number".to_string()),
                    syncable: false,
                    skip_reason: Some("output name must match [A-Za-z_][A-Za-z0-9_]*".to_string()),
                },
                ScriptDryRunFieldCheck {
                    name: " padded ".to_string(),
                    status: ScriptDryRunFieldStatus::Extra,
                    declared_type: None,
                    inferred_type: Some("number".to_string()),
                    syncable: false,
                    skip_reason: Some("output name must match [A-Za-z_][A-Za-z0-9_]*".to_string()),
                },
            ]
        );
    }
}
