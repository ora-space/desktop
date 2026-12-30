//! In-memory Host MCP health: identity-keyed status, single-flight probes, Session observation.
//!
//! Health is orthogonal to delivery. A probe failure never fails session setup, never shrinks the
//! Effective MCP Set, never produces a partial `mcpServers` list, and never writes Setting values
//! into DTOs, events, query responses, or structured logs. Every status lives in this process only;
//! a restart always starts from `Unknown(not_probed)`, and nothing here is persisted or rechecked
//! on a timer.

mod probe;

#[cfg(test)]
mod tests;

pub(crate) use super::member::EligibleMcpMember;
use super::member::{effective_members, find_eligible_member};
use super::{
    SessionMcpCatalog, SessionMcpConfigurationSource, SessionMcpError, SessionMcpHost,
    SessionMcpSelection, SessionMcpTransportKind,
};
use crate::app_event::AppEventPublisher;
use crate::error::{BackendError, ErrorClassification};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared, WeakShared};
use ora_contracts::{
    AppEvent, EmptyErrorParams, ListMcpHealthRequest, ListMcpHealthResponse, McpHealthEntry,
    McpHealthIdentity as ContractIdentity, McpHealthStatus, McpHealthTransport,
    ProbeMcpHealthRequest, ProbeMcpHealthResponse, PublicError,
};
use ora_domain::{PluginId, SessionId};
use ora_logging::{ora_info, ora_warn};
use ora_utils::mcp::{ProbeError, ProbeOperation, ProbePhase, probe_with_diagnostics as run_probe};
use probe::{RedactedProbeDiagnostics, bind_probe_transport, redact_probe_diagnostics};
use semver::Version;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Secret-free Host MCP health identity aligned with the Session member revision.
///
/// `cwd` is set only for members that substitute workspace context and only when a real absolute
/// Session cwd is available. Card identities keep `cwd` absent, so a Workspace A result can never
/// be presented as Workspace B's or as the plugin card's.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct McpHealthIdentity {
    pub plugin_id: PluginId,
    pub package_version: Version,
    pub configuration_revision: u64,
    pub transport: SessionMcpTransportKind,
    pub cwd: Option<PathBuf>,
}

impl McpHealthIdentity {
    /// Builds the card or Session identity for one eligible member.
    pub(crate) fn for_member(member: &EligibleMcpMember, cwd: Option<&Path>) -> Self {
        Self {
            plugin_id: member.candidate.plugin_id.clone(),
            package_version: member.candidate.version.clone(),
            configuration_revision: member.configuration_revision,
            transport: member.transport_kind(),
            cwd: if member.needs_workspace_context() {
                cwd.map(Path::to_path_buf)
            } else {
                None
            },
        }
    }

    /// Projects the identity onto the secret-free public DTO.
    fn to_contract(&self) -> ContractIdentity {
        ContractIdentity {
            plugin_id: self.plugin_id.canonical(),
            package_version: self.package_version.to_string(),
            configuration_revision: self.configuration_revision,
            transport: match self.transport {
                SessionMcpTransportKind::Stdio => McpHealthTransport::Stdio,
                SessionMcpTransportKind::Http => McpHealthTransport::Http,
            },
            cwd: self
                .cwd
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }
}

/// Maps transport-level probe failures onto the closed product error-code family.
pub(crate) fn map_probe_error(error: ProbeError) -> ora_contracts::McpHealthErrorCode {
    match error {
        ProbeError::SpawnFailed => ora_contracts::McpHealthErrorCode::McpSpawnFailed,
        ProbeError::ExitedPrematurely => ora_contracts::McpHealthErrorCode::McpExitedPrematurely,
        ProbeError::HandshakeFailed => ora_contracts::McpHealthErrorCode::McpHandshakeFailed,
        ProbeError::Timeout => ora_contracts::McpHealthErrorCode::McpProbeTimeout,
        ProbeError::ToolsUnavailable => ora_contracts::McpHealthErrorCode::McpToolsUnavailable,
        ProbeError::HttpUnreachable => ora_contracts::McpHealthErrorCode::McpHttpUnreachable,
        ProbeError::HttpUnauthorized => ora_contracts::McpHealthErrorCode::McpHttpUnauthorized,
        ProbeError::HttpServerError => ora_contracts::McpHealthErrorCode::McpHttpServerError,
    }
}

fn unknown_not_probed() -> McpHealthStatus {
    McpHealthStatus::Unknown {
        reason: ora_contracts::McpHealthUnknownReason::NotProbed,
    }
}

fn unknown_context_missing() -> McpHealthStatus {
    McpHealthStatus::Unknown {
        reason: ora_contracts::McpHealthUnknownReason::ContextMissing,
    }
}

/// Whether a trigger may reuse a completed result or must attempt a fresh probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProbeReuse {
    /// Install/save/Session backfill: any completed result for this identity is reused.
    Cached,
    /// User-initiated re-detect: wait on the in-flight attempt or start a new one.
    Force,
}

/// Settled probe outcome stored in memory for reuse and operator logging.
///
/// `diagnostics` is already redacted and is consumed strictly by structured operator logs — never
/// by public DTOs, query responses, or AppEvents.
#[derive(Clone)]
struct SettledProbe {
    status: McpHealthStatus,
    duration_ms: Option<u64>,
    diagnostics: Option<RedactedProbeDiagnostics>,
}

/// One completed or in-flight probe attempt, shareable across concurrent triggers.
#[derive(Clone)]
struct ProbeAttempt {
    outcome: Result<SettledProbe, SessionMcpError>,
}

/// A shared single flight: every concurrent trigger polls the same underlying future and receives
/// the same outcome, whether it joined before or after the probe completed.
type ProbeFlight = Shared<BoxFuture<'static, ProbeAttempt>>;

enum Slot {
    Ready(SettledProbe),
    // The runtime driver and active callers own the flight. A cached weak handle avoids a
    // cycle through the store captured by the future, and expires if the runtime shuts down.
    InFlight(WeakShared<BoxFuture<'static, ProbeAttempt>>),
}

struct StoreInner {
    statuses: HashMap<McpHealthIdentity, Slot>,
}

/// Process-local Host MCP health cache with single-flight probes.
#[derive(Clone)]
pub(crate) struct McpHealthStore {
    inner: Arc<Mutex<StoreInner>>,
    events: AppEventPublisher,
    probe_timeout: Duration,
}

/// How one trigger acquires the probe for an identity.
enum Claim {
    /// A completed result this trigger may present as-is.
    Ready(SettledProbe),
    /// Another trigger owns the probe; await its shared outcome.
    Join(ProbeFlight),
    /// This trigger owns a new probe.
    Owned,
}

impl McpHealthStore {
    /// Creates an empty store. Restart always starts here: nothing is persisted.
    ///
    /// The probe timeout is a constructor input so tests can exercise the hard-timeout and
    /// single-flight paths without waiting for the production budget.
    pub(crate) fn new(events: AppEventPublisher, probe_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner {
                statuses: HashMap::new(),
            })),
            events,
            probe_timeout,
        }
    }

    /// Returns the completed status for an exact identity, or `Unknown(not_probed)`.
    pub(crate) fn status_for(&self, identity: &McpHealthIdentity) -> McpHealthStatus {
        let guard = self.lock();
        match guard.statuses.get(identity) {
            Some(Slot::Ready(settled)) => settled.status,
            Some(Slot::InFlight(_)) | None => unknown_not_probed(),
        }
    }

    /// Returns a completed result together with its duration and redacted operator diagnostics.
    fn ready_entry(&self, identity: &McpHealthIdentity) -> Option<SettledProbe> {
        let guard = self.lock();
        match guard.statuses.get(identity) {
            Some(Slot::Ready(settled)) => Some(settled.clone()),
            Some(Slot::InFlight(_)) | None => None,
        }
    }

    /// Drops every cached status for one plugin so uninstall, an update, or a revision change
    /// cannot leave the old identity on any surface.
    pub(crate) fn invalidate_plugin(&self, plugin_id: &PluginId) {
        let changed = {
            let mut guard = self.lock();
            let before = guard.statuses.len();
            guard
                .statuses
                .retain(|identity, _| identity.plugin_id != *plugin_id);
            guard.statuses.len() != before
        };
        if changed {
            self.publish_changed(plugin_id);
        }
    }

    /// Lists health for every currently eligible MCP under the card or Session cwd view.
    pub(crate) fn list(
        &self,
        catalog: &impl SessionMcpCatalog,
        configurations: &impl SessionMcpConfigurationSource,
        request: ListMcpHealthRequest,
    ) -> Result<ListMcpHealthResponse, BackendError> {
        let cwd = parse_optional_absolute_cwd(request.cwd.as_deref())?;
        // The card view presents every eligible member; the Session view narrows by the caller's
        // selection after this workspace-scoped identity projection.
        let members = effective_members(catalog, configurations, &SessionMcpSelection::Automatic)
            .map_err(super::error::into_backend)?;
        let mut entries = Vec::with_capacity(members.len());
        for member in members {
            let identity = McpHealthIdentity::for_member(&member, cwd.as_deref());
            // A workspace-context member has no representable card identity: it stays
            // `context_missing` rather than being probed against an invented cwd.
            let status = if member.needs_workspace_context() && identity.cwd.is_none() {
                unknown_context_missing()
            } else {
                self.status_for(&identity)
            };
            entries.push(McpHealthEntry {
                identity: identity.to_contract(),
                status,
            });
        }
        Ok(ListMcpHealthResponse { entries })
    }

    /// Runs or joins one probe for an eligible member and waits for its outcome.
    ///
    /// This is the user-initiated re-detect path: it may wait, still under the probe's own hard
    /// timeout. Binding failures become the operation's error because no health result exists for
    /// them; they are resolution failures that would also fail delivery.
    pub(crate) async fn probe(
        &self,
        catalog: &impl SessionMcpCatalog,
        configurations: &impl SessionMcpConfigurationSource,
        request: ProbeMcpHealthRequest,
    ) -> Result<ProbeMcpHealthResponse, BackendError> {
        let plugin_id = PluginId::parse(&request.plugin_id).map_err(|_| {
            BackendError::new(
                ErrorClassification::NotFound,
                PublicError::PluginNotFound(EmptyErrorParams {}),
                "mcp health probe plugin id is invalid",
            )
        })?;
        let cwd = parse_optional_absolute_cwd(request.cwd.as_deref())?;
        let member = find_eligible_member(catalog, configurations, &plugin_id)
            .map_err(super::error::into_backend)?;
        let Some(member) = member else {
            // Configuration-incomplete, uninstalled, or otherwise ineligible plugins are not
            // probed at all; their card keeps showing only the existing configuration state.
            return Err(BackendError::new(
                ErrorClassification::InvalidRequest,
                PublicError::PluginConfigurationNotDeclared(EmptyErrorParams {}),
                "mcp plugin is not eligible for a health probe",
            ));
        };
        let identity = McpHealthIdentity::for_member(&member, cwd.as_deref());
        let settled = self
            .ensure_probed(&member, &identity, ProbeReuse::Force)
            .await
            .map_err(super::error::into_backend)?;
        let status = match settled {
            Some(settled) => {
                log_probe_result(/*session_id*/ None, &identity, &settled);
                settled.status
            }
            None => unknown_context_missing(),
        };
        Ok(ProbeMcpHealthResponse {
            entry: McpHealthEntry {
                identity: identity.to_contract(),
                status,
            },
        })
    }

    /// Fire-and-forget card probe after an install or configuration save made a member eligible.
    ///
    /// The enumeration and probe run on their own task so the install/save response never waits,
    /// and the member is looked up by identity only: which Session selected it is irrelevant.
    pub(crate) fn spawn_card_probe(self, host: SessionMcpHost, plugin_id: PluginId) {
        tokio::spawn(async move {
            let member = match find_eligible_member(&host, &host, &plugin_id) {
                Ok(Some(member)) => member,
                Ok(None) => return,
                Err(error) => {
                    ora_warn!(
                        plugin_id = %plugin_id.canonical(),
                        error = %error,
                        "host MCP health probe could not enumerate eligible members",
                    );
                    return;
                }
            };
            // Installing, updating, or reconfiguring a member changes the card view even when the
            // probe produces no stored result: a workspace-context member short-circuits to
            // `Unknown(context_missing)` and would otherwise never publish on its own, leaving its
            // row hidden behind a cached list. Announce the identity before probing so clients
            // re-query the moment the member becomes eligible.
            self.publish_changed(&plugin_id);
            let identity = McpHealthIdentity::for_member(&member, /*cwd*/ None);
            if let Ok(Some(settled)) = self
                .ensure_probed(&member, &identity, ProbeReuse::Cached)
                .await
            {
                log_probe_result(/*session_id*/ None, &identity, &settled);
            }
        });
    }

    /// Fire-and-forget probes for the members of one Session Effective MCP Set.
    ///
    /// Members whose identity already has a result reuse it and report to the pairing log
    /// immediately; the rest are backfilled and report when their probe settles. An explicit empty
    /// selection yields no members, so this performs no work and the Session shows no banner.
    pub(crate) fn spawn_session_observation<C, S>(
        self,
        catalog: C,
        configurations: S,
        selection: SessionMcpSelection,
        session_id: SessionId,
        cwd: PathBuf,
    ) where
        C: SessionMcpCatalog + Clone + Send + 'static,
        S: SessionMcpConfigurationSource + Clone + Send + 'static,
    {
        tokio::spawn(async move {
            let members = match effective_members(&catalog, &configurations, &selection) {
                Ok(members) => members,
                Err(error) => {
                    ora_warn!(
                        session_id = %session_id,
                        error = %error,
                        "host MCP health probe could not enumerate the Session MCP set",
                    );
                    return;
                }
            };
            for member in members {
                let identity = McpHealthIdentity::for_member(&member, Some(cwd.as_path()));
                // A matching identity already probed in this process is reused as-is; only a
                // member that is still `Unknown(not_probed)` is backfilled.
                if self.ready_entry(&identity).is_none() {
                    let _ = self
                        .ensure_probed(&member, &identity, ProbeReuse::Cached)
                        .await;
                }
                // Pair the settled result with the Session whose setup triggered this observation.
                if let Some(settled) = self.ready_entry(&identity) {
                    log_probe_result(Some(&session_id), &identity, &settled);
                }
            }
        });
    }

    /// Runs or joins one probe for `identity`, returning `None` when workspace context is missing.
    async fn ensure_probed(
        &self,
        member: &EligibleMcpMember,
        identity: &McpHealthIdentity,
        reuse: ProbeReuse,
    ) -> Result<Option<SettledProbe>, SessionMcpError> {
        // A workspace-context member without a real cwd is never probed against a placeholder.
        if member.needs_workspace_context() && identity.cwd.is_none() {
            return Ok(None);
        }

        match self.claim(identity, reuse) {
            Claim::Ready(settled) => Ok(Some(settled)),
            // Joining returns the same recorded outcome the owner observes, so a late joiner
            // cannot be told `not_probed` for a probe that already finished.
            Claim::Join(flight) => flight.await.outcome.map(Some),
            Claim::Owned => self.run_flight(member, identity).await.outcome.map(Some),
        }
    }

    /// Claims the probe for one identity, or reports the result only this trigger may present.
    fn claim(&self, identity: &McpHealthIdentity, reuse: ProbeReuse) -> Claim {
        let guard = self.lock();
        match guard.statuses.get(identity) {
            // Every `Ready` slot holds a completed outcome, so a cached trigger reuses it as-is.
            Some(Slot::Ready(settled)) if reuse == ProbeReuse::Cached => {
                Claim::Ready(settled.clone())
            }
            Some(Slot::InFlight(flight)) => flight.upgrade().map_or(Claim::Owned, Claim::Join),
            Some(Slot::Ready(_)) | None => Claim::Owned,
        }
    }

    /// Starts the probe for a claimed identity, records its outcome, and returns the shared result.
    ///
    /// The outcome is recorded from inside the shared future, so when any trigger — the owner or a
    /// joiner, before or after completion — receives an answer, the cache already agrees with it.
    /// A detached task also drives the same future, so a cancelled trigger cannot leave the
    /// identity claimed forever.
    async fn run_flight(
        &self,
        member: &EligibleMcpMember,
        identity: &McpHealthIdentity,
    ) -> ProbeAttempt {
        let member = member.clone();
        let probe_identity = identity.clone();
        let probe_timeout = self.probe_timeout;
        let store = self.clone();
        let flight: ProbeFlight = async move {
            let started = Instant::now();
            // Keep the retry inside the shared flight. Revalidate the executable after
            // teardown, and never publish a transient timeout to the cache or UI.
            let mut attempt_number = 1;
            let outcome = loop {
                let transport = match bind_probe_transport(&member, probe_identity.cwd.as_deref()) {
                    Ok(transport) => transport,
                    Err(error) => break Err(error),
                };
                let result = run_probe(transport, probe_timeout).await;
                let duration_ms = Some(started.elapsed().as_millis() as u64);
                break match result {
                    Ok(()) => Ok(SettledProbe {
                        status: McpHealthStatus::Healthy,
                        duration_ms,
                        diagnostics: None,
                    }),
                    Err(failure) => {
                        // Scrub stderr before the result leaves the probe execution boundary
                        // so raw Setting values are never retained in memory or logs.
                        let diagnostics = failure
                            .diagnostics
                            .map(|diagnostics| redact_probe_diagnostics(&member, diagnostics));
                        if failure.error == ProbeError::Timeout && attempt_number == 1 {
                            let diag = diagnostics.as_ref();
                            ora_warn!(
                                plugin_id = %probe_identity.plugin_id.canonical(),
                                configuration_revision = probe_identity.configuration_revision,
                                transport = probe_identity.transport.as_str(),
                                duration_ms,
                                probe_phase = diag.and_then(|d| d.phase).map(ProbePhase::as_str),
                                stderr_tail = diag.and_then(|d| d.stderr_tail.as_deref()),
                                stderr_truncated = diag.map(|d| d.stderr_truncated),
                                "host MCP health probe timed out, retrying once"
                            );
                            attempt_number += 1;
                            continue;
                        }
                        Ok(SettledProbe {
                            status: McpHealthStatus::Unhealthy {
                                error_code: map_probe_error(failure.error),
                            },
                            duration_ms,
                            diagnostics,
                        })
                    }
                };
            };
            let attempt = ProbeAttempt { outcome };
            match &attempt.outcome {
                Ok(settled) => {
                    store.store_ready(&probe_identity, settled.clone());
                }
                Err(error) => {
                    // Release the claim so a later trigger can retry, and keep the failure in the
                    // operator log only: no public surface has a health result to show for it.
                    store.abandon(&probe_identity);
                    ora_warn!(
                        plugin_id = %probe_identity.plugin_id.canonical(),
                        error = %error,
                        "host MCP health probe could not bind the member",
                    );
                }
            }
            attempt
        }
        .boxed()
        .shared();

        if let Some(pending) = flight.downgrade() {
            self.lock()
                .statuses
                .insert(identity.clone(), Slot::InFlight(pending));
        }

        let driver = flight.clone();
        tokio::spawn(async move {
            let _ = driver.await;
        });
        flight.await
    }

    fn store_ready(&self, identity: &McpHealthIdentity, settled: SettledProbe) {
        let changed = {
            let mut guard = self.lock();
            let changed = match guard.statuses.get(identity) {
                Some(Slot::Ready(existing)) => existing.status != settled.status,
                Some(Slot::InFlight(_)) | None => true,
            };
            guard
                .statuses
                .insert(identity.clone(), Slot::Ready(settled));
            changed
        };
        if changed {
            self.publish_changed(&identity.plugin_id);
        }
    }

    fn abandon(&self, identity: &McpHealthIdentity) {
        let mut guard = self.lock();
        guard.statuses.remove(identity);
    }

    fn publish_changed(&self, plugin_id: &PluginId) {
        self.events.try_publish(AppEvent::McpHealthChanged {
            plugin_id: plugin_id.canonical(),
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Spawns one bounded, secret-free health observation for a completed Session setup boundary.
///
/// Called after the Session's ACP configuration was logged, so every result it writes can be
/// paired with that same Session. It never blocks and never changes delivery: the caller has
/// already sent its complete `mcpServers` list.
pub(crate) fn observe_session_mcp_health(
    host: &SessionMcpHost,
    session_id: &SessionId,
    cwd: &Path,
) {
    host.mcp_health().spawn_session_observation(
        host.clone(),
        host.clone(),
        host.selection.clone(),
        session_id.clone(),
        cwd.to_path_buf(),
    );
}

/// Structured operator log for one settled Host MCP health probe result.
///
/// Emitted across all three probe trigger paths: install/save card probes and manual re-detect
/// omit `session_id`; Session backfill pairs the event with its `session_id`. Healthy outcomes
/// log at INFO, while Unhealthy outcomes log at WARN with redacted stdio diagnostics when present.
fn log_probe_result(
    session_id: Option<&SessionId>,
    identity: &McpHealthIdentity,
    settled: &SettledProbe,
) {
    let (status_label, code) = match settled.status {
        McpHealthStatus::Healthy => ("healthy", None),
        McpHealthStatus::Unhealthy { error_code } => ("unhealthy", Some(error_code.as_str())),
        McpHealthStatus::Unknown { reason } => (
            "unknown",
            Some(match reason {
                ora_contracts::McpHealthUnknownReason::NotProbed => "not_probed",
                ora_contracts::McpHealthUnknownReason::ContextMissing => "context_missing",
            }),
        ),
    };
    let cwd = identity
        .cwd
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let session = session_id.map(ToString::to_string);
    match settled.status {
        McpHealthStatus::Unhealthy { .. } => {
            let diagnostics = settled.diagnostics.as_ref();
            let probe_phase = diagnostics
                .and_then(|diag| diag.phase)
                .map(ProbePhase::as_str);
            let probe_operation = diagnostics
                .and_then(|diag| diag.operation)
                .map(ProbeOperation::as_str);
            let io_error_kind = diagnostics.and_then(|diag| diag.io_error_kind.as_deref());
            let process_exited = diagnostics.and_then(|diag| diag.process_exited);
            let exit_code = diagnostics.and_then(|diag| diag.exit_code);
            let exit_code_hex = diagnostics.and_then(|diag| diag.exit_code_hex.as_deref());
            let killed_by_host = diagnostics.and_then(|diag| diag.killed_by_host);
            let stderr_truncated =
                diagnostics.and_then(|diag| diag.stderr_truncated.then_some(true));
            let stderr_tail = diagnostics.and_then(|diag| diag.stderr_tail.as_deref());
            ora_warn!(
                session_id = session,
                plugin_id = %identity.plugin_id.canonical(),
                package_version = %identity.package_version,
                configuration_revision = identity.configuration_revision,
                transport = identity.transport.as_str(),
                cwd,
                mcp_health_status = status_label,
                mcp_health_code = code,
                duration_ms = settled.duration_ms,
                probe_phase,
                probe_operation,
                io_error_kind,
                process_exited,
                exit_code,
                exit_code_hex,
                killed_by_host,
                stderr_truncated,
                stderr_tail,
                "host MCP health probe result"
            );
        }
        McpHealthStatus::Healthy | McpHealthStatus::Unknown { .. } => {
            ora_info!(
                session_id = session,
                plugin_id = %identity.plugin_id.canonical(),
                package_version = %identity.package_version,
                configuration_revision = identity.configuration_revision,
                transport = identity.transport.as_str(),
                cwd,
                mcp_health_status = status_label,
                mcp_health_code = code,
                duration_ms = settled.duration_ms,
                "host MCP health probe result"
            );
        }
    }
}

/// Validates the optional card/Session cwd without ever inventing one.
fn parse_optional_absolute_cwd(cwd: Option<&str>) -> Result<Option<PathBuf>, BackendError> {
    let Some(cwd) = cwd else {
        return Ok(None);
    };
    let path = PathBuf::from(cwd);
    if !path.is_absolute() {
        return Err(BackendError::new(
            ErrorClassification::InvalidRequest,
            PublicError::InvalidRequest(EmptyErrorParams {}),
            "mcp health cwd must be an absolute path",
        ));
    }
    Ok(Some(path))
}
