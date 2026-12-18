mod childprocess;
mod connection;
mod data_dir;
#[cfg(test)]
mod environment_tests;
mod launch;
mod log_levels;
mod permissions;
mod ports;
mod redactions;
mod registration;
mod rollback;
mod runtime;
mod scan;
mod state;
mod storage;
mod surface_closer;
mod taps;
mod uninstall;

pub use childprocess::{
    CHILDPROCESS_CLOSE_STDIN_METHOD, CHILDPROCESS_KILL_METHOD, CHILDPROCESS_SPAWN_METHOD,
    CHILDPROCESS_WRITE_METHOD, ChildProcessEnvironmentProvider, NoChildProcessEnvironment,
    PluginProcessHost,
};
pub use connection::{ConnectionError, PluginGenerationKey, PluginGenerationLease};
pub use data_dir::{PluginDataDirectories, PluginLogDirectories};
pub use log_levels::{
    DEFAULT_PLUGIN_LOG_LEVEL, PluginLogLevelPersistError, PluginLogLevelState, PluginLogLevels,
};
pub use ora_plugin_runtime::{
    ACTIVE_LOG_FILE_NAME, PLUGIN_LOG_ENVELOPE_V1_PREFIX, PluginLogSetup, PluginLogSinkError,
    PluginLogStats, PluginNotification, PluginRegistration, Redactions,
};
pub use permissions::{
    AgentDataDirAccess, DenoPermission, PermissionFlagError, ReadScope, agent_permissions,
    permissions_for,
};
pub use ports::{
    InboundNotification, LaunchedRuntime, PluginCallError, PluginLaunchRequest,
    PluginNotificationSink, PluginRuntime, PluginRuntimeExit, PluginRuntimeFailure,
    PluginRuntimeLauncher, PluginStatusPublisher,
};
pub use redactions::RedactionRegistry;
pub use registration::validate_registration;
pub use rollback::RollbackSurvivor;
#[cfg(test)]
pub(crate) use runtime::PLUGIN_DATA_DIR_ENV;
pub use runtime::{DenoPluginRuntime, DenoPluginRuntimeLauncher, PluginRuntimeTimeouts};
pub use storage::{
    MAX_STORAGE_FILE_BYTES, PluginStorage, STORAGE_LIST_METHOD, STORAGE_READ_METHOD,
    STORAGE_REMOVE_METHOD, STORAGE_WRITE_METHOD, StorageEntry, StorageEntryKind, StorageError,
    StorageErrorKind,
};
pub use surface_closer::SurfaceCloser;
pub use taps::GenerationTaps;

use launch::{complete_launch, transition_to_stopped};
use state::{
    LifecycleState, ManagedPluginState, discovered_plugin_contract, initial_managed_state,
};
use surface_closer::SurfaceCloserSlot;
use uninstall::{StagedUninstall, stage_uninstall};

use ora_contracts::{
    ActivatePluginRequest, ActivatePluginResponse, ListInstalledPluginsResponse,
    PluginDataDisposition, StopPluginRequest, StopPluginResponse, UninstallPluginRequest,
    UninstallPluginResponse,
};
use ora_domain::{PluginId, PluginOriginSource};
use ora_logging::{LogLevel, ora_warn};
use ora_plugin_config::ConfigurationService;
use ora_plugin_manager::{
    InstalledPlugin as DiscoveredPlugin, PluginConfigurationDeclarationValidity, PluginManager,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// Configures the filesystem and executable inputs needed by plugin lifecycle orchestration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginLifecycleConfig {
    pub data_directory: PathBuf,
    pub deno_path: PathBuf,
    pub agent_data_dir_access: AgentDataDirAccess,
}

/// Reports a failure while constructing or operating plugin lifecycle state.
#[derive(Debug, Error)]
pub enum PluginLifecycleError {
    #[error("installed plugin `{plugin_id}` was not found")]
    PluginNotFound { plugin_id: String },
    #[error("plugin `{plugin_id}` has no process to activate")]
    NoProcess { plugin_id: String },
    #[error("plugin `{plugin_id}` has an invalid configuration declaration")]
    InvalidConfigurationDeclaration { plugin_id: String },
    #[error("failed to stop plugin `{plugin_id}`")]
    RuntimeStop {
        plugin_id: String,
        #[source]
        source: PluginRuntimeFailure,
    },
    #[error("failed to remove plugin package at `{path}`")]
    PackageRemoval {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to stage plugin uninstall at `{path}`")]
    UninstallStaging {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("plugin uninstall directory remained occupied at `{path}`")]
    UninstallDirectoryOccupied {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to persist the plugin log level of `{plugin_id}`")]
    LogLevelPersistence {
        plugin_id: String,
        #[source]
        source: PluginLogLevelPersistError,
    },
    /// A delete-data uninstall found the plugin's log still held by a writer — an earlier
    /// generation that has not finished, or another host sharing the Ora home — and refused to
    /// move a directory that might still be written to.
    #[error("the plugin log of `{plugin_id}` is still held by a writer: {source}")]
    LogWriterActive {
        plugin_id: String,
        #[source]
        source: PluginLogSinkError,
    },
}

/// Joins discovered identity and process-scoped runtime behind one seam.
#[derive(Clone)]
pub struct PluginLifecycle<RuntimeLauncher, StatusPublisher, NotificationSink>
where
    RuntimeLauncher: PluginRuntimeLauncher,
{
    inner: Arc<PluginLifecycleInner<RuntimeLauncher, StatusPublisher, NotificationSink>>,
}

pub(crate) struct PluginLifecycleInner<RuntimeLauncher, StatusPublisher, NotificationSink>
where
    RuntimeLauncher: PluginRuntimeLauncher,
{
    pub(crate) state: RwLock<LifecycleState<RuntimeLauncher::Runtime>>,
    scan_lock: AsyncMutex<()>,
    operation_locks: Mutex<BTreeMap<PluginId, Arc<AsyncMutex<()>>>>,
    pending_uninstall_cleanup: Mutex<Vec<StagedUninstall>>,
    pending_runtime_stops: tokio::sync::Mutex<Vec<(PluginId, RuntimeLauncher::Runtime)>>,
    pub(crate) launcher: RuntimeLauncher,
    pub(crate) publisher: StatusPublisher,
    pub(crate) sink: NotificationSink,
    pub(crate) data_directories: PluginDataDirectories,
    /// The host-managed `plugins/logs` tree, a sibling of plugin data that storage cannot reach.
    pub(crate) log_directories: PluginLogDirectories,
    pub(crate) configuration: ConfigurationService,
    /// Per-plugin persisted log levels, published live to every running generation.
    pub(crate) log_levels: PluginLogLevels,
    /// Per-plugin redaction registry, reset at each generation and published as live matchers.
    pub(crate) redactions: RedactionRegistry,
    /// Identity of this host run, stamped on every plugin log record beside the generation.
    ///
    /// Generations restart from one whenever the host does; without a session id two records
    /// from different host runs of the same plugin could carry the same generation.
    pub(crate) host_session_id: String,
    surface_closer: SurfaceCloserSlot,
    /// Classifies each plugin's origin afresh for every projection to the contract.
    ///
    /// A trait object rather than a fourth type parameter: it is consulted once per query, never
    /// on a hot path, and threading another generic through every lifecycle impl block would buy
    /// nothing measurable.
    origins: Arc<dyn PluginOriginSource>,
    pub(crate) config: PluginLifecycleConfig,
}

impl<RuntimeLauncher, StatusPublisher, NotificationSink>
    PluginLifecycle<RuntimeLauncher, StatusPublisher, NotificationSink>
where
    RuntimeLauncher: PluginRuntimeLauncher,
    StatusPublisher: PluginStatusPublisher,
    NotificationSink: PluginNotificationSink,
{
    /// Scans installed packages once and composes the process-local lifecycle dependencies.
    pub fn open(
        config: PluginLifecycleConfig,
        launcher: RuntimeLauncher,
        publisher: StatusPublisher,
        sink: NotificationSink,
        origins: impl PluginOriginSource,
    ) -> Result<Self, PluginLifecycleError> {
        let manager = PluginManager::discover(&config.data_directory);
        // Discovery drops unusable packages silently, so startup is the only place an operator can
        // learn that an installed package never became a plugin.
        for issue in manager.discovery_issues() {
            ora_warn!(
                path = %issue.path().display(),
                issue_kind = issue.kind().as_str(),
                field_path = issue.field_path().unwrap_or(""),
                reason = issue.message(),
                "installed plugin manifest skipped during discovery"
            );
        }
        let installed = manager.installed_plugins().to_vec();
        let managed_by_id = initial_managed_state(&installed);

        Ok(Self {
            inner: Arc::new(PluginLifecycleInner {
                state: RwLock::new(LifecycleState::new(installed, managed_by_id)),
                scan_lock: AsyncMutex::new(()),
                operation_locks: Mutex::new(BTreeMap::new()),
                pending_uninstall_cleanup: Mutex::new(Vec::new()),
                pending_runtime_stops: tokio::sync::Mutex::new(Vec::new()),
                launcher,
                publisher,
                sink,
                data_directories: PluginDataDirectories::new(&config.data_directory),
                log_directories: PluginLogDirectories::new(&config.data_directory),
                configuration: ConfigurationService::new(config.data_directory.clone()),
                log_levels: PluginLogLevels::open(&config.data_directory),
                redactions: RedactionRegistry::default(),
                host_session_id: uuid::Uuid::new_v4().to_string(),
                surface_closer: SurfaceCloserSlot::default(),
                origins: Arc::new(origins),
                config,
            }),
        })
    }

    /// Installs the host component that closes a plugin's surfaces before its process stops.
    ///
    /// Surfaces are owned by the desktop shell, which exists only after the backend (and this
    /// lifecycle) has been constructed, so the closer arrives late rather than at `open`.
    pub fn set_surface_closer(&self, closer: impl SurfaceCloser) {
        self.inner.surface_closer.install(closer);
    }

    /// Returns the per-plugin data directory manager shared with the surface layer.
    pub fn plugin_data_directories(&self) -> &PluginDataDirectories {
        &self.inner.data_directories
    }

    /// Returns the shared redaction registry, so delivery sites register a value before handing
    /// it to a plugin and the plugin-log pipeline redacts with the same registry (ADR D2).
    pub fn redaction_registry(&self) -> RedactionRegistry {
        self.inner.redactions.clone()
    }

    /// Returns the effective plugin log level of one plugin identity.
    ///
    /// The setting belongs to the identity, not to an installed package, so an unknown or
    /// uninstalled id simply reports the default rather than failing.
    pub fn plugin_log_level(
        &self,
        plugin_id: &str,
    ) -> Result<PluginLogLevelState, PluginLifecycleError> {
        Ok(self.inner.log_levels.state(&parse_request_id(plugin_id)?))
    }

    /// Returns the active plugin log file of one installed plugin without touching the disk.
    ///
    /// Only the host resolves this path: the plugin never learns it, and an export copies the
    /// file rather than exposing the directory, so the file may not exist yet if the plugin
    /// has never produced a record.
    pub fn plugin_log_file(&self, plugin_id: &str) -> Result<PathBuf, PluginLifecycleError> {
        let id = parse_request_id(plugin_id)?;
        self.require_installed(&id)?;
        Ok(self
            .inner
            .log_directories
            .path_for(&id)
            .join(ACTIVE_LOG_FILE_NAME))
    }

    /// Persists a new plugin log level and applies it to the plugin's running generation.
    ///
    /// Persistence comes first: if it fails nothing changes and the error is returned, so a
    /// caller never reports a level the next start would not honor. The update runs under the
    /// plugin's operation lock, which is what orders it against an uninstall: a delete-data
    /// uninstall that has committed leaves the identity uninstalled, so a late update is refused
    /// instead of recreating the setting it just cleared.
    pub async fn set_plugin_log_level(
        &self,
        plugin_id: &str,
        level: LogLevel,
    ) -> Result<PluginLogLevelState, PluginLifecycleError> {
        let id = parse_request_id(plugin_id)?;
        let _operation = self.acquire_operation(&id).await;
        self.require_installed(&id)?;
        self.inner.log_levels.set(&id, level).map_err(|source| {
            PluginLifecycleError::LogLevelPersistence {
                plugin_id: plugin_id.to_string(),
                source,
            }
        })
    }

    /// Returns the cached installed snapshot, reading current configuration summaries from disk.
    ///
    /// Package identity stays cached until an explicit scan; configuration completeness is not,
    /// because a later editor save would otherwise leave the list showing a stale Available state.
    pub fn list_installed_plugins(&self) -> ListInstalledPluginsResponse {
        let origins = self.inner.origins.plugin_origins();
        let state = self.read_state();
        ListInstalledPluginsResponse {
            plugins: state
                .installed
                .iter()
                .map(|plugin| {
                    discovered_plugin_contract(
                        plugin,
                        state
                            .managed(&plugin.id)
                            .unwrap_or(&ManagedPluginState::Stopped),
                        &self.inner.configuration,
                        &origins,
                    )
                })
                .collect(),
        }
    }

    /// Returns the package root that owns one installed plugin's immutable declaration.
    pub fn installed_package_root(&self, plugin_id: &str) -> Result<PathBuf, PluginLifecycleError> {
        self.require_installed(&parse_request_id(plugin_id)?)
            .map(|plugin| plugin.package_root)
    }

    /// Returns one installed package from the cached discovery snapshot, if present.
    pub fn installed_plugin(&self, plugin_id: &PluginId) -> Option<DiscoveredPlugin> {
        self.read_state()
            .installed
            .iter()
            .find(|plugin| plugin.id == *plugin_id)
            .cloned()
    }

    /// Starts an installed plugin asynchronously and returns its immediate starting state.
    pub async fn activate_plugin(
        &self,
        request: ActivatePluginRequest,
    ) -> Result<ActivatePluginResponse, PluginLifecycleError> {
        let plugin_id = parse_request_id(&request.plugin_id)?;
        let operation = self.acquire_operation(&plugin_id).await;
        let plugin = self.require_installed(&plugin_id)?;
        if !has_valid_configuration_declaration(&plugin) {
            return Err(PluginLifecycleError::InvalidConfigurationDeclaration {
                plugin_id: request.plugin_id.clone(),
            });
        }
        // A webview plugin is configuration only; activating it would launch nothing and then
        // report a failure the user cannot act on.
        if plugin.contributes.entrypoint().is_none() {
            return Err(PluginLifecycleError::NoProcess {
                plugin_id: request.plugin_id,
            });
        }
        // Snapshot the origins before the state lock: reading the binding store is a display
        // query that must not hold the global write lock while the SQLite pool is busy.
        let origins = self.inner.origins.plugin_origins();
        let (attempt, response) = {
            let mut state = self.write_state();
            let attempt = state.next_attempt;
            state.next_attempt = state.next_attempt.wrapping_add(1);
            match state.managed(&plugin_id) {
                None => {
                    return Err(PluginLifecycleError::PluginNotFound {
                        plugin_id: request.plugin_id,
                    });
                }
                Some(
                    managed @ (ManagedPluginState::Starting { .. }
                    | ManagedPluginState::Running { .. }),
                ) => {
                    return Ok(ActivatePluginResponse {
                        plugin: discovered_plugin_contract(
                            &plugin,
                            managed,
                            &self.inner.configuration,
                            &origins,
                        ),
                    });
                }
                Some(ManagedPluginState::Stopped) | Some(ManagedPluginState::Failed { .. }) => {
                    let starting = ManagedPluginState::Starting { attempt };
                    let response = ActivatePluginResponse {
                        plugin: discovered_plugin_contract(
                            &plugin,
                            &starting,
                            &self.inner.configuration,
                            &origins,
                        ),
                    };
                    state.set_managed(&plugin_id, starting);
                    (attempt, response)
                }
            }
        };
        self.inner.publisher.publish_status_changed(&plugin_id);

        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            complete_launch(inner, plugin_id, plugin, attempt, operation).await;
        });

        Ok(response)
    }

    /// Closes surfaces and stops one runtime while leaving the plugin available.
    pub async fn stop_plugin(
        &self,
        request: StopPluginRequest,
    ) -> Result<StopPluginResponse, PluginLifecycleError> {
        let plugin_id = parse_request_id(&request.plugin_id)?;
        let _operation = self.acquire_operation(&plugin_id).await;
        let plugin = self.require_installed(&plugin_id)?;
        self.inner.surface_closer.close_all(&plugin_id).await;
        let running = {
            let mut state = self.write_state();
            match state.managed(&plugin_id) {
                Some(ManagedPluginState::Stopped) | None => None,
                // Launch normally owns this operation lock until Starting has resolved, so a
                // Starting or Failed plugin can be marked stopped without touching a process.
                Some(ManagedPluginState::Starting { attempt, .. }) => {
                    let attempt = *attempt;
                    state.set_managed(&plugin_id, ManagedPluginState::Stopped);
                    self.inner.redactions.end_generation(&plugin_id, attempt);
                    self.inner.publisher.publish_status_changed(&plugin_id);
                    None
                }
                Some(ManagedPluginState::Failed { .. }) => {
                    state.set_managed(&plugin_id, ManagedPluginState::Stopped);
                    self.inner.publisher.publish_status_changed(&plugin_id);
                    None
                }
                Some(ManagedPluginState::Running { attempt, runtime }) => {
                    Some((*attempt, runtime.clone()))
                }
            }
        };

        if let Some((attempt, runtime)) = running {
            runtime
                .stop()
                .await
                .map_err(|source| PluginLifecycleError::RuntimeStop {
                    plugin_id: request.plugin_id,
                    source,
                })?;
            transition_to_stopped(Arc::clone(&self.inner), plugin_id.clone(), attempt);
        }

        // Snapshot the origins before the state lock, as activate and the installed list do.
        let origins = self.inner.origins.plugin_origins();
        let state = self.read_state();
        let managed = state
            .managed(&plugin_id)
            .unwrap_or(&ManagedPluginState::Stopped);
        Ok(StopPluginResponse {
            plugin: discovered_plugin_contract(
                &plugin,
                managed,
                &self.inner.configuration,
                &origins,
            ),
        })
    }

    /// Closes surfaces and stops the runtime before removing the package and data.
    pub async fn uninstall_plugin(
        &self,
        request: UninstallPluginRequest,
    ) -> Result<UninstallPluginResponse, PluginLifecycleError> {
        let (response, ()) = self.uninstall_plugin_with(request, |_| ()).await?;
        Ok(response)
    }

    /// Reconciles caller-owned contributions after uninstall commits and before publishing status.
    /// Returns the callback result separately so a projection failure cannot hide the committed
    /// uninstall from other windows.
    pub async fn uninstall_plugin_with<T>(
        &self,
        request: UninstallPluginRequest,
        reconcile: impl FnOnce(&PluginId) -> T,
    ) -> Result<(UninstallPluginResponse, T), PluginLifecycleError> {
        let plugin_id = parse_request_id(&request.plugin_id)?;
        let _operation = self.acquire_operation(&plugin_id).await;
        self.retry_pending_runtime_stops(Some(&plugin_id)).await?;

        // Surfaces close before the process stops and before the package disappears, all under
        // the same operation lock, so "uninstall while open" needs no extra coordination.
        self.inner.surface_closer.close_all(&plugin_id).await;
        let stopped_attempt = if let Some((attempt, runtime)) = self.running_runtime(&plugin_id) {
            runtime
                .stop()
                .await
                .map_err(|source| PluginLifecycleError::RuntimeStop {
                    plugin_id: request.plugin_id.clone(),
                    source,
                })?;
            Some(attempt)
        } else {
            None
        };

        let staged = (|| {
            // The stop above returned only after the generation's log teardown, but a writer that
            // missed its deadline is still running and still holds the file. Deleting data moves the
            // log directory, so that writer must be proven gone first; otherwise the uninstall would
            // report success while lines keep landing in a moved (soon deleted) directory.
            if matches!(request.data_disposition, PluginDataDisposition::Delete) {
                self.inner
                    .log_directories
                    .confirm_writer_released(&plugin_id)
                    .map_err(|source| PluginLifecycleError::LogWriterActive {
                        plugin_id: request.plugin_id.clone(),
                        source,
                    })?;
            }

            let staged = stage_uninstall(
                &self.inner.config.data_directory,
                &plugin_id,
                request.data_disposition,
            )?;
            // The log level follows the data disposition: deleting data means the identity starts
            // over on reinstall. It is cleared while the trees are still only staged, so a failed
            // clear rolls package, data, and logs back to their exact paths and the setting stays;
            // nothing is then reported as cleaned up.
            if matches!(request.data_disposition, PluginDataDisposition::Delete)
                && let Err(source) = self.inner.log_levels.clear(&plugin_id)
            {
                if let Err(rollback_error) = staged.rollback() {
                    ora_warn!(
                        plugin_id = %request.plugin_id,
                        %source,
                        %rollback_error,
                        "plugin log level clear failed and the staged uninstall could not be rolled back"
                    );
                    return Err(rollback_error);
                }
                return Err(PluginLifecycleError::LogLevelPersistence {
                    plugin_id: request.plugin_id.clone(),
                    source,
                });
            }
            Ok(staged)
        })()
        .inspect_err(|_| {
            // A failed filesystem operation leaves the package available with its runtime stopped.
            if let Some(attempt) = stopped_attempt {
                transition_to_stopped(Arc::clone(&self.inner), plugin_id.clone(), attempt);
            }
        })?;
        let projection = self.finish_removal(&plugin_id, /*survivor*/ None, reconcile);

        if let Err(error) = staged.cleanup() {
            ora_warn!(
                plugin_id = %request.plugin_id,
                %error,
                "plugin uninstall committed but staging cleanup will be retried"
            );
            self.inner
                .pending_uninstall_cleanup
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(staged);
        }
        let namespace_root = ora_plugin_manager::installed_root(&self.inner.config.data_directory)
            .join(plugin_id.namespace());
        remove_empty_namespace_directory(&namespace_root);
        if matches!(request.data_disposition, PluginDataDisposition::Delete)
            && let Some(namespace_root) = self.inner.log_directories.path_for(&plugin_id).parent()
        {
            remove_empty_namespace_directory(namespace_root);
        }

        Ok((
            UninstallPluginResponse {
                plugin_id: request.plugin_id,
            },
            projection,
        ))
    }

    /// Loads one installed package from the cached discovery snapshot or fails with not-found.
    fn require_installed(
        &self,
        plugin_id: &PluginId,
    ) -> Result<DiscoveredPlugin, PluginLifecycleError> {
        self.installed_plugin(plugin_id)
            .ok_or_else(|| PluginLifecycleError::PluginNotFound {
                plugin_id: plugin_id.to_string(),
            })
    }

    /// Reconciles a proven absent package for a collection uninstall without staging disk data.
    pub async fn reconcile_absent_plugin<T>(
        &self,
        plugin_id: &PluginId,
        reconcile: impl FnOnce(&PluginId) -> T,
    ) -> Result<T, PluginLifecycleError> {
        let _operation = self.acquire_operation(plugin_id).await;
        self.retry_pending_runtime_stops(Some(plugin_id)).await?;
        let data_dir = &self.inner.config.data_directory;
        let discovery = ora_plugin_manager::PluginManager::discover(data_dir);
        if discovery.package_blocker(data_dir, plugin_id).is_some()
            || discovery
                .installed_plugins()
                .iter()
                .any(|plugin| &plugin.id == plugin_id)
        {
            return Err(PluginLifecycleError::UninstallStaging {
                path: ora_plugin_manager::installed_root(data_dir)
                    .join(plugin_id.namespace())
                    .join(plugin_id.name()),
                source: std::io::Error::other("package is no longer confirmed missing or invalid"),
            });
        }
        self.inner.surface_closer.close_all(plugin_id).await;
        if let Some((_, runtime)) = self.running_runtime(plugin_id) {
            runtime
                .stop()
                .await
                .map_err(|source| PluginLifecycleError::RuntimeStop {
                    plugin_id: plugin_id.canonical(),
                    source,
                })?;
        }
        Ok(self.finish_removal(plugin_id, /*survivor*/ None, reconcile))
    }

    /// Clears the cached package and publishes its invalidation after contribution reconciliation.
    fn finish_removal<T>(
        &self,
        plugin_id: &PluginId,
        survivor: Option<DiscoveredPlugin>,
        reconcile: impl FnOnce(&PluginId) -> T,
    ) -> T {
        let attempt = {
            let mut state = self.write_state();
            let attempt = match state.managed(plugin_id) {
                Some(
                    ManagedPluginState::Starting { attempt, .. }
                    | ManagedPluginState::Running { attempt, .. },
                ) => Some(*attempt),
                _ => None,
            };
            state.installed.retain(|plugin| &plugin.id != plugin_id);
            state.remove_managed(plugin_id);
            if let Some(survivor) = survivor {
                state.installed.push(survivor);
                state
                    .installed
                    .sort_by(|left, right| left.id.cmp(&right.id));
            }
            attempt
        };
        if let Some(attempt) = attempt {
            self.inner.redactions.end_generation(plugin_id, attempt);
        }
        let result = reconcile(plugin_id);
        self.inner.publisher.publish_status_changed(plugin_id);
        result
    }

    /// Returns the running attempt and runtime handle of one plugin, if it is running.
    fn running_runtime(&self, plugin_id: &PluginId) -> Option<(u64, RuntimeLauncher::Runtime)> {
        let state = self.read_state();
        match state.managed(plugin_id) {
            Some(ManagedPluginState::Running { attempt, runtime }) => {
                Some((*attempt, runtime.clone()))
            }
            // Launch normally owns the operation lock until Starting has resolved.
            Some(ManagedPluginState::Stopped)
            | Some(ManagedPluginState::Starting { .. })
            | Some(ManagedPluginState::Failed { .. })
            | None => None,
        }
    }

    /// Confirms cleanup before an exit observer drops the active runtime state.
    /// Called under the identity's operation lock; stale observers leave newer instances alone.
    async fn retain_unconfirmed_runtime(&self, id: &PluginId, attempt: u64) {
        if let Some((current, runtime)) = self.running_runtime(id)
            && current == attempt
            && let Err(error) = runtime.stop().await
        {
            ora_warn!(plugin_id = %id, %error, "runtime exit left cleanup pending");
            self.inner
                .pending_runtime_stops
                .lock()
                .await
                .push((id.clone(), runtime));
        }
    }

    /// Acquires the independent queue associated with one plugin identifier.
    async fn acquire_operation(&self, plugin_id: &PluginId) -> OwnedMutexGuard<()> {
        let operation_lock = {
            let mut locks = self
                .inner
                .operation_locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Arc::clone(
                locks
                    .entry(plugin_id.clone())
                    .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };

        operation_lock.lock_owned().await
    }

    /// Reads lifecycle state while recovering from a panicked thread's poisoned guard.
    fn read_state(&self) -> RwLockReadGuard<'_, LifecycleState<RuntimeLauncher::Runtime>> {
        self.inner
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Mutates lifecycle state while recovering from a panicked thread's poisoned guard.
    fn write_state(&self) -> RwLockWriteGuard<'_, LifecycleState<RuntimeLauncher::Runtime>> {
        self.inner
            .state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Removes an empty namespace directory while retaining unexpected filesystem failures in logs.
fn remove_empty_namespace_directory(path: &Path) {
    if let Err(error) = std::fs::remove_dir(path)
        && !matches!(
            error.kind(),
            std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
        )
    {
        ora_warn!(path = %path.display(), %error, "could not remove empty plugin namespace directory");
    }
}

/// Keeps every launch path aligned with installation declaration validity.
pub(crate) fn has_valid_configuration_declaration(plugin: &DiscoveredPlugin) -> bool {
    !matches!(
        plugin.configuration_declaration,
        PluginConfigurationDeclarationValidity::Invalid { .. }
    )
}

/// Parses the canonical plugin id carried by a request.
///
/// A malformed id is reported as not found rather than as a distinct error: from the caller's
/// point of view no installed plugin answers to that spelling, and the error contract stays the
/// one the frontend already handles.
fn parse_request_id(plugin_id: &str) -> Result<PluginId, PluginLifecycleError> {
    PluginId::parse(plugin_id).map_err(|_| PluginLifecycleError::PluginNotFound {
        plugin_id: plugin_id.to_string(),
    })
}

#[cfg(test)]
mod childprocess_tests;
#[cfg(test)]
mod data_plane_tests;
#[cfg(test)]
mod log_directory_tests;
#[cfg(test)]
mod log_level_tests;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;
