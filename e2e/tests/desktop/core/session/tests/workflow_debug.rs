//! Run-page debug commands through the real scheduler, SQLite store and fake ACP process.
use super::workflow_resume::run_case;
use super::workflow_retry::{Published, TestError, prompt_texts, single_agent_graph, worker};
use super::{acp_calls, agent_ref};
use crate::setup::DesktopTestSetup;
use ora_contracts::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{fs, time::Duration};

/// Starting from the visible attempt must change only the new dispatch, even after a retry.
#[test]
fn editing_a_finished_worker_dispatches_the_new_prompt_once() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
            "prompt": "first debug prompt"
        }));
        let published = Published::new(&setup, graph)?;
        let run = published.start_run(None)?;
        let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let (old, _) = worker(&detail)?;
        let selection = WorkflowDebugSelection::NodeRunId(old.id.clone());
        let context = published
            .runs
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: run.clone(),
                selection: selection.clone(),
            })?;
        assert_eq!(
            Some(&context.target.scope_id),
            detail.root_scope_id.as_ref()
        );
        let effective: Value = serde_json::from_str(&context.graph)?;
        let node = effective["nodes"]
            .as_array()
            .and_then(|nodes| nodes.iter().find(|n| n["id"] == "worker"))
            .ok_or("selected worker missing from the effective graph")?;
        assert_eq!(node["data"]["agentConfig"]["prompt"], "first debug prompt");
        let preview = published.runs.debug_preview(PreviewWorkflowDebugRequest {
            run_id: run.clone(),
            selection,
            base_revision: context.base_revision,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/agentConfig/prompt".into(),
                value: json!("second debug prompt"),
            }],
        })?;
        assert!(preview.impact.invalidate.contains(&old.id));
        let request = CommitWorkflowDebugRequest {
            run_id: run.clone(),
            preview_id: preview.preview_id,
            request_id: "confirm-once".into(),
        };
        let receipt = published.runs.debug_commit(request.clone()).await?;
        assert_eq!(receipt.phase, WorkflowDebugPhase::Applied { revision: 1 });
        assert_eq!(published.runs.debug_commit(request).await?, receipt);
        let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let (new, _) = worker(&detail)?;
        assert_ne!(old.id, new.id);
        let prompts = prompt_texts(&published.package_root)?;
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].contains("second debug prompt"));
        let attempt = |id| {
            published
                .runs
                .debug_attempt(GetWorkflowDebugAttemptRequest {
                    run_id: run.clone(),
                    node_run_id: id,
                })
        };
        assert!(attempt(old.id)?.superseded);
        assert_eq!(attempt(new.id)?.revision, Some(1));
        let history = published
            .runs
            .debug_history(GetWorkflowDebugHistoryRequest { run_id: run })?;
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].operation, receipt);
        Ok(())
    })
}

/// A debug edit must quiesce a real driver before its first provider response becomes visible.
#[test]
fn editing_a_worker_during_session_new_waits_for_isolation() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let graph = single_agent_graph(json!({
            "executor": {"agentCli": agent_ref(), "modelId": "anthropic/claude-sonnet-4"},
            "prompt": "retired debug prompt"
        }));
        let mut graph: Value = serde_json::from_str(&graph)?;
        let mut next = graph["nodes"][1].clone();
        next["id"] = json!("next");
        next["data"]["agentConfig"]["prompt"] = json!("next prompt");
        graph["nodes"]
            .as_array_mut()
            .ok_or("missing nodes")?
            .push(next);
        graph["edges"] = json!([
            {"source": "start", "target": "worker"},
            {"source": "worker", "target": "next"},
            {"source": "next", "target": "output"}
        ]);
        let published = Published::new(&setup, graph.to_string())?;
        let gate = published.package_root.join("hold_session_new");
        fs::write(&gate, "2")?;
        let run = published.start_run(None)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while acp_calls(&published.package_root)
                .iter()
                .filter(|call| call.starts_with("session/new "))
                .count()
                < 2
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let detail = published.detail(&run)?;
        let old = detail
            .nodes
            .iter()
            .find(|node| node.node_id == "worker")
            .ok_or("missing running worker")?;
        let active = detail
            .nodes
            .iter()
            .find(|node| node.node_id == "next")
            .ok_or("missing downstream worker")?;
        assert!(active.session_id.is_none());
        let selection = WorkflowDebugSelection::NodeRunId(old.id.clone());
        let context = published
            .runs
            .debug_context(GetWorkflowDebugContextRequest {
                run_id: run.clone(),
                selection: selection.clone(),
            })?;
        let preview = published.runs.debug_preview(PreviewWorkflowDebugRequest {
            run_id: run.clone(),
            selection,
            base_revision: context.base_revision,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/agentConfig/prompt".into(),
                value: json!("replacement debug prompt"),
            }],
        })?;
        let request = CommitWorkflowDebugRequest {
            run_id: run.clone(),
            preview_id: preview.preview_id,
            request_id: "confirm-during-session-new".into(),
        };
        let stop_observed = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let detail = published.detail(&run)?;
                    if detail.nodes.iter().any(|node| {
                        node.id == active.id && node.status == WorkflowNodeStatus::Cancelled
                    }) {
                        fs::remove_file(&gate)?;
                        return Ok::<_, TestError>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?
        };
        let (receipt, release) = tokio::join!(published.runs.debug_commit(request), stop_observed,);
        release?;
        assert_eq!(receipt?.phase, WorkflowDebugPhase::Applied { revision: 1 });
        published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let prompts = prompt_texts(&published.package_root)?;
        assert_eq!(prompts.len(), 3);
        assert!(prompts[0].contains("retired debug prompt"));
        assert!(prompts[1].contains("replacement debug prompt"));
        assert!(prompts[2].contains("next prompt"));
        Ok(())
    })
}

/// An explicit Loop break drains the other member while its provider is still creating a session.
#[test]
fn loop_break_stops_a_member_during_session_new() -> Result<(), TestError> {
    run_case(async {
        let setup = DesktopTestSetup::new()?;
        let package_root =
            super::install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let journal = package_root.join("acp_calls.txt");
        let code = format!(
            "function main() {{ const fs = require('fs'); const until = Date.now() + 4000; while (Date.now() < until) {{ if (fs.existsSync({0}) && fs.readFileSync({0}, 'utf8').includes('session/new')) return {{ result: 'done' }}; Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10); }} throw new Error('agent never reached session/new'); }}",
            json!(journal)
        );
        let graph = json!({
            "schemaVersion": 2,
            "nodes": [
                {"id":"start","data":{"kind":"start"}},
                {"id":"loop","data":{"kind":"loop","loopConfig":{"maxIterations":2,"variables":[],"until":{"logic":"and","conditions":[]},"outputs":[{"name":"result","variableSelector":["writer","result"]}]}}},
                {"id":"entry","data":{"kind":"start","containerId":"loop"}},
                {"id":"slow","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":agent_ref(),"modelId":"anthropic/claude-sonnet-4"},"prompt":"must never reach the agent"}}},
                {"id":"writer","data":{"kind":"script","containerId":"loop","scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":code},"outputs":[{"name":"result","valueType":"string"}],"timeoutMs":8000,"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}}}},
                {"id":"exit","data":{"kind":"loopExit","containerId":"loop"}},
                {"id":"out","data":{"kind":"output","outputs":[{"name":"result","variableSelector":["loop","result"]}]}}
            ],
            "edges":[
                {"source":"start","target":"loop"},{"source":"loop","target":"out"},
                {"source":"entry","target":"slow"},{"source":"entry","target":"writer"},
                {"source":"writer","target":"exit"}
            ]
        });
        let published = Published::new_local(&setup, graph.to_string())?;
        let gate = published.package_root.join("hold_session_new");
        fs::write(&gate, "")?;
        fs::write(published.package_root.join("observe_session_close"), "")?;
        let run = published.start_run(None)?;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let detail = published.detail(&run)?;
                if detail.nodes.iter().any(|node| {
                    node.node_id == "slow" && node.status == WorkflowNodeStatus::Cancelled
                }) {
                    fs::remove_file(&gate)?;
                    return Ok::<_, TestError>(());
                }
                if detail.run.status == WorkflowRunStatus::Failed {
                    return Err(format!("loop failed before break: {:?}", detail.nodes).into());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        published.settle(&run, WorkflowRunStatus::Succeeded).await?;
        let calls = acp_calls(&published.package_root);
        assert!(
            calls.iter().any(|call| call.starts_with("session/close ")),
            "{calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call.starts_with("session/prompt ")),
            "{calls:?}"
        );
        Ok(())
    })
}
