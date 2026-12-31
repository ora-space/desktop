//! Covers Hook and pack install outcomes after the host dropped plugin enablement.

mod workflow_import_lifecycle;

use super::Plugins;
use crate::agent_runtime::{AgentRuntimeSetup, open_agent_runtime};
use crate::app_event::AppEventHub;
use crate::clock::SystemClock;
use crate::error::ErrorClassification;
use crate::plugin::PluginApi;
use crate::plugin::hook_lifecycle::{
    HookCommandError, HookCommandExecution, HookCommandFinished, HookCommandOutput,
    HookCommandRunner, HookCommandSpec,
};
use crate::plugin::pack_reconcile::PackMemberReconciliation;
use crate::settings::Settings;
use ora_contracts::{
    HookLifecycleOutcome, HookLifecyclePhase, ImportPluginRequest, ImportedWorkflowOutcome,
    InitializeHookRequest, InstallOutcome, InstallPluginRequest, ListHookLifecycleReportsRequest,
    ListInstalledPluginsRequest, ListPackInstallationsRequest, MarketplaceWorkflowOutcome,
    PackInstallFailure, PackUninstallPlanRequest, PluginDataDisposition,
    PluginPackageInvalidParams, PublicError, RetryWorkflowImportRequest, UninstallPackRequest,
    UninstallPackResponse, UninstallPluginRequest, UpdatePluginRequest,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqlitePackInstallationRepository,
    default_migration_catalog,
};
use ora_logging::{with_recorded_trace_logging, with_trace_logging};
use ora_plugin_manager::{Installer, ResolvedReleaseSource};
use ora_plugin_manifest::{PluginKind, PluginManifest};
use ora_plugin_registry::RegistrySource;
use ora_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::fs::File;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

mod default_installs;
mod pack_additions;
mod shared_pack_regression;

const SOURCE_URL: &str = "https://github.com/ora-space/marketplace";
const PACK_ID: &str = "official/ora-space.python-extension-pack";
const PACK_IDENTIFIER: &str = "ora-space.python-extension-pack";

mod pack_hook_regression;

/// Opens a throwaway SQLite pool under `root` for PluginApi tests.
fn test_pool(root: &Path) -> RepositoryPool {
    ora_logging::initialize_test_clock();
    DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(root.join("test.sqlite")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool")
}

/// Exercises the public plugin interface with its real host and shared runtime coordinator.
fn test_plugin_api(root: &Path, pool: &RepositoryPool) -> Plugins {
    let events = AppEventHub::new();
    let host = Arc::new(
        PluginApi::open(
            pool.clone(),
            root.to_path_buf(),
            std::path::PathBuf::from("deno"),
            SystemClock,
            events.publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    let runtime = Arc::new(
        open_agent_runtime(AgentRuntimeSetup {
            admission: crate::worktree_admission::WorktreeAdmission::default(),
            plugin_host: host.clone(),
            pool: pool.clone(),
            home_directory: root.to_path_buf(),
            skills_root: root.join("atoms").join("skills"),
            skill_revision: Default::default(),
            relative_path_base: root.to_path_buf(),
            agent_directories: crate::workspace::AgentDirectories::new(
                root.join("remote-agent-directories"),
            ),
            remote_agents: crate::remote_agent::RemoteAgents::unattached(pool.clone()),
            sessions_root: root.join("sessions"),
            scheduler: Scheduler::new(chrono_tz::Asia::Shanghai),
            app_events: events.publisher(),
            runtime_handle: Default::default(),
            host_mcp_servers: Vec::new(),
            task_verdict_server: None,
            handoff_server: None,
            checklist_server: None,
        })
        .expect("agent runtime"),
    );
    Plugins::new(
        host,
        runtime,
        Arc::new(crate::workflow::workflow_import(pool.clone(), SystemClock)),
        Arc::new(crate::workflow::marketplace_workflow_import(
            pool.clone(),
            SystemClock,
        )),
    )
}

/// Writes a Hook `.orax` that ships `assets/rtk.exe` and declares both lifecycle commands.
///
/// A local import refuses a Hook package that declares no artifact target, so `target` is that
/// path's requirement; a marketplace release is universal and the package carries none. Returns
/// the artifact's lowercase hex SHA-256 so a listing can declare it.
fn write_hook_orax(path: &Path, identifier: &str, target: Option<&str>) -> String {
    let artifact = target
        .map(|target| format!("\n[artifact]\ntarget = \"{target}\"\n"))
        .unwrap_or_default();
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nnamespace = \"official\"\nkind = \"hook\"\nversion = \"0.1.0\"\ndescription = \"Hook command rewrite\"\n{artifact}"
    );
    let config = br#"{"schemaVersion":1,"hook":{"executable":"assets/rtk.exe","lifecycle":{"init":{"args":["--init"]},"deinit":{"args":["--deinit"]}}}}"#;
    let mut writer = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default();
    writer.start_file("orax.toml", options).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    writer.start_file("assets/config.json", options).unwrap();
    writer.write_all(config).unwrap();
    writer.start_file("assets/rtk.exe", options).unwrap();
    writer.write_all(b"MZdummy").unwrap();
    writer.finish().unwrap();
    ora_utils::hash::sha256_file(path).expect("hash the Hook artifact")
}

/// Builds one Hook listing with a universal release, so the package installs on any host.
fn hook_listing(identifier: &str, sha256: &str) -> String {
    format!(
        "resolver = 1\nidentifier = \"{identifier}\"\ntitle = \"RTK\"\nkind = \"hook\"\nversion = \"0.1.0\"\ndescription = \"Hook command rewrite\"\nurl = \"https://example.com/{identifier}.orax\"\nsha256 = \"{sha256}\"\n"
    )
}

/// Marketplace README reads resolve from the source checkout beside the listing's manifest.
#[test]
fn read_plugin_readme_resolves_from_the_marketplace_checkout() {
    with_trace_logging(|| {
        let data_dir = TempDir::new().expect("data dir");
        let pool = test_pool(data_dir.path());
        let api = test_plugin_api(data_dir.path(), &pool);
        let checkout = data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace");
        let digest = "ab".repeat(32);

        let listing_dir = checkout
            .join("registry")
            .join("o")
            .join("ora-space.weather");
        std::fs::create_dir_all(&listing_dir).expect("create listing dir");
        std::fs::write(
            listing_dir.join("orax.toml"),
            format!(
                "resolver = 1\nidentifier = \"ora-space.weather\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.2.0\"\ndescription = \"Weather plugin\"\nurl = \"https://example.com/weather.orax\"\nsha256 = \"{digest}\"\n"
            ),
        )
        .expect("write listing manifest");
        std::fs::write(
            listing_dir.join("README.md"),
            "# Weather\n\nLive forecasts.",
        )
        .expect("write listing README");

        let response = api
            .read_readme(ora_contracts::ReadPluginReadmeRequest {
                plugin_id: "official/ora-space.weather".to_string(),
            })
            .expect("read readme");
        assert_eq!(
            response.readme.as_deref(),
            Some("# Weather\n\nLive forecasts.")
        );

        // A listing without a README reports no documentation; an unknown id reports NotFound.
        let silent_dir = checkout.join("registry").join("s").join("ora-space.silent");
        std::fs::create_dir_all(&silent_dir).expect("create silent listing dir");
        std::fs::write(
            silent_dir.join("orax.toml"),
            format!(
                "resolver = 1\nidentifier = \"ora-space.silent\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Silent plugin\"\nurl = \"https://example.com/silent.orax\"\nsha256 = \"{digest}\"\n"
            ),
        )
        .expect("write silent manifest");

        let silent = api
            .read_readme(ora_contracts::ReadPluginReadmeRequest {
                plugin_id: "official/ora-space.silent".to_string(),
            })
            .expect("read silent readme");
        assert_eq!(silent.readme, None);

        let unknown = api
            .read_readme(ora_contracts::ReadPluginReadmeRequest {
                plugin_id: "official/absent".to_string(),
            })
            .expect_err("unknown id");
        assert_eq!(
            unknown.to_string(),
            "marketplace plugin was not found in the registry"
        );
    });
}

/// Opens the plugin host directly so pack orchestration can inject a local-file installer.
fn pack_test_host(root: &Path, pool: &RepositoryPool) -> Arc<PluginApi> {
    Arc::new(
        PluginApi::open(
            pool.clone(),
            root.to_path_buf(),
            std::path::PathBuf::from("deno"),
            SystemClock,
            AppEventHub::new().publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    )
}

use crate::test_backend::trace_logging_guard;

/// Installs a tracing dispatcher for the duration of one async pack test.
fn trace_guard() -> tracing::dispatcher::DefaultGuard {
    trace_logging_guard()
}

/// Writes one skill-member release archive and returns its lowercase hex SHA-256.
fn write_skill_orax(path: &Path, identifier: &str) -> String {
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Pack member skill\"\n"
    );
    let mut writer = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default();
    writer.start_file("orax.toml", options).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    writer.start_file("assets/demo/SKILL.md", options).unwrap();
    writer
        .write_all(b"---\nname: demo\ndescription: Pack member skill\n---\n\nBody.\n")
        .unwrap();
    writer.finish().unwrap();
    ora_utils::hash::sha256_file(path).expect("hash member artifact")
}

/// Writes one marketplace listing directory into the staged checkout.
fn stage_listing(root: &Path, identifier: &str, listing: &str) {
    let listing_dir = root
        .join("registry")
        .join(&identifier[0..1])
        .join(identifier);
    std::fs::create_dir_all(&listing_dir).expect("create listing dir");
    std::fs::write(listing_dir.join("orax.toml"), listing).expect("write listing manifest");
}

/// Builds one skill-member listing whose release digest matches the staged artifact.
fn skill_listing(identifier: &str, sha256: &str, marketplace_visible: bool) -> String {
    let visibility = if marketplace_visible {
        String::new()
    } else {
        "marketplace_visible = false\n".to_string()
    };
    format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Pack member skill\"\n{visibility}url = \"https://example.com/{identifier}.orax\"\nsha256 = \"{sha256}\"\n"
    )
}

/// Builds one pack listing with the supplied `[[pack.members]]` tables.
fn pack_listing(identifier: &str, members: &str) -> String {
    format!(
        "resolver = 1\nidentifier = \"{identifier}\"\ntitle = \"Python Extension Pack\"\nkind = \"pack\"\nversion = \"0.1.0\"\ndescription = \"Python development pack\"\n{members}"
    )
}

fn member_table(identifier: &str) -> String {
    format!("[[pack.members]]\nidentifier = \"{identifier}\"\n\n")
}

fn member_table_with_agents(identifier: &str, agents: &str) -> String {
    format!("[[pack.members]]\nidentifier = \"{identifier}\"\nagents = [{agents}]\n\n")
}

/// Substitutes only the transfer leg: each member's HTTPS locator is replaced by its locally
/// built artifact (the same substitution the RTK E2E uses), keeping digest verification on the
/// production path. Members without a staged artifact keep their marketplace release, which
/// fails at download under the local downloader — exactly the failure shape some tests need.
fn with_local_releases(
    fixture: &PackFixture,
    mut preflight: crate::plugin::pack::PackPreflight,
) -> crate::plugin::pack::PackPreflight {
    for member in preflight.applicable_mut() {
        let Some(artifact) = fixture.member_artifacts.get(member.plugin_id.name()) else {
            continue;
        };
        let digest = *ora_plugin_manifest::Sha256Digest::parse(
            &ora_utils::hash::sha256_file(artifact).expect("hash artifact"),
        )
        .expect("digest")
        .as_bytes();
        member.release = ResolvedReleaseSource::universal(
            ora_utils::http::DownloadSource::Local(artifact.clone()),
            digest,
        );
    }
    preflight
}
const HIDDEN_MEMBER: &str = "ora-space.python-core";
const VISIBLE_MEMBER: &str = "ora-space.claude-python-tools";
const TRAILING_MEMBER: &str = "ora-space.python-uninstall-tail";

/// Builds one member release archive at an explicit version and returns its path.
fn build_member_artifact(data_dir: &Path, identifier: &str, version: &str) -> PathBuf {
    let artifacts = data_dir.join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("create artifacts dir");
    let artifact = artifacts.join(format!("{identifier}-v{version}.orax"));
    let mut writer = ZipWriter::new(File::create(&artifact).unwrap());
    let options = SimpleFileOptions::default();
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"skill\"\nversion = \"{version}\"\ndescription = \"Pack member skill\"\n"
    );
    writer.start_file("orax.toml", options).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    writer.start_file("assets/demo/SKILL.md", options).unwrap();
    writer
        .write_all(b"---\nname: demo\ndescription: Pack member skill\n---\n\nBody.\n")
        .unwrap();
    writer.finish().unwrap();
    artifact
}
/// Installs one member package at an explicit version, the way an independent marketplace
/// upgrade would, so reconciliation observes a version that the pack never recorded.
async fn install_member_version(data_dir: &Path, identifier: &str, version: &str) {
    let artifact = build_member_artifact(data_dir, identifier, version);
    let listing = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"skill\"\nversion = \"{version}\"\ndescription = \"Pack member skill\"\nurl = \"https://example.com/{identifier}.orax\"\nsha256 = \"{}\"\n",
        ora_utils::hash::sha256_file(&artifact).expect("hash artifact")
    );
    let release_manifest = PluginManifest::parse(&listing).expect("parse upgrade listing");
    let digest = *ora_plugin_manifest::Sha256Digest::parse(
        &ora_utils::hash::sha256_file(&artifact).expect("hash artifact"),
    )
    .expect("digest")
    .as_bytes();
    Installer::new(ora_utils::http::LocalFileDownloader)
        .install(
            &release_manifest,
            &ora_domain::PluginNamespace::official(),
            ResolvedReleaseSource::universal(
                ora_utils::http::DownloadSource::Local(artifact),
                digest,
            ),
            data_dir,
        )
        .await
        .expect("install the member version");
}

/// Opens the Plugins wrapper together with its host so pack tests can drive both layers.
fn pack_test_plugins(root: &Path, pool: &RepositoryPool) -> (Plugins, Arc<PluginApi>) {
    let events = AppEventHub::new();
    let host = Arc::new(
        PluginApi::open(
            pool.clone(),
            root.to_path_buf(),
            std::path::PathBuf::from("deno"),
            SystemClock,
            events.publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    let runtime = Arc::new(
        open_agent_runtime(AgentRuntimeSetup {
            admission: crate::worktree_admission::WorktreeAdmission::default(),
            plugin_host: host.clone(),
            pool: pool.clone(),
            home_directory: root.to_path_buf(),
            skills_root: root.join("atoms").join("skills"),
            skill_revision: Default::default(),
            relative_path_base: root.to_path_buf(),
            agent_directories: crate::workspace::AgentDirectories::new(
                root.join("remote-agent-directories"),
            ),
            remote_agents: crate::remote_agent::RemoteAgents::unattached(pool.clone()),
            sessions_root: root.join("sessions"),
            scheduler: Scheduler::new(chrono_tz::Asia::Shanghai),
            app_events: events.publisher(),
            runtime_handle: Default::default(),
            host_mcp_servers: Vec::new(),
            task_verdict_server: None,
            handoff_server: None,
            checklist_server: None,
        })
        .expect("agent runtime"),
    );
    (
        Plugins::new(
            host.clone(),
            runtime,
            Arc::new(crate::workflow::workflow_import(pool.clone(), SystemClock)),
            Arc::new(crate::workflow::marketplace_workflow_import(
                pool.clone(),
                SystemClock,
            )),
        ),
        host,
    )
}

/// Asserts the installed state of one member package directory.
fn member_installed(root: &Path, member: &str, version: &str) -> bool {
    root.join("plugins")
        .join("installed")
        .join("official")
        .join(member)
        .join(version)
        .is_dir()
}

/// Runs the pack orchestration over the standard fixture and records the ownership journal.
async fn install_and_record_pack(
    data_dir: &Path,
    api: &Arc<PluginApi>,
    pack_members: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = stage_pack_fixture(data_dir, pack_members);
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (_outcome, ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    api.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    Ok(())
}

/// Stages the pack fixture: the pack listing, one hidden member, and one visible member, each
/// backed by a real release artifact. A pack requesting the trailing fixture member gets its own artifact too.
struct PackFixture {
    pack_manifest: ora_plugin_manifest::PluginManifest,
    member_artifacts: std::collections::BTreeMap<&'static str, std::path::PathBuf>,
}

fn stage_pack_fixture(root: &Path, pack_members: &str) -> PackFixture {
    let checkout = root
        .join("plugins")
        .join("sources")
        .join("github.com")
        .join("ora-space")
        .join("marketplace");
    let artifacts = root.join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("create artifacts dir");

    let hidden_sha = write_skill_orax(&artifacts.join("python-core.orax"), HIDDEN_MEMBER);
    let visible_sha = write_skill_orax(&artifacts.join("claude-python-tools.orax"), VISIBLE_MEMBER);
    stage_listing(
        &checkout,
        HIDDEN_MEMBER,
        &skill_listing(
            HIDDEN_MEMBER,
            &hidden_sha,
            /*marketplace_visible*/ false,
        ),
    );
    stage_listing(
        &checkout,
        VISIBLE_MEMBER,
        &skill_listing(VISIBLE_MEMBER, &visible_sha, true),
    );
    let mut member_artifacts = std::collections::BTreeMap::from([
        (HIDDEN_MEMBER, artifacts.join("python-core.orax")),
        (VISIBLE_MEMBER, artifacts.join("claude-python-tools.orax")),
    ]);
    if pack_members.contains(TRAILING_MEMBER) {
        let artifact = artifacts.join("python-uninstall-tail.orax");
        let digest = write_skill_orax(&artifact, TRAILING_MEMBER);
        stage_listing(
            &checkout,
            TRAILING_MEMBER,
            &skill_listing(TRAILING_MEMBER, &digest, /*marketplace_visible*/ false),
        );
        member_artifacts.insert(TRAILING_MEMBER, artifact);
    }
    stage_listing(
        &checkout,
        PACK_IDENTIFIER,
        &pack_listing(PACK_IDENTIFIER, pack_members),
    );

    let pack_listing_path = checkout
        .join("registry")
        .join("o")
        .join("ora-space.python-extension-pack")
        .join("orax.toml");
    let pack_manifest = ora_plugin_manifest::PluginManifest::parse(
        &std::fs::read_to_string(pack_listing_path).expect("read pack listing"),
    )
    .expect("parse pack listing");
    PackFixture {
        pack_manifest,
        member_artifacts,
    }
}

/// Two fresh members install in declaration order and report a clean pack outcome.
#[tokio::test]
async fn pack_install_installs_every_applicable_member_in_declaration_order() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        ora_domain::PluginNamespace::official(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );

    let preflight = api
        .preflight_pack(
            &fixture.pack_manifest,
            &ora_domain::PluginNamespace::official(),
            &source,
        )
        .expect("pack preflight succeeds");
    assert_eq!(preflight.already_installed(), Vec::<String>::new());
    assert_eq!(
        preflight
            .applicable()
            .iter()
            .map(|member| member.plugin_id.canonical())
            .collect::<Vec<_>>(),
        vec![
            format!("official/{HIDDEN_MEMBER}"),
            format!("official/{VISIBLE_MEMBER}"),
        ]
    );

    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = api
        .install_members(
            &ora_domain::PluginNamespace::official(),
            preflight,
            &installer,
            /*progress*/ None,
        )
        .await
        .expect("pack members install");
    assert_eq!(
        outcome,
        InstallOutcome::PackInstalled {
            members: vec![
                format!("official/{HIDDEN_MEMBER}"),
                format!("official/{VISIBLE_MEMBER}"),
            ],
            skipped: Vec::new(),
            failed: None,
        }
    );
    // The hidden member installs even though discovery never listed it: visibility only affects
    // discovery, never addressability.
    assert!(
        data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join(HIDDEN_MEMBER)
            .join("1.0.0")
            .is_dir(),
        "the hidden member is installed"
    );

    // The ownership journal records what the run did: both members were created by this run, so
    // both are pack-managed at the version that landed.
    api.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    let record = api
        .pack_installation(PACK_ID)
        .expect("load pack installation")
        .expect("the pack installation is recorded");
    assert_eq!(record.pack_id, PACK_ID);
    assert_eq!(
        record.source_url,
        "https://github.com/ora-space/marketplace"
    );
    assert_eq!(
        record.members,
        vec![
            ora_db::PackInstallationMemberRecord {
                member_id: format!("official/{VISIBLE_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
            ora_db::PackInstallationMemberRecord {
                member_id: format!("official/{HIDDEN_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
        ]
    );
}

/// A member that was already installed when the pack named it is recorded as pre-existing, while
/// members the run created are recorded as pack-managed.
#[tokio::test]
async fn pack_install_records_created_members_as_managed_and_skips_as_pre_existing() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    // Pre-install the visible member so the pack run skips it instead of creating it.
    let visible_manifest = PluginManifest::parse(
        &std::fs::read_to_string(
            data_dir
                .path()
                .join("plugins")
                .join("sources")
                .join("github.com")
                .join("ora-space")
                .join("marketplace")
                .join("registry")
                .join("o")
                .join(VISIBLE_MEMBER)
                .join("orax.toml"),
        )
        .expect("read visible listing"),
    )
    .expect("parse visible listing");
    let digest = *ora_plugin_manifest::Sha256Digest::parse(
        &ora_utils::hash::sha256_file(fixture.member_artifacts[VISIBLE_MEMBER].as_path())
            .expect("hash artifact"),
    )
    .expect("digest")
    .as_bytes();
    Installer::new(ora_utils::http::LocalFileDownloader)
        .install(
            &visible_manifest,
            &ora_domain::PluginNamespace::official(),
            ResolvedReleaseSource::universal(
                ora_utils::http::DownloadSource::Local(
                    fixture.member_artifacts[VISIBLE_MEMBER].clone(),
                ),
                digest,
            ),
            data_dir.path(),
        )
        .await
        .expect("pre-install the visible member");

    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (_outcome, ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    api.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    let record = api
        .pack_installation(PACK_ID)
        .expect("load pack installation")
        .expect("the pack installation is recorded");
    assert_eq!(
        record.members,
        vec![
            ora_db::PackInstallationMemberRecord {
                member_id: format!("official/{VISIBLE_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::PreExisting,
            },
            ora_db::PackInstallationMemberRecord {
                member_id: format!("official/{HIDDEN_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
        ]
    );
}

/// Reinstall restores a member hidden by a bad newer version without changing its ownership.
#[tokio::test]
async fn pack_reinstall_preserves_ownership_of_a_reused_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    let members = member_table(HIDDEN_MEMBER);
    install_and_record_pack(data_dir.path(), &host, &members)
        .await
        .expect("install and record pack");
    let previous = host.pack_installation(PACK_ID).expect("load pack journal");
    let higher = ora_plugin_manager::installed_root(data_dir.path())
        .join("official")
        .join(HIDDEN_MEMBER)
        .join("2.0.0");
    std::fs::create_dir_all(&higher).expect("create broken higher version");
    std::fs::write(higher.join("orax.toml"), "invalid TOML").expect("write broken manifest");

    install_and_record_pack(data_dir.path(), &host, &members)
        .await
        .expect("reinstall pack");
    assert_eq!(
        host.pack_installation(PACK_ID).expect("load pack journal"),
        previous
    );
    assert!(member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"));
    assert!(!higher.exists());
}

/// The D4 presentation queries project the journal and reconciliation for the frontend: the
/// installed-packs list carries reconciled member states, and the uninstall plan separates
/// removable members from preserved ones with structured reasons.
#[tokio::test]
async fn pack_presentation_queries_project_journal_and_reconciliation() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");

    let installations = plugins
        .list_pack_installations(ListPackInstallationsRequest {})
        .expect("list pack installations")
        .packs;
    assert_eq!(installations.len(), 1);
    let installation = &installations[0];
    assert_eq!(installation.pack_id, PACK_ID);
    assert_eq!(
        installation
            .members
            .iter()
            .map(|member| (
                member.member_id.as_str(),
                member.version_at_install.as_str(),
                member.ownership,
                member.state.clone(),
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                format!("official/{VISIBLE_MEMBER}").as_str(),
                "1.0.0",
                ora_contracts::PackMemberOwnership::ManagedByPack,
                ora_contracts::PackMemberReconciliationState::ExpectedAndPresent,
            ),
            (
                format!("official/{HIDDEN_MEMBER}").as_str(),
                "1.0.0",
                ora_contracts::PackMemberOwnership::ManagedByPack,
                ora_contracts::PackMemberReconciliationState::ExpectedAndPresent,
            ),
        ]
    );

    let plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: PACK_ID.to_string(),
        })
        .expect("compute the uninstall plan")
        .plan
        .expect("the recorded pack plans");
    assert_eq!(
        plan.remove,
        vec![
            format!("official/{VISIBLE_MEMBER}"),
            format!("official/{HIDDEN_MEMBER}"),
        ]
    );
    assert!(plan.preserve.is_empty());
    assert!(plan.already_missing.is_empty());

    // An unrecorded pack id projects neither an installation nor a plan.
    assert!(
        plugins
            .list_pack_installations(ListPackInstallationsRequest {})
            .expect("list pack installations")
            .packs
            .iter()
            .all(|pack| pack.pack_id != "official/ora-space.absent")
    );
    assert!(
        plugins
            .pack_uninstall_plan(PackUninstallPlanRequest {
                plugin_id: "official/ora-space.absent".to_string(),
            })
            .expect("plan for an unrecorded pack")
            .plan
            .is_none(),
        "an unrecorded pack has no uninstall plan"
    );
}

/// The ownership journal is durable: a fresh plugin host on the same database reads the same
/// relationships without any re-install.
#[tokio::test]
async fn pack_ownership_survives_a_restart() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (_outcome, ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    api.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    let before = api
        .pack_installation(PACK_ID)
        .expect("load pack installation")
        .expect("the pack installation is recorded");

    // Reopen the plugin host over the same database: the relationships persist unchanged.
    drop(api);
    drop(pool);
    let restarted_pool = test_pool(data_dir.path());
    let restarted = pack_test_host(data_dir.path(), &restarted_pool);
    let after = restarted
        .pack_installation(PACK_ID)
        .expect("load pack installation after restart")
        .expect("the pack installation survives the restart");
    assert_eq!(after, before);
}

/// A member that is already installed is skipped without touching its version, while the rest
/// of the pack still installs.
#[tokio::test]
async fn pack_install_skips_an_already_installed_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    // Install the visible member first through the same chain, so the pack sees it installed.
    let visible_manifest = PluginManifest::parse(
        &std::fs::read_to_string(
            data_dir
                .path()
                .join("plugins")
                .join("sources")
                .join("github.com")
                .join("ora-space")
                .join("marketplace")
                .join("registry")
                .join("o")
                .join(VISIBLE_MEMBER)
                .join("orax.toml"),
        )
        .expect("read visible listing"),
    )
    .expect("parse visible listing");
    let digest = *ora_plugin_manifest::Sha256Digest::parse(
        &ora_utils::hash::sha256_file(fixture.member_artifacts[VISIBLE_MEMBER].as_path())
            .expect("hash artifact"),
    )
    .expect("digest")
    .as_bytes();
    Installer::new(ora_utils::http::LocalFileDownloader)
        .install(
            &visible_manifest,
            &namespace,
            ResolvedReleaseSource::universal(
                ora_utils::http::DownloadSource::Local(
                    fixture.member_artifacts[VISIBLE_MEMBER].clone(),
                ),
                digest,
            ),
            data_dir.path(),
        )
        .await
        .expect("pre-install the visible member");

    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    assert_eq!(
        preflight.already_installed(),
        vec![format!("official/{VISIBLE_MEMBER}")]
    );
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, _ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    match outcome {
        InstallOutcome::PackInstalled {
            members,
            skipped,
            failed,
        } => {
            assert_eq!(members, vec![format!("official/{HIDDEN_MEMBER}")]);
            assert_eq!(
                skipped,
                vec![format!("official/{VISIBLE_MEMBER}")],
                "the installed member is skipped, not reinstalled or reported as failed"
            );
            assert_eq!(failed, None);
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
}

/// Every static pack problem fails preflight before any member downloads or lands on disk.
#[tokio::test]
async fn pack_preflight_failures_leave_the_installed_tree_untouched() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );

    // Duplicate member: the same identifier declared twice.
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(HIDDEN_MEMBER)
        ),
    );
    let error = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect_err("duplicate member fails preflight");
    assert!(matches!(
        error.public_error(),
        PublicError::PackMemberDuplicate(_)
    ));

    // Self-reference: a member that names the pack itself.
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &member_table("ora-space.python-extension-pack"),
    );
    let error = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect_err("self-reference fails preflight");
    assert!(matches!(
        error.public_error(),
        PublicError::PackSelfReference(_)
    ));

    // Unresolved member: the identifier exists in no listing of the pack's source.
    let fixture = stage_pack_fixture(data_dir.path(), &member_table("ora-space.missing"));
    let error = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect_err("missing member fails preflight");
    assert!(matches!(
        error.public_error(),
        PublicError::PackMemberNotFound(_)
    ));

    // Nested pack: a member that is itself a pack listing.
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        "ora-space.nested-pack",
        &pack_listing("ora-space.nested-pack", &member_table(HIDDEN_MEMBER)),
    );
    let fixture = stage_pack_fixture(data_dir.path(), &member_table("ora-space.nested-pack"));
    let error = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect_err("nested pack fails preflight");
    assert!(matches!(
        error.public_error(),
        PublicError::PackMemberNested(_)
    ));

    // No applicable member: the only member is agent-gated and no agent is installed.
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &member_table_with_agents(VISIBLE_MEMBER, "\"ora-space.codex\""),
    );
    let error = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect_err("an agent-gated member without a match fails preflight");
    assert!(matches!(
        error.public_error(),
        PublicError::PackNoApplicableMembers(_)
    ));

    assert!(
        !data_dir.path().join("plugins").join("installed").exists(),
        "a failed preflight never touches the installed tree"
    );
}

/// Installs a discoverable agent to exercise bare and canonical member filters.
fn stage_codex_agent(root: &Path) {
    // The referenced agent is installed ahead of the pack: the matching rule reads the
    // installed tree, not the marketplace.
    let agent_root = root
        .join("plugins")
        .join("installed")
        .join("official")
        .join("ora-space.codex")
        .join("1.0.0");
    std::fs::create_dir_all(&agent_root).expect("create agent package dir");
    std::fs::write(
        agent_root.join("orax.toml"),
        "resolver = 1\nidentifier = \"ora-space.codex\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Codex agent\"\n",
    )
    .expect("write agent manifest");
    std::fs::write(agent_root.join("main.js"), "export {};\n").expect("write entrypoint");
}

/// A member whose agent reference matches an installed agent plugin applies and installs.
#[tokio::test]
async fn pack_install_applies_an_agent_gated_member_whose_agent_is_installed() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    stage_codex_agent(data_dir.path());
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &member_table_with_agents(VISIBLE_MEMBER, "\"ora-space.codex\""),
    );
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );

    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("the agent match admits the member");
    assert_eq!(preflight.already_installed(), Vec::<String>::new());
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, _ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    match outcome {
        InstallOutcome::PackInstalled {
            members,
            skipped,
            failed,
        } => {
            assert_eq!(members.len(), 1);
            assert_eq!(members[0], format!("official/{VISIBLE_MEMBER}"));
            assert!(skipped.is_empty());
            assert_eq!(failed, None);
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
}

struct ProgressLocalDownloader;

impl ora_utils::http::HttpDownload for ProgressLocalDownloader {
    async fn download(
        &self,
        request: ora_utils::http::DownloadRequest,
    ) -> Result<ora_utils::http::DownloadOutcome, ora_utils::http::DownloadError> {
        if let Some(progress) = &request.progress {
            progress(ora_utils::http::Progress {
                bytes: 0,
                total: Some(1),
            });
        }
        ora_utils::http::LocalFileDownloader.download(request).await
    }
}

/// Injects an unreleased generation log writer after the indicated version has landed.
fn hold_new_member_writer(
    root: &Path,
) -> (
    ora_utils::http::ProgressCallback,
    Arc<std::sync::Mutex<Option<ora_utils::fs::ExclusiveFileLock>>>,
) {
    let id = ora_domain::PluginId::parse(&format!("official/{HIDDEN_MEMBER}")).unwrap();
    let version = ora_plugin_manager::installed_root(root)
        .join(id.namespace())
        .join(id.name())
        .join("1.0.0");
    let logs = ora_plugin_lifecycle::PluginLogDirectories::new(root).path_for(&id);
    let held = Arc::new(std::sync::Mutex::new(None));
    let progress = Arc::new({
        let held = Arc::clone(&held);
        move |_| {
            if version.is_dir() {
                let mut handle = held.lock().unwrap();
                if handle.is_none() {
                    std::fs::create_dir_all(&logs).expect("create new log directory");
                    let path = logs.join(ora_plugin_runtime::WRITER_LOCK_FILE_NAME);
                    *handle = Some(
                        ora_utils::fs::ExclusiveFileLock::try_acquire(&path)
                            .expect("hold active log writer"),
                    );
                }
            }
        }
    });
    (progress, held)
}

/// A member that fails mid-run stops the pack and triggers the transactional rollback (D3-D):
/// the members created before the failure are removed in reverse order, the failed member never
/// lands, and the journal restores to its pre-run facts. This test pins the two-member shape of
/// that behavior; the deep rollback coverage lives in the D3-D tests below.
#[tokio::test]
async fn pack_install_stops_at_a_failing_member_and_rolls_back_created_members() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    // Corrupt the second member's artifact after staging so its digest no longer matches the
    // listing: the download fails during the run, after the first member has landed.
    std::fs::write(
        fixture.member_artifacts[VISIBLE_MEMBER].as_path(),
        b"corrupted",
    )
    .expect("corrupt the second member artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );

    let preflight = api
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = api
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("a member failure is reported inside a successful pack outcome");
    match outcome {
        InstallOutcome::PackInstalled {
            members,
            skipped,
            failed,
        } => {
            assert!(
                members.is_empty(),
                "the member that landed before the failure is rolled back"
            );
            assert!(skipped.is_empty());
            let failed = failed.expect("the failed member is identified");
            assert_eq!(failed.plugin_id, format!("official/{VISIBLE_MEMBER}"));
            assert!(!failed.error_code.is_empty());
            assert!(
                failed.rollback_failures.is_empty(),
                "the rollback of a single created member succeeds"
            );
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
    assert!(
        !data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join(HIDDEN_MEMBER)
            .join("1.0.0")
            .is_dir(),
        "the completed member is rolled back (D3-D transactional semantics)"
    );
    assert_eq!(ledger.rollback_failed(), Vec::<String>::new());
    assert_eq!(ledger.installed(), &[]);
}

/// A locally imported Hook package installs as an ordinary plugin, and the installed entry reports
/// the executable the host would run together with the target it was built for.
#[test]
fn importing_a_hook_package_reports_its_executable_and_target() {
    with_trace_logging(|| {
        let Some(host) = ora_plugin_registry::current_host_target() else {
            eprintln!("skipping Hook import: compiled host is not a plugin target");
            return;
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(async move {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let api = test_plugin_api(data_dir.path(), &pool);
                let package = data_dir.path().join("rtk.orax");
                write_hook_orax(&package, "rtk-ai.rtk", Some(host.as_str()));

                let response = api
                    .import(ImportPluginRequest {
                        hook_execution_acknowledged: false,
                        path: package.to_string_lossy().into_owned(),
                    })
                    .await
                    .expect("import Hook package");
                assert_eq!(
                    response,
                    ora_contracts::ImportPluginResponse {
                        workflows: Vec::new(),
                        plugin_id: "local/rtk-ai.rtk".to_string(),
                        outcome: InstallOutcome::Installed,
                    },
                    "a Hook import is an ordinary install with no conflict outcome"
                );

                let listed = api
                    .list_installed(ListInstalledPluginsRequest {})
                    .expect("installed snapshot");
                let installed = listed
                    .plugins
                    .iter()
                    .find(|plugin| plugin.id == "local/rtk-ai.rtk")
                    .expect("the imported Hook is listed");
                assert_eq!(
                    installed.contribution,
                    ora_contracts::InstalledPluginContribution::Hook {
                        executable: "assets/rtk.exe".to_string(),
                        supported_agents: Vec::new(),
                        target: Some(host.as_str().to_string()),
                    }
                );
            });
    });
}

/// One Start-only workflow document the run engine accepts, carrying an explicit version.
const WORKFLOW_DOCUMENT: &str = r#"{"name":"导入流程","version":"1.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"开始"}}],"edges":[]}"#;

/// Writes a Workflow `.orax` carrying the given `assets/workflows/<name>` documents.
fn write_workflow_orax(path: &Path, identifier: &str, documents: &[(&str, &str)]) {
    write_workflow_orax_version(path, identifier, "0.1.0", documents);
}

/// Writes a Workflow `.orax` whose manifest declares `version`.
///
/// The installer refuses a package whose own version disagrees with the listing that delivered it,
/// so an upgrade fixture has to state the new version in both places.
fn write_workflow_orax_version(
    path: &Path,
    identifier: &str,
    version: &str,
    documents: &[(&str, &str)],
) {
    let documents = documents
        .iter()
        .map(|(name, contents)| (*name, contents.as_bytes()))
        .collect::<Vec<_>>();
    write_workflow_orax_version_bytes(path, identifier, version, &documents);
}

/// Writes a Workflow `.orax` carrying raw document bytes, so a fixture can hold non-UTF-8 content.
fn write_workflow_orax_version_bytes(
    path: &Path,
    identifier: &str,
    version: &str,
    documents: &[(&str, &[u8])],
) {
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"workflow\"\nversion = \"{version}\"\ndescription = \"Workflow package\"\n"
    );
    let mut writer = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default();
    writer.start_file("orax.toml", options).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    for (name, contents) in documents {
        writer
            .start_file(format!("assets/workflows/{name}"), options)
            .unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap();
}

/// A workflow document whose bytes are not UTF-8: a GBK-encoded name inside otherwise valid
/// JSON shape, so only reading the file as text can refuse it.
fn non_utf8_document_bytes() -> Vec<u8> {
    let mut bytes = br#"{"name":""#.to_vec();
    bytes.extend_from_slice(&[0xB5, 0xBC, 0xC8, 0xEB]);
    bytes.extend_from_slice(
        br#"","version":"2.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"start"}}],"edges":[]}"#,
    );
    bytes
}

/// A Workflow package installs and turns each document into a workflow with a published
/// snapshot, reporting one malformed document on its own without costing the user the working
/// workflow beside it.
#[test]
fn imports_workflow_package_documents_alongside_the_plugin() {
    with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(async move {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let api = test_plugin_api(data_dir.path(), &pool);
                let archive = data_dir.path().join("workflows.orax");
                write_workflow_orax(
                    &archive,
                    "ora.workflows",
                    &[
                        ("1.0.0.json", WORKFLOW_DOCUMENT),
                        ("2.0.0.json", "{ not json"),
                    ],
                );

                let response = api
                    .import(ImportPluginRequest {
                        path: archive.to_string_lossy().into_owned(),
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .expect("import workflow package");

                // The package itself installs under the reserved local namespace.
                assert_eq!(response.plugin_id, "local/ora.workflows");
                assert_eq!(response.outcome, InstallOutcome::Installed);

                let [imported, failed] = response.workflows.as_slice() else {
                    panic!(
                        "expected two document outcomes, got {:?}",
                        response.workflows
                    );
                };
                let ImportedWorkflowOutcome::Imported {
                    source_file,
                    workflow_id,
                    name,
                    version,
                } = imported
                else {
                    panic!("expected the valid document to import, got {imported:?}");
                };
                assert_eq!(source_file, "assets/workflows/1.0.0.json");
                assert_eq!(name, "导入流程");
                assert_eq!(version, "1.0.0");
                assert!(
                    !workflow_id.is_empty(),
                    "import must report the created workflow"
                );

                let ImportedWorkflowOutcome::Failed {
                    source_file,
                    reason,
                } = failed
                else {
                    panic!("expected the malformed document to fail, got {failed:?}");
                };
                assert_eq!(source_file, "assets/workflows/2.0.0.json");
                assert!(reason.contains("not valid JSON"), "{reason}");
            });
    });
}

/// An exported While-Loop workflow document: top-level `schemaVersion: 2` plus the Loop container
/// and its member nodes, matching Desktop's `serializeWorkflowExport` output.
const LOOP_WORKFLOW_DOCUMENT: &str = r##"{"name":"循环流程","version":"2.0.0","schemaVersion":2,"viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"开始"}},{"id":"loop-1","type":"workflow","position":{"x":200,"y":0},"data":{"kind":"loop","title":"Refine","description":"","loopConfig":{"maxIterations":3,"maxIterationsBehavior":"succeed","variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":"seed"},"feedback":["refine-agent","output"]}],"until":{"logic":"and","conditions":[{"variableSelector":["refine-agent","output"],"operator":"not_empty"}]},"outputs":[{"name":"result","variableSelector":["refine-agent","output"]}]}}},{"id":"entry","type":"workflow","parentId":"loop-1","position":{"x":80,"y":100},"data":{"kind":"start","title":"循环开始","containerId":"loop-1"}},{"id":"refine-agent","type":"workflow","parentId":"loop-1","position":{"x":80,"y":200},"data":{"kind":"agent","title":"Refine draft","description":"","containerId":"loop-1","agentConfig":{"schemaVersion":3,"executor":{"agentCli":"codex","modelId":"gpt-5"},"roleId":"R","skills":[],"mcps":[],"prompt":"Write"}}}],"edges":[{"id":"e-start-loop","source":"start","target":"loop-1","type":"workflow"},{"id":"e-entry-refine","source":"entry","target":"refine-agent","type":"workflow"}]}"##;

/// A While-Loop workflow with `failBranch`: v3 envelope carrying an inner `schemaVersion: 2` graph
/// and a connected fail-port edge, matching Desktop's `serializeWorkflowExport` output.
const LOOP_FAIL_BRANCH_WORKFLOW_DOCUMENT: &str = r##"{"name":"循环失败分支流程","version":"3.0.0","schemaVersion":3,"graph":{"schemaVersion":2,"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"开始"}},{"id":"loop-1","type":"workflow","position":{"x":200,"y":0},"data":{"kind":"loop","title":"Refine","description":"","loopConfig":{"maxIterations":3,"maxIterationsBehavior":"succeed","variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":"seed"},"feedback":["refine-agent","output"]}],"until":{"logic":"and","conditions":[{"variableSelector":["refine-agent","output"],"operator":"not_empty"}]},"outputs":[{"name":"result","variableSelector":["refine-agent","output"]}]}}},{"id":"entry","type":"workflow","parentId":"loop-1","position":{"x":80,"y":100},"data":{"kind":"start","title":"循环开始","containerId":"loop-1"}},{"id":"refine-agent","type":"workflow","parentId":"loop-1","position":{"x":80,"y":200},"data":{"kind":"agent","title":"Refine draft","description":"","containerId":"loop-1","failureStrategy":"failBranch","agentConfig":{"schemaVersion":3,"executor":{"agentCli":"codex","modelId":"gpt-5"},"roleId":"R","skills":[],"mcps":[],"prompt":"Write"}}},{"id":"fallback-agent","type":"workflow","parentId":"loop-1","position":{"x":80,"y":300},"data":{"kind":"agent","title":"Fallback","description":"","containerId":"loop-1","agentConfig":{"schemaVersion":3,"executor":{"agentCli":"codex","modelId":"gpt-5"},"roleId":"R","skills":[],"mcps":[],"prompt":"Fallback"}}}],"edges":[{"id":"e-start-loop","source":"start","target":"loop-1","type":"workflow"},{"id":"e-entry-refine","source":"entry","target":"refine-agent","type":"workflow"},{"id":"e-refine-fallback","source":"refine-agent","sourceHandle":"fail","target":"fallback-agent","type":"workflow"}]}}"##;

/// The same Loop document exported by the buggy path: the Loop container is present without the
/// top-level `schemaVersion: 2` the executable-graph parser requires.
const LOOP_WITHOUT_SCHEMA_VERSION_DOCUMENT: &str = r##"{"name":"缺少版本的循环流程","version":"4.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"开始"}},{"id":"loop-1","type":"workflow","position":{"x":200,"y":0},"data":{"kind":"loop","title":"Refine","description":"","loopConfig":{"maxIterations":3,"maxIterationsBehavior":"succeed","variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":"seed"},"feedback":["refine-agent","output"]}],"until":{"logic":"and","conditions":[{"variableSelector":["refine-agent","output"],"operator":"not_empty"}]},"outputs":[{"name":"result","variableSelector":["refine-agent","output"]}]}}},{"id":"entry","type":"workflow","parentId":"loop-1","position":{"x":80,"y":100},"data":{"kind":"start","title":"循环开始","containerId":"loop-1"}},{"id":"refine-agent","type":"workflow","parentId":"loop-1","position":{"x":80,"y":200},"data":{"kind":"agent","title":"Refine draft","description":"","containerId":"loop-1","agentConfig":{"schemaVersion":3,"executor":{"agentCli":"codex","modelId":"gpt-5"},"roleId":"R","skills":[],"mcps":[],"prompt":"Write"}}}],"edges":[{"id":"e-start-loop","source":"start","target":"loop-1","type":"workflow"},{"id":"e-entry-refine","source":"entry","target":"refine-agent","type":"workflow"}]}"##;

/// Exported flat, While-Loop, and While-Loop + `failBranch` documents all import from one local
/// `.orax` package, including when a skill plugin has already been imported first.
#[tokio::test]
async fn local_import_accepts_exported_loop_workflow_package_and_existing_skill_plugin() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = test_plugin_api(data_dir.path(), &pool);

    let skill_archive = data_dir.path().join("review-skill.orax");
    write_skill_orax(&skill_archive, "ora.review-skill");
    let skill_response = api
        .import(ImportPluginRequest {
            path: skill_archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import the skill package first");
    assert_eq!(skill_response.plugin_id, "local/ora.review-skill");
    assert_eq!(skill_response.outcome, InstallOutcome::Installed);

    let archive = data_dir.path().join("workflows.orax");
    write_workflow_orax(
        &archive,
        "ora.workflows",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT),
            ("2.0.0.json", LOOP_WORKFLOW_DOCUMENT),
            ("3.0.0.json", LOOP_FAIL_BRANCH_WORKFLOW_DOCUMENT),
        ],
    );

    let response = api
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import workflow package");

    assert_eq!(response.plugin_id, "local/ora.workflows");
    assert_eq!(response.outcome, InstallOutcome::Installed);
    let imported: Vec<(&str, &str, &str)> = response
        .workflows
        .iter()
        .map(|outcome| match outcome {
            ImportedWorkflowOutcome::Imported {
                source_file,
                name,
                version,
                ..
            } => (source_file.as_str(), name.as_str(), version.as_str()),
            other => panic!("expected imported outcome, got {other:?}"),
        })
        .collect();
    assert_eq!(
        imported,
        vec![
            ("assets/workflows/1.0.0.json", "导入流程", "1.0.0"),
            ("assets/workflows/2.0.0.json", "循环流程", "2.0.0"),
            ("assets/workflows/3.0.0.json", "循环失败分支流程", "3.0.0"),
        ]
    );
    let names = listed_workflow_names(&pool);
    assert_eq!(names.len(), 3);
    for expected in ["导入流程", "循环流程", "循环失败分支流程"] {
        assert!(
            names.contains(&expected.to_string()),
            "missing imported workflow {expected}: {names:?}"
        );
    }
}

/// A Loop document missing top-level `schemaVersion: 2` is reported as that document's failure;
/// the plugin still installs and the valid flat document beside it imports normally.
#[tokio::test]
async fn local_import_reports_missing_loop_schema_version_as_document_failure() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = test_plugin_api(data_dir.path(), &pool);
    let archive = data_dir.path().join("workflows.orax");
    write_workflow_orax(
        &archive,
        "ora.workflows",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT),
            ("2.0.0.json", LOOP_WITHOUT_SCHEMA_VERSION_DOCUMENT),
        ],
    );

    let response = api
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import workflow package");

    assert_eq!(response.outcome, InstallOutcome::Installed);
    let [imported, failed] = response.workflows.as_slice() else {
        panic!(
            "expected two document outcomes, got {:?}",
            response.workflows
        );
    };
    assert!(
        matches!(
            imported,
            ImportedWorkflowOutcome::Imported { source_file, name, .. }
                if source_file == "assets/workflows/1.0.0.json" && name == "导入流程"
        ),
        "the valid flat document imports: {imported:?}"
    );
    let ImportedWorkflowOutcome::Failed {
        source_file,
        reason,
    } = failed
    else {
        panic!("expected the missing-version document to fail, got {failed:?}");
    };
    assert_eq!(source_file, "assets/workflows/2.0.0.json");
    assert_eq!(
        reason,
        "document is not an executable workflow graph: invalid node: container graphs require schemaVersion 2"
    );
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
}

/// Marketplace installation of a workflow package imports exported While-Loop documents too.
#[tokio::test]
async fn marketplace_install_imports_exported_loop_workflow_documents() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.loop-workflow";
    const PLUGIN_ID: &str = "official/ora-space.loop-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[
            ("1-loop.json", LOOP_WORKFLOW_DOCUMENT),
            (
                "2-loop-fail-branch.json",
                LOOP_FAIL_BRANCH_WORKFLOW_DOCUMENT,
            ),
        ],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the loop workflow package from the marketplace");

    assert_eq!(installed.outcome, InstallOutcome::Installed);
    let imported: Vec<(&str, &str)> = installed
        .workflows
        .iter()
        .map(|outcome| match outcome {
            MarketplaceWorkflowOutcome::Imported {
                source_file, name, ..
            } => (source_file.as_str(), name.as_str()),
            other => panic!("expected marketplace imported outcome, got {other:?}"),
        })
        .collect();
    assert_eq!(
        imported,
        vec![
            ("assets/workflows/1-loop.json", "循环流程"),
            (
                "assets/workflows/2-loop-fail-branch.json",
                "循环失败分支流程"
            ),
        ]
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["循环失败分支流程".to_string(), "循环流程".to_string()]
    );
}

/// circus#1024 regression: a local document that is not UTF-8 is that document's failure, not
/// the import's: the package lands and the working document beside it still becomes a workflow.
#[tokio::test]
async fn imports_a_non_utf8_document_as_its_own_failure() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = test_plugin_api(data_dir.path(), &pool);
    let archive = data_dir.path().join("workflows.orax");
    write_workflow_orax_version_bytes(
        &archive,
        "ora.workflows",
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT.as_bytes()),
            ("2.0.0.json", &non_utf8_document_bytes()),
        ],
    );

    let response = api
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import the workflow package");

    assert_eq!(response.outcome, InstallOutcome::Installed);
    let [imported, failed] = response.workflows.as_slice() else {
        panic!(
            "expected two document outcomes, got {:?}",
            response.workflows
        );
    };
    assert!(
        matches!(
            imported,
            ImportedWorkflowOutcome::Imported { source_file, .. }
                if source_file == "assets/workflows/1.0.0.json"
        ),
        "the valid document imports: {imported:?}"
    );
    let ImportedWorkflowOutcome::Failed {
        source_file,
        reason,
    } = failed
    else {
        panic!("expected the non-UTF-8 document to fail, got {failed:?}");
    };
    assert_eq!(source_file, "assets/workflows/2.0.0.json");
    assert!(reason.contains("UTF-8"), "{reason}");
}

/// A fresh pack install reconciles every member as present at the recorded version.
#[tokio::test]
async fn reconcile_reports_expected_present_after_a_fresh_pack_install() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &api,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    let reconciliation = api
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile the recorded pack")
        .expect("the recorded pack reconciles");
    assert_eq!(reconciliation.pack_id(), PACK_ID);
    assert_eq!(
        reconciliation.members(),
        vec![
            PackMemberReconciliation::ExpectedAndPresent {
                member_id: format!("official/{VISIBLE_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
            PackMemberReconciliation::ExpectedAndPresent {
                member_id: format!("official/{HIDDEN_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
        ]
    );
}

/// An externally deleted member reconciles as missing, with the journal untouched.
#[tokio::test]
async fn reconcile_identifies_a_missing_member_without_touching_the_ledger() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &api,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    std::fs::remove_dir_all(
        data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join(HIDDEN_MEMBER),
    )
    .expect("delete the member externally");
    let reconciliation = api
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile the recorded pack")
        .expect("the recorded pack reconciles");
    assert_eq!(
        reconciliation.members(),
        vec![
            PackMemberReconciliation::ExpectedAndPresent {
                member_id: format!("official/{VISIBLE_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
            PackMemberReconciliation::Missing {
                member_id: format!("official/{HIDDEN_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
        ]
    );
    let journal = api
        .pack_installation(PACK_ID)
        .expect("load the journal")
        .expect("the journal survives reconciliation");
    assert_eq!(journal.members.len(), 2);
}

/// An independently upgraded member reconciles as version-changed: the classification changes
/// but the journal keeps the historical version and the original ownership for both ownership
/// kinds.
#[tokio::test]
async fn reconcile_identifies_an_independently_upgraded_member_and_keeps_the_journal_facts() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    // The visible member is pre-installed, so the journal records it as pre-existing.
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    install_and_record_pack(
        data_dir.path(),
        &api,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    // Both members are upgraded independently after the pack install.
    install_member_version(data_dir.path(), HIDDEN_MEMBER, "2.0.0").await;
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "2.0.0").await;
    let reconciliation = api
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile the recorded pack")
        .expect("the recorded pack reconciles");
    assert_eq!(
        reconciliation.members(),
        vec![
            PackMemberReconciliation::VersionChanged {
                member_id: format!("official/{VISIBLE_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                current_version: "2.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::PreExisting,
            },
            PackMemberReconciliation::VersionChanged {
                member_id: format!("official/{HIDDEN_MEMBER}"),
                version_at_install: "1.0.0".to_string(),
                current_version: "2.0.0".to_string(),
                ownership: ora_db::PackMemberOwnership::ManagedByPack,
            },
        ]
    );
    // Reconciliation is read-only: the journal still records the historical facts.
    let journal = api
        .pack_installation(PACK_ID)
        .expect("load the journal")
        .expect("the journal survives reconciliation");
    assert!(
        journal
            .members
            .iter()
            .all(|member| { member.version_at_install == "1.0.0" })
    );
}

/// Reconciliation never invents a relationship for a pack that no install ever recorded.
#[tokio::test]
async fn reconcile_returns_none_for_an_unrecorded_pack() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = pack_test_host(data_dir.path(), &pool);
    assert_eq!(
        api.reconcile_pack_installation(PACK_ID).expect("reconcile"),
        None
    );
}
/// Confirms the currently disclosed automatic removal and Hook sets through the public API.
fn current_pack_request(plugins: &Plugins) -> Result<UninstallPackRequest, crate::BackendError> {
    let plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: PACK_ID.to_owned(),
        })?
        .plan
        .expect("installed pack has a plan");
    let acknowledged_hooks = plan
        .hooks
        .iter()
        .filter(|hook| hook.has_deinit && plan.remove.contains(&hook.member_id))
        .cloned()
        .collect();
    Ok(UninstallPackRequest {
        pack_id: PACK_ID.to_owned(),
        data_disposition: PluginDataDisposition::Delete,
        expected_remove_member_ids: plan.remove,
        force_remove_member_ids: vec![],
        force_remove_data_disposition: PluginDataDisposition::Retain,
        acknowledged_hooks,
    })
}

/// Runs a fresh plan through the independent pack removal operation.
async fn uninstall_test_pack(
    plugins: &Plugins,
) -> Result<UninstallPackResponse, crate::BackendError> {
    plugins.uninstall_pack(current_pack_request(plugins)?).await
}
/// A fresh pack uninstall removes every member the pack created and clears the journal.
#[tokio::test]
async fn pack_uninstall_removes_every_managed_member_and_clears_the_journal() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");

    let response = uninstall_test_pack(&plugins)
        .await
        .expect("uninstall the pack");
    assert_eq!(response.pack_id, PACK_ID);
    assert_eq!(response.failed, None);
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the managed member is removed"
    );
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the other managed member is removed"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal is cleared once every relationship is released"
    );
}

/// A blocked middle member retains its own and subsequent relationships until retry.
#[cfg(windows)]
#[tokio::test]
async fn pack_uninstall_continues_after_directory_contention() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(TRAILING_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    let plan = host.pack_uninstall_plan_internal(PACK_ID).unwrap().unwrap();
    let [first_member, blocked_member, trailing_member] = plan.remove.as_slice() else {
        panic!("expected three removable members");
    };
    let first_id = ora_domain::PluginId::parse(first_member).unwrap();
    let trailing_id = ora_domain::PluginId::parse(trailing_member).unwrap();
    let mut expected_remaining = host.pack_installation(PACK_ID).unwrap().unwrap();
    expected_remaining
        .members
        .retain(|member| member.member_id != *first_member);
    let blocked_id = ora_domain::PluginId::parse(blocked_member).unwrap();
    let log_directory =
        ora_plugin_lifecycle::PluginLogDirectories::new(data_dir.path()).path_for(&blocked_id);
    fs::create_dir_all(&log_directory).unwrap();
    let log_path = log_directory.join("plugin.log");
    fs::write(&log_path, "{}").unwrap();
    let held_open = File::open(&log_path).unwrap();
    let trailing_log_directory =
        ora_plugin_lifecycle::PluginLogDirectories::new(data_dir.path()).path_for(&trailing_id);
    fs::create_dir_all(&trailing_log_directory).unwrap();
    let trailing_log = trailing_log_directory.join("plugin.log");
    fs::write(&trailing_log, "trailing member log").unwrap();

    let request = current_pack_request(&plugins).unwrap();
    let response = plugins.uninstall_pack(request.clone()).await.unwrap();
    assert_eq!(response.removed_member_ids, vec![first_member.clone()]);
    assert_eq!(
        response.failed,
        Some(ora_contracts::PackUninstallFailure {
            member_id: blocked_member.clone(),
            error_code: "plugin_uninstall_directory_occupied".into(),
        })
    );
    assert_eq!(
        plugins
            .uninstall_pack(request)
            .await
            .unwrap_err()
            .public_error()
            .code(),
        "pack_uninstall_plan_changed"
    );
    let remaining = host.pack_installation(PACK_ID).unwrap().unwrap();
    assert_eq!(remaining, expected_remaining);
    assert!(!member_installed(data_dir.path(), first_id.name(), "1.0.0"));
    assert!(member_installed(
        data_dir.path(),
        blocked_id.name(),
        "1.0.0"
    ));

    assert!(member_installed(
        data_dir.path(),
        trailing_id.name(),
        "1.0.0"
    ));
    assert_eq!(
        fs::read_to_string(&trailing_log).unwrap(),
        "trailing member log"
    );

    drop(held_open);
    assert_eq!(
        uninstall_test_pack(&plugins)
            .await
            .expect("retry uninstall")
            .failed,
        None
    );
    assert!(!member_installed(data_dir.path(), first_id.name(), "1.0.0"));
    assert!(!member_installed(
        data_dir.path(),
        blocked_id.name(),
        "1.0.0"
    ));
    assert!(!log_directory.exists());
    assert!(!member_installed(
        data_dir.path(),
        trailing_id.name(),
        "1.0.0"
    ));
    assert!(!trailing_log_directory.exists());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
}

/// A pre-existing member survives the pack uninstall: the pack never created it, so it never
/// touches it, and the relationship is simply released.
#[tokio::test]
async fn pack_uninstall_preserves_a_pre_existing_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");

    uninstall_test_pack(&plugins)
        .await
        .expect("uninstall the pack");
    assert!(
        member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the pre-existing member survives the pack uninstall"
    );
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the managed member is removed"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the released relationship leaves no journal"
    );
}

/// A member the pack created but the user independently upgraded survives the pack uninstall.
#[tokio::test]
async fn pack_uninstall_preserves_an_independently_upgraded_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    install_member_version(data_dir.path(), HIDDEN_MEMBER, "2.0.0").await;

    uninstall_test_pack(&plugins)
        .await
        .expect("uninstall the pack");
    assert!(
        member_installed(data_dir.path(), HIDDEN_MEMBER, "2.0.0"),
        "the independently upgraded member is preserved"
    );
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the member that stayed at its recorded version is removed"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal is cleared after the run"
    );
}

/// A managed member that is already missing releases its relationship without filesystem work,
/// and the pack uninstall still completes.
#[tokio::test]
async fn pack_uninstall_completes_when_a_managed_member_is_already_missing() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");
    use ora_application::SkillRepository;
    let skills = ora_db::SqliteSkillRepository::new(pool.clone());
    assert!(
        !skills
            .list_skills()
            .expect("query Skills before uninstall")
            .is_empty()
    );
    std::fs::remove_dir_all(
        data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join(HIDDEN_MEMBER),
    )
    .expect("delete the member externally");

    let db = rusqlite::Connection::open(data_dir.path().join("test.sqlite")).expect("open SQLite");
    db.execute_batch(
        "CREATE TRIGGER reject_missing_member_skill_cleanup
         BEFORE UPDATE OF is_deleted ON skills
         WHEN OLD.namespace = 'official/ora-space.python-core' AND NEW.is_deleted = 1
         BEGIN SELECT RAISE(ABORT, 'injected projection failure'); END;",
    )
    .expect("inject projection failure");
    let response = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(
        response
            .failed
            .as_ref()
            .map(|failure| failure.member_id.as_str()),
        Some("official/ora-space.python-core")
    );
    let excluded = |name: &str| {
        data_dir
            .path()
            .join("plugins")
            .join("default-install-exclusions")
            .join(ora_utils::hash::sha256_hex(
                format!("official/{name}").as_bytes(),
            ))
            .is_file()
    };
    assert!(excluded(VISIBLE_MEMBER));
    assert!(!excluded(HIDDEN_MEMBER));
    let surviving = host
        .pack_installation(PACK_ID)
        .expect("read pack journal")
        .expect("failed member keeps journal");
    assert_eq!(surviving.members.len(), 1);
    assert_eq!(
        surviving.members[0].member_id,
        format!("official/{HIDDEN_MEMBER}")
    );
    assert_eq!(
        skills
            .list_skills()
            .expect("read surviving projection")
            .len(),
        1
    );
    db.execute_batch("DROP TRIGGER reject_missing_member_skill_cleanup;")
        .expect("remove failure");

    assert_eq!(
        uninstall_test_pack(&plugins)
            .await
            .expect("the missing member does not fail the uninstall")
            .failed,
        None
    );
    assert!(excluded(HIDDEN_MEMBER));
    assert!(
        skills
            .list_skills()
            .expect("query Skills after uninstall")
            .is_empty()
    );
    assert!(host.lifecycle.list_installed_plugins().plugins.is_empty());
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the remaining member is still removed"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal is cleared"
    );
}

/// Uninstall planning distinguishes unsupported members from positively invalid packages.
#[tokio::test]
async fn pack_uninstall_distinguishes_unsupported_from_confirmed_invalid() {
    use ora_application::SkillRepository;
    let _trace = trace_guard();
    let dir = TempDir::new().expect("profile");
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    install_and_record_pack(dir.path(), &host, &member_table(HIDDEN_MEMBER))
        .await
        .expect("install pack");
    let package = ora_plugin_manager::installed_root(dir.path())
        .join("official")
        .join(HIDDEN_MEMBER)
        .join("1.0.0");
    let manifest = package.join("orax.toml");
    let original = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        original.replace("resolver = 1", "resolver = 999"),
    )
    .unwrap();
    let shown = plugins
        .list_pack_installations(ListPackInstallationsRequest {})
        .unwrap();
    assert_eq!(
        shown.packs[0].members[0].state,
        ora_contracts::PackMemberReconciliationState::ResolverUnsupported
    );
    let plan = plugins.pack_uninstall_plan(PackUninstallPlanRequest {
        plugin_id: PACK_ID.to_owned(),
    });
    assert_eq!(
        plan.unwrap_err().public_error().code(),
        "pack_member_resolver_unsupported"
    );
    let skills = ora_db::SqliteSkillRepository::new(pool);
    assert_eq!(skills.list_skills().unwrap().len(), 1);

    std::fs::write(&manifest, "invalid TOML").unwrap();
    uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), "invalid TOML");
    assert!(skills.list_skills().unwrap().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
}

/// A shared managed member with inconclusive discovery blocks removal; a confirmed invalid
/// package releases only the source relationship and does not transfer reclamation rights.
#[tokio::test]
async fn pack_uninstall_shared_invalid_member_releases_only_source() {
    use ora_application::SkillRepository;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    install_and_record_pack(dir.path(), &host, &member_table(HIDDEN_MEMBER))
        .await
        .unwrap();
    let member_id = format!("official/{HIDDEN_MEMBER}");
    let survivor = "official/surviving-pack";
    let journal = SqlitePackInstallationRepository::new(pool.clone());
    journal.upsert_pack(survivor, SOURCE_URL, 10).unwrap();
    let reference = ora_db::PackInstallationMemberRecord {
        member_id: member_id.clone(),
        version_at_install: "1.0.0".into(),
        ownership: ora_db::PackMemberOwnership::PreExisting,
    };
    journal.upsert_member(survivor, &reference, 10).unwrap();

    let manifest = ora_plugin_manager::installed_root(dir.path())
        .join("official")
        .join(HIDDEN_MEMBER)
        .join("1.0.0")
        .join("orax.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    let before = host.pack_installation(PACK_ID).unwrap();
    let skills = ora_db::SqliteSkillRepository::new(pool);
    fs::write(
        &manifest,
        original.replace("resolver = 1", "resolver = 999"),
    )
    .unwrap();
    let error = current_pack_request(&plugins).unwrap_err();
    assert_eq!(
        error.public_error().code(),
        "pack_member_resolver_unsupported"
    );
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), before);
    assert_eq!(
        journal.load_member(survivor, &member_id).unwrap(),
        Some(reference.clone())
    );
    assert_eq!(skills.list_skills().unwrap().len(), 1);

    fs::write(&manifest, "invalid TOML").unwrap();
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.already_missing_member_ids, vec![member_id.clone()]);
    assert!(outcome.removed_member_ids.is_empty());
    assert!(skills.list_skills().unwrap().is_empty());
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "invalid TOML");
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert_eq!(
        journal.load_member(survivor, &member_id).unwrap(),
        Some(reference)
    );
    let last = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: survivor.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(last.failed, None);
    assert!(skills.list_skills().unwrap().is_empty());
    assert!(host.pack_installation(survivor).unwrap().is_none());
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "invalid TOML");
}

/// A sharing violation blocks managed-member uninstall and preserves the journal until retry.
#[cfg(windows)]
#[tokio::test]
async fn pack_uninstall_retries_after_a_member_manifest_becomes_readable() {
    use ora_application::SkillRepository;
    use std::os::windows::fs::OpenOptionsExt;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    install_and_record_pack(dir.path(), &host, &member_table(HIDDEN_MEMBER))
        .await
        .unwrap();
    let root = ora_plugin_manager::installed_root(dir.path())
        .join("official")
        .join(HIDDEN_MEMBER)
        .join("1.0.0");
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("orax.toml"))
        .unwrap();
    let shown = plugins
        .list_pack_installations(ListPackInstallationsRequest {})
        .unwrap();
    assert_eq!(
        shown.packs[0].members[0].state,
        ora_contracts::PackMemberReconciliationState::Unreadable
    );
    let request = UninstallPackRequest {
        pack_id: PACK_ID.to_owned(),
        data_disposition: PluginDataDisposition::Delete,
        expected_remove_member_ids: vec![format!("official/{HIDDEN_MEMBER}")],
        force_remove_member_ids: vec![],
        force_remove_data_disposition: PluginDataDisposition::Retain,
        acknowledged_hooks: vec![],
    };
    assert_eq!(
        plugins
            .pack_uninstall_plan(PackUninstallPlanRequest {
                plugin_id: PACK_ID.to_owned()
            })
            .unwrap_err()
            .public_error()
            .code(),
        "pack_member_unreadable"
    );
    assert_eq!(
        plugins
            .uninstall_pack(request.clone())
            .await
            .unwrap_err()
            .public_error()
            .code(),
        "pack_member_unreadable"
    );
    let skills = ora_db::SqliteSkillRepository::new(pool);
    assert_eq!(skills.list_skills().unwrap().len(), 1);
    assert!(host.pack_installation(PACK_ID).unwrap().is_some());
    assert!(root.is_dir());
    drop(guard);
    assert_eq!(uninstall_test_pack(&plugins).await.unwrap().failed, None);
    assert!(skills.list_skills().unwrap().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
}

/// A failed local install retracts only the new version and restores the prior Skill projection.
#[tokio::test]
async fn local_install_projection_failure_retracts_only_the_new_version() {
    use ora_application::SkillRepository;
    let _trace = trace_guard();
    let dir = TempDir::new().expect("profile");
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let (old, _) = build_skill_artifact_v(dir.path(), HIDDEN_MEMBER, "1.0.0");
    let (new, _) = build_skill_artifact_v(dir.path(), HIDDEN_MEMBER, "2.0.0");
    let request = |path: PathBuf| ora_contracts::ImportPluginRequest {
        path: path.to_string_lossy().into_owned(),
        hook_execution_acknowledged: false,
    };
    plugins.import(request(old)).await.expect("import baseline");
    let plugin = ora_domain::PluginId::parse(&format!("local/{HIDDEN_MEMBER}")).unwrap();
    let historical = host
        .lifecycle
        .plugin_data_directories()
        .ensure(&plugin)
        .unwrap()
        .join("history");
    std::fs::write(&historical, "keep").unwrap();
    let db = rusqlite::Connection::open(dir.path().join("test.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_new_skill BEFORE INSERT ON skills
         WHEN INSTR(NEW.package_root, '2.0.0') > 0
         BEGIN SELECT RAISE(ABORT, 'injected v2 projection failure'); END;",
    )
    .unwrap();
    plugins
        .import(request(new))
        .await
        .expect_err("projection must fail");
    let installed = host
        .lifecycle
        .installed_plugin(&plugin)
        .expect("previous package discoverable");
    assert_eq!(installed.version.to_string(), "1.0.0");
    assert!(!installed.package_root.with_file_name("2.0.0").exists());
    assert_eq!(std::fs::read_to_string(historical).unwrap(), "keep");
    let skills = ora_db::SqliteSkillRepository::new(pool)
        .list_skills()
        .unwrap();
    assert_eq!(skills.len(), 1);
    assert!(
        matches!(&skills[0].origin, ora_domain::SkillOrigin::Plugin { package_root, .. } if package_root.to_string_lossy().contains("1.0.0"))
    );
}

/// Fails only the post-commit document read, after the package has passed discovery.
fn fail_committed_document_read(path: &Path) -> std::io::Result<String> {
    assert!(
        path.is_file(),
        "workflow document has already been committed"
    );
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "injected workflow document read failure",
    ))
}

/// Both public installation entry points retract the committed version when document I/O fails.
#[tokio::test]
async fn workflow_document_read_failure_retracts_marketplace_and_local_installations() {
    use crate::plugin::workflow_documents::DOCUMENT_READER;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    const NAME: &str = "workflow-read-failure";
    const OFFICIAL: &str = "official/workflow-read-failure";
    let (artifact, sha) = build_workflow_artifact(
        dir.path(),
        NAME,
        "1.0.0",
        &[("workflow.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(dir.path(), &[(NAME, workflow_listing(NAME, "1.0.0", &sha))]);
    host.use_local_marketplace_release(OFFICIAL, artifact.clone());
    let marketplace = || InstallPluginRequest {
        plugin_id: OFFICIAL.to_owned(),
        hook_execution_acknowledged: false,
    };
    let local = || ImportPluginRequest {
        path: artifact.to_string_lossy().into_owned(),
        hook_execution_acknowledged: false,
    };
    let installed = ora_plugin_manager::installed_root(dir.path());
    let error = DOCUMENT_READER
        .scope(fail_committed_document_read, plugins.install(marketplace()))
        .await
        .expect_err("marketplace read must fail");
    assert_eq!(error.classification(), ErrorClassification::Internal);
    assert_eq!(
        error.to_string(),
        "failed to read an installed workflow document"
    );
    assert!(!installed.join("official").join(NAME).join("1.0.0").exists());
    assert!(
        host.lifecycle
            .installed_plugin(&ora_domain::PluginId::parse(OFFICIAL).unwrap())
            .is_none()
    );
    plugins
        .install(marketplace())
        .await
        .expect("marketplace retry installs normally");

    plugins
        .import(local())
        .await
        .expect("install previous local version");
    let (new, _) = build_workflow_artifact(
        dir.path(),
        NAME,
        "2.0.0",
        &[("workflow.json", WORKFLOW_DOCUMENT)],
    );
    let new_local = || ImportPluginRequest {
        path: new.to_string_lossy().into_owned(),
        hook_execution_acknowledged: false,
    };
    let error = DOCUMENT_READER
        .scope(fail_committed_document_read, plugins.import(new_local()))
        .await
        .expect_err("local document read must fail");
    assert_eq!(error.classification(), ErrorClassification::Internal);
    assert_eq!(
        error.to_string(),
        "failed to read an installed workflow document"
    );
    assert!(!installed.join("local").join(NAME).join("2.0.0").exists());
    assert!(installed.join("local").join(NAME).join("1.0.0").is_dir());
    let local_id = ora_domain::PluginId::parse("local/workflow-read-failure").unwrap();
    assert_eq!(
        host.lifecycle
            .installed_plugin(&local_id)
            .unwrap()
            .version
            .to_string(),
        "1.0.0"
    );
    plugins
        .import(new_local())
        .await
        .expect("local retry installs normally");
    assert_eq!(
        host.lifecycle
            .installed_plugin(&local_id)
            .unwrap()
            .version
            .to_string(),
        "2.0.0"
    );
}

/// Reads a directory in place of the committed document, producing the real directory-style IO
/// error a document path that became a directory returns without disturbing the package itself.
fn read_committed_document_as_a_directory(path: &Path) -> std::io::Result<String> {
    assert!(
        path.is_file(),
        "workflow document has already been committed"
    );
    let directory = path.parent().expect("document has a parent directory");
    std::fs::read_to_string(directory)
}

/// circus#1813 regression: a non-`InvalidData` read error, such as a document path that is a
/// directory, fails the whole install instead of settling as a per-document `Unreadable`/`failed`.
#[tokio::test]
async fn workflow_document_directory_read_error_fails_the_whole_install() {
    use crate::plugin::workflow_documents::DOCUMENT_READER;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    const NAME: &str = "workflow-document-directory";
    let (artifact, _) = build_workflow_artifact(
        dir.path(),
        NAME,
        "1.0.0",
        &[("workflow.json", WORKFLOW_DOCUMENT)],
    );
    let local = || ImportPluginRequest {
        path: artifact.to_string_lossy().into_owned(),
        hook_execution_acknowledged: false,
    };
    let installed = ora_plugin_manager::installed_root(dir.path());
    let error = DOCUMENT_READER
        .scope(
            read_committed_document_as_a_directory,
            plugins.import(local()),
        )
        .await
        .expect_err("a document path that is a directory must fail the whole import");
    assert_eq!(error.classification(), ErrorClassification::Internal);
    assert_eq!(
        error.to_string(),
        "failed to read an installed workflow document"
    );
    assert!(!installed.join("local").join(NAME).join("1.0.0").exists());
    assert!(
        host.lifecycle
            .installed_plugin(&ora_domain::PluginId::parse(&format!("local/{NAME}")).unwrap())
            .is_none()
    );
    assert_eq!(listed_workflow_names(&pool), Vec::<String>::new());

    plugins
        .import(local())
        .await
        .expect("the import succeeds once the document path is a regular file again");
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
}

/// A surviving version with unreadable evidence keeps its Skill catalog during rollback.
#[cfg(windows)]
#[tokio::test]
async fn rollback_preserves_skills_when_the_surviving_manifest_is_unreadable() {
    use ora_application::SkillRepository;
    use std::os::windows::fs::OpenOptionsExt;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let (old, _) = build_skill_artifact_v(dir.path(), HIDDEN_MEMBER, "1.0.0");
    let (new, _) = build_skill_artifact_v(dir.path(), HIDDEN_MEMBER, "2.0.0");
    let request = |path: PathBuf| ImportPluginRequest {
        path: path.to_string_lossy().into_owned(),
        hook_execution_acknowledged: false,
    };
    plugins.import(request(old)).await.unwrap();
    let id = ora_domain::PluginId::parse(&format!("local/{HIDDEN_MEMBER}")).unwrap();
    let root = host.lifecycle.installed_plugin(&id).unwrap().package_root;
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("orax.toml"))
        .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("test.sqlite")).unwrap();
    db.execute_batch("CREATE TRIGGER reject_new_skill BEFORE INSERT ON skills WHEN INSTR(NEW.package_root, '2.0.0') > 0 BEGIN SELECT RAISE(ABORT, 'injected v2 projection failure'); END;").unwrap();
    plugins
        .import(request(new))
        .await
        .expect_err("new projection fails");
    let skills = ora_db::SqliteSkillRepository::new(pool)
        .list_skills()
        .unwrap();
    assert_eq!(skills.len(), 1);
    assert!(!root.with_file_name("2.0.0").exists());
    drop(guard);
    assert!(root.join("orax.toml").is_file());
}

/// All mutation entry points share identifier admission across cloned handles. An unrelated
/// operation can complete while a pack and one of its members are reserved.
#[tokio::test]
async fn plugin_mutations_reject_contention_before_planning() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let (plugins, host) = pack_test_plugins(dir.path(), &test_pool(dir.path()));
    install_and_record_pack(dir.path(), &host, &member_table(HIDDEN_MEMBER))
        .await
        .unwrap();
    let member_id = format!("official/{HIDDEN_MEMBER}");
    let local_id = format!("local/{HIDDEN_MEMBER}");
    let artifact = build_member_artifact(dir.path(), HIDDEN_MEMBER, "1.0.0");
    let _held = plugins
        .begin_mutation(vec![member_id.clone(), local_id.clone()])
        .unwrap();
    let client = plugins.clone();
    let progress: ora_utils::http::ProgressCallback =
        Arc::new(|_| panic!("busy operation cannot download"));
    let install = ora_contracts::InstallPluginRequest {
        plugin_id: PACK_ID.to_owned(),
        hook_execution_acknowledged: false,
    };
    let update = ora_contracts::UpdatePluginRequest {
        plugin_id: member_id.clone(),
        hook_execution_acknowledged: false,
    };
    let errors = [
        client.install(install.clone()).await.unwrap_err(),
        client
            .install_with_progress(install, progress.clone())
            .await
            .unwrap_err(),
        client.update(update.clone()).await.unwrap_err(),
        client
            .update_with_progress(update, progress)
            .await
            .unwrap_err(),
        client
            .import(ora_contracts::ImportPluginRequest {
                path: artifact.to_string_lossy().into_owned(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap_err(),
        client
            .uninstall_pack(current_pack_request(&client).unwrap())
            .await
            .unwrap_err(),
        client
            .initialize_hook(ora_contracts::InitializeHookRequest {
                plugin_id: member_id,
                hook_execution_acknowledged: true,
            })
            .await
            .unwrap_err(),
    ];
    assert!(
        errors
            .iter()
            .all(|error| error.public_error().code() == "plugin_operation_busy")
    );
    let unrelated = build_member_artifact(dir.path(), VISIBLE_MEMBER, "1.0.0");
    let response = client
        .import(ora_contracts::ImportPluginRequest {
            path: unrelated.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    assert_eq!(response.plugin_id, format!("local/{VISIBLE_MEMBER}"));
    client
        .uninstall(UninstallPluginRequest {
            plugin_id: response.plugin_id,
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
}

/// Pack removal must reserve the entire journal, even members it will preserve or release
/// without deleting. A different Pack cannot install a shared member before that claim ends.
#[tokio::test]
async fn pack_mutation_claim_covers_every_journal_member_and_shared_install() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let (plugins, host) = pack_test_plugins(dir.path(), &test_pool(dir.path()));
    install_member_version(dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    install_and_record_pack(
        dir.path(),
        &host,
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(TRAILING_MEMBER)
        ),
    )
    .await
    .unwrap();

    let missing = format!("official/{TRAILING_MEMBER}");
    let preserved = format!("official/{VISIBLE_MEMBER}");
    let removable = format!("official/{HIDDEN_MEMBER}");
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: missing.clone(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();

    let plan = host.pack_uninstall_plan(PACK_ID).unwrap().unwrap();
    assert_eq!(plan.remove, vec![removable.clone()]);
    assert_eq!(plan.already_missing, vec![missing.clone()]);
    assert_eq!(
        plan.preserve
            .iter()
            .map(|entry| &entry.member_id)
            .collect::<Vec<_>>(),
        vec![&preserved]
    );

    const SECOND_PACK: &str = "ora-space.second-pack";
    stage_listing(
        &dir.path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        SECOND_PACK,
        &pack_listing(SECOND_PACK, &member_table(VISIBLE_MEMBER)),
    );
    let second_id = format!("official/{SECOND_PACK}");
    let second = InstallPluginRequest {
        plugin_id: second_id.clone(),
        hook_execution_acknowledged: false,
    };
    // The second Pack would reuse the preserved member. It must still claim that member.
    host.use_local_marketplace_release(
        &preserved,
        dir.path()
            .join("artifacts")
            .join("claude-python-tools.orax"),
    );
    let prior = host.pack_installation(PACK_ID).unwrap();
    let request = current_pack_request(&plugins).unwrap();
    // The public confirmation operation must claim the pack and every recorded member,
    // including preserved and missing members, before touching the journal or filesystem.
    for id in [
        PACK_ID.to_owned(),
        removable.clone(),
        preserved.clone(),
        missing.clone(),
    ] {
        let held = plugins.begin_mutation(vec![id]).unwrap();
        let error = plugins.uninstall_pack(request.clone()).await.unwrap_err();
        assert_eq!(error.public_error().code(), "plugin_operation_busy");
        assert_eq!(host.pack_installation(PACK_ID).unwrap(), prior);
        assert!(member_installed(dir.path(), HIDDEN_MEMBER, "1.0.0"));
        assert!(member_installed(dir.path(), VISIBLE_MEMBER, "1.0.0"));
        drop(held);
    }
    let guard = plugins.begin_uninstall(PACK_ID).unwrap();
    assert!(guard.covers(&[PACK_ID.to_owned(), removable, preserved, missing]));
    let competing = plugins.clone();
    assert_eq!(
        competing
            .install(second.clone())
            .await
            .unwrap_err()
            .public_error()
            .code(),
        "plugin_operation_busy"
    );
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), prior);
    assert!(host.pack_installation(&second_id).unwrap().is_none());
    drop(guard);

    let result = competing.install(second).await.unwrap();
    assert_eq!(result.plugin_id, second_id);
    assert!(host.pack_installation(&second_id).unwrap().is_some());
}

/// Competing key sets claim all members or none and may run simultaneously when disjoint.
#[tokio::test]
async fn mutation_claims_are_atomic_and_released_on_drop() {
    let dir = TempDir::new().unwrap();
    let (plugins, _) = pack_test_plugins(dir.path(), &test_pool(dir.path()));
    let first = plugins
        .begin_mutation(vec!["pack-a".into(), "member".into()])
        .unwrap();
    let clone = plugins.clone();
    let second = tokio::spawn(async move {
        assert!(
            clone
                .begin_mutation(vec!["pack-b".into(), "member".into()])
                .is_err()
        );
        clone
            .begin_mutation(vec!["pack-b".into(), "unrelated".into()])
            .unwrap()
    })
    .await
    .unwrap();
    drop(first);
    let third = plugins
        .begin_mutation(vec!["pack-a".into(), "member".into()])
        .unwrap();
    drop(second);
    drop(third);
    assert!(
        plugins
            .begin_mutation(vec!["pack-a".into(), "member".into(), "pack-b".into()])
            .is_ok()
    );
}

/// A mixed pack removes only the eligible member: pre-existing and independently upgraded
/// members are preserved, and the journal is cleared.
#[tokio::test]
async fn pack_uninstall_removes_only_the_eligible_member_in_a_mixed_pack() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    // The visible member is pre-existing; the third member starts at 1.0.0 and is upgraded
    // after the pack install, so every preserve reason is exercised at once.
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    let third_artifact = build_member_artifact(data_dir.path(), THIRD_MEMBER, "1.0.0");
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(
            THIRD_MEMBER,
            &ora_utils::hash::sha256_file(&third_artifact).expect("hash the third artifact"),
            true,
        ),
    );
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let mut preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    for member in preflight.applicable_mut() {
        let artifact = match member.plugin_id.name() {
            HIDDEN_MEMBER => fixture.member_artifacts[HIDDEN_MEMBER].clone(),
            VISIBLE_MEMBER => fixture.member_artifacts[VISIBLE_MEMBER].clone(),
            THIRD_MEMBER => third_artifact.clone(),
            other => panic!("unexpected member {other}"),
        };
        let digest = *ora_plugin_manifest::Sha256Digest::parse(
            &ora_utils::hash::sha256_file(&artifact).expect("hash artifact"),
        )
        .expect("digest")
        .as_bytes();
        member.release = ResolvedReleaseSource::universal(
            ora_utils::http::DownloadSource::Local(artifact),
            digest,
        );
    }
    let (_outcome, ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("pack members install");
    host.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    install_member_version(data_dir.path(), THIRD_MEMBER, "2.0.0").await;

    uninstall_test_pack(&plugins)
        .await
        .expect("uninstall the pack");
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the managed member at its recorded version is removed"
    );
    assert!(
        member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the pre-existing member is preserved"
    );
    assert!(
        member_installed(data_dir.path(), THIRD_MEMBER, "2.0.0"),
        "the independently upgraded member is preserved"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal is cleared"
    );
}

/// The ownership journal is durable: a fresh plugin host on the same database reads the same
/// relationships without any re-install. This test also verifies the full rollback of created
/// members when a later member fails during the pack install.
#[tokio::test]
async fn rollback_removes_created_members_when_a_later_member_fails() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    // Corrupt the second member's archive so its extraction fails after the first member has
    // already landed.
    std::fs::write(
        fixture.member_artifacts[VISIBLE_MEMBER].as_path(),
        b"corrupted bytes",
    )
    .expect("corrupt the visible artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");

    assert_eq!(
        outcome,
        InstallOutcome::PackInstalled {
            members: Vec::new(),
            skipped: Vec::new(),
            failed: Some(PackInstallFailure {
                plugin_id: format!("official/{VISIBLE_MEMBER}"),
                error_code: "internal_error".to_string(),
                rollback_failures: Vec::new(),
            }),
        }
    );
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the created member is rolled back"
    );
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the failed member never landed"
    );
    // A fully rolled-back run restores the journal to its pre-run facts: nothing is recorded.
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal stays empty after a complete rollback"
    );
    assert_eq!(ledger.rollback_failed(), Vec::<String>::new());
}

/// The rollback never touches pre-existing members: only members created by the failed run are
/// removed, and the journal gains no phantom pre-existing relationships.
#[tokio::test]
async fn rollback_never_touches_pre_existing_members() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    // The visible member is pre-existing; the third member's archive is corrupted so its
    // install fails after the hidden member has landed.
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, _ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");

    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the created member is rolled back"
    );
    assert!(
        member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the pre-existing member is never touched by the rollback"
    );
    assert!(
        !member_installed(data_dir.path(), THIRD_MEMBER, "1.0.0"),
        "the failed member never landed"
    );
    // The journal stays at its pre-run state: no phantom pre-existing relationship is minted
    // for the skipped member by a run that did not complete.
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "a failed and fully rolled-back run leaves the journal untouched"
    );
    let _ = outcome;
}

/// Three members install in declaration order and the third fails: the rollback runs in
/// reverse creation order (B then A) and clears every created member.
#[tokio::test]
async fn rollback_runs_in_reverse_order_and_clears_every_created_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, _ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");

    match outcome {
        InstallOutcome::PackInstalled {
            members, failed, ..
        } => {
            assert!(members.is_empty(), "both created members are rolled back");
            let failed = failed.expect("the third member failed");
            assert_eq!(failed.plugin_id, format!("official/{THIRD_MEMBER}"));
            assert!(
                failed.rollback_failures.is_empty(),
                "both rollbacks succeeded"
            );
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the second-created member is rolled back first"
    );
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the first-created member is rolled back last"
    );
}

/// A rollback that fails leaves the residual member installed, journals it as pack-managed,
/// and surfaces the rollback failure next to the original install failure.
///
/// The filesystem fault is produced by holding the member's data directory open from a child
/// writer, which keeps the new generation's log directory from being staged safely.
/// rollback failure; POSIX cannot reproduce it, so the test is intentionally Windows-only and the
/// cross-platform rollback, journal, and reconciliation behavior stays covered by the D3-D and
/// `reconcile_*` tests above.
#[tokio::test]
async fn a_failed_rollback_keeps_residual_members_and_journals_them() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let (progress, holder) = hold_new_member_writer(data_dir.path());
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ProgressLocalDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = host
        .install_members(&namespace, preflight, &installer, Some(progress))
        .await
        .expect("the failure is reported inside the pack outcome");

    // The visible member rolled back; the hidden member's rollback failed, so it remains
    // installed as the residual evidence.
    assert!(
        !member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"),
        "the earlier rollback succeeded"
    );
    assert!(
        member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the rollback failure leaves the residual member installed"
    );
    match outcome {
        InstallOutcome::PackInstalled {
            members,
            failed,
            skipped: _,
        } => {
            assert_eq!(
                members,
                vec![format!("official/{HIDDEN_MEMBER}")],
                "the residual member is reported as installed"
            );
            let failed = failed.expect("the third member failed");
            assert_eq!(failed.plugin_id, format!("official/{THIRD_MEMBER}"));
            assert_eq!(
                failed
                    .rollback_failures
                    .iter()
                    .map(|failure| failure.plugin_id.as_str())
                    .collect::<Vec<_>>(),
                vec![format!("official/{HIDDEN_MEMBER}")],
                "the rollback failure is diagnosed without replacing the primary failure"
            );
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
    // The residual evidence is durable: the journal records the residual member as
    // pack-managed while the rolled-back member and the failed member are absent.
    host.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record the residual evidence");
    let journal = host
        .pack_installation(PACK_ID)
        .expect("load the journal")
        .expect("the residual run is journaled");
    assert_eq!(
        journal
            .members
            .iter()
            .map(|member| (member.member_id.as_str(), member.ownership,))
            .collect::<Vec<_>>(),
        vec![(
            format!("official/{HIDDEN_MEMBER}").as_str(),
            ora_db::PackMemberOwnership::ManagedByPack,
        )],
    );
    let _ = ledger;
    let _ = plugins;
    drop(
        holder
            .lock()
            .unwrap()
            .take()
            .expect("hold active log writer"),
    );
}

/// After a complete rollback a retry installs the pack normally, with no phantom ownership.
#[tokio::test]
async fn retry_after_a_complete_rollback_installs_normally() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    );
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    // First attempt: the visible artifact is corrupted, so the run fails and rolls back.
    std::fs::write(
        fixture.member_artifacts[VISIBLE_MEMBER].as_path(),
        b"corrupted bytes",
    )
    .expect("corrupt the visible artifact");
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (failed_outcome, _ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");
    assert!(
        matches!(
            failed_outcome,
            InstallOutcome::PackInstalled {
                failed: Some(_),
                ..
            }
        ),
        "the first attempt fails and rolls back"
    );

    // Retry: the artifact is rebuilt at the exact path the fixture registered, so the transfer
    // substitution picks up the valid archive, and both members install.
    write_skill_orax(
        fixture.member_artifacts[VISIBLE_MEMBER].as_path(),
        VISIBLE_MEMBER,
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds on retry");
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the retry installs the pack");
    assert!(matches!(
        outcome,
        InstallOutcome::PackInstalled { failed: None, .. }
    ));
    host.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record pack ownership");
    let journal = host
        .pack_installation(PACK_ID)
        .expect("load the journal")
        .expect("the retry records ownership");
    assert_eq!(journal.members.len(), 2);
    assert!(
        journal
            .members
            .iter()
            .all(|member| member.ownership == ora_db::PackMemberOwnership::ManagedByPack),
        "the retry records plain pack-managed ownership with no phantom facts"
    );
}

/// A partially rolled-back failure is honestly reconciled after a restart, and the residual
/// member can still be removed by a pack uninstall.
///
/// Like `a_failed_rollback_keeps_residual_members_and_journals_them`, the filesystem fault comes
/// from a retained log writer acquired after the package commits.
/// test is intentionally Windows-only; generic restart reconciliation is covered cross-platform
/// by the `reconcile_*` and `pack_ownership_survives_a_restart` tests.
#[tokio::test]
async fn partial_rollback_residual_is_reconciled_after_a_restart() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let (progress, holder) = hold_new_member_writer(data_dir.path());
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ProgressLocalDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (_outcome, ledger) = host
        .install_members(&namespace, preflight, &installer, Some(progress))
        .await
        .expect("the failure is reported inside the pack outcome");
    // The rollback failure journaled the residual member as the durable evidence.
    host.record_pack_run(
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
        "https://github.com/ora-space/marketplace",
        &ledger,
    )
    .expect("record the residual evidence");

    // Restart: a fresh host reconciles the residual member honestly.
    drop(plugins);
    drop(host);
    drop(pool);
    let restarted_pool = test_pool(data_dir.path());
    let (restarted_plugins, restarted_host) = pack_test_plugins(data_dir.path(), &restarted_pool);
    let reconciliation = restarted_host
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile after restart")
        .expect("the residual journal reconciles");
    assert_eq!(
        reconciliation.members(),
        &[PackMemberReconciliation::ExpectedAndPresent {
            member_id: format!("official/{HIDDEN_MEMBER}"),
            version_at_install: "1.0.0".to_string(),
            ownership: ora_db::PackMemberOwnership::ManagedByPack,
        }],
        "the residual member is honestly visible after the restart"
    );

    // The residual member is still pack-owned and at its recorded version, so a pack
    // uninstall removes it and clears the journal. The directory holder from the failed
    // rollback is terminated first — on Windows its working-directory handle would block the
    // member's package removal — and the uninstall is retried briefly, exercising the exact
    // resume-after-transient-blockage behavior the journal was designed for.
    drop(
        holder
            .lock()
            .unwrap()
            .take()
            .expect("hold active log writer"),
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut uninstalled = None;
    for attempt in 0..5 {
        match uninstall_test_pack(&restarted_plugins).await {
            Ok(response) if response.failed.is_none() => {
                uninstalled = Some(response);
                break;
            }
            Ok(response) if attempt < 4 => {
                eprintln!("   uninstall retry ({attempt}): {:?}", response.failed);
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            Ok(response) => panic!("uninstall the residual pack: {:?}", response.failed),
            Err(error) if attempt < 4 => {
                eprintln!("   uninstall retry ({attempt}): {error}");
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            Err(error) => panic!("uninstall the residual pack: {error}"),
        }
    }
    let response = uninstalled.expect("uninstall eventually succeeds");
    assert_eq!(response.pack_id, PACK_ID);
    assert_eq!(response.failed, None);
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the residual member is removed by the pack uninstall"
    );
    assert!(
        restarted_host
            .pack_installation(PACK_ID)
            .expect("load the journal after uninstall")
            .is_none(),
        "the journal is cleared"
    );
}

/// A failed rollback never deletes ownership relationships that existed before the run.
#[tokio::test]
async fn a_failed_rollback_never_deletes_prior_journal_relations() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let host = pack_test_host(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    // Run 1 installs both members and records their relationships.
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("run 1 records the pack");
    let before = host
        .pack_installation(PACK_ID)
        .expect("load the journal before run 2")
        .expect("the journal holds run 1 relationships");

    // The hidden member's package is deleted externally; its journal row remains.
    std::fs::remove_dir_all(
        data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("official")
            .join(HIDDEN_MEMBER),
    )
    .expect("delete the hidden member externally");

    // Run 2 re-creates the hidden member and fails on the corrupted third member; the
    // rollback removes the re-created hidden member. The journal must keep both run 1
    // relationships untouched.
    let fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (_outcome, _ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");

    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the re-created member is rolled back"
    );
    let after = host
        .pack_installation(PACK_ID)
        .expect("load the journal after run 2")
        .expect("the prior journal survives the failed run 2");
    assert_eq!(after, before, "the prior journal relations are untouched");
}
/// Reads the member id off any reconciliation classification.
fn member_member_id(member: &PackMemberReconciliation) -> &str {
    match member {
        PackMemberReconciliation::ExpectedAndPresent { member_id, .. }
        | PackMemberReconciliation::VersionChanged { member_id, .. }
        | PackMemberReconciliation::Undetermined { member_id, .. }
        | PackMemberReconciliation::Missing { member_id, .. } => member_id,
    }
}

/// Lifecycle Path A: sync → install pack → ownership recorded → restart reconcile
/// (ExpectedAndPresent) → independently upgrade a managed member → reconcile
/// (VersionChanged) → uninstall pack → unchanged member removed, upgraded member preserved,
/// journal cleared.
#[tokio::test]
async fn lifecycle_path_a_install_reconcile_upgrade_uninstall() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .expect("install and record the pack");

    // Restart: ownership survives and reconciles as expected-and-present.
    drop(plugins);
    drop(host);
    drop(pool);
    let restarted_pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &restarted_pool);
    let reconciliation = host
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile after restart")
        .expect("the pack reconciles after restart");
    assert!(
        reconciliation
            .members()
            .iter()
            .all(|member| matches!(member, PackMemberReconciliation::ExpectedAndPresent { .. }))
    );

    // Independently upgrade one managed member: reconcile flips to version-changed while the
    // other member stays expected.
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "2.0.0").await;
    let after_upgrade = host
        .reconcile_pack_installation(PACK_ID)
        .expect("reconcile after upgrade")
        .expect("the pack reconciles after upgrade");
    assert_eq!(
        after_upgrade
            .members()
            .iter()
            .map(|member| (
                member_member_id(member).to_owned(),
                std::mem::discriminant(member)
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                format!("official/{VISIBLE_MEMBER}"),
                std::mem::discriminant(&PackMemberReconciliation::VersionChanged {
                    member_id: String::new(),
                    version_at_install: String::new(),
                    current_version: String::new(),
                    ownership: ora_db::PackMemberOwnership::ManagedByPack,
                }),
            ),
            (
                format!("official/{HIDDEN_MEMBER}"),
                std::mem::discriminant(&PackMemberReconciliation::ExpectedAndPresent {
                    member_id: String::new(),
                    version_at_install: String::new(),
                    ownership: ora_db::PackMemberOwnership::ManagedByPack,
                }),
            ),
        ],
        "the upgraded member is version-changed; the untouched member stays expected"
    );

    // Uninstall: the version-changed member is preserved, the unchanged managed member is
    // removed, and the journal is cleared.
    uninstall_test_pack(&plugins)
        .await
        .expect("uninstall the pack");
    assert!(
        member_installed(data_dir.path(), VISIBLE_MEMBER, "2.0.0"),
        "the independently upgraded member is preserved"
    );
    assert!(
        !member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"),
        "the unchanged managed member is removed"
    );
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "the journal is cleared"
    );
}

/// Lifecycle Path B: install pack where the third member fails → reverse rollback → restart
/// with no phantom ownership → retry → final install succeeds and ownership is recorded.
#[tokio::test]
async fn lifecycle_path_b_failed_install_rolls_back_and_retry_succeeds() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const THIRD_MEMBER: &str = "ora-space.third-tools";
    let mut fixture = stage_pack_fixture(
        data_dir.path(),
        &format!(
            "{}{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER),
            member_table(THIRD_MEMBER)
        ),
    );
    stage_listing(
        &data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
        THIRD_MEMBER,
        &skill_listing(THIRD_MEMBER, "cd".repeat(32).as_str(), true),
    );
    std::fs::write(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{THIRD_MEMBER}-v1.0.0.orax")),
        b"corrupted bytes",
    )
    .expect("corrupt the third artifact");
    let namespace = ora_domain::PluginNamespace::official();
    let source = ora_plugin_registry::RegistrySource::new(
        "https://github.com/ora-space/marketplace",
        namespace.clone(),
        gitlancer::BranchName::new("main"),
        data_dir
            .path()
            .join("plugins")
            .join("sources")
            .join("github.com")
            .join("ora-space")
            .join("marketplace"),
    );

    // First attempt: hidden and visible land, third fails → reverse rollback clears both.
    let preflight = host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds");
    let installer = Installer::new(ora_utils::http::LocalFileDownloader);
    let preflight = with_local_releases(&fixture, preflight);
    let (failed_outcome, _ledger) = host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the failure is reported inside the pack outcome");
    match failed_outcome {
        InstallOutcome::PackInstalled {
            members,
            failed,
            skipped: _,
        } => {
            assert!(members.is_empty(), "created members are rolled back");
            let failed = failed.expect("the third member failed");
            assert_eq!(failed.plugin_id, format!("official/{THIRD_MEMBER}"));
            assert!(failed.rollback_failures.is_empty());
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
    assert!(
        host.pack_installation(PACK_ID)
            .expect("load the journal")
            .is_none(),
        "no phantom ownership survives the rolled-back attempt"
    );

    // Restart: the rolled-back state persists and the retry installs everything. The third
    // member's artifact is rebuilt and registered with the fixture so the transfer-substitution
    // map covers it on the retry.
    drop(plugins);
    drop(host);
    drop(pool);
    let restarted_pool = test_pool(data_dir.path());
    let (_restarted_plugins, restarted_host) = pack_test_plugins(data_dir.path(), &restarted_pool);
    let third_artifact = build_member_artifact(data_dir.path(), THIRD_MEMBER, "1.0.0");
    fixture
        .member_artifacts
        .insert(THIRD_MEMBER, third_artifact);
    let preflight = restarted_host
        .preflight_pack(&fixture.pack_manifest, &namespace, &source)
        .expect("pack preflight succeeds on retry");
    let preflight = with_local_releases(&fixture, preflight);
    let (outcome, ledger) = restarted_host
        .install_members(&namespace, preflight, &installer, /*progress*/ None)
        .await
        .expect("the retry installs the pack");
    match outcome {
        InstallOutcome::PackInstalled {
            members, failed, ..
        } => {
            assert_eq!(members.len(), 3, "all three members install on retry");
            assert_eq!(failed, None);
        }
        other => panic!("expected a pack outcome, got {other:?}"),
    }
    restarted_host
        .record_pack_run(
            &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
            "https://github.com/ora-space/marketplace",
            &ledger,
        )
        .expect("record ownership");
    let journal = restarted_host
        .pack_installation(PACK_ID)
        .expect("load the journal")
        .expect("the retry records ownership");
    assert_eq!(journal.members.len(), 3);
    assert!(
        journal
            .members
            .iter()
            .all(|member| member.ownership == ora_db::PackMemberOwnership::ManagedByPack),
        "every member is pack-managed after the successful retry"
    );
}

// ---- Release qualification: marketplace update, content update, download failures ----

/// Runs one git command against `directory` with an isolated author identity.
fn run_git(directory: &Path, git_config: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-c")
        .arg("user.name=Release Qualification")
        .arg("-c")
        .arg("user.email=qualification@ora.local")
        .args(args)
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_SYSTEM", git_config)
        .current_dir(directory)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Writes an orax-shaped zip package with the given files.
fn write_orax_zip(path: &Path, files: &[(&str, &[u8])]) {
    let file = File::create(path).expect("create orax archive");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    for (name, data) in files {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(data).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
}

/// Builds one skill artifact at an explicit version and returns `(path, sha256_hex)`.
fn build_skill_artifact_v(data_dir: &Path, identifier: &str, version: &str) -> (PathBuf, String) {
    let artifact = data_dir
        .join("artifacts")
        .join(format!("{identifier}-v{version}.orax"));
    fs::create_dir_all(artifact.parent().unwrap()).expect("create artifacts dir");
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"skill\"\nversion = \"{version}\"\ndescription = \"Python skill\"\n"
    );
    write_orax_zip(
        &artifact,
        &[
            ("orax.toml", manifest.as_bytes()),
            (
                "assets/python-core/SKILL.md",
                format!("---\nname: python-core\ndescription: Python skill\n---\n\nBody.\n")
                    .as_bytes(),
            ),
        ],
    );
    let sha = ora_utils::hash::sha256_file(&artifact).expect("hash artifact");
    (artifact, sha)
}

/// Builds one MCP member artifact and returns `(path, sha256_hex)`.
///
/// The transport is HTTP so the fixture installs identically on every host: production validation
/// requires a stdio command inside the package to carry the Unix executable bit, a property this
/// zip fixture cannot express portably from Windows. Pack qualification only proves member
/// installation, marketplace resolution, and journal invariants — not the stdio runtime — so the
/// transport shape is free to be the platform-independent one.
fn build_mcp_artifact_v(data_dir: &Path, identifier: &str, version: &str) -> (PathBuf, String) {
    let artifact = data_dir
        .join("artifacts")
        .join(format!("{identifier}-v{version}.orax"));
    fs::create_dir_all(artifact.parent().unwrap()).expect("create artifacts dir");
    let manifest = format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"mcp\"\nversion = \"{version}\"\ndescription = \"Python MCP server\"\n"
    );
    let config =
        br#"{"schemaVersion":1,"transport":{"type":"http","url":"https://example.com/mcp"}}"#;
    write_orax_zip(
        &artifact,
        &[
            ("orax.toml", manifest.as_bytes()),
            ("assets/config.json", config),
        ],
    );
    let sha = ora_utils::hash::sha256_file(&artifact).expect("hash artifact");
    (artifact, sha)
}

/// Stages the supplied marketplace listings into a git origin and clones it into the checkout the
/// seeded official source reads, so production installs resolve without touching the network.
///
/// The listings are `(identifier, orax.toml content)` pairs. `PluginApi::install` resolves release
/// manifests from the checkout directly, so tests that assert install behavior rather than
/// discovery need no `sync_available` round trip.
fn stage_marketplace_checkout(data_dir: &Path, listings: &[(&str, String)]) {
    let origin = data_dir.join("marketplace-origin");
    fs::create_dir_all(origin.join("registry")).expect("create origin registry");
    let git_config = data_dir.join("gitconfig");
    fs::write(&git_config, "").expect("write git config");
    run_git(&origin, &git_config, &["init", "--initial-branch=main"]);
    for (identifier, listing) in listings {
        stage_listing(&origin, identifier, listing);
    }
    run_git(&origin, &git_config, &["add", "."]);
    run_git(
        &origin,
        &git_config,
        &["commit", "-m", "stage marketplace listings"],
    );

    let sources_root = data_dir.join("plugins").join("sources");
    let source = RegistrySource::try_from_git(
        SOURCE_URL,
        ora_domain::PluginNamespace::official(),
        "main",
        &sources_root,
    )
    .expect("derive checkout");
    let checkout = source.checkout_dir().to_path_buf();
    fs::create_dir_all(checkout.parent().unwrap()).expect("create checkout parent");
    run_git(
        &origin,
        &git_config,
        &[
            "clone",
            "--branch",
            "main",
            ".",
            &checkout.to_string_lossy(),
        ],
    );
}

/// Exercise stale direct updates without relying on a UI action being enabled.
#[test]
fn rejected_marketplace_updates_never_enter_agent_retirement_or_plugin_stop() {
    const NAME: &str = "ora-space.weather";
    const ID: &str = "official/ora-space.weather";
    let recorder = LogRecorder::default();
    with_recorded_trace_logging(recorder.layer(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let root = TempDir::new().unwrap();
                let pool = test_pool(root.path());
                let (plugins, host) = pack_test_plugins(root.path(), &pool);
                let (artifact, sha) = build_skill_artifact_v(root.path(), NAME, "1.0.0");
                stage_marketplace_checkout(root.path(), &[(NAME, skill_listing(NAME, &sha, true))]);
                host.use_local_marketplace_release(ID, artifact);
                plugins
                    .install(InstallPluginRequest {
                        plugin_id: ID.into(),
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .unwrap();
                for version in ["1.0.0", "1.1.0"] {
                    // A newer directory may exist even if the UI still holds the original snapshot.
                    fs::create_dir_all(
                        root.path().join("plugins/installed").join(ID).join(version),
                    )
                    .unwrap();
                    recorder.clear();
                    let error = plugins
                        .update(UpdatePluginRequest {
                            plugin_id: ID.into(),
                            hook_execution_acknowledged: false,
                        })
                        .await
                        .expect_err("stale request");
                    assert!(
                        format!("{error:?}").contains("failed to update plugin"),
                        "{error:?}"
                    );
                    let events = recorder.events.lock().unwrap();
                    assert!(!events.iter().any(|event| event.message()
                        == "suspending plugin agent for package mutation"
                        || event.message().starts_with("updating marketplace plugin")));
                }
            });
    });
}

/// Release qualification B: a marketplace member version bump flows through sync → update →
/// old version retirement → new version installation, with no CWD lock residue.
#[tokio::test]
async fn marketplace_member_version_bump_updates_through_production_flow() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER_A: &str = "ora-space.python-core";
    const MEMBER_A_ID: &str = "official/ora-space.python-core";

    // Commit A: member at 1.0.0, cloned into the checkout the seeded official source reads.
    let (artifact_v1, sha_v1) = build_skill_artifact_v(data_dir.path(), MEMBER_A, "1.0.0");
    stage_marketplace_checkout(
        data_dir.path(),
        &[(
            MEMBER_A,
            format!(
                "resolver = 1\nidentifier = \"{MEMBER_A}\"\ntitle = \"Python Core\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Python core skill\"\nurl = \"https://example.com/{MEMBER_A}-v1.orax\"\nsha256 = \"{sha_v1}\"\n"
            ),
        )],
    );

    // Install at 1.0.0 through Plugins → PluginApi. The local mapping substitutes only transport;
    // release resolution, verification, finalization, and runtime reconciliation stay on the
    // production entry path.
    host.use_local_marketplace_release(MEMBER_A_ID, artifact_v1);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_A_ID.to_owned(),
        })
        .await
        .expect("install member at 1.0.0");
    assert!(
        member_installed(data_dir.path(), MEMBER_A, "1.0.0"),
        "member installed at 1.0.0"
    );

    // Marketplace publishes 1.1.0.
    let origin = data_dir.path().join("marketplace-origin");
    let git_config = data_dir.path().join("gitconfig");
    let (artifact_v2, sha_v2) = build_skill_artifact_v(data_dir.path(), MEMBER_A, "1.1.0");
    stage_listing(
        &origin,
        MEMBER_A,
        &format!(
            "resolver = 1\nidentifier = \"{MEMBER_A}\"\ntitle = \"Python Core\"\nkind = \"skill\"\nversion = \"1.1.0\"\ndescription = \"Python core skill\"\nurl = \"https://example.com/{MEMBER_A}-v1.1.0.orax\"\nsha256 = \"{sha_v2}\"\n"
        ),
    );
    run_git(&origin, &git_config, &["add", "."]);
    run_git(
        &origin,
        &git_config,
        &["commit", "-m", "publish member-a 1.1.0"],
    );

    // Sync picks up the new version.
    let synced = plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    let entry = synced
        .plugins
        .iter()
        .find(|p| p.id.contains(MEMBER_A))
        .expect("member still indexed");
    assert_eq!(entry.version, "1.1.0", "sync picks up the new version");
    assert_eq!(
        entry.update_status,
        ora_contracts::PluginUpdateStatus::UpdateAvailable
    );

    // Update through Plugins → PluginApi so supervisor suspension/resume and runtime reconcile
    // wrap the same resolved Installer::update path exercised by Desktop.
    host.use_local_marketplace_release(MEMBER_A_ID, artifact_v2);
    plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_A_ID.to_owned(),
        })
        .await
        .expect("update member to 1.1.0");

    // Old version retired, new version installed.
    assert!(
        !member_installed(data_dir.path(), MEMBER_A, "1.0.0"),
        "old version directory is retired"
    );
    assert!(
        member_installed(data_dir.path(), MEMBER_A, "1.1.0"),
        "new version directory is installed"
    );
    let listed = plugins
        .list_installed(ListInstalledPluginsRequest {})
        .expect("list installed plugins");
    assert_eq!(
        listed
            .plugins
            .iter()
            .find(|plugin| plugin.id == MEMBER_A_ID)
            .expect("member listed after update")
            .version,
        "1.1.0",
        "the reconciled surface reports the new version"
    );
    // A standalone member update must not touch the pack ownership journal.
    let ownership_repository = SqlitePackInstallationRepository::new(pool.clone());
    assert_eq!(
        ownership_repository
            .load(PACK_ID)
            .expect("load the pack ledger"),
        None,
        "a standalone update creates no pack ownership"
    );
}

/// A failed Skill projection still exposes the committed new version.
#[tokio::test]
async fn update_converges_after_projection_failure() {
    verify_update_after_finalization_failure(/*retirement_failure*/ false).await;
}

/// A sharing violation prevents retirement while the new version remains usable.
#[cfg(windows)]
#[tokio::test]
async fn update_converges_after_old_version_cleanup_failure() {
    verify_update_after_finalization_failure(/*retirement_failure*/ true).await;
}

/// Runs the normal marketplace update with a failure after its new package is committed.
async fn verify_update_after_finalization_failure(retirement_failure: bool) {
    use ora_application::SkillRepository;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    const NAME: &str = "update-convergence";
    const ID: &str = "official/update-convergence";
    let listing = |version: &str, sha: &str| {
        format!(
            "resolver = 1\nidentifier = \"{NAME}\"\nkind = \"skill\"\nversion = \"{version}\"\ndescription = \"Skill\"\nurl = \"https://example.com/{NAME}-{version}.orax\"\nsha256 = \"{sha}\"\n"
        )
    };
    let (old, old_sha) = build_skill_artifact_v(dir.path(), NAME, "1.0.0");
    stage_marketplace_checkout(dir.path(), &[(NAME, listing("1.0.0", &old_sha))]);
    host.use_local_marketplace_release(ID, old);
    plugins
        .install(InstallPluginRequest {
            plugin_id: ID.to_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    let id = ora_domain::PluginId::parse(ID).unwrap();
    let old_root = host.lifecycle.installed_plugin(&id).unwrap().package_root;
    let (new, new_sha) = build_skill_artifact_v(dir.path(), NAME, "2.0.0");
    publish_listing(
        dir.path(),
        NAME,
        &listing("2.0.0", &new_sha),
        "publish version 2",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .unwrap();
    host.use_local_marketplace_release(ID, new);
    let db = rusqlite::Connection::open(dir.path().join("test.sqlite")).unwrap();
    #[cfg(windows)]
    let _retirement_guard = retirement_failure.then(|| {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(old_root.join("orax.toml"))
            .unwrap()
    });
    if !retirement_failure {
        db.execute_batch("CREATE TRIGGER reject_update_skill BEFORE INSERT ON skills WHEN INSTR(NEW.package_root, '2.0.0') > 0 BEGIN SELECT RAISE(ABORT, 'injected update projection failure'); END;").unwrap();
    }
    let result = plugins
        .update(UpdatePluginRequest {
            plugin_id: ID.to_owned(),
            hook_execution_acknowledged: false,
        })
        .await;
    assert_eq!(result.is_ok(), retirement_failure);
    if !retirement_failure {
        assert_eq!(
            result.unwrap_err().classification(),
            ErrorClassification::Internal
        );
    }
    let current = host
        .lifecycle
        .installed_plugin(&id)
        .expect("updated package remains in snapshot");
    assert_eq!(current.version.to_string(), "2.0.0");
    assert!(current.package_root.join("orax.toml").is_file());
    assert_eq!(old_root.exists(), retirement_failure);
    let skills = ora_db::SqliteSkillRepository::new(pool)
        .list_skills()
        .unwrap();
    assert_eq!(skills.len(), 1);
    let expected_root = if retirement_failure {
        &current.package_root
    } else {
        &old_root
    };
    let expected_skill_root = expected_root.join("assets").join("python-core");
    assert!(
        matches!(&skills[0].origin, ora_domain::SkillOrigin::Plugin { package_root, .. } if package_root == &expected_skill_root),
        "unexpected Skill projection: {:?}",
        skills[0].origin
    );
}

/// Release qualification C: adding a new member to the pack manifest is picked up on sync,
/// the new member is resolvable, and the ownership journal is not rewritten.
#[tokio::test]
async fn pack_manifest_content_update_adds_new_resolvable_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let namespace = ora_domain::PluginNamespace::official();

    let origin = data_dir.path().join("marketplace-origin");
    fs::create_dir_all(origin.join("registry")).expect("create origin registry");
    let git_config = data_dir.path().join("gitconfig");
    fs::write(&git_config, "").expect("write git config");
    run_git(&origin, &git_config, &["init", "--initial-branch=main"]);

    // Commit A: pack with two members backed by real packages.
    let (core_artifact, core_sha) =
        build_skill_artifact_v(data_dir.path(), "ora-space.python-core", "1.0.0");
    let (mcp_artifact, mcp_sha) =
        build_mcp_artifact_v(data_dir.path(), "ora-space.python-mcp", "1.0.0");
    stage_listing(
        &origin,
        "ora-space.python-core",
        &skill_listing("ora-space.python-core", &core_sha, false),
    );
    stage_listing(
        &origin,
        "ora-space.python-mcp",
        &format!(
            "resolver = 1\nidentifier = \"ora-space.python-mcp\"\nkind = \"mcp\"\nversion = \"1.0.0\"\ndescription = \"Python MCP\"\nurl = \"https://example.com/python-mcp.orax\"\nsha256 = \"{}\"\n",
            mcp_sha
        ),
    );
    stage_listing(
        &origin,
        PACK_IDENTIFIER,
        &pack_listing(
            PACK_IDENTIFIER,
            &format!(
                "{}{}",
                member_table("ora-space.python-core"),
                member_table("ora-space.python-mcp")
            ),
        ),
    );
    run_git(&origin, &git_config, &["add", "."]);
    run_git(
        &origin,
        &git_config,
        &["commit", "-m", "pack with two members"],
    );

    // Stage the checkout so sync does a local git fetch/pull instead of a network clone.
    let sources_root = data_dir.path().join("plugins").join("sources");
    let marketplace_source =
        RegistrySource::try_from_git(SOURCE_URL, namespace.clone(), "main", &sources_root)
            .expect("derive checkout");
    let checkout = marketplace_source.checkout_dir().to_path_buf();
    fs::create_dir_all(checkout.parent().unwrap()).expect("create checkout parent");
    run_git(
        &origin,
        &git_config,
        &[
            "clone",
            "--branch",
            "main",
            ".",
            &checkout.to_string_lossy(),
        ],
    );

    // Sync A: indexes the initial two members.
    let synced_a = plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync A");
    assert_eq!(synced_a.plugins.len(), 2, "two members indexed");

    host.use_local_marketplace_release("official/ora-space.python-core", core_artifact);
    host.use_local_marketplace_release("official/ora-space.python-mcp", mcp_artifact);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install pack V1 through production entry");
    assert!(
        matches!(
            installed.outcome,
            InstallOutcome::PackInstalled { failed: None, .. }
        ),
        "pack V1 installs before the marketplace content changes: {installed:?}"
    );
    let ownership_repository = SqlitePackInstallationRepository::new(pool.clone());
    let ownership_before = ownership_repository
        .load(PACK_ID)
        .expect("load V1 ownership")
        .expect("V1 ownership exists");

    // Marketplace adds a third member to the pack manifest.
    let (_lint_artifact, lint_sha) =
        build_skill_artifact_v(data_dir.path(), "ora-space.python-lint", "1.0.0");
    stage_listing(
        &origin,
        "ora-space.python-lint",
        &format!(
            "resolver = 1\nidentifier = \"ora-space.python-lint\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Python lint skill\"\nurl = \"https://example.com/python-lint.orax\"\nsha256 = \"{}\"\n",
            lint_sha
        ),
    );
    stage_listing(
        &origin,
        PACK_IDENTIFIER,
        &pack_listing(
            PACK_IDENTIFIER,
            &format!(
                "{}{}{}",
                member_table("ora-space.python-core"),
                member_table("ora-space.python-mcp"),
                member_table("ora-space.python-lint")
            ),
        ),
    );
    run_git(&origin, &git_config, &["add", "."]);
    run_git(
        &origin,
        &git_config,
        &["commit", "-m", "add lint member to pack"],
    );

    // Sync B picks up the new member.
    let synced_b = plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync B");
    assert_eq!(
        synced_b.plugins.len(),
        3,
        "three members indexed after update"
    );

    // The current source resolves the V2 pack, its new visible member, and the hidden member.
    let pack_v2 = ora_plugin_registry::RegistryIndex::resolve_manifest(
        &marketplace_source,
        &ora_domain::PluginId::parse(PACK_ID).expect("pack id"),
    )
    .expect("resolve Pack V2")
    .expect("Pack V2 exists");
    assert_eq!(pack_v2.kind(), PluginKind::Pack);
    assert_eq!(
        pack_v2
            .pack()
            .expect("Pack V2 membership")
            .members()
            .iter()
            .map(|member| member.identifier().as_str())
            .collect::<Vec<_>>(),
        vec![
            "ora-space.python-core",
            "ora-space.python-mcp",
            "ora-space.python-lint",
        ]
    );
    for member_id in [
        "official/ora-space.python-core",
        "official/ora-space.python-lint",
    ] {
        assert!(
            ora_plugin_registry::RegistryIndex::resolve_manifest(
                &marketplace_source,
                &ora_domain::PluginId::parse(member_id).expect("member id"),
            )
            .expect("resolve member")
            .is_some(),
            "{member_id} remains resolvable from the source checkout"
        );
    }
    assert!(
        synced_b
            .plugins
            .iter()
            .all(|plugin| plugin.id != "official/ora-space.python-core"),
        "the hidden member stays absent from marketplace discovery"
    );
    assert!(
        synced_b
            .plugins
            .iter()
            .any(|plugin| plugin.id == "official/ora-space.python-lint"),
        "the new visible member is discoverable"
    );

    // Sync may change current declarations, but it must not rewrite historical ownership.
    let ownership_after = ownership_repository
        .load(PACK_ID)
        .expect("reload ownership after sync")
        .expect("ownership survives sync");
    assert_eq!(ownership_after, ownership_before);
}

/// Release qualification D: a member artifact that does not match its declared SHA-256 fails
/// inside the production pack install entry, the atomic install never commits, and the ownership
/// journal gains no phantom relation.
#[tokio::test]
async fn sha256_mismatch_aborts_install_without_phantom_ownership() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.bad-sha";
    const MEMBER_ID: &str = "official/ora-space.bad-sha";

    // The artifact is real, but the listing declares a WRONG sha256: the transfer succeeds and
    // the digest verification must abort the commit.
    let (artifact, _real_sha) = build_skill_artifact_v(data_dir.path(), MEMBER, "1.0.0");
    let wrong_sha = "ff".repeat(32);
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (
                MEMBER,
                skill_listing(MEMBER, &wrong_sha, /*marketplace_visible*/ false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(MEMBER)),
            ),
        ],
    );

    host.use_local_marketplace_release(MEMBER_ID, artifact);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("the digest failure is reported inside the pack outcome");
    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: Vec::new(),
            skipped: Vec::new(),
            failed: Some(PackInstallFailure {
                plugin_id: MEMBER_ID.to_owned(),
                error_code: "plugin_package_invalid".to_owned(),
                rollback_failures: Vec::new(),
            }),
        }
    );
    assert!(
        !member_installed(data_dir.path(), MEMBER, "1.0.0"),
        "the atomic install is not committed on a digest mismatch"
    );

    // Ownership is read from the repository, not inferred from the filesystem: a pack that never
    // completed records neither a root nor a member relation.
    let ownership_repository = SqlitePackInstallationRepository::new(pool.clone());
    assert_eq!(
        ownership_repository
            .load(PACK_ID)
            .expect("load the pack ledger"),
        None,
        "a failed pack install records no pack_installation root"
    );
    assert_eq!(
        ownership_repository
            .load_member(PACK_ID, MEMBER_ID)
            .expect("load the member relation"),
        None,
        "a failed pack install records no pack_installation_member relation"
    );
}

/// Release qualification D (cont.): a member whose artifact cannot be transferred fails inside
/// the production pack install entry after an earlier member already landed; the rollback removes
/// what the run created, and the ownership ledger ends where it started.
#[tokio::test]
async fn missing_artifact_aborts_install_without_creating_directory() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const PRESENT_MEMBER: &str = "ora-space.present-member";
    const PRESENT_MEMBER_ID: &str = "official/ora-space.present-member";
    const MISSING_MEMBER: &str = "ora-space.missing-artifact";
    const MISSING_MEMBER_ID: &str = "official/ora-space.missing-artifact";

    let (present_artifact, present_sha) =
        build_skill_artifact_v(data_dir.path(), PRESENT_MEMBER, "1.0.0");
    let missing_artifact = data_dir.path().join("nonexistent.orax");
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (
                PRESENT_MEMBER,
                skill_listing(
                    PRESENT_MEMBER,
                    &present_sha,
                    /*marketplace_visible*/ false,
                ),
            ),
            (
                MISSING_MEMBER,
                skill_listing(MISSING_MEMBER, "ab".repeat(32).as_str(), false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(
                    PACK_IDENTIFIER,
                    &format!(
                        "{}{}",
                        member_table(PRESENT_MEMBER),
                        member_table(MISSING_MEMBER)
                    ),
                ),
            ),
        ],
    );

    // The first member transfers; the second maps to a path that does not exist, so its transfer
    // fails inside the production install loop.
    host.use_local_marketplace_release(PRESENT_MEMBER_ID, present_artifact);
    host.use_local_marketplace_release(MISSING_MEMBER_ID, missing_artifact);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("the transfer failure is reported inside the pack outcome");
    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: Vec::new(),
            skipped: Vec::new(),
            failed: Some(PackInstallFailure {
                plugin_id: MISSING_MEMBER_ID.to_owned(),
                error_code: "internal_error".to_owned(),
                rollback_failures: Vec::new(),
            }),
        }
    );
    assert!(
        !member_installed(data_dir.path(), PRESENT_MEMBER, "1.0.0"),
        "the member created before the failure is rolled back"
    );
    assert!(
        !member_installed(data_dir.path(), MISSING_MEMBER, "1.0.0"),
        "the failed member never lands"
    );

    // Complete rollback: the ledger after the operation equals the ledger before it (empty), read
    // directly from the repository rather than inferred from missing directories.
    let ownership_repository = SqlitePackInstallationRepository::new(pool.clone());
    assert_eq!(
        ownership_repository
            .load(PACK_ID)
            .expect("load the pack ledger"),
        None,
        "a completely rolled-back pack install leaves no pack_installation root"
    );
    assert_eq!(
        ownership_repository
            .load_member(PACK_ID, PRESENT_MEMBER_ID)
            .expect("load the rolled-back member relation"),
        None,
        "the rolled-back member keeps no pack_installation_member relation"
    );
    assert_eq!(
        ownership_repository
            .load_member(PACK_ID, MISSING_MEMBER_ID)
            .expect("load the failed member relation"),
        None,
        "the failed member gains no phantom pack_installation_member relation"
    );
}

// ---- Release qualification: package content validation ----

/// A marketplace package whose in-package manifest omits a required field is refused with the
/// public `plugin_package_invalid` error naming that field, and nothing is committed.
///
/// Before the installer validated the package's own manifest, this archive installed
/// "successfully", failed later during discovery, and left the bad package on disk.
#[tokio::test]
async fn incomplete_package_manifest_is_reported_as_a_package_error() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.incomplete";
    const MEMBER_ID: &str = "official/ora-space.incomplete";

    // The archive is a real, well-formed package whose manifest omits `description`.
    let artifact = data_dir.path().join("incomplete.orax");
    write_orax_zip(
        &artifact,
        &[
            (
                "orax.toml",
                b"resolver = 1\nidentifier = \"ora-space.incomplete\"\nkind = \"skill\"\nversion = \"1.0.0\"\n"
                    .as_slice(),
            ),
            (
                "assets/demo/SKILL.md",
                b"---\nname: demo\ndescription: Demo\n---\n\nBody.\n".as_slice(),
            ),
        ],
    );
    let sha = ora_utils::hash::sha256_file(&artifact).expect("hash artifact");
    stage_marketplace_checkout(
        data_dir.path(),
        &[(
            MEMBER,
            skill_listing(MEMBER, &sha, /*marketplace_visible*/ true),
        )],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let error = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect_err("a package missing a required manifest field is refused");

    assert_eq!(error.classification(), ErrorClassification::Unprocessable);
    assert_eq!(
        error.public_error(),
        &PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
            field: "description".to_owned(),
            message: "missing field `description`".to_owned(),
        })
    );
    assert!(
        !member_installed(data_dir.path(), MEMBER, "1.0.0"),
        "nothing is committed for a rejected package"
    );
}

/// A marketplace package whose in-package manifest is not valid TOML is refused with
/// `plugin_package_invalid` naming the manifest file itself, because a syntax error belongs to no
/// single field, and nothing is committed.
#[tokio::test]
async fn malformed_package_manifest_is_reported_against_the_manifest_file() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.malformed";
    const MEMBER_ID: &str = "official/ora-space.malformed";

    // The `version` value is missing, so the document does not parse as TOML at all.
    let artifact = data_dir.path().join("malformed.orax");
    write_orax_zip(
        &artifact,
        &[
            (
                "orax.toml",
                b"resolver = 1\nidentifier = \"ora-space.malformed\"\nkind = \"skill\"\nversion = \ndescription = \"Demo\"\n"
                    .as_slice(),
            ),
            (
                "assets/demo/SKILL.md",
                b"---\nname: demo\ndescription: Demo\n---\n\nBody.\n".as_slice(),
            ),
        ],
    );
    let sha = ora_utils::hash::sha256_file(&artifact).expect("hash artifact");
    stage_marketplace_checkout(
        data_dir.path(),
        &[(
            MEMBER,
            skill_listing(MEMBER, &sha, /*marketplace_visible*/ true),
        )],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let error = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect_err("a package whose manifest is not valid TOML is refused");

    assert_eq!(error.classification(), ErrorClassification::Unprocessable);
    assert_eq!(
        error.public_error(),
        &PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
            field: "orax.toml".to_owned(),
            message: "string values must be quoted, expected literal string".to_owned(),
        })
    );
    assert!(
        !member_installed(data_dir.path(), MEMBER, "1.0.0"),
        "nothing is committed for a rejected package"
    );
}

/// A package whose own manifest contradicts the listing's identity is refused, so the installed
/// directory can never disagree with the manifest discovery reads back from it.
#[tokio::test]
async fn package_identity_mismatch_is_reported_as_a_package_error() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.version-drift";
    const MEMBER_ID: &str = "official/ora-space.version-drift";

    // The listing publishes 1.0.0, while the archive's own manifest says 1.1.0.
    let (artifact, sha) = build_skill_artifact_v(data_dir.path(), MEMBER, "1.1.0");
    stage_marketplace_checkout(
        data_dir.path(),
        &[(
            MEMBER,
            skill_listing(MEMBER, &sha, /*marketplace_visible*/ true),
        )],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let error = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect_err("a package contradicting the listing identity is refused");

    assert_eq!(error.classification(), ErrorClassification::Unprocessable);
    assert_eq!(
        error.public_error(),
        &PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
            field: "version".to_owned(),
            message:
                "package version `1.1.0` does not match the marketplace listing version `1.0.0`"
                    .to_owned(),
        })
    );
    assert!(
        !member_installed(data_dir.path(), MEMBER, "1.0.0")
            && !member_installed(data_dir.path(), MEMBER, "1.1.0"),
        "neither the listing's version nor the package's own version is committed"
    );
}

/// A local import of a package whose manifest omits a required field is refused with the same
/// public error a marketplace install reports, so both entry points agree on what a user can fix
/// instead of the import path quoting a request ID for the same defect.
#[tokio::test]
async fn importing_an_invalid_package_is_reported_as_a_package_error() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, _host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.incomplete-local";

    // A real skill package whose in-archive manifest omits `description`.
    let artifact = data_dir.path().join("incomplete-local.orax");
    write_orax_zip(
        &artifact,
        &[
            (
                "orax.toml",
                format!(
                    "resolver = 1\nidentifier = \"{IDENTIFIER}\"\nkind = \"skill\"\nversion = \"1.0.0\"\n"
                )
                .as_bytes(),
            ),
            (
                "assets/demo/SKILL.md",
                b"---\nname: demo\ndescription: Demo\n---\n\nBody.\n",
            ),
        ],
    );

    let error = plugins
        .import(ImportPluginRequest {
            hook_execution_acknowledged: false,
            path: artifact.to_string_lossy().into_owned(),
        })
        .await
        .expect_err("an imported package missing a required manifest field is refused");

    assert_eq!(error.classification(), ErrorClassification::Unprocessable);
    assert_eq!(
        error.public_error(),
        &PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
            field: "description".to_owned(),
            message: "missing field `description`".to_owned(),
        })
    );
    assert!(
        !data_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("local")
            .join(IDENTIFIER)
            .exists(),
        "nothing is committed under the local namespace for a rejected import"
    );
}

/// An update whose newly published package is invalid is refused with the field it is missing
/// while the installed version stays untouched, and the failed transfer leaves no cached
/// archive: the update path shares the install-time validation and cleanup.
#[tokio::test]
async fn updating_to_an_invalid_package_keeps_the_installed_version() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.broken-update";
    const MEMBER_ID: &str = "official/ora-space.broken-update";

    // Install a working 1.0.0 through the production entry.
    let (artifact_v1, sha_v1) = build_skill_artifact_v(data_dir.path(), MEMBER, "1.0.0");
    stage_marketplace_checkout(
        data_dir.path(),
        &[(
            MEMBER,
            format!(
                "resolver = 1\nidentifier = \"{MEMBER}\"\ntitle = \"Broken Update\"\nkind = \"skill\"\nversion = \"1.0.0\"\ndescription = \"Skill\"\nurl = \"https://example.com/{MEMBER}-v1.0.0.orax\"\nsha256 = \"{sha_v1}\"\n"
            ),
        )],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact_v1);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect("install member at 1.0.0");

    // The marketplace publishes 1.1.0 whose archive omits `description` in its own manifest.
    let artifact_v2 = data_dir
        .path()
        .join("artifacts")
        .join(format!("{MEMBER}-v1.1.0.orax"));
    write_orax_zip(
        &artifact_v2,
        &[
            (
                "orax.toml",
                format!(
                    "resolver = 1\nidentifier = \"{MEMBER}\"\nkind = \"skill\"\nversion = \"1.1.0\"\n"
                )
                .as_bytes(),
            ),
            (
                "assets/python-core/SKILL.md",
                b"---\nname: python-core\ndescription: Skill\n---\n\nBody.\n",
            ),
        ],
    );
    let sha_v2 = ora_utils::hash::sha256_file(&artifact_v2).expect("hash artifact");
    let origin = data_dir.path().join("marketplace-origin");
    let git_config = data_dir.path().join("gitconfig");
    stage_listing(
        &origin,
        MEMBER,
        &format!(
            "resolver = 1\nidentifier = \"{MEMBER}\"\ntitle = \"Broken Update\"\nkind = \"skill\"\nversion = \"1.1.0\"\ndescription = \"Skill\"\nurl = \"https://example.com/{MEMBER}-v1.1.0.orax\"\nsha256 = \"{sha_v2}\"\n"
        ),
    );
    run_git(&origin, &git_config, &["add", "."]);
    run_git(
        &origin,
        &git_config,
        &["commit", "-m", "publish a broken 1.1.0"],
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(MEMBER_ID, artifact_v2);

    let error = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect_err("an update to an invalid package is refused");

    assert_eq!(error.classification(), ErrorClassification::Unprocessable);
    assert_eq!(
        error.public_error(),
        &PublicError::PluginPackageInvalid(PluginPackageInvalidParams {
            field: "description".to_owned(),
            message: "missing field `description`".to_owned(),
        })
    );
    assert!(
        member_installed(data_dir.path(), MEMBER, "1.0.0"),
        "the working installation survives a refused update"
    );
    assert!(
        !member_installed(data_dir.path(), MEMBER, "1.1.0"),
        "the broken release is never committed"
    );
    assert!(
        !data_dir
            .path()
            .join("plugins")
            .join("cache")
            .join("official")
            .join(format!("{MEMBER}-1.1.0.orax"))
            .exists(),
        "the failed update leaves no cached archive"
    );
}

// ---- Hook lifecycle execution: authorization, initialization, and removal ----

const HOOK_MEMBER: &str = "rtk-ai.rtk";
const HOOK_ID: &str = "official/rtk-ai.rtk";

/// One lifecycle command the host resolved, with what it would have run it against.
#[derive(Debug, PartialEq, Eq)]
struct HookCall {
    program: PathBuf,
    args: Vec<String>,
    working_directory: PathBuf,
    /// Whether the package's executable still existed when the command was asked to run: removing
    /// a package must execute its `deinit` before the file the command needs is gone.
    executable_present: bool,
}

/// Answers each Hook lifecycle command with the next scripted exit code and records the calls.
///
/// A lifecycle command is the package's own program, so a test that drives the real install,
/// initialization, and uninstall operations substitutes only the process boundary: what is under
/// test is which command the host decided to run, when, and on whose authorization.
struct ScriptedHookRunner {
    exit_codes: Mutex<VecDeque<i32>>,
    calls: Mutex<Vec<HookCall>>,
}

impl ScriptedHookRunner {
    /// Builds a runner that answers the commands with `exit_codes`, in order.
    fn new(exit_codes: impl IntoIterator<Item = i32>) -> Self {
        Self {
            exit_codes: Mutex::new(exit_codes.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Returns the calls recorded so far, in order.
    fn calls(&self) -> Vec<HookCall> {
        std::mem::take(&mut *self.calls.lock().expect("calls lock"))
    }
}

impl HookCommandRunner for Arc<ScriptedHookRunner> {
    /// Records the resolved command and answers with the next scripted exit code.
    async fn run(&self, spec: &HookCommandSpec) -> Result<HookCommandExecution, HookCommandError> {
        let exit_code = self
            .exit_codes
            .lock()
            .expect("exit codes lock")
            .pop_front()
            .expect("a scripted exit code for every lifecycle command");
        self.calls.lock().expect("calls lock").push(HookCall {
            executable_present: spec.program.is_file(),
            program: spec.program.clone(),
            args: spec.args.clone(),
            working_directory: spec.working_directory.clone(),
        });
        Ok(HookCommandExecution {
            finished: HookCommandFinished::Exited {
                code: Some(exit_code),
            },
            stderr: HookCommandOutput::default(),
        })
    }
}

/// Returns the host triple a Hook package has to declare, or `None` on an unsupported host.
///
/// A Hook package carries a native executable and self-declares the host triple it was built for,
/// so a case that installs one needs a host the plugin registry supports; nothing else in these
/// cases depends on the host.
fn hook_host_target() -> Option<ora_plugin_manifest::HookTarget> {
    let target = ora_plugin_registry::current_host_target();
    if target.is_none() {
        eprintln!("skipping Hook install case: compiled host is not a plugin target");
    }
    target
}

/// Writes one Hook archive for `target` under the data directory and returns it with its digest.
fn write_hook_artifact(data_dir: &Path, identifier: &str, target: &str) -> (PathBuf, String) {
    let artifact = data_dir
        .join("artifacts")
        .join(format!("{identifier}.orax"));
    fs::create_dir_all(artifact.parent().expect("artifacts directory")).expect("create artifacts");
    let sha256 = write_hook_orax(&artifact, identifier, Some(target));
    (artifact, sha256)
}

/// Stages one Hook release in the marketplace checkout and returns its artifact path.
///
/// The listing declares a universal release — a URL and a digest, no `[[targets]]` — so resolution
/// never enters the target-selecting path; the archive itself still self-declares the host triple
/// an installed Hook must carry.
fn stage_hook_release(data_dir: &Path, identifier: &str, target: &str) -> PathBuf {
    let (artifact, sha256) = write_hook_artifact(data_dir, identifier, target);
    stage_marketplace_checkout(data_dir, &[(identifier, hook_listing(identifier, &sha256))]);
    artifact
}

/// Installs one staged Hook release by its canonical id.
async fn install_hook(
    plugins: &Plugins,
    host: &PluginApi,
    artifact: PathBuf,
    acknowledged: bool,
) -> ora_contracts::InstallPluginResponse {
    host.use_local_marketplace_release(HOOK_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: acknowledged,
            plugin_id: HOOK_ID.to_owned(),
        })
        .await
        .expect("install the Hook")
}

/// Returns the canonical path the host resolves for one installed member's declared executable.
fn installed_executable(root: &Path, member: &str, version: &str) -> PathBuf {
    root.join("plugins")
        .join("installed")
        .join("official")
        .join(member)
        .join(version)
        .join("assets")
        .join("rtk.exe")
        .canonicalize()
        .expect("canonical installed executable")
}

/// Returns this session's Hook lifecycle reports, in identifier order.
fn hook_reports(plugins: &Plugins) -> Vec<ora_contracts::HookLifecycleReport> {
    plugins
        .list_hook_lifecycle_reports(ListHookLifecycleReportsRequest {})
        .expect("read this session's Hook lifecycle reports")
        .reports
}

/// An install that declares no authorization lands the package and runs nothing: laying a package
/// down and running a program it ships are separate authorizations.
#[tokio::test]
async fn installing_a_hook_without_authorization_runs_nothing() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([0]));
    host.install_hook_command_runner(Arc::clone(&runner));

    let installed = install_hook(&plugins, &host, artifact, /*acknowledged*/ false).await;

    assert_eq!(
        installed,
        ora_contracts::InstallPluginResponse {
            plugin_id: HOOK_ID.to_owned(),
            outcome: InstallOutcome::Installed,
            workflows: Vec::new(),
        }
    );
    assert!(
        member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"),
        "the package lands as an ordinary install"
    );
    assert_eq!(
        runner.calls(),
        Vec::new(),
        "the package's own program never runs without the authorization that names it"
    );
    assert_eq!(
        hook_reports(&plugins),
        Vec::new(),
        "nothing ran, so there is no lifecycle result to report"
    );
}

/// An authorized install runs the declared `init` exactly once and reports the result, which is
/// what the settings surface shows next to the Hook.
#[tokio::test]
async fn an_authorized_install_runs_init_once() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([0]));
    host.install_hook_command_runner(Arc::clone(&runner));

    install_hook(&plugins, &host, artifact, /*acknowledged*/ true).await;

    assert_eq!(
        runner.calls(),
        vec![HookCall {
            program: installed_executable(data_dir.path(), HOOK_MEMBER, "0.1.0"),
            args: vec!["--init".to_owned()],
            working_directory: data_dir.path().to_path_buf(),
            executable_present: true,
        }],
        "the install runs `init` once from the installed package"
    );
}

/// A failed `init` does not undo the install: the package stays installed and visible, and the
/// explicit initialization the user asks for afterwards replaces the failed result.
#[tokio::test]
async fn a_failed_init_keeps_the_hook_installed_and_retryable() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([3, 0]));
    host.install_hook_command_runner(Arc::clone(&runner));

    install_hook(&plugins, &host, artifact, /*acknowledged*/ true).await;

    let listed = plugins
        .list_installed(ListInstalledPluginsRequest {})
        .expect("installed snapshot");
    assert!(
        listed.plugins.iter().any(|plugin| plugin.id == HOOK_ID),
        "a failed lifecycle command keeps the package installed"
    );
    let failed = hook_reports(&plugins);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].plugin_id, HOOK_ID);
    assert_eq!(failed[0].phase, HookLifecyclePhase::Init);
    assert!(
        matches!(
            failed[0].outcome,
            HookLifecycleOutcome::Failed {
                exit_code: Some(3),
                ..
            }
        ),
        "the failure names the exit code the tool reported, got {:?}",
        failed[0].outcome
    );

    let retried = plugins
        .initialize_hook(InitializeHookRequest {
            plugin_id: HOOK_ID.to_owned(),
            hook_execution_acknowledged: true,
        })
        .await
        .expect("retry the initialization");

    assert!(
        matches!(
            retried.report.outcome,
            HookLifecycleOutcome::Succeeded { .. }
        ),
        "the retry runs the same command again, got {:?}",
        retried.report.outcome
    );
    assert_eq!(
        hook_reports(&plugins),
        vec![retried.report],
        "the retry replaces the failed result instead of accumulating history"
    );
}

/// The explicit initialization is gated by the same authorization as the automatic one, so a
/// request that declares none is refused rather than treated as consent.
#[tokio::test]
async fn initializing_a_hook_without_authorization_is_refused() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([0]));
    host.install_hook_command_runner(Arc::clone(&runner));
    install_hook(&plugins, &host, artifact, /*acknowledged*/ true).await;

    let error = plugins
        .initialize_hook(InitializeHookRequest {
            plugin_id: HOOK_ID.to_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect_err("an unacknowledged initialization is refused");

    assert!(matches!(
        error.public_error(),
        PublicError::InvalidRequest(_)
    ));
    assert_eq!(
        runner.calls().len(),
        1,
        "only the authorized install ran a command"
    );
}

/// An authorized uninstall runs the declared `deinit` while the package is still on disk, because
/// a lifecycle command is the package's own program and cannot run once it has been removed.
#[tokio::test]
async fn uninstall_runs_deinit_before_the_package_is_removed() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([0, 0]));
    host.install_hook_command_runner(Arc::clone(&runner));
    install_hook(&plugins, &host, artifact, /*acknowledged*/ true).await;

    plugins
        .uninstall(UninstallPluginRequest {
            hook_execution_acknowledged: true,
            plugin_id: HOOK_ID.to_owned(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await
        .expect("uninstall the Hook");

    let calls = runner.calls();
    assert_eq!(
        calls.len(),
        2,
        "the install ran `init` and the uninstall ran `deinit`"
    );
    assert_eq!(calls[1].args, vec!["--deinit".to_owned()]);
    assert!(
        calls[1].executable_present,
        "`deinit` runs while the package's executable is still in place"
    );
    assert!(
        !member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"),
        "the package is removed once its removal command has run"
    );
}

/// An uninstall that declares no authorization removes the package without running its program.
#[tokio::test]
async fn uninstall_without_authorization_runs_nothing() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let artifact = stage_hook_release(data_dir.path(), HOOK_MEMBER, target.as_str());
    let runner = Arc::new(ScriptedHookRunner::new([0]));
    host.install_hook_command_runner(Arc::clone(&runner));
    install_hook(&plugins, &host, artifact, /*acknowledged*/ true).await;

    plugins
        .uninstall(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: HOOK_ID.to_owned(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await
        .expect("uninstall the Hook");

    assert_eq!(
        runner.calls().len(),
        1,
        "nothing runs on removal beyond the install's own `init`"
    );
    assert!(
        !member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"),
        "the package is removed either way"
    );
}

/// A pack install lands its Hook member without executing it, and that member is initialized only
/// once the user authorizes the member itself: the pack's authorization covers the pack, not the
/// programs its members ship.
#[tokio::test]
async fn a_pack_install_does_not_run_a_hook_member() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let member_id = format!("official/{HOOK_MEMBER}");
    let (member_artifact, sha256) =
        write_hook_artifact(data_dir.path(), HOOK_MEMBER, target.as_str());
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &sha256)),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(HOOK_MEMBER)),
            ),
        ],
    );
    let runner = Arc::new(ScriptedHookRunner::new([0]));
    host.install_hook_command_runner(Arc::clone(&runner));
    host.use_local_marketplace_release(&member_id, member_artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: true,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");

    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: vec![member_id.clone()],
            skipped: Vec::new(),
            failed: None,
        },
        "the pack lands its Hook member like any other member"
    );
    assert!(member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"));
    assert_eq!(
        runner.calls(),
        Vec::new(),
        "an authorized pack install still runs nothing its members ship"
    );
    assert_eq!(
        hook_reports(&plugins),
        Vec::new(),
        "an unexecuted member reports no lifecycle result, which is how the surface shows it as not initialized"
    );

    let initialized = plugins
        .initialize_hook(InitializeHookRequest {
            plugin_id: member_id,
            hook_execution_acknowledged: true,
        })
        .await
        .expect("initialize the member the user authorized");

    assert_eq!(initialized.report.phase, HookLifecyclePhase::Init);
    assert_eq!(
        runner.calls().len(),
        1,
        "the member's own authorization is what runs its program"
    );
}

/// A second Start-only workflow document, distinct from [`WORKFLOW_DOCUMENT`] by name and version.
const SECOND_WORKFLOW_DOCUMENT: &str = r#"{"name":"发布流程","version":"2.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"开始"}}],"edges":[]}"#;

/// Builds one marketplace listing for a Workflow package at `version` with `sha`.
fn workflow_listing(identifier: &str, version: &str, sha: &str) -> String {
    format!(
        "resolver = 1\nidentifier = \"{identifier}\"\nkind = \"workflow\"\nversion = \"{version}\"\ndescription = \"Workflow package\"\nurl = \"https://example.com/{identifier}-{version}.orax\"\nsha256 = \"{sha}\"\n"
    )
}

/// Lists the local workflow library's names, sorted so the assertion ignores creation order.
fn listed_workflow_names(pool: &RepositoryPool) -> Vec<String> {
    let listed = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock)
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let mut names = listed
        .workflows
        .iter()
        .map(|workflow| workflow.name.clone())
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// Deletes one marketplace workflow document's durable source record.
///
/// A pack member installed before `workflow_document_imports` existed (schema 21) reads as
/// unrecorded; deleting the row reproduces that state without changing any other fixture.
fn forget_workflow_document_record(root: &Path, plugin_id: &str, source_file: &str) {
    let (namespace, identifier) = plugin_id.split_once('/').expect("canonical plugin id");
    let connection = rusqlite::Connection::open(root.join("test.sqlite")).expect("open sqlite");
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .expect("set busy timeout");
    connection
        .execute(
            "DELETE FROM workflow_document_imports
             WHERE source_namespace = ?1 AND identifier = ?2 AND document_path = ?3",
            rusqlite::params![namespace, identifier, source_file],
        )
        .expect("delete workflow document source record");
}

/// Returns one installed package's document path for a document a test rewrites in place.
fn installed_workflow_document(
    root: &Path,
    plugin: &str,
    version: &str,
    document: &str,
) -> PathBuf {
    root.join("plugins")
        .join("installed")
        .join("official")
        .join(plugin)
        .join(version)
        .join("assets")
        .join("workflows")
        .join(document)
}

/// Writes a Workflow `.orax` under the data directory's artifacts and returns its digest.
fn build_workflow_artifact(
    root: &Path,
    identifier: &str,
    version: &str,
    documents: &[(&str, &str)],
) -> (PathBuf, String) {
    let documents = documents
        .iter()
        .map(|(name, contents)| (*name, contents.as_bytes()))
        .collect::<Vec<_>>();
    build_workflow_artifact_bytes(root, identifier, version, &documents)
}

/// Builds one marketplace artifact carrying raw document bytes, for non-UTF-8 fixtures.
fn build_workflow_artifact_bytes(
    root: &Path,
    identifier: &str,
    version: &str,
    documents: &[(&str, &[u8])],
) -> (PathBuf, String) {
    let artifact = root
        .join("artifacts")
        .join(format!("{identifier}-{version}.orax"));
    fs::create_dir_all(artifact.parent().unwrap()).expect("create artifacts dir");
    write_workflow_orax_version_bytes(&artifact, identifier, version, documents);
    let sha = ora_utils::hash::sha256_file(&artifact).expect("hash artifact");
    (artifact, sha)
}

/// Commits one already-staged marketplace listing as a new origin commit.
fn publish_listing(root: &Path, identifier: &str, listing: &str, message: &str) {
    let origin = root.join("marketplace-origin");
    let git_config = root.join("gitconfig");
    stage_listing(&origin, identifier, listing);
    run_git(&origin, &git_config, &["add", "."]);
    run_git(&origin, &git_config, &["commit", "-m", message]);
}

/// Returns the member plugin a marketplace document outcome is attributed to.
fn attributed_plugin_id(outcome: &MarketplaceWorkflowOutcome) -> &str {
    match outcome {
        MarketplaceWorkflowOutcome::Imported { plugin_id, .. }
        | MarketplaceWorkflowOutcome::SkippedProcessed { plugin_id, .. }
        | MarketplaceWorkflowOutcome::SkippedDeletedCopy { plugin_id, .. }
        | MarketplaceWorkflowOutcome::SkippedConflict { plugin_id, .. }
        | MarketplaceWorkflowOutcome::Failed { plugin_id, .. } => plugin_id,
    }
}

/// Returns the package-relative document path one outcome is about.
fn outcome_source_file(outcome: &MarketplaceWorkflowOutcome) -> &str {
    match outcome {
        MarketplaceWorkflowOutcome::Imported { source_file, .. }
        | MarketplaceWorkflowOutcome::SkippedProcessed { source_file, .. }
        | MarketplaceWorkflowOutcome::SkippedDeletedCopy { source_file, .. }
        | MarketplaceWorkflowOutcome::SkippedConflict { source_file, .. }
        | MarketplaceWorkflowOutcome::Failed { source_file, .. } => source_file,
    }
}

/// circus#1010 repro promoted to a regression: a marketplace install of a Workflow package imports
/// its documents exactly like the local `.orax` path does.
///
/// The package lands on both paths with the same on-disk layout, so the only observable difference
/// is the workflow library and the per-document report the install returns.
#[tokio::test]
async fn marketplace_install_imports_workflow_documents() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package from the marketplace");

    assert_eq!(installed.outcome, InstallOutcome::Installed);
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported {
                plugin_id,
                source_file,
                name,
                version,
                ..
            }] if plugin_id == PLUGIN_ID
                && source_file == "assets/workflows/1.0.0.json"
                && name == "导入流程"
                && version == "1.0.0"
        ),
        "the install reports the document it imported: {:?}",
        installed.workflows
    );
}

/// Installing requires no local agent and must preserve the author preference.
#[tokio::test]
async fn marketplace_install_preserves_foreign_model_in_both_snapshots() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let executor = serde_json::json!({"agentCli":"other/author","modelId":"retired"});
    let mut doc: serde_json::Value = serde_json::from_str(WORKFLOW_DOCUMENT).expect("fixture");
    doc["nodes"].as_array_mut().expect("fixture nodes").push(serde_json::json!({"id":"worker","type":"workflow","position":{"x":300,"y":0},"data":{"kind":"agent","title":"Review","agentConfig":{"executor":executor,"prompt":"review"}}}));
    doc["edges"] = serde_json::json!([{"id":"start-review","source":"start","target":"worker","type":"workflow"}]);
    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", &doc.to_string())],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package from the marketplace");

    assert_eq!(installed.outcome, InstallOutcome::Installed);
    let workflows = crate::workflow::WorkflowApi::new(pool, SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("installed workflows");
    let [item] = listed.workflows.as_slice() else {
        panic!("missing installed workflow: {:?}", installed.workflows)
    };
    assert_eq!(item.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    assert_eq!(item.published_version.as_deref(), Some("1.0.0"));
    let detail = workflows
        .get(ora_contracts::GetWorkflowRequest {
            workflow_id: item.id.clone(),
        })
        .expect("installed workflow");
    for snapshot in [detail.draft, detail.published.expect("already published")] {
        let graph: serde_json::Value = serde_json::from_str(&snapshot.graph).expect("stored graph");
        assert_eq!(
            graph["nodes"][1]["data"]["agentConfig"]["executor"],
            executor
        );
    }
}

/// circus#1010 repro promoted to a regression: the local `.orax` import keeps refusing a second
/// workflow of the same name, which is what makes a repeated import observable.
///
/// A fix that re-imported documents on `update` or on a repeated install would report a failed
/// document on every attempt after the first; the marketplace path answers with a skip instead.
#[tokio::test]
async fn importing_the_same_document_name_twice_refuses_the_second_import() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let api = test_plugin_api(data_dir.path(), &pool);

    let mut outcomes = Vec::new();
    for identifier in ["ora.wf-a", "ora.wf-b"] {
        let archive = data_dir.path().join(format!("{identifier}.orax"));
        write_workflow_orax(&archive, identifier, &[("1.0.0.json", WORKFLOW_DOCUMENT)]);
        let response = api
            .import(ImportPluginRequest {
                path: archive.to_string_lossy().into_owned(),
                hook_execution_acknowledged: false,
            })
            .await
            .expect("import the workflow package");
        outcomes.push(response.workflows);
    }

    assert!(
        matches!(
            outcomes[0].as_slice(),
            [ImportedWorkflowOutcome::Imported { .. }]
        ),
        "the first import creates the workflow: {:?}",
        outcomes[0]
    );
    assert!(
        matches!(
            outcomes[1].as_slice(),
            [ImportedWorkflowOutcome::Failed { .. }]
        ),
        "the second import of the same workflow name must be refused: {:?}",
        outcomes[1]
    );
}

/// circus#1010 repro promoted to a regression: a pack install imports the documents its installed
/// member contributed, attributed to that member rather than to the pack.
#[tokio::test]
async fn pack_install_imports_workflow_documents_of_its_members() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.cdase-workflow";
    const MEMBER_ID: &str = "official/ora-space.cdase-workflow";
    const PACK: &str = "ora-space.cdase-pack";
    const PACK_ID: &str = "official/ora-space.cdase-pack";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");

    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: vec![MEMBER_ID.to_owned()],
            skipped: Vec::new(),
            failed: None,
        }
    );
    assert!(
        member_installed(data_dir.path(), MEMBER, "0.1.0"),
        "the member package lands"
    );
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
    assert_eq!(
        installed
            .workflows
            .iter()
            .map(attributed_plugin_id)
            .collect::<Vec<_>>(),
        vec![MEMBER_ID],
        "the report attributes the document to the member, not to the pack"
    );
}

/// A Pack whose workflow member carries an exported While-Loop document imports that document and
/// attributes it to the member, just like a flat document.
#[tokio::test]
async fn pack_install_imports_exported_loop_workflow_document_of_its_member() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.loop-workflow";
    const MEMBER_ID: &str = "official/ora-space.loop-workflow";
    const PACK: &str = "ora-space.loop-pack";
    const PACK_ID: &str = "official/ora-space.loop-pack";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[("2.0.0.json", LOOP_WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");

    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: vec![MEMBER_ID.to_owned()],
            skipped: Vec::new(),
            failed: None,
        }
    );
    assert_eq!(listed_workflow_names(&pool), vec!["循环流程".to_string()]);
    assert_eq!(
        installed
            .workflows
            .iter()
            .map(attributed_plugin_id)
            .collect::<Vec<_>>(),
        vec![MEMBER_ID],
        "the report attributes the Loop document to the member, not to the pack"
    );
}

/// circus#1024 regression: a pack install succeeds when a member document is not UTF-8, and the
/// failure is reported against that member and path instead of costing the pack.
#[tokio::test]
async fn pack_install_reports_a_non_utf8_member_document_as_its_own_failure() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.cdase-workflow";
    const MEMBER_ID: &str = "official/ora-space.cdase-workflow";
    const PACK: &str = "ora-space.cdase-pack";
    const PACK_ID: &str = "official/ora-space.cdase-pack";

    let (artifact, sha) = build_workflow_artifact_bytes(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT.as_bytes()),
            ("2.0.0.json", &non_utf8_document_bytes()),
        ],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");

    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: vec![MEMBER_ID.to_owned()],
            skipped: Vec::new(),
            failed: None,
        }
    );
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::Imported {
                    plugin_id: imported_member,
                    source_file: first,
                    ..
                },
                MarketplaceWorkflowOutcome::Failed {
                    plugin_id: failed_member,
                    source_file: second,
                    reason,
                }
            ] if imported_member == MEMBER_ID
                && failed_member == MEMBER_ID
                && first == "assets/workflows/1.0.0.json"
                && second == "assets/workflows/2.0.0.json"
                && reason.contains("UTF-8")
        ),
        "the pack install reports the non-UTF-8 document against its member: {:?}",
        installed.workflows
    );
}

/// An upgrade imports only the documents the new version added, and never rewrites the copy an
/// earlier version delivered.
#[tokio::test]
async fn marketplace_upgrade_imports_only_new_documents() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (v1, sha_v1) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, v1);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the first version");

    // The upgrade carries the same document under a changed graph plus one genuinely new document.
    let changed_first_document = WORKFLOW_DOCUMENT.replace("\"zoom\":1", "\"zoom\":2");
    let (v2, sha_v2) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.2.0",
        &[
            ("1.0.0.json", changed_first_document.as_str()),
            ("2.0.0.json", SECOND_WORKFLOW_DOCUMENT),
        ],
    );
    publish_listing(
        data_dir.path(),
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
        "publish workflow package 0.2.0",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(PLUGIN_ID, v2);
    let updated = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("update the workflow package");

    assert_eq!(
        listed_workflow_names(&pool),
        vec!["发布流程".to_string(), "导入流程".to_string()]
    );
    assert_eq!(
        updated
            .workflows
            .iter()
            .map(outcome_source_file)
            .collect::<Vec<_>>(),
        vec!["assets/workflows/1.0.0.json", "assets/workflows/2.0.0.json"],
        "the upgrade reports every document it considered, in package order"
    );
    assert!(
        matches!(
            &updated.workflows[0],
            MarketplaceWorkflowOutcome::SkippedProcessed { .. }
        ),
        "a path the first version delivered stays untouched: {:?}",
        updated.workflows[0]
    );
    assert!(
        matches!(
            &updated.workflows[1],
            MarketplaceWorkflowOutcome::Imported { name, .. } if name == "发布流程"
        ),
        "the new document is imported: {:?}",
        updated.workflows[1]
    );

    // The earlier delivery must still hold the graph the first version shipped.
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let imported = listed
        .workflows
        .iter()
        .find(|workflow| workflow.name == "导入流程")
        .expect("the first workflow survives the upgrade");
    let detail = workflows
        .get(ora_contracts::GetWorkflowRequest {
            workflow_id: imported.id.clone(),
        })
        .expect("load the imported workflow");
    assert_eq!(
        detail.draft.graph, WORKFLOW_DOCUMENT,
        "an upgrade never rewrites a copy an earlier version delivered"
    );
}

/// circus#1024 regression: an upgrade whose new document is not UTF-8 still succeeds; the bad
/// path reports its own failure while the earlier delivery stays untouched.
#[tokio::test]
async fn marketplace_upgrade_reports_a_non_utf8_document_as_its_own_failure() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (v1, sha_v1) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, v1);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the first version");

    let (v2, sha_v2) = build_workflow_artifact_bytes(
        data_dir.path(),
        IDENTIFIER,
        "0.2.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT.as_bytes()),
            ("2.0.0.json", &non_utf8_document_bytes()),
        ],
    );
    publish_listing(
        data_dir.path(),
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
        "publish workflow package 0.2.0",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(PLUGIN_ID, v2);
    let updated = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("update the workflow package");

    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
    assert!(
        matches!(
            updated.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::SkippedProcessed {
                    source_file: first,
                    ..
                },
                MarketplaceWorkflowOutcome::Failed {
                    plugin_id,
                    source_file: second,
                    reason,
                }
            ] if first == "assets/workflows/1.0.0.json"
                && plugin_id == PLUGIN_ID
                && second == "assets/workflows/2.0.0.json"
                && reason.contains("UTF-8")
        ),
        "the upgrade reports the non-UTF-8 document as its own failure: {:?}",
        updated.workflows
    );
}

/// A name conflict is reported with the name it collided on until the name is free again.
///
/// The install reports it as a first conflict, the upgrade reports the same conflict as the known
/// one instead of claiming the document was already handled, and renaming the user's workflow lets
/// the card retry import the document without uninstalling anything.
#[tokio::test]
async fn marketplace_conflict_is_reported_until_the_name_is_free() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    // The user already has a workflow of that name; the package must keep it, not replace it.
    let mine = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock)
        .create(ora_contracts::CreateWorkflowRequest {
            name: "导入流程".to_owned(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create the user's workflow");

    let (v1, sha_v1) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, v1);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");
    assert_eq!(
        installed.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
            name: "导入流程".to_owned(),
            known_conflict: false,
        }]
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["导入流程".to_string()],
        "the user's workflow keeps its name and the package adds no second copy"
    );
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    assert_eq!(
        listed.workflows[0].id, mine.workflow.id,
        "the copy that keeps the name is the user's own"
    );

    let (v2, sha_v2) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.2.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    publish_listing(
        data_dir.path(),
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
        "publish workflow package 0.2.0",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(PLUGIN_ID, v2);
    let updated = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("update the workflow package");
    assert_eq!(
        updated.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
            name: "导入流程".to_owned(),
            known_conflict: true,
        }],
        "the upgrade reports the conflict the record already carried as known"
    );

    // Freeing the name is all the recovery the document needs: the card retry re-judges the path
    // without uninstalling the package or waiting for a new version.
    workflows
        .update(ora_contracts::UpdateWorkflowRequest {
            workflow_id: mine.workflow.id.clone(),
            name: "导入流程-0".to_owned(),
        })
        .expect("rename the user's workflow");
    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry the document import");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { source_file, name, .. }]
                if source_file == "assets/workflows/1.0.0.json" && name == "导入流程"
        ),
        "the retry imports the document once its name is free: {:?}",
        retried.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["导入流程".to_string(), "导入流程-0".to_string()],
        "the user's renamed workflow and the imported copy both exist"
    );
}

/// Only a document without a terminal record is retried; a successfully imported path stays done.
#[tokio::test]
async fn retry_workflow_import_reconsiders_only_unrecorded_paths() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";
    const MEMBER: &str = "ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT),
            ("2.0.0.json", "{ not json"),
        ],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::Imported { .. },
                MarketplaceWorkflowOutcome::Failed { .. }
            ]
        ),
        "one broken document must not cost the working one: {:?}",
        installed.workflows
    );

    // The user fixes the document in place (a repaired package would ship the same bytes), then
    // asks for a retry without reinstalling anything.
    let broken = installed_workflow_document(data_dir.path(), MEMBER, "0.1.0", "2.0.0.json");
    fs::write(&broken, SECOND_WORKFLOW_DOCUMENT).expect("repair the document");

    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry the document import");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::SkippedProcessed {
                    source_file: first,
                    ..
                },
                MarketplaceWorkflowOutcome::Imported {
                    source_file: second,
                    name,
                    version,
                    ..
                }
            ] if first == "assets/workflows/1.0.0.json"
                && second == "assets/workflows/2.0.0.json"
                && name == "发布流程"
                && version == "2.0.0"
        ),
        "the retry skips the imported path and imports the repaired one: {:?}",
        retried.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["发布流程".to_string(), "导入流程".to_string()]
    );
}

/// circus#1024 regression: a marketplace document that is not UTF-8 is that document's failure.
///
/// The install succeeds and imports the working document beside it; the failed path keeps no
/// record, so the card retry imports it once the file reads as text.
#[tokio::test]
async fn marketplace_install_reports_a_non_utf8_document_as_its_own_failure() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact_bytes(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT.as_bytes()),
            ("2.0.0.json", &non_utf8_document_bytes()),
        ],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package from the marketplace");

    assert_eq!(installed.outcome, InstallOutcome::Installed);
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::Imported {
                    source_file: first,
                    ..
                },
                MarketplaceWorkflowOutcome::Failed {
                    plugin_id,
                    source_file: second,
                    reason,
                }
            ] if first == "assets/workflows/1.0.0.json"
                && plugin_id == PLUGIN_ID
                && second == "assets/workflows/2.0.0.json"
                && reason.contains("UTF-8")
        ),
        "the install reports the non-UTF-8 document as its own failure: {:?}",
        installed.workflows
    );

    // The user fixes the document in place, then asks for a retry without reinstalling anything.
    let broken = installed_workflow_document(data_dir.path(), IDENTIFIER, "0.1.0", "2.0.0.json");
    fs::write(&broken, SECOND_WORKFLOW_DOCUMENT).expect("repair the document");

    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry the document import");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::SkippedProcessed {
                    source_file: first,
                    ..
                },
                MarketplaceWorkflowOutcome::Imported {
                    source_file: second,
                    name,
                    version,
                    ..
                }
            ] if first == "assets/workflows/1.0.0.json"
                && second == "assets/workflows/2.0.0.json"
                && name == "发布流程"
                && version == "2.0.0"
        ),
        "the retry skips the imported path and imports the repaired one: {:?}",
        retried.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["发布流程".to_string(), "导入流程".to_string()]
    );
}

/// A workflow the user deleted is kept deleted inside its install cycle, and only a fresh install
/// cycle recovers it.
#[tokio::test]
async fn a_deleted_copy_stays_deleted_until_the_package_is_reinstalled() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (v1, sha_v1) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, v1);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");

    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: listed.workflows[0].id.clone(),
        })
        .expect("the user deletes the imported workflow");

    let (v2, sha_v2) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.2.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    publish_listing(
        data_dir.path(),
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
        "publish workflow package 0.2.0",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(PLUGIN_ID, v2);
    let updated = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("update the workflow package");
    assert_eq!(
        updated.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedDeletedCopy {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
        }],
        "an upgrade keeps the deletion and says so instead of claiming it was handled"
    );
    assert_eq!(listed_workflow_names(&pool), Vec::<String>::new());

    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry the document import");
    assert_eq!(
        retried.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedDeletedCopy {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
        }],
        "a retry keeps the deletion too, and reports it as one"
    );

    // A successful install opens a new cycle, so the copy the user deleted comes back.
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall the workflow package");
    let reinstalled = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("reinstall the workflow package");
    assert!(
        matches!(
            reinstalled.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { name, .. }] if name == "导入流程"
        ),
        "a reinstall restores the deleted copy: {:?}",
        reinstalled.workflows
    );
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
}

/// A reinstall restores the copy the user deleted while the surviving one keeps its record.
///
/// The two documents come from one package, so this is the case where recovery and the surviving
/// copy's `SkippedProcessed` have to stay distinguishable in the same batch.
#[tokio::test]
async fn reinstalling_the_package_restores_a_deleted_copy_without_duplicating_the_survivor() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT),
            ("2.0.0.json", SECOND_WORKFLOW_DOCUMENT),
        ],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");

    // The user deletes one of the two copies the package delivered.
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let deleted = listed
        .workflows
        .iter()
        .find(|workflow| workflow.name == "发布流程")
        .expect("the second document became a workflow");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: deleted.id.clone(),
        })
        .expect("the user deletes one imported workflow");

    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall the workflow package");
    let reinstalled = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("reinstall the workflow package");

    assert!(
        matches!(
            reinstalled.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::SkippedProcessed { source_file: first, .. },
                MarketplaceWorkflowOutcome::Imported {
                    source_file: second,
                    name,
                    ..
                }
            ] if first == "assets/workflows/1.0.0.json"
                && second == "assets/workflows/2.0.0.json"
                && name == "发布流程"
        ),
        "the surviving copy stays skipped while the deleted one comes back: {:?}",
        reinstalled.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["发布流程".to_string(), "导入流程".to_string()],
        "the library holds exactly the two documents the package carries"
    );
}

/// A recovery that fails for a reason other than the name hands the path back to the cycle.
///
/// Keeping the record would report the failure and then refuse the fix from the card, so the
/// conditional delete is what makes "fix the document, then retry" work without another reinstall.
#[tokio::test]
async fn a_failed_recovery_of_a_deleted_copy_stays_retryable_in_the_cycle() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";
    const MEMBER: &str = "ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");

    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: listed.workflows[0].id.clone(),
        })
        .expect("the user deletes the imported workflow");
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall the workflow package");

    // The same version is republished with an unreadable document, so the recovery attempt fails
    // for a reason that has nothing to do with the copy's name.
    let (broken, broken_sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", "{ not json")],
    );
    publish_listing(
        data_dir.path(),
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.1.0", &broken_sha),
        "republish workflow package 0.1.0",
    );
    plugins
        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
        .expect("sync marketplace");
    host.use_local_marketplace_release(PLUGIN_ID, broken);
    let reinstalled = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("reinstall the workflow package");
    assert!(
        matches!(
            reinstalled.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Failed { .. }]
        ),
        "the recovery reports the document failure: {:?}",
        reinstalled.workflows
    );
    assert_eq!(listed_workflow_names(&pool), Vec::<String>::new());

    // The record was cleared, so repairing the installed document is enough to retry it.
    let document = installed_workflow_document(data_dir.path(), MEMBER, "0.1.0", "1.0.0.json");
    fs::write(&document, WORKFLOW_DOCUMENT).expect("repair the document");
    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry the document import");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { name, .. }] if name == "导入流程"
        ),
        "the repaired document imports inside the same cycle: {:?}",
        retried.workflows
    );
    assert_eq!(listed_workflow_names(&pool), vec!["导入流程".to_string()]);
}

/// Uninstalling and reinstalling the package keeps the source record, so no copy comes back.
#[tokio::test]
async fn reinstalling_the_package_does_not_import_the_documents_again() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact.clone());
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall the workflow package");

    let reinstalled = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("reinstall the workflow package");
    assert_eq!(
        reinstalled.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedProcessed {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
        }],
        "a reinstall keeps every terminal record"
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["导入流程".to_string()],
        "the reinstall adds no second copy"
    );
}

/// Marketplace workflow summaries expose the canonical `<namespace>/<identifier>` source id while
/// keeping `local` ownership across uninstall and reinstall; local `.orax` imports stay untagged.
#[tokio::test]
async fn workflow_summary_tracks_marketplace_source_across_uninstall_and_reinstall() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    // Local `.orax` imports are user data with no marketplace source record.
    let local_archive = data_dir.path().join("local-wf.orax");
    write_workflow_orax(
        &local_archive,
        "ora.local-only",
        &[("2.0.0.json", SECOND_WORKFLOW_DOCUMENT)],
    );
    plugins
        .import(ImportPluginRequest {
            path: local_archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import local workflow archive");

    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install marketplace workflow package");

    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let after_install = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows after install");
    let market_summary = after_install
        .workflows
        .iter()
        .find(|wf| wf.name == "导入流程")
        .expect("marketplace workflow present");
    let local_summary = after_install
        .workflows
        .iter()
        .find(|wf| wf.name == "发布流程")
        .expect("local workflow present");
    assert_eq!(market_summary.namespace, "local");
    assert_eq!(market_summary.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    assert_eq!(local_summary.source_plugin_id, None);

    // Uninstalling removes the plugin from `list_installed` while preserving the copy and source id.
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall marketplace workflow package");
    assert!(
        !plugins
            .list_installed(ListInstalledPluginsRequest {})
            .expect("list installed plugins after uninstall")
            .plugins
            .iter()
            .any(|plugin| plugin.id == PLUGIN_ID),
        "uninstalled source plugin leaves the installed catalog"
    );
    let after_uninstall = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows after uninstall");
    let surviving = after_uninstall
        .workflows
        .iter()
        .find(|wf| wf.name == "导入流程")
        .expect("copy survives uninstall");
    assert_eq!(surviving.id, market_summary.id);
    assert_eq!(surviving.source_plugin_id.as_deref(), Some(PLUGIN_ID));

    // Reinstalling the same canonical plugin id restores presence without duplicating copies.
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("reinstall marketplace workflow package");
    assert!(
        plugins
            .list_installed(ListInstalledPluginsRequest {})
            .expect("list installed plugins after reinstall")
            .plugins
            .iter()
            .any(|plugin| plugin.id == PLUGIN_ID),
        "reinstalled source plugin returns to the installed catalog"
    );
    let after_reinstall = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows after reinstall");
    assert_eq!(after_reinstall.workflows.len(), 2);
    let restored = after_reinstall
        .workflows
        .iter()
        .find(|wf| wf.id == market_summary.id)
        .expect("existing copy retained on reinstall");
    assert_eq!(restored.source_plugin_id.as_deref(), Some(PLUGIN_ID));
}

/// A Pack install opens a new cycle only for the member it installed and retries the skipped
/// marketplace workflow members inside their running cycle: unrecorded and freed-conflict paths
/// import while a deleted copy stays deleted.
#[tokio::test]
async fn pack_install_opens_a_new_cycle_only_for_members_installed_by_that_run() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER_DELETED: &str = "ora-space.wf-deleted";
    const MEMBER_DELETED_ID: &str = "official/ora-space.wf-deleted";
    const MEMBER_UNRECORDED: &str = "ora-space.wf-unrecorded";
    const MEMBER_UNRECORDED_ID: &str = "official/ora-space.wf-unrecorded";
    const MEMBER_CONFLICT: &str = "ora-space.wf-conflict";
    const MEMBER_CONFLICT_ID: &str = "official/ora-space.wf-conflict";
    const MEMBER_NEW: &str = "ora-space.wf-new";
    const MEMBER_NEW_ID: &str = "official/ora-space.wf-new";
    const PACK: &str = "ora-space.workflow-pack";
    const PACK_ID: &str = "official/ora-space.workflow-pack";

    let unrecorded_document = WORKFLOW_DOCUMENT
        .replace("导入流程", "遗留流程")
        .replace("\"version\":\"1.0.0\"", "\"version\":\"3.0.0\"");
    let conflict_document = WORKFLOW_DOCUMENT
        .replace("导入流程", "冲突流程")
        .replace("\"version\":\"1.0.0\"", "\"version\":\"4.0.0\"");
    let (deleted_artifact, deleted_sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER_DELETED,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    let (unrecorded_artifact, unrecorded_sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER_UNRECORDED,
        "0.1.0",
        &[("3.0.0.json", unrecorded_document.as_str())],
    );
    let (conflict_artifact, conflict_sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER_CONFLICT,
        "0.1.0",
        &[("4.0.0.json", conflict_document.as_str())],
    );
    let (new_artifact, new_sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER_NEW,
        "0.1.0",
        &[("2.0.0.json", SECOND_WORKFLOW_DOCUMENT)],
    );
    let members_toml = format!(
        "{}{}{}{}",
        member_table(MEMBER_DELETED),
        member_table(MEMBER_UNRECORDED),
        member_table(MEMBER_CONFLICT),
        member_table(MEMBER_NEW)
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (
                MEMBER_DELETED,
                workflow_listing(MEMBER_DELETED, "0.1.0", &deleted_sha),
            ),
            (
                MEMBER_UNRECORDED,
                workflow_listing(MEMBER_UNRECORDED, "0.1.0", &unrecorded_sha),
            ),
            (
                MEMBER_CONFLICT,
                workflow_listing(MEMBER_CONFLICT, "0.1.0", &conflict_sha),
            ),
            (MEMBER_NEW, workflow_listing(MEMBER_NEW, "0.1.0", &new_sha)),
            (PACK, pack_listing(PACK, &members_toml)),
        ],
    );
    host.use_local_marketplace_release(MEMBER_DELETED_ID, deleted_artifact);
    host.use_local_marketplace_release(MEMBER_UNRECORDED_ID, unrecorded_artifact);
    host.use_local_marketplace_release(MEMBER_CONFLICT_ID, conflict_artifact);
    host.use_local_marketplace_release(MEMBER_NEW_ID, new_artifact);

    // The user's own workflow occupies the conflict member's name during its first install, so
    // its source path records `conflict_skipped`; renaming it frees the name for the pack retry.
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let blocking = workflows
        .create(ora_contracts::CreateWorkflowRequest {
            name: "冲突流程".to_owned(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create the user's workflow");

    for plugin_id in [
        MEMBER_DELETED_ID,
        MEMBER_UNRECORDED_ID,
        MEMBER_CONFLICT_ID,
        MEMBER_NEW_ID,
    ] {
        plugins
            .install(InstallPluginRequest {
                hook_execution_acknowledged: false,
                plugin_id: plugin_id.to_owned(),
            })
            .await
            .expect("pre-install the member");
    }
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let delete_workflow = |name: &str| {
        let workflow = listed
            .workflows
            .iter()
            .find(|workflow| workflow.name == name)
            .unwrap_or_else(|| panic!("workflow {name} should exist after pre-install"));
        workflows
            .delete(ora_contracts::DeleteWorkflowRequest {
                workflow_id: workflow.id.clone(),
            })
            .expect("delete the member's imported workflow");
    };
    // The skipped member keeps its deleted copy (ImportedDeleted); the new member will recover its
    // deleted copy through the pack's new cycle.
    delete_workflow("导入流程");
    delete_workflow("发布流程");
    // The unrecorded member reads as a legacy schema-21 install: no copy and no source record.
    delete_workflow("遗留流程");
    forget_workflow_document_record(
        data_dir.path(),
        MEMBER_UNRECORDED_ID,
        "assets/workflows/3.0.0.json",
    );
    workflows
        .update(ora_contracts::UpdateWorkflowRequest {
            workflow_id: blocking.workflow.id.clone(),
            name: "冲突流程-旧".to_owned(),
        })
        .expect("rename the user's workflow to free the conflict name");
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: MEMBER_NEW_ID.to_owned(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall the member the Pack will reinstall");
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["冲突流程-旧".to_string()]
    );

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");

    assert_eq!(
        installed.outcome,
        InstallOutcome::PackInstalled {
            members: vec![MEMBER_NEW_ID.to_owned()],
            skipped: vec![
                MEMBER_DELETED_ID.to_owned(),
                MEMBER_UNRECORDED_ID.to_owned(),
                MEMBER_CONFLICT_ID.to_owned(),
            ],
            failed: None,
        }
    );
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [
                MarketplaceWorkflowOutcome::Imported {
                    plugin_id: installed_member,
                    source_file: installed_file,
                    name: installed_name,
                    version: installed_version,
                    ..
                },
                MarketplaceWorkflowOutcome::SkippedDeletedCopy {
                    plugin_id: deleted_member,
                    source_file: deleted_file,
                },
                MarketplaceWorkflowOutcome::Imported {
                    plugin_id: unrecorded_member,
                    source_file: unrecorded_file,
                    name: unrecorded_name,
                    version: unrecorded_version,
                    ..
                },
                MarketplaceWorkflowOutcome::Imported {
                    plugin_id: conflict_member,
                    source_file: conflict_file,
                    name: conflict_name,
                    version: conflict_version,
                    ..
                },
            ] if installed_member == MEMBER_NEW_ID
                && installed_file == "assets/workflows/2.0.0.json"
                && installed_name == "发布流程"
                && installed_version == "2.0.0"
                && deleted_member == MEMBER_DELETED_ID
                && deleted_file == "assets/workflows/1.0.0.json"
                && unrecorded_member == MEMBER_UNRECORDED_ID
                && unrecorded_file == "assets/workflows/3.0.0.json"
                && unrecorded_name == "遗留流程"
                && unrecorded_version == "3.0.0"
                && conflict_member == MEMBER_CONFLICT_ID
                && conflict_file == "assets/workflows/4.0.0.json"
                && conflict_name == "冲突流程"
                && conflict_version == "4.0.0"
        ),
        "the installed member opens a new cycle, skipped unrecorded/conflict paths import, and the skipped deleted copy stays deleted: {:?}",
        installed.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec![
            "冲突流程".to_string(),
            "冲突流程-旧".to_string(),
            "发布流程".to_string(),
            "遗留流程".to_string(),
        ],
        "the skipped member's deleted copy is not revived while the other skipped paths import"
    );
}

/// A reinstall reports a skipped member's conflict again until its name is freed, and then
/// imports the document through the skipped member's in-cycle retry.
#[tokio::test]
async fn pack_reinstall_rejudges_a_skipped_members_conflict() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.wf-conflict";
    const MEMBER_ID: &str = "official/ora-space.wf-conflict";
    const PACK: &str = "ora-space.workflow-pack";
    const PACK_ID: &str = "official/ora-space.workflow-pack";

    let conflict_document = WORKFLOW_DOCUMENT.replace("导入流程", "冲突流程");
    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[("4.0.0.json", conflict_document.as_str())],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let mine = workflows
        .create(ora_contracts::CreateWorkflowRequest {
            name: "冲突流程".to_owned(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create the user's workflow");

    let first = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("install the pack");
    assert_eq!(
        first.outcome,
        InstallOutcome::PackInstalled {
            members: vec![MEMBER_ID.to_owned()],
            skipped: Vec::new(),
            failed: None,
        }
    );
    assert_eq!(
        first.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: MEMBER_ID.to_owned(),
            source_file: "assets/workflows/4.0.0.json".to_owned(),
            name: "冲突流程".to_owned(),
            known_conflict: false,
        }]
    );

    let still_conflicting = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("reinstall the pack");
    assert_eq!(
        still_conflicting.outcome,
        InstallOutcome::PackInstalled {
            members: Vec::new(),
            skipped: vec![MEMBER_ID.to_owned()],
            failed: None,
        }
    );
    assert_eq!(
        still_conflicting.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: MEMBER_ID.to_owned(),
            source_file: "assets/workflows/4.0.0.json".to_owned(),
            name: "冲突流程".to_owned(),
            known_conflict: true,
        }],
        "a skipped member's conflict record is re-judged inside the running cycle"
    );
    assert_eq!(listed_workflow_names(&pool), vec!["冲突流程".to_string()]);

    workflows
        .update(ora_contracts::UpdateWorkflowRequest {
            workflow_id: mine.workflow.id.clone(),
            name: "冲突流程-旧".to_owned(),
        })
        .expect("rename the blocking workflow");
    let imported = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("reinstall the pack after freeing the name");
    assert!(
        matches!(
            imported.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported {
                plugin_id,
                source_file,
                name,
                ..
            }] if plugin_id == MEMBER_ID
                && source_file == "assets/workflows/4.0.0.json"
                && name == "冲突流程"
        ),
        "the skipped member's conflict is re-judged and imported once the name is free: {:?}",
        imported.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["冲突流程".to_string(), "冲突流程-旧".to_string(),]
    );
}

/// A failed pack run never re-imports its skipped members' documents, even when an unrecorded
/// document would otherwise be retried in the cycle.
#[tokio::test]
async fn failed_pack_install_does_not_reimport_skipped_member_documents() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const SKIPPED_MEMBER: &str = "ora-space.wf-legacy";
    const SKIPPED_MEMBER_ID: &str = "official/ora-space.wf-legacy";
    const FAILING_MEMBER: &str = "ora-space.wf-failing";
    const FAILING_MEMBER_ID: &str = "official/ora-space.wf-failing";
    const PACK: &str = "ora-space.workflow-pack";
    const PACK_ID: &str = "official/ora-space.workflow-pack";

    let legacy_document = WORKFLOW_DOCUMENT.replace("导入流程", "遗留流程");
    let (skipped_artifact, skipped_sha) = build_workflow_artifact(
        data_dir.path(),
        SKIPPED_MEMBER,
        "0.1.0",
        &[("3.0.0.json", legacy_document.as_str())],
    );
    let (failing_artifact, failing_sha) = build_workflow_artifact(
        data_dir.path(),
        FAILING_MEMBER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (
                SKIPPED_MEMBER,
                workflow_listing(SKIPPED_MEMBER, "0.1.0", &skipped_sha),
            ),
            (
                FAILING_MEMBER,
                workflow_listing(FAILING_MEMBER, "0.1.0", &failing_sha),
            ),
            (
                PACK,
                pack_listing(
                    PACK,
                    &format!(
                        "{}{}",
                        member_table(SKIPPED_MEMBER),
                        member_table(FAILING_MEMBER)
                    ),
                ),
            ),
        ],
    );
    host.use_local_marketplace_release(SKIPPED_MEMBER_ID, skipped_artifact);
    host.use_local_marketplace_release(FAILING_MEMBER_ID, failing_artifact.clone());
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: SKIPPED_MEMBER_ID.to_owned(),
        })
        .await
        .expect("pre-install the skipped member");
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: listed.workflows[0].id.clone(),
        })
        .expect("delete the skipped member's workflow");
    forget_workflow_document_record(
        data_dir.path(),
        SKIPPED_MEMBER_ID,
        "assets/workflows/3.0.0.json",
    );
    // Corrupt the only member the pack run has to download so the run fails and rolls back.
    fs::write(&failing_artifact, b"corrupted").expect("corrupt the failing member artifact");

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("a pack member failure is reported inside the pack outcome");
    assert!(
        matches!(
            &installed.outcome,
            InstallOutcome::PackInstalled {
                members,
                skipped,
                failed: Some(failure),
            } if members.is_empty()
                && skipped == &vec![SKIPPED_MEMBER_ID.to_owned()]
                && failure.plugin_id == FAILING_MEMBER_ID
                && failure.rollback_failures.is_empty()
        ),
        "the pack run fails on the damaged member and skips the pre-installed one: {:?}",
        installed.outcome
    );
    assert_eq!(
        installed.workflows,
        Vec::new(),
        "a failed pack run performs no in-cycle document retry for its skipped members"
    );
    assert_eq!(
        listed_workflow_names(&pool),
        Vec::<String>::new(),
        "the skipped member's unrecorded document stays unimported"
    );
}

/// A genuine IO failure while re-reading a skipped member's document keeps the same boundary as a
/// newly installed member: the pack response is an internal error rather than a per-document
/// failure, and the retry succeeds once the read works again.
#[tokio::test]
async fn pack_reinstall_propagates_a_real_io_error_from_a_skipped_member_document() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.wf-legacy";
    const MEMBER_ID: &str = "official/ora-space.wf-legacy";
    const PACK: &str = "ora-space.workflow-pack";
    const PACK_ID: &str = "official/ora-space.workflow-pack";

    let legacy_document = WORKFLOW_DOCUMENT.replace("导入流程", "遗留流程");
    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[("1.0.0.json", legacy_document.as_str())],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect("pre-install the skipped member");
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: listed.workflows[0].id.clone(),
        })
        .expect("delete the skipped member's workflow");
    forget_workflow_document_record(data_dir.path(), MEMBER_ID, "assets/workflows/1.0.0.json");

    let document = installed_workflow_document(data_dir.path(), MEMBER, "0.1.0", "1.0.0.json");
    // Discovery only lists regular files, so a real read failure is injected by the OS: an
    // exclusive Windows handle denies the subsequent open, and Unix mode 0 denies the read.
    #[cfg(windows)]
    let document_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&document)
            .expect("hold the skipped member document exclusively")
    };
    #[cfg(unix)]
    let document_guard = {
        let mode = fs::metadata(&document)
            .expect("document metadata")
            .permissions()
            .mode();
        fs::set_permissions(&document, fs::Permissions::from_mode(0o000))
            .expect("make the skipped member document unreadable");
        // Root or a user with permission-bypass capabilities can still read a 0o000 file, so only
        // assert when the OS actually denies the read.
        if fs::read(&document).is_ok() {
            fs::set_permissions(&document, fs::Permissions::from_mode(mode))
                .expect("restore the document's read permission");
            return;
        }
        mode
    };

    let result = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await;

    #[cfg(windows)]
    drop(document_guard);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&document, fs::Permissions::from_mode(document_guard))
            .expect("restore the document's read permission");
    }

    let error =
        result.expect_err("a real IO error on a skipped member document fails the pack response");
    assert_eq!(error.classification(), ErrorClassification::Internal);
    assert_eq!(
        error.to_string(),
        "failed to read an installed workflow document"
    );
    assert_eq!(listed_workflow_names(&pool), Vec::<String>::new());

    let retried = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("reinstall the pack once the document reads again");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { plugin_id, name, .. }]
                if plugin_id == MEMBER_ID && name == "遗留流程"
        ),
        "the skipped member's unrecorded document imports once the IO error is fixed: {:?}",
        retried.workflows
    );
}

/// Local `.orax` workflow copies live in the reserved `local` namespace and stay outside a pack's
/// skipped-member document retry.
#[tokio::test]
async fn pack_reinstall_leaves_local_orax_workflow_copies_untouched() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const MEMBER: &str = "ora-space.wf-market";
    const MEMBER_ID: &str = "official/ora-space.wf-market";
    const PACK: &str = "ora-space.workflow-pack";
    const PACK_ID: &str = "official/ora-space.workflow-pack";

    let market_document = WORKFLOW_DOCUMENT.replace("导入流程", "市场流程");
    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        MEMBER,
        "0.1.0",
        &[("1.0.0.json", market_document.as_str())],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
            (PACK, pack_listing(PACK, &member_table(MEMBER))),
        ],
    );
    host.use_local_marketplace_release(MEMBER_ID, artifact);

    let local_archive = data_dir.path().join("local-wf.orax");
    let local_document = WORKFLOW_DOCUMENT.replace("导入流程", "本地流程");
    write_workflow_orax(
        &local_archive,
        "ora.local-only",
        &[("2.0.0.json", local_document.as_str())],
    );
    let imported = plugins
        .import(ImportPluginRequest {
            path: local_archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("import the local workflow package");
    assert_eq!(imported.plugin_id, "local/ora.local-only");
    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let local_copy = listed
        .workflows
        .iter()
        .find(|workflow| workflow.name == "本地流程")
        .expect("local import creates the local workflow copy");
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: local_copy.id.clone(),
        })
        .expect("delete the local copy");

    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: MEMBER_ID.to_owned(),
        })
        .await
        .expect("pre-install the skipped member");
    let listed = workflows
        .list(ora_contracts::ListWorkflowsRequest {})
        .expect("list workflows");
    let market_copy = listed
        .workflows
        .iter()
        .find(|workflow| workflow.name == "市场流程")
        .expect("member install creates its workflow copy");
    assert_eq!(market_copy.source_plugin_id.as_deref(), Some(MEMBER_ID));
    workflows
        .delete(ora_contracts::DeleteWorkflowRequest {
            workflow_id: market_copy.id.clone(),
        })
        .expect("delete the marketplace copy");
    forget_workflow_document_record(data_dir.path(), MEMBER_ID, "assets/workflows/1.0.0.json");

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.to_owned(),
        })
        .await
        .expect("reinstall the pack");
    assert!(
        matches!(
            installed.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { plugin_id, name, .. }]
                if plugin_id == MEMBER_ID && name == "市场流程"
        ),
        "only the skipped marketplace member is retried: {:?}",
        installed.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["市场流程".to_string()],
        "the deleted local `.orax` copy is not touched or revived"
    );
}

/// An ASCII case-only variant is treated as a name conflict, reports the surviving blocking
/// workflow's name, and becomes importable on card retry once that name is freed.
#[tokio::test]
async fn ascii_case_variant_name_reports_the_blocking_workflow_name_and_recovers() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data dir");
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";

    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
    let mine = workflows
        .create(ora_contracts::CreateWorkflowRequest {
            name: "Release Flow".to_owned(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create the user's workflow");

    let lower_document = WORKFLOW_DOCUMENT.replace("导入流程", "release flow");
    let (artifact, sha) = build_workflow_artifact(
        data_dir.path(),
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", lower_document.as_str())],
    );
    stage_marketplace_checkout(
        data_dir.path(),
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, artifact);

    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .await
        .expect("install the workflow package");
    assert_eq!(
        installed.workflows,
        vec![MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: PLUGIN_ID.to_owned(),
            source_file: "assets/workflows/1.0.0.json".to_owned(),
            name: "Release Flow".to_owned(),
            known_conflict: false,
        }]
    );

    workflows
        .update(ora_contracts::UpdateWorkflowRequest {
            workflow_id: mine.workflow.id,
            name: "Other Flow".to_owned(),
        })
        .expect("rename the blocking workflow");
    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.to_owned(),
        })
        .expect("retry after freeing the name");
    assert!(
        matches!(
            retried.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { name, .. }] if name == "release flow"
        ),
        "the retry imports the document once the case-colliding name is free: {:?}",
        retried.workflows
    );
    assert_eq!(
        listed_workflow_names(&pool),
        vec!["Other Flow".to_string(), "release flow".to_string()]
    );
}

/// One tracing event captured with its level and rendered field map.
#[derive(Clone, Debug)]
struct CapturedEvent {
    level: tracing::Level,
    fields: BTreeMap<String, String>,
}

impl CapturedEvent {
    /// Returns one field's rendered value.
    fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// Returns the event's message field.
    fn message(&self) -> &str {
        self.field("message").unwrap_or_default()
    }

    /// Renders every field as one searchable line, for asserting forbidden values never appear.
    fn rendered(&self) -> String {
        self.fields
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Captures the level and fields of every event emitted into the scoped TRACE subscriber.
#[derive(Clone, Debug, Default)]
struct LogRecorder {
    events: Arc<Mutex<Vec<CapturedEvent>>>,
}

impl LogRecorder {
    /// Builds a layer writing into this recorder's shared event list.
    fn layer(&self) -> LogRecorderLayer {
        LogRecorderLayer {
            events: self.events.clone(),
        }
    }

    /// Drops everything captured so far, so one operation's events can be asserted alone.
    fn clear(&self) {
        self.events.lock().expect("recorded event lock").clear();
    }

    /// Returns the workflow document import result and summary events captured so far.
    fn workflow_import_events(&self) -> Vec<CapturedEvent> {
        self.events
            .lock()
            .expect("recorded event lock")
            .iter()
            .filter(|event| {
                matches!(
                    event.message(),
                    "workflow document import result" | "workflow document import summary"
                )
            })
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug)]
struct LogRecorderLayer {
    events: Arc<Mutex<Vec<CapturedEvent>>>,
}

impl<S> tracing_subscriber::layer::Layer<S> for LogRecorderLayer
where
    S: tracing::Subscriber,
{
    /// Records one event's level and complete rendered field map.
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = FieldVisitor {
            fields: BTreeMap::new(),
        };
        event.record(&mut visitor);
        self.events
            .lock()
            .expect("recorded event lock")
            .push(CapturedEvent {
                level: *event.metadata().level(),
                fields: visitor.fields,
            });
    }
}

/// Renders every field of one event as text keyed by field name.
struct FieldVisitor {
    fields: BTreeMap<String, String>,
}

impl FieldVisitor {
    /// Stores one field's rendered value.
    fn record(&mut self, field: &tracing::field::Field, value: String) {
        self.fields.insert(field.name().to_string(), value);
    }
}

impl tracing::field::Visit for FieldVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.record(field, value.to_string());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.record(field, format!("{value:?}"));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.record(field, value.to_string());
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.record(field, value.to_string());
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.record(field, value.to_string());
    }
}

/// Splits captured events into per-document result lines and operation summary lines.
fn partition_workflow_events(
    events: &[CapturedEvent],
) -> (Vec<&CapturedEvent>, Vec<&CapturedEvent>) {
    events
        .iter()
        .partition(|event| event.message() == "workflow document import result")
}

/// Local `.orax` imports log each document's structured outcome and one summary, while the
/// workflow document body never enters host logs.
#[test]
fn local_import_logs_document_outcomes_without_the_document_body() {
    const SENSITIVE_DOCUMENT: &str = r#"{"name":"正文不应入日志","version":"1.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"机密正文"}}],"edges":[]}"#;
    let recorder = LogRecorder::default();
    let workflow_id = with_recorded_trace_logging(recorder.layer(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let api = test_plugin_api(data_dir.path(), &pool);
                let archive = data_dir.path().join("workflows.orax");
                write_workflow_orax(
                    &archive,
                    "ora.workflows",
                    &[
                        ("1.0.0.json", SENSITIVE_DOCUMENT),
                        ("2.0.0.json", "{ not json"),
                    ],
                );
                let response = api
                    .import(ImportPluginRequest {
                        path: archive.to_string_lossy().into_owned(),
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .expect("import workflow package");
                let ImportedWorkflowOutcome::Imported { workflow_id, .. } = &response.workflows[0]
                else {
                    panic!(
                        "expected the valid document to import, got {:?}",
                        response.workflows
                    );
                };
                workflow_id.clone()
            })
    });

    let events = recorder.workflow_import_events();
    let (results, summaries) = partition_workflow_events(&events);
    assert_eq!(results.len(), 2, "{events:?}");
    assert_eq!(results[0].level, tracing::Level::INFO, "{events:?}");
    assert_eq!(results[0].field("operation"), Some("import"));
    assert_eq!(results[0].field("plugin_id"), Some("local/ora.workflows"));
    assert_eq!(
        results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(results[0].field("outcome"), Some("imported"));
    assert_eq!(results[0].field("workflow_id"), Some(workflow_id.as_str()));
    assert_eq!(results[1].level, tracing::Level::WARN, "{events:?}");
    assert_eq!(results[1].field("operation"), Some("import"));
    assert_eq!(results[1].field("plugin_id"), Some("local/ora.workflows"));
    assert_eq!(
        results[1].field("source_file"),
        Some("assets/workflows/2.0.0.json")
    );
    assert_eq!(results[1].field("outcome"), Some("failed"));
    assert!(
        results[1]
            .field("reason")
            .expect("failure reason")
            .contains("not valid JSON"),
        "{events:?}"
    );

    assert_eq!(summaries.len(), 1, "{events:?}");
    let summary = summaries[0];
    assert_eq!(summary.level, tracing::Level::WARN, "{events:?}");
    assert_eq!(summary.field("operation"), Some("import"));
    assert_eq!(summary.field("plugin_id"), Some("local/ora.workflows"));
    assert_eq!(summary.field("documents"), Some("2"));
    assert_eq!(summary.field("imported"), Some("1"));
    assert_eq!(summary.field("skipped_processed"), Some("0"));
    assert_eq!(summary.field("failed"), Some("1"));

    let rendered = events
        .iter()
        .map(CapturedEvent::rendered)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains("viewport"), "{rendered}");
    assert!(!rendered.contains("\"nodes\""), "{rendered}");
    assert!(!rendered.contains("机密正文"), "{rendered}");
    assert!(!rendered.contains("正文不应入日志"), "{rendered}");
}

/// Failed document reasons keep only their safe category so document content never reaches logs.
#[test]
fn failed_document_logs_never_echo_document_content() {
    const PRIVATE_TITLE: &str = "PRIVATE_TITLE_MARKER";
    const PRIVATE_BODY: &str = "PRIVATE_BODY_MARKER";
    const PRIVATE_JSON_PROMPT: &str = "PRIVATE_MARKER_JSON_PROMPT";
    const PRIVATE_GRAPH_KIND: &str = "PRIVATE_MARKER_GRAPH_KIND";
    const SENSITIVE_WORKFLOW: &str = r#"{"name":"PRIVATE_TITLE_MARKER","version":"1.0.0","viewport":{"x":0,"y":0,"zoom":1},"nodes":[{"id":"start","type":"workflow","position":{"x":0,"y":0},"data":{"kind":"start","title":"PRIVATE_MARKER_JSON_PROMPT","instruction":"PRIVATE_BODY_MARKER"}}],"edges":[]}"#;
    const INVALID_GRAPH: &str = r#"{"name":"坏图","nodes":[{"id":"start","type":"workflow","data":{"kind":"start"}},{"id":"n1","type":"workflow","data":{"kind":"PRIVATE_MARKER_GRAPH_KIND"}}],"edges":[{"source":"start","target":"n1"}]}"#;
    let double_encoded =
        serde_json::to_string(SENSITIVE_WORKFLOW).expect("double encode the document");
    let recorder = LogRecorder::default();
    with_recorded_trace_logging(recorder.layer(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let api = test_plugin_api(data_dir.path(), &pool);
                let archive = data_dir.path().join("workflows.orax");
                write_workflow_orax(
                    &archive,
                    "ora.workflows",
                    &[
                        ("1.0.0.json", SENSITIVE_WORKFLOW),
                        ("2.0.0.json", double_encoded.as_str()),
                        ("3.0.0.json", INVALID_GRAPH),
                        ("4.0.0.json", SENSITIVE_WORKFLOW),
                    ],
                );
                let response = api
                    .import(ImportPluginRequest {
                        path: archive.to_string_lossy().into_owned(),
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .expect("import workflow package");
                assert_eq!(response.workflows.len(), 4, "{:?}", response.workflows);
                let raw_reason = |index: usize| match &response.workflows[index] {
                    ImportedWorkflowOutcome::Failed { reason, .. } => reason.as_str(),
                    other => panic!("expected failure at {index}, got {other:?}"),
                };
                // Each failure really carries document-derived content before logging filters it.
                assert!(
                    raw_reason(1).contains(PRIVATE_JSON_PROMPT),
                    "{}",
                    raw_reason(1)
                );
                assert!(
                    raw_reason(2).contains(PRIVATE_GRAPH_KIND),
                    "{}",
                    raw_reason(2)
                );
                assert!(raw_reason(3).contains(PRIVATE_TITLE), "{}", raw_reason(3));
            })
    });

    let events = recorder.workflow_import_events();
    let (results, summaries) = partition_workflow_events(&events);
    assert_eq!(results.len(), 4, "{events:?}");
    assert_eq!(results[0].level, tracing::Level::INFO, "{events:?}");
    assert_eq!(results[0].field("outcome"), Some("imported"));
    let expected_reasons = [
        "document is not valid JSON",
        "document is not an executable workflow graph",
        "workflow name already exists",
    ];
    for (index, expected) in expected_reasons.into_iter().enumerate() {
        let failed = results[index + 1];
        assert_eq!(failed.level, tracing::Level::WARN, "{events:?}");
        assert_eq!(failed.field("outcome"), Some("failed"));
        assert_eq!(failed.field("reason"), Some(expected), "{events:?}");
    }
    assert_eq!(summaries.len(), 1, "{events:?}");
    assert_eq!(summaries[0].level, tracing::Level::WARN, "{events:?}");
    assert_eq!(summaries[0].field("documents"), Some("4"));
    assert_eq!(summaries[0].field("failed"), Some("3"));

    let rendered = events
        .iter()
        .map(CapturedEvent::rendered)
        .collect::<Vec<_>>()
        .join("\n");
    for marker in [
        PRIVATE_TITLE,
        PRIVATE_BODY,
        PRIVATE_JSON_PROMPT,
        PRIVATE_GRAPH_KIND,
        "viewport",
        "\"nodes\"",
    ] {
        assert!(!rendered.contains(marker), "{marker} leaked: {rendered}");
    }
}

/// Marketplace install, card retry, and upgrade each log every document outcome plus one summary.
#[test]
fn marketplace_install_retry_and_update_log_document_outcomes_and_summaries() {
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";
    let recorder = LogRecorder::default();
    let (workflow_id, install_events, retry_events, update_events) =
        with_recorded_trace_logging(recorder.layer(), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let data_dir = TempDir::new().expect("data dir");
                    let pool = test_pool(data_dir.path());
                    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);

                    let (artifact, sha) = build_workflow_artifact(
                        data_dir.path(),
                        IDENTIFIER,
                        "0.1.0",
                        &[
                            ("1.0.0.json", WORKFLOW_DOCUMENT),
                            ("2.0.0.json", "{ not json"),
                        ],
                    );
                    stage_marketplace_checkout(
                        data_dir.path(),
                        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
                    );
                    host.use_local_marketplace_release(PLUGIN_ID, artifact);
                    let installed = plugins
                        .install(InstallPluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .await
                        .expect("install the workflow package");
                    let workflow_id = match &installed.workflows[0] {
                        MarketplaceWorkflowOutcome::Imported { workflow_id, .. } => {
                            workflow_id.clone()
                        }
                        other => {
                            panic!("expected the valid document to import, got {other:?}")
                        }
                    };
                    let install_events = recorder.workflow_import_events();
                    recorder.clear();

                    let broken = installed_workflow_document(
                        data_dir.path(),
                        IDENTIFIER,
                        "0.1.0",
                        "2.0.0.json",
                    );
                    fs::write(&broken, SECOND_WORKFLOW_DOCUMENT).expect("repair the document");
                    let retried = plugins
                        .retry_workflow_import(RetryWorkflowImportRequest {
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .expect("retry the document import");
                    assert!(
                        matches!(
                            retried.workflows.as_slice(),
                            [
                                MarketplaceWorkflowOutcome::SkippedProcessed { .. },
                                MarketplaceWorkflowOutcome::Imported { .. }
                            ]
                        ),
                        "the retry skips the imported path and imports the repaired one: {:?}",
                        retried.workflows
                    );
                    let retry_events = recorder.workflow_import_events();
                    recorder.clear();

                    let changed_first_document =
                        WORKFLOW_DOCUMENT.replace("\"zoom\":1", "\"zoom\":2");
                    let (v2, sha_v2) = build_workflow_artifact(
                        data_dir.path(),
                        IDENTIFIER,
                        "0.2.0",
                        &[
                            ("1.0.0.json", changed_first_document.as_str()),
                            ("2.0.0.json", SECOND_WORKFLOW_DOCUMENT),
                        ],
                    );
                    publish_listing(
                        data_dir.path(),
                        IDENTIFIER,
                        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
                        "publish workflow package 0.2.0",
                    );
                    plugins
                        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
                        .expect("sync marketplace");
                    host.use_local_marketplace_release(PLUGIN_ID, v2);
                    let updated = plugins
                        .update(UpdatePluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .await
                        .expect("update the workflow package");
                    assert!(
                        updated.workflows.iter().all(|outcome| matches!(
                            outcome,
                            MarketplaceWorkflowOutcome::SkippedProcessed { .. }
                        )),
                        "the upgrade keeps both already imported paths: {:?}",
                        updated.workflows
                    );
                    let update_events = recorder.workflow_import_events();
                    (workflow_id, install_events, retry_events, update_events)
                })
        });

    let (install_results, install_summaries) = partition_workflow_events(&install_events);
    assert_eq!(install_results.len(), 2, "{install_events:?}");
    assert_eq!(install_results[0].level, tracing::Level::INFO);
    assert_eq!(install_results[0].field("operation"), Some("install"));
    assert_eq!(install_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        install_results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(install_results[0].field("outcome"), Some("imported"));
    assert_eq!(
        install_results[0].field("workflow_id"),
        Some(workflow_id.as_str())
    );
    assert_eq!(install_results[1].level, tracing::Level::WARN);
    assert_eq!(install_results[1].field("operation"), Some("install"));
    assert_eq!(install_results[1].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        install_results[1].field("source_file"),
        Some("assets/workflows/2.0.0.json")
    );
    assert_eq!(install_results[1].field("outcome"), Some("failed"));
    assert!(
        install_results[1]
            .field("reason")
            .expect("failure reason")
            .contains("not valid JSON"),
        "{install_events:?}"
    );
    assert_eq!(install_summaries.len(), 1, "{install_events:?}");
    assert_eq!(install_summaries[0].level, tracing::Level::WARN);
    assert_eq!(install_summaries[0].field("operation"), Some("install"));
    assert_eq!(install_summaries[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(install_summaries[0].field("documents"), Some("2"));
    assert_eq!(install_summaries[0].field("imported"), Some("1"));
    assert_eq!(install_summaries[0].field("failed"), Some("1"));

    let (retry_results, retry_summaries) = partition_workflow_events(&retry_events);
    assert_eq!(retry_results.len(), 2, "{retry_events:?}");
    assert_eq!(retry_results[0].level, tracing::Level::INFO);
    assert_eq!(retry_results[0].field("operation"), Some("retry"));
    assert_eq!(retry_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        retry_results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(retry_results[0].field("outcome"), Some("skipped_processed"));
    assert_eq!(retry_results[1].level, tracing::Level::INFO);
    assert_eq!(retry_results[1].field("operation"), Some("retry"));
    assert_eq!(
        retry_results[1].field("source_file"),
        Some("assets/workflows/2.0.0.json")
    );
    assert_eq!(retry_results[1].field("outcome"), Some("imported"));
    assert!(retry_results[1].field("workflow_id").is_some());
    assert_eq!(retry_summaries.len(), 1, "{retry_events:?}");
    assert_eq!(retry_summaries[0].level, tracing::Level::INFO);
    assert_eq!(retry_summaries[0].field("operation"), Some("retry"));
    assert_eq!(retry_summaries[0].field("documents"), Some("2"));
    assert_eq!(retry_summaries[0].field("imported"), Some("1"));
    assert_eq!(retry_summaries[0].field("skipped_processed"), Some("1"));
    assert_eq!(retry_summaries[0].field("failed"), Some("0"));

    let (update_results, update_summaries) = partition_workflow_events(&update_events);
    assert_eq!(update_results.len(), 2, "{update_events:?}");
    for result in &update_results {
        assert_eq!(result.level, tracing::Level::INFO);
        assert_eq!(result.field("operation"), Some("update"));
        assert_eq!(result.field("plugin_id"), Some(PLUGIN_ID));
        assert_eq!(result.field("outcome"), Some("skipped_processed"));
    }
    assert_eq!(update_summaries.len(), 1, "{update_events:?}");
    assert_eq!(update_summaries[0].level, tracing::Level::INFO);
    assert_eq!(update_summaries[0].field("operation"), Some("update"));
    assert_eq!(update_summaries[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(update_summaries[0].field("documents"), Some("2"));
    assert_eq!(update_summaries[0].field("imported"), Some("0"));
    assert_eq!(update_summaries[0].field("skipped_processed"), Some("2"));
    assert_eq!(update_summaries[0].field("failed"), Some("0"));

    let rendered = install_events
        .iter()
        .chain(&retry_events)
        .chain(&update_events)
        .map(CapturedEvent::rendered)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains("viewport"), "{rendered}");
    assert!(!rendered.contains("\"nodes\""), "{rendered}");
}

/// A first conflict is warned about, an update's already-known conflict is neutral info, and an
/// explicit install or retry warns about any conflict even when the record already carried it.
#[test]
fn marketplace_conflict_logs_update_known_conflict_as_info_and_explicit_conflicts_as_warnings() {
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";
    let recorder = LogRecorder::default();
    let (install_events, update_events, retry_events, reinstall_events) =
        with_recorded_trace_logging(recorder.layer(), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let data_dir = TempDir::new().expect("data dir");
                    let pool = test_pool(data_dir.path());
                    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);

                    // The user already has a workflow of that name; the package must report a
                    // conflict.
                    crate::workflow::WorkflowApi::new(pool.clone(), SystemClock)
                        .create(ora_contracts::CreateWorkflowRequest {
                            name: "导入流程".to_owned(),
                            graph: None,
                            source_workflow_id: None,
                        })
                        .expect("create the user's workflow");

                    let (v1, sha_v1) = build_workflow_artifact(
                        data_dir.path(),
                        IDENTIFIER,
                        "0.1.0",
                        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
                    );
                    stage_marketplace_checkout(
                        data_dir.path(),
                        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
                    );
                    host.use_local_marketplace_release(PLUGIN_ID, v1);
                    let installed = plugins
                        .install(InstallPluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .await
                        .expect("install the workflow package");
                    assert!(
                        matches!(
                            installed.workflows.as_slice(),
                            [MarketplaceWorkflowOutcome::SkippedConflict {
                                known_conflict: false,
                                ..
                            }]
                        ),
                        "the first conflict is reported as new: {:?}",
                        installed.workflows
                    );
                    let install_events = recorder.workflow_import_events();
                    recorder.clear();

                    let (v2, sha_v2) = build_workflow_artifact(
                        data_dir.path(),
                        IDENTIFIER,
                        "0.2.0",
                        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
                    );
                    publish_listing(
                        data_dir.path(),
                        IDENTIFIER,
                        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
                        "publish workflow package 0.2.0",
                    );
                    plugins
                        .sync_available(ora_contracts::SyncAvailablePluginsRequest {})
                        .expect("sync marketplace");
                    host.use_local_marketplace_release(PLUGIN_ID, v2);
                    let updated = plugins
                        .update(UpdatePluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .await
                        .expect("update the workflow package");
                    assert!(
                        matches!(
                            updated.workflows.as_slice(),
                            [MarketplaceWorkflowOutcome::SkippedConflict {
                                known_conflict: true,
                                ..
                            }]
                        ),
                        "the upgrade reports the conflict as known: {:?}",
                        updated.workflows
                    );
                    let update_events = recorder.workflow_import_events();
                    recorder.clear();

                    // The explicit card retry still reports the name conflict as a known conflict,
                    // and it must stay a warning because the retry did not import the document.
                    let retried = plugins
                        .retry_workflow_import(RetryWorkflowImportRequest {
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .expect("retry the document import");
                    assert!(
                        matches!(
                            retried.workflows.as_slice(),
                            [MarketplaceWorkflowOutcome::SkippedConflict {
                                known_conflict: true,
                                ..
                            }]
                        ),
                        "the retry reports the conflict as known: {:?}",
                        retried.workflows
                    );
                    let retry_events = recorder.workflow_import_events();
                    recorder.clear();

                    // A reinstall is another explicit install of the same conflict record.
                    plugins
                        .uninstall(UninstallPluginRequest {
                            plugin_id: PLUGIN_ID.to_owned(),
                            data_disposition: PluginDataDisposition::Retain,
                            hook_execution_acknowledged: false,
                        })
                        .await
                        .expect("uninstall the workflow package");
                    let reinstalled = plugins
                        .install(InstallPluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PLUGIN_ID.to_owned(),
                        })
                        .await
                        .expect("reinstall the workflow package");
                    assert!(
                        matches!(
                            reinstalled.workflows.as_slice(),
                            [MarketplaceWorkflowOutcome::SkippedConflict {
                                known_conflict: true,
                                ..
                            }]
                        ),
                        "the reinstall still reports the conflict as known: {:?}",
                        reinstalled.workflows
                    );
                    let reinstall_events = recorder.workflow_import_events();
                    (
                        install_events,
                        update_events,
                        retry_events,
                        reinstall_events,
                    )
                })
        });

    let (install_results, install_summaries) = partition_workflow_events(&install_events);
    assert_eq!(install_results.len(), 1, "{install_events:?}");
    assert_eq!(install_results[0].level, tracing::Level::WARN);
    assert_eq!(install_results[0].field("operation"), Some("install"));
    assert_eq!(install_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        install_results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(
        install_results[0].field("outcome"),
        Some("skipped_conflict")
    );
    assert_eq!(install_results[0].field("known_conflict"), Some("false"));
    assert_eq!(install_summaries.len(), 1, "{install_events:?}");
    assert_eq!(install_summaries[0].level, tracing::Level::WARN);
    assert_eq!(install_summaries[0].field("operation"), Some("install"));
    assert_eq!(install_summaries[0].field("skipped_conflict"), Some("1"));
    assert_eq!(install_summaries[0].field("new_conflicts"), Some("1"));
    assert_eq!(install_summaries[0].field("failed"), Some("0"));

    let (update_results, update_summaries) = partition_workflow_events(&update_events);
    assert_eq!(update_results.len(), 1, "{update_events:?}");
    assert_eq!(update_results[0].level, tracing::Level::INFO);
    assert_eq!(update_results[0].field("operation"), Some("update"));
    assert_eq!(update_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(update_results[0].field("outcome"), Some("skipped_conflict"));
    assert_eq!(update_results[0].field("known_conflict"), Some("true"));
    assert_eq!(update_summaries.len(), 1, "{update_events:?}");
    assert_eq!(update_summaries[0].level, tracing::Level::INFO);
    assert_eq!(update_summaries[0].field("operation"), Some("update"));
    assert_eq!(update_summaries[0].field("skipped_conflict"), Some("1"));
    assert_eq!(update_summaries[0].field("new_conflicts"), Some("0"));
    assert_eq!(update_summaries[0].field("failed"), Some("0"));

    let (retry_results, retry_summaries) = partition_workflow_events(&retry_events);
    assert_eq!(retry_results.len(), 1, "{retry_events:?}");
    assert_eq!(retry_results[0].level, tracing::Level::WARN);
    assert_eq!(retry_results[0].field("operation"), Some("retry"));
    assert_eq!(retry_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(retry_results[0].field("outcome"), Some("skipped_conflict"));
    assert_eq!(retry_results[0].field("known_conflict"), Some("true"));
    assert_eq!(retry_summaries.len(), 1, "{retry_events:?}");
    assert_eq!(retry_summaries[0].level, tracing::Level::WARN);
    assert_eq!(retry_summaries[0].field("operation"), Some("retry"));
    assert_eq!(retry_summaries[0].field("skipped_conflict"), Some("1"));
    assert_eq!(retry_summaries[0].field("new_conflicts"), Some("0"));
    assert_eq!(retry_summaries[0].field("failed"), Some("0"));

    let (reinstall_results, reinstall_summaries) = partition_workflow_events(&reinstall_events);
    assert_eq!(reinstall_results.len(), 1, "{reinstall_events:?}");
    assert_eq!(reinstall_results[0].level, tracing::Level::WARN);
    assert_eq!(reinstall_results[0].field("operation"), Some("install"));
    assert_eq!(reinstall_results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        reinstall_results[0].field("outcome"),
        Some("skipped_conflict")
    );
    assert_eq!(reinstall_results[0].field("known_conflict"), Some("true"));
    assert_eq!(reinstall_summaries.len(), 1, "{reinstall_events:?}");
    assert_eq!(reinstall_summaries[0].level, tracing::Level::WARN);
    assert_eq!(reinstall_summaries[0].field("operation"), Some("install"));
    assert_eq!(reinstall_summaries[0].field("skipped_conflict"), Some("1"));
    assert_eq!(reinstall_summaries[0].field("new_conflicts"), Some("0"));
    assert_eq!(reinstall_summaries[0].field("failed"), Some("0"));
}

/// A copy the user deleted is logged as a neutral skipped outcome with its summary count.
#[test]
fn marketplace_skipped_deleted_copy_logs_neutral_outcome_and_summary() {
    const IDENTIFIER: &str = "ora-space.cdase-workflow";
    const PLUGIN_ID: &str = "official/ora-space.cdase-workflow";
    let recorder = LogRecorder::default();
    let retry_events = with_recorded_trace_logging(recorder.layer(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);

                let (artifact, sha) = build_workflow_artifact(
                    data_dir.path(),
                    IDENTIFIER,
                    "0.1.0",
                    &[("1.0.0.json", WORKFLOW_DOCUMENT)],
                );
                stage_marketplace_checkout(
                    data_dir.path(),
                    &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha))],
                );
                host.use_local_marketplace_release(PLUGIN_ID, artifact);
                plugins
                    .install(InstallPluginRequest {
                        hook_execution_acknowledged: false,
                        plugin_id: PLUGIN_ID.to_owned(),
                    })
                    .await
                    .expect("install the workflow package");

                let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
                let listed = workflows
                    .list(ora_contracts::ListWorkflowsRequest {})
                    .expect("list workflows");
                workflows
                    .delete(ora_contracts::DeleteWorkflowRequest {
                        workflow_id: listed.workflows[0].id.clone(),
                    })
                    .expect("the user deletes the imported workflow");
                recorder.clear();

                let retried = plugins
                    .retry_workflow_import(RetryWorkflowImportRequest {
                        plugin_id: PLUGIN_ID.to_owned(),
                    })
                    .expect("retry the document import");
                assert_eq!(
                    retried.workflows,
                    vec![MarketplaceWorkflowOutcome::SkippedDeletedCopy {
                        plugin_id: PLUGIN_ID.to_owned(),
                        source_file: "assets/workflows/1.0.0.json".to_owned(),
                    }],
                    "the retry keeps the deletion and reports it as such"
                );
                recorder.workflow_import_events()
            })
    });

    let (results, summaries) = partition_workflow_events(&retry_events);
    assert_eq!(results.len(), 1, "{retry_events:?}");
    assert_eq!(results[0].level, tracing::Level::INFO);
    assert_eq!(results[0].field("operation"), Some("retry"));
    assert_eq!(results[0].field("plugin_id"), Some(PLUGIN_ID));
    assert_eq!(
        results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(results[0].field("outcome"), Some("skipped_deleted_copy"));
    assert_eq!(results[0].field("workflow_id"), None);
    assert_eq!(summaries.len(), 1, "{retry_events:?}");
    assert_eq!(summaries[0].level, tracing::Level::INFO);
    assert_eq!(summaries[0].field("operation"), Some("retry"));
    assert_eq!(summaries[0].field("documents"), Some("1"));
    assert_eq!(summaries[0].field("imported"), Some("0"));
    assert_eq!(summaries[0].field("skipped_processed"), Some("0"));
    assert_eq!(summaries[0].field("skipped_deleted_copy"), Some("1"));
    assert_eq!(summaries[0].field("skipped_conflict"), Some("0"));
    assert_eq!(summaries[0].field("failed"), Some("0"));

    let rendered = retry_events
        .iter()
        .map(CapturedEvent::rendered)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains("viewport"), "{rendered}");
    assert!(!rendered.contains("\"nodes\""), "{rendered}");
}

/// A pack install logs each member document under the member id and the summary under the pack.
#[test]
fn pack_install_logs_workflow_documents_attributed_to_the_member_under_the_pack_summary() {
    const MEMBER: &str = "ora-space.cdase-workflow";
    const MEMBER_ID: &str = "official/ora-space.cdase-workflow";
    const PACK: &str = "ora-space.cdase-pack";
    const PACK_ID: &str = "official/ora-space.cdase-pack";
    let recorder = LogRecorder::default();
    let workflow_id = with_recorded_trace_logging(recorder.layer(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                let data_dir = TempDir::new().expect("data dir");
                let pool = test_pool(data_dir.path());
                let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);

                let (artifact, sha) = build_workflow_artifact(
                    data_dir.path(),
                    MEMBER,
                    "0.1.0",
                    &[("1.0.0.json", WORKFLOW_DOCUMENT)],
                );
                stage_marketplace_checkout(
                    data_dir.path(),
                    &[
                        (MEMBER, workflow_listing(MEMBER, "0.1.0", &sha)),
                        (PACK, pack_listing(PACK, &member_table(MEMBER))),
                    ],
                );
                host.use_local_marketplace_release(MEMBER_ID, artifact);
                let installed = plugins
                    .install(InstallPluginRequest {
                        hook_execution_acknowledged: false,
                        plugin_id: PACK_ID.to_owned(),
                    })
                    .await
                    .expect("install the pack");
                match &installed.workflows[0] {
                    MarketplaceWorkflowOutcome::Imported { workflow_id, .. } => workflow_id.clone(),
                    other => panic!("expected the member document to import, got {other:?}"),
                }
            })
    });

    let events = recorder.workflow_import_events();
    let (results, summaries) = partition_workflow_events(&events);
    assert_eq!(results.len(), 1, "{events:?}");
    assert_eq!(results[0].level, tracing::Level::INFO);
    assert_eq!(results[0].field("operation"), Some("install"));
    assert_eq!(results[0].field("plugin_id"), Some(MEMBER_ID));
    assert_eq!(
        results[0].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(results[0].field("outcome"), Some("imported"));
    assert_eq!(results[0].field("workflow_id"), Some(workflow_id.as_str()));
    assert_eq!(summaries.len(), 1, "{events:?}");
    assert_eq!(summaries[0].level, tracing::Level::INFO);
    assert_eq!(summaries[0].field("operation"), Some("install"));
    assert_eq!(summaries[0].field("plugin_id"), Some(PACK_ID));
    assert_eq!(summaries[0].field("documents"), Some("1"));
    assert_eq!(summaries[0].field("imported"), Some("1"));
    assert_eq!(summaries[0].field("failed"), Some("0"));
}

/// A pack install logs a skipped member's in-cycle retry outcome together with the newly
/// installed member's outcome under the same install operation and summary.
#[test]
fn pack_install_logs_skipped_member_retry_outcomes_in_the_install_log() {
    const MEMBER_SKIPPED: &str = "ora-space.cdase-skipped";
    const MEMBER_SKIPPED_ID: &str = "official/ora-space.cdase-skipped";
    const MEMBER_NEW: &str = "ora-space.cdase-new";
    const MEMBER_NEW_ID: &str = "official/ora-space.cdase-new";
    const PACK: &str = "ora-space.cdase-pack";
    const PACK_ID: &str = "official/ora-space.cdase-pack";
    let recorder = LogRecorder::default();
    let (new_workflow_id, skipped_workflow_id) =
        with_recorded_trace_logging(recorder.layer(), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let data_dir = TempDir::new().expect("data dir");
                    let pool = test_pool(data_dir.path());
                    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);

                    let skipped_document = WORKFLOW_DOCUMENT.replace("导入流程", "遗留流程");
                    let (skipped_artifact, skipped_sha) = build_workflow_artifact(
                        data_dir.path(),
                        MEMBER_SKIPPED,
                        "0.1.0",
                        &[("1.0.0.json", skipped_document.as_str())],
                    );
                    let (new_artifact, new_sha) = build_workflow_artifact(
                        data_dir.path(),
                        MEMBER_NEW,
                        "0.1.0",
                        &[("2.0.0.json", SECOND_WORKFLOW_DOCUMENT)],
                    );
                    let members = format!(
                        "{}{}",
                        member_table(MEMBER_SKIPPED),
                        member_table(MEMBER_NEW)
                    );
                    stage_marketplace_checkout(
                        data_dir.path(),
                        &[
                            (
                                MEMBER_SKIPPED,
                                workflow_listing(MEMBER_SKIPPED, "0.1.0", &skipped_sha),
                            ),
                            (MEMBER_NEW, workflow_listing(MEMBER_NEW, "0.1.0", &new_sha)),
                            (PACK, pack_listing(PACK, &members)),
                        ],
                    );
                    host.use_local_marketplace_release(MEMBER_SKIPPED_ID, skipped_artifact);
                    host.use_local_marketplace_release(MEMBER_NEW_ID, new_artifact);

                    // Pre-install one member so the pack run skips it, then drop its copy and
                    // source record so the skipped-member retry imports it again.
                    plugins
                        .install(InstallPluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: MEMBER_SKIPPED_ID.to_owned(),
                        })
                        .await
                        .expect("pre-install the skipped member");
                    let workflows = crate::workflow::WorkflowApi::new(pool.clone(), SystemClock);
                    let listed = workflows
                        .list(ora_contracts::ListWorkflowsRequest {})
                        .expect("list workflows");
                    workflows
                        .delete(ora_contracts::DeleteWorkflowRequest {
                            workflow_id: listed.workflows[0].id.clone(),
                        })
                        .expect("delete the skipped member's copy");
                    forget_workflow_document_record(
                        data_dir.path(),
                        MEMBER_SKIPPED_ID,
                        "assets/workflows/1.0.0.json",
                    );
                    recorder.clear();

                    let installed = plugins
                        .install(InstallPluginRequest {
                            hook_execution_acknowledged: false,
                            plugin_id: PACK_ID.to_owned(),
                        })
                        .await
                        .expect("install the pack");
                    assert_eq!(
                        installed.outcome,
                        InstallOutcome::PackInstalled {
                            members: vec![MEMBER_NEW_ID.to_owned()],
                            skipped: vec![MEMBER_SKIPPED_ID.to_owned()],
                            failed: None,
                        }
                    );
                    match installed.workflows.as_slice() {
                        [
                            MarketplaceWorkflowOutcome::Imported {
                                plugin_id: new_member,
                                workflow_id: new_id,
                                ..
                            },
                            MarketplaceWorkflowOutcome::Imported {
                                plugin_id: skipped_member,
                                workflow_id: skipped_id,
                                ..
                            },
                        ] if new_member == MEMBER_NEW_ID && skipped_member == MEMBER_SKIPPED_ID => {
                            (new_id.clone(), skipped_id.clone())
                        }
                        other => {
                            panic!("expected the new member then the skipped retry: {other:?}")
                        }
                    }
                })
        });

    let events = recorder.workflow_import_events();
    let (results, summaries) = partition_workflow_events(&events);
    assert_eq!(results.len(), 2, "{events:?}");
    assert_eq!(results[0].level, tracing::Level::INFO);
    assert_eq!(results[0].field("operation"), Some("install"));
    assert_eq!(results[0].field("plugin_id"), Some(MEMBER_NEW_ID));
    assert_eq!(
        results[0].field("source_file"),
        Some("assets/workflows/2.0.0.json")
    );
    assert_eq!(results[0].field("outcome"), Some("imported"));
    assert_eq!(
        results[0].field("workflow_id"),
        Some(new_workflow_id.as_str())
    );
    assert_eq!(results[1].level, tracing::Level::INFO);
    assert_eq!(results[1].field("operation"), Some("install"));
    assert_eq!(results[1].field("plugin_id"), Some(MEMBER_SKIPPED_ID));
    assert_eq!(
        results[1].field("source_file"),
        Some("assets/workflows/1.0.0.json")
    );
    assert_eq!(results[1].field("outcome"), Some("imported"));
    assert_eq!(
        results[1].field("workflow_id"),
        Some(skipped_workflow_id.as_str())
    );
    assert_eq!(summaries.len(), 1, "{events:?}");
    assert_eq!(summaries[0].level, tracing::Level::INFO);
    assert_eq!(summaries[0].field("operation"), Some("install"));
    assert_eq!(summaries[0].field("plugin_id"), Some(PACK_ID));
    assert_eq!(summaries[0].field("documents"), Some("2"));
    assert_eq!(summaries[0].field("imported"), Some("2"));
    assert_eq!(summaries[0].field("failed"), Some("0"));
}

/// The first shared removal transfers reclamation rights, and the last pack can remove the member.
#[tokio::test]
async fn pack_uninstall_hands_off_shared_reclamation_to_a_surviving_pack() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().unwrap();
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_and_record_pack(data_dir.path(), &host, &member_table(HIDDEN_MEMBER))
        .await
        .unwrap();
    let member_id = format!("official/{HIDDEN_MEMBER}");
    let other_pack = "official/surviving-pack";
    let journal = SqlitePackInstallationRepository::new(pool);
    journal.upsert_pack(other_pack, SOURCE_URL, 10).unwrap();
    journal
        .upsert_member(
            other_pack,
            &ora_db::PackInstallationMemberRecord {
                member_id: member_id.clone(),
                version_at_install: "1.0.0".into(),
                ownership: ora_db::PackMemberOwnership::PreExisting,
            },
            10,
        )
        .unwrap();

    let plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: PACK_ID.into(),
        })
        .unwrap()
        .plan
        .unwrap();
    assert_eq!(plan.remove, Vec::<String>::new());
    assert_eq!(
        plan.preserve[0].reason,
        ora_contracts::PackUninstallPreservationReason::SharedByOtherPack
    );
    let removed = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(removed.failed, None);
    assert_eq!(
        removed.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member_id.clone(),
            adopted_by_pack_id: Some(other_pack.into()),
        }]
    );
    assert!(member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"));
    assert_eq!(
        journal
            .load_member(other_pack, &member_id)
            .unwrap()
            .unwrap()
            .ownership,
        ora_db::PackMemberOwnership::Adopted
    );
    let removed_last = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: other_pack.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![member_id.clone()],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(removed_last.removed_member_ids, vec![member_id]);
    assert_eq!(removed_last.failed, None);
    assert!(!member_installed(data_dir.path(), HIDDEN_MEMBER, "1.0.0"));
}

/// A never-initialized Hook only executes a disclosed, authorized deinit before removal.
/// Lifecycle failure remains in the outcome without blocking removal or journal release.
#[tokio::test]
async fn pack_uninstall_reports_failed_deinit_for_an_authorized_uninitialized_hook() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().unwrap();
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let (artifact, sha256) = write_hook_artifact(data_dir.path(), HOOK_MEMBER, target.as_str());
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &sha256)),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(HOOK_MEMBER)),
            ),
        ],
    );
    let runner = Arc::new(ScriptedHookRunner::new([7]));
    host.install_hook_command_runner(Arc::clone(&runner));
    host.use_local_marketplace_release(HOOK_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: true,
            plugin_id: PACK_ID.into(),
        })
        .await
        .unwrap();
    assert!(runner.calls().is_empty());

    let request = current_pack_request(&plugins).unwrap();
    assert_eq!(
        request
            .acknowledged_hooks
            .iter()
            .map(|hook| hook.member_id.as_str())
            .collect::<Vec<_>>(),
        vec![HOOK_ID]
    );
    let denied = plugins
        .uninstall_pack(UninstallPackRequest {
            acknowledged_hooks: vec![],
            ..request.clone()
        })
        .await
        .unwrap_err();
    assert_eq!(denied.public_error().code(), "pack_uninstall_plan_changed");
    assert!(runner.calls().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_some());

    // Even a changed declaration at the same package version invalidates the earlier confirmation.
    let config =
        installed_executable(data_dir.path(), HOOK_MEMBER, "0.1.0").with_file_name("config.json");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(&config, original.replace("--deinit", "--different-cleanup")).unwrap();
    let stale = plugins.uninstall_pack(request.clone()).await.unwrap_err();
    assert_eq!(stale.public_error().code(), "pack_uninstall_plan_changed");
    assert!(runner.calls().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_some());
    fs::write(&config, original).unwrap();

    let outcome = plugins.uninstall_pack(request).await.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.removed_member_ids, vec![HOOK_ID.to_owned()]);
    assert_eq!(outcome.hook_deinit_reports.len(), 1);
    assert_eq!(
        outcome.hook_deinit_reports[0].phase,
        HookLifecyclePhase::Deinit
    );
    assert!(matches!(
        outcome.hook_deinit_reports[0].outcome,
        HookLifecycleOutcome::Failed {
            exit_code: Some(7),
            ..
        }
    ));
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].executable_present);
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert!(!member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"));
}

/// Keeps the confirmed Hook cleanup in flight while the test probes mutation admission.
struct BlockingPackHookRunner {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl HookCommandRunner for BlockingPackHookRunner {
    /// Signals entry into the user-authorized command and waits for the test to release it.
    async fn run(&self, spec: &HookCommandSpec) -> Result<HookCommandExecution, HookCommandError> {
        assert_eq!(spec.args, vec!["--deinit".to_owned()]);
        self.entered.notify_one();
        self.release.notified().await;
        Ok(HookCommandExecution {
            finished: HookCommandFinished::Exited { code: Some(0) },
            stderr: HookCommandOutput::default(),
        })
    }
}

/// The dedicated Pack operation holds all journal member keys throughout authorized deinit.
#[tokio::test]
async fn pack_uninstall_holds_all_member_keys_during_hook_deinit() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let data_dir = TempDir::new().unwrap();
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let (artifact, sha256) = write_hook_artifact(data_dir.path(), HOOK_MEMBER, target.as_str());
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &sha256)),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(HOOK_MEMBER)),
            ),
        ],
    );
    host.use_local_marketplace_release(HOOK_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.into(),
        })
        .await
        .unwrap();

    // A pre-existing member is journaled but does not enter the physical removal list.
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    let preserved = format!("official/{VISIBLE_MEMBER}");
    let journal = SqlitePackInstallationRepository::new(pool);
    journal
        .upsert_member(
            PACK_ID,
            &ora_db::PackInstallationMemberRecord {
                member_id: preserved.clone(),
                version_at_install: "1.0.0".into(),
                ownership: ora_db::PackMemberOwnership::PreExisting,
            },
            10,
        )
        .unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    host.install_hook_command_runner(BlockingPackHookRunner {
        entered: entered.clone(),
        release: release.clone(),
    });
    let request = current_pack_request(&plugins).unwrap();
    let before = host.pack_installation(PACK_ID).unwrap();
    let competing = plugins.clone();
    let probe = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
            .await
            .expect("confirmed deinit entered");
        for member_id in [HOOK_ID.to_owned(), preserved.clone()] {
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                competing.uninstall(UninstallPluginRequest {
                    plugin_id: member_id,
                    data_disposition: PluginDataDisposition::Delete,
                    hook_execution_acknowledged: true,
                }),
            )
            .await
            .expect("overlapping uninstall must return without waiting for deinit")
            .unwrap_err();
            assert_eq!(error.public_error().code(), "plugin_operation_busy");
        }
        assert_eq!(host.pack_installation(PACK_ID).unwrap(), before);
        assert!(member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"));
        release.notify_one();
    };
    let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(plugins.uninstall_pack(request), probe)
    })
    .await
    .expect("pack cleanup and competing requests must finish");
    let outcome = outcome.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.hook_deinit_reports.len(), 1);
    assert_eq!(outcome.removed_member_ids, vec![HOOK_ID.to_owned()]);
    assert!(member_installed(data_dir.path(), VISIBLE_MEMBER, "1.0.0"));
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert!(
        competing
            .begin_mutation(vec![HOOK_ID.into(), preserved])
            .is_ok()
    );
}

/// Optional removal accepts only owned, unshared upgrades and uses their separate data disposition.
#[tokio::test]
async fn pack_uninstall_forced_upgrade_preserves_requested_configuration() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().unwrap();
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "1.0.0").await;
    install_and_record_pack(
        data_dir.path(),
        &host,
        &format!(
            "{}{}",
            member_table(HIDDEN_MEMBER),
            member_table(VISIBLE_MEMBER)
        ),
    )
    .await
    .unwrap();
    install_member_version(data_dir.path(), HIDDEN_MEMBER, "2.0.0").await;
    install_member_version(data_dir.path(), VISIBLE_MEMBER, "2.0.0").await;
    let owned = format!("official/{HIDDEN_MEMBER}");
    let user_owned = format!("official/{VISIBLE_MEMBER}");
    let owned_id = ora_domain::PluginId::parse(&owned).unwrap();
    let private_data =
        ora_plugin_lifecycle::PluginDataDirectories::new(data_dir.path()).path_for(&owned_id);
    fs::create_dir_all(&private_data).unwrap();
    fs::write(private_data.join("retained.txt"), "user configuration").unwrap();

    let request = current_pack_request(&plugins).unwrap();
    assert_eq!(request.expected_remove_member_ids, Vec::<String>::new());
    let old_entry = plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PACK_ID.into(),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: true,
        })
        .await
        .unwrap_err();
    assert_eq!(old_entry.public_error().code(), "invalid_request");
    let refused = plugins
        .uninstall_pack(UninstallPackRequest {
            force_remove_member_ids: vec![user_owned],
            ..request.clone()
        })
        .await
        .unwrap_err();
    assert_eq!(refused.public_error().code(), "pack_uninstall_plan_changed");
    assert!(member_installed(data_dir.path(), HIDDEN_MEMBER, "2.0.0"));
    assert!(member_installed(data_dir.path(), VISIBLE_MEMBER, "2.0.0"));

    let outcome = plugins
        .uninstall_pack(UninstallPackRequest {
            force_remove_member_ids: vec![owned.clone()],
            ..request
        })
        .await
        .unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.removed_member_ids, vec![owned]);
    assert!(!member_installed(data_dir.path(), HIDDEN_MEMBER, "2.0.0"));
    assert!(member_installed(data_dir.path(), VISIBLE_MEMBER, "2.0.0"));
    assert_eq!(
        fs::read_to_string(private_data.join("retained.txt")).unwrap(),
        "user configuration"
    );
}

/// A later physical removal failure keeps prior Hook cleanup evidence and released members are
/// never executed again on retry.
#[cfg(windows)]
#[tokio::test]
async fn pack_uninstall_retains_deinit_report_after_later_removal_failure() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    const BLOCKED: &str = "zz.pack-blocked";
    let data_dir = TempDir::new().unwrap();
    let pool = test_pool(data_dir.path());
    let (plugins, host) = pack_test_plugins(data_dir.path(), &pool);
    let (hook_artifact, hook_digest) =
        write_hook_artifact(data_dir.path(), HOOK_MEMBER, target.as_str());
    let blocked_artifact = data_dir.path().join("artifacts").join("blocked.orax");
    let blocked_digest = write_skill_orax(&blocked_artifact, BLOCKED);
    stage_marketplace_checkout(
        data_dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &hook_digest)),
            (
                BLOCKED,
                skill_listing(BLOCKED, &blocked_digest, /*marketplace_visible*/ false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(
                    PACK_IDENTIFIER,
                    &format!("{}{}", member_table(HOOK_MEMBER), member_table(BLOCKED)),
                ),
            ),
        ],
    );
    let runner = Arc::new(ScriptedHookRunner::new([0, 7]));
    host.install_hook_command_runner(Arc::clone(&runner));
    host.use_local_marketplace_release(HOOK_ID, hook_artifact);
    let blocked_id = format!("official/{BLOCKED}");
    host.use_local_marketplace_release(&blocked_id, blocked_artifact);
    plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PACK_ID.into(),
        })
        .await
        .unwrap();

    // If the Hook command succeeds but its own log directory is occupied, retain its
    // relationship and require a fresh confirmation before running the idempotent cleanup again.
    let hook_log_dir = ora_plugin_lifecycle::PluginLogDirectories::new(data_dir.path())
        .path_for(&ora_domain::PluginId::parse(HOOK_ID).unwrap());
    fs::create_dir_all(&hook_log_dir).unwrap();
    let hook_log = hook_log_dir.join("plugin.log");
    fs::write(&hook_log, "{}").unwrap();
    let hook_guard = File::open(&hook_log).unwrap();
    let failed_hook = uninstall_test_pack(&plugins).await.unwrap();
    assert!(failed_hook.removed_member_ids.is_empty());
    assert_eq!(
        failed_hook.failed,
        Some(ora_contracts::PackUninstallFailure {
            member_id: HOOK_ID.into(),
            error_code: "plugin_uninstall_directory_occupied".into(),
        })
    );
    assert_eq!(failed_hook.hook_deinit_reports.len(), 1);
    assert!(matches!(
        failed_hook.hook_deinit_reports[0].outcome,
        HookLifecycleOutcome::Succeeded { .. }
    ));
    assert_eq!(runner.calls().len(), 1);
    assert!(member_installed(data_dir.path(), HOOK_MEMBER, "0.1.0"));
    assert!(host.pack_installation(PACK_ID).unwrap().is_some());
    drop(hook_guard);

    // A fresh plan still requires authorization for the retained Hook.
    let retry_plan = current_pack_request(&plugins).unwrap();
    assert_eq!(retry_plan.acknowledged_hooks.len(), 1);
    let denied = plugins
        .uninstall_pack(UninstallPackRequest {
            acknowledged_hooks: vec![],
            ..retry_plan
        })
        .await
        .unwrap_err();
    assert_eq!(denied.public_error().code(), "pack_uninstall_plan_changed");
    assert!(runner.calls().is_empty());

    let blocked_log_dir = ora_plugin_lifecycle::PluginLogDirectories::new(data_dir.path())
        .path_for(&ora_domain::PluginId::parse(&blocked_id).unwrap());
    fs::create_dir_all(&blocked_log_dir).unwrap();
    let log = blocked_log_dir.join("plugin.log");
    fs::write(&log, "{}").unwrap();
    let guard = File::open(&log).unwrap();
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.removed_member_ids, vec![HOOK_ID.to_owned()]);
    assert_eq!(
        outcome.failed,
        Some(ora_contracts::PackUninstallFailure {
            member_id: blocked_id.clone(),
            error_code: "plugin_uninstall_directory_occupied".into(),
        })
    );
    assert_eq!(outcome.hook_deinit_reports.len(), 1);
    assert!(matches!(
        outcome.hook_deinit_reports[0].outcome,
        HookLifecycleOutcome::Failed {
            exit_code: Some(7),
            ..
        }
    ));
    assert_eq!(runner.calls().len(), 1);
    assert!(host.pack_installation(PACK_ID).unwrap().is_some());

    drop(guard);
    let retry = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(retry.failed, None);
    assert_eq!(retry.removed_member_ids, vec![blocked_id]);
    assert!(retry.hook_deinit_reports.is_empty());
    assert!(runner.calls().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
}
