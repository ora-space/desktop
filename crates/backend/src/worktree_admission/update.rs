//! Application updates use the same registration boundary as physical execution admission.

use super::{Holder, State, Ticket, WorktreeAdmission, WorktreeBusy};
use ora_application::{
    ProjectRepository, SessionRepository, TaskRepository, WorkflowRunEngineRepository,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// A user-visible work item. Its generation is opaque to the webview and compared by the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkItem {
    pub kind: &'static str,
    pub id: String,
    pub identity: String,
    pub name: String,
    pub status: &'static str,
    pub workspace: Option<String>,
    pub scheduled_task_id: Option<String>,
    #[serde(skip)]
    generation: u64,
}

impl UpdateWorkItem {
    pub(super) fn from_holder(generation: u64, holder: &Holder) -> Self {
        Self {
            kind: holder.kind,
            id: holder.id.clone(),
            identity: generation.to_string(),
            name: holder.name.clone(),
            status: holder.status,
            workspace: None,
            scheduled_task_id: None,
            generation,
        }
    }
}

/// Resolves display-only workspace labels after releasing the admission table mutex. The
/// original generation remains the confirmation identity even if the display data changes.
pub(crate) fn describe_update_work(pool: &ora_db::RepositoryPool, work: &mut [UpdateWorkItem]) {
    if work.is_empty() {
        return;
    }
    let tasks = ora_db::SqliteTaskRepository::new(pool.clone())
        .list_tasks()
        .unwrap_or_default();
    let projects = ora_db::SqliteProjectRepository::new(pool.clone());
    let workspaces = ora_db::SqliteWorkspaceRepository::new(pool.clone());
    let sessions = ora_db::SqliteSessionRepository::new(pool.clone());
    let runs = ora_db::SqliteWorkflowRunEngineRepository::new(pool.clone());
    let scheduled_runs = ora_db::SqliteScheduledRunRepository::new(pool.clone());
    for item in work {
        let workspace_id = match item.kind {
            "session" => sessions
                .find_session(&ora_domain::SessionId::new(&item.id))
                .ok()
                .flatten()
                .map(|session| {
                    if let Some(title) = session.title {
                        item.name = title.as_str().to_owned();
                    }
                    session.workspace_id
                }),
            "run" => runs
                .find_execution_context(&ora_domain::WorkflowRunId::new(&item.id))
                .ok()
                .flatten()
                .map(|context| {
                    item.name = context.run.name;
                    context.workspace.id
                }),
            "scheduled_run" => {
                if let Some(run) = scheduled_runs
                    .find_run_by_id(&ora_domain::ScheduledRunId::new(&item.id))
                    .ok()
                    .flatten()
                {
                    item.scheduled_task_id = Some(run.occurrence.task_id.to_string());
                    item.workspace = projects
                        .find_project(&run.snapshot.project_id)
                        .ok()
                        .flatten()
                        .map(|project| project.name);
                    run.worktree_task_id.and_then(|id| {
                        tasks
                            .iter()
                            .find(|task| task.id == id)
                            .map(|task| task.workspace_id.clone())
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(id) = workspace_id {
            let Some(workspace) = workspaces.find_workspace(&id).ok().flatten() else {
                continue;
            };
            let project_name = projects
                .find_project(&workspace.project_id)
                .ok()
                .flatten()
                .map_or_else(|| workspace.project_id.to_string(), |project| project.name);
            item.workspace = Some(
                tasks
                    .iter()
                    .find(|task| task.workspace_id == id)
                    .map_or_else(
                        || project_name.clone(),
                        |task| format!("{project_name} / {}", task.title),
                    ),
            );
        }
    }
}

/// Distinguishes a proved empty impact from incomplete restoration or ownership information.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateImpact {
    Known { work: Vec<UpdateWorkItem> },
    Unknown,
}

/// The winning installation holds this permit until process exit or installation failure.
#[derive(Debug)]
pub struct UpdateInstallAdmission {
    admission: WorktreeAdmission,
}

impl Drop for UpdateInstallAdmission {
    fn drop(&mut self) {
        self.admission.state().installing = false;
    }
}

/// Represents known work without a physical path, before provisioning or in an editor dry-run.
pub(crate) struct UnscopedUpdateWork(Ticket);

impl UnscopedUpdateWork {
    /// Refreshes the display state without surrendering occurrence ownership.
    pub(crate) fn set_status(&self, status: &'static str) {
        if let Some(entry) = self.0.admission.state().unscoped.get_mut(&self.0.id) {
            entry.status = status;
        }
    }
    /// Checks application admission before the script starts its process.
    pub(crate) fn check_execution(&self) -> Result<(), crate::BackendError> {
        self.0
            .admission
            .check_update_admission()
            .map_err(crate::BackendError::from)
    }
    /// Adopts the persisted scheduled run ID without changing the original admission generation.
    pub(crate) fn set_holder(&self, holder: Holder) {
        if let Some(entry) = self.0.admission.state().unscoped.get_mut(&self.0.id) {
            *entry = holder;
        }
    }

    /// Keeps a pathless script visible until its actual process stop is confirmed.
    pub(crate) fn retain_until_confirmed(
        self,
        confirmation: Option<tokio::sync::watch::Receiver<bool>>,
    ) {
        if let Some(holder) = self.0.admission.state().unscoped.get_mut(&self.0.id) {
            holder.status = "stop_unconfirmed";
        }
        tokio::spawn(async move {
            let _work = self;
            if let Some(mut confirmation) = confirmation {
                loop {
                    if *confirmation.borrow_and_update() {
                        return;
                    }
                    if confirmation.changed().await.is_err() {
                        break;
                    }
                }
            }
            std::future::pending::<()>().await;
        });
    }
}

pub(super) fn is_update_work(holder: &Holder) -> bool {
    matches!(
        holder.kind,
        "session" | "run" | "scheduled_run" | "script_dry_run" | "recovery"
    )
}

pub(super) fn update_installation_busy() -> WorktreeBusy {
    WorktreeBusy {
        holders: vec![Holder {
            kind: "desktop_update",
            id: "desktop_update".into(),
            name: "Ora".into(),
            status: "installing",
        }],
    }
}

/// Distinguishes the application-wide installation fence from physical workspace conflicts.
pub(crate) fn is_installation_busy(error: &ora_contracts::PublicError) -> bool {
    matches!(error, ora_contracts::PublicError::WorkspaceBusy(params)
        if params.holders.iter().any(|holder| holder.kind == "desktop_update"))
}

impl State {
    /// Looks up the real parent registration while it is still protected by the table lock.
    pub(super) fn update_parent(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<UpdateWorkItem, WorktreeBusy> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.holder.kind == kind && entry.holder.id == id)
            .map(|(&generation, entry)| {
                entry
                    .update_parent
                    .clone()
                    .unwrap_or_else(|| UpdateWorkItem::from_holder(generation, &entry.holder))
            })
            .chain(
                self.unscoped
                    .iter()
                    .filter(|(_, holder)| holder.kind == kind && holder.id == id)
                    .map(|(&generation, holder)| UpdateWorkItem::from_holder(generation, holder)),
            )
            .chain(
                self.unknown
                    .iter()
                    .filter(|(_, holder)| {
                        holder.kind == kind && holder.id == id && holder.id != "startup"
                    })
                    .map(|(&generation, holder)| UpdateWorkItem::from_holder(generation, holder)),
            )
            .max_by_key(|item| item.generation)
            .ok_or_else(|| WorktreeBusy {
                holders: vec![Holder {
                    kind: "execution_owner",
                    id: id.to_owned(),
                    name: id.to_owned(),
                    status: "stop_unconfirmed",
                }],
            })
    }

    /// Project roots first, then preserve a parent still owned by a child during settlement.
    fn update_impact(&self) -> UpdateImpact {
        if self
            .unknown
            .values()
            .any(|holder| holder.kind != "run" || holder.id == "startup")
            || self
                .unscoped
                .values()
                .any(|holder| holder.kind == "update_inventory_unknown")
        {
            return UpdateImpact::Unknown;
        }
        let mut work = BTreeMap::new();
        for (&generation, entry) in &self.entries {
            if is_update_work(&entry.holder) && entry.update_parent.is_none() {
                work.insert(
                    generation,
                    UpdateWorkItem::from_holder(generation, &entry.holder),
                );
            }
        }
        for (&generation, holder) in &self.unscoped {
            work.insert(generation, UpdateWorkItem::from_holder(generation, holder));
        }
        for (&generation, holder) in &self.unknown {
            work.insert(generation, UpdateWorkItem::from_holder(generation, holder));
        }
        for entry in self.entries.values() {
            if let Some(parent) = &entry.update_parent {
                let item = work
                    .entry(parent.generation)
                    .or_insert_with(|| parent.clone());
                if entry.holder.status == "stop_unconfirmed" {
                    item.status = "stop_unconfirmed";
                }
            }
        }
        UpdateImpact::Known {
            work: work.into_values().collect(),
        }
    }
}

impl WorktreeAdmission {
    /// Captures all current work under the same synchronization as its registration.
    pub(crate) fn update_impact(&self) -> UpdateImpact {
        if self.ensure_previous_generations_stopped().is_err() {
            return UpdateImpact::Unknown;
        }
        self.state().update_impact()
    }

    /// Atomically validates a confirmed snapshot and freezes new admissions without waiting for
    /// already confirmed running work. File restoration with an exclusive ticket must settle first.
    pub(crate) fn try_install_update(
        &self,
        confirmed: &UpdateImpact,
    ) -> Option<UpdateInstallAdmission> {
        if self.ensure_previous_generations_stopped().is_err() {
            return None;
        }
        let mut state = self.state();
        if state.installing
            || state.entries.values().any(|entry| {
                is_update_work(&entry.holder) && entry.access == super::Access::Exclusive
            })
        {
            return None;
        }
        let UpdateImpact::Known { work: confirmed } = confirmed else {
            return None;
        };
        let UpdateImpact::Known { work: actual } = state.update_impact() else {
            return None;
        };
        if actual.iter().any(|item| {
            !confirmed
                .iter()
                .any(|old| item.generation == old.generation)
        }) {
            return None;
        }
        state.installing = true;
        Some(UpdateInstallAdmission {
            admission: self.clone(),
        })
    }

    /// Rejects a fresh execution attempt even if its owner is retaining a previous run ticket.
    pub(crate) fn check_update_admission(&self) -> Result<(), WorktreeBusy> {
        if self.state().installing {
            Err(update_installation_busy())
        } else {
            Ok(())
        }
    }

    /// Reserves work before a physical directory exists without affecting Git exclusivity.
    #[allow(
        clippy::expect_used,
        reason = "A live ticket generation must never wrap or overwrite ownership"
    )]
    pub(crate) fn reserve_unscoped_work(
        &self,
        holder: Holder,
    ) -> Result<UnscopedUpdateWork, WorktreeBusy> {
        let mut state = self.state();
        if state.installing {
            return Err(update_installation_busy());
        }
        let id = state.next_ticket;
        state.next_ticket = id
            .checked_add(1)
            .expect("worktree admission ticket counter exhausted");
        state.unscoped.insert(id, holder);
        Ok(UnscopedUpdateWork(Ticket {
            admission: self.clone(),
            id,
        }))
    }
}
