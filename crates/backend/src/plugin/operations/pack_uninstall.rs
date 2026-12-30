//! Public pack removal orchestration owns mutation admission and Agent runtime coordination.
use super::{Plugins, SuspendedAgents};
use crate::error::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError, UninstallPackRequest, UninstallPackResponse};
use ora_domain::PluginId;

impl Plugins {
    /// Validates the confirmed plan while holding the pack and every surviving member key.
    pub async fn uninstall_pack(
        &self,
        request: UninstallPackRequest,
    ) -> Result<UninstallPackResponse, BackendError> {
        let _mutation = self.begin_uninstall(&request.pack_id)?;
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
        let suspended = SuspendedAgents::retire(
            &self.agent_runtime,
            removals.iter().map(|(id, _)| id.clone()).collect(),
        )
        .await?;
        let mut intents = Vec::new();
        for id in removals
            .iter()
            .map(|(id, _)| id)
            .chain(&plan.already_missing)
        {
            if let Some(intent) = self.record_uninstall(id)? {
                intents.push((id.clone(), intent));
            }
        }
        let outcome = self
            .host
            .execute_pack_uninstall(&request.pack_id, plan, removals)
            .await;
        for (id, intent) in intents {
            intent.finish(
                outcome.removed_member_ids.contains(&id)
                    || outcome.already_missing_member_ids.contains(&id),
            );
        }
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
