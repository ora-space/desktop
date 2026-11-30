//! Exercises the same configuration inputs and preview requests as the run form.
use super::*;
use serde_json::json;

const CONDITION: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/app-shell/src/features/workflow-editor/fixtures/run-condition-preview.json"
));
const DEFAULTS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/app-shell/src/features/workflow-editor/fixtures/run-debug-defaults.json"
));

/// Deserialize the wire request and apply it through the preview's production patch validator.
fn apply(data: &mut Value, kind: &str, preview: &Value) {
    let request: PreviewWorkflowDebugRequest = serde_json::from_value(preview.clone()).unwrap();
    replace(data, kind, &request.patch, PatchSource::Preview).unwrap();
}

#[test]
fn condition_form_edits_the_existing_branch_in_place() {
    let sample: Value = serde_json::from_str(CONDITION).unwrap();
    let mut data = json!({"kind": "condition", "cases": sample["cases"]});
    super::super::normalize::data(&mut data);
    let mut expected = data.clone();
    expected["cases"][0]["conditions"][0]["operator"] = json!("not_empty");
    apply(&mut data, "condition", &sample["preview"]);
    assert_eq!(data, expected);
}

#[test]
fn missing_form_fields_use_the_same_defaults_before_preview() {
    let samples: Value = serde_json::from_str(DEFAULTS).unwrap();
    for (kind, sample) in samples.as_object().unwrap() {
        let patch = &sample["preview"]["patch"][0];
        let path = patch["path"].as_str().unwrap();
        let mut data = sample["data"].clone();
        assert!(data.pointer(path).is_none());
        super::super::normalize::data(&mut data);
        assert_eq!(data.pointer(path), Some(&sample["default"]));
        apply(&mut data, kind, &sample["preview"]);
        assert_eq!(data.pointer(path), Some(&patch["value"]));
    }
}

/// A bad replacement identifies the exact edited field before graph parsing.
#[test]
fn patch_shape_failures_keep_the_field_and_expected_type() {
    for (kind, path, value, expected) in [
        (
            "agent",
            "/agentConfig/prompt",
            json!(false),
            Reason::ExpectedText,
        ),
        (
            "condition",
            "/cases/0/conditions/0/variableSelector",
            json!("start.text"),
            Reason::ExpectedSelector,
        ),
        (
            "loop",
            "/loopConfig/maxIterations",
            json!(2.5),
            Reason::ExpectedInteger,
        ),
        (
            "loop",
            "/loopConfig/maxIterations",
            json!(4294967296_u64),
            Reason::ExpectedInteger,
        ),
        (
            "loop",
            "/loopConfig/until",
            json!("always"),
            Reason::ExpectedObject,
        ),
    ] {
        let patch = WorkflowDebugPatch::Replace {
            path: path.into(),
            value,
        };
        pretty_assertions::assert_eq!(
            replace(&mut json!({}), kind, &[patch], PatchSource::Preview),
            Err(invalid(path, expected))
        );
    }
}

/// The two evaluators must point to the original reference, including fields after the first failure.
#[test]
fn nested_path_errors_retain_the_complete_selector() {
    let mut pool = WorkflowVariablePool::default();
    pool.declare("start.obj", "object", "start");
    pool.set("start.obj", "start", json!({"nested": {}}))
        .unwrap();
    let expected = DebugPatchReason::from(Reason::InvalidVariablePath {
        variable: "start.obj.nested.missing.leaf".into(),
    });
    let prompt =
        render_variable_template("{{#start.obj.nested.missing.leaf#}}", &pool).unwrap_err();
    pretty_assertions::assert_eq!(DebugPatchReason::from(prompt), expected);
    let graph = WorkflowGraph::parse(&json!({"nodes":[
        {"id":"start","data":{"kind":"start","inputVariables":[{"name":"obj","valueType":"object"}]}},
        {"id":"check","data":{"kind":"condition","cases":[{"id":"match","conditions":[{
            "variableSelector":["start","obj","nested","missing","leaf"],"operator":"empty"
        }]}]}}],"edges":[{"source":"start","target":"check"}]}).to_string()).unwrap();
    let condition = graph
        .execution_node("check")
        .unwrap()
        .condition_config
        .as_ref()
        .unwrap();
    pretty_assertions::assert_eq!(
        DebugPatchReason::from(condition.preview_branch(&pool).unwrap_err()),
        expected
    );
}
