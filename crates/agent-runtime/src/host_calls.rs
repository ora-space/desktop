//! Calls of the host's own tools, as the conversation shows and records them.
//!
//! An agent also reports these calls in its own words. The host knows what really happened, so its
//! facts replace the agent's for a call both of them name by the same number. Nothing else is ever
//! matched: a wrong guess would put a result on the wrong card, which is worse than two cards.

use std::collections::{HashMap, HashSet};

use agent_client_protocol_schema::v1::{
    Meta, SessionUpdate, ToolCall, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// Metadata of the host itself.
const HOST_NAMESPACE: &str = "ora/";

/// What the host knows about one call. Later facts about the same call replace earlier ones.
#[derive(Debug, Clone, PartialEq)]
pub struct HostCall {
    pub id: ToolCallId,
    /// The agent named the call itself, so its own messages can be recognized.
    pub named_by_agent: bool,
    pub fields: ToolCallUpdateFields,
    pub meta: Meta,
}

/// Where the host puts what it learns about the calls of one turn. Anything that arrives after the
/// turn is dropped.
#[derive(Debug, Clone)]
pub struct HostCallSink(mpsc::UnboundedSender<HostCall>);

impl HostCallSink {
    /// The sink of one turn and what comes out of it.
    pub fn open() -> (Self, mpsc::UnboundedReceiver<HostCall>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (Self(sender), receiver)
    }

    /// Shows the call, or what has changed about it.
    pub fn show(&self, call: HostCall) {
        let _ = self.0.send(call);
    }
}

/// What the host's tools look like in the messages of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostToolNames {
    pub names: &'static [&'static str],
    /// Metadata key that marks a call of a tool that is not the host's.
    pub other_tool_key: &'static str,
}

/// The calls of one session, merged from both sides.
#[derive(Default)]
pub(crate) struct HostCalls {
    /// `None` in a session without tools of the host: its messages are left alone.
    names: Option<HostToolNames>,
    incoming: Option<mpsc::UnboundedReceiver<HostCall>>,
    /// Calls of this turn whose facts come from the host.
    owned: HashSet<ToolCallId>,
    /// What this turn's messages of the agent said about each call.
    reported: HashMap<ToolCallId, Reported>,
    /// A call of the host's tools had no counterpart among the agent's messages. From then on an
    /// ordinary card may stand for such a call.
    ambiguous: bool,
}

#[derive(Default)]
struct Reported {
    /// The name of the tool, if the agent gives one.
    name: Option<String>,
    is_marked: bool,
}

impl HostCalls {
    /// Opens the way for the calls of a new turn and settles what the last one left open.
    pub(crate) fn begin_turn(&mut self) -> HostCallSink {
        self.ambiguous |= self.owned.iter().any(|id| !self.reported.contains_key(id));
        self.owned.clear();
        self.reported.clear();
        let (sink, incoming) = HostCallSink::open();
        self.incoming = Some(incoming);
        sink
    }

    pub(crate) fn serve(&mut self, names: Option<HostToolNames>) {
        self.names = names;
    }

    /// The next fact. Never returns when there is nobody who could send one.
    pub(crate) async fn next(&mut self) -> HostCall {
        if let Some(incoming) = &mut self.incoming
            && let Some(call) = incoming.recv().await
        {
            return call;
        }
        // Without this the closed channel would be ready for ever.
        self.incoming = None;
        std::future::pending().await
    }

    /// A fact that has already arrived.
    pub(crate) fn ready(&mut self) -> Option<HostCall> {
        self.incoming.as_mut()?.try_recv().ok()
    }

    /// Turns a fact into the update of the one card this call has.
    pub(crate) fn show(&mut self, call: HostCall) -> SessionUpdate {
        let HostCall {
            id,
            named_by_agent,
            fields,
            meta,
        } = call;
        self.ambiguous |= !named_by_agent;
        if self.owned.insert(id.clone()) && !self.reported.contains_key(&id) {
            let title = fields.title.clone().unwrap_or_default();
            let mut opened = ToolCall::new(id, title).meta(meta);
            opened.update(fields);
            return SessionUpdate::ToolCall(opened);
        }
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields).meta(meta))
    }

    /// What remains of an agent's update. `None` if the host knows better.
    pub(crate) fn merge(&mut self, mut update: SessionUpdate) -> Option<SessionUpdate> {
        let Some(names) = self.names else {
            return Some(update);
        };
        let (id, title, status, meta) = match &mut update {
            SessionUpdate::ToolCall(call) => (
                &call.tool_call_id,
                Some(call.title.as_str()),
                Some(call.status),
                &mut call.meta,
            ),
            SessionUpdate::ToolCallUpdate(call) => (
                &call.tool_call_id,
                call.fields.title.as_deref(),
                call.fields.status,
                &mut call.meta,
            ),
            _ => return Some(update),
        };
        // These say what the host knows, so an agent cannot say them.
        *meta = meta.take().and_then(|mut meta| {
            meta.retain(|key, _| !key.starts_with(HOST_NAMESPACE));
            (!meta.is_empty()).then_some(meta)
        });
        let is_first = !self.reported.contains_key(id);
        let reported = self.reported.entry(id.clone()).or_default();
        if let Some(name) = tool_name(meta.as_ref(), title.filter(|_| is_first)) {
            reported.name = Some(name);
        }
        if self.owned.contains(id) {
            // It may still say to which subagent the call belongs.
            let id = id.clone();
            return meta.take().map(|meta| {
                SessionUpdate::ToolCallUpdate(
                    ToolCallUpdate::new(id, ToolCallUpdateFields::default()).meta(meta),
                )
            });
        }
        let is_over = matches!(
            status,
            Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
        );
        // A call of the host's tools that never reached the host was refused on the way. It acted
        // nowhere, and neither did one whose tool nobody can tell for certain.
        let is_other = reported
            .name
            .as_deref()
            .is_some_and(|name| !names.names.iter().any(|own| name.contains(own)));
        if is_over && is_other && !self.ambiguous && !reported.is_marked {
            reported.is_marked = true;
            meta.get_or_insert_with(Meta::new)
                .insert(names.other_tool_key.to_owned(), json!(true));
        }
        Some(update)
    }
}

/// The name of the tool in an agent's message. Agents that have no field for it open a call with
/// the bare name as its title; a title with several words describes the call instead.
fn tool_name(meta: Option<&Meta>, first_title: Option<&str>) -> Option<String> {
    let in_meta = meta.and_then(|meta| {
        meta.values()
            .filter_map(Value::as_object)
            .find_map(|namespace| namespace.get("toolName")?.as_str())
    });
    in_meta
        .or(first_title.filter(|title| !title.is_empty() && !title.contains(char::is_whitespace)))
        .map(str::to_owned)
}

#[cfg(test)]
#[path = "host_calls_tests.rs"]
mod tests;
