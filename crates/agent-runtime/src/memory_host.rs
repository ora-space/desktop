//! Host implementations for a runtime that keeps nothing beyond its process and serves no MCP.
//!
//! Hosts whose sessions never outlive the process can reuse the memory store. Hosts with no MCP
//! configuration can separately compose the empty setup; production Node sessions provide their
//! own explicit setup. The runtime tests reuse both adapters.

use crate::RuntimeError;
use crate::host::{SessionSetup, SessionStore, SkillCatalogSnapshot, SkillCatalogSource};
use crate::session_setup::{AgentSessionMcpCapabilities, SessionMcpRevision, SessionMcpSnapshot};
use ora_domain::{
    AgentRef, HistoryState, PluginId, Session, SessionId, SessionMcpSelection, SessionStatus,
    SessionTitle, WorkspaceId,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use thiserror::Error;

/// The only failure the in-memory store reports: the addressed row is not visible.
#[derive(Debug, Error)]
#[error("session {0} is not stored")]
pub struct MissingSession(String);

/// Session rows in insertion order, with soft deletion kept as a flag like the durable store.
#[derive(Clone, Default)]
pub struct MemorySessionStore {
    rows: Arc<Mutex<Vec<Session>>>,
    #[cfg(test)]
    pub(crate) managed: Arc<Mutex<Vec<WorkspaceId>>>,
    #[cfg(test)]
    pub(crate) unresolved: Arc<Mutex<Vec<SessionId>>>,
    #[cfg(test)]
    pub(crate) stale_bindings: Arc<Mutex<Vec<SessionId>>>,
    #[cfg(test)]
    pub(crate) receipts: Arc<Mutex<TestReceipts>>,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestReceipts {
    pub(crate) claims: usize,
    pub(crate) attempts: usize,
    pub(crate) failures: usize,
    pub(crate) accepted: Vec<SessionId>,
    pub(crate) released: Vec<(SessionId, String)>,
}

impl MemorySessionStore {
    /// Replaces one visible row through `update`, returning the stored result.
    fn update(
        &self,
        session_id: &SessionId,
        update: impl FnOnce(Session) -> Session,
    ) -> Result<Session, MissingSession> {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        let row = rows
            .iter_mut()
            .find(|row| row.id == *session_id && !row.audit_fields.is_deleted)
            .ok_or_else(|| MissingSession(session_id.to_string()))?;
        *row = update(row.clone());
        Ok(row.clone())
    }
}

impl SessionStore for MemorySessionStore {
    type Error = MissingSession;

    #[cfg(test)]
    fn is_managed_chat(&self, workspace_id: &WorkspaceId) -> Result<bool, Self::Error> {
        Ok(self.managed.lock().unwrap().contains(workspace_id))
    }

    #[cfg(test)]
    fn claim_managed_delivery(
        &self,
        session_id: &SessionId,
        _intent: Option<&str>,
    ) -> Result<(), Self::Error> {
        self.receipts.lock().unwrap().claims += 1;
        if self.unresolved.lock().unwrap().contains(session_id) {
            return Err(MissingSession(session_id.to_string()));
        }
        Ok(())
    }

    #[cfg(test)]
    fn release_managed_delivery(&self, id: &SessionId, intent: &str) -> Result<(), Self::Error> {
        self.receipts
            .lock()
            .unwrap()
            .released
            .push((id.clone(), intent.into()));
        Ok(())
    }

    #[cfg(test)]
    fn mark_managed_accepted(&self, id: &SessionId) -> Result<(), Self::Error> {
        let mut receipts = self.receipts.lock().unwrap();
        receipts.attempts += 1;
        if receipts.attempts <= receipts.failures {
            return Err(MissingSession(id.to_string()));
        }
        receipts.accepted.push(id.clone());
        Ok(())
    }

    #[cfg(test)]
    fn managed_binding_stale(&self, id: &SessionId) -> Result<bool, Self::Error> {
        Ok(self.stale_bindings.lock().unwrap().contains(id))
    }

    fn accept_version(
        &self,
        session: &Session,
        title: Option<&SessionTitle>,
    ) -> Result<Session, MissingSession> {
        self.update(&session.id, |mut row| {
            row.edit_accepted = Some(true);
            if row.title.is_none() {
                row.title = title.cloned();
            }
            row
        })
    }

    fn create_session(&self, session: Session) -> Result<Session, MissingSession> {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(session.clone());
        Ok(session)
    }

    fn find_session(&self, session_id: &SessionId) -> Result<Option<Session>, MissingSession> {
        Ok(self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|row| row.id == *session_id && !row.audit_fields.is_deleted)
            .cloned())
    }

    fn list_sessions(&self) -> Result<Vec<Session>, MissingSession> {
        Ok(self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|row| !row.audit_fields.is_deleted)
            .cloned()
            .collect())
    }

    fn update_session_title(
        &self,
        session_id: &SessionId,
        title: &SessionTitle,
        now: i64,
    ) -> Result<Session, MissingSession> {
        self.update(session_id, |row| {
            let mut row = row.with_title(Some(title.clone()));
            row.audit_fields.updated_at = now;
            row
        })
    }

    fn update_session_status(
        &self,
        session_id: &SessionId,
        status: SessionStatus,
        now: i64,
    ) -> Result<Session, MissingSession> {
        self.update(session_id, |row| row.with_status(status, now))
    }

    fn update_session_binding(
        &self,
        session_id: &SessionId,
        agent_ref: AgentRef,
        agent_session_id: &str,
        now: i64,
    ) -> Result<Session, MissingSession> {
        self.update(session_id, |row| {
            row.with_binding(agent_ref, agent_session_id, now)
        })
    }

    fn update_session_history_state(
        &self,
        session_id: &SessionId,
        history_state: &HistoryState,
        now: i64,
    ) -> Result<Session, MissingSession> {
        self.update(session_id, |row| {
            row.with_history_state(history_state.clone(), now)
        })
    }

    fn soft_delete_session(
        &self,
        session_id: &SessionId,
        deleted_at: i64,
    ) -> Result<bool, MissingSession> {
        Ok(self
            .update(session_id, |mut row| {
                row.audit_fields.is_deleted = true;
                row.audit_fields.updated_at = deleted_at;
                row
            })
            .is_ok())
    }
}

/// Resolves every session to an empty MCP set.
#[derive(Clone)]
pub struct NoSessionMcp {
    selection: SessionMcpSelection,
    #[cfg(test)]
    on_demand: bool,
    #[cfg(test)]
    revisions: Option<(
        tokio::sync::watch::Receiver<u64>,
        tokio::sync::watch::Sender<u64>,
    )>,
}

impl Default for NoSessionMcp {
    fn default() -> Self {
        Self {
            selection: SessionMcpSelection::Automatic,
            #[cfg(test)]
            on_demand: false,
            #[cfg(test)]
            revisions: None,
        }
    }
}

#[cfg(test)]
impl NoSessionMcp {
    /// Track the Desktop attachment policy with a revision-specific wire server.
    pub(crate) fn on_demand(mut self) -> Self {
        self.on_demand = true;
        self
    }

    /// Exercise identity-preserving refresh with independently observable
    /// Desired and Active generations, keeping the effective server set empty.
    pub(crate) fn tracked() -> (
        Self,
        tokio::sync::watch::Sender<u64>,
        tokio::sync::watch::Receiver<u64>,
    ) {
        let (desired, source) = tokio::sync::watch::channel(0);
        let (sink, active) = tokio::sync::watch::channel(0);
        (
            Self {
                revisions: Some((source, sink)),
                ..Self::default()
            },
            desired,
            active,
        )
    }
}

impl SessionSetup for NoSessionMcp {
    #[cfg(test)]
    fn preserve_provider_identity(&self) -> bool {
        self.revisions.is_some() && !self.on_demand
    }

    #[cfg(test)]
    fn mcp_loaded(&self, revision: &SessionMcpRevision) {
        if let Some((_, active)) = &self.revisions {
            active.send_replace(revision.generation());
        }
    }

    fn with_selection(&self, selection: SessionMcpSelection) -> Self {
        Self {
            selection,
            #[cfg(test)]
            revisions: self.revisions.clone(),
            #[cfg(test)]
            on_demand: self.on_demand,
        }
    }

    fn selection(&self) -> &SessionMcpSelection {
        &self.selection
    }

    fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError> {
        #[cfg(test)]
        if let Some((desired, _)) = &self.revisions {
            let generation = *desired.borrow();
            let mut members = Vec::new();
            if self.on_demand && generation != 0 {
                use crate::session_setup::{SessionMcpMemberRevision, SessionMcpTransportKind};
                members.push(SessionMcpMemberRevision {
                    plugin_id: PluginId::parse("official/tracked").unwrap(),
                    package_version: semver::Version::new(
                        /*major*/ 1, /*minor*/ 0, /*patch*/ 0,
                    ),
                    configuration_revision: generation,
                    transport: SessionMcpTransportKind::Stdio,
                });
            }
            return Ok(SessionMcpRevision::for_generation(generation, members));
        }
        Ok(SessionMcpRevision::default())
    }

    fn resolve_mcp(
        &self,
        _cwd: &Path,
        _capabilities: AgentSessionMcpCapabilities,
    ) -> Result<SessionMcpSnapshot, RuntimeError> {
        #[cfg(test)]
        if self.on_demand {
            use agent_client_protocol_schema::v1::{McpServer, McpServerStdio};
            let revision = self.desired_mcp_revision()?;
            let servers = revision
                .members()
                .iter()
                .map(|member| {
                    McpServer::Stdio(McpServerStdio::new(
                        member.plugin_id.canonical(),
                        format!("server-{}", member.configuration_revision),
                    ))
                })
                .collect();
            return Ok(SessionMcpSnapshot::new(servers, revision, Vec::new()));
        }
        Ok(SessionMcpSnapshot::new(
            Vec::new(),
            self.desired_mcp_revision()?,
            Vec::new(),
        ))
    }

    fn observe_mcp_health(&self, _session_id: &SessionId, _cwd: &Path) {}

    fn plugin_id_for_agent(&self, agent_ref: &AgentRef) -> Option<PluginId> {
        PluginId::parse(agent_ref.as_str()).ok()
    }
}

/// Resolves every workspace to an empty Skill catalog and no additional readable roots.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSkillCatalog;

impl SkillCatalogSource for NoSkillCatalog {
    fn skill_catalog(
        &self,
        _workspace_id: &WorkspaceId,
    ) -> Result<SkillCatalogSnapshot, RuntimeError> {
        Ok(SkillCatalogSnapshot::default())
    }

    fn revision(&self) -> u64 {
        0
    }

    fn extra_read_roots(&self, _workspace_id: &WorkspaceId) -> Vec<PathBuf> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn no_skill_catalog_returns_empty_entries_and_roots() {
        let catalog = NoSkillCatalog;
        assert_eq!(
            catalog
                .skill_catalog(&WorkspaceId::new("workspace-1"))
                .expect("NoSkillCatalog never fails"),
            SkillCatalogSnapshot::default()
        );
        assert_eq!(
            catalog.extra_read_roots(&ora_domain::WorkspaceId::new("workspace")),
            Vec::<PathBuf>::new()
        );
    }
}
