//! Public pack removal orchestration owns mutation admission and Agent runtime coordination.
use super::Plugins;
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError, UninstallPackRequest, UninstallPackResponse};
use ora_domain::PluginId;

/// Resumes all suspended members even when an asynchronous request is cancelled.
struct SuspendedPackAgents<'a> {
    runtime: &'a AgentRuntimeManager,
    members: Vec<String>,
}

impl Drop for SuspendedPackAgents<'_> {
    fn drop(&mut self) {
        for member in &self.members {
            self.runtime.resume_plugin_agent(member);
        }
        self.runtime.sync_plugin_agents();
    }
}

impl Plugins {
    /// Validates the confirmed plan while holding the pack and every surviving member key.
    pub async fn uninstall_pack(
        &self,
        request: UninstallPackRequest,
    ) -> Result<UninstallPackResponse, BackendError> {
        let _mutation = self.begin_mutation()?;
        let plan = self
            .host
            .pack_uninstall_plan_internal(&request.pack_id)?
            .ok_or_else(|| {
                BackendError::new(
                    ErrorClassification::Conflict,
                    PublicError::PackUninstallPlanChanged(EmptyErrorParams {}),
                    "the confirmed pack is no longer installed",
                )
            })?;
        let removals = plan.confirmed_removals(&request)?;
        let suspended = SuspendedPackAgents {
            runtime: &self.agent_runtime,
            members: removals.iter().map(|(id, _)| id.clone()).collect(),
        };
        for member_id in &suspended.members {
            suspended.runtime.suspend_plugin_agent(member_id);
        }
        let outcome = self
            .host
            .execute_pack_uninstall(
                &request.pack_id,
                plan,
                removals,
                &request.acknowledged_hook_member_ids,
            )
            .await;
        // A partial result has already committed some removals. Invalidate those exact identities.
        for member_id in outcome
            .removed_member_ids
            .iter()
            .chain(&outcome.already_missing_member_ids)
        {
            if let Ok(plugin_id) = PluginId::parse(member_id) {
                self.host.mcp_health().invalidate_plugin(&plugin_id);
            }
        }
        drop(suspended);
        Ok(outcome)
    }
}
