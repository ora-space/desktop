//! What Ora tells an agent with its next message: what became of the operations it has started.
//!
//! An agent never learns by itself that a command has ended, and one that does not know of a
//! running command starts it again. So every message carries what is still going on and what the
//! agent has not been told.

use std::time::Duration;

use ora_domain::SessionId;
use ora_logging::ora_warn;
use ora_remote_operations::{Availability, Operation, Output, OutputWanted, RemoteOperations};
use ora_remote_protocol::OperationId;
use tokio::time::Instant;

use crate::catalog::Tool;
use crate::output::{Keep, printed, stream};
use crate::sessions::SessionSpec;
use crate::wording::{self, Place};

/// Most bytes of one output stream. The agent gets more from the tool for waiting.
const STREAM_BYTES: u32 = 4 * 1024;
/// Most bytes of all texts together. What does not fit is only listed.
const NEWS_BYTES: usize = 24 * 1024;
/// How long reading outputs may hold up the message.
const OUTPUT_TIME: Duration = Duration::from_secs(5);

/// Why the agent hears from Ora now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occasion {
    /// Somebody sent it a message, which the news go with.
    Message,
    /// Nobody did. The news are all there is.
    NewsOnly,
}

/// Everything one message tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    /// The whole text for the agent.
    pub text: String,
    pub server: String,
    pub items: Vec<NewsItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItem {
    pub topic: NewsTopic,
    /// Its part of the text for the agent.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewsTopic {
    Operation {
        operation: Box<Operation>,
        /// The end of the output, for the user.
        output: String,
    },
    /// Calls that were not carried out for want of a connection.
    Missed {
        calls: Vec<MissedCall>,
        /// The server can be used again, so the agent can make them now.
        usable: bool,
    },
}

/// A call that was not carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedCall {
    pub tool: Tool,
    /// See [`CallSubject::summary`](crate::CallSubject::summary).
    pub subject: String,
}

/// What the agent has to be told besides what the record of operations says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Owed {
    /// Operations it may not have heard of although it is on record that it has.
    pub again: Vec<OperationId>,
    pub missed: Vec<MissedCall>,
}

pub(crate) async fn collect(
    operations: &RemoteOperations,
    spec: &SessionSpec,
    owed: Owed,
    occasion: Occasion,
    place: &Place,
) -> Option<News> {
    let session = &spec.session;
    let all = match operations.list(session).await {
        Ok(all) => all,
        Err(error) => {
            ora_warn!(session_id = %session, error = %error, "an agent is not told about its operations");
            return None;
        }
    };
    let open = all.into_iter().filter(|operation| {
        operation.outcome().is_none() || !operation.told || owed.again.contains(&operation.id)
    });
    let deadline = Instant::now() + OUTPUT_TIME;
    let mut left = NEWS_BYTES;
    let mut items = Vec::new();
    if !owed.missed.is_empty() {
        let usable = operations.availability(&spec.connection) == Availability::Ready;
        let text = wording::missed(&owed.missed, usable, place);
        left = left.saturating_sub(text.len());
        items.push(NewsItem {
            topic: NewsTopic::Missed {
                calls: owed.missed,
                usable,
            },
            text,
        });
    }
    for operation in open {
        let (for_agent, for_user) = if left == 0 || operation.outcome().is_none() {
            (String::new(), String::new())
        } else {
            output(operations, session, &operation, deadline).await
        };
        let text = wording::news(&operation, &for_agent, place);
        let (text, output) = if text.len() <= left {
            (text, for_user)
        } else {
            // The state of everything has to be there, whatever it costs.
            left = 0;
            (wording::listed(&operation, place), String::new())
        };
        left = left.saturating_sub(text.len());
        let topic = NewsTopic::Operation {
            operation: Box::new(operation),
            output,
        };
        items.push(NewsItem { topic, text });
    }
    if items.is_empty() {
        return None;
    }
    let texts: Vec<_> = items.iter().map(|item| item.text.as_str()).collect();
    Some(News {
        text: wording::letter(&texts, occasion, &place.server),
        server: place.server.clone(),
        items,
    })
}

/// The ends of what a finished command has printed, for the agent and for the user.
async fn output(
    operations: &RemoteOperations,
    session: &SessionId,
    operation: &Operation,
    deadline: Instant,
) -> (String, String) {
    let wanted = OutputWanted {
        max_bytes: STREAM_BYTES,
        ..OutputWanted::default()
    };
    let progress = operations.wait(session, &operation.id, Duration::ZERO, wanted);
    let Ok(Ok(Some(progress))) = tokio::time::timeout_at(deadline, progress).await else {
        return (wording::OUTPUT_AWAY.to_owned(), String::new());
    };
    match &progress.output {
        Output::Kept { stdout, stderr } => {
            let text = [
                stream("stdout", stdout, Keep::End),
                stream("stderr", stderr, Keep::End),
            ];
            (text.concat(), printed(stdout, stderr))
        }
        Output::None => (String::new(), String::new()),
        Output::Removed => (wording::OUTPUT_REMOVED.to_owned(), String::new()),
        Output::Unreachable(_) | Output::Failed(_) => {
            (wording::OUTPUT_AWAY.to_owned(), String::new())
        }
    }
}
