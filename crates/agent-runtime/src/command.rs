//! Commands serialize session operations while retaining each prompt's admission policy.

use crate::RuntimeError;
use crate::config_changes::ConfigChangeRoute;
use crate::end_cause::PromptEndReport;
use crate::prompt::RecordedTurn;
use crate::title_acquisition::PollAttempt;
use agent_client_protocol_schema::v1::{
    ContentBlock, SessionConfigId, SessionConfigOption, SessionConfigOptionValue, SessionUpdate,
};
use ora_contracts::{
    LoadSessionEvent, PromptSessionEvent, RespondToPermissionRequest, RespondToPermissionResponse,
    StopSessionResponse,
};
use ora_domain::{PromptInactivityPolicy, SessionTitle};
use std::collections::VecDeque;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot};

/// One option a session's provider is to be asked for.
pub(crate) struct ConfigChangeRequest {
    pub(crate) config_id: SessionConfigId,
    pub(crate) value: SessionConfigOptionValue,
    /// Told how the change is on its way once the actor has asked.
    pub(crate) accepted: oneshot::Sender<Result<ConfigChangeRoute, RuntimeError>>,
}

/// Answers whether a session actor can currently be branched and what options it holds.
pub(crate) enum BranchActorState {
    /// No prompt is running; branching is allowed and live options may be inherited.
    Idle {
        config_options: Option<Vec<SessionConfigOption>>,
        prompt_accepted: bool,
    },
    /// A prompt or active turn currently holds the session.
    Busy,
}

/// One send, returned intact to the manager if eviction won the admission race.
pub(crate) struct PromptCommand {
    pub(crate) resumed: Option<crate::prompt::ParkedAdmission>,
    pub(crate) operation_id: u64,
    pub(crate) prompt: Vec<ContentBlock>,
    pub(crate) record_prompt: RecordedTurn,
    pub(crate) commit_admission:
        Option<Box<dyn FnOnce() -> Result<(), RuntimeError> + Send + Sync>>,
    pub(crate) inactivity_policy: PromptInactivityPolicy,
    /// Applied by the attach this prompt performs, and ignored when none is needed.
    pub(crate) model: Option<String>,
    /// Where the actor reports why this turn ended, read by the turn's owner.
    pub(crate) end_report: PromptEndReport,
    pub(crate) events: mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
}

/// A completed close permits revalidation. An explicit stop cancels the pending send.
pub(crate) type ParkedResult = Result<crate::routing::ChannelIdentity, RuntimeError>;

/// The manager must release lifecycle before waiting for an old registration.
pub(crate) enum PromptAdmission {
    Accepted,
    Parked {
        request: Box<PromptCommand>,
        closed: oneshot::Receiver<ParkedResult>,
    },
}

/// Only an explicit session stop cancels a send waiting for an idle close.
pub(crate) enum StopOrigin {
    Explicit,
    Retirement,
}

/// Carries one owned operation or lifecycle observation to the session's serialized actor.
pub(crate) enum RuntimeCommand {
    McpDesiredMaybeChanged,
    Load {
        cleanup: oneshot::Sender<Result<(), RuntimeError>>,
        operation_id: u64,
        events: mpsc::Sender<Result<LoadSessionEvent, RuntimeError>>,
        accepted: oneshot::Sender<Result<(), RuntimeError>>,
    },
    Prompt {
        request: PromptCommand,
        accepted: oneshot::Sender<Result<PromptAdmission, RuntimeError>>,
    },
    RespondToPermission {
        request: RespondToPermissionRequest,
        response: oneshot::Sender<Result<RespondToPermissionResponse, RuntimeError>>,
    },
    Stop {
        origin: StopOrigin,
        response: oneshot::Sender<Result<StopSessionResponse, RuntimeError>>,
    },
    CancelActivePrompt {
        /// When `Some`, cancels only if the active prompt's `turn_id` matches.
        target_turn_id: Option<String>,
    },
    /// Answers the options the session is on, or `None` when it holds no provider.
    ///
    /// Read-only and answered wherever commands are read, so a view asking during a turn, a title
    /// poll or an MCP refresh is not kept waiting for it.
    ReadOptions {
        response: oneshot::Sender<Option<Vec<SessionConfigOption>>>,
    },
    /// Drains idle traffic and answers whether any of it belonged to a turn.
    TakeIdleTurnTraffic {
        response: oneshot::Sender<bool>,
    },
    /// Reports whether a branch can be created from this session right now.
    InspectBranchState {
        response: oneshot::Sender<BranchActorState>,
    },
    Cancel {
        operation_id: u64,
        completion: Option<oneshot::Sender<Result<(), RuntimeError>>>,
    },
    /// Asks this session's provider for one option.
    ///
    /// The actor asks rather than its caller, so that the answer arrives among the session's other
    /// frames and is addressed to the provider session it is talking to right now. That is not always
    /// the binding in the row: a session rebuilt to replace one that could not be restored is only
    /// persisted once the prompt carrying the transcript is accepted. Title polling stands down.
    ChangeConfig(ConfigChangeRequest),
    AdoptUserTitle {
        title: SessionTitle,
        response: oneshot::Sender<()>,
    },
    TitlePoll {
        attempt: PollAttempt,
    },
    TitleUpdate {
        update: Box<SessionUpdate>,
    },
}

/// The actor's command queue, with room to hand back commands a wait read but did not handle.
///
/// The watchdog's waits on a cancelled attempt must see a stop the moment it is queued, so they
/// read commands; every other command they read goes back here and is served first, in its
/// original order, by whichever loop reads the queue next.
pub(crate) struct CommandQueue {
    receiver: mpsc::UnboundedReceiver<RuntimeCommand>,
    returned: VecDeque<RuntimeCommand>,
}

impl CommandQueue {
    pub(crate) fn new(receiver: mpsc::UnboundedReceiver<RuntimeCommand>) -> Self {
        Self {
            receiver,
            returned: VecDeque::new(),
        }
    }

    /// A queue no host can reach, lent to the actor while its real queue is read elsewhere.
    pub(crate) fn detached() -> Self {
        Self::new(mpsc::unbounded_channel().1)
    }

    /// Wait for a stop of this prompt only. A cancelled wait leaves all other commands
    /// in FIFO order for the active loop, including cancels of following views.
    pub(crate) async fn wait_for_prompt_stop(
        &mut self,
        operation_id: u64,
        turn_id: &str,
    ) -> Option<RuntimeCommand> {
        let matches_stop = |command: &RuntimeCommand| match command {
            RuntimeCommand::Stop { .. } => true,
            RuntimeCommand::Cancel {
                operation_id: id, ..
            } => *id == operation_id,
            RuntimeCommand::CancelActivePrompt { target_turn_id } => {
                target_turn_id.as_deref().is_none_or(|id| id == turn_id)
            }
            _ => false,
        };
        if let Some(index) = self.returned.iter().position(matches_stop) {
            return self.returned.remove(index);
        }
        while let Some(command) = self.recv_new().await {
            if matches_stop(&command) {
                return Some(command);
            }
            self.hand_back(command);
        }
        None
    }

    /// Receives the next command, a handed-back one first; `None` once the host dropped its handle.
    pub(crate) async fn recv(&mut self) -> Option<RuntimeCommand> {
        match self.returned.pop_front() {
            Some(command) => Some(command),
            None => self.receiver.recv().await,
        }
    }

    /// Receives a command that is already queued, a handed-back one first.
    pub(crate) fn try_recv(&mut self) -> Result<RuntimeCommand, TryRecvError> {
        match self.returned.pop_front() {
            Some(command) => Ok(command),
            None => self.receiver.try_recv(),
        }
    }

    /// How many commands are ready, handed-back ones included.
    pub(crate) fn len(&self) -> usize {
        self.returned.len() + self.receiver.len()
    }

    /// Receives the next command the host sent, skipping handed-back ones: a wait reads only what
    /// it has not seen, so a command it handed back is never read by it again.
    pub(crate) async fn recv_new(&mut self) -> Option<RuntimeCommand> {
        self.receiver.recv().await
    }

    /// Receives a command the host already sent, skipping handed-back ones, as [`Self::recv_new`].
    pub(crate) fn try_recv_new(&mut self) -> Result<RuntimeCommand, TryRecvError> {
        self.receiver.try_recv()
    }

    /// Hands back a command a wait read but leaves to the loop that reads the queue next.
    pub(crate) fn hand_back(&mut self, command: RuntimeCommand) {
        self.returned.push_back(command);
    }
}
