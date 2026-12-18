//! Retraction of a newly committed version without removing earlier installations.

use super::{
    PluginLifecycle, PluginLifecycleError, PluginNotificationSink, PluginRuntime,
    PluginRuntimeLauncher, PluginStatusPublisher,
};
use crate::uninstall::stage_version_rollback;
use ora_contracts::PluginDataDisposition;
use ora_logging::ora_warn;
use ora_plugin_manager::{CommittedPluginVersion, InstalledPlugin, PluginManager};
use std::sync::PoisonError;

/// Describes the evidence available for reconciliation after retracting a version.
pub enum RollbackSurvivor<'a> {
    Installed(&'a InstalledPlugin),
    Undetermined,
    Missing,
}

impl<L, P, N> PluginLifecycle<L, P, N>
where
    L: PluginRuntimeLauncher,
    P: PluginStatusPublisher,
    N: PluginNotificationSink,
{
    /// Stops the affected generation, retracts only the committed version and refreshes its
    /// snapshot and contributions while the per-plugin operation guard still owns the identity.
    pub async fn rollback_version<T>(
        &self,
        commit: &CommittedPluginVersion,
        reconcile: impl FnOnce(RollbackSurvivor<'_>) -> T,
    ) -> Result<T, PluginLifecycleError> {
        let id = commit.plugin_id();
        let _operation = self.acquire_operation(id).await;
        self.retry_pending_runtime_stops(Some(id)).await?;
        self.inner.surface_closer.close_all(id).await;
        if let Some((_, runtime)) = self.running_runtime(id) {
            runtime
                .stop()
                .await
                .map_err(|source| PluginLifecycleError::RuntimeStop {
                    plugin_id: id.canonical(),
                    source,
                })?;
        }
        let home = &self.inner.config.data_directory;
        let path = ora_plugin_manager::installed_root(home)
            .join(id.namespace())
            .join(id.name());
        let can_remove_data = commit.started_without_data()
            && std::fs::read_dir(&path).is_ok_and(|entries| {
                entries.into_iter().all(|entry| {
                    entry.is_ok_and(|entry| {
                        entry.path().file_name() == commit.package_dir().file_name()
                    })
                })
            });
        let disposition = if can_remove_data {
            self.inner
                .log_directories
                .confirm_writer_released(id)
                .map_err(|source| PluginLifecycleError::LogWriterActive {
                    plugin_id: id.canonical(),
                    source,
                })?;
            PluginDataDisposition::Delete
        } else {
            PluginDataDisposition::Retain
        };
        let staged = stage_version_rollback(home, commit, disposition)?;
        if can_remove_data && let Err(source) = self.inner.log_levels.clear(id) {
            staged.rollback()?;
            return Err(PluginLifecycleError::LogLevelPersistence {
                plugin_id: id.canonical(),
                source,
            });
        }
        let manager = PluginManager::discover(home);
        let survivor = manager
            .installed_plugins()
            .iter()
            .find(|package| &package.id == id)
            .cloned();
        let projection = self.finish_removal(id, survivor.clone(), |_| {
            let evidence = if let Some(plugin) = survivor.as_ref() {
                RollbackSurvivor::Installed(plugin)
            } else if manager.package_blocker(home, id).is_some() {
                RollbackSurvivor::Undetermined
            } else {
                RollbackSurvivor::Missing
            };
            reconcile(evidence)
        });
        if let Err(error) = staged.cleanup() {
            ora_warn!(plugin_id = %id, %error, "plugin version rollback staging cleanup will be retried");
            self.inner
                .pending_uninstall_cleanup
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(staged);
        }
        if can_remove_data {
            super::remove_empty_namespace_directory(&path);
        }
        Ok(projection)
    }
}
