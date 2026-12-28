//! Exercise the real scheduler with independently journaled providers.
use super::workflow_resume::run_case;
use super::workflow_retry::{Published, TestError, prompted_sessions, single_agent_graph, worker};
use super::{agent_ref, install_fake_agent, install_mcp_plugin};
use crate::setup::DesktopTestSetup;
use ora_contracts::WorkflowRunStatus::{Failed, Succeeded};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;

const CODE: &str = "official/ora-space.codeagent";
const OTHER: &str = "official/test.other";
const MODEL: &str = "anthropic/claude-sonnet-4";

/// Check both journals even on failure: a failed run must not leak a prompt.
#[test]
fn startup_admission_obeys_provider_and_run_policy() -> Result<(), TestError> {
    for (agent, marker, switch, status, counts) in [
        (OTHER, "missing_cli", true, Succeeded, (0, 1)),
        (OTHER, "restart_once", true, Succeeded, (1, 0)),
        (OTHER, "missing_cli", false, Failed, (0, 0)),
        (CODE, "missing_cli", true, Succeeded, (0, 1)),
        (CODE, "broken_cli", true, Failed, (0, 0)),
        (CODE, "disable_load", true, Succeeded, (0, 1)),
    ] {
        run_case(async {
            let setup = DesktopTestSetup::new()?;
            let home = &setup.backend_paths().home_directory;
            let first = install_fake_agent(
                home,
                agent
                    .strip_prefix("official/")
                    .ok_or("expected official fixture")?,
            )?;
            fs::write(first.join(marker), "")?;
            let mut config = json!({"executor":{"agentCli":agent,"modelId":MODEL},"prompt":"check","retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0}});
            if agent == CODE {
                config["executor"] = json!({"agentCli":"foreign/missing","modelId":MODEL});
            }
            if marker == "disable_load" {
                install_mcp_plugin(home, "first")?;
                config["mcps"] = json!([{"mcpId":"official/first","enabled":true}]);
            }
            let published = Published::new(&setup, single_agent_graph(config))?;
            let run = published.start_with_routing(
                None,
                Some(switch),
                Some(format!(" {} ", agent_ref())),
            )?;
            let detail = published.settle(&run, status).await?;
            assert_eq!(
                (
                    prompted_sessions(&first).len(),
                    prompted_sessions(&published.package_root).len()
                ),
                counts,
                "{agent} {marker}"
            );
            if !switch {
                assert_eq!(worker(&detail)?.1["error_detail"]["kind"], "session");
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Neither the preferred nor the fallback provider may repeat an admitted task.
#[test]
fn an_admitted_fallback_failure_stops_without_a_retry() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let first = install_fake_agent(&setup.backend_paths().home_directory, "test.other")?;
        let marker = first.join("no_session_models");
        fs::write(&marker, "")?;
        let published = Published::new(
            &setup,
            single_agent_graph(json!({
            "executor":{"agentCli":OTHER,"modelId":MODEL},"prompt":"[fail-times:1] check",
            "retry":{"enabled":true,"maxRetries":1,"initialDelaySeconds":2}
            })),
        )?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, Failed).await?;
        assert_eq!(
            worker(&detail)?.1["effectiveExecutor"],
            json!({"agentCli":agent_ref(),"modelId":MODEL})
        );
        assert_eq!(prompted_sessions(&first), Vec::<String>::new());
        assert_eq!(prompted_sessions(&published.package_root).len(), 1);
        Ok(())
    })
}

/// Report every broken node before sending to a valid predecessor.
#[test]
fn mixed_nested_executor_repair() -> Result<(), TestError> {
    run_case(async {
        let valid = json!({"executor":{"agentCli":agent_ref(),"modelId":MODEL},"prompt":"check"});
        let mut graph = json!({
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"ready","data":{"kind":"agent","agentConfig":valid}},
                {"id":"missing","data":{"kind":"agent","title":"review, then publish","agentConfig":null}},
                {"id":"loop","data":{"kind":"loop","loopConfig":{
                    "maxIterations":1,"variables":[],"until":{"logic":"and","conditions":[]},
                    "outputs":[{"name":"result","variableSelector":["legacy","output"]}]
                }}},
                {"id":"entry","data":{"kind":"start","containerId":"loop"}},
                {"id":"legacy","data":{"kind":"agent","containerId":"loop","agentConfig":{
                    "executor":{"agentCli":"@auto","modelId":"@auto"},"prompt":"check"
                }}},
                {"id":"exit","data":{"kind":"loopExit","containerId":"loop"}},
                {"id":"output","data":{"kind":"output"}}
            ],
            "edges":[
                {"source":"start","target":"ready"},{"source":"ready","target":"missing"},
                {"source":"missing","target":"loop"},{"source":"loop","target":"output"},
                {"source":"entry","target":"legacy"},{"source":"legacy","target":"exit"}
            ]
        });
        let setup = DesktopTestSetup::new()?;
        let published = Published::new(&setup, graph.to_string())?;
        let Err(error) = published.start_run(None) else {
            return Err("invalid mixed graph was dispatched".into());
        };
        let error = error
            .downcast_ref::<ora_backend::BackendError>()
            .ok_or("backend error")?;
        let ora_contracts::PublicError::WorkflowExecutorRequired(params) = error.public_error()
        else {
            return Err(format!("unexpected error: {error:?}").into());
        };
        let mut nodes = params.nodes.clone();
        nodes.sort_unstable();
        assert_eq!(nodes, ["legacy", "review, then publish"]);
        assert!(prompted_sessions(&published.package_root).is_empty());

        graph["nodes"][2]["data"]["agentConfig"] = valid.clone();
        graph["nodes"][5]["data"]["agentConfig"] = valid;
        let repaired = DesktopTestSetup::new()?;
        let fixed = Published::new(&repaired, graph.to_string())?;
        let run = fixed.start_run(None)?;
        fixed.settle(&run, Succeeded).await?;
        assert_eq!(prompted_sessions(&fixed.package_root).len(), 3);
        Ok(())
    })
}
