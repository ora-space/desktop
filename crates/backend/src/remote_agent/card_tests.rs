use agent_client_protocol_schema::v1::{
    Content, ContentBlock, Diff, TextContent, ToolCallContent, ToolCallLocation, ToolCallStatus,
};
use ora_agent_runtime::{HostCall, HostCallSink};
use ora_contracts::{
    REMOTE_CALL_META_KEY, RemoteCall, RemoteCommandEnd, RemoteOperation, RemoteOperationState,
    RemoteOperationSubject, RemoteRefusal, RemoteSkill, RemoteSkillLoad, RemoteSkillState,
    RemoteTool, RemoteUploadProgress, ServerSkillExclusion,
};
use ora_domain::{RemoteConnectionId, RemoteOperationKind, SessionId};
use ora_remote_operations::{Operation, OperationState, Outcome};
use ora_remote_protocol::{
    CommandMode, EndStatus, OperationId, OperationSubject, RemotePath, RemoteProcesses,
    Sha256Digest, TextChange, WriteReceipt,
};
use ora_remote_tools::{
    CallEnd, CallId, CallRefusal, CallReport, CallSubject, SkillLoad, SkillLoadState, Tool,
    Unsuited, UploadProgress,
};
use pretty_assertions::assert_eq;
use uuid::Uuid;

use super::TurnCards;
use crate::remote_agent::skill_loads::SkillLoads;

fn path(path: &str) -> RemotePath {
    RemotePath::new(path).expect("path")
}

fn operation(kind: RemoteOperationKind, subject: OperationSubject, outcome: Outcome) -> Operation {
    Operation {
        id: OperationId::new("operation-1").expect("id"),
        connection: RemoteConnectionId::new("connection"),
        session: Some(SessionId::new("session")),
        turn: None,
        kind,
        subject,
        state: OperationState::Finished(outcome),
        processes: RemoteProcesses::None,
        stop: None,
        told: false,
        created_at_ms: 1000,
        finished_at_ms: Some(2000),
    }
}

fn command(state: OperationState) -> Operation {
    let subject = OperationSubject::Command {
        command: "make".to_owned(),
        directory: path("/srv/app"),
        mode: CommandMode::Background,
    };
    let outcome = Outcome::Exited(EndStatus::Code(0));
    Operation {
        state,
        ..operation(RemoteOperationKind::BackgroundCommand, subject, outcome)
    }
}

fn report(id: &str, tool: Tool, subject: CallSubject) -> CallReport {
    CallReport {
        id: CallId::Agent(id.to_owned()),
        tool,
        server: "Build box".to_owned(),
        subject,
        operation: None,
        skill: None,
        end: None,
    }
}

fn end(text: &str) -> Option<CallEnd> {
    Some(CallEnd {
        is_error: false,
        refusal: None,
        resumes: None,
        text: text.to_owned(),
    })
}

fn text(text: &str) -> Vec<ToolCallContent> {
    vec![ToolCallContent::Content(Content::new(ContentBlock::Text(
        TextContent::new(text),
    )))]
}

/// What the runtime gets for these reports of one turn.
fn cards(reports: &[CallReport]) -> Vec<HostCall> {
    let (sink, mut incoming) = HostCallSink::open();
    let cards = TurnCards::new(sink);
    for report in reports {
        cards.show(report);
    }
    std::iter::from_fn(|| incoming.try_recv().ok())
        .map(|(_turn, card)| card)
        .collect()
}

fn facts(call: &HostCall) -> RemoteCall {
    serde_json::from_value(call.meta[REMOTE_CALL_META_KEY].clone()).expect("facts")
}

/// The change comes from the server's receipt and says where it was made.
#[test]
fn a_change_shows_the_servers_receipt() {
    let edit = OperationSubject::Edit {
        path: path("/srv/app/link"),
    };
    let receipt = WriteReceipt {
        real_path: path("/etc/motd"),
        outside_project: true,
        created: false,
        sha256: Sha256Digest::of(b"new\n"),
        change: Some(TextChange {
            first_line: 3,
            removed: "old\n".to_owned(),
            added: "new\n".to_owned(),
            shortened: false,
        }),
    };
    let subject = CallSubject::File {
        path: "/srv/app/link".to_owned(),
    };
    let cards = cards(&[CallReport {
        operation: Some(operation(
            RemoteOperationKind::Edit,
            edit,
            Outcome::Written(receipt),
        )),
        end: end("Changed."),
        ..report("call-1", Tool::Edit, subject)
    }]);
    let [card] = cards.as_slice() else {
        panic!("one card expected: {cards:?}");
    };
    assert_eq!(card.fields.status, Some(ToolCallStatus::Completed));
    assert_eq!(
        card.fields.locations,
        Some(vec![ToolCallLocation::new("/etc/motd").line(3)])
    );
    let diff = Diff::new("/etc/motd", "new\n").old_text("old\n".to_owned());
    assert_eq!(card.fields.content, Some(vec![ToolCallContent::Diff(diff)]));
    assert_eq!(
        facts(card).operation.map(|operation| operation.state),
        Some(RemoteOperationState::Written {
            real_path: "/etc/motd".to_owned(),
            outside_project: true,
            created: false,
        })
    );
}

/// Waiting for a command updates its card and gives the waiting call none of its own.
#[test]
fn waiting_updates_the_card_of_the_command() {
    let run = CallSubject::Command {
        command: "make".to_owned(),
        directory: "/srv/app".to_owned(),
    };
    let wait = CallSubject::Operation {
        id: "operation-1".to_owned(),
    };
    let failed = OperationState::Finished(Outcome::Exited(EndStatus::Code(2)));
    let cards = cards(&[
        CallReport {
            operation: Some(command(OperationState::Started)),
            end: end("started\n"),
            ..report("call-1", Tool::Exec, run)
        },
        CallReport {
            operation: Some(command(failed)),
            end: end("broken\n"),
            ..report("call-2", Tool::Wait, wait)
        },
    ]);
    let base = RemoteCall {
        tool: RemoteTool::Exec,
        server: "Build box".to_owned(),
        operation: Some(RemoteOperation {
            id: "operation-1".to_owned(),
            session_id: Some("session".to_owned()),
            subject: RemoteOperationSubject::Command {
                command: "make".to_owned(),
                directory: "/srv/app".to_owned(),
                background: true,
            },
            state: RemoteOperationState::Running,
            processes: Vec::new(),
            may_run: true,
            stop: None,
            created_at: 1000,
            finished_at: Some(2000),
        }),
        skill: None,
        refusal: None,
        belongs_to: None,
    };
    let mut ended = base.clone();
    if let Some(operation) = &mut ended.operation {
        operation.state = RemoteOperationState::Exited {
            end: RemoteCommandEnd::Code(2),
        };
        operation.may_run = false;
    }
    let waiting = RemoteCall {
        tool: RemoteTool::Wait,
        operation: None,
        belongs_to: Some("operation-1".to_owned()),
        ..base.clone()
    };
    let shown: Vec<_> = cards
        .iter()
        .map(|card| (card.id.to_string(), facts(card)))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("call-1".to_owned(), base),
            ("call-2".to_owned(), waiting),
            ("call-1".to_owned(), ended),
        ]
    );
    assert_eq!(cards[2].fields.status, Some(ToolCallStatus::Failed));
    assert_eq!(cards[2].fields.content, Some(text("broken\n")));
}

/// Without a number of the agent the card stands on its own.
#[test]
fn a_refused_call_without_a_number_keeps_its_reason() {
    let number = Uuid::nil();
    let run = CallSubject::Command {
        command: "make".to_owned(),
        directory: "/srv/app".to_owned(),
    };
    let cards = cards(&[CallReport {
        id: CallId::Own(number),
        end: Some(CallEnd {
            is_error: true,
            refusal: Some(CallRefusal::Disconnected),
            resumes: None,
            text: "for the agent".to_owned(),
        }),
        ..report("", Tool::Exec, run)
    }]);
    let [card] = cards.as_slice() else {
        panic!("one card expected: {cards:?}");
    };
    assert_eq!(
        (card.id.to_string(), card.named_by_agent),
        (format!("ora-call-{number}"), false)
    );
    assert_eq!(card.fields.status, Some(ToolCallStatus::Failed));
    assert_eq!(card.fields.content, Some(Vec::new()));
    assert_eq!(facts(card).refusal, Some(RemoteRefusal::Disconnected));
}

/// A loaded skill shows where it is; its instructions are for the agent.
#[test]
fn a_skill_shows_its_place_and_not_its_text() {
    let load = |state, end| CallReport {
        skill: Some(SkillLoad {
            name: Some("notes".to_owned()),
            state,
        }),
        end,
        ..report(
            "call-1",
            Tool::LoadSkill,
            CallSubject::Skill {
                id: "id-1".to_owned(),
            },
        )
    };
    let directory = path("/home/alice/.ora-remote/skills/1");
    let reports = [
        load(SkillLoadState::Loading(None), None),
        load(
            SkillLoadState::Ready {
                directory: directory.clone(),
            },
            end("The whole SKILL.md"),
        ),
        load(
            SkillLoadState::Unsuited(Unsuited::OutsideLink("data".to_owned())),
            end(""),
        ),
    ];
    let shown: Vec<_> = cards(&reports)
        .into_iter()
        .map(|card| {
            let skill = facts(&card).skill.expect("skill");
            (
                card.fields.title,
                card.fields.content,
                skill,
                card.outlives_turn,
            )
        })
        .collect();
    let expected = |content, state| {
        let skill = RemoteSkill {
            id: "id-1".to_owned(),
            name: Some("notes".to_owned()),
            state,
        };
        let is_loading = skill.state == RemoteSkillState::Loading { progress: None };
        (Some("notes".to_owned()), Some(content), skill, is_loading)
    };
    assert_eq!(
        shown,
        vec![
            expected(Vec::new(), RemoteSkillState::Loading { progress: None }),
            expected(
                text(directory.as_str()),
                RemoteSkillState::Ready {
                    directory: directory.as_str().to_owned()
                }
            ),
            expected(
                Vec::new(),
                RemoteSkillState::NotOffered {
                    reason: ServerSkillExclusion::OutsideLink
                }
            ),
        ]
    );
}

/// Clients that have the conversation open ask for the latest about each load.
#[test]
fn the_latest_about_a_load_can_be_asked_for() {
    let load = |id: &str, state, end| CallReport {
        skill: Some(SkillLoad { name: None, state }),
        end,
        ..report(
            id,
            Tool::LoadSkill,
            CallSubject::Skill {
                id: "id-1".to_owned(),
            },
        )
    };
    let refused = Some(CallEnd {
        is_error: true,
        refusal: Some(CallRefusal::Disconnected),
        resumes: None,
        text: String::new(),
    });
    let (sink, mut incoming) = HostCallSink::open();
    let cards = TurnCards::new(sink);
    let progress = UploadProgress {
        sent: 10,
        total: 40,
    };
    let session = SessionId::new("session");
    let loads = SkillLoads::default();
    for report in [
        load("call-1", SkillLoadState::Loading(None), None),
        load("call-2", SkillLoadState::Loading(None), None),
        load("call-2", SkillLoadState::Loading(Some(progress)), None),
        load("call-1", SkillLoadState::NotLoaded, refused),
    ] {
        loads.record(&session, cards.show(&report).expect("a load"));
    }
    // The history keeps the cards, and nobody wants to read there how an upload went on.
    let shown = std::iter::from_fn(|| incoming.try_recv().ok()).count();
    assert_eq!(shown, 3);
    let read = CallSubject::File {
        path: "/srv/app/a.txt".to_owned(),
    };
    assert_eq!(cards.show(&report("call-3", Tool::Read, read)), None);

    let expected = |id: &str, state, refusal| RemoteSkillLoad {
        call_id: id.to_owned(),
        skill: RemoteSkill {
            id: "id-1".to_owned(),
            name: None,
            state,
        },
        refusal,
    };
    assert_eq!(
        loads.of(&session),
        vec![
            expected(
                "call-1",
                RemoteSkillState::NotLoaded,
                Some(RemoteRefusal::Disconnected)
            ),
            expected(
                "call-2",
                RemoteSkillState::Loading {
                    progress: Some(RemoteUploadProgress {
                        sent_bytes: 10,
                        total_bytes: 40,
                    }),
                },
                None
            ),
        ]
    );
    assert_eq!(loads.of(&SessionId::new("another")), Vec::new());
}
