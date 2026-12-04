use super::super::host::SessionEnvironment;
use super::{
    PackageLocation, PackageViewLauncher, SessionPlacement, SessionWorkload,
    purge_workload_directory,
};
use ora_domain::PluginId;
use ora_node_protocol::{ExecutionId, GitIdentity};
use ora_plugin_lifecycle::{
    AgentDataDirAccess, ChildProcessEnvironmentProvider, DenoPermission, DenoPluginRuntime,
    LaunchedRuntime, PluginLaunchRequest, PluginLogSetup, PluginRuntimeFailure,
    PluginRuntimeLauncher, Redactions,
};
use ora_process::ProcessIdentity;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// A Node data directory with one installed package, a checkout and a workload directory.
struct Layout {
    _temp: tempfile::TempDir,
    package: PathBuf,
    checkout: PathBuf,
    workload: PathBuf,
}

impl Layout {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let package = temp.path().join("installed").join("1.0.0");
        fs::create_dir_all(package.join("lib")).expect("package");
        fs::write(package.join("main.js"), "export {};\n").expect("entrypoint");
        fs::write(package.join("lib").join("agent.js"), "export {};\n").expect("module");
        // The Node's umask leaves installed directories owner-private.
        for directory in [package.join("lib"), package.clone()] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).expect("mode");
        }
        let checkout = temp.path().join("checkout");
        fs::create_dir_all(&checkout).expect("checkout");
        let workload = temp.path().join("agent");
        fs::create_dir_all(&workload).expect("workload directory");
        Self {
            package,
            checkout,
            workload,
            _temp: temp,
        }
    }

    /// The separate workload these tests can prepare without privilege: the test's own ids, and
    /// an inherited identity since only root may spawn as another.
    fn separate(&self) -> SessionWorkload {
        let metadata = fs::metadata(&self.checkout).expect("checkout metadata");
        SessionWorkload::Separate {
            directory: self.workload.clone(),
            identity: ProcessIdentity::Inherit,
            uid: metadata.uid(),
            gid: metadata.gid(),
            hand_over: self.hand_over(),
        }
    }

    /// A hand-over reading a stand-in for `fs.protected_hardlinks` that protects hard links.
    fn hand_over(&self) -> crate::CheckoutHandOver {
        let sysctl = self._temp.path().join("protected_hardlinks");
        fs::write(&sysctl, "1\n").expect("sysctl stand-in");
        crate::CheckoutHandOver::new(sysctl)
    }
}

/// (mode, owner uid, owner gid) of one path.
fn mode_and_owner(path: &Path) -> (u32, u32, u32) {
    let metadata = fs::symlink_metadata(path).expect("metadata");
    (metadata.mode() & 0o7777, metadata.uid(), metadata.gid())
}

/// The execution every placement in these tests belongs to.
fn execution() -> ExecutionId {
    ExecutionId::new("8b0e5a52-6f1c-4c55-9d3e-2a7b1f0c9e41")
}

/// The commit identity every environment in these tests exports.
fn git_identity() -> GitIdentity {
    GitIdentity {
        name: "Ada Lovelace".to_string(),
        email: "ada@example.com".to_string(),
    }
}

/// The session directory is a root-only-listable `0711` directory named by the execution digest,
/// holding a traversable view of the very same package files and a private home for the workload
/// user; dropping the placement removes all of it.
#[test]
fn a_separate_placement_builds_a_package_view_and_a_private_home() {
    let layout = Layout::new();
    let workload = layout.separate();
    let SessionWorkload::Separate { uid, gid, .. } = workload else {
        unreachable!("the layout prepares a separate workload");
    };

    let placement =
        SessionPlacement::prepare(&workload, &execution(), &layout.package, &layout.checkout)
            .expect("prepare");

    let root = layout
        .workload
        .join(ora_utils::hash::sha256_hex(execution().as_str().as_bytes()));
    let package = root.join("package");
    let inode = |path: PathBuf| fs::metadata(path).expect("inode").ino();
    assert_eq!(
        (
            fs::read_dir(&layout.workload)
                .expect("workload entries")
                .map(|entry| entry.expect("entry").path())
                .collect::<Vec<_>>(),
            mode_and_owner(&root).0,
            mode_and_owner(&package).0,
            mode_and_owner(&package.join("lib")).0,
            inode(package.join("main.js")),
            inode(package.join("lib").join("agent.js")),
            mode_and_owner(&root.join("home")),
        ),
        (
            vec![root.clone()],
            0o711,
            0o755,
            0o755,
            inode(layout.package.join("main.js")),
            inode(layout.package.join("lib").join("agent.js")),
            (0o700, uid, gid),
        )
    );

    drop(placement);
    assert_eq!(fs::read_dir(&layout.workload).expect("entries").count(), 0);
}

/// Whatever an earlier attempt left under the session's name is replaced, never reused.
#[test]
fn a_leftover_session_directory_is_rebuilt() {
    let layout = Layout::new();
    let root = layout
        .workload
        .join(ora_utils::hash::sha256_hex(execution().as_str().as_bytes()));
    fs::create_dir_all(root.join("home")).expect("leftover");
    fs::write(root.join("home").join("stale"), "stale").expect("stale file");

    let _placement = SessionPlacement::prepare(
        &layout.separate(),
        &execution(),
        &layout.package,
        &layout.checkout,
    )
    .expect("prepare");

    assert_eq!(
        fs::read_dir(root.join("home")).expect("home").count(),
        0,
        "the leftover home was reused"
    );
}

/// Every separate start walks its own checkout before its Agent can launch, whatever siblings
/// share it: a checkout the walk cannot open fails this start instead of being trusted to an
/// earlier session's hand-over.
#[test]
fn every_separate_start_walks_its_checkout() {
    let layout = Layout::new();
    let absent = layout._temp.path().join("never-cloned");
    for execution in [ExecutionId::new("first"), ExecutionId::new("sibling")] {
        assert!(
            SessionPlacement::prepare(&layout.separate(), &execution, &layout.package, &absent)
                .is_err(),
            "{execution:?} prepared without walking its checkout"
        );
    }
}

/// A shared placement creates nothing: the agent runs from the installed package as the Node.
#[test]
fn a_shared_placement_touches_no_directory() {
    let layout = Layout::new();

    let placement = SessionPlacement::prepare(
        &SessionWorkload::Shared,
        &execution(),
        &layout.package,
        &layout.checkout,
    )
    .expect("prepare");

    assert_eq!(
        (
            matches!(placement, SessionPlacement::Shared),
            fs::read_dir(&layout.workload).expect("entries").count()
        ),
        (true, 0)
    );
}

/// The plugin and every process the host spawns for it see the same variables: the commit
/// identity, and with a session home every per-user directory beneath it.
#[test]
fn the_session_environment_reaches_the_plugin_and_its_host_spawned_processes() {
    let home = PathBuf::from("/var/lib/ora/agent/session/home");
    let git_only = SessionEnvironment::new(&git_identity(), BTreeMap::new());
    let with_home = SessionEnvironment::new(&git_identity(), BTreeMap::new()).with_home(&home);
    let git: BTreeMap<String, String> = [
        ("GIT_AUTHOR_NAME", "Ada Lovelace"),
        ("GIT_AUTHOR_EMAIL", "ada@example.com"),
        ("GIT_COMMITTER_NAME", "Ada Lovelace"),
        ("GIT_COMMITTER_EMAIL", "ada@example.com"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    let mut separate = git.clone();
    separate.extend(
        [
            ("HOME", "/var/lib/ora/agent/session/home"),
            ("XDG_CONFIG_HOME", "/var/lib/ora/agent/session/home/.config"),
            (
                "XDG_DATA_HOME",
                "/var/lib/ora/agent/session/home/.local/share",
            ),
            (
                "XDG_STATE_HOME",
                "/var/lib/ora/agent/session/home/.local/state",
            ),
            ("XDG_CACHE_HOME", "/var/lib/ora/agent/session/home/.cache"),
            ("DENO_DIR", "/var/lib/ora/agent/session/home/.cache/deno"),
            ("DENO_NO_UPDATE_CHECK", "1"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string())),
    );
    let both = |environment: &SessionEnvironment| {
        (
            environment.plugin_environment("official/ora-space.echo"),
            environment
                .environment("official/ora-space.echo", Path::new("/checkout"))
                .expect("environment"),
        )
    };

    assert_eq!(
        (both(&git_only), both(&with_home)),
        ((git.clone(), git), (separate.clone(), separate))
    );
}

/// A lowered-identity session can reach public trust and private CLI state without persisting authority.
#[tokio::test]
async fn model_runtime_uses_workload_home_and_only_publishes_public_trust() {
    use crate::model_proxy::{ModelAccess, tests::Gateway};
    use ora_node_protocol::ModelBindingId;
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::level_filters::LevelFilter::TRACE)
            .with_test_writer()
            .finish(),
    );
    let layout = Layout::new();
    let gateway = Gateway::new(layout._temp.path());
    let mut access = ModelAccess::open(
        gateway.config.clone(),
        &ModelBindingId::new("binding-1"),
        &execution(),
        layout._temp.path(),
        crate::model_proxy::ModelRoute::LegacyOpenCode,
    )
    .await
    .expect("grant");
    let placement = SessionPlacement::prepare(
        &layout.separate(),
        &execution(),
        &layout.package,
        &layout.checkout,
    )
    .expect("workload");
    placement
        .publish_model_ca(&mut access)
        .expect("public trust");
    let home = placement.home_directory().expect("separate home");
    let runtime =
        SessionEnvironment::new(&git_identity(), access.environment.clone()).with_home(home);
    let variables = runtime.plugin_environment("official/ora-space.opencode");
    assert_eq!(
        runtime
            .environment("official/ora-space.opencode", &layout.checkout)
            .expect("environment"),
        variables
    );
    assert_eq!(
        (
            &variables["HOME"],
            &variables["OPENCODE_CONFIG_DIR"],
            &variables["ORA_MODEL_ACCESS_TOKEN"]
        ),
        (
            &home.to_string_lossy().into_owned(),
            &home.join(".config").to_string_lossy().into_owned(),
            &"synthetic-temporary-token".to_string()
        )
    );
    let ca = PathBuf::from(&variables["NODE_EXTRA_CA_CERTS"]);
    assert_eq!(ca.parent(), home.parent());
    let trust = fs::read(&ca).expect("public trust file");
    assert_eq!(
        trust,
        fs::read(&gateway.config.ca_cert).expect("original public trust")
    );
    assert_eq!(mode_and_owner(&ca).0, 0o644);
    assert_eq!(mode_and_owner(home).0, 0o700);
    assert!(
        !String::from_utf8(trust)
            .expect("PEM")
            .contains("PRIVATE KEY")
    );
    assert!(!variables["OPENCODE_CONFIG_CONTENT"].contains("synthetic-temporary-token"));
    assert_eq!(fs::read_dir(home).expect("home").count(), 0);
    access.close().await;
    drop(placement);
    assert!(!ca.exists());
    assert_eq!(fs::read_dir(&layout.workload).expect("workload").count(), 0);
}

/// Records the request it is asked to launch and fails, standing in for Deno.
#[derive(Clone, Default)]
struct CapturingLauncher(Arc<Mutex<Vec<PluginLaunchRequest>>>);

impl PluginRuntimeLauncher for CapturingLauncher {
    type Runtime = DenoPluginRuntime;

    /// No environment secrets in this capturing launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    fn launch(
        &self,
        request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        async { Err(PluginRuntimeFailure::new("captured")) }
    }
}

/// A launch request for the plugin installed at `package_root`.
fn request(package_root: &Path) -> PluginLaunchRequest {
    PluginLaunchRequest {
        plugin_id: PluginId::parse("official/ora-space.echo").expect("plugin id"),
        deno_path: PathBuf::from("/opt/ora/bin/deno"),
        entrypoint: package_root.join("main.js"),
        package_root: package_root.to_path_buf(),
        permissions: vec![DenoPermission::AllowRun, DenoPermission::AllowEnv],
        data_dir: PathBuf::from("/var/lib/ora/node/plugins/data/official/ora-space.echo"),
        allow_childprocess: true,
        agent_data_dir_access: AgentDataDirAccess::Disabled,
        generation_mark: None,
    }
}

/// Launches `request` through a view launcher and returns the failure and what reached Deno.
async fn launch_through(
    location: PackageLocation,
    request: PluginLaunchRequest,
) -> (PluginRuntimeFailure, Vec<PluginLaunchRequest>) {
    let inner = CapturingLauncher::default();
    let launcher = PackageViewLauncher {
        inner: inner.clone(),
        location,
    };
    let log_root = PathBuf::from("/var/lib/ora/node/logs");
    let failure = match launcher
        .launch(
            request,
            PluginLogSetup {
                directory: log_root.join("official"),
                root: log_root,
                host_session_id: "session".to_string(),
                generation: 1,
                level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                redactions: tokio::sync::watch::channel(Redactions::default()).1,
            },
        )
        .await
    {
        Ok(_) => panic!("the capturing launcher always fails"),
        Err(failure) => failure,
    };
    let captured = inner
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    (failure, captured)
}

/// The launch moves into the view — working directory, entrypoint and `packageCommand` root —
/// and carries everything else unchanged; any other package is refused before Deno is reached.
#[tokio::test]
async fn the_view_launcher_moves_the_launch_into_the_package_view() {
    let layout = Layout::new();
    let view = layout.workload.join("session").join("package");
    let location = || PackageLocation::View {
        installed: layout.package.clone(),
        view: view.clone(),
    };
    let other = layout.checkout.clone();

    let moved = launch_through(location(), request(&layout.package)).await;
    let refused = launch_through(location(), request(&other)).await;
    let installed = launch_through(PackageLocation::Installed, request(&layout.package)).await;

    assert_eq!(
        (moved, refused, installed),
        (
            (
                PluginRuntimeFailure::new("captured"),
                vec![PluginLaunchRequest {
                    entrypoint: view.join("main.js"),
                    package_root: view.clone(),
                    ..request(&layout.package)
                }],
            ),
            (
                PluginRuntimeFailure::new("the launched package is not the session's package view"),
                Vec::new(),
            ),
            (
                PluginRuntimeFailure::new("captured"),
                vec![request(&layout.package)],
            ),
        )
    );
}

/// Opening the service removes every session directory a previous process left, links included
/// and never followed.
#[test]
fn purging_removes_every_leftover_without_following_links() {
    let layout = Layout::new();
    let outside = layout.checkout.join("keep");
    fs::write(&outside, "keep").expect("outside file");
    fs::create_dir_all(layout.workload.join("old").join("home")).expect("old session");
    fs::write(layout.workload.join("old").join("home").join("cache"), "x").expect("cache");
    symlink(&layout.checkout, layout.workload.join("link")).expect("link");
    fs::write(layout.workload.join("stray"), "stray").expect("stray file");

    let removed = purge_workload_directory(&layout.workload).expect("purge");

    assert_eq!(
        (
            removed,
            fs::read_dir(&layout.workload).expect("entries").count(),
            fs::read_to_string(&outside).expect("outside survives"),
        ),
        (3, 0, "keep".to_string())
    );
}

/// Reports one fixed secret through `environment_secrets`, standing in for Deno.
#[derive(Clone)]
struct SecretForwardingLauncher;

impl PluginRuntimeLauncher for SecretForwardingLauncher {
    type Runtime = DenoPluginRuntime;

    /// The one secret the Node session environment would carry.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        vec!["legacy-secret-token".to_string()]
    }

    fn launch(
        &self,
        _request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        async { Err(PluginRuntimeFailure::new("unused")) }
    }
}

/// The view launcher forwards the inner launcher's environment secrets so the legacy model token is
/// registered before launch, regardless of where the package is actually placed.
#[test]
fn the_view_launcher_forwards_environment_secrets() {
    let launcher = PackageViewLauncher {
        inner: SecretForwardingLauncher,
        location: PackageLocation::Installed,
    };
    assert_eq!(
        launcher.environment_secrets("plugin"),
        vec!["legacy-secret-token".to_string()],
    );
}
