//! Supervisor retirement and recovery across a plugin identity replacement.

use super::{ConnectionSupervisors, spawn_runtime_thread};
use crate::RuntimeError;
use crate::host::AgentRuntimeHost;
use crate::suspend::is_agent_suspended;
use ora_domain::{AgentRef, PluginId};
use std::sync::PoisonError;

impl<H: AgentRuntimeHost> ConnectionSupervisors<H> {
    /// Bars the plugin agent's supervisor from respawning its process.
    ///
    /// Package replacement needs the plugin process gone and gone for good: the supervisor's
    /// normal restart loop would race the replacement by re-attaching to the version directory
    /// that is about to be retired.
    pub(crate) fn suspend_plugin_agent(&self, plugin_id: &str) {
        let Ok(plugin_id) = PluginId::parse(plugin_id) else {
            return;
        };
        let agent_ref = AgentRef::for_plugin(&plugin_id);
        let _supervisors = self
            .supervisors
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        self.suspended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(agent_ref);
    }

    /// Lifts suspension and permanently retires the old owner before allowing a fresh one.
    pub(crate) fn resume_plugin_agent(&self, plugin_id: &str) {
        let Ok(plugin_id) = PluginId::parse(plugin_id) else {
            return;
        };
        let agent_ref = AgentRef::for_plugin(&plugin_id);
        let old = {
            let supervisors = self
                .supervisors
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let old = supervisors.get(&agent_ref).cloned();
            if let Some(old) = &old {
                old.begin_retirement();
            }
            self.suspended
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&agent_ref);
            old
        };
        let pending = old.filter(|old| old.state.has_changed().is_ok());
        self.sync_plugin_agents();
        if let Some(old) = pending {
            // A cancelled package mutation can release suspension before shutdown completes.
            let connections = self.clone();
            let _ = spawn_runtime_thread("plugin-retirement", async move {
                old.wait_for_retirement().await;
                connections.sync_plugin_agents();
            });
        }
    }

    /// Retires the suspended owner before making a replacement attachment available to a new one.
    pub(crate) async fn retire_plugin_agent(&self, plugin_id: &str) {
        let Ok(plugin) = PluginId::parse(plugin_id) else {
            return;
        };
        let old = self
            .supervisors
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&AgentRef::for_plugin(&plugin))
            .cloned();
        if let Some(old) = old {
            // Finish the old owner before installing: its cleanup stops by plugin identity,
            // so a late cleanup could otherwise terminate the replacement process.
            old.begin_retirement();
            old.wait_for_retirement().await;
        }
    }

    /// Explicit admission may recover a failed host-owned replacement; idle time cannot retry it.
    pub(crate) async fn recover_mcp_replacement(
        &self,
        agent: &AgentRef,
        setup: &H::Setup,
    ) -> Result<bool, RuntimeError> {
        use crate::host::SessionSetup;
        if !setup.preserve_provider_identity() || !is_agent_suspended(&self.suspended, agent) {
            return Ok(false);
        }
        // Resolve before asking for another process, preserving blocked missing-package targets.
        setup.desired_mcp_revision()?;
        let plugin = setup
            .plugin_id_for_agent(agent)
            .ok_or_else(crate::support::runtime_unavailable)?;
        setup
            .replace_after_retirement(self.retire_plugin_agent(&plugin.to_string()))
            .await?;
        self.resume_plugin_agent(&plugin.to_string());
        self.sync_plugin_agents();
        if let Err(error) = self.for_agent(agent)?.ready().await {
            setup.mcp_failed(&error);
            return Err(error.during_mcp());
        }
        Ok(true)
    }
}
