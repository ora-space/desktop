use crate::workflow_run::engine::{
    GraphError, NodeFailureKind, NodeType, ScriptRuntime, ScriptSource, WorkflowGraph,
    WorkflowVariablePool, find_restricted_script_env_key, is_restricted_script_env_key,
};
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

#[test]
fn parses_inline_python_script_node_and_declares_pool_variables() {
    let graph = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"text","valueType":"string"}]}},
                {"id":"s1","data":{
                    "kind":"script",
                    "title":"Normalize",
                    "scriptConfig":{
                        "runtime":"python",
                        "source":{"kind":"inline","code":"def main(inputs):\n    return {'upper': inputs['raw'].upper(), 'count': 3}"},
                        "inputs":[{"name":"raw","variableSelector":["start","text"]}],
                        "outputs":[
                            {"name":"upper","valueType":"string"},
                            {"name":"count","valueType":"number"}
                        ],
                        "timeoutMs":15000,
                        "workingDir":"scripts/sub",
                        "env":{"MY_FLAG":"1"},
                        "retry":{"enabled":true,"maxRetries":3,"initialDelaySeconds":2}
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        }"#,
    )
    .expect("valid script graph should parse");

    let node = graph.node("s1").expect("script node present");
    assert_eq!(node.node_type, NodeType::Script);
    let config = node.script_config.as_ref().expect("script_config present");
    assert_eq!(config.runtime, ScriptRuntime::Python);
    assert!(matches!(config.source, ScriptSource::Inline { .. }));
    assert_eq!(config.timeout_ms, 15_000);
    assert_eq!(config.working_dir.as_deref(), Some("scripts/sub"));
    assert_eq!(config.retry.enabled, true);
    assert_eq!(config.retry.max_retries, 3);

    let pool = WorkflowVariablePool::from_graph(&graph);
    assert_eq!(pool.catalog["s1.stdout"].value_type, "string");
    assert_eq!(pool.catalog["s1.stderr"].value_type, "string");
    assert_eq!(pool.catalog["s1.exitCode"].value_type, "number");
    assert_eq!(pool.catalog["s1.upper"].value_type, "string");
    assert_eq!(pool.catalog["s1.count"].value_type, "number");
    assert!(!pool.catalog.contains_key("s1.errorType"));
}

#[test]
fn rejects_workspace_path_traversal_and_reserved_output_names() {
    let traversal = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"bash",
                        "source":{"kind":"workspaceFile","path":"../outside.sh"}
                    }
                }}
            ],
            "edges":[{"source":"start","target":"s1"}]
        }"#,
    );
    assert!(matches!(traversal, Err(GraphError::InvalidScript { .. })));

    let reserved = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return {}; }"},
                        "outputs":[{"name":"stdout","valueType":"string"}]
                    }
                }}
            ],
            "edges":[{"source":"start","target":"s1"}]
        }"#,
    );
    assert!(matches!(reserved, Err(GraphError::InvalidScript { .. })));
}

#[test]
fn script_failure_kinds_classify_retryability_and_restart_is_never_retried() {
    assert!(NodeFailureKind::ScriptNonZeroExit.auto_retry());
    assert!(NodeFailureKind::ScriptTimeout.auto_retry());
    assert!(NodeFailureKind::ScriptRuntimeError.auto_retry());
    assert!(!NodeFailureKind::ScriptInterpreterNotFound.auto_retry());
    assert!(!NodeFailureKind::ScriptFileNotFound.auto_retry());
    assert!(!NodeFailureKind::ScriptOutputSchemaMismatch.auto_retry());
    assert!(!NodeFailureKind::ScriptInvalidConfig.auto_retry());
    assert!(!NodeFailureKind::InterruptedByRestart.auto_retry());
}

#[test]
fn rejects_script_inputs_referencing_downstream_undeclared_or_unused_nodes() {
    // Downstream reference: s1 reads s2.val even though s2 runs after s1.
    let downstream = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return {}; }"},
                        "inputs":[{"name":"late","variableSelector":["s2","val"]}]
                    }
                }},
                {"id":"s2","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return { val: 'x' }; }"},
                        "outputs":[{"name":"val","valueType":"string"}]
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"s2"},
                {"source":"s2","target":"out"}
            ]
        }"#,
    );
    assert!(
        downstream.is_err(),
        "downstream selector in script inputs must be rejected"
    );

    // Undeclared variable on upstream node.
    let undeclared = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return {}; }"},
                        "inputs":[{"name":"missing","variableSelector":["start","does_not_exist"]}]
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        }"#,
    );
    assert!(
        matches!(undeclared, Err(GraphError::InvalidScript { .. })),
        "undeclared variable selector in script inputs must fail parse, got {undeclared:?}"
    );

    // Unused / disconnected spare node referenced by reachable script node.
    let unused = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"spare","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return { x: '1' }; }"},
                        "outputs":[{"name":"x","valueType":"string"}]
                    }
                }},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return {}; }"},
                        "inputs":[{"name":"from_spare","variableSelector":["spare","x"]}]
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"s1"},
                {"source":"s1","target":"out"}
            ]
        }"#,
    );
    assert!(
        unused.is_err(),
        "script input referencing unused/excluded node must be rejected"
    );
}

#[test]
fn script_output_schema_validates_all_supported_workflow_variable_types() {
    use crate::workflow_run::engine::structured_output::validate_against_schema;
    use serde_json::json;

    let graph = WorkflowGraph::parse(
        r#"{
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"s1","data":{
                    "kind":"script",
                    "scriptConfig":{
                        "runtime":"javascript",
                        "source":{"kind":"inline","code":"function main() { return {}; }"},
                        "outputs":[
                            {"name":"i","valueType":"integer"},
                            {"name":"sec","valueType":"secret"},
                            {"name":"f","valueType":"file"},
                            {"name":"a","valueType":"any"},
                            {"name":"arr","valueType":"array[string]"}
                        ]
                    }
                }},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[{"source":"start","target":"s1"},{"source":"s1","target":"out"}]
        }"#,
    )
    .expect("graph with all supported output types should parse");

    let schema = graph
        .node("s1")
        .unwrap()
        .script_config
        .as_ref()
        .unwrap()
        .output_schema()
        .expect("schema present");

    let candidate = json!({
        "i": 42,
        "sec": "top-secret",
        "f": { "kind": "workspace_file", "path": "notes.txt" },
        "a": { "anything": [1, true, null] },
        "arr": ["one", "two"]
    });
    validate_against_schema(&candidate, &schema)
        .expect("schema must accept integer, secret, file, any, and array[string]");

    let bad_int = json!({
        "i": 3.5,
        "sec": "top-secret",
        "f": { "kind": "workspace_file", "path": "notes.txt" },
        "a": null,
        "arr": ["one"]
    });
    assert!(
        validate_against_schema(&bad_int, &schema).is_err(),
        "non-integer float must fail integer schema"
    );
}

#[test]
fn restricted_script_env_key_matches_loader_profile_and_runtime_overrides() {
    for key in [
        "PYTHONPYCACHEPREFIX",
        "pythonpycacheprefix",
        "PYTHONPATH",
        "PYTHONUSERBASE",
        "__PYVENV_LAUNCHER__",
        "PS4",
        "ps4",
        "SHELLOPTS",
        "BASH_FUNC_echo",
        "BASH_FUNC_echo%%",
        "NODE_OPTIONS",
        "NODE_EXTRA_CA_CERTS",
        "DOTNET_STARTUP_HOOKS",
        "DOTNET_ROOT",
        "COMPLUS_Version",
        "OPENSSL_CONF",
        "openssl_conf",
        "OPENSSL_MODULES",
        "OPENSSL_ENGINES",
        "HOME",
        "XDG_CONFIG_HOME",
        "GIT_CONFIG_COUNT",
        "SSH_ASKPASS",
        "ORA_SCRIPT_PATH",
        "ORA_INPUTS_FILE",
        "ORA_OUTPUT_FILE",
    ] {
        assert!(
            is_restricted_script_env_key(key),
            "expected restricted env key `{key}` to be rejected"
        );
    }

    for key in ["APP_ENV", "_custom2", "ORA_CUSTOM_VAR", "OPENSSL_SAFE"] {
        assert!(
            !is_restricted_script_env_key(key),
            "expected non-restricted env key `{key}` to be allowed"
        );
    }

    for key in [
        "",
        "1APP_MODE",
        "APP-MODE",
        "APP MODE",
        "APP.MODE",
        "APP_ÉTAT",
    ] {
        assert!(is_restricted_script_env_key(key), "{key:?}");
    }

    let mut env = BTreeMap::new();
    env.insert("APP_ENV".to_string(), "test".to_string());
    env.insert("openssl_conf".to_string(), "./evil.cnf".to_string());
    assert_eq!(find_restricted_script_env_key(&env), Some("openssl_conf"));
}
