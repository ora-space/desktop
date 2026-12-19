use super::{
    ManagedPluginState, PluginLifecycle, PluginLifecycleError, PluginNotificationSink,
    PluginRuntime, PluginRuntimeLauncher, PluginStatusPublisher,
    has_valid_configuration_declaration,
};
use ora_contracts::{ScanPluginsRequest, ScanPluginsResponse};
use ora_logging::ora_warn;
use ora_plugin_manager::PluginManager;
use std::collections::{BTreeMap, BTreeSet};

impl<RuntimeLauncher, StatusPublisher, NotificationSink>
    PluginLifecycle<RuntimeLauncher, StatusPublisher, NotificationSink>
where
    RuntimeLauncher: PluginRuntimeLauncher,
    StatusPublisher: PluginStatusPublisher,
    NotificationSink: PluginNotificationSink,
{
    /// Retries old runtime instances independently of a newly installed instance of the same id.
    pub(crate) async fn retry_pending_runtime_stops(
        &self,
        only: Option<&ora_domain::PluginId>,
    ) -> Result<(), PluginLifecycleError> {
        let mut pending = self.inner.pending_runtime_stops.lock().await;
        let mut failure = None;
        let mut i = 0;
        while let Some((id, runtime)) = pending.get(i) {
            if only.is_some_and(|target| target != id) {
                i += 1;
                continue;
            }
            match runtime.stop().await {
                Ok(()) => {
                    pending.remove(i);
                }
                Err(source) => {
                    ora_warn!(plugin_id = %id, %source, "old plugin runtime cleanup still pending");
                    failure.get_or_insert_with(|| PluginLifecycleError::RuntimeStop {
                        plugin_id: id.to_string(),
                        source,
                    });
                    i += 1;
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Rebuilds the installed snapshot while retaining live runtime state when possible.
    pub async fn scan_plugins(
        &self,
        _request: ScanPluginsRequest,
    ) -> Result<ScanPluginsResponse, PluginLifecycleError> {
        let _scan = self.inner.scan_lock.lock().await;
        self.inner
            .pending_uninstall_cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|staged| match staged.cleanup() {
                Ok(()) => false,
                Err(error) => {
                    ora_warn!(%error, "plugin uninstall staging cleanup retry failed");
                    true
                }
            });
        let cached_ids = self
            .read_state()
            .installed
            .iter()
            .map(|plugin| plugin.id.clone())
            .collect::<BTreeSet<_>>();
        let mut _operations = Vec::with_capacity(cached_ids.len());
        // Scan is a reconciliation barrier: waiting here favors one coherent snapshot over a
        // partial result while a cached plugin is still completing another lifecycle operation.
        for plugin_id in &cached_ids {
            _operations.push(self.acquire_operation(plugin_id).await);
        }

        let _ = self.retry_pending_runtime_stops(/*only*/ None).await;
        let mut installed = PluginManager::discover(&self.inner.config.data_directory)
            .installed_plugins()
            .to_vec();
        let installed_ids = installed
            .iter()
            .map(|plugin| plugin.id.clone())
            .collect::<BTreeSet<_>>();
        let installed_by_id = installed
            .iter()
            .map(|plugin| (plugin.id.clone(), plugin))
            .collect::<BTreeMap<_, _>>();
        let removed_ids = cached_ids
            .difference(&installed_ids)
            .cloned()
            .collect::<Vec<_>>();
        let removed_runtimes = {
            let state = self.read_state();
            removed_ids
                .iter()
                .filter_map(|plugin_id| match state.managed(plugin_id) {
                    Some(ManagedPluginState::Running { runtime, .. }) => {
                        Some((plugin_id.clone(), runtime.clone()))
                    }
                    Some(ManagedPluginState::Stopped)
                    | Some(ManagedPluginState::Starting { .. })
                    | Some(ManagedPluginState::Failed { .. })
                    | None => None,
                })
                .collect::<Vec<_>>()
        };
        for (plugin_id, runtime) in removed_runtimes {
            if let Err(source) = runtime.stop().await {
                ora_warn!(plugin_id = %plugin_id, %source, "will retry stopping an old plugin runtime");
                self.inner
                    .pending_runtime_stops
                    .lock()
                    .await
                    .push((plugin_id, runtime));
            }
        }

        let invalid_runtimes = {
            let state = self.read_state();
            installed_ids
                .intersection(&cached_ids)
                .filter_map(|plugin_id| {
                    let valid = installed_by_id
                        .get(plugin_id)
                        .is_some_and(|plugin| has_valid_configuration_declaration(plugin));
                    if valid {
                        return None;
                    }

                    match state.managed(plugin_id) {
                        Some(ManagedPluginState::Running { runtime, .. }) => {
                            Some((plugin_id.clone(), runtime.clone()))
                        }
                        Some(ManagedPluginState::Stopped)
                        | Some(ManagedPluginState::Starting { .. })
                        | Some(ManagedPluginState::Failed { .. })
                        | None => None,
                    }
                })
                .collect::<Vec<_>>()
        };
        for (plugin_id, runtime) in invalid_runtimes {
            if let Err(source) = runtime.stop().await {
                ora_warn!(plugin_id = %plugin_id, %source, "will retry stopping an old plugin runtime");
                self.inner
                    .pending_runtime_stops
                    .lock()
                    .await
                    .push((plugin_id, runtime));
            }
        }

        let mut covered_ids = cached_ids.clone();
        loop {
            let uncovered_ids = installed
                .iter()
                .map(|plugin| plugin.id.clone())
                .filter(|id| !covered_ids.contains(id))
                .collect::<BTreeSet<_>>();
            if uncovered_ids.is_empty() {
                break;
            }
            // A newly committed package may not yet be cached. Its rollback uses the same
            // identity lock as uninstall. Acquire that lock only after slow runtime cleanup,
            // then refresh uncached identities in case a version was already retracted.
            for id in uncovered_ids {
                _operations.push(self.acquire_operation(&id).await);
                covered_ids.insert(id);
            }
            installed.retain(|plugin| cached_ids.contains(&plugin.id));
            installed.extend(
                PluginManager::discover(&self.inner.config.data_directory)
                    .installed_plugins()
                    .iter()
                    .filter(|plugin| !cached_ids.contains(&plugin.id))
                    .cloned(),
            );
        }
        let installed_ids = installed
            .iter()
            .map(|plugin| plugin.id.clone())
            .collect::<BTreeSet<_>>();
        let installed_by_id = installed
            .iter()
            .map(|plugin| (plugin.id.clone(), plugin))
            .collect::<BTreeMap<_, _>>();
        let changed_ids = {
            let mut state = self.write_state();
            let previous_ids = state
                .installed
                .iter()
                .filter(|plugin| covered_ids.contains(&plugin.id))
                .map(|plugin| plugin.id.clone())
                .collect::<BTreeSet<_>>();
            let mut managed_by_id = BTreeMap::new();
            let mut changed_ids = previous_ids
                .symmetric_difference(&installed_ids)
                .cloned()
                .collect::<BTreeSet<_>>();
            for plugin_id in &installed_ids {
                let previous = state.managed(plugin_id).cloned();
                let valid = installed_by_id
                    .get(plugin_id)
                    .is_some_and(|plugin| has_valid_configuration_declaration(plugin));
                let was_active = matches!(
                    &previous,
                    Some(ManagedPluginState::Starting { .. } | ManagedPluginState::Running { .. })
                );
                if was_active && !valid {
                    changed_ids.insert(plugin_id.clone());
                }
                let managed = if valid {
                    match previous {
                        Some(managed) => managed,
                        None => ManagedPluginState::Stopped,
                    }
                } else {
                    ManagedPluginState::Stopped
                };
                managed_by_id.insert(plugin_id.clone(), managed);
            }
            // A removal outside this scan's identity set may have published a surviving
            // version after discovery. Preserve its state; only replace identities covered
            // by operation locks, including those that were discovered to be absent.
            for plugin in state
                .installed
                .iter()
                .filter(|plugin| !covered_ids.contains(&plugin.id))
            {
                installed.push(plugin.clone());
                let managed = state
                    .managed(&plugin.id)
                    .cloned()
                    .unwrap_or(ManagedPluginState::Stopped);
                managed_by_id.insert(plugin.id.clone(), managed);
            }
            installed.sort_by(|left, right| left.id.cmp(&right.id));
            state.installed = installed;
            state.replace_managed(managed_by_id);
            changed_ids
        };
        for plugin_id in changed_ids {
            self.inner.publisher.publish_status_changed(&plugin_id);
        }

        Ok(ScanPluginsResponse {
            plugins: self.list_installed_plugins().plugins,
        })
    }
}
