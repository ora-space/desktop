use super::streaming_tests::{
    native_sessions_for, tool_update_record, write_claude_native_session,
};
use super::*;
use crate::error::ErrorClassification;
use crate::session::bindings::{
    BindingLimits, BindingProjectionCache, owned_agent_session_ids,
    owned_agent_session_ids_with_limits, read_consistent, read_with_limits, scan_history_file,
    scan_opened_history_file, scan_stream,
};
use ora_history::{history_path, relative_history_file};
use pretty_assertions::assert_eq;
use std::fs::File;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Reader wrapper that counts every byte pulled from the underlying source.
struct CountingReader<R> {
    inner: R,
    bytes_read: Arc<AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.bytes_read.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }
}

/// Captures tracing event messages and structured fields to verify `ora_warn!` diagnostics.
#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<String>>);

struct LogFieldVisitor(String);

impl tracing::field::Visit for LogFieldVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push_str(&format!("{field}={value};"));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.push_str(&format!("{field}={value};"));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{field}={value:?};"));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CapturedLogs {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut visitor = LogFieldVisitor(String::new());
        event.record(&mut visitor);
        self.0.lock().unwrap().push_str(&visitor.0);
    }
}

/// Blocks `File::open` while keeping `std::fs::metadata` succeeding with unchanged `(len, mtime)`.
struct DenyReadGuard {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    _handle: File,
}

impl DenyReadGuard {
    #[cfg(unix)]
    fn acquire(path: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        Self {
            path: path.to_path_buf(),
        }
    }

    #[cfg(windows)]
    fn acquire(path: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        Self { _handle: handle }
    }
}

#[cfg(unix)]
impl Drop for DenyReadGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o644));
    }
}

/// Tests the exact file-byte budget boundary (`len == max_file_bytes` stays `Readable`, while
/// `len == max_file_bytes + 1` fails closed), scan-time growth after metadata precheck passes,
/// counting-probe byte-budget enforcement over discarded `Update` bytes, and `ora_warn!` logging.
#[test]
fn exact_budget_boundary_scan_time_growth_counting_probe_and_warning_log() {
    let recorder = CapturedLogs::default();
    ora_logging::with_recorded_trace_logging(recorder.clone(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = Fixture::stopped();
                let claude_agent = AgentRef::parse("official/ora-space.claude").unwrap();
                let ora_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
                let external_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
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
                let session_row = fixture
                    .sessions
                    .repository
                    .find_session(&SessionId::new("session-1"))
                    .unwrap()
                    .unwrap();

                let root = fixture._temporary.path().join("sessions");
                let path = history_path(&root, "session-1").unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let mut initial_meta = meta(&fixture, ora_id);
                initial_meta.agent_ref = claude_agent.clone();
                let meta_line = format!(
                    "{}\n",
                    serde_json::to_string(&HistoryLine::new(
                        "2026-12-10T10:00:00+08:00",
                        0,
                        HistoryRecord::Meta(initial_meta),
                    ))
                    .unwrap()
                );
                let update_line = format!(
                    "{}\n",
                    serde_json::to_string(&HistoryLine::new(
                        "2026-12-10T10:01:00+08:00",
                        1,
                        tool_update_record("tool-exact", "completed", &"e".repeat(256)),
                    ))
                    .unwrap()
                );
                let exact_bytes = format!("{meta_line}{update_line}");
                std::fs::write(&path, &exact_bytes).unwrap();
                let exact_len = exact_bytes.len() as u64;

                let claude_root = fixture._temporary.path().join("claude-store");
                write_claude_native_session(&claude_root, external_id, "/tmp/project");
                let native = native_sessions_for(&fixture, &claude_root);

                // Exact-budget boundary (`len == max_file_bytes`): must remain Readable, not degraded.
                let exact_cap = BindingLimits {
                    max_line_bytes: 1024 * 1024,
                    max_matched_bytes: 8 * 1024 * 1024,
                    max_file_bytes: exact_len,
                };
                let exact_scan = scan_history_file(&path, &session_row, exact_cap);
                assert_eq!(exact_scan.state, BindingHistoryState::Readable);
                assert_eq!(exact_scan.file_limit_exceeded, None);
                assert_eq!(exact_scan.stats.scanned_bytes, exact_len);
                assert!(matches!(
                    read_with_limits(&fixture.sessions.repository, &root, "session-1", exact_cap),
                    SessionBindings::Available {
                        history: BindingHistoryState::Readable,
                        file_limit_exceeded: None,
                        ..
                    }
                ));
                let exact_cache = BindingProjectionCache::new();
                let exact_owned = owned_agent_session_ids_with_limits(
                    &fixture.sessions.repository,
                    &root,
                    &exact_cache,
                    exact_cap,
                )
                .unwrap();
                assert!(exact_owned.complete);
                assert!(exact_owned.oversized_files.is_empty());
                assert!(
                    native
                        .clone()
                        .with_binding_limits(exact_cap)
                        .resume_command(GetNativeResumeCommandRequest {
                            harness: "claude_code".into(),
                            native_session_id: external_id.into(),
                            shell: NativeResumeShell::Posix,
                        })
                        .await
                        .is_ok()
                );

                // One byte over exact budget fails closed and emits controlled relative path.
                let one_under_cap = BindingLimits {
                    max_file_bytes: exact_len - 1,
                    ..exact_cap
                };
                let expected_rel = relative_history_file("session-1").unwrap();
                assert_eq!(
                    read_with_limits(
                        &fixture.sessions.repository,
                        &root,
                        "session-1",
                        one_under_cap
                    ),
                    SessionBindings::Available {
                        session_id: "session-1".into(),
                        history: BindingHistoryState::Incomplete,
                        segments: vec![SessionBindingSegment {
                            key: "live".into(),
                            agent_ref: "official/ora-space.claude".into(),
                            agent_session_id: ora_id.into(),
                            recorded_at: None,
                            current: true,
                        }],
                        file_limit_exceeded: Some(BindingHistoryFileLimit {
                            history_file: expected_rel.clone(),
                            max_bytes: exact_len - 1,
                        }),
                    }
                );

                // Scan-time growth after metadata precheck passes: open the file while small,
                // append discarded `Update` bytes past the budget, then scan the opened handle.
                std::fs::write(&path, &meta_line).unwrap();
                let opened = File::open(&path).unwrap();
                let prechecked_len = opened.metadata().unwrap().len();
                let growth_budget = 2048u64;
                assert!(prechecked_len < growth_budget);
                let mut appender = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap();
                let discarded_line = format!(
                    "{}\n",
                    serde_json::to_string(&HistoryLine::new(
                        "2026-12-10T10:02:00+08:00",
                        2,
                        tool_update_record("tool-grow", "completed", &"g".repeat(1024)),
                    ))
                    .unwrap()
                );
                for _ in 0..40 {
                    appender.write_all(discarded_line.as_bytes()).unwrap();
                }
                appender.flush().unwrap();
                let growth_limits = BindingLimits {
                    max_line_bytes: 1024 * 1024,
                    max_matched_bytes: 8 * 1024 * 1024,
                    max_file_bytes: growth_budget,
                };
                let grown =
                    scan_opened_history_file(opened, prechecked_len, &session_row, growth_limits);
                assert_eq!(grown.state, BindingHistoryState::Incomplete);
                assert_eq!(
                    grown.file_limit_exceeded,
                    Some(BindingHistoryFileLimit {
                        history_file: expected_rel.clone(),
                        max_bytes: growth_budget,
                    })
                );
                assert!(grown.stats.scanned_bytes <= growth_budget);

                // Counting probe over a 64 KiB stream of discarded `Update` lines under a 2048 B
                // budget: verifies discarded bytes count toward budget, underlying reads stop at
                // budget + 1, and diagnostic query returns controlled relative path without host path.
                let mut large_stream = meta_line.clone();
                for _ in 0..64 {
                    large_stream.push_str(&discarded_line);
                }
                assert!(large_stream.len() > 64 * 1024);
                let probe_bytes = Arc::new(AtomicU64::new(0));
                let probe_reader = CountingReader {
                    inner: Cursor::new(large_stream.into_bytes()),
                    bytes_read: Arc::clone(&probe_bytes),
                };
                let mut probe_opt = Some(probe_reader);
                let mut scanned_stats = None;
                let diagnostic =
                    read_consistent(&fixture.sessions.repository, "session-1", |session| {
                        let reader = probe_opt.take().expect("single scan in stable fixture");
                        let outcome = scan_stream(reader, session, growth_limits);
                        scanned_stats = Some(outcome.stats);
                        outcome
                    });
                let stats = scanned_stats.expect("scan stats recorded");
                assert!(stats.scanned_bytes <= growth_budget);
                assert!(
                    probe_bytes.load(Ordering::Relaxed) <= growth_budget + 1,
                    "counting probe must stop at budget instead of reading the 64 KiB stream"
                );
                assert_eq!(
                    diagnostic,
                    SessionBindings::Available {
                        session_id: "session-1".into(),
                        history: BindingHistoryState::Incomplete,
                        segments: vec![
                            SessionBindingSegment {
                                key: "history:0".into(),
                                agent_ref: "official/ora-space.claude".into(),
                                agent_session_id: ora_id.into(),
                                recorded_at: Some("2026-12-10T10:00:00+08:00".into()),
                                current: false,
                            },
                            SessionBindingSegment {
                                key: "live".into(),
                                agent_ref: "official/ora-space.claude".into(),
                                agent_session_id: ora_id.into(),
                                recorded_at: None,
                                current: true,
                            },
                        ],
                        file_limit_exceeded: Some(BindingHistoryFileLimit {
                            history_file: expected_rel.clone(),
                            max_bytes: growth_budget,
                        }),
                    }
                );
                let diagnostic_json = serde_json::to_string(&diagnostic).unwrap();
                assert!(
                    !diagnostic_json
                        .contains(&fixture._temporary.path().to_string_lossy().to_string())
                );

                // Ownership projection emits `ora_warn!` with session id, controlled relative file,
                // and limit — never host absolute paths, provider session ids, or raw JSONL payloads.
                recorder.0.lock().unwrap().clear();
                let listed = native
                    .clone()
                    .with_binding_limits(growth_limits)
                    .list(ListNativeSessionsRequest {})
                    .await
                    .unwrap();
                let ext_origin = listed
                    .sessions
                    .iter()
                    .find(|item| item.native_session_id == external_id)
                    .expect("external listed")
                    .origin
                    .clone();
                assert_eq!(ext_origin, "unknown");
                let err = native
                    .clone()
                    .with_binding_limits(growth_limits)
                    .resume_command(GetNativeResumeCommandRequest {
                        harness: "claude_code".into(),
                        native_session_id: external_id.into(),
                        shell: NativeResumeShell::Posix,
                    })
                    .await
                    .expect_err("oversized file must fail resume closed");
                assert_eq!(err.classification(), ErrorClassification::HostUnavailable);

                let logs = recorder.0.lock().unwrap().clone();
                assert!(logs.contains("session_id=session-1;"), "logs: {logs}");
                assert!(
                    logs.contains(&format!("history_file={expected_rel};")),
                    "logs: {logs}"
                );
                assert!(logs.contains("max_bytes=2048;"), "logs: {logs}");
                assert!(
                    logs.contains("exceeded abnormal file protection limit"),
                    "logs: {logs}"
                );
                assert!(
                    !logs.contains(&fixture._temporary.path().to_string_lossy().to_string()),
                    "warning log must not expose host absolute path"
                );
                assert!(
                    !logs.contains(ora_id),
                    "warning log must not expose provider session id"
                );
                assert!(
                    !logs.contains("tool-grow"),
                    "warning log must not expose raw JSONL payload"
                );
            });
    });
}

/// In-process `(path, len, mtime)` cache skips unchanged files, invalidates on append, refuses to
/// serve cached `Readable` when `metadata` succeeds but read-only `File::open` fails, always reads
/// current binding / `live` from the `sessions` row (same-Agent rebuild), and prunes deleted rows.
#[test]
fn in_process_projection_cache_verifies_open_reads_live_row_and_prunes_deleted_sessions() {
    run_test(async {
        let fixture = Fixture::stopped();
        let root = fixture._temporary.path().join("sessions");
        let agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let first_old = "11111111-aaaa-4111-8111-111111111111";
        let first_current = "22222222-aaaa-4222-8222-222222222222";
        let first_rebuilt = "33333333-aaaa-4333-8333-333333333333";
        let second_current = "44444444-aaaa-4444-8444-444444444444";
        let external_id = "55555555-aaaa-4555-8555-555555555555";

        let first = fixture
            .sessions
            .repository
            .find_session(&SessionId::new("session-1"))
            .unwrap()
            .unwrap();
        let mut second = first.clone();
        second.id = SessionId::new("session-2");
        second.agent_ref = agent.clone();
        second.agent_session_id = second_current.into();
        fixture.sessions.repository.create_session(second).unwrap();
        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                agent.clone(),
                first_current,
                2,
            )
            .unwrap();

        let base_meta = meta(&fixture, "placeholder");
        let write_meta = |session_id: &str, provider_id: &str| {
            let path = history_path(&root, session_id).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut record = base_meta.clone();
            record.session_id = session_id.into();
            record.agent_ref = agent.clone();
            record.agent_session_id = provider_id.into();
            let line =
                HistoryLine::new("2026-12-10T10:00:00+08:00", 0, HistoryRecord::Meta(record));
            std::fs::write(
                &path,
                format!("{}\n", serde_json::to_string(&line).unwrap()),
            )
            .unwrap();
            path
        };
        let path1 = write_meta("session-1", first_old);
        let path2 = write_meta("session-2", second_current);

        let claude_root = fixture._temporary.path().join("claude-store");
        for id in [
            first_old,
            first_current,
            first_rebuilt,
            second_current,
            external_id,
        ] {
            write_claude_native_session(&claude_root, id, "/tmp/project");
        }
        let native = native_sessions_for(&fixture, &claude_root);

        let cache = BindingProjectionCache::new();
        let first_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(first_pass.complete);
        assert_eq!(cache.scan_count(), 2);
        assert_eq!(cache.cached_len(), 2);

        // Unchanged files hit the cache without re-scanning.
        let second_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(second_pass.complete);
        assert_eq!(cache.scan_count(), 2);

        // Warm NativeSessions' own cache before testing open denial.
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

        // `metadata` succeeds with identical `(len, mtime)` while read-only `File::open` fails:
        // cache must NOT serve stale `Readable`, must evict the entry, and resume must fail closed.
        let meta_before = std::fs::metadata(&path2).unwrap();
        let deny_guard = DenyReadGuard::acquire(&path2);
        let meta_during = std::fs::metadata(&path2).unwrap();
        assert_eq!(meta_before.len(), meta_during.len());
        assert_eq!(
            meta_before.modified().unwrap(),
            meta_during.modified().unwrap()
        );
        assert!(
            File::open(&path2).is_err(),
            "read-only open must fail under DenyReadGuard"
        );

        let denied_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(!denied_pass.complete);
        assert_eq!(cache.cached_len(), 1);
        let err = native
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: external_id.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect_err("revoked read permission must fail resume closed despite warm cache");
        assert_eq!(err.classification(), ErrorClassification::HostUnavailable);
        drop(deny_guard);

        // Recovery after read access returns.
        let recovered =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(recovered.complete);
        assert_eq!(cache.cached_len(), 2);
        let scans_before_rebuild = cache.scan_count();

        // Same-Agent rebuild updates ONLY the `sessions` row while the history file stays unchanged:
        // cache still hits for file parsing, yet the rebuilt id is read from the row, marked `ora`,
        // refused for native resume, and shown as the current `live` diagnostic segment.
        fixture
            .sessions
            .repository
            .update_session_binding(
                &SessionId::new("session-1"),
                agent.clone(),
                first_rebuilt,
                5,
            )
            .unwrap();
        let rebuild_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(rebuild_pass.complete);
        assert_eq!(cache.scan_count(), scans_before_rebuild);
        assert!(
            rebuild_pass
                .pairs
                .contains(&("official/ora-space.claude".to_owned(), first_old.to_owned()))
        );
        assert!(rebuild_pass.pairs.contains(&(
            "official/ora-space.claude".to_owned(),
            first_rebuilt.to_owned()
        )));
        let listed = native.list(ListNativeSessionsRequest {}).await.unwrap();
        let rebuilt_origin = listed
            .sessions
            .iter()
            .find(|item| item.native_session_id == first_rebuilt)
            .expect("rebuilt listed")
            .origin
            .clone();
        assert_eq!(rebuilt_origin, "ora");
        let err = native
            .resume_command(GetNativeResumeCommandRequest {
                harness: "claude_code".into(),
                native_session_id: first_rebuilt.into(),
                shell: NativeResumeShell::Posix,
            })
            .await
            .expect_err("rebuilt Ora binding must refuse native resume");
        assert_eq!(err.classification(), ErrorClassification::InvalidRequest);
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
                            agent_session_id: first_old.into(),
                            recorded_at: Some("2026-12-10T10:00:00+08:00".into()),
                            current: false,
                        },
                        SessionBindingSegment {
                            key: "live".into(),
                            agent_ref: "official/ora-space.claude".into(),
                            agent_session_id: first_rebuilt.into(),
                            recorded_at: None,
                            current: true,
                        },
                    ],
                    file_limit_exceeded: None,
                }]
            }
        );

        // Appending a new `AgentSwitched` grows `len` and immediately invalidates only session-1.
        let mut content = std::fs::read_to_string(&path1).unwrap();
        content.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-12-10T10:05:00+08:00",
                1,
                HistoryRecord::AgentSwitched(AgentSwitch {
                    from: agent.clone(),
                    to: agent.clone(),
                    agent_session_id: "first-rotated-new".into(),
                }),
            ))
            .unwrap(),
        );
        content.push('\n');
        std::fs::write(&path1, content).unwrap();
        let append_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(append_pass.complete);
        assert_eq!(cache.scan_count(), scans_before_rebuild + 1);
        assert!(append_pass.pairs.contains(&(
            "official/ora-space.claude".to_owned(),
            "first-rotated-new".to_owned()
        )));

        // Removing session-2's history file must fail closed immediately and evict its cache entry.
        std::fs::remove_file(&path2).unwrap();
        let removed_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(!removed_pass.complete);
        assert_eq!(cache.cached_len(), 1);

        // Soft-deleting session-1 and restoring session-2 prunes session-1 from the cache.
        fixture
            .sessions
            .repository
            .soft_delete_session(&SessionId::new("session-1"), 10)
            .unwrap();
        write_meta("session-2", second_current);
        let pruned_pass =
            owned_agent_session_ids(&fixture.sessions.repository, &root, &cache).unwrap();
        assert!(pruned_pass.complete);
        assert_eq!(cache.cached_len(), 1);

        // Verify no cache artifacts were written under `sessions/`.
        fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect_files(&path, out);
                } else {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        collect_files(&root, &mut files);
        files.sort();
        let mut expected_files = vec![path1, path2];
        expected_files.sort();
        assert_eq!(files, expected_files);
    });
}
