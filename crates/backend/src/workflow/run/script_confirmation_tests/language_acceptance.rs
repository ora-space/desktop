//! Exercises each real interpreter through the public workflow-run use cases.

use super::*;
use ora_application::ScriptRuntime;
use ora_contracts::{DryRunWorkflowScriptRequest, ScriptDryRunStatus};
use pretty_assertions::assert_eq;

const TEXT: &str = "脚本验收";

/// Run this single test in a fresh process with ORA_SCRIPT_ACCEPTANCE_REAPER set to the compiled
/// sidecar. It exercises Desktop's process-global reaping path in addition to the real backend.
#[test]
#[ignore = "requires an explicit compiled reaper path and an isolated single-test process"]
fn host_reaper_four_language_acceptance() {
    for runtime in [
        ScriptRuntime::Python,
        ScriptRuntime::JavaScript,
        ScriptRuntime::Bash,
        ScriptRuntime::PowerShell,
    ] {
        super::super::script::probe_interpreter(runtime)
            .expect("host acceptance requires all four interpreters");
    }
    let reaper = std::env::var_os("ORA_SCRIPT_ACCEPTANCE_REAPER").expect("compiled reaper path");
    ora_process::initialize_reaper(reaper).expect("initialize real host reaper");
    python_real_workflow();
    javascript_real_workflow();
    bash_real_workflow();
    powershell_real_workflow();
    each_language_real_workflow_failure_timeout_and_cancel();
    ora_process::shutdown_reaper().expect("all host language scripts settled");
}

/// Confirms nonzero exit, timeout and explicit workflow cancellation through real interpreters.
async fn accepts_lifecycle(runtime: ScriptRuntime, failure: &str, slow: &str) {
    if super::super::script::probe_interpreter(runtime).is_err() {
        eprintln!("skipping unavailable interpreter: {runtime:?}");
        return;
    }
    for (code, timeout, expected_kind) in [
        (failure, 15_000, Some("script_non_zero_exit")),
        (slow, 1_000, Some("script_timeout")),
        (slow, 15_000, None),
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let config = json!({
            "runtime": runtime.as_str(),
            "source": {"kind": "inline", "code": code},
            "outputs": [],
            "timeoutMs": timeout
        });
        let graph = json!({
            "nodes": [
                {"id": "start", "data": {"kind": "start"}},
                {"id": "s1", "data": {"kind": "script", "scriptConfig": config}},
                {"id": "out", "data": {"kind": "output"}}
            ],
            "edges": [{"source": "start", "target": "s1"}, {"source": "s1", "target": "out"}]
        });
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        let workspace = temp.path().join("fixture-project");
        if let Some(expected) = expected_kind {
            let mock = runs
                .dry_run_script(DryRunWorkflowScriptRequest {
                    dry_run_id: format!("lifecycle-{}", runtime.as_str()),
                    workflow_id: Some(seeded.workflow_id.clone()),
                    workspace_id: Some(seeded.workspace_id.clone()),
                    script_config: config.to_string(),
                    mock_inputs: "{}".into(),
                })
                .await
                .unwrap();
            assert_eq!(mock.failure_kind.as_deref(), Some(expected), "{mock:?}");
            assert_eq!(
                mock.status,
                if expected == "script_timeout" {
                    ScriptDryRunStatus::TimedOut
                } else {
                    ScriptDryRunStatus::Failed
                }
            );
        }
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        if expected_kind.is_none() {
            let started = Instant::now();
            while !workspace.join("started.txt").is_file() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "script never started"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            runs.cancel(ora_contracts::CancelWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .await
            .unwrap();
        }
        let status = wait_for_run_terminal(&backend, &run_id).await;
        let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
        assert_eq!(
            status,
            if expected_kind.is_some() {
                WorkflowRunStatus::Failed
            } else {
                WorkflowRunStatus::Cancelled
            },
            "{detail:?}"
        );
        if let Some(expected) = expected_kind {
            let script = detail
                .nodes
                .iter()
                .find(|node| node.node_id == "s1")
                .unwrap();
            assert!(
                script
                    .payload
                    .as_deref()
                    .unwrap_or_default()
                    .contains(expected),
                "{script:?}"
            );
        }
    }
}

/// Each interpreter must preserve failure classification and cancellation behavior.
#[test]
fn each_language_real_workflow_failure_timeout_and_cancel() {
    run_test(async {
        accepts_lifecycle(ScriptRuntime::Python,
            "import sys\ndef main(inputs): sys.exit(7)",
            "import time\nfrom pathlib import Path\ndef main(inputs):\n    Path('started.txt').write_text('started')\n    time.sleep(60)",
        ).await;
        accepts_lifecycle(ScriptRuntime::JavaScript,
            "function main() { process.exit(7); }",
            "const fs = require('node:fs'); async function main() { fs.writeFileSync('started.txt', 'started'); await new Promise(resolve => setTimeout(resolve, 60000)); }",
        ).await;
        accepts_lifecycle(
            ScriptRuntime::Bash,
            "exit 7",
            "printf started > started.txt\nsleep 60",
        )
        .await;
        accepts_lifecycle(
            ScriptRuntime::PowerShell,
            "exit 7",
            "Set-Content -Path started.txt -Value started\nStart-Sleep -Seconds 60",
        )
        .await;
    });
}

/// Runs the same acceptance graph with both sources, confirming imported bytes before execution.
async fn accepts_language(runtime: ScriptRuntime, extension: &str, inline: &str, file: &str) {
    let Ok(interpreter) = super::super::script::probe_interpreter(runtime) else {
        eprintln!("skipping unavailable interpreter: {runtime:?}");
        return;
    };
    eprintln!("acceptance interpreter: {}", interpreter.program.display());
    for source in [
        json!({"kind": "inline", "code": inline}),
        json!({"kind": "workspaceFile", "path": format!("script.{extension}"), "args": []}),
    ] {
        let temp = tempfile::TempDir::new().expect("tempdir");
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).expect("backend");
        let runs = backend.workflow_runs();
        let config = json!({
            "runtime": runtime.as_str(),
            "source": source,
            "inputs": [
                {"name": "text", "variableSelector": ["start", "input"]},
                {"name": "payload", "variableSelector": ["global", "payload"]}
            ],
            "outputs": [{"name": "echoed", "valueType": "string"}],
            "timeoutMs": 15000
        });
        let graph = json!({
            "globalVariables": [
                {"name": "global.payload", "valueType": "object", "value": {"count": 2}}
            ],
            "nodes": [
                {"id": "start", "data": {"kind": "start"}},
                {"id": "s1", "data": {"kind": "script", "scriptConfig": config}},
                {"id": "out", "data": {"kind": "output", "outputs": [
                    {"name": "echoed", "variableSelector": ["s1", "echoed"]}
                ]}}
            ],
            "edges": [
                {"source": "start", "target": "s1"},
                {"source": "s1", "target": "out"}
            ]
        });
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        let workspace = temp.path().join("fixture-project");
        std::fs::write(workspace.join(format!("script.{extension}")), file).unwrap();
        let mock = runs
            .dry_run_script(DryRunWorkflowScriptRequest {
                dry_run_id: format!("acceptance-{}", runtime.as_str()),
                workflow_id: Some(seeded.workflow_id.clone()),
                workspace_id: Some(seeded.workspace_id.clone()),
                script_config: config.to_string(),
                mock_inputs: json!({"text": TEXT, "payload": {"count": 2}}).to_string(),
            })
            .await
            .expect("public editor dry run");
        assert_eq!(mock.status, ScriptDryRunStatus::Succeeded, "{mock:?}");
        assert_eq!(
            serde_json::from_str::<Value>(mock.raw_output.as_deref().expect("raw output")).unwrap(),
            json!({"echoed": TEXT})
        );
        assert!(mock.stdout.contains("acceptance-log"), "{mock:?}");
        assert_eq!(
            std::fs::read_to_string(workspace.join("marker.txt")).unwrap(),
            TEXT
        );
        std::fs::remove_file(workspace.join("marker.txt")).unwrap();

        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
        let run = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: Some(TEXT.to_string()),
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create real workflow run")
            .run;
        let run_id = run.id;
        let request = StartWorkflowRunRequest {
            run_id: run_id.clone(),
        };
        let error = runs
            .start(request.clone())
            .expect_err("unreviewed script must be blocked");
        assert_eq!(
            error.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert!(!workspace.join("marker.txt").exists());
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                rollback: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
            })
            .unwrap();
        assert!(preview.requires_confirmation);
        assert_eq!(preview.scripts.len(), 1);
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            rollback: None,
            resume_plan_fingerprint: None,
            run_id: run_id.clone(),
            intent: None,
            snapshot_id: None,
            preview_id: None,
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".into(),
                fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
            }],
        })
        .unwrap();
        runs.start(request).expect("start confirmed script");
        let status = wait_for_run_terminal(&backend, &run_id).await;
        let detail = runs.get(GetWorkflowRunRequest { run_id }).unwrap();
        assert_eq!(status, WorkflowRunStatus::Succeeded, "{detail:?}");
        assert_eq!(
            serde_json::from_str::<Value>(detail.run.output.as_deref().unwrap()).unwrap(),
            json!({"echoed": TEXT})
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("marker.txt")).unwrap(),
            TEXT
        );
    }
}

/// Verifies Python's inline wrapper, file entry, and isolated imported execution.
#[test]
fn python_real_workflow() {
    run_test(accepts_language(
        ScriptRuntime::Python,
        "py",
        r#"
from pathlib import Path
def main(inputs):
    assert inputs["payload"]["count"] == 2
    Path("marker.txt").write_text(inputs["text"], encoding="utf-8")
    print("acceptance-log")
    return {"echoed": inputs["text"]}
"#,
        r#"
import json, os
from pathlib import Path
inputs = json.loads(Path(os.environ["ORA_INPUTS_FILE"]).read_text(encoding="utf-8"))
assert inputs["payload"]["count"] == 2
Path("marker.txt").write_text(inputs["text"], encoding="utf-8")
print("acceptance-log")
Path(os.environ["ORA_OUTPUT_FILE"]).write_text(json.dumps({"echoed": inputs["text"]}), encoding="utf-8")
"#,
    ));
}

/// Verifies Node.js inline wrapper and actual workspace file entry.
#[test]
fn javascript_real_workflow() {
    run_test(accepts_language(
        ScriptRuntime::JavaScript,
        "js",
        r#"
const fs = require("node:fs");
function main(inputs) {
    if (inputs.payload.count !== 2) throw Error("bad input");
    fs.writeFileSync("marker.txt", inputs.text, "utf8");
    console.log("acceptance-log");
    return { echoed: inputs.text };
}
"#,
        r#"
const fs = require("node:fs");
const inputs = JSON.parse(fs.readFileSync(process.env.ORA_INPUTS_FILE, "utf8"));
if (inputs.payload.count !== 2) throw Error("bad input");
fs.writeFileSync("marker.txt", inputs.text, "utf8");
console.log("acceptance-log");
fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ echoed: inputs.text }));
"#,
    ));
}

/// Verifies the actual shell consumes the scalar variable and the structured input file.
#[test]
fn bash_real_workflow() {
    let code = r#"
set -eu
inputs=$(<"$ORA_INPUTS_FILE")
[[ "$inputs" == *'"count":2'* ]]
printf '%s' "$ORA_INPUT_TEXT" > marker.txt
printf 'acceptance-log\n'
printf '{"echoed":"%s"}' "$ORA_INPUT_TEXT" > "$ORA_OUTPUT_FILE"
"#;
    run_test(accepts_language(ScriptRuntime::Bash, "sh", code, code));
}

/// Verifies PowerShell's UTF-8 output and JSON input files in both entry modes.
#[test]
fn powershell_real_workflow() {
    let code = r#"
$ErrorActionPreference = 'Stop'
$inputs = Get-Content -Raw -Encoding UTF8 $env:ORA_INPUTS_FILE | ConvertFrom-Json
if ($inputs.payload.count -ne 2) { throw 'bad input' }
[IO.File]::WriteAllText((Join-Path (Get-Location) 'marker.txt'), $inputs.text, [Text.UTF8Encoding]::new($false))
Write-Output 'acceptance-log'
@{ echoed = $inputs.text } | ConvertTo-Json -Compress | Set-Content -Encoding UTF8 $env:ORA_OUTPUT_FILE
"#;
    run_test(accepts_language(
        ScriptRuntime::PowerShell,
        "ps1",
        code,
        code,
    ));
}
