//! Validator-level evidence for oversized non-binding lines: linear-time tail validation,
//! reader-enforced constant-memory caps, UTF-8/object-start rejection, budget accounting across
//! the validator, and `SeqRangeSet` overflow fail-closed behavior.
use super::streaming_tests::{
    native_sessions_for, tool_update_record, write_claude_native_session,
};
use super::*;
use crate::error::ErrorClassification;
use crate::native_session::NativeSessions;
use crate::session::bindings::{
    BindingLimits, MAX_NESTING_DEPTH, MAX_NUMBER_TOKEN_BYTES, MAX_TOP_LEVEL_STRING_BYTES,
    read_with_limits, scan_history_file, scan_opened_history_file, scan_stream,
};
use ora_history::{history_path, relative_history_file};
use pretty_assertions::assert_eq;
use std::fs::File;
use std::io::{Cursor, Write};
use std::path::PathBuf;

/// One unrelated external Claude session used to prove resume fail-closed on every rejection.
const EXTERNAL_ID: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

/// Tight single-line cap so ordinary records exercise the oversized streaming validator.
const TIGHT_LINE_LIMITS: BindingLimits = BindingLimits {
    max_line_bytes: 512,
    max_matched_bytes: 8 * 1024 * 1024,
    max_file_bytes: 1024 * 1024 * 1024,
};

/// Upper bound on the validator's parser-side allocation estimate, from the reader-enforced caps.
const VALIDATOR_PEAK_BOUND: usize = MAX_TOP_LEVEL_STRING_BYTES + MAX_NESTING_DEPTH;

/// Mirrors the private `MAX_HEADER_TIMESTAMP_BYTES` cap in `bindings/oversized.rs`, which bounds
/// `at` only on the oversized streaming path.
const HEADER_TIMESTAMP_CAP_BYTES: usize = 128;

/// Fixture with a Claude-bound `session-1`, its history path, the serialized `Meta` line, and a
/// native handle holding one unrelated external Claude session.
fn validator_fixture() -> (Fixture, PathBuf, String, NativeSessions) {
    let fixture = Fixture::stopped();
    let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
    let ora_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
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
    initial_meta.agent_ref = claude_agent;
    let meta_line = serde_json::to_string(&HistoryLine::new(
        "2026-12-10T10:00:00+08:00",
        0,
        HistoryRecord::Meta(initial_meta),
    ))
    .unwrap();
    let claude_root = fixture._temporary.path().join("claude-store");
    write_claude_native_session(&claude_root, EXTERNAL_ID, "/tmp/project");
    let native = native_sessions_for(&fixture, &claude_root);
    (fixture, path, meta_line, native)
}

/// Asserts the external native session's resume command fails closed under `limits`.
async fn assert_resume_fail_closed(native: &NativeSessions, limits: BindingLimits) {
    let err = native
        .clone()
        .with_binding_limits(limits)
        .resume_command(GetNativeResumeCommandRequest {
            harness: "claude_code".into(),
            native_session_id: EXTERNAL_ID.into(),
            shell: NativeResumeShell::Posix,
        })
        .await
        .expect_err("rejected oversized history must fail resume closed");
    assert_eq!(err.classification(), ErrorClassification::HostUnavailable);
}

/// Throughput regression guard: newline searches while streaming a multi-MiB oversized tail must
/// stay linear in the tail length (the old whole-buffer search per one-byte read multiplied this
/// by the buffer size), and the validator's parser-side peak must stay within the declared caps.
#[test]
fn oversized_tail_validation_is_linear_and_reports_bounded_validator_memory() {
    let (fixture, path, meta_line, _native) = validator_fixture();
    let session_row = fixture
        .sessions
        .repository
        .find_session(&SessionId::new("session-1"))
        .unwrap()
        .unwrap();
    let oversized = serde_json::to_string(&HistoryLine::new(
        "2026-12-10T10:01:00+08:00",
        1,
        tool_update_record("tool-linear", "completed", &"x".repeat(4 * 1024 * 1024)),
    ))
    .unwrap();
    let bytes = format!("{meta_line}\n{oversized}\n");
    std::fs::write(&path, &bytes).unwrap();

    let scan = scan_history_file(&path, &session_row, BindingLimits::DEFAULT);
    assert_eq!(scan.state, BindingHistoryState::Readable);
    assert_eq!(scan.file_limit_exceeded, None);
    assert_eq!(scan.stats.scanned_bytes, bytes.len() as u64);
    assert_eq!(scan.stats.line_buffer_high_water, 1024 * 1024);
    let tail_bytes = (oversized.len() + 1 - BindingLimits::DEFAULT.max_line_bytes) as u64;
    assert!(
        scan.stats.tail_newline_search_bytes >= tail_bytes,
        "newline search must cover every tail byte: searched {} bytes for a {tail_bytes}-byte tail",
        scan.stats.tail_newline_search_bytes
    );
    assert!(
        scan.stats.tail_newline_search_bytes <= 2 * tail_bytes,
        "newline search must stay O(tail): searched {} bytes for a {tail_bytes}-byte tail",
        scan.stats.tail_newline_search_bytes
    );
    assert!(
        scan.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND,
        "validator peak {} exceeds declared bound {VALIDATOR_PEAK_BOUND}",
        scan.stats.validator_peak_bytes
    );
}

/// The reader caps nesting depth and top-level string/number tokens before serde_json can buffer
/// them: over-cap lines fail closed with a bounded observable peak, under-cap lines stay Readable,
/// and the peak reflects the actual buffered token size.
#[test]
fn oversized_validator_caps_nesting_and_top_level_tokens_in_constant_memory() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();
        let session_row = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let header = "{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",";

        let deep_nesting = format!(
            "{header}\"payload\":{}{}}}\n",
            "[".repeat(300),
            "]".repeat(300)
        );
        // Under-cap control must still exceed the 512 B line cap to reach the validator: 100
        // nested arrays carrying a 600 B string at the innermost level.
        let shallow_nesting = format!(
            "{header}\"payload\":{}[\"{}\"]{}}}\n",
            "[".repeat(100),
            "s".repeat(600),
            "]".repeat(100)
        );
        let long_top_level_string =
            format!("{header}\"padding\":\"{}\"}}\n", "p".repeat(70 * 1024));
        let under_cap_string = format!("{header}\"padding\":\"{}\"}}\n", "p".repeat(60 * 1024));
        let long_at = format!(
            "{{\"type\":\"update\",\"seq\":1,\"at\":\"{}\"}}\n",
            "t".repeat(70 * 1024)
        );
        let long_key = format!("{header}\"{}\":1}}\n", "k".repeat(70 * 1024));
        let long_number = format!("{header}\"padding\":{}}}\n", "9".repeat(2000));

        for (bad_line, label) in [
            (deep_nesting, "nesting past the depth cap"),
            (long_top_level_string, "top-level string past the cap"),
            (long_at, "oversized at timestamp"),
            (long_key, "oversized top-level key"),
            (long_number, "number token past the cap"),
        ] {
            std::fs::write(&path, format!("{meta_line}\n{bad_line}")).unwrap();
            let scan = scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS);
            assert_eq!(
                scan.state,
                BindingHistoryState::Incomplete,
                "{label} must fail closed"
            );
            assert_eq!(scan.file_limit_exceeded, None);
            assert!(
                scan.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND,
                "{label}: validator peak {} exceeds bound {VALIDATOR_PEAK_BOUND}",
                scan.stats.validator_peak_bytes
            );
            assert_resume_fail_closed(&native, TIGHT_LINE_LIMITS).await;
        }

        // Under-cap controls stay Readable; the 60 KiB string proves the peak accounts for the
        // token serde_json actually buffers instead of reporting zero.
        std::fs::write(&path, format!("{meta_line}\n{shallow_nesting}")).unwrap();
        let shallow = scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS);
        assert_eq!(shallow.state, BindingHistoryState::Readable);
        assert!(shallow.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND);

        std::fs::write(&path, format!("{meta_line}\n{under_cap_string}")).unwrap();
        let under_cap = scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS);
        assert_eq!(under_cap.state, BindingHistoryState::Readable);
        assert!(
            under_cap.stats.validator_peak_bytes >= 60 * 1024,
            "peak must reflect the buffered 60 KiB token, got {}",
            under_cap.stats.validator_peak_bytes
        );
        assert!(under_cap.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND);
    });
}

/// Positional arrays and invalid UTF-8 fail closed on both short and oversized lines: the derived
/// header used to accept positional arrays, and serde_json skips UTF-8 checks in ignored strings.
#[test]
fn array_lines_and_invalid_utf8_fail_closed() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();

        let short_array = b"[\"2026-12-10T10:00:00+08:00\",1,\"update\"]\n".to_vec();
        let mut short_bad_utf8 =
            b"{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",\"payload\":\""
                .to_vec();
        short_bad_utf8.push(0xFF);
        short_bad_utf8.extend_from_slice(b"\"}\n");
        let mut oversized_array = b"[".to_vec();
        for _ in 0..300 {
            oversized_array.extend_from_slice(b"\"x\",");
        }
        oversized_array.extend_from_slice(b"\"x\"]\n");
        let mut oversized_bad_utf8 =
            b"{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",\"payload\":{\"text\":\""
                .to_vec();
        oversized_bad_utf8.extend(std::iter::repeat_n(0xFF, 600));
        oversized_bad_utf8.extend_from_slice(b"\"}}\n");

        for (bad_line, label) in [
            (short_array, "short positional array"),
            (short_bad_utf8, "short line with invalid UTF-8"),
            (oversized_array, "oversized array line"),
            (oversized_bad_utf8, "oversized line with invalid UTF-8"),
        ] {
            let mut bytes = format!("{meta_line}\n").into_bytes();
            bytes.extend_from_slice(&bad_line);
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(
                    read_with_limits(
                        &fixture.sessions.repository,
                        fixture._temporary.path().join("sessions").as_path(),
                        "session-1",
                        TIGHT_LINE_LIMITS
                    ),
                    SessionBindings::Available {
                        history: BindingHistoryState::Incomplete,
                        file_limit_exceeded: None,
                        ..
                    }
                ),
                "{label} must fail closed"
            );
            assert_resume_fail_closed(&native, TIGHT_LINE_LIMITS).await;
        }
    });
}

/// An oversized tail crossing the file budget mid-validator returns the controlled relative-file
/// diagnostic, and bytes consumed inside the validator count toward the budget for later lines.
#[test]
fn oversized_tail_crossing_budget_reports_diagnostic_and_validator_bytes_count_toward_budget() {
    let (fixture, path, meta_line, _native) = validator_fixture();
    let session_row = fixture
        .sessions
        .repository
        .find_session(&SessionId::new("session-1"))
        .unwrap()
        .unwrap();
    let expected_rel = relative_history_file("session-1").unwrap();
    let oversized = serde_json::to_string(&HistoryLine::new(
        "2026-12-10T10:01:00+08:00",
        1,
        tool_update_record("tool-tail", "completed", &"a".repeat(4096)),
    ))
    .unwrap();

    // Tail crosses the budget mid-validator: precheck passes on the small file, the oversized
    // line arrives afterwards, and the scan stops inside the validator with the diagnostic.
    std::fs::write(&path, format!("{meta_line}\n")).unwrap();
    let opened = File::open(&path).unwrap();
    let prechecked_len = opened.metadata().unwrap().len();
    let mut appender = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    appender
        .write_all(format!("{oversized}\n").as_bytes())
        .unwrap();
    appender.flush().unwrap();
    let crossing_budget = prechecked_len + 512 + 100;
    let crossing_limits = BindingLimits {
        max_line_bytes: 512,
        max_matched_bytes: 8 * 1024 * 1024,
        max_file_bytes: crossing_budget,
    };
    let crossed = scan_opened_history_file(opened, prechecked_len, &session_row, crossing_limits);
    assert_eq!(crossed.state, BindingHistoryState::Incomplete);
    assert_eq!(
        crossed.file_limit_exceeded,
        Some(BindingHistoryFileLimit {
            history_file: expected_rel.clone(),
            max_bytes: crossing_budget,
        })
    );
    assert_eq!(crossed.stats.scanned_bytes, crossing_budget);

    // Validator bytes count toward the budget: the exact total stays Readable, one byte less
    // fails closed on the line AFTER the oversized one, and scanned bytes include the tail.
    let trailing = serde_json::to_string(&HistoryLine::new(
        "2026-12-10T10:02:00+08:00",
        2,
        tool_update_record("tool-after", "completed", "small"),
    ))
    .unwrap();
    let full = format!("{meta_line}\n{oversized}\n{trailing}\n");
    let exact_limits = BindingLimits {
        max_line_bytes: 512,
        max_matched_bytes: 8 * 1024 * 1024,
        max_file_bytes: full.len() as u64,
    };
    let exact = scan_stream(
        Cursor::new(full.clone().into_bytes()),
        &session_row,
        exact_limits,
    );
    assert_eq!(exact.state, BindingHistoryState::Readable);
    assert_eq!(exact.file_limit_exceeded, None);
    assert_eq!(exact.stats.scanned_bytes, full.len() as u64);

    let under_limits = BindingLimits {
        max_file_bytes: full.len() as u64 - 1,
        ..exact_limits
    };
    let full_len = full.len() as u64;
    let under = scan_stream(Cursor::new(full.into_bytes()), &session_row, under_limits);
    assert_eq!(under.state, BindingHistoryState::Incomplete);
    assert_eq!(
        under.file_limit_exceeded,
        Some(BindingHistoryFileLimit {
            history_file: expected_rel,
            max_bytes: full_len - 1,
        })
    );
    // The trailing line is refused whole once the budget cannot cover it, so scanned bytes stop
    // at the end of the oversized line — proving the validator's tail counted toward the budget.
    assert_eq!(
        under.stats.scanned_bytes,
        full_len - trailing.len() as u64 - 1
    );
}

/// Fragmenting non-binding `seq`s past the `SeqRangeSet` cap (65_536 disjoint ranges) fails closed
/// for any later binding record instead of trusting an incomplete memory.
#[test]
fn seq_range_set_overflow_fails_closed_for_later_binding_records() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();
        let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let mut bytes = format!("{meta_line}\n");
        let update = tool_update_record("tool-frag", "completed", "x");
        // 65_537 disjoint even seqs: one past MAX_NON_BINDING_SEQ_RANGES (65_536).
        for i in 0..=65_536u32 {
            bytes.push_str(
                &serde_json::to_string(&HistoryLine::new(
                    "2026-12-10T10:01:00+08:00",
                    2 + i * 2,
                    update.clone(),
                ))
                .unwrap(),
            );
            bytes.push('\n');
        }
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:02:00+08:00",
                1,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: claude_agent.clone(),
                    to: claude_agent,
                    agent_session_id: "rotated-after-overflow".into(),
                }),
            ))
            .unwrap(),
        );
        bytes.push('\n');
        std::fs::write(&path, bytes).unwrap();

        assert!(matches!(
            read_with_limits(
                &fixture.sessions.repository,
                fixture._temporary.path().join("sessions").as_path(),
                "session-1",
                BindingLimits::DEFAULT
            ),
            SessionBindings::Available {
                history: BindingHistoryState::Incomplete,
                file_limit_exceeded: None,
                ..
            }
        ));
        assert_resume_fail_closed(&native, BindingLimits::DEFAULT).await;
    });
}

/// The guard's escape tracking decides where strings end: an escaped quote keeps the following
/// `[` bytes inside the string (so a legal update stays `Readable`), while a top-level key that
/// opens with an escaped quote is still measured to the cap and fails closed. Without `\` handling
/// both cases flip: the first is misjudged as over-deep nesting, the second is let through.
#[test]
fn oversized_validator_tracks_escapes_when_measuring_strings_and_depth() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();
        let session_row = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let header = "{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",";
        let scan_with = |line: &str| {
            std::fs::write(&path, format!("{meta_line}\n{line}")).unwrap();
            scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS)
        };

        // 300 `[` bytes inside a top-level string, right after an escaped quote: depth never grows.
        let escaped_brackets = format!(
            "{header}\"payload\":\"\\\"{}{}\"}}\n",
            "[".repeat(300),
            "p".repeat(300)
        );
        let legal = scan_with(&escaped_brackets);
        assert_eq!(legal.state, BindingHistoryState::Readable);
        assert_eq!(legal.file_limit_exceeded, None);
        assert!(
            legal.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND,
            "validator peak {} exceeds declared bound {VALIDATOR_PEAK_BOUND}",
            legal.stats.validator_peak_bytes
        );

        // A 70 KiB top-level key that opens with an escaped quote is still one token past the cap.
        let escaped_long_key = format!("{header}\"\\\"{}\":1}}\n", "k".repeat(70 * 1024));
        let rejected = scan_with(&escaped_long_key);
        assert_eq!(rejected.state, BindingHistoryState::Incomplete);
        assert_eq!(rejected.file_limit_exceeded, None);
        assert!(
            rejected.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND,
            "validator peak {} exceeds declared bound {VALIDATOR_PEAK_BOUND}",
            rejected.stats.validator_peak_bytes
        );
        assert_resume_fail_closed(&native, TIGHT_LINE_LIMITS).await;
    });
}

/// Exact boundaries of the reader-enforced caps (only oversized lines reach them): nesting depth
/// 128/129, top-level string content 65,536/65,537 bytes (the unescaped closing quote is not
/// content), number token 1024/1025 bytes, and the two UTF-8 sequences serde_json would skip
/// inside an ignored string (overlong `E0 80 AF`, surrogate `ED A0 80`).
#[test]
fn oversized_validator_caps_are_exact_at_the_declared_boundaries() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();
        let session_row = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let header = "{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",";
        let scan_bytes = |line: &[u8]| {
            let mut bytes = format!("{meta_line}\n").into_bytes();
            bytes.extend_from_slice(line);
            std::fs::write(&path, bytes).unwrap();
            scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS)
        };
        // The top-level object counts as depth 1, so `nested` arrays inside it reach `nested + 1`.
        let depth_line = |nested: usize| {
            format!(
                "{header}\"payload\":{}{},\"padding\":\"{}\"}}\n",
                "[".repeat(nested),
                "]".repeat(nested),
                "p".repeat(300)
            )
            .into_bytes()
        };
        let string_line = |content: usize| {
            format!("{header}\"padding\":\"{}\"}}\n", "p".repeat(content)).into_bytes()
        };
        let number_line =
            |digits: usize| format!("{header}\"padding\":{}}}\n", "9".repeat(digits)).into_bytes();
        let invalid_utf8_line = |sequence: [u8; 3]| {
            let mut line = header.as_bytes().to_vec();
            line.extend_from_slice(b"\"payload\":\"");
            line.extend_from_slice(&sequence);
            line.extend(std::iter::repeat_n(b'x', 600));
            line.extend_from_slice(b"\"}\n");
            line
        };

        for (line, label) in [
            (
                depth_line(MAX_NESTING_DEPTH - 1),
                "nesting exactly at the depth cap",
            ),
            (
                string_line(MAX_TOP_LEVEL_STRING_BYTES),
                "top-level string exactly at the cap",
            ),
            // Pin the sample to the ADR-declared 1024-byte number token cap so a drift in the
            // production constant cannot move both the input and the expected boundary together.
            (number_line(1024), "number token exactly at the cap"),
        ] {
            let scan = scan_bytes(&line);
            assert_eq!(scan.state, BindingHistoryState::Readable, "{label}");
            assert_eq!(scan.file_limit_exceeded, None, "{label}");
        }

        for (line, label) in [
            (
                depth_line(MAX_NESTING_DEPTH),
                "nesting one past the depth cap",
            ),
            (
                string_line(MAX_TOP_LEVEL_STRING_BYTES + 1),
                "top-level string one byte past the cap",
            ),
            (number_line(1025), "number token one byte past the cap"),
            (
                invalid_utf8_line([0xE0, 0x80, 0xAF]),
                "overlong UTF-8 sequence in an ignored string",
            ),
            (
                invalid_utf8_line([0xED, 0xA0, 0x80]),
                "surrogate UTF-8 sequence in an ignored string",
            ),
        ] {
            let scan = scan_bytes(&line);
            assert_eq!(scan.state, BindingHistoryState::Incomplete, "{label}");
            assert_eq!(scan.file_limit_exceeded, None, "{label}");
            assert_resume_fail_closed(&native, TIGHT_LINE_LIMITS).await;
        }
    });
}

/// The oversized streaming validator enforces the `at` timestamp cap exactly at 128 bytes using a
/// multi-byte sample that distinguishes bytes from characters: 64 two-byte characters are exactly
/// 128 bytes and stay Readable, while appending one ASCII byte reaches 129 bytes with only 65
/// characters and fails the line closed, blocking native resume. Trailing whitespace pushes both
/// lines past the 512 B single-line cap without adding any other token, so `validator_peak_bytes`
/// reflects the `at` string itself.
#[test]
fn oversized_validator_enforces_at_timestamp_boundary() {
    run_test(async {
        let (fixture, path, meta_line, native) = validator_fixture();
        let session_row = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let at_line = |at: &str| {
            format!(
                "{{\"at\":\"{at}\",\"seq\":1,\"type\":\"update\"}}{}\n",
                " ".repeat(400)
            )
            .into_bytes()
        };
        let scan_bytes = |line: &[u8]| {
            let mut bytes = format!("{meta_line}\n").into_bytes();
            bytes.extend_from_slice(line);
            std::fs::write(&path, bytes).unwrap();
            scan_history_file(&path, &session_row, TIGHT_LINE_LIMITS)
        };

        let at_cap_sample = "é".repeat(64);
        assert_eq!(at_cap_sample.len(), HEADER_TIMESTAMP_CAP_BYTES);
        assert_eq!(at_cap_sample.chars().count(), 64);
        let at_cap_line = at_line(&at_cap_sample);
        assert!(at_cap_line.len() > TIGHT_LINE_LIMITS.max_line_bytes);
        let at_cap = scan_bytes(&at_cap_line);
        assert_eq!(at_cap.state, BindingHistoryState::Readable);
        assert_eq!(at_cap.file_limit_exceeded, None);
        assert!(
            at_cap.stats.validator_peak_bytes >= HEADER_TIMESTAMP_CAP_BYTES,
            "oversized path must measure the {HEADER_TIMESTAMP_CAP_BYTES}-byte at token, got {}",
            at_cap.stats.validator_peak_bytes
        );
        assert!(at_cap.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND);

        let past_cap_sample = format!("{at_cap_sample}a");
        assert_eq!(past_cap_sample.len(), HEADER_TIMESTAMP_CAP_BYTES + 1);
        assert_eq!(past_cap_sample.chars().count(), 65);
        let past_cap_line = at_line(&past_cap_sample);
        assert!(past_cap_line.len() > TIGHT_LINE_LIMITS.max_line_bytes);
        let past_cap = scan_bytes(&past_cap_line);
        assert_eq!(past_cap.state, BindingHistoryState::Incomplete);
        assert_eq!(past_cap.file_limit_exceeded, None);
        assert!(past_cap.stats.validator_peak_bytes <= VALIDATOR_PEAK_BOUND);
        assert_resume_fail_closed(&native, TIGHT_LINE_LIMITS).await;
    });
}

/// Short lines within the single-line buffer cap never reach the oversized validator, so its
/// nesting, top-level string, number token, and `at` caps do not restrict them: lines past each
/// cap are classified by the short-line rules and stay Readable with no validator peak reported.
#[test]
fn short_lines_within_buffer_cap_ignore_oversized_validator_caps() {
    let (fixture, path, meta_line, _native) = validator_fixture();
    let session_row = fixture
        .sessions
        .repository
        .find_session(&SessionId::new("session-1"))
        .unwrap()
        .unwrap();
    let header = "{\"at\":\"2026-12-10T10:01:00+08:00\",\"seq\":1,\"type\":\"update\",";
    let nested = MAX_NESTING_DEPTH + 72;
    let short_lines = [
        (
            format!(
                "{header}\"payload\":{}{}}}\n",
                "[".repeat(nested),
                "]".repeat(nested)
            ),
            "nesting past the oversized depth cap",
        ),
        (
            format!(
                "{header}\"padding\":\"{}\"}}\n",
                "p".repeat(MAX_TOP_LEVEL_STRING_BYTES + 1024)
            ),
            "top-level string past the oversized cap",
        ),
        (
            format!(
                "{header}\"padding\":{}}}\n",
                "9".repeat(MAX_NUMBER_TOKEN_BYTES + 1024)
            ),
            "number token past the oversized cap",
        ),
        (
            format!(
                "{{\"at\":\"{}\",\"seq\":1,\"type\":\"update\"}}\n",
                "t".repeat(HEADER_TIMESTAMP_CAP_BYTES + 1)
            ),
            "at timestamp past the oversized cap",
        ),
    ];

    for (line, label) in short_lines {
        assert!(
            line.len() < BindingLimits::DEFAULT.max_line_bytes,
            "{label}: short-line control must fit in one line buffer"
        );
        let bytes = format!("{meta_line}\n{line}");
        std::fs::write(&path, &bytes).unwrap();
        let scan = scan_history_file(&path, &session_row, BindingLimits::DEFAULT);
        assert_eq!(scan.state, BindingHistoryState::Readable, "{label}");
        assert_eq!(scan.file_limit_exceeded, None, "{label}");
        assert_eq!(
            scan.stats.validator_peak_bytes, 0,
            "{label}: short line must not reach the oversized validator"
        );
        assert_eq!(scan.stats.scanned_bytes, bytes.len() as u64, "{label}");
    }
}
