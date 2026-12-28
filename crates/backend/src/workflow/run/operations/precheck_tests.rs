//! Dependency prechecks on the start, restart, and resume paths.
//!
//! A run freezes its graph and the Skill placements it deploys with when it is created, so the only
//! way to prove that beginning scheduling notices a dependency that disappeared afterwards is to
//! install a real Skill plugin, bind it in a published graph, create the run, uninstall the plugin
//! through the plugin use case, and then start or restart that same run through the public
//! interface.

use super::WorkflowRuns;
use crate::Backend;
use crate::test_backend::backend_paths;
use crate::workflow::run::test_fixture::{SeededWorkflow, seeded_workflow};
use ora_application::{WorkflowRepository, WorkflowRunEngineRepository, WorkflowRunRepository};
use ora_contracts::{
    CancelWorkflowRunRequest, CreateWorkflowRunRequest, GetPluginConfigurationRequest,
    ImportPluginRequest, PluginDataDisposition, PluginSettingValue, PluginSettingValueSource,
    PublicError, RestartWorkflowRunRequest, ResumeWorkflowRunRequest,
    SavePluginConfigurationRequest, StartWorkflowRunRequest, UninstallPluginRequest,
    WorkflowLocalSkillReadFailedParams, WorkflowMcpNotFoundParams, WorkflowRunLocale,
    WorkflowRunStatus, WorkflowScriptInterpreterNotFoundParams, WorkflowSkillAmbiguousParams,
    WorkflowSkillNotFoundParams,
};
use pretty_assertions::assert_eq;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// A published graph whose only agent node binds one Skill under a user-visible title.
const SKILL_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"reviewer","data":{"kind":"agent","title":"Code review","agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"official/ora-space.opencode","modelId":"m"},"prompt":"review","skills":[{"skillId":"code_review","enabled":true}]}}}
],"edges":[{"source":"start","target":"reviewer"}]}"#;

/// The same node shape, binding one MCP plugin instead of a Skill.
const MCP_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"reviewer","data":{"kind":"agent","title":"Code review","agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"official/ora-space.opencode","modelId":"m"},"prompt":"review","mcps":[{"mcpId":"local/github","enabled":true}]}}}
],"edges":[{"source":"start","target":"reviewer"}]}"#;

/// A frozen pending run stays visible after editing/publishing a different snapshot,
/// and a cancelled run no longer contributes to asset removal impact.
#[tokio::test]
async fn asset_impact_reads_frozen_skill_and_agent_identity() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let cancelled = fixture.create_run();
    fixture.start_and_settle(&cancelled).await;
    let pending = fixture.create_run();
    fixture.publish_target(MCP_GRAPH);
    let same_named_local = fixture
        .backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: "code_review".into(),
            description: "Same name, different identity".into(),
            content: Some("Local review instructions".into()),
        })
        .unwrap()
        .skill;

    let response = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec!["official/ora-space.opencode".into()],
            skill_ids: vec!["plugin:local/review-pack:code_review".into()],
        })
        .unwrap();
    assert_eq!(
        response
            .runs
            .iter()
            .map(|run| (run.run_id.clone(), run.node_titles.clone()))
            .collect::<Vec<_>>(),
        vec![(pending, vec!["Code review".to_string()])]
    );
    assert_eq!(response.unreadable, 0);
    let skill_only = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec![],
            skill_ids: vec!["plugin:local/review-pack:code_review".into()],
        })
        .unwrap();
    assert_eq!(skill_only, response);
    let local_only = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec![],
            skill_ids: vec![same_named_local.id],
        })
        .unwrap();
    assert_eq!(
        local_only,
        ora_contracts::GetWorkflowAssetImpactResponse {
            runs: vec![],
            unreadable: 0,
        },
    );
}

/// Legacy or incomplete preferences cannot bind an Agent, but actual bindings still count.
#[tokio::test]
async fn asset_impact_ignores_incomplete_preferences_until_bound() {
    let fixture = Fixture::open(&MCP_GRAPH.replace(r#""modelId":"m""#, r#""modelId":" @auto ""#));
    let run = fixture.create_run();
    let impact = |id: &str| {
        fixture
            .runs
            .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
                plugin_ids: vec![id.to_owned()],
                skill_ids: vec![],
            })
            .unwrap()
    };
    assert_eq!(impact("official/ora-space.opencode").runs.len(), 0);
    assert_eq!(impact("local/github").runs.len(), 1);
    let repo = ora_db::SqliteWorkflowRunEngineRepository::new(fixture.runs.pool.clone());
    let run_id = ora_domain::WorkflowRunId::new(&run);
    let context = repo.find_execution_context(&run_id).unwrap().unwrap();
    repo.start_run(
        &run_id,
        &ora_application::NodeRunToStart {
            id: ora_domain::WorkflowNodeRunId::new("bound-reviewer"),
            scope_id: context.root_scope_id,
            node_id: "reviewer".into(),
            node_type: "agent".into(),
            input: None,
            iteration: None,
        },
        50,
    )
    .unwrap();
    let db = rusqlite::Connection::open(fixture.temporary.path().join("ora.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE workflow_node_runs SET payload=?1 WHERE id='bound-reviewer'",
            [r#"{"effectiveExecutor":{"agentCli":"local/bound","modelId":"working"}}"#]
        )
        .unwrap(),
        1
    );
    assert_eq!(impact("local/bound").runs.len(), 1);
    assert_eq!(impact("official/ora-space.opencode").runs.len(), 0);
}

/// A corrupt active payload contributes uncertainty without discarding confirmed matches.
#[tokio::test]
async fn asset_impact_preserves_confirmed_matches_when_payload_is_unreadable() {
    let fixture = Fixture::open(&SKILL_GRAPH.replace(
        "official/ora-space.opencode",
        " official/ora-space.opencode ",
    ));
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let confirmed = fixture.create_run();
    let corrupt = fixture.create_run();
    let conn = rusqlite::Connection::open(fixture.temporary.path().join("ora.sqlite3")).unwrap();
    conn.execute(
        "UPDATE workflow_runs SET payload = '{not-json' WHERE id = ?1",
        rusqlite::params![corrupt],
    )
    .unwrap();
    drop(conn);
    let response = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec![],
            skill_ids: vec!["plugin:local/review-pack:code_review".into()],
        })
        .unwrap();
    assert_eq!(response.unreadable, 1);
    assert_eq!(
        response
            .runs
            .into_iter()
            .map(|run| run.run_id)
            .collect::<Vec<_>>(),
        vec![confirmed]
    );
    let agents = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec!["official/ora-space.opencode".into()],
            skill_ids: vec![],
        })
        .unwrap();
    assert_eq!(agents.runs.len(), 2);
}

/// MCP selections and local Skill IDs remain visible for a running workflow.
#[tokio::test]
async fn asset_impact_includes_mcp_and_local_skill_targets() {
    let graph = MCP_GRAPH.replace(
        r#""mcps":[{"mcpId":"local/github","enabled":true}]"#,
        r#""mcps":[{"mcpId":"local/github","enabled":true}],"skills":[{"skillId":"code_review","enabled":true}]"#,
    );
    let fixture = Fixture::open(&graph);
    let skill = fixture
        .backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: "code_review".into(),
            description: "Local review".into(),
            content: Some("Review instructions".into()),
        })
        .unwrap()
        .skill;
    let run = fixture.create_run();
    // Persist the engine's start transition without dispatching the next node, so the
    // impact query observes a running workflow deterministically.
    let repository = ora_db::SqliteWorkflowRunEngineRepository::new(fixture.runs.pool.clone());
    let run_id = ora_domain::WorkflowRunId::new(&run);
    let context = repository.find_execution_context(&run_id).unwrap().unwrap();
    assert_eq!(
        repository
            .start_run(
                &run_id,
                &ora_application::NodeRunToStart {
                    id: ora_domain::WorkflowNodeRunId::new("asset-impact-start"),
                    scope_id: context.root_scope_id,
                    node_id: "start".into(),
                    node_type: "start".into(),
                    input: None,
                    iteration: None,
                },
                50,
            )
            .unwrap(),
        ora_application::StartWorkflowRunResult::Started,
    );
    let by_mcp = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec!["local/github".into()],
            skill_ids: vec![],
        })
        .unwrap();
    let by_skill = fixture
        .runs
        .asset_impact(ora_contracts::GetWorkflowAssetImpactRequest {
            plugin_ids: vec![],
            skill_ids: vec![skill.id],
        })
        .unwrap();
    assert_eq!(by_mcp, by_skill);
    assert_eq!(
        by_skill
            .runs
            .into_iter()
            .map(|impact| impact.run_id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    assert_eq!(by_skill.unreadable, 0);
}

/// A published graph whose only execution node is a titled Script node.
const SCRIPT_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"lint","data":{"kind":"script","title":"Run linter","scriptConfig":{
        "runtime":"python",
        "source":{"kind":"inline","code":"def main(inputs):\n  return {}"},
        "outputs":[],
        "timeoutMs":5000,
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
    }}}
],"edges":[{"source":"start","target":"lint"}]}"#;

/// A second published script graph with a different runtime for snapshot-switch resume checks.
const SCRIPT_GRAPH_BASH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"lint","data":{"kind":"script","title":"Shell check","scriptConfig":{
        "runtime":"bash",
        "source":{"kind":"inline","code":"echo ok"},
        "outputs":[],
        "timeoutMs":5000,
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
    }}}
],"edges":[{"source":"start","target":"lint"}]}"#;

/// One backend, one published workflow, and the run use cases every test drives.
struct Fixture {
    temporary: TempDir,
    backend: Backend,
    runs: Arc<WorkflowRuns>,
    seeded: SeededWorkflow,
}

impl Fixture {
    /// Opens a composed backend and seeds a project, workflow, and published snapshot.
    fn open(graph: &str) -> Self {
        Self::open_with_graph(|_| graph.to_owned())
    }

    /// Builds the graph after installing dependencies whose catalog IDs are generated locally.
    fn open_with_graph(build_graph: impl FnOnce(&Backend) -> String) -> Self {
        let temporary = TempDir::new().expect("run fixture");
        let backend = Backend::open(backend_paths(temporary.path(), temporary.path()))
            .expect("backend composition");
        let runs = backend.workflow_runs();
        let seeded = seeded_workflow(&temporary, &runs.pool, &build_graph(&backend));
        Self {
            temporary,
            backend,
            runs,
            seeded,
        }
    }

    /// Creates the run the way the run screen does: through the public create use case.
    fn create_run(&self) -> String {
        self.runs
            .create(CreateWorkflowRunRequest {
                workspace_id: self.seeded.workspace_id.clone(),
                workflow_id: self.seeded.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .expect("create run from the published snapshot")
            .run
            .id
            .clone()
    }

    /// Starts a run and leaves it restartable, so later steps do not race the dispatched node.
    async fn start_and_settle(&self, run_id: &str) {
        self.runs
            .start(StartWorkflowRunRequest {
                run_id: run_id.to_string(),
            })
            .expect("start with every dependency installed");
        let cancelled = self
            .runs
            .cancel(CancelWorkflowRunRequest {
                run_id: run_id.to_string(),
            })
            .await
            .expect("cancel the started run");
        assert_eq!(
            cancelled.run.status,
            WorkflowRunStatus::Cancelled,
            "the run must be restartable before the dependency of the next step changes"
        );
    }

    /// Returns the public run and node state before or after a scheduling attempt.
    fn get(&self, run_id: &str) -> ora_contracts::GetWorkflowRunResponse {
        self.runs
            .get(ora_contracts::GetWorkflowRunRequest {
                run_id: run_id.to_string(),
            })
            .unwrap()
    }

    /// Publishes the graph a resume explicitly selects, leaving the existing run on v1.
    fn publish_target(&self, graph: &str) {
        let repository = ora_db::SqliteWorkflowRepository::new(self.runs.pool.clone());
        let workflow = ora_domain::WorkflowId::new(&self.seeded.workflow_id);
        assert!(matches!(
            repository
                .update_draft(&workflow, graph.to_string(), 30)
                .unwrap(),
            ora_application::UpdateDraftResult::Updated(_)
        ));
        assert!(matches!(
            repository
                .publish_snapshot(
                    &workflow,
                    ora_domain::WorkflowSnapshotId::new("snapshot-2"),
                    "v2".into(),
                    31
                )
                .unwrap(),
            ora_application::PublishSnapshotResult::Published(_)
        ));
    }

    /// Installs the Skill plugin the graph binds through the real local-archive import.
    async fn install_skill_plugin(&self, plugin: &str, skill: &str) {
        let _trace = crate::test_backend::trace_logging_guard();
        let archive = skill_plugin_archive(self.temporary.path(), plugin, skill);
        self.backend
            .plugins()
            .import(ImportPluginRequest {
                path: archive.to_string_lossy().into_owned(),
                hook_execution_acknowledged: false,
            })
            .await
            .expect("import the skill plugin");
    }

    /// Removes the installed package and its catalog projection, as the plugin market does.
    async fn uninstall_plugin(&self, plugin_id: &str) {
        self.backend
            .plugins()
            .uninstall(UninstallPluginRequest {
                plugin_id: plugin_id.to_string(),
                data_disposition: PluginDataDisposition::Delete,
                hook_execution_acknowledged: false,
            })
            .await
            .expect("uninstall the plugin");
    }
}

/// Writes one Skill plugin release archive so the import path installs and catalogs its Skill.
fn skill_plugin_archive(directory: &Path, plugin: &str, skill: &str) -> PathBuf {
    let archive = directory.join(format!("{plugin}.orax"));
    let manifest = format!(
        "resolver = 1\nidentifier = \"{plugin}\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Skill fixture\"\n"
    );
    let mut writer = ZipWriter::new(File::create(&archive).expect("create skill archive"));
    let options = SimpleFileOptions::default();
    writer
        .start_file("orax.toml", options)
        .expect("write manifest");
    writer
        .write_all(manifest.as_bytes())
        .expect("write manifest");
    writer
        .start_file(format!("assets/{skill}/SKILL.md"), options)
        .expect("write skill manifest");
    writer
        .write_all(
            format!("---\nname: {skill}\ndescription: fixture skill\n---\n\nReview the change.\n")
                .as_bytes(),
        )
        .expect("write skill manifest");
    writer.finish().expect("finish skill archive");
    archive
}

/// Installs a valid MCP with an unset required setting through the live plugin host.
/// Settings and command readiness belong to session setup, while scheduling requires the package.
async fn install_mcp_package(fixture: &Fixture) {
    let _trace = crate::test_backend::trace_logging_guard();
    let archive = fixture.temporary.path().join("github.orax");
    let mut writer = ZipWriter::new(File::create(&archive).unwrap());
    let options = SimpleFileOptions::default();
    writer.start_file("orax.toml", options).unwrap();
    writer
        .write_all(
            br#"resolver = 1
identifier = "github"
kind = "mcp"
version = "1.0.0"
description = "MCP fixture"
"#,
        )
        .unwrap();
    writer.start_file("assets/config.json", options).unwrap();
    writer.write_all(br#"{"schemaVersion":1,"settings":{"apiKey":{"type":"string","title":"API key","description":"Required credential","required":true}},"transport":{"type":"stdio","command":"assets/server","env":{"API_KEY":{"setting":"apiKey"}}}}"#).unwrap();
    writer
        .start_file("assets/server", options.unix_permissions(0o755))
        .unwrap();
    writer
        .write_all(b"#!/nonexistent-ora-test-interpreter\n")
        .unwrap();
    drop(writer.finish().unwrap());
    let installed = fixture
        .backend
        .plugins()
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import the MCP package");
    assert_eq!(installed.plugin_id, "local/github");
}

/// Uninstalling the Skill plugin a frozen run declares blocks both start and restart, and
/// re-installing it makes the same frozen run startable again.
#[tokio::test]
async fn a_removed_skill_plugin_blocks_start_and_restart() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;

    fixture.uninstall_plugin("local/review-pack").await;

    let restart_error = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err("a restart must not bypass the dependency precheck");
    assert_eq!(
        restart_error.public_error(),
        &PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            skill_id: "code_review".to_string(),
            local_skill_name: None,
        }))
    );

    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    fixture
        .runs
        .restart(RestartWorkflowRunRequest { run_id })
        .expect("restart once the Skill plugin is installed again");
}

/// A run that never started is rejected by the same precheck, so `start` cannot be used to run a
/// graph whose Skill plugin is gone.
#[tokio::test]
async fn a_removed_skill_plugin_blocks_a_pending_start() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let run_id = fixture.create_run();
    fixture.uninstall_plugin("local/review-pack").await;

    let error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err("a start must not bypass the dependency precheck");
    assert_eq!(
        error.public_error(),
        &PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            skill_id: "code_review".to_string(),
            local_skill_name: None,
        }))
    );

    // The rejected start left the run untouched, so it is still the same pending run.
    let run = fixture
        .runs
        .get(ora_contracts::GetWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("load the rejected run")
        .run;
    assert_eq!(run.status, WorkflowRunStatus::Pending);

    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    fixture
        .runs
        .start(StartWorkflowRunRequest { run_id })
        .expect("start once the Skill plugin is installed again");
}

/// Resuming a stopped run re-executes nodes, so it validates the same dependencies a restart does
/// and cannot be used to route around a removed Skill plugin.
#[tokio::test]
async fn a_removed_skill_plugin_blocks_a_resume() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture.uninstall_plugin("local/review-pack").await;

    let error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err("a resume must not bypass the dependency precheck");
    assert_eq!(
        error.public_error(),
        &PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            skill_id: "code_review".to_string(),
            local_skill_name: None,
        }))
    );

    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,
            run_id,
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect("resume once the Skill plugin is installed again");
}

/// An idempotent start of an already running run answers with the run instead of turning a
/// dependency that disappeared mid-run into an error.
#[tokio::test]
async fn an_idempotent_start_is_not_turned_into_a_dependency_error() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let run_id = fixture.create_run();
    fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("start with every dependency installed");

    fixture.uninstall_plugin("local/review-pack").await;
    let answered = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect("an already started run answers with its current state");
    assert_eq!(answered.run.status, WorkflowRunStatus::Running);
    let error = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err("a running run cannot restart");
    assert_eq!(error.public_error().code(), "workflow_run_not_restartable");

    fixture
        .runs
        .cancel(CancelWorkflowRunRequest { run_id })
        .await
        .expect("cancel the started run so the fixture cannot outlive its runtime");
}

/// The MCP plugin an agent node declares is checked before scheduling, and installing that plugin
/// makes the same pending run startable.
#[tokio::test]
async fn a_missing_mcp_plugin_blocks_start() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.uninstall_plugin("local/github").await;

    let error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err("a start must not schedule a node whose MCP plugin is gone");
    assert_eq!(
        error.public_error(),
        &PublicError::WorkflowMcpNotFound(Box::new(WorkflowMcpNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            mcp_id: "local/github".to_string(),
        }))
    );

    assert_eq!(fixture.get(&run_id).run.status, WorkflowRunStatus::Pending);
    install_mcp_package(&fixture).await;
    fixture
        .runs
        .start(StartWorkflowRunRequest { run_id })
        .expect("start once the MCP plugin is installed");
}

/// Uninstall after cancellation must preserve the run and prevent both routes back to dispatch.
#[tokio::test]
async fn removed_mcp_blocks_restart_and_same_snapshot_resume() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture.uninstall_plugin("local/github").await;
    let before = fixture.get(&run_id).run;

    let restart = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();
    assert_eq!(restart.public_error().code(), "workflow_mcp_not_found");
    assert_eq!(fixture.get(&run_id).run, before);
    let resume = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .unwrap_err();
    assert_eq!(resume.public_error(), restart.public_error());
    assert_eq!(fixture.get(&run_id).run, before);
}

/// Disabling a binding removes that MCP from the set of scheduling prerequisites.
#[tokio::test]
async fn a_disabled_missing_mcp_allows_start() {
    let graph = MCP_GRAPH.replace(
        r#""mcpId":"local/github","enabled":true"#,
        r#""mcpId":"local/github","enabled":false"#,
    );
    let fixture = Fixture::open(&graph);
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
}

/// A package with the selected id must actually provide a usable MCP.
#[tokio::test]
async fn a_skill_plugin_with_the_selected_mcp_id_blocks_start() {
    let fixture = Fixture::open(MCP_GRAPH);
    fixture.install_skill_plugin("github", "code_review").await;
    let run_id = fixture.create_run();
    let error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();
    assert_eq!(error.public_error().code(), "workflow_mcp_not_found");
    assert_eq!(fixture.get(&run_id).run.status, WorkflowRunStatus::Pending);
}

/// Reject an incomplete target snapshot before replacing any failed attempts.
#[tokio::test]
async fn incomplete_executor_prevents_resume() {
    let original = MCP_GRAPH.replace(r#""enabled":true"#, r#""enabled":false"#);
    let fixture = Fixture::open(&original);
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    let before = fixture.get(&run_id);
    fixture.publish_target(&original.replace(r#""modelId":"m""#, r#""modelId":"""#));
    let error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            run_id: run_id.clone(),
            rollback_confirmation: None,
            rollback: None,
            snapshot_id: Some("snapshot-2".into()),
            script_confirmation_fingerprint: None,
        })
        .unwrap_err();
    assert_eq!(error.public_error().code(), "workflow_executor_required");
    assert_eq!(fixture.get(&run_id).nodes, before.nodes);
}

/// Both kinds of missing target dependency must be refused before a real checkpoint restore.
#[tokio::test]
async fn target_dependencies_are_checked_before_checkpoint_rollback() {
    for (target, expected) in [
        (MCP_GRAPH, "workflow_mcp_not_found"),
        (SKILL_GRAPH, "workflow_skill_not_found"),
    ] {
        let original = MCP_GRAPH.replace(
            r#""mcpId":"local/github","enabled":true"#,
            r#""mcpId":"local/github","enabled":false"#,
        );
        let fixture = Fixture::open(&original);
        let workspace = crate::workflow::run::test_fixture::init_git_workspace(&fixture.temporary);
        let run_id = fixture.create_run();
        fixture.start_and_settle(&run_id).await;
        let region = crate::worktree_admission::WorktreeRegion::resolve(&workspace).unwrap();
        let gate = fixture.runs.worktree_admission_for_test();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if gate
                    .try_exclusive(
                        region.clone(),
                        crate::worktree_admission::Holder {
                            kind: "run",
                            id: "precheck-test".into(),
                            name: "precheck-test".into(),
                            status: "recovering",
                        },
                    )
                    .is_ok()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect(
            "cancelled agent driver must settle before testing independent dependency precheck",
        );
        let before = fixture.get(&run_id);
        let node = before
            .nodes
            .iter()
            .find(|node| node.node_id == "reviewer")
            .unwrap();
        super::super::checkpoint::record_pre_node_checkpoint(
            &ora_db::SqliteWorkflowRunEngineRepository::new(fixture.runs.pool.clone()),
            &workspace,
            &ora_domain::WorkflowRunId::new(&run_id),
            "reviewer",
            &ora_domain::WorkflowNodeRunId::new(&node.id),
            &fixture.seeded.snapshot_id,
            95,
        )
        .unwrap();
        let file = workspace.join("README.md");
        std::fs::write(&file, "unsaved work").unwrap();
        fixture.publish_target(target);
        let request = ResumeWorkflowRunRequest {
            rollback_confirmation: fixture
                .runs
                .confirm_resume_for_test(&run_id, ora_contracts::ResumeRollbackMode::Checkpoint),

            run_id: run_id.clone(),
            rollback: Some(ora_contracts::ResumeRollbackMode::Checkpoint),
            snapshot_id: Some("snapshot-2".to_owned()),
            script_confirmation_fingerprint: None,
        };
        let error = fixture
            .runs
            .resume_from_failure(request.clone())
            .unwrap_err();
        assert_eq!(error.public_error().code(), expected);
        assert_eq!(fixture.get(&run_id).run, before.run);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "unsaved work");

        // A successful retry proves the selected checkpoint really could overwrite the file.
        if target == MCP_GRAPH {
            install_mcp_package(&fixture).await;
        } else {
            fixture
                .install_skill_plugin("review-pack", "code_review")
                .await;
        }
        let resumed = fixture.runs.resume_from_failure(request).unwrap();
        assert_eq!(resumed.run.snapshot_id, "snapshot-2");
        assert_eq!(
            std::fs::read_to_string(file)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["seed"]
        );
    }
}

/// Switching versions freezes catalog-resolved skill bindings for the target snapshot without
/// requiring any Effect declaration or workspace package paths.
#[tokio::test]
async fn switched_receipt_freezes_catalog_skill_bindings_without_workspace_paths() {
    let original = SKILL_GRAPH.replace(
        r#""skillId":"code_review","enabled":true"#,
        r#""skillId":"code_review","enabled":false"#,
    );
    let fixture = Fixture::open(&original);
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    fixture.publish_target(SKILL_GRAPH);
    let resumed = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: Some("snapshot-2".to_owned()),
            script_confirmation_fingerprint: None,
        })
        .unwrap();
    assert_eq!(resumed.run.snapshot_id, "snapshot-2");
    let row = ora_db::SqliteWorkflowRunRepository::new(fixture.runs.pool.clone())
        .find_run(&ora_domain::WorkflowRunId::new(run_id))
        .unwrap()
        .unwrap();
    let payload: ora_application::WorkflowRunPayload =
        serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
    let bindings = payload.skill_receipt.bindings_for_node("reviewer");
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].skill_id, "code_review");
    assert_eq!(
        bindings[0].catalog_skill_id.as_deref(),
        Some("plugin:local/review-pack:code_review")
    );
    assert_eq!(bindings[0].invocation_name, "code-review");
}

/// Uninstalling the Skill plugin a run froze must block start, restart, and same-snapshot resume
/// even when a same-named local Skill is created afterwards.
#[tokio::test]
async fn removed_plugin_skill_does_not_fall_back_to_same_named_local_skill() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture.uninstall_plugin("local/review-pack").await;

    fixture
        .backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: "code_review".to_string(),
            description: "Local impostor".to_string(),
            content: Some("Local instructions".to_string()),
        })
        .expect("create same-named local skill");

    let restart_error = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err(
            "restart must reject missing frozen plugin skill despite same-named local skill",
        );
    assert_eq!(
        restart_error.public_error(),
        &PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            skill_id: "code_review".to_string(),
            local_skill_name: None,
        }))
    );

    let resume_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err(
            "resume must reject missing frozen plugin skill despite same-named local skill",
        );
    assert_eq!(resume_error.public_error(), restart_error.public_error());

    // Re-installing the frozen plugin restores the exact catalog ID and allows restart again.
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    fixture
        .runs
        .restart(RestartWorkflowRunRequest { run_id })
        .expect("restart succeeds once original plugin skill returns");
}

/// Recovery compares catalog IDs even when the published graph used a portable reference.
#[tokio::test]
async fn unavailable_frozen_local_skill_reports_catalog_id_on_restart_and_resume() {
    for reference in [
        Some("local:code_review"),
        Some("code_review"),
        Some("ns:code_review"),
        None,
    ] {
        let fixture = Fixture::open(SKILL_GRAPH);
        let local = fixture
            .backend
            .skills()
            .create(ora_contracts::CreateSkillRequest {
                name: "code_review".into(),
                description: "Local review".into(),
                content: Some("Review instructions".into()),
            })
            .unwrap()
            .skill;
        let skill_ref = reference.unwrap_or(&local.id);
        fixture.publish_target(&SKILL_GRAPH.replace("code_review", skill_ref));
        let run_id = fixture.create_run();
        assert_eq!(fixture.get(&run_id).run.snapshot_id, "snapshot-2");
        fixture.start_and_settle(&run_id).await;
        // Leave the catalog row intact so the UI must recognize the same unavailable Skill.
        std::fs::remove_file(
            fixture
                .temporary
                .path()
                .join("atoms")
                .join("skills")
                .join("code_review")
                .join("SKILL.md"),
        )
        .unwrap();
        let expected = PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".into(),
            node_title: "Code review".into(),
            skill_id: local.id.clone(),
            local_skill_name: Some("code_review".into()),
        }));
        let restart = fixture
            .runs
            .restart(RestartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap_err();
        assert_eq!(restart.public_error(), &expected, "{skill_ref}");
        let resume = fixture
            .runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id,
                rollback_confirmation: None,
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert_eq!(resume.public_error(), &expected, "{skill_ref}");
    }
}

fn create_review_skill(backend: &Backend, name: &str) -> String {
    backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: name.into(),
            description: "Local review".into(),
            content: Some("Review instructions".into()),
        })
        .unwrap()
        .skill
        .id
}

// None in the first column selects the actual catalog UUID assigned by the fixture.
const REVIEW_REFERENCES: [(Option<&str>, Option<&str>); 4] = [
    (Some("local:code_review"), Some("code_review")),
    (Some("code_review"), None),
    (Some("ns:code_review"), None),
    (None, Some("code_review")),
];

/// Only the target Skill is unavailable. Neither the source spelling nor its frozen ID
/// can satisfy the error assertion, including when the target itself uses a UUID.
#[tokio::test]
async fn switched_snapshot_reports_the_distinct_target_skill_reference() {
    for (reference, expected_name) in REVIEW_REFERENCES {
        let fixture = Fixture::open(&SKILL_GRAPH.replace("code_review", "local:source_review"));
        let source_id = create_review_skill(&fixture.backend, "source_review");
        let run_id = fixture.create_run();
        fixture.start_and_settle(&run_id).await;

        let row = ora_db::SqliteWorkflowRunRepository::new(fixture.runs.pool.clone())
            .find_run(&ora_domain::WorkflowRunId::new(&run_id))
            .unwrap()
            .unwrap();
        let payload: ora_application::WorkflowRunPayload =
            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
        let bindings = payload.skill_receipt.bindings_for_node("reviewer");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].skill_id, "local:source_review");
        assert_eq!(
            bindings[0].catalog_skill_id.as_deref(),
            Some(source_id.as_str())
        );

        let target_id = create_review_skill(&fixture.backend, "code_review");
        let target_ref = reference.unwrap_or(&target_id);
        assert_ne!(target_ref, source_id);
        fixture.publish_target(
            &SKILL_GRAPH
                .replace("code_review", target_ref)
                .replace("Code review", "Target review"),
        );
        std::fs::remove_file(
            fixture
                .temporary
                .path()
                .join("atoms")
                .join("skills")
                .join("code_review")
                .join("SKILL.md"),
        )
        .unwrap();

        let error = fixture
            .runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id,
                rollback_confirmation: None,
                rollback: None,
                snapshot_id: Some("snapshot-2".into()),
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
                node_id: "reviewer".into(),
                node_title: "Target review".into(),
                skill_id: target_ref.into(),
                local_skill_name: expected_name.map(str::to_owned),
            })),
            "{target_ref}"
        );
    }
}

/// A switched snapshot and a legacy receipt both lack an applicable frozen catalog ID.
#[tokio::test]
async fn unavailable_local_skill_without_frozen_id_reports_original_reference() {
    for (reference, expected_name) in REVIEW_REFERENCES {
        let mut skill_ref = String::new();
        let fixture = Fixture::open_with_graph(|backend| {
            let id = create_review_skill(backend, "code_review");
            skill_ref = reference.unwrap_or(&id).to_owned();
            SKILL_GRAPH.replace("code_review", &skill_ref)
        });
        assert_unfrozen_skill_errors(fixture, &skill_ref, expected_name).await;
    }
}

/// Exercises both the target graph and a legacy receipt with the same original spelling.
async fn assert_unfrozen_skill_errors(
    fixture: Fixture,
    skill_ref: &str,
    expected_name: Option<&str>,
) {
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture.publish_target(
        &SKILL_GRAPH
            .replace("code_review", skill_ref)
            .replace("Code review", "Target review"),
    );
    std::fs::remove_file(
        fixture
            .temporary
            .path()
            .join("atoms")
            .join("skills")
            .join("code_review")
            .join("SKILL.md"),
    )
    .unwrap();
    let resume = |snapshot_id| {
        fixture
            .runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run_id.clone(),
                rollback_confirmation: None,
                rollback: None,
                snapshot_id,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err()
    };
    let expected = |title: &str| {
        PublicError::WorkflowSkillNotFound(Box::new(WorkflowSkillNotFoundParams {
            node_id: "reviewer".into(),
            node_title: title.into(),
            skill_id: skill_ref.into(),
            local_skill_name: expected_name.map(str::to_owned),
        }))
    };
    // The target must not inherit the original receipt's ID even for the same reference.
    assert_eq!(
        resume(Some("snapshot-2".into())).public_error(),
        &expected("Target review")
    );

    // Simulate a legacy receipt without changing the original graph or its other bindings.
    let conn = rusqlite::Connection::open(fixture.temporary.path().join("ora.sqlite3")).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE workflow_runs SET payload = json_remove(payload, '$.skillMaterialization.bindings[0].catalogSkillId')
             WHERE id = ?1 AND json_extract(payload, '$.skillMaterialization.bindings[0].catalogSkillId') IS NOT NULL",
            [&run_id],
        )
        .unwrap(),
        1
    );
    drop(conn);
    assert_eq!(resume(None).public_error(), &expected("Code review"));
    let restart = fixture
        .runs
        .restart(RestartWorkflowRunRequest { run_id })
        .unwrap_err();
    assert_eq!(restart.public_error(), &expected("Code review"));
}

/// A filesystem read failure at a frozen local Skill blocks both recovery paths with its own error.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn unreadable_frozen_local_skill_rejects_restart_and_resume() {
    let graph = SKILL_GRAPH.replace(
        r#""skillId":"code_review""#,
        r#""skillId":"local:code_review""#,
    );
    let fixture = Fixture::open(&graph);
    let local = fixture
        .backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: "code_review".to_string(),
            description: "Review the changes".to_string(),
            content: Some("Review instructions".to_string()),
        })
        .expect("create the local skill")
        .skill;
    let run_id = fixture.create_run();
    let row = ora_db::SqliteWorkflowRunRepository::new(fixture.runs.pool.clone())
        .find_run(&ora_domain::WorkflowRunId::new(&run_id))
        .unwrap()
        .unwrap();
    let payload: ora_application::WorkflowRunPayload =
        serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
    let bindings = payload.skill_receipt.bindings_for_node("reviewer");
    assert_eq!(
        bindings[0].catalog_skill_id.as_deref(),
        Some(local.id.as_str())
    );
    fixture.start_and_settle(&run_id).await;

    let manifest = fixture
        .temporary
        .path()
        .join("atoms")
        .join("skills")
        .join("code_review")
        .join("SKILL.md");
    #[cfg(windows)]
    let manifest_lock = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&manifest)
            .expect("exclusively lock SKILL.md on Windows")
    };
    #[cfg(unix)]
    let manifest_bytes = {
        let bytes = std::fs::read(&manifest).expect("read original manifest");
        std::fs::remove_file(&manifest).expect("remove readable manifest");
        std::os::unix::fs::symlink(&manifest, &manifest).expect("make SKILL.md unreadable");
        bytes
    };

    let expected =
        PublicError::WorkflowLocalSkillReadFailed(Box::new(WorkflowLocalSkillReadFailedParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            local_skill_name: "code_review".to_string(),
        }));
    let restart = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .expect_err("restart must refuse the unreadable package");
    assert_eq!(restart.public_error(), &expected);
    let resume = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            run_id: run_id.clone(),
            rollback_confirmation: None,
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err("resume must refuse the unreadable package");
    assert_eq!(resume.public_error(), &expected);
    assert_eq!(
        fixture.get(&run_id).run.status,
        WorkflowRunStatus::Cancelled
    );

    #[cfg(windows)]
    drop(manifest_lock);
    #[cfg(unix)]
    {
        std::fs::remove_file(&manifest).expect("remove the cyclic link");
        std::fs::write(&manifest, manifest_bytes).expect("restore the readable manifest");
    }
    fixture
        .runs
        .restart(RestartWorkflowRunRequest { run_id })
        .expect("the same run can restart when its Skill is readable");
}

/// Scheduling accepts an installed, unconfigured MCP and keeps a running start idempotent
/// when that MCP is subsequently removed.
#[tokio::test]
async fn start_with_an_unconfigured_mcp_stays_idempotent_after_uninstall() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    let request = StartWorkflowRunRequest {
        run_id: run_id.clone(),
    };
    assert_eq!(
        fixture.runs.start(request.clone()).unwrap().run.status,
        WorkflowRunStatus::Running
    );
    fixture.uninstall_plugin("local/github").await;
    assert_eq!(
        fixture.runs.start(request).unwrap().run.status,
        WorkflowRunStatus::Running
    );
    let restart = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();
    assert_eq!(
        restart.public_error().code(),
        "workflow_run_not_restartable"
    );
    fixture
        .runs
        .cancel(CancelWorkflowRunRequest { run_id })
        .await
        .unwrap();
}

/// A package whose manifest no longer exposes a valid MCP cannot satisfy a frozen binding.
#[tokio::test]
async fn invalid_mcp_package_blocks_pending_start() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    let config = fixture
        .temporary
        .path()
        .join("plugins")
        .join("installed")
        .join("local")
        .join("github")
        .join("1.0.0")
        .join("assets")
        .join("config.json");
    std::fs::write(config, "invalid configuration").unwrap();
    let error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();
    assert_eq!(error.public_error().code(), "workflow_mcp_not_found");
    assert_eq!(fixture.get(&run_id).run.status, WorkflowRunStatus::Pending);
}

/// A blank title cannot identify the node, so the diagnostic carries the node id instead and
/// nothing but the three identity fields reaches the client.
#[tokio::test]
async fn a_blank_node_title_falls_back_to_the_node_id() {
    let graph = MCP_GRAPH.replace(r#""title":"Code review""#, r#""title":"   ""#);
    let fixture = Fixture::open(&graph);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.uninstall_plugin("local/github").await;

    let error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();
    assert_eq!(
        error.public_error(),
        &PublicError::WorkflowMcpNotFound(Box::new(WorkflowMcpNotFoundParams {
            node_id: "reviewer".to_string(),
            node_title: "reviewer".to_string(),
            mcp_id: "local/github".to_string(),
        }))
    );
    // Configuration values, transport arguments, and environment are not part of the diagnostic.
    assert_eq!(
        serde_json::to_value(error.public_error()).unwrap(),
        serde_json::json!({
            "code": "workflow_mcp_not_found",
            "params": {
                "nodeId": "reviewer",
                "nodeTitle": "reviewer",
                "mcpId": "local/github",
            },
        })
    );
    assert_eq!(fixture.get(&run_id).run.status, WorkflowRunStatus::Pending);
}

/// Retained Setting values must stay out of the rejection sent to the client after uninstall.
#[tokio::test]
async fn a_missing_mcp_diagnostic_does_not_expose_retained_settings() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    let plugins = fixture.backend.plugins();
    let request = GetPluginConfigurationRequest {
        plugin_id: "local/github".into(),
    };
    let configuration = plugins
        .get_configuration(request.clone())
        .unwrap()
        .configuration;
    let saved = plugins
        .save_configuration(SavePluginConfigurationRequest {
            plugin_id: request.plugin_id.clone(),
            expected_revision: configuration.revision,
            declaration_fingerprint: configuration.declaration_fingerprint,
            values: [(
                "apiKey".into(),
                PluginSettingValue::String("synthetic-mcp-setting-value".into()),
            )]
            .into(),
            preserve_setting_ids: vec![],
        })
        .unwrap()
        .configuration;
    assert_eq!(saved.settings[0].source, PluginSettingValueSource::Stored);
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: request.plugin_id.clone(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();

    let error = fixture
        .runs
        .start(StartWorkflowRunRequest { run_id })
        .unwrap_err();
    assert_eq!(
        serde_json::to_value(error.public_error()).unwrap(),
        serde_json::json!({
            "code": "workflow_mcp_not_found",
            "params": {
                "nodeId": "reviewer",
                "nodeTitle": "Code review",
                "mcpId": "local/github",
            },
        })
    );

    install_mcp_package(&fixture).await;
    assert_eq!(
        plugins.get_configuration(request).unwrap().configuration,
        saved
    );
}

/// A run that cannot be resumed keeps its original rejection even when a dependency is also
/// missing, so the user is not sent to reinstall a plugin that would not make it resumable.
#[tokio::test]
async fn a_run_that_cannot_resume_reports_that_before_a_missing_dependency() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.uninstall_plugin("local/github").await;

    let error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .unwrap_err();
    assert_eq!(error.public_error().code(), "workflow_run_not_resumable");
    assert_eq!(fixture.get(&run_id).run.status, WorkflowRunStatus::Pending);
}

/// Only the old graph is missing the binding, so selecting the fixed target snapshot must switch
/// instead of failing on the snapshot the run is leaving behind.
#[tokio::test]
async fn a_target_snapshot_without_the_missing_binding_still_switches() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.start_and_settle(&run_id).await;
    fixture.uninstall_plugin("local/github").await;

    // The target graph drops the binding entirely, which repairs the dependency of the switch.
    fixture.publish_target(
        &MCP_GRAPH.replace(r#","mcps":[{"mcpId":"local/github","enabled":true}]"#, ""),
    );
    let resumed = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: None,
            snapshot_id: Some("snapshot-2".to_owned()),
            script_confirmation_fingerprint: None,
        })
        .expect("a target snapshot without the removed binding must be usable");
    assert_eq!(resumed.run.snapshot_id, "snapshot-2");
    assert_eq!(resumed.run.status, WorkflowRunStatus::Running);
    fixture
        .runs
        .cancel(CancelWorkflowRunRequest { run_id })
        .await
        .expect("cancel the switched run so the fixture cannot outlive its runtime");
}

/// Checks persisted node runs at the backend boundary. The desktop E2E observes sessions and ACP
/// with an installed agent.
#[tokio::test]
async fn a_rejected_start_creates_no_node_run() {
    let fixture = Fixture::open(MCP_GRAPH);
    install_mcp_package(&fixture).await;
    let run_id = fixture.create_run();
    fixture.uninstall_plugin("local/github").await;

    fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap_err();

    let detail = fixture.get(&run_id);
    assert_eq!(detail.run.status, WorkflowRunStatus::Pending);
    assert!(
        detail.nodes.is_empty(),
        "a rejected start must not create node-run rows"
    );
    assert!(
        ora_db::SqliteWorkflowRunEngineRepository::new(fixture.runs.pool.clone())
            .list_node_runs(&ora_domain::WorkflowRunId::new(&run_id))
            .unwrap()
            .is_empty(),
        "a rejected start must not create node-run rows"
    );
}

/// Covers owner Decision A and N7 across run creation, legacy-receipt start, and snapshot switch:
/// when a local and a plugin skill share the same bare name, creating a run, starting a run whose
/// receipt lacks a frozen catalog ID, and switching snapshots with the bare name are all rejected
/// with the user-visible `workflow_skill_ambiguous` public error naming the node, reference, and
/// candidates, while referencing a concrete catalog ID succeeds.
#[tokio::test]
async fn ambiguous_bare_skill_name_blocks_create_start_and_snapshot_switch() {
    let disabled = SKILL_GRAPH.replace(
        r#""skillId":"code_review","enabled":true"#,
        r#""skillId":"code_review","enabled":false"#,
    );
    let fixture = Fixture::open(&disabled);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let local_skill = fixture
        .backend
        .skills()
        .create(ora_contracts::CreateSkillRequest {
            name: "code_review".to_string(),
            description: "Local code review".to_string(),
            content: Some("Local instructions".to_string()),
        })
        .expect("create same-named local skill")
        .skill;

    let mut expected_candidates = vec![
        format!("{} (local)", local_skill.id),
        "plugin:local/review-pack:code_review (local/review-pack)".to_string(),
    ];
    expected_candidates.sort();
    let expected_public =
        PublicError::WorkflowSkillAmbiguous(Box::new(WorkflowSkillAmbiguousParams {
            node_id: "reviewer".to_string(),
            node_title: "Code review".to_string(),
            skill_ref: "code_review".to_string(),
            candidates: expected_candidates.clone(),
        }));

    // Create a clean run on snapshot-1 (skill disabled) and settle it before publishing v2.
    let switch_run_id = fixture.create_run();
    fixture.start_and_settle(&switch_run_id).await;

    // 1. Run creation with a bare name matching both local and plugin skills is rejected.
    fixture.publish_target(SKILL_GRAPH);
    let create_error = fixture
        .runs
        .create(CreateWorkflowRunRequest {
            workspace_id: fixture.seeded.workspace_id.clone(),
            workflow_id: fixture.seeded.workflow_id.clone(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: Some("snapshot-2".to_string()),
            kickoff_input: None,
            name: None,
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
        })
        .expect_err("ambiguous bare skill name must block run creation");
    assert_eq!(create_error.public_error(), &expected_public);
    assert_eq!(
        serde_json::to_value(create_error.public_error()).unwrap(),
        serde_json::json!({
            "code": "workflow_skill_ambiguous",
            "params": {
                "nodeId": "reviewer",
                "nodeTitle": "Code review",
                "skillRef": "code_review",
                "candidates": expected_candidates,
            },
        })
    );

    // 2. Snapshot switch onto a graph carrying the ambiguous bare name is also rejected.
    let switch_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: switch_run_id.clone(),
            rollback: None,
            snapshot_id: Some("snapshot-2".to_string()),
            script_confirmation_fingerprint: None,
        })
        .expect_err("ambiguous bare skill name must block snapshot switch");
    assert_eq!(switch_error.public_error(), &expected_public);

    // 3. A pending run with a legacy payload (no frozen `catalogSkillId`) targeting an ambiguous
    // bare name is rejected on start rather than silently picking one skill.
    let legacy_run_id = fixture
        .runs
        .create(CreateWorkflowRunRequest {
            workspace_id: fixture.seeded.workspace_id.clone(),
            workflow_id: fixture.seeded.workflow_id.clone(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: Some(fixture.seeded.snapshot_id.to_string()),
            kickoff_input: None,
            name: None,
            allow_agent_switch: None,
            preferred_agent: None,
            inject_last_failure: None,
        })
        .expect("create pending run on snapshot-1")
        .run
        .id;
    let legacy_conn =
        rusqlite::Connection::open(fixture.temporary.path().join("ora.sqlite3")).unwrap();
    let legacy_payload = r#"{"locale":"en-US","skillMaterialization":{"bindings":[{"nodeId":"reviewer","skillId":"code_review","invocationName":"code-review"}]}}"#;
    legacy_conn
        .execute(
            "UPDATE workflow_runs SET snapshot_id = 'snapshot-2', payload = ?2 WHERE id = ?1",
            rusqlite::params![legacy_run_id, legacy_payload],
        )
        .unwrap();
    drop(legacy_conn);

    let start_error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: legacy_run_id,
        })
        .expect_err("ambiguous bare skill name must block starting a legacy run");
    assert_eq!(start_error.public_error(), &expected_public);

    // 4. Switching to a concrete catalog ID succeeds unambiguously even while both skills exist.
    let explicit_graph = SKILL_GRAPH.replace(
        r#""skillId":"code_review""#,
        &format!(r#""skillId":"{}""#, local_skill.id),
    );
    let workflow_repo = ora_db::SqliteWorkflowRepository::new(fixture.runs.pool.clone());
    let workflow = ora_domain::WorkflowId::new(&fixture.seeded.workflow_id);
    workflow_repo
        .update_draft(&workflow, explicit_graph, 40)
        .unwrap();
    workflow_repo
        .publish_snapshot(
            &workflow,
            ora_domain::WorkflowSnapshotId::new("snapshot-3"),
            "v3".into(),
            41,
        )
        .unwrap();

    let switched = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: switch_run_id.clone(),
            rollback: None,
            snapshot_id: Some("snapshot-3".to_string()),
            script_confirmation_fingerprint: None,
        })
        .expect("explicit catalog skill ID must allow snapshot switch");
    assert_eq!(switched.run.snapshot_id, "snapshot-3");
    fixture
        .runs
        .cancel(CancelWorkflowRunRequest {
            run_id: switch_run_id,
        })
        .await
        .expect("cancel switched run");
}

/// Corrupt frozen payloads must fail precheck explicitly rather than silently falling back to
/// unfrozen skill resolution.
#[tokio::test]
async fn corrupt_frozen_payload_rejects_start_and_same_snapshot_resume() {
    let fixture = Fixture::open(SKILL_GRAPH);
    fixture
        .install_skill_plugin("review-pack", "code_review")
        .await;
    let pending_run_id = fixture.create_run();
    let settled_run_id = fixture.create_run();
    fixture.start_and_settle(&settled_run_id).await;

    let conn = rusqlite::Connection::open(fixture.temporary.path().join("ora.sqlite3")).unwrap();
    for id in [&pending_run_id, &settled_run_id] {
        conn.execute(
            "UPDATE workflow_runs SET payload = '{not-json' WHERE id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
    }
    drop(conn);

    let start_error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: pending_run_id,
        })
        .expect_err("corrupt run payload must fail start precheck");
    assert_eq!(
        start_error.public_error().code(),
        "workflow_run_start_failed"
    );
    assert!(
        std::error::Error::source(&start_error)
            .expect("source")
            .to_string()
            .contains("failed to parse frozen workflow run payload")
    );

    let resume_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: settled_run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err("corrupt run payload must fail same-snapshot resume");
    assert_eq!(
        resume_error.public_error().code(),
        "workflow_run_start_failed"
    );

    // Switching to another published snapshot also refuses a corrupt stored payload instead of
    // silently resetting its locale and variable pool.
    fixture.publish_target(SKILL_GRAPH);
    let switch_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: settled_run_id,
            rollback: None,
            snapshot_id: Some("snapshot-2".to_string()),
            script_confirmation_fingerprint: None,
        })
        .expect_err("corrupt run payload must fail cross-snapshot switch");
    assert_eq!(
        switch_error.public_error().code(),
        "workflow_run_start_failed"
    );
}

/// Start, restart, and resume (both same-snapshot and snapshot-switch) must reject a Script node
/// whose host interpreter is unavailable with `workflow_script_interpreter_not_found`, carrying
/// the node identity, title, and runtime.
#[tokio::test]
async fn missing_script_interpreter_rejects_start_restart_and_resume_with_parameterized_error() {
    fn always_available(
        runtime: ora_application::ScriptRuntime,
    ) -> Result<
        crate::workflow::run::script::ResolvedInterpreter,
        crate::workflow::run::script::AdapterError,
    > {
        Ok(crate::workflow::run::script::ResolvedInterpreter {
            program: PathBuf::from(runtime.as_str()),
            prefix_args: Vec::new(),
            display_name: runtime.as_str().to_string(),
        })
    }

    fn always_missing(
        runtime: ora_application::ScriptRuntime,
    ) -> Result<
        crate::workflow::run::script::ResolvedInterpreter,
        crate::workflow::run::script::AdapterError,
    > {
        Err(
            crate::workflow::run::script::AdapterError::InterpreterNotFound {
                runtime: runtime.as_str(),
            },
        )
    }

    let fixture = Fixture::open(SCRIPT_GRAPH);
    fixture.runs.set_interpreter_probe_for_test(always_missing);

    let pending_run_id = fixture.create_run();
    let start_error = fixture
        .runs
        .start(StartWorkflowRunRequest {
            run_id: pending_run_id.clone(),
        })
        .expect_err("start must fail with dedicated interpreter error");
    let expected_python = PublicError::WorkflowScriptInterpreterNotFound(Box::new(
        WorkflowScriptInterpreterNotFoundParams {
            node_id: "lint".to_string(),
            node_title: "Run linter".to_string(),
            runtime: "python".to_string(),
        },
    ));
    assert_eq!(start_error.public_error(), &expected_python);
    assert_eq!(
        serde_json::to_value(start_error.public_error()).unwrap(),
        serde_json::json!({
            "code": "workflow_script_interpreter_not_found",
            "params": {
                "nodeId": "lint",
                "nodeTitle": "Run linter",
                "runtime": "python"
            }
        })
    );

    // Allow the run to start and settle so restart and resume can be exercised on the same run.
    fixture
        .runs
        .set_interpreter_probe_for_test(always_available);
    fixture.start_and_settle(&pending_run_id).await;

    fixture.runs.set_interpreter_probe_for_test(always_missing);
    let before = fixture.get(&pending_run_id).run;
    let restart_error = fixture
        .runs
        .restart(RestartWorkflowRunRequest {
            run_id: pending_run_id.clone(),
        })
        .expect_err("restart must fail with dedicated interpreter error");
    assert_eq!(restart_error.public_error(), &expected_python);
    assert_eq!(fixture.get(&pending_run_id).run, before);

    let same_snapshot_resume_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: pending_run_id.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .expect_err("same-snapshot resume must fail with dedicated interpreter error");
    assert_eq!(same_snapshot_resume_error.public_error(), &expected_python);
    assert_eq!(fixture.get(&pending_run_id).run, before);

    fixture.publish_target(SCRIPT_GRAPH_BASH);
    let switch_resume_error = fixture
        .runs
        .resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: pending_run_id,
            rollback: None,
            snapshot_id: Some("snapshot-2".to_string()),
            script_confirmation_fingerprint: None,
        })
        .expect_err("snapshot-switch resume must check target snapshot interpreters");
    assert_eq!(
        switch_resume_error.public_error(),
        &PublicError::WorkflowScriptInterpreterNotFound(Box::new(
            WorkflowScriptInterpreterNotFoundParams {
                node_id: "lint".to_string(),
                node_title: "Shell check".to_string(),
                runtime: "bash".to_string(),
            }
        ))
    );
}

/// Exercises all three dependency kinds on retained and redispatched nodes, through both public
/// resume paths. Seed settled rows to isolate dispatch preparation from the local Agent host.
#[tokio::test]
async fn resume_checks_only_dependencies_that_can_dispatch_again() {
    use ora_application::{
        FailurePropagation, NodeFailure, NodeFailureKind, NodeRunToStart,
        WorkflowRunEngineRepository,
    };
    use ora_domain::{WorkflowNodeRunId, WorkflowRunId};

    fn missing_interpreter(
        runtime: ora_application::ScriptRuntime,
    ) -> Result<
        crate::workflow::run::script::ResolvedInterpreter,
        crate::workflow::run::script::AdapterError,
    > {
        Err(
            crate::workflow::run::script::AdapterError::InterpreterNotFound {
                runtime: runtime.as_str(),
            },
        )
    }

    for (source, node_id, node_type, expected) in [
        (SKILL_GRAPH, "reviewer", "agent", "workflow_skill_not_found"),
        (MCP_GRAPH, "reviewer", "agent", "workflow_mcp_not_found"),
        (
            SCRIPT_GRAPH,
            "lint",
            "script",
            "workflow_script_interpreter_not_found",
        ),
    ] {
        let mut graph: serde_json::Value = serde_json::from_str(source).unwrap();
        graph["nodes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "retry",
                "data": {"kind":"agent","agentConfig":{
                    "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
                    "executor":{"agentCli":"official/ora-space.opencode","modelId":"m"},
                    "prompt":"retry"
                }}
            }));
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "source": node_id, "target": "retry"
            }));
        let graph = graph.to_string();
        for switch_snapshot in [false, true] {
            for retained in [false, true] {
                let deferred_skill = switch_snapshot && retained && source == SKILL_GRAPH;
                let original = if deferred_skill {
                    let mut original: serde_json::Value = serde_json::from_str(&graph).unwrap();
                    original["nodes"][1]["data"]["agentConfig"]["skills"][0]["enabled"] =
                        serde_json::json!(false);
                    original.to_string()
                } else {
                    graph.clone()
                };
                let fixture = Fixture::open(&original);
                if source == SKILL_GRAPH && !deferred_skill {
                    fixture
                        .install_skill_plugin("review-pack", "code_review")
                        .await;
                }
                if source == MCP_GRAPH {
                    install_mcp_package(&fixture).await;
                }
                let run_id = fixture.create_run();
                let repository =
                    ora_db::SqliteWorkflowRunEngineRepository::new(fixture.runs.pool.clone());
                let id = WorkflowRunId::new(&run_id);
                let scope_id = repository
                    .find_execution_context(&id)
                    .unwrap()
                    .unwrap()
                    .root_scope_id;
                let node = |name: &str, kind: &str| NodeRunToStart {
                    id: WorkflowNodeRunId::new(format!("test-{name}")),
                    scope_id: scope_id.clone(),
                    node_id: name.to_string(),
                    node_type: kind.to_string(),
                    input: None,
                    iteration: None,
                };
                let start = node("start", "start");
                let dependency = node(node_id, node_type);
                let retry = node("retry", "agent");
                repository.start_run(&id, &start, 30).unwrap();
                repository
                    .complete_node(
                        &start.id,
                        /*output*/ None,
                        /*structured_output*/ None,
                        /*stop_reason*/ None,
                        vec![],
                        /*payload_patch*/ None,
                        /*now*/ 31,
                    )
                    .unwrap();
                repository
                    .start_ready_nodes(&id, std::slice::from_ref(&dependency), 32)
                    .unwrap();
                let failed = if retained {
                    repository
                        .complete_node(
                            &dependency.id,
                            /*output*/ None,
                            /*structured_output*/ None,
                            /*stop_reason*/ None,
                            vec![],
                            /*payload_patch*/ None,
                            /*now*/ 33,
                        )
                        .unwrap();
                    repository
                        .start_ready_nodes(&id, std::slice::from_ref(&retry), 34)
                        .unwrap();
                    &retry.id
                } else {
                    &dependency.id
                };
                repository
                    .fail_node(
                        failed,
                        NodeFailure::new(NodeFailureKind::Session, "fixture failure"),
                        FailurePropagation::Run,
                        35,
                    )
                    .unwrap();

                if source == SKILL_GRAPH && !deferred_skill {
                    fixture.uninstall_plugin("local/review-pack").await;
                }
                if source == MCP_GRAPH {
                    fixture.uninstall_plugin("local/github").await;
                }
                fixture
                    .runs
                    .set_interpreter_probe_for_test(missing_interpreter);
                if switch_snapshot {
                    fixture.publish_target(&graph);
                }
                let before = fixture.get(&run_id);
                let result = fixture.runs.resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: None,

                    script_confirmation_fingerprint: None,

                    run_id: run_id.clone(),
                    rollback: None,
                    snapshot_id: switch_snapshot.then(|| "snapshot-2".to_string()),
                });
                if retained {
                    let resumed = result.expect("a retained node's dependency must not block");
                    if switch_snapshot {
                        assert_eq!(resumed.run.snapshot_id, "snapshot-2");
                    }
                    let after = fixture.get(&run_id);
                    assert_eq!(
                        after.nodes.iter().find(|node| node.node_id == node_id),
                        before.nodes.iter().find(|node| node.node_id == node_id),
                    );
                    if after.run.status == WorkflowRunStatus::Running {
                        fixture
                            .runs
                            .cancel(CancelWorkflowRunRequest {
                                run_id: run_id.clone(),
                            })
                            .await
                            .unwrap();
                    }
                    if deferred_skill {
                        let restart = RestartWorkflowRunRequest {
                            run_id: run_id.clone(),
                        };
                        assert_eq!(
                            fixture
                                .runs
                                .restart(restart.clone())
                                .unwrap_err()
                                .public_error()
                                .code(),
                            "workflow_skill_not_found",
                        );
                        // A second snapshot switch can retain the same deferred reference
                        // even though it is no longer a newly introduced reference.
                        let workflow_repo =
                            ora_db::SqliteWorkflowRepository::new(fixture.runs.pool.clone());
                        let workflow_id = ora_domain::WorkflowId::new(&fixture.seeded.workflow_id);
                        let mut third_graph: serde_json::Value =
                            serde_json::from_str(&graph).unwrap();
                        third_graph["nodes"][2]["data"]["agentConfig"]["prompt"] =
                            serde_json::json!("retry again");
                        workflow_repo
                            .update_draft(&workflow_id, third_graph.to_string(), 40)
                            .unwrap();
                        workflow_repo
                            .publish_snapshot(
                                &workflow_id,
                                ora_domain::WorkflowSnapshotId::new("snapshot-3"),
                                "v3".into(),
                                41,
                            )
                            .unwrap();
                        let historical = fixture
                            .get(&run_id)
                            .nodes
                            .into_iter()
                            .find(|node| node.node_id == node_id)
                            .unwrap();
                        let again = fixture.runs.resume_from_failure(ResumeWorkflowRunRequest {
rollback_confirmation: None,

                            script_confirmation_fingerprint: None,

                            run_id: run_id.clone(), rollback: None, snapshot_id: Some("snapshot-3".to_string()),
                        }).expect("unchanged deferred history remains irrelevant after a second snapshot switch");
                        assert_eq!(again.run.snapshot_id, "snapshot-3");
                        assert_eq!(
                            fixture
                                .get(&run_id)
                                .nodes
                                .into_iter()
                                .find(|node| node.node_id == node_id),
                            Some(historical)
                        );
                        if fixture.get(&run_id).run.status == WorkflowRunStatus::Running {
                            fixture
                                .runs
                                .cancel(CancelWorkflowRunRequest {
                                    run_id: run_id.clone(),
                                })
                                .await
                                .unwrap();
                        }
                        fixture
                            .install_skill_plugin("review-pack", "code_review")
                            .await;
                        fixture
                            .runs
                            .restart(restart)
                            .expect("full restart freezes the newly needed Skill");
                        use ora_application::WorkflowRunRepository;
                        let row =
                            ora_db::SqliteWorkflowRunRepository::new(fixture.runs.pool.clone())
                                .find_run(&ora_domain::WorkflowRunId::new(&run_id))
                                .unwrap()
                                .unwrap();
                        let payload: ora_application::WorkflowRunPayload =
                            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
                        assert!(
                            payload
                                .skill_receipt
                                .bindings_for_node(node_id)
                                .iter()
                                .any(|binding| binding.catalog_skill_id.is_some())
                        );
                        if fixture.get(&run_id).run.status == WorkflowRunStatus::Running {
                            fixture
                                .runs
                                .cancel(CancelWorkflowRunRequest { run_id })
                                .await
                                .unwrap();
                        }
                    }
                } else {
                    let error = result.expect_err("the failed node still needs its dependency");
                    assert_eq!(error.public_error().code(), expected);
                    assert_eq!(fixture.get(&run_id), before);
                }
            }
        }
    }
}
