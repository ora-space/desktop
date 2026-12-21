//! Ownership-aware pack uninstall: plan computation and execution.
//!
//! The plan is computed from the ownership journal plus reconciliation before anything is
//! removed: only members the pack created at the version it recorded are removable, everything
//! else is preserved with a structured reason so a pack uninstall can never touch user assets.
//! Execution reuses the ordinary single-plugin uninstall chain per member and releases journal
//! relationships one at a time so a mid-run failure leaves a retryable state.

use super::PluginApi;
use super::hook_lifecycle::InstalledHook;
use super::pack_reconcile::PackMemberReconciliation;
use crate::error::{BackendError, ErrorClassification};
use ora_application::Clock;
use ora_contracts::{
    EmptyErrorParams, PluginDataDisposition, UninstallPackRequest, UninstallPluginRequest,
};
use ora_contracts::{
    PackMemberParams, PackMemberReconciliationState, PackUninstallHookDisclosure, PublicError,
};
use ora_contracts::{PackPreservedMember, PackUninstallFailure, UninstallPackResponse};
use ora_db::PackMemberOwnership;
use ora_domain::PluginId;
use ora_logging::{ora_info, ora_warn};
use std::collections::{BTreeMap, BTreeSet};

/// Why a pack uninstall preserves a member instead of removing it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PackPreserveReason {
    /// Another installed pack still references the member.
    SharedByOtherPack,
    /// The member was already installed when the pack named it; the pack never created it.
    PreExisting,
    /// The pack created the member, but it has since been independently changed.
    VersionChanged,
}

/// The computed, not-yet-executed ownership-aware uninstall plan for one recorded pack.
///
/// Only removable member ids drive filesystem work; preserved and already-missing members are
/// listed so callers can suspend, resume, and present the full member set without re-deriving
/// the plan.
#[derive(Debug)]
pub(crate) struct PackUninstallPlanInternal {
    pub(crate) remove: Vec<String>,
    pub(crate) preserve: Vec<(String, PackPreserveReason, PackMemberReconciliationState)>,
    pub(crate) hooks: Vec<PackUninstallHookDisclosure>,
    installed_hooks: BTreeMap<String, InstalledHook>,
    pub(crate) already_missing: Vec<String>,
    shared_handoffs: std::collections::BTreeMap<String, String>,
}

impl PackUninstallPlanInternal {
    /// Verifies the user's snapshot and returns the exact set of authorized removals.
    /// This is called only while all journal member mutation keys are held.
    pub(crate) fn confirmed_removals(
        &self,
        request: &UninstallPackRequest,
    ) -> Result<Vec<(String, PluginDataDisposition)>, BackendError> {
        let expected: BTreeSet<_> = request.expected_remove_member_ids.iter().collect();
        let automatic: BTreeSet<_> = self.remove.iter().collect();
        let forced: BTreeSet<_> = request.force_remove_member_ids.iter().collect();
        let eligible: BTreeSet<_> = self
            .preserve
            .iter()
            .filter(|(_, reason, _)| *reason == PackPreserveReason::VersionChanged)
            .map(|(id, _, _)| id)
            .collect();
        let acknowledged: BTreeSet<_> = request.acknowledged_hooks.iter().collect();
        let required: BTreeSet<_> = self
            .hooks
            .iter()
            .filter(|hook| {
                hook.has_deinit
                    && (automatic.contains(&hook.member_id) || forced.contains(&hook.member_id))
            })
            .collect();
        if expected != automatic || !forced.is_subset(&eligible) || acknowledged != required {
            return Err(BackendError::new(
                ErrorClassification::Conflict,
                PublicError::PackUninstallPlanChanged(EmptyErrorParams {}),
                "pack uninstall confirmation no longer matches the current plan",
            ));
        }
        Ok(self
            .remove
            .iter()
            .map(|id| (id.clone(), request.data_disposition))
            .chain(
                forced
                    .into_iter()
                    .map(|id| (id.clone(), request.force_remove_data_disposition)),
            )
            .collect())
    }
}
impl PluginApi {
    /// Computes the ownership-aware uninstall plan for one recorded pack, or `None` when the id
    /// carries no ownership journal (an ordinary single-plugin uninstall then applies).
    ///
    /// Only members the pack created at the version it recorded are removable; everything else
    /// is preserved with the reason, so a pack uninstall can never touch user assets.
    pub(crate) fn pack_uninstall_plan_internal(
        &self,
        pack_id: &str,
    ) -> Result<Option<PackUninstallPlanInternal>, BackendError> {
        let Some(reconciliation) = self.reconcile_pack_installation(pack_id)? else {
            return Ok(None);
        };
        let mut plan = PackUninstallPlanInternal {
            remove: Vec::new(),
            preserve: Vec::new(),
            hooks: Vec::new(),
            installed_hooks: BTreeMap::new(),
            already_missing: Vec::new(),
            shared_handoffs: Default::default(),
        };
        for member in reconciliation.members() {
            match member {
                PackMemberReconciliation::ExpectedAndPresent {
                    member_id,
                    version_at_install,
                    ownership,
                } => {
                    if self
                        .pack_installations
                        .has_other_member_reference(pack_id, member_id)
                        .map_err(|error| {
                            BackendError::internal("failed to check shared pack member", error)
                        })?
                    {
                        plan.preserve.push((
                            member_id.clone(),
                            PackPreserveReason::SharedByOtherPack,
                            PackMemberReconciliationState::ExpectedAndPresent,
                        ));
                        if *ownership != PackMemberOwnership::PreExisting {
                            plan.shared_handoffs
                                .insert(member_id.clone(), version_at_install.clone());
                        }
                    } else if *ownership == PackMemberOwnership::PreExisting {
                        plan.preserve.push((
                            member_id.clone(),
                            PackPreserveReason::PreExisting,
                            PackMemberReconciliationState::ExpectedAndPresent,
                        ));
                    } else {
                        plan.remove.push(member_id.clone());
                    }
                }
                PackMemberReconciliation::VersionChanged {
                    member_id,
                    ownership,
                    current_version,
                    ..
                } => {
                    let reason = if self
                        .pack_installations
                        .has_other_member_reference(pack_id, member_id)
                        .map_err(|error| {
                            BackendError::internal("failed to check shared pack member", error)
                        })? {
                        PackPreserveReason::SharedByOtherPack
                    } else if *ownership == PackMemberOwnership::PreExisting {
                        PackPreserveReason::PreExisting
                    } else {
                        PackPreserveReason::VersionChanged
                    };
                    plan.preserve.push((
                        member_id.clone(),
                        reason,
                        PackMemberReconciliationState::VersionChanged {
                            current_version: current_version.clone(),
                        },
                    ));
                }
                PackMemberReconciliation::Undetermined {
                    member_id,
                    ownership: PackMemberOwnership::ManagedByPack | PackMemberOwnership::Adopted,
                    resolver_unsupported,
                } => {
                    let params = PackMemberParams {
                        plugin_id: member_id.clone(),
                    };
                    let error = if *resolver_unsupported {
                        PublicError::PackMemberResolverUnsupported(params)
                    } else {
                        PublicError::PackMemberUnreadable(params)
                    };
                    return Err(BackendError::new(
                        ErrorClassification::Conflict,
                        error,
                        format!("cannot reconcile pack member {member_id}"),
                    ));
                }
                PackMemberReconciliation::Undetermined {
                    member_id,
                    ownership: PackMemberOwnership::PreExisting,
                    resolver_unsupported,
                } => plan.preserve.push((
                    member_id.clone(),
                    PackPreserveReason::PreExisting,
                    if *resolver_unsupported {
                        PackMemberReconciliationState::ResolverUnsupported
                    } else {
                        PackMemberReconciliationState::Unreadable
                    },
                )),
                PackMemberReconciliation::Missing {
                    member_id,
                    ownership: PackMemberOwnership::ManagedByPack | PackMemberOwnership::Adopted,
                    ..
                } => plan.already_missing.push(member_id.clone()),
                PackMemberReconciliation::Missing {
                    member_id,
                    ownership: PackMemberOwnership::PreExisting,
                    ..
                } => plan.preserve.push((
                    member_id.clone(),
                    PackPreserveReason::PreExisting,
                    PackMemberReconciliationState::Missing,
                )),
            }
        }
        plan.hooks = reconciliation
            .hooks()
            .iter()
            .filter(|hook| {
                plan.remove.contains(&hook.member_id)
                    || plan.preserve.iter().any(|(member_id, reason, _)| {
                        member_id == &hook.member_id
                            && *reason == PackPreserveReason::VersionChanged
                    })
            })
            .cloned()
            .collect();
        plan.installed_hooks = reconciliation.installed_hooks;
        Ok(Some(plan))
    }

    /// Executes a plan already validated under the full mutation guard.
    /// Every successful member is released immediately, and every error retains earlier results.
    pub(crate) async fn execute_pack_uninstall(
        &self,
        pack_id: &str,
        plan: PackUninstallPlanInternal,
        removals: Vec<(String, PluginDataDisposition)>,
    ) -> UninstallPackResponse {
        let mut outcome = UninstallPackResponse {
            pack_id: pack_id.to_owned(),
            removed_member_ids: Vec::new(),
            preserved_members: Vec::new(),
            already_missing_member_ids: Vec::new(),
            hook_deinit_reports: Vec::new(),
            hook_configuration_retained_member_ids: Vec::new(),
            failed: None,
        };
        for (member_id, data_disposition) in removals {
            // Use the same declaration that passed the confirmation check under mutation admission.
            if let Some(hook) = plan.installed_hooks.get(&member_id)
                && let Some(report) = self
                    .hook_lifecycle
                    .execute(hook, ora_contracts::HookLifecyclePhase::Deinit)
                    .await
            {
                outcome.hook_deinit_reports.push(report);
            }
            let result = self
                .uninstall(UninstallPluginRequest {
                    hook_execution_acknowledged: false,
                    plugin_id: member_id.clone(),
                    data_disposition,
                })
                .await;
            if let Err(error) = result {
                let error = BackendError::with_source(
                    error.classification(),
                    error.public_error().clone(),
                    format!("pack member {member_id} could not be uninstalled"),
                    error,
                );
                return failed(outcome, member_id, error);
            }
            if let Err(error) = self.pack_installations.remove_member(pack_id, &member_id) {
                return failed(
                    outcome,
                    member_id,
                    BackendError::internal(
                        "failed to release the removed member relationship",
                        error,
                    ),
                );
            }
            if plan
                .hooks
                .iter()
                .any(|hook| hook.member_id == member_id && !hook.has_deinit)
            {
                outcome
                    .hook_configuration_retained_member_ids
                    .push(member_id.clone());
            }
            outcome.removed_member_ids.push(member_id);
        }
        for (member_id, _reason, _state) in plan.preserve {
            if outcome.removed_member_ids.contains(&member_id) {
                continue;
            }
            let released = if let Some(version) = plan.shared_handoffs.get(&member_id) {
                self.pack_installations.release_shared_member(
                    pack_id,
                    &member_id,
                    version,
                    self.clock.now_timestamp_millis(),
                )
            } else {
                self.pack_installations
                    .remove_member(pack_id, &member_id)
                    .map(|_| None)
            };
            match released {
                Ok(adopted_by_pack_id) => outcome.preserved_members.push(PackPreservedMember {
                    member_id,
                    adopted_by_pack_id,
                }),
                Err(error) => {
                    return failed(
                        outcome,
                        member_id,
                        BackendError::internal(
                            "failed to release the preserved member relationship",
                            error,
                        ),
                    );
                }
            }
        }
        for member_id in plan.already_missing {
            match self.release_missing_pack_member(pack_id, &member_id).await {
                Ok(()) => outcome.already_missing_member_ids.push(member_id),
                Err(error) => return failed(outcome, member_id, error),
            }
        }
        // All members are released. The parent record is retained on failure so retry can finish.
        match self.pack_installations.remove_empty_pack(pack_id) {
            Ok(true) => {}
            Ok(false) => {
                return failed(
                    outcome,
                    pack_id.to_owned(),
                    BackendError::new(
                        ErrorClassification::Conflict,
                        PublicError::PackUninstallPlanChanged(EmptyErrorParams {}),
                        "pack relationships remain after processing the confirmed plan",
                    ),
                );
            }
            Err(error) => {
                return failed(
                    outcome,
                    pack_id.to_owned(),
                    BackendError::internal("failed to remove the pack journal", error),
                );
            }
        }
        ora_info!(plugin_id = %pack_id, "uninstalled marketplace pack");
        outcome
    }

    /// Repairs the projection for a confirmed missing member before releasing its journal row.
    async fn release_missing_pack_member(
        &self,
        pack_id: &str,
        member_id: &str,
    ) -> Result<(), BackendError> {
        let plugin_id = PluginId::parse(member_id)
            .map_err(|error| BackendError::internal("invalid journaled member id", error))?;
        let reconciled = self
            .lifecycle
            .reconcile_absent_plugin(&plugin_id, |plugin_id| {
                self.remove_skill_projection(plugin_id)?;
                self.pack_installations
                    .remove_member(pack_id, member_id)
                    .map_err(|error| {
                        BackendError::internal(
                            "failed to release the missing member relationship",
                            error,
                        )
                    })
            })
            .await?;
        self.notify_mcp_desired_changed();
        reconciled?;
        Ok(())
    }
}

/// Converts a classified failure into a partial result and retains its diagnostic in logs.
fn failed(
    mut outcome: UninstallPackResponse,
    member_id: String,
    error: BackendError,
) -> UninstallPackResponse {
    ora_warn!(%member_id, %error, "pack uninstall stopped");
    outcome.failed = Some(PackUninstallFailure {
        member_id,
        error_code: error.public_error().code().to_owned(),
    });
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// The user may select only eligible upgraded members and the exact disclosed deinit commands.
    #[test]
    fn confirmation_requires_current_removal_and_hook_sets() {
        let plan = PackUninstallPlanInternal {
            remove: vec!["automatic".into()],
            preserve: vec![
                (
                    "upgraded".into(),
                    PackPreserveReason::VersionChanged,
                    PackMemberReconciliationState::VersionChanged {
                        current_version: "2".into(),
                    },
                ),
                (
                    "shared".into(),
                    PackPreserveReason::SharedByOtherPack,
                    PackMemberReconciliationState::ExpectedAndPresent,
                ),
            ],
            already_missing: vec![],
            hooks: vec![PackUninstallHookDisclosure {
                member_id: "upgraded".into(),
                version: "2".into(),
                deinit_args: vec!["--cleanup".into()],
                executable: "hook.exe".into(),
                has_deinit: true,
            }],
            shared_handoffs: Default::default(),
            installed_hooks: BTreeMap::new(),
        };
        let request = UninstallPackRequest {
            pack_id: "pack".into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec!["automatic".into()],
            force_remove_member_ids: vec!["upgraded".into()],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: plan.hooks.clone(),
        };
        assert_eq!(
            plan.confirmed_removals(&request).unwrap(),
            vec![
                ("automatic".into(), PluginDataDisposition::Delete),
                ("upgraded".into(), PluginDataDisposition::Retain),
            ]
        );
        for conflicting_request in [
            UninstallPackRequest {
                expected_remove_member_ids: vec![],
                ..request.clone()
            },
            UninstallPackRequest {
                force_remove_member_ids: vec!["shared".into()],
                ..request.clone()
            },
            UninstallPackRequest {
                acknowledged_hooks: vec![],
                ..request.clone()
            },
            UninstallPackRequest {
                acknowledged_hooks: vec![PackUninstallHookDisclosure {
                    version: "3".into(),
                    ..plan.hooks[0].clone()
                }],
                ..request.clone()
            },
            UninstallPackRequest {
                acknowledged_hooks: vec![PackUninstallHookDisclosure {
                    executable: "different.exe".into(),
                    ..plan.hooks[0].clone()
                }],
                ..request.clone()
            },
            UninstallPackRequest {
                acknowledged_hooks: vec![PackUninstallHookDisclosure {
                    deinit_args: vec!["--other".into()],
                    ..plan.hooks[0].clone()
                }],
                ..request
            },
        ] {
            assert_eq!(
                plan.confirmed_removals(&conflicting_request)
                    .unwrap_err()
                    .public_error(),
                &PublicError::PackUninstallPlanChanged(EmptyErrorParams {})
            );
        }
    }
}
