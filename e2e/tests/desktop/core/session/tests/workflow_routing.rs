//! Exercise the real scheduler with independently journaled providers.
use super::workflow_resume::run_case;
use super::workflow_retry::{
    Published, TestError, prompted_sessions, single_agent_graph, wait_for_retry, worker,
};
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
                config["executor"] = json!({"agentCli":"@auto","modelId":"@auto"});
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

/// Restoring the preferred model during backoff must not redirect the retry.
#[test]
fn retries_stay_with_the_provider_that_received_the_first_prompt() -> Result<(), TestError> {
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
        wait_for_retry(&published, &run).await?;
        fs::remove_file(marker)?;
        let detail = published.settle(&run, Succeeded).await?;
        assert_eq!(
            worker(&detail)?.1["effectiveExecutor"],
            json!({"agentCli":agent_ref(),"modelId":MODEL})
        );
        assert_eq!(prompted_sessions(&first), Vec::<String>::new());
        assert_eq!(prompted_sessions(&published.package_root).len(), 2);
        Ok(())
    })
}
