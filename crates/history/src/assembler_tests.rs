use crate::assembler::{AssembledRecord, HistoryAssembler};
use crate::record::{HistoryRecord, ToolCallTiming};
use agent_client_protocol_schema::v1::StopReason;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use agent_client_protocol_schema::v1::{ContentChunk, MessageId, SessionUpdate};
use agent_client_protocol_schema::v1::{Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus};
use agent_client_protocol_schema::v1::{
    ToolCall, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
};
use pretty_assertions::assert_eq;

/// Builds one text chunk, optionally tied to a protocol message identity.
fn text_chunk(text: &str, message_id: Option<&str>) -> ContentChunk {
    let mut chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
    chunk.message_id = message_id.map(MessageId::new);
    chunk
}

/// Builds one agent message chunk.
fn agent_text(text: &str, message_id: Option<&str>) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(text_chunk(text, message_id))
}

/// Builds one agent reasoning chunk sharing the message-chunk merging rules.
fn thought_text(text: &str, message_id: Option<&str>) -> SessionUpdate {
    SessionUpdate::AgentThoughtChunk(text_chunk(text, message_id))
}

/// Names the assembled message text at one position, for compact assertions.
fn message_at(seq: u32, text: &str, message_id: Option<&str>) -> AssembledRecord {
    AssembledRecord {
        seq,
        record: HistoryRecord::Update {
            update: Box::new(agent_text(text, message_id)),
            tool_timing: None,
        },
    }
}

fn tool_status_update(tool_call_id: &str, status: ToolCallStatus) -> SessionUpdate {
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        ToolCallId::new(tool_call_id),
        ToolCallUpdateFields::new().status(status),
    ))
}

#[test]
fn merges_chunks_sharing_one_message_identity_into_a_single_record() {
    let mut assembler = HistoryAssembler::new(0);

    assert_eq!(
        assembler.push_update(&agent_text("Hel", Some("m1"))),
        vec![]
    );
    assert_eq!(
        assembler.push_update(&agent_text("lo ", Some("m1"))),
        vec![]
    );
    assert_eq!(
        assembler.push_update(&agent_text("there", Some("m1"))),
        vec![]
    );

    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(0, "Hello there", Some("m1")),
            AssembledRecord {
                seq: 1,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn settles_the_open_message_when_the_protocol_starts_a_new_one() {
    let mut assembler = HistoryAssembler::new(0);

    assembler.push_update(&agent_text("first", Some("m1")));

    // A changed messageId is ACP's signal that the previous message is complete,
    // so it reaches the file immediately rather than waiting for the turn.
    assert_eq!(
        assembler.push_update(&agent_text("second", Some("m2"))),
        vec![message_at(0, "first", Some("m1"))],
    );
    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(1, "second", Some("m2")),
            AssembledRecord {
                seq: 2,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn keeps_messages_and_thoughts_on_independent_streams() {
    let mut assembler = HistoryAssembler::new(0);

    assembler.push_update(&agent_text("answer ", None));
    assembler.push_update(&thought_text("reasoning ", None));
    assembler.push_update(&agent_text("continues", None));
    assembler.push_update(&thought_text("continues", None));

    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(0, "answer continues", None),
            AssembledRecord {
                seq: 1,
                record: HistoryRecord::Update {
                    update: Box::new(thought_text("reasoning continues", None)),
                    tool_timing: None,
                },
            },
            AssembledRecord {
                seq: 2,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn keeps_text_that_resumed_after_a_tool_call_behind_it() {
    let mut assembler = HistoryAssembler::new(0);

    // ACP makes `messageId` optional, and an agent that omits it streams text
    // whose runs cannot be told apart. Contiguity is then the only evidence that
    // chunks are one message, so the tool call between these two proves they are
    // not: merging them would anchor the second run to position 0 and record the
    // agent summarizing work before the tool call it describes.
    assembler.push_update(&agent_text("Let me look", None));
    let opened = assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed),
    ));
    assembler.push_update(&agent_text("here is what I found", None));

    assert_eq!(
        opened,
        vec![
            message_at(0, "Let me look", None),
            AssembledRecord {
                seq: 1,
                record: HistoryRecord::Update {
                    update: Box::new(SessionUpdate::ToolCall(
                        ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed),
                    )),
                    tool_timing: None,
                },
            },
        ],
    );
    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(2, "here is what I found", None),
            AssembledRecord {
                seq: 3,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn keeps_an_identified_message_whole_across_a_tool_call_it_spans() {
    let mut assembler = HistoryAssembler::new(0);

    // A `messageId` is ACP's own statement that these chunks are one message, so
    // an interleaved tool call does not divide it and the position it opened at
    // still describes where it belongs.
    assembler.push_update(&agent_text("reading, ", Some("m1")));
    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed),
    ));
    assembler.push_update(&agent_text("done", Some("m1")));

    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(0, "reading, done", Some("m1")),
            AssembledRecord {
                seq: 2,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn writes_a_tool_call_once_it_reaches_a_terminal_status() {
    let mut assembler = HistoryAssembler::new(0);

    let opened = ToolCall::new("t1", "Read file").status(ToolCallStatus::Pending);
    assert_eq!(
        assembler.push_update(&SessionUpdate::ToolCall(opened)),
        vec![],
    );
    assert_eq!(
        assembler.push_update(&tool_status_update("t1", ToolCallStatus::InProgress)),
        vec![],
    );

    let settled = ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed);
    assert_eq!(
        assembler.push_update(&tool_status_update("t1", ToolCallStatus::Completed)),
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(settled)),
                tool_timing: None,
            },
        }],
    );
}

#[test]
fn reissues_a_settled_tool_call_under_its_original_position() {
    let mut assembler = HistoryAssembler::new(0);

    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Run tests").status(ToolCallStatus::Completed),
    ));

    // A provider that corrects a finished call must not create a second entry;
    // readers resolve the repeated position by keeping the last record.
    let corrected = assembler.push_update(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "t1",
        ToolCallUpdateFields::new().status(ToolCallStatus::Failed),
    )));
    assert_eq!(
        corrected,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(
                    ToolCall::new("t1", "Run tests").status(ToolCallStatus::Failed),
                )),
                tool_timing: None,
            },
        }],
    );
}

#[test]
fn preserves_appearance_order_when_a_tool_settles_after_a_later_message() {
    let mut assembler = HistoryAssembler::new(0);

    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Search").status(ToolCallStatus::InProgress),
    ));
    assembler.push_update(&agent_text("meanwhile", Some("m1")));
    let settled = assembler.push_update(&tool_status_update("t1", ToolCallStatus::Completed));

    // The tool is written after the message but keeps the earlier position, which
    // is the only thing that lets a reader rebuild the timeline.
    assert_eq!(
        settled,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(
                    ToolCall::new("t1", "Search").status(ToolCallStatus::Completed),
                )),
                tool_timing: None,
            },
        }],
    );
    assert_eq!(assembler.next_seq(), 2);
}

#[test]
fn settles_a_tool_call_the_provider_never_reported_finishing() {
    let mut assembler = HistoryAssembler::new(0);

    // The agent opens a call, moves straight on to unrelated output, and ends the
    // turn on its own terms without ever reporting a terminal status.
    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Read file").status(ToolCallStatus::InProgress),
    ));
    assembler.push_update(&agent_text("here is what I found", Some("m1")));

    let mut settled_call = ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed);
    settled_call.meta = Some(
        serde_json::from_value(serde_json::json!({
            crate::TURN_END_SETTLED_META_KEY: true
        }))
        .unwrap(),
    );
    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            AssembledRecord {
                seq: 0,
                record: HistoryRecord::Update {
                    update: Box::new(SessionUpdate::ToolCall(settled_call)),
                    tool_timing: None,
                },
            },
            message_at(1, "here is what I found", Some("m1")),
            AssembledRecord {
                seq: 2,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn keeps_an_unfinished_tool_call_unfinished_when_the_turn_was_cut_short() {
    // Every ending other than the agent stopping on its own terms may have
    // interrupted the call, so none of them may credit it with success. Ora's
    // runtime records a broken connection and a failed prompt as `Cancelled`, so
    // these cover network failure and user cancellation alike.
    for stop_reason in [
        StopReason::Cancelled,
        StopReason::MaxTokens,
        StopReason::MaxTurnRequests,
        StopReason::Refusal,
    ] {
        let mut assembler = HistoryAssembler::new(0);
        assembler.push_update(&SessionUpdate::ToolCall(
            ToolCall::new("t1", "Run tests").status(ToolCallStatus::InProgress),
        ));

        assert_eq!(
            assembler.end_turn(stop_reason, None, None),
            vec![
                AssembledRecord {
                    seq: 0,
                    record: HistoryRecord::Update {
                        update: Box::new(SessionUpdate::ToolCall(
                            ToolCall::new("t1", "Run tests").status(ToolCallStatus::InProgress),
                        )),
                        tool_timing: None,
                    },
                },
                AssembledRecord {
                    seq: 1,
                    record: HistoryRecord::TurnEnded {
                        stop_reason,
                        ended_by: None,
                        failure: None,
                    },
                },
            ],
            "{stop_reason:?} must not record an outcome the provider never gave",
        );
    }
}

#[test]
fn never_reinterprets_a_failure_the_provider_did_report() {
    let mut assembler = HistoryAssembler::new(0);

    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Fetch data").status(ToolCallStatus::Failed),
    ));

    // The turn ending cleanly says nothing about a call that already failed.
    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![AssembledRecord {
            seq: 1,
            record: HistoryRecord::TurnEnded {
                stop_reason: StopReason::EndTurn,
                ended_by: None,
                failure: None,
            },
        }],
    );
}

#[test]
fn synthesizes_a_tool_call_from_an_update_that_arrived_without_its_opening() {
    let mut assembler = HistoryAssembler::new(0);

    let records = assembler.push_update(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "t9",
        ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
    )));

    assert_eq!(
        records,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(
                    ToolCall::new("t9", "Tool call").status(ToolCallStatus::Completed),
                )),
                tool_timing: None,
            },
        }],
    );
}

#[test]
fn keeps_only_the_final_plan_snapshot() {
    let mut assembler = HistoryAssembler::new(0);
    let final_plan = Plan::new(vec![PlanEntry::new(
        "ship it",
        PlanEntryPriority::High,
        PlanEntryStatus::Completed,
    )]);

    assembler.push_update(&SessionUpdate::Plan(Plan::new(vec![PlanEntry::new(
        "ship it",
        PlanEntryPriority::High,
        PlanEntryStatus::Pending,
    )])));
    assert_eq!(
        assembler.push_update(&SessionUpdate::Plan(final_plan.clone())),
        vec![],
    );

    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            AssembledRecord {
                seq: 0,
                record: HistoryRecord::Update {
                    update: Box::new(SessionUpdate::Plan(final_plan)),
                    tool_timing: None,
                },
            },
            AssembledRecord {
                seq: 1,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                },
            },
        ],
    );
}

#[test]
fn records_the_prompt_ora_kept_and_ignores_the_provider_echo() {
    let mut assembler = HistoryAssembler::new(0);
    let prompt = vec![ContentBlock::Text(TextContent::new("what the user typed"))];

    let recorded = assembler.push_user_prompt(&prompt);
    let echo = assembler.push_update(&SessionUpdate::UserMessageChunk(ContentChunk::new(
        ContentBlock::Text(TextContent::new("injected context + what the user typed")),
    )));

    assert_eq!(
        recorded,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::UserMessageChunk(ContentChunk::new(
                    ContentBlock::Text(TextContent::new("what the user typed")),
                ))),
                tool_timing: None,
            },
        }],
    );
    assert_eq!(echo, vec![]);
}

#[test]
fn drops_session_chrome_that_every_binding_reestablishes() {
    use agent_client_protocol_schema::v1::{SessionInfoUpdate, UsageUpdate};
    let mut assembler = HistoryAssembler::new(0);

    assert_eq!(
        assembler.push_update(&SessionUpdate::UsageUpdate(UsageUpdate::new(10, 100))),
        vec![],
    );
    assert_eq!(
        assembler.push_update(&SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new())),
        vec![],
    );
    assert_eq!(assembler.next_seq(), 0);
}

#[test]
fn settles_content_that_cannot_merge_where_it_arrived() {
    use agent_client_protocol_schema::v1::ImageContent;
    let mut assembler = HistoryAssembler::new(0);
    let image = ContentBlock::Image(ImageContent::new("data", "image/png"));
    let mut expected_chunk = ContentChunk::new(image.clone());
    expected_chunk.message_id = Some("m1".into());

    let mut chunk = ContentChunk::new(image);
    chunk.message_id = Some("m1".into());
    let records = assembler.push_update(&SessionUpdate::AgentMessageChunk(chunk));

    assert_eq!(
        records,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::AgentMessageChunk(expected_chunk)),
                tool_timing: None,
            },
        }],
    );
}

/// `pending_records` snapshots only items not yet durable: a tool that already settled and was
/// written stays out, so the merged replay prefix does not duplicate it.
#[test]
fn pending_records_excludes_written_tools() {
    let mut assembler = HistoryAssembler::new(0);
    // A completed tool settles immediately and is written.
    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t1", "Read file").status(ToolCallStatus::Completed),
    ));
    // An in-progress tool is still pending.
    assembler.push_update(&SessionUpdate::ToolCall(
        ToolCall::new("t2", "Run tests").status(ToolCallStatus::InProgress),
    ));

    let pending = assembler.pending_records();
    assert_eq!(pending.len(), 1);
    let HistoryRecord::Update { update, .. } = &pending[0].record else {
        panic!("expected an update record");
    };
    let SessionUpdate::ToolCall(call) = update.as_ref() else {
        panic!("expected a tool call");
    };
    assert_eq!(call.tool_call_id, ToolCallId::new("t2"));
}

#[test]
fn turn_end_flushes_the_latest_timing_for_an_open_tool() {
    let mut assembler = HistoryAssembler::new(0);
    let opening = SessionUpdate::ToolCall(
        ToolCall::new("timed", "Long test").status(ToolCallStatus::InProgress),
    );
    let started = ToolCallTiming {
        started_at: "2026-09-11T10:00:00+08:00".to_string(),
        duration_ms: None,
    };
    assert_eq!(
        assembler.push_timed_update(&opening, started.clone()),
        vec![]
    );
    let finished = ToolCallTiming {
        duration_ms: Some(90_000),
        ..started
    };
    assembler.update_tool_timing(&ToolCallId::new("timed"), finished.clone());

    let records = assembler.end_turn(StopReason::Cancelled, None, None);
    let HistoryRecord::Update { tool_timing, .. } = &records[0].record else {
        panic!("expected tool update");
    };
    assert_eq!(tool_timing, &Some(finished));
}

/// Reusing message IDs after a resend must not combine cancelled text with the deliverable.
#[test]
fn retry_flushes_text_without_closing_the_user_turn() {
    let mut assembler = HistoryAssembler::new(0);
    assembler.push_update(&agent_text("old", Some("m1")));
    assert_eq!(
        assembler.retry_prompt(),
        vec![
            message_at(0, "old", Some("m1")),
            AssembledRecord {
                seq: 1,
                record: HistoryRecord::PromptRetried
            },
        ]
    );
    assembler.push_update(&agent_text("new", Some("m1")));
    assert_eq!(
        assembler.end_turn(StopReason::EndTurn, None, None),
        vec![
            message_at(2, "new", Some("m1")),
            AssembledRecord {
                seq: 3,
                record: HistoryRecord::TurnEnded {
                    stop_reason: StopReason::EndTurn,
                    ended_by: None,
                    failure: None,
                }
            },
        ]
    );
}

#[test]
fn retry_attributes_late_tool_deltas_to_the_opening_attempt() {
    let mut assembler = HistoryAssembler::new(0);
    let old = ToolCall::new("shared", "old tool").status(ToolCallStatus::Pending);
    assembler.push_update(&SessionUpdate::ToolCall(old.clone()));
    assembler.retry_prompt();
    assembler.retry_prompt();

    // ACP deltas may omit both title and source. Position and metadata come from the opening.
    let done = tool_status_update("shared", ToolCallStatus::Completed);
    let late = assembler.push_update(&done);
    assert_eq!(
        late,
        vec![AssembledRecord {
            seq: 0,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(
                    old.status(ToolCallStatus::Completed)
                )),
                tool_timing: None,
            },
        }]
    );

    // An explicit opening in the replacement attempt legitimately reuses the same ID.
    assembler.push_update(&SessionUpdate::ToolCall(ToolCall::new(
        "shared", "new tool",
    )));
    let fresh = assembler.push_update(&done);
    assert_eq!(fresh[0].seq, 3);
    assert_eq!(assembler.end_turn(StopReason::EndTurn, None, None).len(), 1);
}

/// An unscoped delta uses the new opening once a retry has reopened the same ID.
#[test]
fn retry_routes_tool_deltas_to_the_reopened_id() {
    let mut assembler = HistoryAssembler::new(0);
    let old = ToolCall::new("shared", "old tool").status(ToolCallStatus::Pending);
    assembler.push_update(&SessionUpdate::ToolCall(old));
    assembler.retry_prompt();

    let reopened = ToolCall::new("shared", "new tool").status(ToolCallStatus::Pending);
    assembler.push_update(&SessionUpdate::ToolCall(reopened.clone()));

    // ACP has no attempt identifier on the delta, so the assembler uses the active slot.
    assert_eq!(
        assembler.push_update(&tool_status_update("shared", ToolCallStatus::Completed)),
        vec![AssembledRecord {
            seq: 2,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(
                    reopened.status(ToolCallStatus::Completed)
                )),
                tool_timing: None,
            },
        }]
    );
}

#[test]
fn only_an_unretried_turn_can_imply_success_for_an_open_parent_tool() {
    for status in [ToolCallStatus::Pending, ToolCallStatus::InProgress] {
        let tool = ToolCall::new("shared", "deliver").status(status);
        let record_at = |seq, call| AssembledRecord {
            seq,
            record: HistoryRecord::Update {
                update: Box::new(SessionUpdate::ToolCall(call)),
                tool_timing: None,
            },
        };
        let mut assembler = HistoryAssembler::new(0);
        assembler.push_update(&SessionUpdate::ToolCall(tool.clone()));
        assert_eq!(assembler.retry_prompt()[0], record_at(0, tool.clone()));
        assembler.push_update(&SessionUpdate::ToolCall(tool.clone()));
        assert_eq!(
            assembler.end_turn(StopReason::EndTurn, None, None)[0],
            record_at(2, tool.clone())
        );
        assembler.push_update(&SessionUpdate::ToolCall(tool.clone()));
        let mut settled = tool.status(ToolCallStatus::Completed);
        settled.meta = Some(
            serde_json::from_value(serde_json::json!({
                crate::TURN_END_SETTLED_META_KEY: true
            }))
            .unwrap(),
        );
        assert_eq!(
            assembler.end_turn(StopReason::EndTurn, None, None)[0],
            record_at(4, settled)
        );
    }
}

/// The end of a call that was kept open is recorded where the call began, without a duration that
/// nobody measured.
#[test]
fn records_the_end_of_a_call_that_outlives_its_turn() {
    let mut assembler = HistoryAssembler::new(0);
    for id in ["kept", "other"] {
        assembler.push_timed_update(
            &SessionUpdate::ToolCall(ToolCall::new(id, "Load").status(ToolCallStatus::InProgress)),
            ToolCallTiming {
                started_at: "2026-09-11T10:00:00+08:00".to_string(),
                duration_ms: None,
            },
        );
    }
    assembler.outlive_turn(&"kept".into());
    let ended = assembler.end_turn(StopReason::EndTurn, None, None);
    let status = |records: &[AssembledRecord], position: usize| {
        let HistoryRecord::Update { update, .. } = &records[position].record else {
            panic!("expected an update record");
        };
        let SessionUpdate::ToolCall(call) = update.as_ref() else {
            panic!("expected a tool call");
        };
        call.status
    };
    assert_eq!(
        (status(&ended, 0), status(&ended, 1)),
        (ToolCallStatus::InProgress, ToolCallStatus::Completed)
    );

    let end = |id: &str| {
        ToolCallUpdate::new(
            id.to_string(),
            ToolCallUpdateFields::new().status(ToolCallStatus::Failed),
        )
    };
    assert_eq!(assembler.push_late_update(&end("other")), Vec::new());
    let late = assembler.push_late_update(&end("kept"));
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].seq, ended[0].seq);
    assert_eq!(status(&late, 0), ToolCallStatus::Failed);
    // It is over now.
    assert_eq!(assembler.push_late_update(&end("kept")), Vec::new());
}
