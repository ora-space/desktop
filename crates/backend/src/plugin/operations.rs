//! Public plugin use cases, including reconciliation of the process-local agent set.

use super::{ImportedPlugin, InstalledPackage, PluginApi, UpdatedPackage};
use crate::BackendError;
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::ErrorClassification;
use crate::plugin_gateway::PluginGateway;
use crate::session_setup::SessionMcpHost;
use crate::workflow::{MarketplaceWorkflowImport, WorkflowImport};
use ora_application::{
    MarketplaceImportOperation, MarketplaceWorkflowDocument, WorkflowDocumentSource,
};
use ora_contracts::*;
use ora_domain::PluginId;
use ora_plugin_asset::LogoAssetRoot;
use ora_utils::http::ProgressCallback;
use std::path::PathBuf;
use std::sync::Arc;

mod default_installs;
mod mutation_locks;
mod pack_uninstall;
mod workflow_import_log;

use mutation_locks::{MutationGuard, MutationLocks};

#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod install_tests;
#[cfg(test)]
mod tests;

use workflow_import_log::{WorkflowImportOperation, log_local_import, log_marketplace_import};

/// Keeps supervision suspended through package mutation and reconciles on every exit path.
pub(super) struct SuspendedAgents<'a> {
    runtime: &'a AgentRuntimeManager,
    members: Vec<String>,
}

impl<'a> SuspendedAgents<'a> {
    pub(super) async fn retire(
        runtime: &'a AgentRuntimeManager,
        members: Vec<String>,
    ) -> Result<Self, BackendError> {
        let mut guard = Self {
            runtime,
            members: Vec::with_capacity(members.len()),
        };
        for member in members {
            ora_logging::ora_debug!(plugin_id = %member, "suspending plugin agent for package mutation");
            runtime.suspend_plugin_agent(&member);
            guard.members.push(member.clone());
            runtime.retire_plugin_agent(&member).await?;
        }
        Ok(guard)
    }
}

impl Drop for SuspendedAgents<'_> {
    fn drop(&mut self) {
        for member in &self.members {
            self.runtime.resume_plugin_agent(member);
        }
        self.runtime.sync_plugin_agents();
    }
}

/// Renders one lifecycle level state in the closed wire vocabulary.
fn plugin_log_level_response(
    plugin_id: String,
    state: ora_plugin_lifecycle::PluginLogLevelState,
) -> PluginLogLevelResponse {
    PluginLogLevelResponse {
        plugin_id,
        level: match state.level {
            ora_logging::LogLevel::Trace => RuntimeLogLevel::Trace,
            ora_logging::LogLevel::Debug => RuntimeLogLevel::Debug,
            ora_logging::LogLevel::Info => RuntimeLogLevel::Info,
            ora_logging::LogLevel::Warn => RuntimeLogLevel::Warn,
            ora_logging::LogLevel::Error => RuntimeLogLevel::Error,
        },
        configured: state.configured,
        read_only_path: state
            .read_only_path
            .map(|path| path.to_string_lossy().into_owned()),
    }
}

/// Converts a validated contract level into the shared logging vocabulary.
fn internal_log_level(level: RuntimeLogLevel) -> ora_logging::LogLevel {
    match level {
        RuntimeLogLevel::Trace => ora_logging::LogLevel::Trace,
        RuntimeLogLevel::Debug => ora_logging::LogLevel::Debug,
        RuntimeLogLevel::Info => ora_logging::LogLevel::Info,
        RuntimeLogLevel::Warn => ora_logging::LogLevel::Warn,
        RuntimeLogLevel::Error => ora_logging::LogLevel::Error,
    }
}

/// Owns plugin operations and their runtime coordination without exposing host internals.
#[derive(Clone)]
pub struct Plugins {
    host: Arc<PluginApi>,
    mutation: Arc<MutationLocks>,
    agent_runtime: Arc<AgentRuntimeManager>,
    workflow_import: Arc<WorkflowImport>,
    marketplace_workflow_import: Arc<MarketplaceWorkflowImport>,
}

impl Plugins {
    /// Substitute only the network transfer for an offline marketplace integration test.
    #[cfg(feature = "test-support")]
    pub fn use_local_marketplace_release(&self, plugin_id: &str, artifact: PathBuf) {
        self.host.use_local_marketplace_release(plugin_id, artifact);
    }

    pub(crate) fn new(
        host: Arc<PluginApi>,
        agent_runtime: Arc<AgentRuntimeManager>,
        workflow_import: Arc<WorkflowImport>,
        marketplace_workflow_import: Arc<MarketplaceWorkflowImport>,
    ) -> Self {
        Self {
            host,
            mutation: Arc::default(),
            agent_runtime,
            workflow_import,
            marketplace_workflow_import,
        }
    }

    /// Claims all involved identifiers atomically before touching runtime or package state.
    fn begin_mutation(&self, ids: Vec<String>) -> Result<MutationGuard, BackendError> {
        self.mutation.claim(ids)
    }

    /// Claims a pack and its complete journal membership, rechecking after admission because
    /// an installation could have committed a different set while the journal was read.
    fn begin_uninstall(&self, plugin_id: &str) -> Result<MutationGuard, BackendError> {
        let keys = || -> Result<Vec<String>, BackendError> {
            let mut ids = vec![plugin_id.to_owned()];
            if let Some(record) = self.host.pack_installation(plugin_id)? {
                ids.extend(record.members.into_iter().map(|member| member.member_id));
            }
            Ok(ids)
        };
        for _ in 0..2 {
            let guard = self.begin_mutation(keys()?)?;
            if guard.covers(&keys()?) {
                return Ok(guard);
            }
        }
        Err(BackendError::new(
            ErrorClassification::Conflict,
            PublicError::PluginOperationBusy(EmptyErrorParams {}),
            "pack membership changed during mutation admission",
        ))
    }

    /// Returns the plugin data-plane gateway the desktop surface layer drives.
    pub fn gateway(&self) -> Arc<PluginGateway> {
        Arc::new(PluginGateway::new(Arc::clone(&self.host)))
    }

    /// Returns every recorded pack installation with its reconciled member states.
    pub fn list_pack_installations(
        &self,
        _request: ListPackInstallationsRequest,
    ) -> Result<ListPackInstallationsResponse, BackendError> {
        Ok(ListPackInstallationsResponse {
            packs: self.host.list_pack_installations()?,
        })
    }

    /// Returns the ownership-aware uninstall plan for one pack id, absent for ordinary plugins.
    pub fn pack_uninstall_plan(
        &self,
        request: PackUninstallPlanRequest,
    ) -> Result<PackUninstallPlanResponse, BackendError> {
        Ok(PackUninstallPlanResponse {
            plan: self.host.pack_uninstall_plan(&request.plugin_id)?,
        })
    }

    /// Returns the cached installed-plugin snapshot without rescanning the filesystem.
    pub fn list_installed(
        &self,
        request: ListInstalledPluginsRequest,
    ) -> Result<ListInstalledPluginsResponse, BackendError> {
        Ok(self.host.list(request))
    }

    /// Returns one typed Plugin Configuration editor snapshot.
    pub fn get_configuration(
        &self,
        request: GetPluginConfigurationRequest,
    ) -> Result<GetPluginConfigurationResponse, BackendError> {
        self.host.get_configuration(request)
    }

    /// Persists one revision-checked Plugin Configuration replacement.
    pub fn save_configuration(
        &self,
        request: SavePluginConfigurationRequest,
    ) -> Result<SavePluginConfigurationResponse, BackendError> {
        let plugin_id = PluginId::parse(&request.plugin_id).ok();
        let response = self.host.save_configuration(request)?;
        // A save publishes a new configuration revision, so every result on the previous revision
        // is stale immediately; a member that is now complete is re-probed once.
        if let Some(plugin_id) = plugin_id {
            self.refresh_mcp_health(plugin_id);
        }
        Ok(response)
    }

    /// Executes an explicit Reset All or damaged-data recovery operation.
    pub fn reset_configuration(
        &self,
        request: ResetPluginConfigurationRequest,
    ) -> Result<ResetPluginConfigurationResponse, BackendError> {
        let plugin_id = PluginId::parse(&request.plugin_id).ok();
        let response = self.host.reset_configuration(request)?;
        // Clearing settings changes the revision or removes eligibility; either way the old health
        // result may not be presented any more.
        if let Some(plugin_id) = plugin_id {
            self.refresh_mcp_health(plugin_id);
        }
        Ok(response)
    }

    /// Returns the directory one plugin's icon candidates are served from under `root`.
    ///
    /// The icon protocol needs a root, not a file: the URL names which of the two directories it
    /// means, the plugin, the theme role and the extension, and the handler builds the candidate
    /// filename itself from those closed sets. A root that holds nothing for this id reads as
    /// `None` and the request is refused, without consulting the other root.
    pub fn logo_directory(&self, root: LogoAssetRoot, plugin_id: &PluginId) -> Option<PathBuf> {
        self.host.logo_directory(root, plugin_id)
    }

    /// Returns the cached marketplace registry index used to populate plugin discovery.
    pub fn list_available(
        &self,
        request: ListAvailablePluginsRequest,
    ) -> Result<ListAvailablePluginsResponse, BackendError> {
        self.host.list_available_plugins(request)
    }

    /// Returns every configured marketplace source in precedence order.
    pub fn list_sources(
        &self,
        request: ListMarketplaceSourcesRequest,
    ) -> Result<ListMarketplaceSourcesResponse, BackendError> {
        self.host.list_marketplace_sources(request)
    }

    /// Adds one marketplace source after validating and persisting it.
    pub fn add_source(
        &self,
        request: AddMarketplaceSourceRequest,
    ) -> Result<AddMarketplaceSourceResponse, BackendError> {
        self.host.add_marketplace_source(request)
    }

    /// Removes one marketplace source by URL after persisting the new ordering.
    pub fn delete_source(
        &self,
        request: DeleteMarketplaceSourceRequest,
    ) -> Result<DeleteMarketplaceSourceResponse, BackendError> {
        self.host.delete_marketplace_source(request)
    }

    /// Replaces the editable fields of one marketplace source after persisting them.
    pub fn update_source(
        &self,
        request: UpdateMarketplaceSourceRequest,
    ) -> Result<UpdateMarketplaceSourceResponse, BackendError> {
        self.host.update_marketplace_source(request)
    }

    /// Pulls the marketplace source and rebuilds the cache used by plugin discovery.
    ///
    /// A rebuild already in flight answers this request from the cached index instead of running
    /// a second identical one.
    pub fn sync_available(
        &self,
        request: SyncAvailablePluginsRequest,
    ) -> Result<SyncAvailablePluginsResponse, BackendError> {
        self.host.sync_available_plugins(request)
    }

    /// Admits one automatic rebuild, or reports that another rebuild already covers it.
    ///
    /// Automatic rebuilds are announced to the user before they start, so they claim admission
    /// and run as two steps: an announcement can then never describe work that was discarded.
    /// Dropping the returned value without running it releases the slot untouched.
    pub fn admit_auto_sync(&self) -> Option<AdmittedSync<'_>> {
        self.host.try_begin_rebuild().map(|slot| AdmittedSync {
            host: self.host.as_ref(),
            _slot: slot,
        })
    }

    /// Reads the README one marketplace listing publishes for its detail page.
    pub fn read_readme(
        &self,
        request: ReadPluginReadmeRequest,
    ) -> Result<ReadPluginReadmeResponse, BackendError> {
        self.host.read_plugin_readme(request)
    }

    /// Explicitly rescans packages and reconciles process-local runtime state.
    pub async fn scan(
        &self,
        request: ScanPluginsRequest,
    ) -> Result<ScanPluginsResponse, BackendError> {
        let response = self.host.scan(request).await?;
        self.agent_runtime.sync_plugin_agents();
        Ok(response)
    }

    /// Starts one installed plugin and returns its immediate starting state.
    pub async fn activate(
        &self,
        request: ActivatePluginRequest,
    ) -> Result<ActivatePluginResponse, BackendError> {
        let _mutation = self.begin_mutation(vec![request.plugin_id.clone()])?;
        self.host
            .activate(request)
            .await
            .map_err(BackendError::from)
    }

    /// Stops one plugin process while leaving the installed plugin available.
    pub async fn stop(
        &self,
        request: StopPluginRequest,
    ) -> Result<StopPluginResponse, BackendError> {
        let _mutation = self.begin_mutation(vec![request.plugin_id.clone()])?;
        self.host.stop(request).await.map_err(BackendError::from)
    }

    /// Stops and removes one plugin package plus its process-local state.
    ///
    /// Pack removal uses the separate, snapshot-confirmed operation.
    pub async fn uninstall(
        &self,
        request: UninstallPluginRequest,
    ) -> Result<UninstallPluginResponse, BackendError> {
        let _mutation = self.begin_uninstall(&request.plugin_id)?;
        if self.host.pack_installation(&request.plugin_id)?.is_some() {
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "pack removal requires the dedicated uninstall operation",
            ));
        }
        let plugin_id = request.plugin_id.clone();
        let suspended =
            SuspendedAgents::retire(&self.agent_runtime, vec![plugin_id.clone()]).await?;
        let intent = self.record_uninstall(&plugin_id)?;
        // Deinitialization runs before the package is removed, and only when the user authorized
        // it: the command is the package's own program, and it can only run while the package is
        // still on disk. A Hook whose command fails still uninstalls (D8).
        if request.hook_execution_acknowledged {
            self.host.deinitialize_installed_hook(&plugin_id).await;
        }
        let result = self.host.uninstall(request).await;
        if let Some(intent) = intent {
            intent.finish(result.is_ok());
        }
        drop(suspended);
        let response = result?;
        // The package is gone, so no identity of it may keep presenting health.
        if let Ok(plugin_id) = PluginId::parse(&plugin_id) {
            self.host.mcp_health().invalidate_plugin(&plugin_id);
        }
        self.agent_runtime.sync_plugin_agents();
        Ok(response)
    }

    /// Resolves the active plugin log file the desktop export copies for one installed plugin.
    pub fn log_file_path(&self, plugin_id: &str) -> Result<PathBuf, BackendError> {
        Ok(self.host.lifecycle.plugin_log_file(plugin_id)?)
    }

    /// Reads the effective host-owned log level of one plugin identity.
    pub fn get_log_level(
        &self,
        request: GetPluginLogLevelRequest,
    ) -> Result<PluginLogLevelResponse, BackendError> {
        let state = self.host.lifecycle.plugin_log_level(&request.plugin_id)?;
        Ok(plugin_log_level_response(request.plugin_id, state))
    }

    /// Persists a plugin's log level and applies it to its running generation, if any.
    ///
    /// The lifecycle persists before it applies, so a returned error means nothing changed and
    /// the frontend must not show the requested level as current. The call is ordered against
    /// uninstalls of the same plugin by the lifecycle's per-plugin operation lock.
    pub async fn set_log_level(
        &self,
        request: SetPluginLogLevelRequest,
    ) -> Result<PluginLogLevelResponse, BackendError> {
        let state = self
            .host
            .lifecycle
            .set_plugin_log_level(&request.plugin_id, internal_log_level(request.level))
            .await?;
        Ok(plugin_log_level_response(request.plugin_id, state))
    }

    /// Installs a marketplace plugin by resolving its release manifest from the synced source and
    /// downloading, verifying, and extracting its package through the network-backed installer.
    ///
    /// The agent set is reconciled afterwards so the newly installed package supplies a reachable
    /// agent in this process rather than only after the next restart.
    pub async fn install(
        &self,
        request: InstallPluginRequest,
    ) -> Result<InstallPluginResponse, BackendError> {
        let release = self
            .host
            .resolve_marketplace_release(&request.plugin_id)
            .await?;
        let _mutation =
            self.begin_mutation(self.host.install_keys(&request.plugin_id, &release)?)?;
        let acknowledged = request.hook_execution_acknowledged;
        let plugin_id = PluginId::parse(&request.plugin_id).ok();
        let installed = self.host.install_package(request, release, None).await?;
        self.probe_installed_mcp(plugin_id);
        self.agent_runtime.sync_plugin_agents();
        self.initialize_hook_landed(&installed.plugin_id, &installed.outcome, acknowledged)
            .await;
        Ok(self.installed_package_response(installed))
    }

    /// Installs a marketplace plugin while forwarding download progress to a host callback.
    pub async fn install_with_progress(
        &self,
        request: InstallPluginRequest,
        progress: ProgressCallback,
    ) -> Result<InstallPluginResponse, BackendError> {
        let release = self
            .host
            .resolve_marketplace_release(&request.plugin_id)
            .await?;
        let _mutation =
            self.begin_mutation(self.host.install_keys(&request.plugin_id, &release)?)?;
        let acknowledged = request.hook_execution_acknowledged;
        let plugin_id = PluginId::parse(&request.plugin_id).ok();
        let installed = self
            .host
            .install_package(request, release, Some(progress))
            .await?;
        self.probe_installed_mcp(plugin_id);
        self.agent_runtime.sync_plugin_agents();
        self.initialize_hook_landed(&installed.plugin_id, &installed.outcome, acknowledged)
            .await;
        Ok(self.installed_package_response(installed))
    }

    /// Updates one installed marketplace plugin to the version its source publishes and
    /// reconciles the agent set afterwards.
    ///
    /// The agent set is reconciled so a replaced agent package supplies a reachable agent in this
    /// process rather than only after the next restart. The agent supervisor is suspended for the
    /// operation's duration: its respawn loop would otherwise re-attach to the version directory
    /// the update retires, and on Windows that directory handle blocks the replacement.
    pub async fn update(
        &self,
        request: UpdatePluginRequest,
    ) -> Result<UpdatePluginResponse, BackendError> {
        let _mutation = self.begin_mutation(vec![request.plugin_id.clone()])?;
        let plugin_id = request.plugin_id.clone();
        let acknowledged = request.hook_execution_acknowledged;
        let response = self.host.update(request, &self.agent_runtime).await?;
        // The exact package version is part of the health identity, so the replaced version's
        // result is dropped before the new version is probed once.
        if let Ok(plugin_id) = PluginId::parse(&plugin_id) {
            self.refresh_mcp_health(plugin_id);
        }
        self.agent_runtime.sync_plugin_agents();
        // Every update re-runs `init`, because only the tool knows whether the version it is
        // replacing needs its Agent configuration migrated (D2).
        if acknowledged {
            self.host.initialize_installed_hook(&plugin_id).await;
        }
        Ok(self.updated_package_response(response))
    }

    /// Updates one installed marketplace plugin while forwarding download progress to a host
    /// callback, reconciling the agent set on the same terms as an unobserved update.
    pub async fn update_with_progress(
        &self,
        request: UpdatePluginRequest,
        progress: ProgressCallback,
    ) -> Result<UpdatePluginResponse, BackendError> {
        let _mutation = self.begin_mutation(vec![request.plugin_id.clone()])?;
        let plugin_id = request.plugin_id.clone();
        let acknowledged = request.hook_execution_acknowledged;
        let response = self
            .host
            .update_with_progress(request, progress, &self.agent_runtime)
            .await?;
        if let Ok(plugin_id) = PluginId::parse(&plugin_id) {
            self.refresh_mcp_health(plugin_id);
        }
        self.agent_runtime.sync_plugin_agents();
        if acknowledged {
            self.host.initialize_installed_hook(&plugin_id).await;
        }
        Ok(self.updated_package_response(response))
    }

    /// Imports one local release archive, its workflow documents, and reconciles the agent set.
    ///
    /// The agent set is reconciled so the imported package supplies a reachable agent in this
    /// process rather than only after the next restart, and the package's MCP members are probed
    /// so their health reaches the plugin card without waiting for one. Workflow documents import
    /// only once the package is committed: a package that fails to install therefore creates no
    /// workflows, while a document that fails to import never removes the package that carried it.
    pub async fn import(
        &self,
        request: ImportPluginRequest,
    ) -> Result<ImportPluginResponse, BackendError> {
        let prepared = self.host.prepare_import(&request).await?;
        let mutation = Arc::new(self.begin_mutation(vec![prepared.id().canonical()])?);
        let replaces_agent = self
            .host
            .lifecycle
            .installed_plugin(prepared.id())
            .is_some_and(|installed| {
                installed.contributes.kind() == "agent" && prepared.version() > &installed.version
            });
        if !replaces_agent {
            return self
                .commit_local_import(
                    prepared,
                    request.hook_execution_acknowledged,
                    mutation,
                    false,
                )
                .await;
        }
        let plugins = self.clone();
        // The submitted import owns admission through both commit and finalization. Dropping
        // the request must not resume a retired owner while its package mutation is unfinished.
        tokio::spawn(async move {
            plugins
                .commit_local_import(
                    prepared,
                    request.hook_execution_acknowledged,
                    mutation,
                    true,
                )
                .await
        })
        .await
        .map_err(|error| BackendError::internal("failed to join plugin import task", error))?
    }

    async fn commit_local_import(
        &self,
        prepared: ora_plugin_manager::PreparedLocalInstall,
        acknowledged: bool,
        mutation: Arc<MutationGuard>,
        replaces_agent: bool,
    ) -> Result<ImportPluginResponse, BackendError> {
        let id = prepared.id().canonical();
        let suspended = if replaces_agent {
            let guard = SuspendedAgents::retire(&self.agent_runtime, vec![id.clone()]).await?;
            self.host
                .lifecycle
                .stop_plugin(StopPluginRequest { plugin_id: id })
                .await?;
            Some(guard)
        } else {
            None
        };
        let commit_guard = Arc::clone(&mutation);
        let committed = tokio::task::spawn_blocking(move || {
            let _guard = commit_guard;
            prepared.commit()
        })
        .await
        .map_err(|error| BackendError::internal("failed to join plugin import task", error))?
        .map_err(|error| {
            super::marketplace::map_install_error("failed to import plugin archive", error)
        })?;
        let ImportedPlugin {
            plugin_id,
            outcome,
            workflow_documents,
        } = self.host.finalize_import(committed).await?;
        drop(suspended);
        self.probe_installed_mcp(PluginId::parse(&plugin_id).ok());
        self.agent_runtime.sync_plugin_agents();
        self.initialize_hook_landed(&plugin_id, &outcome, acknowledged)
            .await;
        let workflows = self.workflow_import.handle(workflow_documents);
        let response = ImportPluginResponse {
            plugin_id,
            outcome,
            workflows,
        };
        log_local_import(&response.plugin_id, &response.workflows);
        Ok(response)
    }

    /// Builds an install response that reports the installed package's document outcomes.
    ///
    /// The installation outcome and the per-document outcomes stay separate on purpose: a
    /// document that could not be imported must never turn a successful installation into a failed
    /// one, and a successful installation must never claim every document was imported. The
    /// installation is what opens a new cycle, so a copy the user deleted in an earlier cycle is
    /// considered for recovery here rather than in the upgrade or retry responses. A successful
    /// pack run also revisits the marketplace workflow members it skipped inside their running
    /// cycle, with the same retry rules as an installed member's card. Every outcome of the
    /// install — newly installed members and skipped-member retries alike — is logged as one
    /// install operation, so the skipped members' results are not missing from the host log.
    fn installed_package_response(&self, installed: InstalledPackage) -> InstallPluginResponse {
        let mut workflows = self.marketplace_workflow_import.handle(
            MarketplaceImportOperation::Install,
            marketplace_documents(installed.workflow_documents),
        );
        workflows.extend(self.marketplace_workflow_import.handle(
            MarketplaceImportOperation::Retry,
            marketplace_documents(installed.skipped_member_workflow_documents),
        ));
        let response = InstallPluginResponse {
            plugin_id: installed.plugin_id,
            outcome: installed.outcome,
            workflows,
        };
        log_marketplace_import(
            WorkflowImportOperation::Install,
            &response.plugin_id,
            &response.workflows,
        );
        response
    }

    /// Builds an update response that reports the new version's document outcomes.
    ///
    /// An upgrade stays inside the running install cycle: it re-judges unrecorded paths and name
    /// conflicts, but it keeps every copy the user deleted rather than restoring it here.
    fn updated_package_response(&self, updated: UpdatedPackage) -> UpdatePluginResponse {
        let workflows = self.marketplace_workflow_import.handle(
            MarketplaceImportOperation::Update,
            marketplace_documents(updated.workflow_documents),
        );
        let response = UpdatePluginResponse {
            plugin_id: updated.plugin_id,
            workflows,
        };
        log_marketplace_import(
            WorkflowImportOperation::Update,
            &response.plugin_id,
            &response.workflows,
        );
        response
    }

    /// Retries the workflow document import of one installed plugin.
    ///
    /// This is the explicit action on an installed plugin card, not a second installation: it
    /// reconsiders the document paths without a surviving copy, so unrecorded and conflict-skipped
    /// paths are tried again while a surviving copy stays skipped. A copy the user deleted during
    /// the running cycle keeps its deletion and is reported as such; uninstall and install is the
    /// recovery for it. A pack's workflow member is retried through its own card, which is why the
    /// request names a member.
    pub fn retry_workflow_import(
        &self,
        request: RetryWorkflowImportRequest,
    ) -> Result<RetryWorkflowImportResponse, BackendError> {
        let installed = self
            .host
            .list(ListInstalledPluginsRequest {})
            .plugins
            .iter()
            .any(|plugin| plugin.id == request.plugin_id);
        if !installed {
            return Err(BackendError::new(
                ErrorClassification::NotFound,
                PublicError::PluginNotFound(EmptyErrorParams {}),
                "the plugin to retry workflow import for is not installed",
            ));
        }
        let documents = self
            .host
            .contributed_workflow_documents(std::slice::from_ref(&request.plugin_id))?;
        let response = RetryWorkflowImportResponse {
            plugin_id: request.plugin_id,
            workflows: self.marketplace_workflow_import.handle(
                MarketplaceImportOperation::Retry,
                marketplace_documents(documents),
            ),
        };
        log_marketplace_import(
            WorkflowImportOperation::Retry,
            &response.plugin_id,
            &response.workflows,
        );
        Ok(response)
    }

    /// Lists this session's Hook lifecycle results for the settings surface to merge by plugin.
    ///
    /// Reading the store cannot fail; the result type keeps this operation shaped like every other
    /// one the Desktop surface drives, so the transport does not need a second response mode for
    /// an operation that happens to be infallible.
    pub fn list_hook_lifecycle_reports(
        &self,
        _request: ListHookLifecycleReportsRequest,
    ) -> Result<ListHookLifecycleReportsResponse, BackendError> {
        Ok(ListHookLifecycleReportsResponse {
            reports: self.host.hook_lifecycle_reports(),
        })
    }

    /// Runs one user-requested `init` for an installed Hook package.
    ///
    /// This is the retry path for a failed `init` and the only way a pack-installed Hook member
    /// is initialized: the pack landed the package without running anything, so the user
    /// authorizes that member on its own afterwards (D2).
    pub async fn initialize_hook(
        &self,
        request: InitializeHookRequest,
    ) -> Result<InitializeHookResponse, BackendError> {
        let _mutation = self.begin_mutation(vec![request.plugin_id.clone()])?;
        self.host.initialize_hook(request).await
    }

    /// Runs `init` for a Hook that a single-plugin install or import just landed.
    ///
    /// Pack members are excluded by the outcome rather than by the caller: a pack reports
    /// `PackInstalled`, so nothing the pack brought in is executed, which is exactly the
    /// authorization boundary the decision draws.
    async fn initialize_hook_landed(
        &self,
        plugin_id: &str,
        outcome: &InstallOutcome,
        acknowledged: bool,
    ) {
        if acknowledged && matches!(outcome, InstallOutcome::Installed) {
            self.host.initialize_installed_hook(plugin_id).await;
        }
    }

    /// Lists secret-free Host MCP health for the plugin card (no cwd) or one Session view.
    ///
    /// Only currently eligible installed members appear, and a workspace-context member without a
    /// real cwd reports `context_missing` instead of a fabricated result.
    pub fn list_mcp_health(
        &self,
        request: ListMcpHealthRequest,
    ) -> Result<ListMcpHealthResponse, BackendError> {
        let host = SessionMcpHost::from_plugin_api(self.host.clone());
        self.host.mcp_health().list(&host, &host, request)
    }

    /// Runs or joins one Host MCP probe for a currently eligible member and awaits its result.
    ///
    /// This is the user-initiated "re-detect" path: waiting is allowed because completing the probe
    /// is exactly what the request asked for, and the probe's hard timeout still bounds it.
    pub async fn probe_mcp_health(
        &self,
        request: ProbeMcpHealthRequest,
    ) -> Result<ProbeMcpHealthResponse, BackendError> {
        let host = SessionMcpHost::from_plugin_api(self.host.clone());
        self.host.mcp_health().probe(&host, &host, request).await
    }

    /// Probes one freshly installed member for the plugin card.
    ///
    /// The probe is independent of any Session selection; ineligible packages (not MCP, or still
    /// configuration-incomplete) are simply not probed.
    fn probe_installed_mcp(&self, plugin_id: Option<PluginId>) {
        let Some(plugin_id) = plugin_id else {
            return;
        };
        let host = SessionMcpHost::from_plugin_api(self.host.clone());
        self.host.mcp_health().spawn_card_probe(host, plugin_id);
    }

    /// Drops a plugin's old health result, then probes it once when it is currently eligible.
    fn refresh_mcp_health(&self, plugin_id: PluginId) {
        self.host.mcp_health().invalidate_plugin(&plugin_id);
        self.probe_installed_mcp(Some(plugin_id));
    }
}

/// Adapts the plugin layer's attributed documents to the marketplace import use case's input.
///
/// The plugin layer reports the member's canonical id in two segments because that is the shape its
/// own identity has; the import use case keeps the same two segments because they are the first two
/// thirds of its durable source key.
fn marketplace_documents(
    documents: Vec<super::ContributedWorkflowDocument>,
) -> Vec<MarketplaceWorkflowDocument> {
    documents
        .into_iter()
        .map(|contributed| MarketplaceWorkflowDocument {
            source: WorkflowDocumentSource {
                namespace: contributed.namespace,
                identifier: contributed.identifier,
                document_path: contributed.document.source_file,
            },
            contents: contributed.document.contents,
        })
        .collect()
}

/// One admitted marketplace rebuild, held from admission until it runs.
///
/// Holding this value *is* holding the rebuild slot, so no other rebuild can start while it is
/// alive. Dropping it without calling [`AdmittedSync::run`] releases the slot and leaves the
/// cached index untouched.
pub struct AdmittedSync<'a> {
    host: &'a PluginApi,
    _slot: std::sync::MutexGuard<'a, ()>,
}

impl AdmittedSync<'_> {
    /// Pulls every configured source and atomically replaces the cached registry index.
    pub fn run(self) -> Result<SyncAvailablePluginsResponse, BackendError> {
        self.host.rebuild_registry_index()
    }
}
