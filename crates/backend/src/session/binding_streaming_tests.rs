use super::*;
use crate::error::ErrorClassification;
use crate::native_session::NativeSessions;
use crate::session::bindings::{
    BindingLimits, BindingProjectionCache, owned_agent_session_ids_with_limits, read_with_limits,
    scan_history_file,
};
use ora_history::{history_path, relative_history_file};
use pretty_assertions::assert_eq;
use std::ffi::OsString;
use std::path::Path;

/// Builds a settled tool-call `Update` history record with a caller-chosen payload size.
pub(super) fn tool_update_record(tool_id: &str, status: &str, payload: &str) -> HistoryRecord {
    serde_json::from_value(serde_json::json!({
        "type": "update",
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": tool_id,
            "title": "tool",
            "status": status,
            "rawOutput": { "stdout": payload }
        }
    }))
    .expect("valid tool update record")
}

/// Seeds a minimal Claude Code native session file under `claude_root/projects/demo/<id>.jsonl`.
pub(super) fn write_claude_native_session(claude_root: &Path, id: &str, cwd: &str) {
    let dir = claude_root.join("projects").join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        serde_json::json!({
            "type": "user",
            "sessionId": id,
            "cwd": cwd,
            "timestamp": "2026-12-10T10:00:00Z",
            "message": { "role": "user", "content": "hello" }
        }),
        serde_json::json!({
            "type": "assistant",
            "sessionId": id,
            "cwd": cwd,
            "timestamp": "2026-12-10T10:01:00Z",
            "message": {
                "id": format!("msg-{id}"),
                "role": "assistant",
                "content": [{ "type": "text", "text": "world" }]
            }
        }),
    ];
    let mut content = String::new();
    for line in lines {
        content.push_str(&line.to_string());
        content.push('\n');
    }
    std::fs::write(dir.join(format!("{id}.jsonl")), content).unwrap();
}

/// Builds a `NativeSessions` handle wired to `fixture`'s real SQLite/history and a temp Claude root.
pub(super) fn native_sessions_for(fixture: &Fixture, claude_root: &Path) -> NativeSessions {
    let claude_dir = OsString::from(claude_root.as_os_str());
    let empty = OsString::from(fixture._temporary.path().join("absent-store").as_os_str());
    let cache = OsString::from(fixture._temporary.path().join("cache").as_os_str());
    let home = OsString::from(fixture._temporary.path().join("home").as_os_str());
    NativeSessions::with_lookup(
        fixture.sessions.repository.clone(),
        fixture._temporary.path().join("sessions"),
        move |key| match key {
            "CLAUDE_CONFIG_DIR" => Some(claude_dir.clone()),
            "XDG_DATA_HOME" | "PI_CODING_AGENT_DIR" => Some(empty.clone()),
            "XDG_CACHE_HOME" | "LOCALAPPDATA" => Some(cache.clone()),
            "HOME" | "USERPROFILE" => Some(home.clone()),
            _ => None,
        },
    )
}

/// A > 8 MiB history (including a > 1 MiB single `Update` line and an `AgentSwitched` past 8 MiB)
/// streams cleanly to `Readable`, still marks both old and current bindings `ora`, and keeps
/// unrelated external native sessions resumable.
#[test]
fn long_history_over_8_mib_streams_bindings_and_keeps_unrelated_native_resumes_working() {
    run_test(async {
        let fixture = Fixture::stopped();
        let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let old_id = "11111111-1111-4111-8111-111111111111";
        let current_id = "22222222-2222-4222-8222-222222222222";
        let external_id = "33333333-3333-4333-8333-333333333333";

        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                claude_agent.clone(),
                current_id,
                2,
            )
            .unwrap();

        let root = fixture._temporary.path().join("sessions");
        let path = history_path(&root, "session-1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = String::new();
        let mut initial_meta = meta(&fixture, old_id);
        initial_meta.agent_ref = claude_agent.clone();
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:00:00+08:00",
                0,
                HistoryRecord::Meta(initial_meta),
            ))
            .unwrap(),
        );
        bytes.push('\n');

        // Single oversized `Update` line (> 1 MiB line buffer cap).
        let huge_payload = "x".repeat(1_200_000);
        let oversized_update = tool_update_record("tool-huge", "completed", &huge_payload);
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:01:00+08:00",
                1,
                oversized_update,
            ))
            .unwrap(),
        );
        bytes.push('\n');

        // Push total file size comfortably past 8 MiB with ordinary `Update` records.
        let medium_payload = "y".repeat(64 * 1024);
        let medium_line = format!(
            "{}\n",
            serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:02:00+08:00",
                2,
                tool_update_record("tool-pad", "completed", &medium_payload),
            ))
            .unwrap()
        );
        for _ in 0..130 {
            bytes.push_str(&medium_line);
        }
        assert!(bytes.len() > 9 * 1024 * 1024);

        // Append an `AgentSwitched` past the 8 MiB offset.
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:03:00+08:00",
                3,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: claude_agent.clone(),
                    to: claude_agent,
                    agent_session_id: current_id.into(),
                }),
            ))
            .unwrap(),
        );
        bytes.push('\n');
        std::fs::write(&path, &bytes).unwrap();

        let session_row = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let scan = scan_history_file(&path, &session_row, BindingLimits::DEFAULT);
        assert_eq!(scan.state, BindingHistoryState::Readable);
        assert_eq!(scan.stats.line_buffer_high_water, 1024 * 1024);
        assert_eq!(scan.stats.scanned_bytes, bytes.len() as u64);

        let diagnostic = fixture
            .sessions
            .bindings(GetSessionBindingsRequest {
                session_ids: vec!["session-1".into()],
            })
            .await
            .unwrap();
        assert_eq!(
            diagnostic,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: "session-1".into(),
                    history: BindingHistoryState::Readable,
                    segments: vec![
                        SessionBindingSegment {
                            key: "history:0".into(),
                            agent_ref: "official/ora-space.claude".into(),
                            agent_session_id: old_id.into(),
                            recorded_at: Some("2026-12-10T10:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "history:3".into(),
                            agent_ref: "official/ora-space.claude".into(),
                            agent_session_id: current_id.into(),
                            recorded_at: Some("2026-12-10T10:03:00+08:00".into()),
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }]
            }
        );

        let claude_root = fixture._temporary.path().join("claude-store");
        for id in [old_id, current_id, external_id] {
            write_claude_native_session(&claude_root, id, "/tmp/project");
        }
        let native = native_sessions_for(&fixture, &claude_root);
        let listed = native.list(ListNativeSessionsRequest {}).await.unwrap();
        let origin_of = |id: &str| {
            listed
                .sessions
                .iter()
                .find(|session| session.native_session_id == id)
                .expect("listed session")
                .origin
                .clone()
        };
        assert_eq!(origin_of(old_id), "ora");
        assert_eq!(origin_of(current_id), "ora");
        assert_eq!(origin_of(external_id), "external");

        for ora_id in [old_id, current_id] {
            let err = native
                .resume_command(GetNativeResumeCommandRequest {
                    harness: "claude_code".into(),
                    native_session_id: ora_id.into(),
                    shell: NativeResumeShell::Posix,
                })
                .await
                .expect_err("Ora-owned native session must refuse resume");
            assert_eq!(err.classification(), ErrorClassification::InvalidRequest);
        }
        let resumed = native
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: external_id.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect("unrelated external session must remain resumable");
        assert!(resumed.command.contains(external_id));
        assert_eq!(std::fs::read(&path).unwrap().len(), bytes.len());
    });
}

/// Legitimate same-`seq` tool updates stay `Readable` and never block external native resumes,
/// while binding `seq` conflicts, unknown record types, and unterminated lines still fail closed.
#[test]
fn same_seq_tool_updates_stay_readable_while_binding_conflicts_and_corrupt_lines_fail_closed() {
    run_test(async {
        let fixture = Fixture::stopped();
        let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let ora_id = "44444444-4444-4444-8444-444444444444";
        let external_id = "55555555-5555-4555-8555-555555555555";
        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                claude_agent.clone(),
                ora_id,
                2,
            )
            .unwrap();

        let root = fixture._temporary.path().join("sessions");
        let path = history_path(&root, "session-1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        let mut initial_meta = meta(&fixture, ora_id);
        initial_meta.agent_ref = claude_agent.clone();
        let meta_line = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:00+08:00",
            0,
            HistoryRecord::Meta(initial_meta),
        ))
        .unwrap();
        let first_tool = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:01+08:00",
            1,
            tool_update_record("tool-1", "in_progress", "partial"),
        ))
        .unwrap();
        let updated_tool = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:02+08:00",
            1,
            tool_update_record("tool-1", "completed", "final"),
        ))
        .unwrap();
        std::fs::write(
            &path,
            format!("{meta_line}\n{first_tool}\n{updated_tool}\n"),
        )
        .unwrap();

        let diagnostic = fixture
            .sessions
            .bindings(GetSessionBindingsRequest {
                session_ids: vec!["session-1".into()],
            })
            .await
            .unwrap();
        assert_eq!(
            diagnostic,
            GetSessionBindingsResponse {
                sessions: vec![SessionBindings::Available {
                    session_id: "session-1".into(),
                    history: BindingHistoryState::Readable,
                    segments: vec![SessionBindingSegment {
                        key: "history:0".into(),
                        agent_ref: "official/ora-space.claude".into(),
                        agent_session_id: ora_id.into(),
                        recorded_at: Some("2026-12-10T10:00:00+08:00".into()),
                        current: true,
                    }],
                    file_limit_exceeded: None,
                }]
            }
        );

        let claude_root = fixture._temporary.path().join("claude-store");
        write_claude_native_session(&claude_root, external_id, "/tmp/project");
        let native = native_sessions_for(&fixture, &claude_root);
        assert!(
            native
                .resume_command(GetNativeResumeCommandRequest {
                    harness: "claude_code".into(),
                    native_session_id: external_id.into(),
                    shell: NativeResumeShell::Posix,
                })
                .await
                .is_ok()
        );

        // Unknown record type, unterminated trailing line, binding-vs-binding `seq` conflict, and
        // `Update` sharing a `seq` with `Meta` or `AgentSwitched` must all fail closed.
        let switch_seq_2 = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:03+08:00",
            2,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_agent.clone(),
                to: claude_agent.clone(),
                agent_session_id: "rotated-a".into(),
            }),
        ))
        .unwrap();
        let switch_seq_2_alt = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:04+08:00",
            2,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_agent.clone(),
                to: claude_agent.clone(),
                agent_session_id: "rotated-b".into(),
            }),
        ))
        .unwrap();
        let update_seq_0 = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:03+08:00",
            0,
            tool_update_record("tool-meta-clash", "completed", "clash"),
        ))
        .unwrap();
        let update_seq_2 = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:04+08:00",
            2,
            tool_update_record("tool-switch-clash", "completed", "clash"),
        ))
        .unwrap();
        let oversized_update_seq_2 = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:04+08:00",
            2,
            tool_update_record("tool-oversized-clash", "completed", &"q".repeat(1024)),
        ))
        .unwrap();
        for bad_history in [
            format!(
                "{meta_line}\n{{\"at\":\"2026-12-10T10:00:03+08:00\",\"seq\":2,\"type\":\"unknownFutureRecord\"}}\n"
            ),
            format!(
                "{meta_line}\n{{\"at\":\"2026-12-10T10:00:03+08:00\",\"seq\":2,\"type\":\"update\""
            ),
            format!("{meta_line}\n{switch_seq_2}\n{switch_seq_2_alt}\n"),
            format!("{meta_line}\n{update_seq_0}\n"),
            format!("{update_seq_0}\n{meta_line}\n"),
            format!("{meta_line}\n{switch_seq_2}\n{update_seq_2}\n"),
            format!("{meta_line}\n{update_seq_2}\n{switch_seq_2}\n"),
        ] {
            std::fs::write(&path, bad_history).unwrap();
            let response = fixture
                .sessions
                .bindings(GetSessionBindingsRequest {
                    session_ids: vec!["session-1".into()],
                })
                .await
                .unwrap();
            assert!(matches!(
                response.sessions.as_slice(),
                [SessionBindings::Available {
                    history: BindingHistoryState::Incomplete,
                    file_limit_exceeded: None,
                    ..
                }]
            ));
            let err = native
                .resume_command(GetNativeResumeCommandRequest {
                    harness: "claude_code".into(),
                    native_session_id: external_id.into(),
                    shell: NativeResumeShell::Posix,
                })
                .await
                .expect_err("incomplete history must fail closed");
            assert_eq!(err.classification(), ErrorClassification::HostUnavailable);
        }

        // Oversized `Update` sharing `seq` with `AgentSwitched` must also fail closed.
        let tight_line_limits = BindingLimits {
            max_line_bytes: 512,
            max_matched_bytes: 8 * 1024 * 1024,
            max_file_bytes: 1024 * 1024 * 1024,
        };
        std::fs::write(
            &path,
            format!("{meta_line}\n{switch_seq_2}\n{oversized_update_seq_2}\n"),
        )
        .unwrap();
        assert!(matches!(
            read_with_limits(
                &fixture.sessions.repository,
                &root,
                "session-1",
                tight_line_limits
            ),
            SessionBindings::Available {
                history: BindingHistoryState::Incomplete,
                file_limit_exceeded: None,
                ..
            }
        ));
        let err = native
            .clone()
            .with_binding_limits(tight_line_limits)
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: external_id.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect_err("oversized Update sharing seq with AgentSwitched must fail closed");
        assert_eq!(err.classification(), ErrorClassification::HostUnavailable);
    });
}

/// Tests all three streaming limits: oversized line buffer rejections, 8 MiB matched binding
/// budget, and 1 GiB abnormal-file protection limit with controlled relative path identity.
#[test]
fn streaming_limits_fail_closed_and_report_controlled_relative_file_for_abnormal_files() {
    run_test(async {
        assert_eq!(BindingLimits::DEFAULT.max_line_bytes, 1024 * 1024);
        assert_eq!(BindingLimits::DEFAULT.max_matched_bytes, 8 * 1024 * 1024);
        assert_eq!(BindingLimits::DEFAULT.max_file_bytes, 1024 * 1024 * 1024);

        let fixture = Fixture::stopped();
        let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let initial_id = "66666666-6666-4666-8666-666666666666";
        let glued_id = "77777777-7777-4777-8777-777777777777";
        let final_id = "88888888-8888-4888-8888-888888888888";
        let external_id = "99999999-9999-4999-8999-999999999999";
        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                claude_agent.clone(),
                initial_id,
                2,
            )
            .unwrap();

        let root = fixture._temporary.path().join("sessions");
        let path = history_path(&root, "session-1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut initial_meta = meta(&fixture, initial_id);
        initial_meta.agent_ref = claude_agent.clone();
        let meta_line = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:00:00+08:00",
            0,
            HistoryRecord::Meta(initial_meta),
        ))
        .unwrap();

        let claude_root = fixture._temporary.path().join("claude-store");
        for id in [initial_id, glued_id, final_id, external_id] {
            write_claude_native_session(&claude_root, id, "/tmp/project");
        }
        let native = native_sessions_for(&fixture, &claude_root);

        let tight_line_limits = BindingLimits {
            max_line_bytes: 512,
            max_matched_bytes: 8 * 1024 * 1024,
            max_file_bytes: 1024 * 1024 * 1024,
        };
        assert!(meta_line.len() < tight_line_limits.max_line_bytes);
        let oversized_update = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:01:00+08:00",
            1,
            tool_update_record("tool-1", "completed", &"a".repeat(1024)),
        ))
        .unwrap();
        // Provably non-binding oversized line with `\n` stays Readable and allows external resumes.
        std::fs::write(&path, format!("{meta_line}\n{oversized_update}\n")).unwrap();
        assert!(matches!(
            read_with_limits(
                &fixture.sessions.repository,
                &root,
                "session-1",
                tight_line_limits
            ),
            SessionBindings::Available {
                history: BindingHistoryState::Readable,
                file_limit_exceeded: None,
                ..
            }
        ));
        assert!(
            native
                .clone()
                .with_binding_limits(tight_line_limits)
                .resume_command(GetNativeResumeCommandRequest {
                    harness: "claude_code".into(),
                    native_session_id: external_id.into(),
                    shell: NativeResumeShell::Posix,
                })
                .await
                .is_ok()
        );

        // Oversized binding line, unterminated oversized update, unrecognizable oversized prefix,
        // torn/glued lines, duplicate `type` key, non-JSON tail, and float `seq` must all fail closed.
        let oversized_switch = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:01:00+08:00",
            1,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_agent.clone(),
                to: claude_agent.clone(),
                agent_session_id: "s".repeat(1024),
            }),
        ))
        .unwrap();
        let hidden_type = format!(
            "{{\"padding\":\"{}\",\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\"}}\n",
            "z".repeat(1024)
        );
        let glued_switch = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:02:00+08:00",
            2,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_agent.clone(),
                to: claude_agent.clone(),
                agent_session_id: glued_id.into(),
            }),
        ))
        .unwrap();
        let trailing_switch = serde_json::to_string(&HistoryLine::new(
            "2026-12-10T10:03:00+08:00",
            3,
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: claude_agent.clone(),
                to: claude_agent.clone(),
                agent_session_id: final_id.into(),
            }),
        ))
        .unwrap();
        let torn_update_prefix = &oversized_update[..oversized_update.len() - 40];
        let torn_glued_case = format!("{torn_update_prefix}{glued_switch}\n{trailing_switch}\n");
        let closed_glued_case = format!("{oversized_update}{glued_switch}\n");
        let duplicate_type_case = format!(
            "{{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",\"payload\":\"{}\",\"type\":\"agentSwitched\"}}\n",
            "d".repeat(1024)
        );
        let trailing_garbage_case = format!("{oversized_update} trailing-garbage\n");
        let float_seq_case = format!(
            "{{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1.0,\"type\":\"update\",\"payload\":\"{}\"}}\n",
            "f".repeat(1024)
        );
        for bad_line in [
            format!("{oversized_switch}\n"),
            oversized_update.clone(),
            hidden_type,
            torn_glued_case,
            closed_glued_case,
            duplicate_type_case,
            trailing_garbage_case,
            float_seq_case,
        ] {
            std::fs::write(&path, format!("{meta_line}\n{bad_line}")).unwrap();
            assert!(matches!(
                read_with_limits(
                    &fixture.sessions.repository,
                    &root,
                    "session-1",
                    tight_line_limits
                ),
                SessionBindings::Available {
                    history: BindingHistoryState::Incomplete,
                    file_limit_exceeded: None,
                    ..
                }
            ));
            for target_id in [glued_id, external_id] {
                let err = native
                    .clone()
                    .with_binding_limits(tight_line_limits)
                    .resume_command(GetNativeResumeCommandRequest {
                        harness: "claude_code".into(),
                        native_session_id: target_id.into(),
                        shell: NativeResumeShell::Posix,
                    })
                    .await
                    .expect_err("oversized anomaly must fail resume closed");
                assert_eq!(err.classification(), ErrorClassification::HostUnavailable);
            }
        }

        // Matched binding record budget exceeded -> Incomplete without file_limit_exceeded, and
        // native resume fails closed.
        let mut many_switches = format!("{meta_line}\n");
        for seq in 1..=6u32 {
            many_switches.push_str(
                &serde_json::to_string(&HistoryLine::new(
                    "2026-12-10T10:01:00+08:00",
                    seq,
                    HistoryRecord::AgentSwitched(AgentSwitch {
                        from: claude_agent.clone(),
                        to: claude_agent.clone(),
                        agent_session_id: format!("rot-{seq}"),
                    }),
                ))
                .unwrap(),
            );
            many_switches.push('\n');
        }
        std::fs::write(&path, &many_switches).unwrap();
        let matched_cap = BindingLimits {
            max_line_bytes: 1024 * 1024,
            max_matched_bytes: 320,
            max_file_bytes: 1024 * 1024 * 1024,
        };
        assert!(matches!(
            read_with_limits(
                &fixture.sessions.repository,
                &root,
                "session-1",
                matched_cap
            ),
            SessionBindings::Available {
                history: BindingHistoryState::Incomplete,
                file_limit_exceeded: None,
                ..
            }
        ));
        let err = native
            .clone()
            .with_binding_limits(matched_cap)
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: external_id.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect_err("8 MiB matched binding budget exceeded must fail resume closed");
        assert_eq!(err.classification(), ErrorClassification::HostUnavailable);

        // Abnormal file protection limit exceeded -> Incomplete with controlled relative path only,
        // and native resume fails closed.
        let file_cap = BindingLimits {
            max_line_bytes: 1024 * 1024,
            max_matched_bytes: 8 * 1024 * 1024,
            max_file_bytes: 256,
        };
        let expected_rel = relative_history_file("session-1").unwrap();
        assert_eq!(expected_rel, "se/ss/session-1.jsonl");
        let limited = read_with_limits(&fixture.sessions.repository, &root, "session-1", file_cap);
        assert_eq!(
            limited,
            SessionBindings::Available {
                session_id: "session-1".into(),
                history: BindingHistoryState::Incomplete,
                segments: vec![SessionBindingSegment {
                    key: "live".into(),
                    agent_ref: "official/ora-space.claude".into(),
                    agent_session_id: initial_id.into(),
                    recorded_at: None,
                    current: true,
                }],
                file_limit_exceeded: Some(BindingHistoryFileLimit {
                    history_file: expected_rel.clone(),
                    max_bytes: 256,
                }),
            }
        );
        let serialized = serde_json::to_string(&limited).unwrap();
        assert!(
            !serialized.contains(&fixture._temporary.path().to_string_lossy().to_string()),
            "diagnostic response must never leak host absolute paths"
        );

        let err = native
            .clone()
            .with_binding_limits(file_cap)
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: external_id.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect_err("abnormal file limit exceeded must fail resume closed");
        assert_eq!(err.classification(), ErrorClassification::HostUnavailable);

        let cache = BindingProjectionCache::new();
        let owned = owned_agent_session_ids_with_limits(
            &fixture.sessions.repository,
            &root,
            &cache,
            file_cap,
        )
        .unwrap();
        assert!(!owned.complete);
        assert_eq!(
            owned.oversized_files,
            vec![(
                "session-1".to_owned(),
                BindingHistoryFileLimit {
                    history_file: expected_rel,
                    max_bytes: 256,
                }
            )]
        );
    });
}
