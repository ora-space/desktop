//! Tool calls on a server as cards of the chat. Everything on them comes from Ora's own record.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use agent_client_protocol_schema::v1::{
    Content, ContentBlock, Diff, Meta, TextContent, ToolCallContent, ToolCallId, ToolCallLocation,
    ToolCallStatus, ToolCallUpdateFields, ToolKind,
};
use ora_agent_runtime::{HostCall, HostCallSink};
use ora_contracts::{
    REMOTE_CALL_META_KEY, RemoteCall, RemoteRefusal, RemoteSkill, RemoteSkillLoad,
    RemoteSkillState, RemoteTool, RemoteUploadProgress,
};
use ora_remote_operations::{Operation, OperationState, Outcome};
use ora_remote_protocol::{EndStatus, OperationId, WriteReceipt};
use ora_remote_tools::{
    CallId, CallRefusal, CallReport, CallSubject, SkillLoadState, Tool, UploadProgress,
};

use super::operation_view::operation_view;
use crate::server_skills::exclusion;

/// The cards of one turn.
pub(super) struct TurnCards {
    sink: HostCallSink,
    /// The card that shows an operation, so that later calls about it can update that one.
    by_operation: Mutex<HashMap<OperationId, Card>>,
}

#[derive(Clone)]
struct Card {
    id: ToolCallId,
    named_by_agent: bool,
    tool: Tool,
    server: String,
}

impl TurnCards {
    pub(super) fn new(sink: HostCallSink) -> Self {
        Self {
            sink,
            by_operation: Mutex::default(),
        }
    }

    /// Returns what clients can ask for later if the call loads a skill. How far an upload is only
    /// matters while somebody looks, so it does not go to the card, which is kept.
    pub(super) fn show(&self, report: &CallReport) -> Option<RemoteSkillLoad> {
        let (id, named_by_agent) = match &report.id {
            CallId::Agent(id) => (id.clone(), true),
            CallId::Own(id) => (format!("ora-call-{id}"), false),
        };
        let load = skill(report).map(|skill| RemoteSkillLoad {
            call_id: id.clone(),
            skill,
            refusal: refusal(report),
        });
        if matches!(
            report.skill.as_ref().map(|load| &load.state),
            Some(SkillLoadState::Loading(Some(_)))
        ) {
            return load;
        }
        let card = Card {
            id: ToolCallId::new(id),
            named_by_agent,
            tool: report.tool,
            server: report.server.clone(),
        };
        let CallSubject::Operation { id } = &report.subject else {
            if let Some(operation) = &report.operation {
                self.cards().insert(operation.id.clone(), card.clone());
            }
            self.sink.show(card.fill(
                fields(report),
                report,
                report.operation.as_ref(),
                /*belongs_to*/ None,
            ));
            return load;
        };
        // Waiting and stopping are not shown on their own, only what they found out.
        self.sink.show(card.fill(
            fields(report),
            report,
            /*operation*/ None,
            Some(id.clone()),
        ));
        let operation = report.operation.as_ref()?;
        let original = self.cards().get(&operation.id).cloned();
        if let Some(original) = original {
            let fields = ToolCallUpdateFields::new()
                .status(status(report))
                .content(content(report));
            self.sink.show(original.fill(
                fields,
                report,
                Some(operation),
                /*belongs_to*/ None,
            ));
        }
        None
    }

    fn cards(&self) -> std::sync::MutexGuard<'_, HashMap<OperationId, Card>> {
        self.by_operation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Card {
    fn fill(
        self,
        fields: ToolCallUpdateFields,
        report: &CallReport,
        operation: Option<&Operation>,
        belongs_to: Option<String>,
    ) -> HostCall {
        let call = RemoteCall {
            tool: remote_tool(self.tool),
            server: self.server,
            operation: operation.map(operation_view),
            skill: skill(report),
            refusal: refusal(report).filter(|_| operation.is_none()),
            belongs_to,
        };
        let mut meta = Meta::new();
        if let Ok(call) = serde_json::to_value(call) {
            meta.insert(REMOTE_CALL_META_KEY.to_owned(), call);
        }
        HostCall {
            id: self.id,
            named_by_agent: self.named_by_agent,
            fields,
            meta,
            outlives_turn: is_loading(report),
        }
    }
}

fn refusal(report: &CallReport) -> Option<RemoteRefusal> {
    Some(match report.end.as_ref()?.refusal? {
        CallRefusal::Disconnected => RemoteRefusal::Disconnected,
        CallRefusal::Checking => RemoteRefusal::Checking,
        CallRefusal::UnknownOutcomes => RemoteRefusal::UnknownOutcomes,
        CallRefusal::Stopped => RemoteRefusal::Stopped,
        CallRefusal::Rejected => RemoteRefusal::Rejected,
    })
}

/// The call may have returned already, but its upload goes on.
fn is_loading(report: &CallReport) -> bool {
    let state = report.skill.as_ref().map(|load| &load.state);
    matches!(state, Some(SkillLoadState::Loading(_)))
}

pub(super) fn remote_tool(tool: Tool) -> RemoteTool {
    match tool {
        Tool::Read => RemoteTool::Read,
        Tool::Search => RemoteTool::Search,
        Tool::Edit => RemoteTool::Edit,
        Tool::Write => RemoteTool::Write,
        Tool::Exec => RemoteTool::Exec,
        Tool::Wait => RemoteTool::Wait,
        Tool::Stop => RemoteTool::Stop,
        Tool::LoadSkill => RemoteTool::LoadSkill,
    }
}

fn skill(report: &CallReport) -> Option<RemoteSkill> {
    let (CallSubject::Skill { id }, Some(load)) = (&report.subject, &report.skill) else {
        return None;
    };
    Some(RemoteSkill {
        id: id.clone(),
        name: load.name.clone(),
        state: match &load.state {
            SkillLoadState::Loading(progress) => RemoteSkillState::Loading {
                progress: progress.map(|UploadProgress { sent, total }| RemoteUploadProgress {
                    sent_bytes: sent,
                    total_bytes: total,
                }),
            },
            SkillLoadState::Ready { directory } => RemoteSkillState::Ready {
                directory: directory.as_str().to_owned(),
            },
            SkillLoadState::Removed => RemoteSkillState::Removed,
            SkillLoadState::Unsuited(reason) => RemoteSkillState::NotOffered {
                reason: exclusion(reason),
            },
            SkillLoadState::Unreadable { detail } => RemoteSkillState::Unreadable {
                detail: detail.clone(),
            },
            SkillLoadState::UploadFailed { detail } => RemoteSkillState::UploadFailed {
                detail: detail.clone(),
            },
            SkillLoadState::NotLoaded => RemoteSkillState::NotLoaded,
        },
    })
}

fn fields(report: &CallReport) -> ToolCallUpdateFields {
    let kind = match report.tool {
        Tool::Read => ToolKind::Read,
        Tool::Search => ToolKind::Search,
        Tool::Edit | Tool::Write => ToolKind::Edit,
        Tool::Exec | Tool::Stop => ToolKind::Execute,
        Tool::Wait | Tool::LoadSkill => ToolKind::Read,
    };
    let title = match &report.subject {
        CallSubject::File { path } => path.clone(),
        CallSubject::Search { pattern, .. } => pattern.clone(),
        CallSubject::Command { command, .. } => command.clone(),
        CallSubject::Operation { id } => id.clone(),
        CallSubject::Skill { id } => report
            .skill
            .as_ref()
            .and_then(|skill| skill.name.clone())
            .unwrap_or_else(|| id.clone()),
    };
    ToolCallUpdateFields::new()
        .title(title)
        .kind(kind)
        .status(status(report))
        .locations(locations(report))
        .content(content(report))
}

fn status(report: &CallReport) -> ToolCallStatus {
    match &report.end {
        None => ToolCallStatus::InProgress,
        Some(end) if end.is_error => ToolCallStatus::Failed,
        // A command that failed did not do what it was meant to, as with the agents' own tools.
        Some(_) if has_failed(report.operation.as_ref()) => ToolCallStatus::Failed,
        Some(_) => ToolCallStatus::Completed,
    }
}

fn has_failed(operation: Option<&Operation>) -> bool {
    matches!(
        operation.and_then(Operation::outcome),
        Some(Outcome::Exited(status)) if *status != EndStatus::Code(0)
    )
}

fn receipt(report: &CallReport) -> Option<&WriteReceipt> {
    match &report.operation.as_ref()?.state {
        OperationState::Finished(Outcome::Written(receipt)) => Some(receipt),
        _ => None,
    }
}

fn locations(report: &CallReport) -> Vec<ToolCallLocation> {
    if let Some(receipt) = receipt(report) {
        let line = receipt
            .change
            .as_ref()
            .and_then(|change| u32::try_from(change.first_line).ok());
        return vec![ToolCallLocation::new(receipt.real_path.as_str()).line(line)];
    }
    match &report.subject {
        CallSubject::File { path } | CallSubject::Search { path, .. } => {
            vec![ToolCallLocation::new(path)]
        }
        CallSubject::Command { .. } | CallSubject::Operation { .. } | CallSubject::Skill { .. } => {
            Vec::new()
        }
    }
}

fn content(report: &CallReport) -> Vec<ToolCallContent> {
    if let Some(receipt) = receipt(report) {
        let Some(change) = &receipt.change else {
            return Vec::new();
        };
        let old = (!receipt.created).then(|| change.removed.clone());
        let diff = Diff::new(receipt.real_path.as_str(), change.added.clone()).old_text(old);
        return vec![ToolCallContent::Diff(diff)];
    }
    let text = match report.skill.as_ref().map(|skill| &skill.state) {
        // The text of the skill is for the agent.
        Some(SkillLoadState::Ready { directory }) => Some(directory.as_str()),
        Some(SkillLoadState::Unreadable { detail } | SkillLoadState::UploadFailed { detail }) => {
            Some(detail.as_str())
        }
        // What the agent is told about these reasons is not meant for the user, who gets a short
        // one.
        _ => report
            .end
            .as_ref()
            .filter(|end| matches!(end.refusal, None | Some(CallRefusal::Rejected)))
            .map(|end| end.text.as_str()),
    };
    text.filter(|text| !text.is_empty())
        .map(|text| {
            ToolCallContent::Content(Content::new(ContentBlock::Text(TextContent::new(text))))
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
#[path = "card_tests.rs"]
mod tests;
