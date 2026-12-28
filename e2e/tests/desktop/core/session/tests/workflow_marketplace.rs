//! Verify marketplace provenance, the saved executor and the first ACP delivery together.
use super::workflow_resume::wait_run_status;
use super::workflow_retry::{Published, TestError, prompted_sessions, single_agent_graph, worker};
use super::{
    agent_ref, current_thread_runtime, install_fake_opencode_plugin, open_ready_backend,
    seed_workspace,
};
use crate::setup::DesktopTestSetup;
use ora_backend::Backend;
use ora_contracts::*;
use ora_plugin_registry::RegistrySource;
use ora_utils::hash::sha256_file;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const ID: &str = "official/fixture.routing";
const DEFAULT: &str = "anthropic/claude-sonnet-4";
const MANUAL: &str = "openai/gpt-5";
type ResultTest = Result<(), TestError>;

fn portable_graph(executor: &Value) -> Result<Value, TestError> {
    let mut graph: Value = serde_json::from_str(&single_agent_graph(
        json!({"executor":executor,"prompt":"[observe-model] review"}),
    ))?;
    graph["name"] = json!("Routing");
    graph["version"] = json!("1.0.0");
    graph["viewport"] = json!({"x":0,"y":0,"zoom":1});
    for (i, n) in graph["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .iter_mut()
        .enumerate()
    {
        n["type"] = json!("workflow");
        n["position"] = json!({"x":i*300,"y":0});
        n["data"]["title"] = n["id"].clone();
    }
    for (i, e) in graph["edges"]
        .as_array_mut()
        .ok_or("edges")?
        .iter_mut()
        .enumerate()
    {
        e["type"] = json!("workflow");
        e["id"] = json!(format!("edge-{i}"));
    }
    Ok(graph)
}

/// Import a real JSON file through the editor, then give its published graph
/// to a fresh Desktop database. The two launches must deliver exactly once.
#[test]
fn file_import_delivery() -> ResultTest {
    if std::env::var_os("ORA_CHECK_WORKFLOW_EDITOR").is_none() {
        return Ok(());
    }
    let shell = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("workspace")?
        .join("packages/app-shell");
    let file = tempfile::NamedTempFile::new()?;
    let mut document = portable_graph(&json!({"agentCli":"foreign/author","modelId":"old-model"}))?;
    document["name"] = json!("Portable");
    let graph = document.to_string();
    fs::write(file.path(), &graph)?;
    for inspect in [false, true] {
        let result = tempfile::NamedTempFile::new()?;
        let status = Command::new("deno")
            .current_dir(&shell)
            .env("ORA_WORKFLOW_IMPORT", file.path())
            .env("ORA_WORKFLOW_RESULT", result.path())
            .env("ORA_WORKFLOW_INSPECT", inspect.to_string())
            .env("ORA_WORKFLOW_AGENT", agent_ref())
            .env("ORA_WORKFLOW_DEFAULT", DEFAULT)
            .args([
                "run",
                "-A",
                "../../scripts/run-with-clean-stderr.ts",
                "vitest run workflow-marketplace.test.tsx -t imports",
            ])
            .status()?;
        assert!(status.success());
        assert_eq!(fs::read_to_string(file.path())?, graph);
        let imported = fs::read_to_string(result.path())?;
        let setup = DesktopTestSetup::new()?;
        current_thread_runtime()?.block_on(async {
            let published = Published::new(&setup, imported)?;
            let run = published.start_run(None)?;
            let detail = published.settle(&run, WorkflowRunStatus::Succeeded).await?;
            let payload = worker(&detail)?.1;
            assert_eq!(
                payload["executorRoute"]["requested"]["modelId"],
                "old-model"
            );
            assert_eq!(
                payload["effectiveExecutor"],
                json!({"agentCli":agent_ref(),"modelId":DEFAULT})
            );
            assert_eq!(prompted_sessions(&published.package_root).len(), 1);
            assert_eq!(
                fs::read_to_string(published.package_root.join("observed-model.txt"))?,
                DEFAULT
            );
            Ok::<_, TestError>(())
        })?;
    }
    Ok(())
}

/// Stage a cached Git listing and a digest-matched release without any remote access.
async fn install(home: &Path, backend: &Backend, executor: &Value) -> Result<String, TestError> {
    let checkout = RegistrySource::try_from_git(
        "https://github.com/ora-space/marketplace",
        ora_domain::PluginNamespace::official(),
        "main",
        home.join("plugins").join("sources"),
    )?;
    let root = checkout.checkout_dir();
    let listing = root.join("registry").join("f").join("fixture.routing");
    fs::create_dir_all(&listing)?;
    let manifest = r#"resolver = 1
identifier = "fixture.routing"
kind = "workflow"
version = "1.0.0"
description = "Routing"
"#;
    let artifact = home.join("routing.orax");
    let mut zip = ZipWriter::new(fs::File::create(&artifact)?);
    zip.start_file("orax.toml", SimpleFileOptions::default())?;
    zip.write_all(manifest.as_bytes())?;
    let graph = portable_graph(executor)?;
    zip.start_file("assets/workflows/1.0.0.json", SimpleFileOptions::default())?;
    serde_json::to_writer(&mut zip, &graph)?;
    zip.finish()?;
    let digest = sha256_file(&artifact)?;
    fs::write(
        listing.join("orax.toml"),
        format!(
            "{manifest}url = \"https://example.invalid/routing.orax\"\nsha256 = \"{digest}\"\n"
        ),
    )?;
    let config = home.join("gitconfig");
    fs::write(&config, "")?;
    for args in [
        &["init", "--initial-branch=main"][..],
        &["add", "registry"],
        &["commit", "-m", "listing"],
    ] {
        let output = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
        }
    }
    let plugins = backend.plugins();
    plugins.use_local_marketplace_release(ID, artifact);
    let installed = plugins
        .install(InstallPluginRequest {
            plugin_id: ID.into(),
            hook_execution_acknowledged: false,
        })
        .await?;
    assert_eq!(installed.outcome, InstallOutcome::Installed);
    let [
        MarketplaceWorkflowOutcome::Imported {
            workflow_id,
            plugin_id,
            ..
        },
    ] = installed.workflows.as_slice()
    else {
        return Err(format!("{:?}", installed.workflows).into());
    };
    assert_eq!(plugin_id, ID);
    Ok(workflow_id.clone())
}

/// Each case gets a fresh home. Reopening uses its original database and a new Tokio runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Case {
    Valid,
    Missing,
    Unavailable,
    Retired,
    RetiredAfterPreview,
    NodeLocked,
    RunLocked,
    Empty,
}

/// Feed the public reads to the editor before allowing the scheduler to run.
/// Opt in with ORA_CHECK_WORKFLOW_EDITOR=1 after deno install.
async fn preview(
    backend: &Backend,
    workspace_id: &str,
    record: &GetWorkflowResponse,
    expected: &str,
    statuses: Vec<AgentRuntimeStatus>,
) -> ResultTest {
    let summary = backend
        .workflows()
        .list(ListWorkflowsRequest {})?
        .workflows
        .into_iter()
        .find(|w| w.id == record.workflow.id)
        .ok_or("workflow missing")?;
    assert_eq!(summary.source_plugin_id.as_deref(), Some(ID));
    if std::env::var_os("ORA_CHECK_WORKFLOW_EDITOR").is_none() {
        return Ok(());
    }
    let mut discovery = serde_json::Map::new();
    for status in &statuses {
        if status.status == AgentStatus::Ready {
            let response = backend
                .agent_runtime()
                .discover(DiscoverAgentRequest::models_only(
                    status.agent_ref.clone(),
                    workspace_id.to_owned(),
                ))
                .await?;
            discovery.insert(status.agent_ref.clone(), serde_json::to_value(response)?);
        }
    }
    let plugins = backend
        .plugins()
        .list_installed(ListInstalledPluginsRequest {})?
        .plugins;
    let file = tempfile::NamedTempFile::new()?;
    serde_json::to_writer(
        file.as_file(),
        &json!({"record":record,"summary":summary,"plugins":plugins,"statuses":statuses,"discovery":discovery,"expected":expected,"workspaceId":workspace_id}),
    )?;
    let shell = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("workspace")?
        .join("packages")
        .join("app-shell");
    let status = Command::new("deno")
        .current_dir(shell)
        .env("ORA_MARKET_WORKFLOW", file.path())
        .args([
            "run",
            "-A",
            "../../scripts/run-with-clean-stderr.ts",
            "vitest run workflow-marketplace.test.tsx -t opens",
        ])
        .status()?;
    assert!(status.success(), "editor failed for {expected}");
    Ok(())
}

/// Match a terminal attempt to the exact published version and the provider's own journal.
async fn dispatch(
    backend: &Backend,
    workspace_id: &str,
    record: &GetWorkflowResponse,
    case: Case,
    expected: Option<&str>,
    package: &Path,
) -> ResultTest {
    let runs = backend.workflow_runs();
    let run = runs
        .create(CreateWorkflowRunRequest {
            workspace_id: workspace_id.into(),
            workflow_id: record.workflow.id.clone(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: None,
            kickoff_input: None,
            name: None,
            allow_agent_switch: (case == Case::RunLocked).then_some(false),
            preferred_agent: None,
            inject_last_failure: None,
        })?
        .run;
    assert_eq!(
        run.snapshot_id,
        record.published.as_ref().ok_or("not published")?.id
    );
    runs.start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    let status = if expected.is_some() {
        WorkflowRunStatus::Succeeded
    } else {
        WorkflowRunStatus::Failed
    };
    wait_run_status(&runs, &run.id, status).await?;
    let detail = runs.get(GetWorkflowRunRequest { run_id: run.id })?;
    let (_, payload) = worker(&detail)?;
    let doc: Value = serde_json::from_str(&record.draft.graph)?;
    let request = &doc["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .find(|n| n["id"] == "worker")
        .ok_or("no worker")?["data"]["agentConfig"]["executor"];
    assert_eq!(&payload["executorRoute"]["requested"], request);

    if let Some(model) = expected {
        assert_eq!(
            payload["effectiveExecutor"],
            json!({"agentCli":agent_ref(),"modelId":model})
        );
        assert_eq!(
            fs::read_to_string(package.join("observed-model.txt"))?,
            model
        );
    } else {
        assert!(payload["effectiveExecutor"].is_null());
        assert_eq!(payload["executorRoute"]["reason"], "unavailable");
        assert_eq!(payload["error_detail"]["kind"], "workflow_model_not_found");
        assert_eq!(payload["error_detail"]["auto_retryable"], false);
        // The live worker alone cannot rule out an earlier failed startup.
        assert_eq!(payload["error_detail"]["attempt"], 1);
        assert!(
            detail
                .failed_attempts
                .as_deref()
                .unwrap_or_default()
                .is_empty()
        );
    }
    Ok(())
}

/// Run the first launch in a separate process so plugin locks and supervisors cannot
/// survive into the second launch.
fn first_launch(setup: &DesktopTestSetup, case: Case) -> ResultTest {
    let home = &setup.backend_paths().home_directory;
    let package = install_fake_opencode_plugin(home)?;
    let mut executor = json!({"agentCli":agent_ref(),"modelId":MANUAL});
    let mut other = None;
    match case {
        Case::Valid | Case::RetiredAfterPreview => {}
        Case::Missing | Case::NodeLocked | Case::RunLocked | Case::Unavailable => {
            executor["agentCli"] = json!("official/test.other");
            if case == Case::NodeLocked {
                executor["onlyAgent"] = json!(true);
            }
            if case == Case::Unavailable {
                let root = super::install_fake_agent(home, "test.other")?;
                fs::write(root.join("missing_cli"), "")?;
                other = Some(root);
            }
        }
        Case::Retired => fs::write(package.join("retire_gpt"), "")?,
        Case::Empty => fs::rename(&package, home.join("offline"))?,
    }
    let expected = match case {
        Case::Valid => Some(MANUAL),
        Case::Missing | Case::Retired | Case::RetiredAfterPreview | Case::Unavailable => {
            Some(DEFAULT)
        }
        Case::RunLocked | Case::NodeLocked | Case::Empty => None,
    };
    let display = match case {
        Case::RunLocked => DEFAULT,
        Case::RetiredAfterPreview => MANUAL,
        _ => expected.unwrap_or(MANUAL),
    };
    let (before, workspace_id) = current_thread_runtime()?.block_on(async {
        let backend = if case == Case::Empty {
            let mut paths = setup.backend_paths().clone();
            paths.deno_path = env!("CARGO_BIN_EXE_fake-agent").into();
            Backend::open(paths)?
        } else {
            open_ready_backend(setup)?
        };
        let workspace_id = seed_workspace(setup, &backend)?;
        let workflow_id = install(home, &backend, &executor).await?;
        let get = GetWorkflowRequest { workflow_id };
        let before = backend.workflows().get(get.clone())?;
        for snapshot in [
            &before.draft,
            before.published.as_ref().ok_or("not published")?,
        ] {
            let doc: Value = serde_json::from_str(&snapshot.graph)?;
            let node = doc["nodes"]
                .as_array()
                .ok_or("nodes")?
                .iter()
                .find(|n| n["id"] == "worker")
                .ok_or("no worker")?;
            assert_eq!(node["data"]["agentConfig"]["executor"], executor);
        }
        // Installation runs Git and can span a missing CLI's next startup attempt.
        // Pass the exact observed snapshot to the editor; a second read could see Starting.
        let mut statuses = backend
            .agent_runtime()
            .status(GetAgentRuntimeStatusRequest {})?
            .statuses;
        if let Some(root) = &other {
            super::wait_until("missing CLI not detected after installation", || {
                if !root.join("agent_start_calls.txt").exists() {
                    return false;
                }
                let Ok(current) = backend
                    .agent_runtime()
                    .status(GetAgentRuntimeStatusRequest {})
                else {
                    return false;
                };
                statuses = current.statuses;
                statuses.iter().any(|s| {
                    s.agent_ref == "official/test.other" && s.status == AgentStatus::Unavailable
                })
            })?;
        }
        preview(&backend, &workspace_id, &before, display, statuses).await?;
        if case == Case::RetiredAfterPreview {
            fs::write(package.join("retire_gpt"), "")?;
        }
        dispatch(&backend, &workspace_id, &before, case, expected, &package).await?;
        assert_eq!(backend.workflows().get(get)?, before);
        Ok::<_, TestError>((before, workspace_id))
    })?;
    let count = usize::from(expected.is_some());
    assert_eq!(prompted_sessions(&package).len(), count);
    if let Some(root) = &other {
        assert!(prompted_sessions(root).is_empty());
    }
    fs::write(
        setup.root().join("receipt.json"),
        serde_json::to_vec(&(before, workspace_id, package, count))?,
    )?;
    Ok(())
}

/// A new process should observe the same workflow and no replay of its completed run.
fn check(case: Case) -> ResultTest {
    let setup = DesktopTestSetup::new()?;
    let home = &setup.backend_paths().home_directory;
    fs::write(setup.root().join("case.json"), serde_json::to_vec(&case)?)?;
    let status = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            concat!(module_path!(), "::market_binding")
                .split_once("::")
                .ok_or("module")?
                .1,
            "--nocapture",
        ])
        .env("ORA_MARKET_FIRST_LAUNCH", setup.root())
        .status()?;
    assert!(status.success(), "first launch failed for {case:?}");
    let (before, workspace_id, package, count): (GetWorkflowResponse, String, PathBuf, usize) =
        serde_json::from_slice(&fs::read(setup.root().join("receipt.json"))?)?;
    if case == Case::Empty {
        fs::rename(home.join("offline"), &package)?;
    }
    if matches!(case, Case::Retired | Case::RetiredAfterPreview) {
        fs::remove_file(package.join("retire_gpt"))?;
    }
    current_thread_runtime()?.block_on(async {
        let backend = open_ready_backend(&setup)?;
        let read = || {
            backend.workflows().get(GetWorkflowRequest {
                workflow_id: before.workflow.id.clone(),
            })
        };
        assert_eq!(read()?, before);
        assert_eq!(prompted_sessions(&package).len(), count);
        if matches!(
            case,
            Case::Retired | Case::RetiredAfterPreview | Case::Empty
        ) {
            let statuses = backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses;
            preview(&backend, &workspace_id, &before, MANUAL, statuses).await?;
            dispatch(
                &backend,
                &workspace_id,
                &before,
                case,
                Some(MANUAL),
                &package,
            )
            .await?;
            assert_eq!(prompted_sessions(&package).len(), count + 1);
            assert_eq!(read()?, before);
        }
        Ok(())
    })
}

/// Keep the default Rust suite independent of the optional frontend toolchain.
#[test]
fn market_binding() -> ResultTest {
    ora_logging::with_trace_logging(|| {
        if let Some(root) = std::env::var_os("ORA_MARKET_FIRST_LAUNCH") {
            let root = PathBuf::from(root);
            let case = serde_json::from_slice(&fs::read(root.join("case.json"))?)?;
            return first_launch(&DesktopTestSetup::in_shared_root(root)?, case);
        }
        for case in [
            Case::RetiredAfterPreview,
            Case::Unavailable,
            Case::Empty,
            Case::Valid,
            Case::Missing,
            Case::Retired,
            Case::NodeLocked,
            Case::RunLocked,
        ] {
            check(case)?;
        }
        Ok(())
    })
}
