//! The Node's implementations of the agent runtime's host interfaces, scoped to one session
//! execution.
//!
//! Each execution composes its own set, so "only this plugin" and "only this Git identity" hold by
//! construction: the attach knows exactly one plugin, the lifecycle behind it launches with exactly
//! one identity, and the mirror writes to exactly one execution.

use super::ports::SessionLedger;
use super::thread::thread_event;
use super::workload::PackageViewLauncher;
use ora_agent_runtime::{
    AgentAttach, AgentPluginAttachment, AgentRuntimeHost, MemorySessionStore, NoSkillCatalog,
    RuntimeError, RuntimeEvents, WorkspaceDirectory,
};
use ora_contracts::StopPluginRequest;
use ora_domain::{AgentRef, PluginId, SessionId, WorkspaceId};
use ora_history::HistoryLine;
use ora_logging::ora_warn;
use ora_node_protocol::{ExecutionId, GitIdentity, OperationId, TurnId};
use ora_plugin_lifecycle::{
    ChildProcessEnvironmentProvider, ConnectionError, DenoPluginRuntimeLauncher, GenerationTaps,
    PluginLifecycle, PluginLifecycleError, PluginStatusPublisher,
};
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

/// How long attaching waits for the plugin launch to settle.
///
/// Longer than the runtime's ready timeout, so a slow handshake is reported by the launch itself,
/// with its reason, rather than as an opaque attach timeout.
const AGENT_ATTACH_WAIT: Duration = Duration::from_secs(15);

/// The plugin lifecycle one session execution owns.
pub(super) type SessionLifecycle = PluginLifecycle<SessionLauncher, IgnoredStatus, GenerationTaps>;

/// Launches one session's plugin from its placement, with the session's environment.
pub(super) type SessionLauncher = PackageViewLauncher<
    DenoPluginRuntimeLauncher<SessionEnvironment, super::stop::spawner::SessionAttemptSpawner>,
>;

/// Names the Node's host composition for one session execution over ledger `L`.
pub(super) struct NodeRuntimeHost<L>(PhantomData<L>);

impl<L: SessionLedger> AgentRuntimeHost for NodeRuntimeHost<L> {
    /// A Node never resumes a session after restarting, so session rows need not outlive it.
    type Store = MemorySessionStore;
    type Attach = SessionPlugin;
    /// Only the spec's explicit MCP bindings can enter this execution.
    type Setup = super::mcp::NodeSessionMcp;
    /// A Node does not project or advertise Skills; ACP frames remain unchanged.
    type Skills = NoSkillCatalog;
    type Events = ThreadMirror<L>;
    type Directory = CheckoutDirectory;
    type Tools = ora_agent_runtime::NoHostTools;
}

/// Exports one session's environment to the agent plugin and to everything it runs: the commit
/// identity always, and in a separate workload placement the session's own home.
///
/// Set on the plugin process, so a process the plugin spawns directly inherits it, and on every
/// process the host spawns for the plugin. Nothing is written to a Git configuration. A session
/// without a frozen configuration layers these variables on top of the host environment; a
/// configured session starts from an empty environment instead, so nothing of the Node's own
/// (model credentials, provider base URLs, CLI configuration) reaches its adapter or CLI.
#[derive(Clone)]
pub(super) struct SessionEnvironment {
    variables: BTreeMap<String, String>,
    /// Sensitive values the environment injects (the legacy model token), kept apart for log
    /// redaction before launch (ADR D4).
    secrets: Vec<String>,
}

impl SessionEnvironment {
    /// Runtime authority stays in memory, and the session's Git identity takes precedence.
    pub(super) fn new(identity: &GitIdentity, runtime: BTreeMap<String, String>) -> Self {
        // The legacy `ORA_MODEL_ACCESS_TOKEN` is the one plaintext secret this environment carries;
        // everything else is either non-secret or a reference to it (ADR D4).
        let secrets = runtime
            .get("ORA_MODEL_ACCESS_TOKEN")
            .cloned()
            .into_iter()
            .collect();
        let mut variables = runtime;
        variables.extend(
            [
                ("GIT_AUTHOR_NAME", &identity.name),
                ("GIT_AUTHOR_EMAIL", &identity.email),
                ("GIT_COMMITTER_NAME", &identity.name),
                ("GIT_COMMITTER_EMAIL", &identity.email),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.clone())),
        );
        Self { variables, secrets }
    }

    /// Points HOME and every per-user base directory at the session home.
    ///
    /// An agent running as the workload user must neither inherit the Node's HOME (unwritable to
    /// it, and the Node's own) nor share caches and CLI state with another session; Deno keeps its
    /// module cache there too, and must not try to update itself.
    pub(super) fn with_home(mut self, home: &Path) -> Self {
        let cache = home.join(".cache");
        let local = home.join(".local");
        let paths = [
            ("HOME", home.to_path_buf()),
            ("XDG_CONFIG_HOME", home.join(".config")),
            ("XDG_DATA_HOME", local.join("share")),
            ("XDG_STATE_HOME", local.join("state")),
            ("DENO_DIR", cache.join("deno")),
            ("XDG_CACHE_HOME", cache),
        ];
        for (key, path) in paths {
            self.variables
                .insert(key.to_string(), path.to_string_lossy().into_owned());
        }
        self.variables
            .insert("DENO_NO_UPDATE_CHECK".to_string(), "1".to_string());
        if self.variables.contains_key("OPENCODE_CONFIG_DIR") {
            self.variables.insert(
                "OPENCODE_CONFIG_DIR".to_string(),
                home.join(".config").to_string_lossy().into_owned(),
            );
        }
        self
    }
}

impl ChildProcessEnvironmentProvider for SessionEnvironment {
    /// The lifecycle behind it runs only this session's plugin in this session's checkout, so
    /// every host-spawned process is one this environment belongs to.
    fn environment(
        &self,
        _plugin_id: &str,
        _workspace_root: &Path,
    ) -> Result<BTreeMap<String, String>, String> {
        Ok(self.variables.clone())
    }

    fn plugin_environment(&self, _plugin_id: &str) -> BTreeMap<String, String> {
        self.variables.clone()
    }

    /// Returns the legacy model token carried in the environment, for log redaction (ADR D4).
    fn secret_values(&self, _plugin_id: &str) -> Vec<String> {
        self.secrets.clone()
    }
}

/// Plugin status changes have no audience on a Node: the session reports through its own result.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct IgnoredStatus;

impl PluginStatusPublisher for IgnoredStatus {
    fn publish_status_changed(&self, _plugin_id: &PluginId) {}
}

/// Reaches the one agent plugin a session execution runs.
pub(super) struct SessionPlugin {
    pub(super) lifecycle: SessionLifecycle,
    pub(super) taps: GenerationTaps,
    pub(super) plugin_id: PluginId,
    /// The adapter's live startup input; a restart of the same plugin reapplies the same grant.
    pub(super) model_context: Option<ora_plugin_protocol::AgentModelContext>,
    pub(super) spawner: super::stop::spawner::SessionAttemptSpawner,
    pub(super) process_admission: Option<SessionProcessAdmission>,
}

/// Reconnects cannot bypass the same stop-proof boundary used for explicit MCP replacement.
pub(super) struct SessionProcessAdmission {
    pub setup: super::mcp::NodeSessionMcp,
    pub last: tokio::sync::Mutex<Option<ora_node_db::AttemptId>>,
}

impl AgentAttach for SessionPlugin {
    fn automatic_restarts(&self) -> bool {
        self.process_admission.is_none() && self.spawner.is_open()
    }
    type StopError = PluginLifecycleError;

    /// Only the session's own frozen context; the runtime refuses ACP until the adapter confirms it.
    fn model_context(&self) -> Option<ora_plugin_protocol::AgentModelContext> {
        self.model_context.clone()
    }

    /// The session verified this plugin's version before composing the runtime, so it is the
    /// whole answer; any other installed plugin stays invisible and never starts.
    fn installed_agent_plugins(&self) -> Vec<PluginId> {
        vec![self.plugin_id.clone()]
    }

    fn is_installed(&self, plugin_id: &PluginId) -> bool {
        *plugin_id == self.plugin_id
    }

    /// Pins one running generation, then taps exactly that generation's notifications.
    async fn attach_agent(
        &self,
        plugin_id: &PluginId,
    ) -> Result<AgentPluginAttachment, ConnectionError> {
        if *plugin_id != self.plugin_id {
            return Err(ConnectionError::NotFound);
        }
        if let Some(admission) = &self.process_admission {
            use ora_agent_runtime::SessionSetup;
            let mut last = admission.last.lock().await;
            if last.as_ref() == Some(&self.spawner.identity().attempt) {
                admission
                    .setup
                    .replace_mcp_process()
                    .await
                    .map_err(|_| ConnectionError::NotReady)?;
            }
            *last = Some(self.spawner.identity().attempt);
        }
        let connection = self
            .lifecycle
            .ensure_running(plugin_id, AGENT_ATTACH_WAIT)
            .await?;
        let notifications = self.taps.tap(plugin_id, connection.key());
        Ok(AgentPluginAttachment {
            runtime: connection.runtime().process().clone(),
            notifications,
        })
    }

    async fn stop_plugin(&self, plugin_id: &PluginId) -> Result<(), PluginLifecycleError> {
        self.lifecycle
            .stop_plugin(StopPluginRequest {
                plugin_id: plugin_id.to_string(),
            })
            .await
            .map(drop)
    }
}

/// Every Workspace of a session execution is its checkout.
pub(super) struct CheckoutDirectory(pub(super) PathBuf);

impl WorkspaceDirectory for CheckoutDirectory {
    fn workspace_cwd(&self, _workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        Ok(self.0.clone())
    }
}

/// Mirrors each settled history line of one execution into the ledger as a Thread event.
///
/// Lines arrive after the history file holds them, so the Thread never has a record the file
/// lacks. After the first failed append the mirror stops for good and wakes the session to end:
/// appending later lines would leave a hole in the Thread that nothing could explain.
#[derive(Clone)]
pub(super) struct ThreadMirror<L> {
    ledger: L,
    execution: ExecutionId,
    turn: Arc<Mutex<Option<TurnId>>>,
    broken: Arc<AtomicBool>,
    wake: Arc<Notify>,
    operation: OperationId,
    previews: super::preview::PreviewBuffer,
    /// Tracks the current turn's tool calls and refuses lines of fenced (stopped) turns.
    fence: Arc<super::fence::TurnFence>,
}

impl<L: SessionLedger> ThreadMirror<L> {
    /// Couples one reliable ledger stream with an independently bounded optional preview cache.
    pub(super) fn new(
        ledger: L,
        operation: OperationId,
        execution: ExecutionId,
        wake: Arc<Notify>,
        previews: super::preview::PreviewBuffer,
    ) -> Self {
        Self {
            ledger,
            execution,
            turn: Arc::new(Mutex::new(None)),
            broken: Arc::new(AtomicBool::new(false)),
            wake,
            operation,
            previews,
            fence: Arc::default(),
        }
    }

    /// Attributes every line settled from now on to `turn_id`, or to no turn. A new turn starts
    /// its own tool bookkeeping.
    pub(super) fn set_turn(&self, turn_id: Option<TurnId>) {
        if turn_id.is_some() {
            self.fence.begin_turn();
        }
        *self.turn.lock().unwrap_or_else(PoisonError::into_inner) = turn_id;
    }

    /// The turn bookkeeping the conversation reads when a turn ends by cancel or failure.
    pub(super) fn fence(&self) -> &super::fence::TurnFence {
        &self.fence
    }

    /// Reports whether a line failed to reach the ledger.
    pub(super) fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    /// Stops mirroring after a failure and wakes the session so it can end.
    fn break_off(&self, error: &dyn std::fmt::Display) {
        ora_warn!(
            execution_id = %self.execution,
            error = %error,
            "session record could not become a Thread event",
        );
        self.broken.store(true, Ordering::Release);
        self.wake.notify_one();
    }
}

impl<L: SessionLedger> RuntimeEvents for ThreadMirror<L> {
    /// Only Node hosts mirror pending records; other runtime hosts keep the default off.
    fn wants_record_previews(&self) -> bool {
        true
    }

    /// A failed durable mirror cannot keep publishing content as if its history were healthy.
    fn record_preview(&self, _session_id: &SessionId, records: &[ora_history::AssembledRecord]) {
        if self.is_broken() {
            return;
        }
        let turn = self
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let admitted: Vec<_> = records
            .iter()
            .filter(|record| self.fence.admits_preview(&record.record))
            .cloned()
            .collect();
        if admitted.len() != records.len() {
            // The same leak the settled line would report; end the session without waiting.
            ora_warn!(execution_id = %self.execution, "pending update of a stopped turn arrived in a later turn");
            self.wake.notify_one();
        }
        self.previews
            .replace(&self.operation, &self.execution, turn, &admitted);
    }
    /// A Thread has no title of its own; Cloud names the run.
    fn session_title_updated(&self, _session_id: &SessionId) {}

    /// A session execution has no model selector to tell.
    fn session_options_changed(&self, _session_id: &SessionId) {}

    /// A session execution never offers a model choice after it starts.
    fn agent_models_invalidated(&self, _agent_ref: &AgentRef) {}

    fn record_settled(&self, _session_id: &SessionId, line: &HistoryLine) {
        if self.is_broken() {
            return;
        }
        // A line naming a stopped turn's tool call or child joins no turn; the conversation
        // ends the session with `turn_leak_detected` once woken.
        if self.fence.observe(line) == super::fence::Admission::Leak {
            ora_warn!(execution_id = %self.execution, "update of a stopped turn arrived in a later turn");
            self.wake.notify_one();
            return;
        }
        let turn_id = self
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let appended = thread_event(line, turn_id)
            .map_err(|error| error.to_string())
            .and_then(|event| {
                self.ledger
                    .append_thread_event(&self.execution, event)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = appended {
            self.break_off(&error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn identity() -> GitIdentity {
        GitIdentity {
            name: "author".to_string(),
            email: "author@example.test".to_string(),
        }
    }

    /// The legacy model token is the environment's only redacted secret (ADR D4).
    #[test]
    fn secret_values_carry_the_legacy_model_token() {
        let environment = SessionEnvironment::new(
            &identity(),
            BTreeMap::from([
                (
                    "ORA_MODEL_ACCESS_TOKEN".to_string(),
                    "legacy-secret-token".to_string(),
                ),
                ("SOME_OTHER_VAR".to_string(), "not-a-secret".to_string()),
            ]),
        );
        assert_eq!(
            environment.secret_values("plugin"),
            vec!["legacy-secret-token".to_string()],
        );
    }

    /// Without a legacy token, no secrets are registered.
    #[test]
    fn no_secrets_without_a_legacy_token() {
        let environment = SessionEnvironment::new(
            &identity(),
            BTreeMap::from([("SOME_OTHER_VAR".to_string(), "not-a-secret".to_string())]),
        );
        assert!(environment.secret_values("plugin").is_empty());
    }
}
