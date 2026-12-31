//! What agents are told about operations and about a server that cannot be used.
//!
//! Every text says plainly whether something was executed, because an agent that has to guess
//! does things twice.

use ora_domain::{RemoteConnectionId, RemoteStop, RemoteStopRequester};
use ora_logging::ora_warn;
use ora_remote_operations::{
    Availability, NotExecuted, Operation, OperationState, Outcome, Refusal, RemoteOperations,
    StorageError, UnknownOutcome,
};
use ora_remote_protocol::{
    EndStatus, LogoutCleanup, OperationId, OperationSubject, RemoteProcess, RemoteProcesses,
    StopReason, WriteReceipt,
};

use crate::Servers;
use crate::arguments::Continuation;
use crate::call::Answer;
use crate::catalog::Tool;
use crate::news::{MissedCall, Occasion};
use crate::report::{CallRefusal, first_line};
use crate::standing::{ServerState, Standing};

/// Also part of the session's briefing. Without it some agents changed the file of the same name
/// on this computer when the server was away and the user insisted.
pub(crate) const SAME_PATH: &str = "A file with the same path on this computer is another file. \
     Never change it as a substitute: tell the user that the server cannot be reached, and wait \
     until the connection is back.";
/// The same while the connection is up.
const ANOTHER_FILE: &str = "A file with the same path on this computer is another file; never \
     change it as a substitute.";

/// For a call that has to be made again later, but not over and over now.
pub(crate) const DO_NOT_RETRY: &str =
    "Do not retry again and again. If there is nothing else to do, end your turn.";

pub(crate) const OUTPUT_AWAY: &str = "Its output is on the server and cannot be read now.\n";
pub(crate) const OUTPUT_REMOVED: &str = "Its output has been removed from the server.\n";

/// What the agent should know about the server besides the operation.
pub(crate) struct Place {
    pub(crate) server: String,
    pub(crate) cleanup: LogoutCleanup,
    pub(crate) standing: Standing,
    /// Whether writes and commands are accepted.
    pub(crate) availability: Availability,
}

impl Place {
    /// The server as it is now. Without a connection nobody can say what a lost one does.
    pub(crate) async fn of(
        servers: &impl Servers,
        operations: &RemoteOperations,
        connection: &RemoteConnectionId,
    ) -> Self {
        Self {
            server: servers.name(connection).await,
            cleanup: servers
                .link(connection)
                .map_or(LogoutCleanup::Unknown, |link| {
                    link.ready().server.logout_cleanup
                }),
            standing: servers.standing(connection).await,
            availability: operations.availability(connection),
        }
    }
}

/// Says that a state on record may be out of date, and why. Nothing to say if it is not.
fn last_known(place: &Place) -> Option<String> {
    (place.availability != Availability::Ready).then(|| {
        format!(
            "when Ora last heard of it. Whether it still is, is not known now. {} After that Ora \
             finds out what became of it.",
            obstacle(place)
        )
    })
}

/// Whether running commands survive a lost connection. Nothing to say if they do.
pub(crate) fn cleanup(cleanup: LogoutCleanup) -> Option<&'static str> {
    match cleanup {
        LogoutCleanup::EndsProcesses => {
            Some("This server ends running commands when the connection to it is lost.")
        }
        LogoutCleanup::Unknown => Some(
            "It is not known whether commands on this server go on when the connection to it is \
             lost.",
        ),
        LogoutCleanup::KeepsProcesses => None,
    }
}

/// For a call that needs a connection when there is none.
pub(crate) fn unreachable(place: &Place) -> Answer {
    Answer::failed(format!(
        "{} This call was not executed, neither there nor on this computer. {} {DO_NOT_RETRY} \
         {SAME_PATH}",
        obstacle(place),
        what_next(&place.standing),
    ))
    .refused(CallRefusal::Disconnected)
    .resuming(place.standing.resumes)
}

/// Why the server cannot be used, and who can change that.
fn obstacle(place: &Place) -> String {
    let server = &place.server;
    match &place.standing.state {
        ServerState::Connected => checking(&place.availability, server),
        ServerState::Reconnecting { reason } => {
            let reason = reason.as_ref().map(|reason| format!(" ({reason})"));
            format!(
                "The connection to the server \"{server}\" was lost{}, and Ora is connecting \
                 again by itself.",
                reason.unwrap_or_default()
            )
        }
        ServerState::Connecting => format!("Ora is still connecting to the server \"{server}\"."),
        ServerState::LoginRequired => format!(
            "The server \"{server}\" cannot be used until the user logs in or answers a question \
             in Ora. Tell them so, and never ask for a password in this conversation."
        ),
        ServerState::Failed { reason } => format!(
            "Ora could not connect to the server \"{server}\": {reason}. The user has to look \
             into it and connect again in Ora."
        ),
        ServerState::Disconnected => format!(
            "Ora is not connected to the server \"{server}\". The user has to connect again in \
             Ora."
        ),
        ServerState::Deleted => "The user deleted the connection to this project's server in Ora. \
                                 Nothing can be done on that server from this conversation any \
                                 more. Tell the user so."
            .to_owned(),
    }
}

/// What a server that is connected still has to wait for.
fn checking(availability: &Availability, server: &str) -> String {
    match availability {
        Availability::CheckFailing(problem) => format!(
            "Ora is connected to the server \"{server}\" again, but cannot find out what became of \
             earlier operations: {problem}. It keeps trying. Tell the user so."
        ),
        Availability::Checking => format!(
            "Ora is connected to the server \"{server}\" again and is still finding out what became \
             of earlier operations."
        ),
        Availability::Disconnected | Availability::Ready => {
            format!("The connection to the server \"{server}\" has only just come back.")
        }
    }
}

/// How the agent gets to know that it can go on.
fn what_next(standing: &Standing) -> &'static str {
    if standing.state == ServerState::Deleted {
        "It does not come back, so do not wait for it."
    } else if standing.resumes.is_some() {
        "Ora tells you by itself as soon as the server can be used again."
    } else {
        "You are not told by yourself when the server can be used again: the user decides when you \
         go on."
    }
}

pub(crate) fn storage(error: &StorageError) -> Answer {
    ora_warn!(error = %error, "a remote tool could not use the record of operations");
    Answer::failed("Ora could not read or write its own record of operations.")
}

pub(crate) fn no_operation(id: &OperationId) -> Answer {
    Answer::failed(format!("This session has no operation {id}.")).refused(CallRefusal::Rejected)
}

/// Why a write or command was not even begun.
pub(crate) fn refused(refusal: &Refusal, place: &Place) -> Answer {
    let reason = match refusal {
        Refusal::Unavailable(Availability::Checking | Availability::CheckFailing(_)) => {
            CallRefusal::Checking
        }
        Refusal::Unavailable(_) => CallRefusal::Disconnected,
        Refusal::UnknownOutcomes(_) => CallRefusal::UnknownOutcomes,
        Refusal::TurnStopped | Refusal::SessionDeleted => CallRefusal::Stopped,
        Refusal::NotRead { .. }
        | Refusal::NotReadCompletely { .. }
        | Refusal::Refused(_)
        | Refusal::Invalid(_)
        | Refusal::Storage(_) => CallRefusal::Rejected,
    };
    explain(refusal, place).refused(reason)
}

fn explain(refusal: &Refusal, place: &Place) -> Answer {
    let read = Tool::Read.name();
    match refusal {
        // It may be over by now, but was the reason.
        Refusal::Unavailable(
            availability @ (Availability::Checking | Availability::CheckFailing(_)),
        ) => Answer::failed(format!(
            "{} This call was not executed. {} {DO_NOT_RETRY} {ANOTHER_FILE}",
            checking(availability, &place.server),
            what_next(&place.standing)
        ))
        .resuming(place.standing.resumes),
        Refusal::Unavailable(_) => unreachable(place),
        Refusal::UnknownOutcomes(operations) => {
            let list: Vec<_> = operations
                .iter()
                .map(|operation| format!("- {}", unknown(operation)))
                .collect();
            Answer::failed(format!(
                "This call was not executed, because you did not know yet that the outcome of \
                 earlier operations is unknown:\n{}\nPart of them may have been done. Check on \
                 the server first, and then decide whether to do them again.",
                list.join("\n")
            ))
            .telling(operations.iter().map(|operation| operation.id.clone()))
        }
        Refusal::TurnStopped => {
            Answer::failed("The user stopped this turn. This call was not executed.")
        }
        Refusal::SessionDeleted => {
            Answer::failed("This session was deleted. This call was not executed.")
        }
        Refusal::NotRead { real_path } => Answer::failed(format!(
            "Nothing was changed: read {real_path} with {read} before you change it."
        )),
        Refusal::NotReadCompletely { real_path, gaps } => {
            let parts: Vec<_> = gaps
                .iter()
                .map(|gap| {
                    let to = gap.to.map_or_else(
                        || "the end".to_owned(),
                        |position| format!("line {}", position.line),
                    );
                    let from = Continuation(gap.from);
                    format!("- from continue_from \"{from}\" to {to}")
                })
                .collect();
            Answer::failed(format!(
                "Nothing was changed: {real_path} exists, and you have to know all of it in its \
                 present state before you replace it. Read these parts with {read}:\n{}",
                parts.join("\n")
            ))
        }
        Refusal::Refused(error) => Answer::failed(format!("Nothing was executed: {error}")),
        Refusal::Invalid(problem) => Answer::failed(format!("Nothing was executed: {problem}.")),
        Refusal::Storage(error) => storage(error),
    }
}

/// The state of an operation, with the text of its output if it has any.
pub(crate) fn operation(operation: &Operation, output: &str, place: &Place) -> Answer {
    let id = &operation.id;
    let OperationState::Finished(outcome) = &operation.state else {
        return Answer::done(unfinished(operation, output, place));
    };
    let processes = processes(operation);
    let answer = match outcome {
        Outcome::NotExecuted(reason @ NotExecuted::NotSent { .. }) => {
            unreachable(place).showing(not_executed(reason))
        }
        Outcome::NotExecuted(reason) => Answer::failed(format!(
            "Operation {id} was not executed: {}",
            not_executed(reason)
        ))
        .showing(not_executed(reason)),
        Outcome::Written(receipt) => Answer::done(written(receipt)),
        Outcome::Exited(status) => Answer::done(format!(
            "{} (operation {id})\n{output}{processes}",
            ended(*status)
        )),
        Outcome::Stopped { reason, status } => Answer::done(format!(
            "The command was ended before it was done: {} {} (operation {id})\n{output}{processes}",
            stopped(*reason, operation.stop),
            ended(*status)
        )),
        Outcome::Unknown(_) => Answer::failed(format!(
            "{}\nPart of it may have been done. Check on the server before you decide whether to \
             do it again.\n{output}{processes}",
            unknown(operation)
        )),
    };
    answer.telling([id.clone()])
}

fn unfinished(operation: &Operation, output: &str, place: &Place) -> String {
    let id = &operation.id;
    let is_command = operation.kind.is_command();
    let state = match (&operation.state, operation.stop.is_some()) {
        (_, true) => format!(
            "Operation {id} is waiting to be stopped and may still be running. It will be stopped \
             as soon as the server can be told; do not ask for it again."
        ),
        (OperationState::Started, false) if is_command => match last_known(place) {
            None => format!("The command is still running as operation {id}."),
            Some(doubt) => {
                format!("The command was still running as operation {id} {doubt}")
            }
        },
        _ => format!(
            "Operation {id} was sent to the server \"{}\", but there is no answer yet. Do not do \
             it again: Ora finds out what became of it once the connection works.",
            place.server
        ),
    };
    let result = if are_results_sent(place) {
        "Its result is sent to you after this turn has ended."
    } else {
        "You get its result when the user lets you go on."
    };
    let next = "Go on with work that does not depend on it. If you could only wait, end your turn \
                now, even though the task is not finished: do not sleep, do not keep calling \
                remote_wait, and do not start it again.";
    let cleanup = cleanup(place.cleanup)
        .filter(|_| is_command)
        .map(|note| format!("{note}\n"))
        .unwrap_or_default();
    format!("{state}\n{result} {next}\n{cleanup}{output}")
}

/// Whether the agent gets results without the user after its turn.
fn are_results_sent(place: &Place) -> bool {
    place.availability == Availability::Ready || place.standing.resumes.is_some()
}

/// Operations the agent went on without, for a call that failed after them.
pub(crate) fn still_open(operations: &[&Operation], place: &Place) -> String {
    let list: Vec<_> = operations
        .iter()
        .map(|operation| {
            format!(
                "- {} (operation {}): {}",
                subject(&operation.subject),
                operation.id,
                briefly(operation, place)
            )
        })
        .collect();
    let results = if are_results_sent(place) {
        "Their results are sent to you after this turn has ended."
    } else {
        "You get their results when the user lets you go on."
    };
    format!(
        "You do not have the results of these yet:\n{}\nThat a call was answered does not mean \
         that its command has ended. Say that one of these is done only if this list says so, and do \
         not start it again. {results}",
        list.join("\n")
    )
}

/// The state of an operation for an agent that did not ask for it. Every such text says itself who
/// it is from, because the conversation may later be read by another agent.
pub(crate) fn news(operation: &Operation, output: &str, place: &Place) -> String {
    let id = &operation.id;
    let what = subject(&operation.subject);
    let text = match (&operation.state, operation.stop.is_some()) {
        (OperationState::Finished(Outcome::Unknown(_)), _) => {
            self::operation(operation, output, place).text
        }
        (OperationState::Finished(_), _) => format!(
            "Result of the {what}\n{}",
            self::operation(operation, output, place).text
        ),
        (_, true) => format!(
            "The {what} (operation {id}) is waiting to be stopped and may still be running."
        ),
        (OperationState::Started, false) => match last_known(place) {
            None => format!(
                "The {what} is still running as operation {id}. Do not start it again. Its result \
                 is sent to you when it has ended."
            ),
            Some(doubt) => format!(
                "The {what} was still running as operation {id} {doubt} Do not start it again."
            ),
        },
        (OperationState::Dispatched, false) => format!(
            "The {what} (operation {id}) was sent to the server, but there is no answer yet. Do \
             not do it again: you are told what became of it once the connection works."
        ),
    };
    format!("[Ora] {}", text.trim_end())
}

/// Calls that were not carried out, once the agent can make them again or as long as it cannot.
pub(crate) fn missed(calls: &[MissedCall], usable: bool, place: &Place) -> String {
    let list: Vec<_> = calls
        .iter()
        .map(|call| format!("- {}: {}", call.tool.name(), call.subject))
        .collect();
    let (state, next) = if usable {
        (
            format!("The server \"{}\" can be used again.", place.server),
            "Ora does not repeat them. Decide whether they are still needed, and make those calls \
             again yourself.",
        )
    } else {
        (obstacle(place), "They cannot be made now either.")
    };
    format!(
        "[Ora] {state} These calls were not executed while it could not be used:\n{}\n{next}",
        list.join("\n")
    )
}

/// The least that has to be said about an operation when there is no room for more.
pub(crate) fn listed(operation: &Operation, place: &Place) -> String {
    format!(
        "[Ora] Operation {}: {}. Get the rest with {}.",
        operation.id,
        briefly(operation, place),
        Tool::Wait.name()
    )
}

/// The state of an operation in a few words.
fn briefly(operation: &Operation, place: &Place) -> String {
    match &operation.state {
        OperationState::Dispatched => "sent, no answer yet".to_owned(),
        OperationState::Started if place.availability == Availability::Ready => {
            "still running".to_owned()
        }
        OperationState::Started => "still running when Ora last heard of it".to_owned(),
        OperationState::Finished(outcome) => match outcome {
            Outcome::NotExecuted(_) => "not executed".to_owned(),
            // Where a change went is not left out even here, since nobody chose that place.
            Outcome::Written(receipt) if receipt.outside_project => {
                "written, outside the project directory".to_owned()
            }
            Outcome::Written(_) => "written".to_owned(),
            Outcome::Exited(status) => ended(*status).to_lowercase(),
            Outcome::Stopped { .. } => "ended before it was done".to_owned(),
            Outcome::Unknown(_) => "outcome unknown, part of it may have been done".to_owned(),
        },
    }
}

/// Everything one message tells, as the agent gets it.
pub(crate) fn letter(texts: &[&str], occasion: Occasion, server: &str) -> String {
    let reason = match occasion {
        Occasion::Message => "",
        Occasion::NewsOnly => {
            " The user has not written anything. Go on with your task if this lets you, and \
             otherwise tell the user briefly how it went."
        }
    };
    format!(
        "This is from Ora, not from the user. It is about what you did on the server \
         \"{server}\".{reason}\n\n{}",
        texts.join("\n\n")
    )
}

fn written(receipt: &WriteReceipt) -> String {
    let path = &receipt.real_path;
    let done = if receipt.created {
        "Created"
    } else {
        "Changed"
    };
    let outside = if receipt.outside_project {
        " It is outside the project directory."
    } else {
        ""
    };
    format!("{done} {path}.{outside}")
}

fn ended(status: EndStatus) -> String {
    match status {
        EndStatus::Code(code) => format!("Exit code {code}"),
        EndStatus::Signal(signal) => format!("Ended by signal {signal}"),
    }
}

/// Says who wanted the end, since the agent must not start again what the user stopped.
fn stopped(reason: StopReason, stop: Option<RemoteStop>) -> &'static str {
    match reason {
        StopReason::Requested => match stop.map(|stop| stop.by) {
            Some(RemoteStopRequester::User) => {
                "the user stopped it. Do not start it again unless the user wants that."
            }
            Some(RemoteStopRequester::Agent) | None => "it was asked to stop.",
        },
        StopReason::TimedOut => "it reached its timeout.",
        StopReason::ConnectionUnused => "the connection had not been used for too long.",
        StopReason::Server => "the server ended it, for example at a logout or shutdown.",
    }
}

fn not_executed(reason: &NotExecuted) -> String {
    match reason {
        NotExecuted::NotSent { .. } | NotExecuted::NeverArrived => {
            "the connection was lost before it reached the server.".to_owned()
        }
        NotExecuted::Refused(error) => error.message.clone(),
    }
}

fn unknown(operation: &Operation) -> String {
    let why = match operation.outcome() {
        Some(Outcome::Unknown(UnknownOutcome::Unproven { detail })) => detail.as_str(),
        Some(Outcome::Unknown(UnknownOutcome::RecordDamaged { .. })) => {
            "the server's record of it is damaged"
        }
        _ => "the server's records were removed or replaced",
    };
    format!(
        "The outcome of operation {} is unknown, since {why}: {}",
        operation.id,
        subject(&operation.subject)
    )
}

/// What the operation was about, on one line.
pub(crate) fn subject(subject: &OperationSubject) -> String {
    match subject {
        OperationSubject::Edit { path } => format!("edit {path}"),
        OperationSubject::Write { path } => format!("write {path}"),
        OperationSubject::Command { command, .. } => {
            format!("command `{}`", first_line(command))
        }
    }
}

/// Processes the command left behind.
fn processes(operation: &Operation) -> String {
    let (certain, list) = match &operation.processes {
        RemoteProcesses::None => return String::new(),
        RemoteProcesses::Supervised(list) => (true, list),
        RemoteProcesses::Unsupervised(list) => (false, list),
    };
    let lines: Vec<_> = list
        .iter()
        .map(
            |RemoteProcess {
                 process,
                 command_line,
                 ..
             }| { format!("- {} {command_line}", process.pid) },
        )
        .collect();
    let heading = if certain {
        "It left processes behind that are still running"
    } else {
        "Processes that seem to belong to it were still running"
    };
    format!(
        "{heading}; {} ends them:\n{}\n",
        Tool::Stop.name(),
        lines.join("\n")
    )
}
