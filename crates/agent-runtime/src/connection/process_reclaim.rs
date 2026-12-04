//! Ends the background processes a provider session registration left when the registration
//! ends.
//!
//! A registration is one attachment of an Ora session to a provider session: a `session/new` or a
//! `session/load` that opened a route channel. It ends whenever Ora gives that channel up (stop,
//! delete, a failed or abandoned turn, a lost connection, a restore that failed), so the end is
//! tied to the channel itself rather than to each of those paths: an armed channel hands its scope
//! to a reclaim task the moment it is dropped, whichever path dropped it. The channel is dropped
//! after the existing `session/cancel` and `session/close`, so the reclaim always follows them.
//!
//! The actor owning the session then waits for those reclaims before it handles its next command,
//! answers a stop, or starts a replacement registration, so a new registration of the same session
//! on the same plugin generation never starts while the old one's reclaim may still run. A
//! registration of another agent may start first (switching agents creates the new one before
//! the old actor stops): the plugin generation token in the scope keeps the two apart.

use crate::host::AgentAttach;
use crate::routing::SessionChannel;
use ora_domain::{PluginId, SessionId};
use ora_logging::ora_debug;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Reclaims started by ended registrations that their session's actor has not waited for yet.
#[derive(Default)]
pub(crate) struct PendingReclaims(Mutex<HashMap<SessionId, Vec<JoinHandle<()>>>>);

impl PendingReclaims {
    /// Remembers one started reclaim for `session`, forgetting finished ones of any session so a
    /// session that never gets an actor (a failed start) leaves nothing behind.
    fn push(&self, session: SessionId, reclaim: JoinHandle<()>) {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pending.retain(|_, reclaims| {
            reclaims.retain(|reclaim| !reclaim.is_finished());
            !reclaims.is_empty()
        });
        pending.entry(session).or_default().push(reclaim);
    }

    /// Waits for every reclaim the ended registrations of `session` started. Each one is bounded
    /// by the host's own budget.
    pub(crate) async fn settle(&self, session: &SessionId) {
        let reclaims = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session)
            .unwrap_or_default();
        for reclaim in reclaims {
            let _ = reclaim.await;
        }
    }
}

/// Starts a channel's reclaim when the channel is dropped, if it was armed.
#[derive(Default)]
pub(crate) struct RegistrationEnd(Option<Armed>);

/// An armed registration end: the reclaim task waits for `ended` to close.
struct Armed {
    ended: oneshot::Sender<()>,
    reclaim: JoinHandle<()>,
    session: SessionId,
    pending: Arc<PendingReclaims>,
}

impl Drop for RegistrationEnd {
    fn drop(&mut self) {
        if let Some(Armed {
            ended,
            reclaim,
            session,
            pending,
        }) = self.0.take()
        {
            // Closing the sender is what lets the waiting task run.
            drop(ended);
            pending.push(session, reclaim);
        }
    }
}

/// Where a registration starts: the host's process clock read just before the attach request,
/// or nothing when the host does not reclaim session processes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RegistrationStart(Option<u64>);

impl RegistrationStart {
    /// Reads the host's process clock now.
    pub(crate) fn now(host: &impl AgentAttach) -> Self {
        Self(host.session_process_clock())
    }
}

/// Arms `channel` so that dropping it reclaims what the registration started.
///
/// Nothing is armed when the host does not reclaim session processes, when the plugin generation
/// carries no `ORA_PLUGIN_PROCESS` token, or when the agent declared no session mark variable:
/// those processes are then left to the plugin-level reclaim when the generation ends.
pub(crate) async fn arm_registration_end<A: AgentAttach>(
    host: &Arc<A>,
    pending: &Arc<PendingReclaims>,
    channel: &mut SessionChannel,
    start: RegistrationStart,
    plugin_id: &PluginId,
    session: &SessionId,
    provider_session_id: &str,
) {
    let RegistrationStart(Some(registration_started)) = start else {
        return;
    };
    if channel.registration_end.0.is_some() {
        return;
    }
    let Some(generation_mark) = channel.connection.runtime.generation_mark() else {
        return;
    };
    let registration = channel.connection.runtime.registration().await;
    let Some(session_mark_env) = registration.session_mark_env.declared() else {
        ora_debug!(
            plugin_id = %plugin_id,
            "agent declares no session mark variable; its processes are reclaimed with the plugin"
        );
        return;
    };
    let processes = ora_plugin_lifecycle::SessionProcesses {
        plugin_id: plugin_id.canonical(),
        generation_mark: generation_mark.to_string(),
        session_mark_env: session_mark_env.as_str().to_string(),
        provider_session_id: provider_session_id.to_string(),
        registration_started,
    };
    let (ended, wait) = oneshot::channel::<()>();
    let host = Arc::clone(host);
    let reclaim = tokio::spawn(async move {
        // Resolves with an error once the sender is dropped, which is the registration's end.
        let _ = wait.await;
        host.reclaim_session_processes(processes).await;
    });
    channel.registration_end = RegistrationEnd(Some(Armed {
        ended,
        reclaim,
        session: session.clone(),
        pending: Arc::clone(pending),
    }));
}
