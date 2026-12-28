//! Maps persisted completion blockers and turn keys onto their public contract shapes.

use crate::workflow::run::completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, TurnKey,
};
use ora_contracts::{
    WorkflowNodeCompletionBlocker, WorkflowNodeCompletionBlockerKind,
    WorkflowNodeCompletionBlockerParams, WorkflowNodeTurnKey,
};

/// Maps one persisted blocker onto the contract shape carried by the rejection.
pub(super) fn to_contract_blocker(blocker: &CompletionBlocker) -> WorkflowNodeCompletionBlocker {
    let kind = match blocker.kind {
        CompletionBlockerKind::TurnStopped => WorkflowNodeCompletionBlockerKind::TurnStopped,
        CompletionBlockerKind::TurnTruncated => WorkflowNodeCompletionBlockerKind::TurnTruncated,
        CompletionBlockerKind::TurnRefused => WorkflowNodeCompletionBlockerKind::TurnRefused,
        CompletionBlockerKind::TurnUnknown => WorkflowNodeCompletionBlockerKind::TurnUnknown,
        CompletionBlockerKind::TurnUnconfirmed => {
            WorkflowNodeCompletionBlockerKind::TurnUnconfirmed
        }
        CompletionBlockerKind::AgentSignalPending => {
            WorkflowNodeCompletionBlockerKind::AgentSignalPending
        }
        CompletionBlockerKind::AgentConfirmationPending => {
            WorkflowNodeCompletionBlockerKind::AgentConfirmationPending
        }
        CompletionBlockerKind::StructuredInvalid => {
            WorkflowNodeCompletionBlockerKind::StructuredInvalid
        }
        CompletionBlockerKind::OutputMissing => WorkflowNodeCompletionBlockerKind::OutputMissing,
        CompletionBlockerKind::FileMissing => WorkflowNodeCompletionBlockerKind::FileMissing,
        CompletionBlockerKind::FileUnchanged => WorkflowNodeCompletionBlockerKind::FileUnchanged,
        CompletionBlockerKind::ChecklistMissing => {
            WorkflowNodeCompletionBlockerKind::ChecklistMissing
        }
        CompletionBlockerKind::ChecklistConfirmationPending => {
            WorkflowNodeCompletionBlockerKind::ChecklistConfirmationPending
        }
        CompletionBlockerKind::ChecklistItemMissing => {
            WorkflowNodeCompletionBlockerKind::ChecklistItemMissing
        }
        CompletionBlockerKind::ChecklistItemUnchanged => {
            WorkflowNodeCompletionBlockerKind::ChecklistItemUnchanged
        }
        CompletionBlockerKind::TaskVerdictFailed => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictFailed
        }
        CompletionBlockerKind::TaskVerdictMissing => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictMissing
        }
        CompletionBlockerKind::TaskVerdictExpired => {
            WorkflowNodeCompletionBlockerKind::TaskVerdictExpired
        }
    };
    WorkflowNodeCompletionBlocker {
        kind,
        message: blocker
            .params
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        params: blocker
            .params
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(|path| WorkflowNodeCompletionBlockerParams {
                path: Some(path.to_string()),
            }),
    }
}

/// Maps one persisted turn key onto the contract shape carried by a conflict.
pub(super) fn to_contract_turn_key(key: TurnKey) -> WorkflowNodeTurnKey {
    WorkflowNodeTurnKey {
        user_seq: key.user_seq,
        ended_seq: key.ended_seq,
    }
}
