use super::SessionMcpHost;
use super::{
    AgentSessionMcpCapabilities, InstalledMcpCandidate, McpConfigurationEligibility,
    SessionMcpCatalog, SessionMcpConfigurationSource, SessionMcpError, SessionMcpMemberRevision,
    SessionMcpRevision, SessionMcpTransportKind, resolve_session_mcp, resolve_session_mcp_revision,
};
use crate::app_event::AppEventHub;
use crate::clock::SystemClock;
use crate::plugin::PluginApi;
use crate::settings::Settings;
use agent_client_protocol_schema::v1::McpServer;
use ora_agent_runtime::SessionDirectory;
use ora_contracts::ScanPluginsRequest;
use ora_db::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};
use ora_domain::{AgentRef, PluginId};
use ora_plugin_config::{
    CompiledMcpConfiguration, McpArgument, McpHttpTransport, McpStdioTransport, McpTransport,
    McpValueExpression, SettingValue,
};
use ora_utils::path::PortableRelativePath;
use pretty_assertions::assert_eq;
use semver::Version;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use url::Url;

pub(super) struct Fixture {
    _dir: TempDir,
    pub(super) package_root: PathBuf,
    command: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let package_root = dir.path().join("pkg");
        let command = package_root.join("assets").join("server");
        std::fs::create_dir_all(command.parent().expect("parent")).expect("assets");
        std::fs::write(&command, b"#!/bin/sh\n").expect("command");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755))
                .expect("executable");
        }
        Self {
            _dir: dir,
            package_root,
            command,
        }
    }
}

#[derive(Clone)]
pub(super) struct FakeCatalog {
    inner: Arc<Mutex<Vec<Vec<InstalledMcpCandidate>>>>,
}

impl FakeCatalog {
    pub(super) fn new(candidates: Vec<InstalledMcpCandidate>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(vec![candidates])),
        }
    }

    pub(super) fn then(&self, candidates: Vec<InstalledMcpCandidate>) {
        self.inner.lock().expect("catalog").push(candidates);
    }
}

impl SessionMcpCatalog for FakeCatalog {
    fn installed_mcps(&self) -> Result<Vec<InstalledMcpCandidate>, SessionMcpError> {
        let mut pages = self.inner.lock().expect("catalog");
        if pages.len() > 1 {
            Ok(pages.remove(0))
        } else {
            Ok(pages.first().cloned().unwrap_or_default())
        }
    }
}

#[derive(Clone)]
pub(super) struct FakeConfigurations {
    pub(super) by_id: BTreeMap<String, McpConfigurationEligibility>,
}

impl SessionMcpConfigurationSource for FakeConfigurations {
    fn eligibility(
        &self,
        candidate: &InstalledMcpCandidate,
    ) -> Result<McpConfigurationEligibility, SessionMcpError> {
        Ok(self
            .by_id
            .get(&candidate.plugin_id.canonical())
            .cloned()
            .unwrap_or(McpConfigurationEligibility::Unavailable))
    }
}

pub(super) fn plugin(name: &str) -> PluginId {
    PluginId::new("ora-space", name).expect("plugin id")
}

pub(super) fn stdio_config() -> CompiledMcpConfiguration {
    CompiledMcpConfiguration {
        schema_version: 1,
        settings: None,
        transport: McpTransport::Stdio(McpStdioTransport {
            command: PortableRelativePath::parse("assets/server").expect("command"),
            args: vec![
                McpArgument::Value(McpValueExpression::Literal(".".to_string())),
                McpArgument::WorkspaceContext,
            ],
            env: BTreeMap::new(),
        }),
    }
}

fn http_config() -> CompiledMcpConfiguration {
    CompiledMcpConfiguration {
        schema_version: 1,
        settings: None,
        transport: McpTransport::Http(McpHttpTransport {
            url: Url::parse("https://mcp.example.test/mcp").expect("url"),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                McpValueExpression::Setting {
                    id: "apiKey".to_string(),
                    prefix: "Bearer ".to_string(),
                    suffix: String::new(),
                },
            )]),
        }),
    }
}

pub(super) fn candidate(
    name: &str,
    version: Version,
    package_root: &Path,
    configuration: CompiledMcpConfiguration,
) -> InstalledMcpCandidate {
    InstalledMcpCandidate {
        plugin_id: plugin(name),
        version,
        package_root: package_root.to_path_buf(),
        configuration,
    }
}

pub(super) fn capabilities(load_session: bool, http: bool) -> AgentSessionMcpCapabilities {
    AgentSessionMcpCapabilities::new(load_session, http)
}

fn revision(
    name: &str,
    version: Version,
    configuration_revision: u64,
    transport: SessionMcpTransportKind,
) -> SessionMcpMemberRevision {
    SessionMcpMemberRevision {
        plugin_id: plugin(name),
        package_version: version,
        configuration_revision,
        transport,
    }
}

#[test]
fn maps_stdio_and_http_in_canonical_plugin_id_order_with_exact_revisions() {
    let fixture = Fixture::new();
    let cwd = fixture.package_root.clone();
    let catalog = FakeCatalog::new(vec![
        candidate(
            "zeta-search",
            Version::new(1, 2, 0),
            &fixture.package_root,
            stdio_config(),
        ),
        candidate(
            "alpha-search",
            Version::new(2, 0, 1),
            &fixture.package_root,
            http_config(),
        ),
    ]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([
            (
                plugin("alpha-search").canonical(),
                McpConfigurationEligibility::Complete {
                    revision: 7,
                    values: BTreeMap::from([(
                        "apiKey".to_string(),
                        SettingValue::String("super-secret".into()),
                    )]),
                },
            ),
            (
                plugin("zeta-search").canonical(),
                McpConfigurationEligibility::NoSettings,
            ),
        ]),
    };

    let snapshot = resolve_session_mcp(
        &catalog,
        &configurations,
        &cwd,
        capabilities(/*load_session*/ true, /*http*/ true),
        &super::SessionMcpSelection::Automatic,
    )
    .expect("snapshot");

    assert_eq!(
        snapshot.revision(),
        &SessionMcpRevision::new(vec![
            revision(
                "alpha-search",
                Version::new(2, 0, 1),
                7,
                SessionMcpTransportKind::Http
            ),
            revision(
                "zeta-search",
                Version::new(1, 2, 0),
                0,
                SessionMcpTransportKind::Stdio
            ),
        ])
    );
    let debug = format!("{:?}", snapshot);
    assert!(!debug.contains("super-secret"));
    match snapshot.servers() {
        [McpServer::Http(http), McpServer::Stdio(stdio)] => {
            assert_eq!(http.name, "ora-space/alpha-search");
            assert_eq!(http.headers[0].value, "Bearer super-secret");
            assert_eq!(stdio.name, "ora-space/zeta-search");
            assert_eq!(
                std::fs::canonicalize(&stdio.command).expect("mapped command"),
                std::fs::canonicalize(&fixture.command).expect("package command")
            );
            assert_eq!(
                stdio.args,
                vec![".".to_string(), cwd.to_string_lossy().into_owned()]
            );
        }
        other => panic!("unexpected servers: {other:?}"),
    }
}

#[test]
fn omits_incomplete_mcp_without_failing_complete_peers() {
    let fixture = Fixture::new();
    let catalog = FakeCatalog::new(vec![
        candidate(
            "incomplete",
            Version::new(1, 0, 0),
            &fixture.package_root,
            http_config(),
        ),
        candidate(
            "ready",
            Version::new(1, 0, 0),
            &fixture.package_root,
            stdio_config(),
        ),
    ]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([
            (
                plugin("incomplete").canonical(),
                McpConfigurationEligibility::Incomplete,
            ),
            (
                plugin("ready").canonical(),
                McpConfigurationEligibility::NoSettings,
            ),
        ]),
    };

    let snapshot = resolve_session_mcp(
        &catalog,
        &configurations,
        &fixture.package_root,
        capabilities(/*load_session*/ true, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect("snapshot");
    assert_eq!(snapshot.servers().len(), 1);
    assert_eq!(snapshot.revision().members()[0].plugin_id, plugin("ready"));
}

#[test]
fn fails_closed_when_http_capability_is_missing() {
    let fixture = Fixture::new();
    let catalog = FakeCatalog::new(vec![candidate(
        "alpha-search",
        Version::new(1, 0, 0),
        &fixture.package_root,
        http_config(),
    )]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([(
            plugin("alpha-search").canonical(),
            McpConfigurationEligibility::Complete {
                revision: 1,
                values: BTreeMap::from([(
                    "apiKey".to_string(),
                    SettingValue::String("secret".into()),
                )]),
            },
        )]),
    };

    let error = resolve_session_mcp(
        &catalog,
        &configurations,
        &fixture.package_root,
        capabilities(/*load_session*/ true, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect_err("http capability");
    assert_eq!(error.code().as_str(), "mcp_http_capability_missing");
    assert!(!error.to_string().contains("secret"));
    let public = error.public_error();
    let encoded = serde_json::to_string(&public).expect("json");
    assert!(!encoded.contains("secret"));
}

#[test]
fn fails_before_send_when_load_capability_is_missing_for_a_non_empty_set() {
    let fixture = Fixture::new();
    let catalog = FakeCatalog::new(vec![candidate(
        "ready",
        Version::new(1, 0, 0),
        &fixture.package_root,
        stdio_config(),
    )]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([(
            plugin("ready").canonical(),
            McpConfigurationEligibility::NoSettings,
        )]),
    };

    let error = resolve_session_mcp(
        &catalog,
        &configurations,
        &fixture.package_root,
        capabilities(/*load_session*/ false, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect_err("load capability");
    assert!(matches!(error, SessionMcpError::LoadCapabilityMissing));
}

#[test]
fn empty_set_does_not_require_load_capability() {
    let catalog = FakeCatalog::new(vec![]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::new(),
    };
    let snapshot = resolve_session_mcp(
        &catalog,
        &configurations,
        Path::new("/tmp"),
        capabilities(/*load_session*/ false, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect("empty snapshot");
    assert!(snapshot.servers().is_empty());
    assert!(snapshot.revision().is_empty());
}

#[test]
fn regenerates_when_package_version_changes_during_resolve() {
    let fixture = Fixture::new();
    let first = candidate(
        "ready",
        Version::new(1, 0, 0),
        &fixture.package_root,
        stdio_config(),
    );
    let second = candidate(
        "ready",
        Version::new(1, 1, 0),
        &fixture.package_root,
        stdio_config(),
    );
    let catalog = FakeCatalog::new(vec![first]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([(
            plugin("ready").canonical(),
            McpConfigurationEligibility::NoSettings,
        )]),
    };
    catalog.then(vec![second.clone()]);

    let snapshot = resolve_session_mcp(
        &catalog,
        &configurations,
        &fixture.package_root,
        capabilities(/*load_session*/ true, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect("retry snapshot");
    assert_eq!(
        snapshot.revision().members()[0].package_version,
        Version::new(1, 1, 0)
    );
}

#[test]
fn desired_revision_excludes_setting_values() {
    let fixture = Fixture::new();
    let catalog = FakeCatalog::new(vec![candidate(
        "alpha-search",
        Version::new(1, 0, 0),
        &fixture.package_root,
        http_config(),
    )]);
    let configurations = FakeConfigurations {
        by_id: BTreeMap::from([(
            plugin("alpha-search").canonical(),
            McpConfigurationEligibility::Complete {
                revision: 3,
                values: BTreeMap::from([(
                    "apiKey".to_string(),
                    SettingValue::String("never-in-revision".into()),
                )]),
            },
        )]),
    };

    let revision = resolve_session_mcp_revision(
        &catalog,
        &configurations,
        &super::SessionMcpSelection::Automatic,
    )
    .expect("revision");
    let debug = format!("{revision:?}");
    assert!(!debug.contains("never-in-revision"));
    assert_eq!(revision.members()[0].configuration_revision, 3);
}

#[test]
fn resolver_does_not_create_workspace_files() {
    let fixture = Fixture::new();
    let workspace = TempDir::new().expect("workspace");
    let before = collect_paths(workspace.path());
    let snapshot = resolve_session_mcp(
        &FakeCatalog::new(vec![candidate(
            "ready",
            Version::new(1, 0, 0),
            &fixture.package_root,
            stdio_config(),
        )]),
        &FakeConfigurations {
            by_id: BTreeMap::from([(
                plugin("ready").canonical(),
                McpConfigurationEligibility::NoSettings,
            )]),
        },
        workspace.path(),
        capabilities(/*load_session*/ true, /*http*/ false),
        &super::SessionMcpSelection::Automatic,
    )
    .expect("snapshot");
    assert_eq!(snapshot.servers().len(), 1);
    assert_eq!(collect_paths(workspace.path()), before);
}

fn collect_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    fn walk(dir: &Path, paths: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, paths);
            }
            paths.push(path);
        }
    }
    walk(root, &mut paths);
    paths.sort();
    paths
}

/// The barrier lookup must resolve the identity the runtime actually supervises a session under.
///
/// Both sides derive it from the installed package, so this pins that they agree. They once did
/// not: the runtime keyed an agent by the package's whole canonical plugin id while this lookup
/// compared against its bare name, so it answered "no such plugin" for every installed agent and
/// the barrier it exists to find was silently never taken.
#[tokio::test]
async fn resolves_the_plugin_behind_the_agent_identity_the_runtime_supervises() {
    let temporary = TempDir::new().expect("create host test directory");
    let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(temporary.path().join("ora.sqlite3")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool");
    let package_root = temporary
        .path()
        .join("plugins")
        .join("installed")
        .join("official")
        .join("acme.opencode")
        .join("1.0.0");
    std::fs::create_dir_all(&package_root).expect("create plugin package");
    std::fs::write(package_root.join("main.js"), "export {};\n").expect("write entrypoint");
    std::fs::write(
        package_root.join("orax.toml"),
        "resolver = 1\nidentifier = \"acme.opencode\"\nnamespace = \"official\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Example\"\n",
    )
    .expect("write plugin manifest");
    let plugin_host = Arc::new(
        PluginApi::open(
            pool.clone(),
            temporary.path().to_path_buf(),
            PathBuf::from("deno"),
            SystemClock,
            AppEventHub::new().publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    plugin_host
        .scan(ScanPluginsRequest {})
        .await
        .expect("scan plugins");
    let plugin_id = PluginId::new("official", "acme.opencode").expect("plugin id");
    let host = SessionMcpHost::from_plugin_api(plugin_host);

    assert_eq!(
        host.plugin_id_for_agent(&AgentRef::for_plugin(&plugin_id)),
        Some(plugin_id),
    );
}

/// An agent no installed package supplies resolves to nothing rather than to a neighbour.
#[test]
fn resolves_nothing_for_an_agent_no_package_supplies() {
    let temporary = TempDir::new().expect("create host test directory");
    let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(temporary.path().join("ora.sqlite3")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool");
    let plugin_host = Arc::new(
        PluginApi::open(
            pool.clone(),
            temporary.path().to_path_buf(),
            PathBuf::from("deno"),
            SystemClock,
            AppEventHub::new().publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    let host = SessionMcpHost::from_plugin_api(plugin_host);

    assert_eq!(
        host.plugin_id_for_agent(&AgentRef::parse("official/absent").expect("agent identity")),
        None,
    );
}

/// A plugin that takes the project directory is withheld from an Agent running outside the
/// project, while plugins that do not need it stay available.
#[tokio::test]
async fn withholds_workspace_plugins_from_agents_outside_the_project() {
    let temporary = TempDir::new().expect("create host test directory");
    let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(temporary.path().join("ora.sqlite3")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool");
    for (name, args) in [
        ("plain", "[]"),
        ("project", r#"[{ "context": "workspace" }]"#),
    ] {
        let package_root = temporary
            .path()
            .join("plugins/installed/official")
            .join(name)
            .join("1.0.0");
        std::fs::create_dir_all(package_root.join("assets")).expect("create plugin package");
        let server = package_root.join("assets/server");
        std::fs::write(&server, "").expect("write server");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755))
                .expect("mark server executable");
        }
        std::fs::write(
            package_root.join("assets/config.json"),
            format!(
                r#"{{ "schemaVersion": 1, "transport": {{ "type": "stdio", "command": "assets/server", "args": {args} }} }}"#
            ),
        )
        .expect("write configuration");
        std::fs::write(
            package_root.join("orax.toml"),
            format!(
                "resolver = 1\nidentifier = \"{name}\"\nnamespace = \"official\"\nkind = \"mcp\"\nversion = \"1.0.0\"\ndescription = \"Example\"\n"
            ),
        )
        .expect("write plugin manifest");
    }
    let plugin_host = Arc::new(
        PluginApi::open(
            pool.clone(),
            temporary.path().to_path_buf(),
            PathBuf::from("deno"),
            SystemClock,
            AppEventHub::new().publisher(),
            Arc::new(Settings::new(pool)),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    plugin_host
        .scan(ScanPluginsRequest {})
        .await
        .expect("scan plugins");
    let host = SessionMcpHost::from_plugin_api(plugin_host);
    let offered = |directory: SessionDirectory| {
        host.for_directory(&directory)
            // Later views of the same session must keep the restriction.
            .with_selection(ora_domain::SessionMcpSelection::Automatic)
            .installed_mcps()
            .expect("list plugins")
            .into_iter()
            .map(|candidate| candidate.plugin_id.canonical())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        [
            offered(SessionDirectory::Project(temporary.path().to_path_buf())),
            offered(SessionDirectory::AgentOnly(temporary.path().to_path_buf())),
        ],
        [
            vec!["official/plain".to_string(), "official/project".to_string()],
            vec!["official/plain".to_string()],
        ],
    );
}

/// The checklist capability is an independently routable host server in single and composed views.
#[test]
fn checklist_capability_routes_its_server_and_composes_with_other_host_capabilities() {
    use ora_domain::{SessionHostCapabilities, SessionMcpSelection};
    let temporary = TempDir::new().expect("create host test directory");
    let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(temporary.path().join("ora.sqlite3")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool");
    let plugin_host = Arc::new(
        PluginApi::open(
            pool.clone(),
            temporary.path().to_path_buf(),
            PathBuf::from("deno"),
            SystemClock,
            AppEventHub::new().publisher(),
            Arc::new(Settings::new(pool.clone())),
            Default::default(),
        )
        .expect("open plugin host"),
    );
    let http = |name: &str| {
        McpServer::Http(agent_client_protocol_schema::v1::McpServerHttp::new(
            name.to_string(),
            format!("http://127.0.0.1:1/mcp/{name}"),
        ))
    };
    let host = SessionMcpHost::from_plugin_api(plugin_host).with_host_servers(
        vec![http("ora-workflow-completion")],
        None,
        None,
        Some(http("ora-workflow-checklist")),
    );
    let capabilities =
        SessionHostCapabilities::WorkflowChecklist | SessionHostCapabilities::WorkflowCompletion;
    assert!(host.supports_capability(SessionHostCapabilities::WorkflowChecklist));
    assert!(host.supports_capability(capabilities));
    assert!(!host.supports_capability(SessionHostCapabilities::WorkflowHandoff));
    let selection = SessionMcpSelection::Explicit(std::collections::BTreeSet::new());
    for capability in [SessionHostCapabilities::WorkflowChecklist, capabilities] {
        let view = host.for_capabilities(selection.clone(), capability);
        let names: Vec<String> = view
            .host_mcp_servers()
            .into_iter()
            .map(|server| match server {
                McpServer::Http(http) => http.name,
                other => format!("{other:?}"),
            })
            .collect();
        assert!(names.iter().any(|name| name == "ora-workflow-checklist"));
        assert_eq!(
            names.iter().any(|name| name == "ora-workflow-completion"),
            capability.contains(SessionHostCapabilities::WorkflowCompletion)
        );
    }
}
