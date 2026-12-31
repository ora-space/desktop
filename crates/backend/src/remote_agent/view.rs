//! What the frontend gets to know about the work of agents on servers, and can do about it.

use ora_contracts::{
    AppEvent, ContinueRemoteSessionRequest, ContinueRemoteSessionResponse,
    ListRemoteOperationsRequest, ListRemoteOperationsResponse, RemoteInstructionsProblem,
};
use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote_operations::{Availability, OperationEvent};
use ora_remote_protocol::ErrorCode;
use ora_remote_tools::InstructionsProblem;
use tokio::sync::broadcast::error::RecvError;

use super::follow_up::Usable;
use super::operation_view::operation_view;
use super::{RemoteAgents, person_turns, tools_unavailable};
use crate::BackendError;

impl RemoteAgents {
    /// Tells the frontend about changes and lets agents go on when a result comes in. Runs until
    /// Ora ends.
    pub async fn watch(self) {
        let (Some(connections), Some(follow_ups)) =
            (self.0.connections.get(), self.0.follow_ups.get())
        else {
            return;
        };
        let mut changes = connections.operations().subscribe();
        self.discard_orphans().await;
        loop {
            let sessions = match changes.recv().await {
                Ok(OperationEvent::Changed { session, .. }) => session.into_iter().collect(),
                Ok(OperationEvent::Checked { connection, .. }) => {
                    self.came_back(&connection).await;
                    continue;
                }
                // Whoever waits should see why.
                Ok(OperationEvent::CheckFailed { .. }) => {
                    for session in follow_ups.known() {
                        self.tell_changed(&session);
                    }
                    continue;
                }
                Err(RecvError::Lagged(_)) => {
                    // Whether a server came back may be among what was missed.
                    for connection in follow_ups.connections() {
                        if connections.operations().availability(&connection) == Availability::Ready
                        {
                            self.came_back(&connection).await;
                        }
                    }
                    follow_ups.known()
                }
                Err(RecvError::Closed) => return,
            };
            for session in sessions {
                self.tell_changed(&session);
                if follow_ups.may_go_on(&session) {
                    let (this, follow_ups) = (self.clone(), follow_ups.clone());
                    tokio::spawn(async move {
                        follow_ups.go_on_if_due(&session).await;
                        this.tell_changed(&session);
                    });
                }
            }
        }
    }

    /// Lets agents go on that were waiting for this connection, if nobody had to help it.
    async fn came_back(&self, connection: &RemoteConnectionId) {
        let (Some(connections), Some(follow_ups)) =
            (self.0.connections.get(), self.0.follow_ups.get())
        else {
            return;
        };
        let turns = person_turns(connections, connection).await;
        let usable = Usable {
            turns,
            needed_person: self.0.last_usable.get(connection) != turns,
        };
        let sessions = follow_ups.known_on(connection);
        // The count is what others go by who want a session to go on, so all are settled first.
        for session in &sessions {
            follow_ups.came_back(session, usable).await;
        }
        self.0.last_usable.replace(connection, turns);
        for session in sessions {
            let (this, follow_ups) = (self.clone(), follow_ups.clone());
            tokio::spawn(async move {
                follow_ups.go_on_if_due(&session).await;
                this.tell_changed(&session);
            });
        }
    }

    /// Makes clients ask again for the operations and for whether the agent waits for the user.
    pub(super) fn tell_changed(&self, session: &SessionId) {
        let session_id = session.to_string();
        self.0
            .events
            .try_publish(AppEvent::RemoteOperationsChanged { session_id });
    }

    /// Everything a session has started on its server.
    pub async fn operations(
        &self,
        request: ListRemoteOperationsRequest,
    ) -> Result<ListRemoteOperationsResponse, BackendError> {
        let (Some(connections), Some(follow_ups)) =
            (self.0.connections.get(), self.0.follow_ups.get())
        else {
            return Err(not_open());
        };
        let session = SessionId::new(&request.session_id);
        let operations = connections
            .operations()
            .list(&session)
            .await
            .map_err(|error| BackendError::internal("remote operations are unreadable", error))?;
        let server = self.0.server.get();
        let served = || server?.connection(&session);
        let connection = operations
            .first()
            .map(|operation| operation.connection.clone());
        let (saved, check_problem) = match connection.or_else(served) {
            Some(id) => {
                let problem = match connections.operations().availability(&id) {
                    Availability::CheckFailing(problem) => Some(problem),
                    Availability::Checking | Availability::Ready | Availability::Disconnected => {
                        None
                    }
                };
                (connections.get(id.as_ref()).await.ok(), problem)
            }
            None => (None, None),
        };
        let handed_over = server.map(|server| server.handed_over(&session));
        let handed_over = handed_over.unwrap_or_default();
        let mut handed_over: Vec<_> = handed_over.iter().map(ToString::to_string).collect();
        handed_over.sort_unstable();
        Ok(ListRemoteOperationsResponse {
            server: saved.map(|connection| connection.name),
            untold_unknown: operations
                .iter()
                .filter(|operation| operation.is_unknown() && !operation.told)
                .map(|operation| operation.id.to_string())
                .collect(),
            check_problem,
            instructions_problem: server
                .and_then(|server| server.instructions_problem(&session))
                .map(problem_view),
            tools_missed: server.is_some_and(|server| server.is_missed(&session)),
            handed_over,
            waits_for_user: follow_ups.waits_for_user(&session, &operations).await,
            operations: operations.iter().map(operation_view).collect(),
            skill_loads: self.0.skill_loads.of(&session),
        })
    }

    /// Lets the agent go on with the results it has not got yet. Returns once the turn has begun.
    pub async fn go_on(
        &self,
        request: ContinueRemoteSessionRequest,
    ) -> Result<ContinueRemoteSessionResponse, BackendError> {
        let follow_ups = self.0.follow_ups.get().ok_or_else(not_open)?;
        let session = SessionId::new(&request.session_id);
        follow_ups.go_on(&session).await?;
        Ok(ContinueRemoteSessionResponse {})
    }
}

fn problem_view(problem: InstructionsProblem) -> RemoteInstructionsProblem {
    match problem {
        InstructionsProblem::Unreachable => RemoteInstructionsProblem::Unreachable,
        InstructionsProblem::ConnectionLost => RemoteInstructionsProblem::ConnectionLost,
        InstructionsProblem::TimedOut => RemoteInstructionsProblem::TimedOut,
        InstructionsProblem::File { file, error } => {
            let path = file.as_str().to_owned();
            match error.code {
                ErrorCode::PermissionDenied => RemoteInstructionsProblem::PermissionDenied { path },
                ErrorCode::NotText => RemoteInstructionsProblem::NotText { path },
                _ => RemoteInstructionsProblem::Failed {
                    detail: format!("{path}: {}", error.message),
                },
            }
        }
        InstructionsProblem::Failed(detail) => RemoteInstructionsProblem::Failed { detail },
    }
}

pub(super) fn not_open() -> BackendError {
    tools_unavailable("the SSH connections have not been opened")
}
