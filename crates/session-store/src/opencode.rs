//! Read-only access to OpenCode's SQLite session store, supporting both 1.x and 2.x layouts.
//!
//! 1.x stores sessions in `session` / `message` / `part`; 2.x migrates to `session_v2` /
//! `session_message` (with `session_part` reserved for future use). The layout is detected from
//! the tables present, never from a version label, so a store that has not been migrated is read
//! with the old queries.
//!
//! The 2.x record shapes below were verified against a real 2.x database:
//! `session_message.type` carries the role (`user` / `assistant`, plus non-conversation kinds
//! such as `system`, `idle`, `model-switched`, `synthetic`); user rows hold `{"text": "..."}`;
//! assistant rows hold `{"agent", "model": {"id", ...}, "content": [...]}` where each content
//! part carries its own `time.created`, tool parts use `id` and return output through
//! `state.content[]`. The 1.x shapes follow OpenCode 1.x's documented schema.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use crate::snapshot::SnapshotManager;
use crate::sqlite::{UntouchedConnection, table_exists};
use crate::{
    HARNESS_OPENCODE, NativePart, NativeSessionSummary, NativeTranscript, NativeTranscriptEntry,
    NativeUsage, SessionStoreError, TranscriptRead, user_prompt_line,
};

/// Which OpenCode schema generation a database uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Generation {
    /// OpenCode 1.x: `session`, `message`, `part`.
    V1,
    /// OpenCode 2.x: `session_v2`, `session_message`.
    V2,
}

/// Resolves the OpenCode database path the same way the CLI does, reading variables through
/// `lookup` so callers can inject an environment in tests.
pub(super) fn database_path(
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(path) = lookup("OPENCODE_DB")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    let data_home = match lookup("XDG_DATA_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        // OpenCode follows XDG on every platform, including Windows, so the fallback is
        // `~/.local/share` rather than a platform-specific application-data directory.
        _ => {
            let home = lookup("USERPROFILE").or_else(|| lookup("HOME"))?;
            PathBuf::from(home).join(".local").join("share")
        }
    };
    Some(data_home.join("opencode").join("opencode.db"))
}

/// Chooses the query set from the tables that exist rather than from a version label.
///
/// A database with neither session table is a layout this crate does not know (a foreign
/// file, or an agent that has not written its schema yet) and is reported as
/// `unsupported_layout` rather than listed as empty (root ADR D3).
fn generation(connection: &Connection, database: &Path) -> Result<Generation, SessionStoreError> {
    if table_exists(connection, "session_v2") {
        return Ok(Generation::V2);
    }
    if table_exists(connection, "session") {
        return Ok(Generation::V1);
    }
    Err(SessionStoreError::UnsupportedLayout {
        path: database.to_path_buf(),
    })
}

/// Opens the database once per call and runs the matching generation's reader. When
/// `snapshots` is present, the connection reuses the lifecycle manager's fingerprinted snapshot;
/// the uncached low-level path uses a one-shot private instance.
fn with_generation<T>(
    database: &Path,
    snapshots: Option<&SnapshotManager>,
    read: impl FnOnce(Generation, &Connection) -> Result<T, SessionStoreError>,
) -> Result<T, SessionStoreError> {
    let connection = match snapshots {
        Some(manager) => manager.open_connection(database)?,
        None => UntouchedConnection::open(database)?,
    };
    connection.with(|connection| read(generation(connection, database)?, connection))
}

/// Lists sessions from whichever session table this database has.
pub(super) fn list_sessions(
    database: &Path,
) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    list_sessions_with(database, None)
}

/// Lists sessions using the host lifecycle snapshot manager for fingerprint reuse.
pub(crate) fn list_sessions_managed(
    database: &Path,
    snapshots: &SnapshotManager,
) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    list_sessions_with(database, Some(snapshots))
}

fn list_sessions_with(
    database: &Path,
    snapshots: Option<&SnapshotManager>,
) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    with_generation(
        database,
        snapshots,
        |generation, connection| match generation {
            Generation::V1 => list_v1(connection, database, None),
            Generation::V2 => list_v2(connection, database, None),
        },
    )
}

/// Returns the summary of the one top-level session `native_session_id` names, or `None` when
/// the store has no such session or the id belongs to a child session (children are never
/// listed, and a child of an Ora-owned parent must not reach the resume command as external).
/// Only that row is queried, so a single lookup never scans the store.
pub(super) fn session_summary(
    database: &Path,
    native_session_id: &str,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    session_summary_with(database, native_session_id, None)
}

/// Returns one session summary using the host lifecycle snapshot manager.
pub(crate) fn session_summary_managed(
    database: &Path,
    native_session_id: &str,
    snapshots: &SnapshotManager,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    session_summary_with(database, native_session_id, Some(snapshots))
}

fn session_summary_with(
    database: &Path,
    native_session_id: &str,
    snapshots: Option<&SnapshotManager>,
) -> Result<Option<NativeSessionSummary>, SessionStoreError> {
    with_generation(
        database,
        snapshots,
        |generation, connection| match generation {
            Generation::V1 => list_v1(connection, database, Some(native_session_id)),
            Generation::V2 => list_v2(connection, database, Some(native_session_id)),
        },
    )
    .map(|mut sessions| sessions.pop())
}

/// Reads one page of a session's transcript in sequence order.
///
/// Paging happens in SQL for 2.x so a long session is never read in full to show its tail.
pub(super) fn read_transcript(
    database: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_with(
        database,
        native_session_id,
        offset_entries,
        max_entries,
        None,
    )
}

/// Reads one transcript page using the host lifecycle snapshot manager.
pub(crate) fn read_transcript_managed(
    database: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    snapshots: &SnapshotManager,
) -> Result<TranscriptRead, SessionStoreError> {
    read_transcript_with(
        database,
        native_session_id,
        offset_entries,
        max_entries,
        Some(snapshots),
    )
}

fn read_transcript_with(
    database: &Path,
    native_session_id: &str,
    offset_entries: usize,
    max_entries: usize,
    snapshots: Option<&SnapshotManager>,
) -> Result<TranscriptRead, SessionStoreError> {
    let (page, has_more, next_offset, generation) = with_generation(
        database,
        snapshots,
        |generation, connection| match generation {
            Generation::V1 => read_v1(
                connection,
                native_session_id,
                database,
                offset_entries,
                max_entries,
            ),
            Generation::V2 => read_v2(
                connection,
                native_session_id,
                database,
                offset_entries,
                max_entries,
            ),
        },
    )?;
    // Both readers already return rows in the store's own sequence order (`seq` for 2.x,
    // `time_created, id` for 1.x). Nothing is re-sorted here: 2.x user rows carry no
    // timestamp while assistant rows do, so a timestamp sort would move every question ahead
    // of every answer.
    Ok(TranscriptRead {
        transcript: NativeTranscript {
            harness: HARNESS_OPENCODE.to_owned(),
            native_session_id: native_session_id.to_owned(),
            entries: page,
            usage: NativeUsage::default(),
            skipped_entries: 0,
            // OpenCode pages in SQL rather than by file-byte window; an oversized store is
            // refused wholesale at snapshot time (StoreTooLarge), not tail-truncated here.
            truncated: false,
        },
        has_more,
        next_offset,
        generation,
    })
}

/// Builds a database error bound to `db_path`. The closure only borrows the path, so it is
/// `Copy` and can be reused for every `map_err` in a reader.
fn sqlite_error(db_path: &Path) -> impl Fn(rusqlite::Error) -> SessionStoreError + Copy + '_ {
    move |source| SessionStoreError::Sqlite {
        path: db_path.to_path_buf(),
        source,
    }
}

/// Reads the 2.x session table, where directory, title, tokens and cost are stored directly.
///
/// The first user message is read as the prompt because most rows carry no title. The model
/// is stored as a JSON object, so only its `id` is surfaced. `only` restricts the read to one
/// session id; `None` lists every top-level session.
fn list_v2(
    connection: &Connection,
    db_path: &Path,
    only: Option<&str>,
) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    let sqlite = sqlite_error(db_path);
    let mut sql = String::from(
        "SELECT s.id, s.directory, s.title, s.time_created, s.time_updated,
                    s.tokens_input, s.tokens_output, s.tokens_reasoning,
                    s.tokens_cache_read, s.tokens_cache_write, s.cost, s.model,
                    (SELECT COUNT(*) FROM session_v2 c WHERE c.parent_id = s.id),
                    (SELECT json_extract(m.data, '$.text') FROM session_message m
                      WHERE m.session_id = s.id AND m.type = 'user'
                        AND json_valid(m.data)
                      ORDER BY m.seq LIMIT 1),
                    (SELECT COUNT(*) FROM session_message m
                      WHERE m.session_id = s.id AND m.type IN ('user', 'assistant'))
             FROM session_v2 s WHERE ",
    );
    // Children are hidden from the list and from the single-session lookup alike: the parent
    // row counts them as subagents, and a child of an Ora-owned parent must not be reachable
    // by id as if it were an independent external session.
    match only {
        Some(_) => sql.push_str("s.id = ?1 AND s.parent_id IS NULL ORDER BY s.time_updated DESC"),
        None => sql.push_str("s.parent_id IS NULL ORDER BY s.time_updated DESC"),
    }
    let mut statement = connection.prepare(&sql).map_err(sqlite)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(only), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<f64>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, i64>(12)?,
                row.get::<_, Option<String>>(13)?,
                row.get::<_, i64>(14)?,
            ))
        })
        .map_err(sqlite)?;
    let mut summaries = Vec::new();
    for row in rows {
        let row = row.map_err(sqlite)?;
        let non_negative = |value: Option<i64>| value.unwrap_or(0).max(0) as u64;
        let cwd = row.1.unwrap_or_default();
        summaries.push(NativeSessionSummary {
            harness: HARNESS_OPENCODE.to_owned(),
            native_session_id: row.0,
            cwd,
            title: row.2,
            first_prompt: row.13.as_deref().and_then(user_prompt_line),
            model: row.11.as_deref().and_then(model_id),
            created_at: row.3.map(millis_to_rfc3339),
            updated_at: row.4.map(millis_to_rfc3339),
            usage: NativeUsage {
                input_tokens: non_negative(row.5),
                output_tokens: non_negative(row.6),
                reasoning_tokens: non_negative(row.7),
                cache_read_tokens: non_negative(row.8),
                cache_write_tokens: non_negative(row.9),
                cost_usd: row.10,
            },
            subagent_count: row.12.max(0) as usize,
            message_count: row.14.max(0) as usize,
            branch_count: 1,
            // SQL aggregates read the whole snapshot; stats are exact, never windowed.
            stats_truncated: false,
            source_path: db_path.to_string_lossy().into_owned(),
        });
    }
    Ok(summaries)
}

/// Extracts the `id` of a 2.x model object such as `{"id":"glm-5.3","providerID":"..."}`.
fn model_id(model_json: &str) -> Option<String> {
    serde_json::from_str::<Value>(model_json)
        .ok()?
        .get("id")?
        .as_str()
        .map(str::to_owned)
}

/// Reads the 1.x session table, which carries identity and time but no token counters.
/// `only` restricts the read to one session id; `None` lists every session.
fn list_v1(
    connection: &Connection,
    db_path: &Path,
    only: Option<&str>,
) -> Result<Vec<NativeSessionSummary>, SessionStoreError> {
    let sqlite = sqlite_error(db_path);
    let mut sql = String::from(
        "SELECT s.id, s.directory, s.title, s.time_created, s.time_updated,
                    (SELECT COUNT(*) FROM message m WHERE m.session_id = s.id)
             FROM session s",
    );
    match only {
        Some(_) => sql.push_str(" WHERE s.id = ?1 ORDER BY s.time_updated DESC"),
        None => sql.push_str(" ORDER BY s.time_updated DESC"),
    }
    let mut statement = connection.prepare(&sql).map_err(sqlite)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(only), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })
        .map_err(sqlite)?;
    let mut summaries = Vec::new();
    for row in rows {
        let (id, directory, title, created, updated, message_count) = row.map_err(sqlite)?;
        let cwd = directory.unwrap_or_default();
        summaries.push(NativeSessionSummary {
            harness: HARNESS_OPENCODE.to_owned(),
            native_session_id: id,
            cwd,
            title,
            first_prompt: None,
            model: None,
            created_at: created.map(millis_to_rfc3339),
            updated_at: updated.map(millis_to_rfc3339),
            usage: NativeUsage::default(),
            subagent_count: 0,
            message_count: message_count.max(0) as usize,
            branch_count: 1,
            stats_truncated: false,
            source_path: db_path.to_string_lossy().into_owned(),
        });
    }
    Ok(summaries)
}

/// 2.x message kinds that are not conversation turns and are skipped when reading a transcript.
const NON_CONVERSATION_TYPES: [&str; 4] = ["system", "idle", "model-switched", "synthetic"];

/// Reads one page of 2.x messages, paging in SQL over conversation rows only.
///
/// Returns the page, whether more rows follow it, and the offset the next page must use.
/// Both the offset and the page width count conversation rows in the store's `seq` order,
/// not rendered entries: a row that carries no displayable content is still consumed, so an
/// entry-based cursor would make the next page skip rows it never showed. A page therefore
/// holds at most `max_entries` entries, and fewer when some of its rows render nothing.
fn read_v2(
    connection: &Connection,
    native_session_id: &str,
    db_path: &Path,
    offset_entries: usize,
    max_entries: usize,
) -> Result<(Vec<NativeTranscriptEntry>, bool, Option<usize>, String), SessionStoreError> {
    let sqlite = sqlite_error(db_path);
    let generation = v2_generation(connection, native_session_id).map_err(sqlite)?;
    // Ask for one extra row so `has_more` is known without a second count query. The type
    // filter keeps the offset stable: it counts conversation rows, matching what the
    // caller has already consumed.
    let mut statement = connection
        .prepare(
            "SELECT type, data FROM session_message
             WHERE session_id = ?1 AND type NOT IN ('system', 'idle', 'model-switched', 'synthetic')
             ORDER BY seq
             LIMIT ?2 OFFSET ?3",
        )
        .map_err(sqlite)?;
    let rows = statement
        .query_map(
            rusqlite::params![
                native_session_id,
                (max_entries + 1) as i64,
                offset_entries as i64
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(sqlite)?;
    let mut entries = Vec::new();
    let mut has_more = false;
    let mut consumed = 0usize;
    for row in rows {
        let (kind, data) = row.map_err(sqlite)?;
        // The page is `max_entries` store rows wide; the row after them is the lookahead.
        if consumed == max_entries {
            has_more = true;
            break;
        }
        consumed += 1;
        if NON_CONVERSATION_TYPES.contains(&kind.as_str()) {
            continue;
        }
        let Ok(Value::Object(message)) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if let Some(entry) = v2_message_entry(&kind, &message) {
            entries.push(entry);
        }
    }
    let next_offset = has_more.then_some(offset_entries + consumed);
    Ok((entries, has_more, next_offset, generation))
}

/// Builds the 2.x transcript generation token from conversation-row statistics and the
/// session's revision column, never from message JSON bodies.
///
/// The earlier aggregate also computed `SUM(LENGTH(data))` before each page's `LIMIT`, so every
/// page evaluated an expression over all matching message JSON bodies and the first page of a
/// long read-only session cost as much as its whole history. The remaining aggregate filters
/// conversation rows through OpenCode's `session_message(session_id, type, seq)` index and
/// reads only the narrow `seq` and `time_updated` columns (plus the session row's revision);
/// it never references `data`. Token work is therefore linear in the session's conversation
/// row count and independent of page width. The token still notices appends (`max_seq`), edits
/// to any conversation row (`max_updated`, not just the newest one), deletions (`row_count`) and
/// session revision updates.
fn v2_generation(connection: &Connection, native_session_id: &str) -> rusqlite::Result<String> {
    let (session_updated, row_count, max_seq, max_updated): (i64, i64, i64, i64) = connection
        .query_row(V2_GENERATION_SQL, [native_session_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
    Ok(format!(
        "opencode:v2:{session_updated}:{row_count}:{max_seq}:{max_updated}"
    ))
}

/// The single statement behind the 2.x generation token, kept as a constant so tests can run
/// `EXPLAIN` on exactly the SQL the reader executes and assert which columns it reads.
const V2_GENERATION_SQL: &str =
    "SELECT COALESCE((SELECT time_updated FROM session_v2 WHERE id = ?1), 0),
            COUNT(*),
            COALESCE(MAX(seq), -1),
            COALESCE(MAX(time_updated), 0)
     FROM session_message
     WHERE session_id = ?1
       AND type NOT IN ('system', 'idle', 'model-switched', 'synthetic')";

/// Converts one 2.x message into a transcript entry. The role is the row's `type`; user rows
/// hold plain text, assistant rows hold a content array whose parts carry their own timestamps.
fn v2_message_entry(
    kind: &str,
    message: &serde_json::Map<String, Value>,
) -> Option<NativeTranscriptEntry> {
    let model = message
        .get("model")
        .and_then(|model| model.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (parts, timestamp) = match message.get("content") {
        Some(Value::Array(items)) => {
            let mut parts = Vec::new();
            for item in items {
                v2_content_part(item, &mut parts);
            }
            // Parts carry their own times; the earliest stands for the message.
            let timestamp = items
                .iter()
                .filter_map(|item| item.pointer("/time/created").and_then(Value::as_i64))
                .min()
                .map(millis_to_rfc3339);
            (parts, timestamp)
        }
        // 2.x user rows hold plain text; a blank one has nothing to show.
        _ => {
            let text = message
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())?;
            (
                vec![NativePart::Text {
                    text: text.to_owned(),
                }],
                None,
            )
        }
    };
    (!parts.is_empty()).then_some(NativeTranscriptEntry {
        role: kind.to_owned(),
        timestamp,
        model,
        parts,
        subagent_of: None,
        subagent_label: None,
    })
}

/// Appends one 2.x content block's transcript parts to `parts`.
///
/// Tool output arrives as `state.content[]` of text parts (or a string), not as a plain
/// `state.output`, so both spellings are accepted.
fn v2_content_part(item: &Value, parts: &mut Vec<NativePart>) {
    match item.get("type").and_then(Value::as_str) {
        Some("text") => {
            if let Some(text) = item
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                parts.push(NativePart::Text {
                    text: text.to_owned(),
                });
            }
        }
        Some("reasoning") => {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(NativePart::Thinking {
                    text: text.to_owned(),
                });
            }
        }
        Some("tool") => push_tool_part(
            item.get("id"),
            item.get("name"),
            item.get("state"),
            v2_tool_output,
            parts,
        ),
        _ => {}
    }
}

/// Extracts a 2.x tool's output from `state.content[]` text parts or `state.output`.
fn v2_tool_output(state: &Value) -> String {
    if let Some(Value::Array(items)) = state.get("content") {
        return items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
    }
    state
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Reads 1.x messages joined with their parts. Returns the page, whether more entries
/// follow, and the offset of the first entry not returned (entry space: every message row
/// that renders becomes exactly one entry).
fn read_v1(
    connection: &Connection,
    native_session_id: &str,
    db_path: &Path,
    offset_entries: usize,
    max_entries: usize,
) -> Result<(Vec<NativeTranscriptEntry>, bool, Option<usize>, String), SessionStoreError> {
    let sqlite = sqlite_error(db_path);
    let mut statement = connection
        .prepare(
            "SELECT m.id, m.data, p.data FROM message m
             LEFT JOIN part p ON p.message_id = m.id
             WHERE m.session_id = ?1 ORDER BY m.time_created, m.id, p.time_created",
        )
        .map_err(sqlite)?;
    let rows = statement
        .query_map([native_session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(sqlite)?;
    // 1.x spreads one message over several part rows. Rows arrive grouped by message, so a
    // change of message id starts a new entry and its parts are appended until the next change.
    let mut entries: Vec<NativeTranscriptEntry> = Vec::new();
    let mut current_message_id: Option<String> = None;
    let mut part_rows = 0usize;
    let mut total_bytes = 0usize;
    for row in rows {
        let (message_id, message_data, part_data) = row.map_err(sqlite)?;
        total_bytes = total_bytes
            .saturating_add(message_data.len())
            .saturating_add(part_data.as_deref().map_or(0, str::len));
        if current_message_id.as_deref() != Some(message_id.as_str()) {
            let Ok(Value::Object(message)) = serde_json::from_str::<Value>(&message_data) else {
                current_message_id = Some(message_id);
                continue;
            };
            entries.push(NativeTranscriptEntry {
                role: message_role(&message),
                timestamp: message_time(&message),
                model: None,
                parts: Vec::new(),
                subagent_of: None,
                subagent_label: None,
            });
            current_message_id = Some(message_id);
        }
        let Some(part_data) = part_data else { continue };
        part_rows += 1;
        let Ok(Value::Object(part)) = serde_json::from_str::<Value>(&part_data) else {
            continue;
        };
        if let Some(entry) = entries.last_mut() {
            push_part_from_v1(&part, &mut entry.parts);
        }
    }
    // Messages whose parts were all non-renderable, or that have no parts, are dropped.
    entries.retain(|entry| !entry.parts.is_empty());
    let total = entries.len();
    let generation = format!(
        "opencode:v1:{total}:{part_rows}:{total_bytes}:{}",
        current_message_id.as_deref().unwrap_or("")
    );
    let has_more = total > offset_entries + max_entries;
    let page = entries
        .into_iter()
        .skip(offset_entries)
        .take(max_entries)
        .collect();
    let next_offset = has_more.then_some(offset_entries + max_entries);
    Ok((page, has_more, next_offset, generation))
}

/// Reads the message role, defaulting to empty since rows always carry one.
fn message_role(message: &serde_json::Map<String, Value>) -> String {
    message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Reads a message's creation time as an RFC 3339 string.
fn message_time(message: &serde_json::Map<String, Value>) -> Option<String> {
    message
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(Value::as_i64)
        .map(millis_to_rfc3339)
}

/// Appends one 1.x part row's transcript parts to `parts`.
fn push_part_from_v1(part: &serde_json::Map<String, Value>, parts: &mut Vec<NativePart>) {
    match part.get("type").and_then(Value::as_str) {
        Some("text") => {
            if let Some(text) = part
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                parts.push(NativePart::Text {
                    text: text.to_owned(),
                });
            }
        }
        Some("reasoning") => {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                parts.push(NativePart::Thinking {
                    text: text.to_owned(),
                });
            }
        }
        Some("tool") => push_tool_part(
            part.get("callID").or_else(|| part.get("id")),
            part.get("tool"),
            part.get("state"),
            |state| {
                state
                    .get("output")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            },
            parts,
        ),
        _ => {}
    }
}

/// Appends the parts of one tool row to `parts`. Every call emits its `ToolUse` (name and
/// input); a completed or failed call also emits the `ToolResult` that pairs with it, so the
/// reader shows finished tool activity instead of dropping it as an unpaired result.
/// `output` extracts the tool's output text for the layout at hand.
fn push_tool_part(
    id: Option<&Value>,
    name: Option<&Value>,
    state: Option<&Value>,
    output: impl Fn(&Value) -> String,
    parts: &mut Vec<NativePart>,
) {
    let Some(id) = id.and_then(Value::as_str) else {
        return;
    };
    let status = state
        .and_then(|state| state.get("status"))
        .and_then(Value::as_str);
    parts.push(NativePart::ToolUse {
        id: id.to_owned(),
        name: name.and_then(Value::as_str).unwrap_or_default().to_owned(),
        input: state
            .and_then(|state| state.get("input"))
            .cloned()
            .unwrap_or(Value::Null),
    });
    if let Some(state) = state.filter(|_| matches!(status, Some("completed") | Some("error"))) {
        parts.push(NativePart::ToolResult {
            tool_use_id: id.to_owned(),
            text: output(state),
            is_error: status == Some("error"),
        });
    }
}

/// Formats epoch milliseconds as an RFC 3339 UTC timestamp.
fn millis_to_rfc3339(millis: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos(millis.max(0) as i128 * 1_000_000)
        .map(|timestamp| {
            timestamp
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{database_path, list_sessions, model_id, read_transcript, user_prompt_line};
    use crate::sqlite::UntouchedConnection;
    use crate::{HARNESS_OPENCODE, NativePart, NativeUsage, SessionStoreError};
    use pretty_assertions::assert_eq;
    use rusqlite::Connection;

    const T0: i64 = 1_767_225_600_000;

    /// The 2.x schema, shared by every 2.x fixture.
    const V2_SCHEMA: &str =
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                    title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                    tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                    tokens_cache_write INTEGER, cost REAL, model TEXT);
                 CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                    seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
                 CREATE UNIQUE INDEX session_message_session_seq_idx
                    ON session_message(session_id, seq);
                 CREATE INDEX session_message_session_type_seq_idx
                    ON session_message(session_id, type, seq);";

    /// Builds a 2.x database whose rows use the shapes observed in a real 2.x store.
    fn v2_database(path: &Path) {
        let message_2_time = T0 + 10_000;
        Connection::open(path)
            .unwrap()
            .execute_batch(&format!(
                "{V2_SCHEMA}
                 INSERT INTO session_v2 VALUES ('ses_1', NULL, '/home/u/proj', 'Fix login',
                    {T0}, {T0}, 120, 40, 8, 30, 12, 0.0125,
                    '{{\"id\":\"big-pickle\",\"providerID\":\"opencode\"}}');
                 INSERT INTO session_v2 VALUES ('ses_child', 'ses_1', '/home/u/proj', NULL,
                    {T0}, {T0}, 5, 5, 0, 0, 0, NULL, NULL);
                 INSERT INTO session_v2 VALUES ('ses_untitled', NULL, '/home/u/proj', NULL,
                    {T0}, {T0}, 0, 0, 0, 0, 0, NULL, NULL);
                 INSERT INTO session_message VALUES ('m_sys', 'ses_1', 'system', 0, {T0}, {T0},
                    '{{\"text\":\"session started\"}}');
                 INSERT INTO session_message VALUES ('msg_1', 'ses_1', 'user', 1, {T0}, {T0},
                    '{{\"text\":\"why does login fail\"}}');
                 INSERT INTO session_message VALUES ('msg_2', 'ses_1', 'assistant', 2, {message_2_time}, {message_2_time},
                    '{{\"agent\":\"build\",\"model\":{{\"providerID\":\"opencode\",\"id\":\"big-pickle\"}},\"content\":[
                      {{\"type\":\"reasoning\",\"text\":\"check auth\",\"time\":{{\"created\":{T0}}}}},
                      {{\"type\":\"tool\",\"id\":\"call_1\",\"name\":\"read\",\"state\":{{\"status\":\"completed\",\"input\":{{\"path\":\"a.ts\"}},\"content\":[{{\"type\":\"text\",\"text\":\"file\"}}]}}}}
                    ]}}');
                 INSERT INTO session_message VALUES ('msg_3', 'ses_untitled', 'user', 0, {T0}, {T0},
                    '{{\"text\":\"<workspace_root>\\nignore this header\\n</workspace_root>\\n\\nactual first prompt\"}}');",
            ))
            .unwrap();
    }

    /// Builds a 1.x database with one session whose single message has two parts.
    fn v1_database(path: &Path) {
        let part_2_time = T0 + 1;
        Connection::open(path)
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, title TEXT,
                    time_created INTEGER, time_updated INTEGER);
                 CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, time_created INTEGER, data TEXT);
                 INSERT INTO session VALUES ('ses_old', '/repo', 'Old layout', {T0}, {T0});
                 INSERT INTO message VALUES ('m1', 'ses_old', {T0},
                    '{{\"role\":\"assistant\",\"time\":{{\"created\":{T0}}}}}');
                 INSERT INTO part VALUES ('p1', 'm1', {T0},
                    '{{\"type\":\"text\",\"text\":\"hello\"}}');
                 INSERT INTO part VALUES ('p2', 'm1', {part_2_time},
                    '{{\"type\":\"tool\",\"callID\":\"c1\",\"tool\":\"bash\",\"state\":{{\"status\":\"completed\",\"output\":\"ok\"}}}}');",
            ))
            .unwrap();
    }

    /// 2.x sessions list with directory, title, usage, cost, child count and the model id;
    /// child sessions are not listed, and an untitled row gets its first user line as prompt.
    #[test]
    fn lists_v2_sessions_with_usage_child_count_and_prompt() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let sessions = list_sessions(&path).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].harness, HARNESS_OPENCODE);
        assert_eq!(sessions[0].native_session_id, "ses_1");
        assert_eq!(sessions[0].cwd, "/home/u/proj");
        assert_eq!(sessions[0].title.as_deref(), Some("Fix login"));
        assert_eq!(sessions[0].model.as_deref(), Some("big-pickle"));
        assert_eq!(
            sessions[0].first_prompt.as_deref(),
            Some("why does login fail")
        );
        assert_eq!(sessions[0].subagent_count, 1);
        assert_eq!(
            sessions[0].usage,
            NativeUsage {
                input_tokens: 120,
                output_tokens: 40,
                reasoning_tokens: 8,
                cache_read_tokens: 30,
                cache_write_tokens: 12,
                cost_usd: Some(0.0125),
            }
        );
        // An untitled row gets the first line the user typed, skipping the injected
        // `<workspace_root>` context block that OpenCode prepends to the first message.
        assert_eq!(
            sessions[1].first_prompt.as_deref(),
            Some("actual first prompt")
        );
    }

    /// 2.x messages become entries in sequence order with reasoning and tool parts; the role
    /// is the row type, the model comes from the model object, and system rows are skipped.
    #[test]
    fn reads_v2_transcript() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let read = read_transcript(&path, "ses_1", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 2);
        assert_eq!(read.transcript.entries[0].role, "user");
        assert_eq!(
            read.transcript.entries[0].parts,
            vec![NativePart::Text {
                text: "why does login fail".to_owned()
            }]
        );
        assert_eq!(read.transcript.entries[1].role, "assistant");
        assert_eq!(
            read.transcript.entries[1].model.as_deref(),
            Some("big-pickle")
        );
        // A completed call keeps its name and input as a `ToolUse` and pairs with its result.
        assert_eq!(
            read.transcript.entries[1].parts,
            vec![
                NativePart::Thinking {
                    text: "check auth".to_owned()
                },
                NativePart::ToolUse {
                    id: "call_1".to_owned(),
                    name: "read".to_owned(),
                    input: serde_json::json!({"path": "a.ts"}),
                },
                NativePart::ToolResult {
                    tool_use_id: "call_1".to_owned(),
                    text: "file".to_owned(),
                    is_error: false
                },
            ]
        );
        assert!(!read.has_more);
        assert_eq!(read.next_offset, None);
        assert!(
            read_transcript(&path, "ses_1", 2, 50)
                .unwrap()
                .transcript
                .entries
                .is_empty()
        );
    }

    /// 2.x paging happens in SQL over conversation rows and reports whether more follow. The
    /// cursor counts store rows, not rendered entries: a row with nothing displayable between
    /// two pages is consumed, so the next page starts at the row after it and nothing is lost.
    #[test]
    fn pages_v2_transcript() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let first = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_eq!(first.transcript.entries.len(), 1);
        assert!(first.has_more);
        assert_eq!(first.next_offset, Some(1));
        let second = read_transcript(&path, "ses_1", 1, 1).unwrap();
        assert_eq!(second.transcript.entries.len(), 1);
        assert_eq!(second.transcript.entries[0].role, "assistant");
        assert!(!second.has_more);

        // `b1` (a user row whose data has no text) renders nothing but still counts: the
        // page that consumes it is empty yet reports progress, and the next page starts at
        // `b2`. A whitespace-only user row is dropped the same way.
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO session_v2 VALUES ('ses_blank', NULL, '/home/u/proj', NULL,
                    {T0}, {T0}, 0, 0, 0, 0, 0, NULL, NULL);
                 INSERT INTO session_message VALUES ('b0', 'ses_blank', 'user', 0, {T0}, {T0},
                    '{{\"text\":\"   \"}}');
                 INSERT INTO session_message VALUES ('b1', 'ses_blank', 'user', 1, {T0}, {T0},
                    '{{\"foo\":1}}');
                 INSERT INTO session_message VALUES ('b2', 'ses_blank', 'assistant', 2, {T0}, {T0},
                    '{{\"agent\":\"build\",\"model\":{{\"providerID\":\"opencode\",\"id\":\"big-pickle\"}},\"content\":[
                      {{\"type\":\"text\",\"text\":\"visible\",\"time\":{{\"created\":{T0}}}}}
                    ]}}');
                 INSERT INTO session_message VALUES ('b3', 'ses_blank', 'user', 3, {T0}, {T0},
                    '{{\"text\":\"last\"}}');"
            ))
            .unwrap();
        // The page is two rows wide: both blank rows are consumed and render nothing, yet the
        // page reports progress and the next page starts exactly at `b2`.
        let first = read_transcript(&path, "ses_blank", 0, 2).unwrap();
        assert_eq!(first.transcript.entries.len(), 0);
        assert!(first.has_more);
        assert_eq!(first.next_offset, Some(2));
        let second = read_transcript(&path, "ses_blank", 2, 2).unwrap();
        assert_eq!(second.transcript.entries.len(), 2);
        assert!(!second.has_more);
        assert_eq!(second.next_offset, None);

        // A one-row page ends early when its width is reached, even if it rendered nothing.
        let narrow = read_transcript(&path, "ses_blank", 1, 1).unwrap();
        assert_eq!(narrow.transcript.entries.len(), 0);
        assert!(narrow.has_more);
        assert_eq!(narrow.next_offset, Some(2));
    }

    /// Builds a 2.x database with one two-turn session: user rows carry no timestamp, assistant
    /// rows carry one, exactly as a real 2.x store writes them.
    fn v2_two_turn_database(path: &Path) {
        let answer_time = T0 + 10_000;
        Connection::open(path)
            .unwrap()
            .execute_batch(&format!(
                "{V2_SCHEMA}
                 INSERT INTO session_v2 VALUES ('ses_alt', NULL, '/home/u/proj', NULL,
                    {T0}, {answer_time}, 0, 0, 0, 0, 0, NULL, NULL);
                 INSERT INTO session_message VALUES ('a1', 'ses_alt', 'user', 0, {T0}, {T0},
                    '{{\"text\":\"first question\"}}');
                 INSERT INTO session_message VALUES ('a2', 'ses_alt', 'assistant', 1, {answer_time}, {answer_time},
                    '{{\"agent\":\"build\",\"model\":{{\"providerID\":\"opencode\",\"id\":\"big-pickle\"}},\"content\":[
                      {{\"type\":\"text\",\"text\":\"first answer\",\"time\":{{\"created\":{answer_time}}}}}
                    ]}}');
                 INSERT INTO session_message VALUES ('a3', 'ses_alt', 'user', 2, {T0}, {T0},
                    '{{\"text\":\"second question\"}}');
                 INSERT INTO session_message VALUES ('a4', 'ses_alt', 'assistant', 3, {answer_time}, {answer_time},
                    '{{\"agent\":\"build\",\"model\":{{\"providerID\":\"opencode\",\"id\":\"big-pickle\"}},\"content\":[
                      {{\"type\":\"text\",\"text\":\"second answer\",\"time\":{{\"created\":{answer_time}}}}}
                    ]}}');",
            ))
            .unwrap();
    }

    /// A two-turn 2.x session reads in `seq` order. User rows have no timestamp, so any
    /// timestamp sort would show both questions before both answers.
    #[test]
    fn reads_v2_two_turn_transcript_in_sequence_order() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_two_turn_database(&path);
        let read = read_transcript(&path, "ses_alt", 0, 50).unwrap();
        let texts: Vec<&str> = read
            .transcript
            .entries
            .iter()
            .map(|entry| match entry.parts.as_slice() {
                [NativePart::Text { text }] => text.as_str(),
                other => panic!("expected one text part, got {other:?}"),
            })
            .collect();
        assert_eq!(
            texts,
            [
                "first question",
                "first answer",
                "second question",
                "second answer",
            ]
        );
        assert_eq!(
            read.transcript
                .entries
                .iter()
                .map(|entry| entry.role.as_str())
                .collect::<Vec<_>>(),
            ["user", "assistant", "user", "assistant"]
        );
        assert_eq!(read.transcript.entries[0].timestamp, None);
        assert!(read.transcript.entries[1].timestamp.is_some());
        assert!(!read.has_more);

        // SQL paging hands out the same order across page boundaries.
        let first = read_transcript(&path, "ses_alt", 0, 3).unwrap();
        assert!(first.has_more);
        assert_eq!(first.next_offset, Some(3));
        let second = read_transcript(&path, "ses_alt", 3, 3).unwrap();
        assert_eq!(second.transcript.entries[0].role, "assistant");
        assert!(!second.has_more);
    }

    /// Writes a realistic indexed 2.x database with one session holding `message_count`
    /// conversation rows, each carrying a JSON body of `payload_bytes` characters.
    fn v2_long_database(path: &Path, message_count: usize, payload_bytes: usize) {
        let connection = Connection::open(path).unwrap();
        connection.execute_batch(V2_SCHEMA).unwrap();
        connection
            .execute(
                "INSERT INTO session_v2 VALUES ('ses_long', NULL, '/home/u/proj', 'Long',
                    ?1, ?1, 0, 0, 0, 0, 0, NULL, NULL)",
                [T0],
            )
            .unwrap();
        let data = serde_json::json!({ "text": "x".repeat(payload_bytes) }).to_string();
        connection.execute_batch("BEGIN").unwrap();
        for seq in 0..message_count {
            connection
                .execute(
                    "INSERT INTO session_message VALUES (?1, 'ses_long', 'user', ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        format!("msg_{seq}"),
                        seq as i64,
                        T0 + seq as i64,
                        T0 + seq as i64,
                        data.as_str()
                    ],
                )
                .unwrap();
        }
        connection.execute_batch("COMMIT").unwrap();
    }

    /// Counts the SQLite VM instructions used by one first-page `read_v2` call on the
    /// immutable no-WAL read-only connection, asserting the page rendered in full.
    fn first_page_instructions(path: &Path, session_id: &str, page_size: usize) -> usize {
        let untouched = UntouchedConnection::open(path).unwrap();
        assert!(
            untouched.snapshot_db_path().is_none(),
            "a no-WAL fixture must take the immutable read-only path"
        );
        untouched
            .with(|connection| {
                let steps = Arc::new(AtomicUsize::new(0));
                let counter = Arc::clone(&steps);
                connection
                    .progress_handler(
                        1,
                        Some(move || {
                            counter.fetch_add(1, Ordering::Relaxed);
                            false
                        }),
                    )
                    .unwrap();
                let (entries, has_more, next_offset, _) =
                    super::read_v2(connection, session_id, path, 0, page_size)?;
                assert_eq!(entries.len(), page_size);
                assert!(has_more);
                assert_eq!(next_offset, Some(page_size));
                Ok(steps.load(Ordering::Relaxed))
            })
            .unwrap()
    }

    /// Counts the SQLite VM instructions used by only `v2_generation` on the immutable
    /// no-WAL read-only connection.
    fn generation_instructions(path: &Path, session_id: &str) -> usize {
        let untouched = UntouchedConnection::open(path).unwrap();
        assert!(
            untouched.snapshot_db_path().is_none(),
            "a no-WAL fixture must take the immutable read-only path"
        );
        untouched
            .with(|connection| {
                let steps = Arc::new(AtomicUsize::new(0));
                let counter = Arc::clone(&steps);
                connection
                    .progress_handler(
                        1,
                        Some(move || {
                            counter.fetch_add(1, Ordering::Relaxed);
                            false
                        }),
                    )
                    .unwrap();
                let generation = super::v2_generation(connection, session_id)
                    .map_err(super::sqlite_error(path))?;
                assert!(generation.starts_with("opencode:v2:"));
                Ok(steps.load(Ordering::Relaxed))
            })
            .unwrap()
    }

    /// `EXPLAIN` on the production token statement must never read `session_message.data`.
    /// Re-adding `SUM(LENGTH(data))` (or any other expression over the JSON body) adds a
    /// `Column` opcode on the `data` ordinal, so this test fails where the VM-instruction
    /// budget alone stayed flat. Column names are not carried in `EXPLAIN` output unless SQLite
    /// is built with column metadata, so the `session_message` table cursor is resolved by its
    /// root page and read columns are checked as ordinals from `PRAGMA table_info`.
    #[test]
    fn v2_generation_statement_never_reads_message_data() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let connection = Connection::open(&path).unwrap();
        let column_index = |name: &str| -> i64 {
            connection
                .query_row(
                    "SELECT cid FROM pragma_table_info('session_message') WHERE name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let data_column = column_index("data");
        let updated_column = column_index("time_updated");
        let message_root: i64 = connection
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE type = 'table' AND name = 'session_message'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        let mut statement = connection
            .prepare(&format!("EXPLAIN {}", super::V2_GENERATION_SQL))
            .unwrap();
        let mut rows = statement.query(["ses_1"]).unwrap();
        let mut message_cursors = Vec::new();
        let mut reads = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let opcode: String = row.get(1).unwrap();
            let p1: i64 = row.get(2).unwrap();
            let p2: i64 = row.get(3).unwrap();
            match opcode.as_str() {
                "OpenRead" | "Reopen" if p2 == message_root => message_cursors.push(p1),
                "Column" if message_cursors.contains(&p1) => reads.push(p2),
                _ => {}
            }
        }
        assert!(
            !message_cursors.is_empty(),
            "token statement must open the session_message table cursor"
        );
        assert!(
            reads.contains(&updated_column),
            "token statement must read the narrow time_updated column: ordinals={reads:?}"
        );
        assert!(
            !reads.contains(&data_column),
            "token statement must not read session_message.data: ordinals={reads:?}, data is {data_column}"
        );
    }

    /// A long no-WAL session opened read-only keeps the token's VM work linear in
    /// conversation row count and leaves the page query tied to the page width. The token
    /// statement never reads message bodies (locked by the `EXPLAIN` test above), so its work
    /// cannot be driven by body content; subtracting it leaves the first-page query itself,
    /// which must not grow with the session length and must grow with the page width.
    #[test]
    fn long_v2_token_cost_scales_with_rows_and_first_page_scales_with_page_width() {
        let root = tempfile::tempdir().unwrap();
        let short_path = root.path().join("short.db");
        let long_path = root.path().join("long.db");
        v2_long_database(&short_path, 64, 4096);
        v2_long_database(&long_path, 512, 4096);
        for path in [&short_path, &long_path] {
            assert!(
                !path.with_extension("db-wal").exists(),
                "fixture must stay without a WAL sidecar"
            );
        }

        // The token aggregate still visits every conversation row, so it grows with row count
        // (8x rows here) within a linear budget.
        let short_token = generation_instructions(&short_path, "ses_long");
        let long_token = generation_instructions(&long_path, "ses_long");
        assert!(
            long_token > short_token,
            "token aggregate must still visit the wider row set: short={short_token}, long={long_token}"
        );
        assert!(
            long_token <= short_token * 10,
            "token aggregate must stay linear in row count: short={short_token}, long={long_token}"
        );

        // Subtracting the token leaves the page query itself, which must not grow with the
        // session length (only with the page width and its lookahead row).
        let short_two = first_page_instructions(&short_path, "ses_long", 2) - short_token;
        let long_two = first_page_instructions(&long_path, "ses_long", 2) - long_token;
        let short_twenty = first_page_instructions(&short_path, "ses_long", 20) - short_token;
        let long_twenty = first_page_instructions(&long_path, "ses_long", 20) - long_token;
        assert!(
            long_two <= short_two + 128,
            "first-page read must not grow with session length: short={short_two}, long={long_two}"
        );
        assert!(
            long_twenty <= short_twenty + 128,
            "wide first-page read must not grow with session length: short={short_twenty}, long={long_twenty}"
        );
        assert!(
            long_twenty > long_two,
            "page width must drive the page query: two={long_two}, twenty={long_twenty}"
        );
    }

    /// Extracting the model id from a 2.x model object tolerates null and malformed JSON.
    #[test]
    fn extracts_model_id_from_object() {
        assert_eq!(
            model_id(r#"{"id":"glm-5.3","providerID":"blue"}"#).as_deref(),
            Some("glm-5.3")
        );
        assert_eq!(model_id(r#"{"providerID":"blue"}"#), None);
        assert_eq!(model_id("not json"), None);
    }

    /// The prompt is the first line the user typed: agent-injected context blocks wrapped in
    /// XML-like tags are skipped, and a message that is only injected context yields `None`.
    ///
    /// Shapes taken from a real 2.x store, where the first user message routinely begins with a
    /// multi-kilobyte `<available_skills>` block.
    #[test]
    fn picks_the_user_typed_prompt_line() {
        let injected_then_prompt = "<available_skills>\nAvailable skills are listed below.\nWhen a task matches a skill, use it.\n</available_skills>\n\n扫描当前目录下面的文件数";
        assert_eq!(
            user_prompt_line(injected_then_prompt).as_deref(),
            Some("扫描当前目录下面的文件数")
        );
        let two_blocks = "<workspace_root>\n你的工作区根目录是：D:/ora-project\n</workspace_root>\n<current_workflow_step>\nrun node 3\n</current_workflow_step>\n\nDo the audit";
        assert_eq!(
            user_prompt_line(two_blocks).as_deref(),
            Some("Do the audit")
        );
        let only_injected = "<available_skills>\nstuff\n</available_skills>\n";
        assert_eq!(user_prompt_line(only_injected), None);
        assert_eq!(user_prompt_line("   \n\n"), None);
        assert_eq!(
            user_prompt_line("plain first line\nsecond").as_deref(),
            Some("plain first line")
        );
        // Prompts are capped at 200 characters.
        let long = "x".repeat(500);
        assert_eq!(
            user_prompt_line(&long).map(|p| p.chars().count()),
            Some(200)
        );
    }

    /// A long first user message is read whole by `json_extract`; nothing is truncated before
    /// parsing, so a multi-kilobyte injected block does not turn into a broken-JSON `None`.
    #[test]
    fn reads_prompt_from_a_long_first_message() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                    title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                    tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                    tokens_cache_write INTEGER, cost REAL, model TEXT);
                 CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                    seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);
                 INSERT INTO session_v2 VALUES ('ses_big', NULL, '/p', NULL, {T0}, {T0}, 0,0,0,0,0, NULL, NULL);"
            ))
            .unwrap();
        // Far larger than any byte-prefix truncation, and still valid JSON as a whole.
        let injected_block = format!(
            "<available_skills>\n{}\n</available_skills>\n\nreal question here",
            "skill line ".repeat(400)
        );
        let data = serde_json::json!({ "text": injected_block }).to_string();
        connection
            .execute(
                "INSERT INTO session_message VALUES ('m1', 'ses_big', 'user', 0, ?1, ?1, ?2)",
                rusqlite::params![T0, data],
            )
            .unwrap();
        let sessions = list_sessions(&path).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].first_prompt.as_deref(),
            Some("real question here")
        );
    }
    #[test]
    fn reads_v1_layout() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v1_database(&path);
        let sessions = list_sessions(&path).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title.as_deref(), Some("Old layout"));
        assert_eq!(sessions[0].usage, NativeUsage::default());
        let read = read_transcript(&path, "ses_old", 0, 50).unwrap();
        assert_eq!(read.transcript.entries.len(), 1);
        assert_eq!(read.transcript.entries[0].role, "assistant");
        // text + the completed call's `ToolUse` and `ToolResult`
        assert_eq!(read.transcript.entries[0].parts.len(), 3);
        assert!(!read.has_more);
    }

    /// The 1.x generation token is non-empty, stable across pages and repeat reads of one
    /// session, and changes when the session gains a new message.
    #[test]
    fn v1_transcript_generation_is_stable_and_tracks_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v1_database(&path);
        let second = T0 + 10_000;
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO message VALUES ('m2', 'ses_old', {second},
                    '{{\"role\":\"user\",\"time\":{{\"created\":{second}}}}}');
                 INSERT INTO part VALUES ('p3', 'm2', {second},
                    '{{\"type\":\"text\",\"text\":\"second message\"}}');"
            ))
            .unwrap();

        let page1 = read_transcript(&path, "ses_old", 0, 1).unwrap();
        let page2 = read_transcript(&path, "ses_old", 1, 1).unwrap();
        assert!(page1.generation.starts_with("opencode:v1:"));
        assert_eq!(page1.generation, page2.generation);
        assert!(page1.has_more);
        assert_eq!(page1.next_offset, Some(1));
        assert_eq!(
            page1.generation,
            read_transcript(&path, "ses_old", 0, 50).unwrap().generation
        );

        let third = T0 + 20_000;
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO message VALUES ('m3', 'ses_old', {third},
                    '{{\"role\":\"assistant\",\"time\":{{\"created\":{third}}}}}');
                 INSERT INTO part VALUES ('p4', 'm3', {third},
                    '{{\"type\":\"text\",\"text\":\"third message\"}}');"
            ))
            .unwrap();
        let after_append = read_transcript(&path, "ses_old", 0, 50).unwrap();
        assert_ne!(page1.generation, after_append.generation);
        assert_eq!(after_append.transcript.entries.len(), 3);
    }

    /// Looking up one session queries only its row: the summary matches the listed one and an
    /// unknown id yields `None`. A child session is hidden from the list, and it is hidden from
    /// the lookup too, so an Ora-owned parent's child can never obtain a resume command by id.
    #[test]
    fn looks_up_one_session_by_id() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let listed = list_sessions(&path).unwrap().remove(0);
        let found = super::session_summary(&path, "ses_1")
            .unwrap()
            .expect("row");
        assert_eq!(found, listed);
        for id in ["ses_missing", "ses_child"] {
            assert!(
                super::session_summary(&path, id).unwrap().is_none(),
                "{id} must not be found"
            );
        }
    }

    /// A database with neither session table is an unknown layout: it reports
    /// `unsupported_layout` for listing, lookup and transcript reads, never an empty list
    /// (root ADR D3). A file that is not a SQLite database at all reports the same, because
    /// SQLite's `SQLITE_NOTADB` is mapped onto it rather than surfaced as a read failure.
    #[test]
    fn database_without_a_schema_is_unsupported_not_empty() {
        let root = tempfile::tempdir().unwrap();
        let zero_byte = root.path().join("empty.db");
        std::fs::write(&zero_byte, []).unwrap();
        assert!(matches!(
            list_sessions(&zero_byte),
            Err(SessionStoreError::UnsupportedLayout { .. })
        ));
        let no_tables = root.path().join("no-tables.db");
        Connection::open(&no_tables)
            .unwrap()
            .execute_batch("CREATE TABLE other (x)")
            .unwrap();
        let not_a_database = root.path().join("garbage.db");
        std::fs::write(&not_a_database, b"not a sqlite database ".repeat(64)).unwrap();
        for path in [&no_tables, &not_a_database] {
            for result in [
                list_sessions(path).map(|_| ()),
                super::session_summary(path, "ses_1").map(|_| ()),
                read_transcript(path, "ses_1", 0, 10).map(|_| ()),
            ] {
                assert!(
                    matches!(result, Err(SessionStoreError::UnsupportedLayout { .. })),
                    "{} must not read as empty",
                    path.display()
                );
            }
        }
    }

    /// A source that changes between the two snapshot copies is refused as inconsistent
    /// instead of serving a mixed-generation snapshot.
    #[test]
    fn snapshot_refuses_a_source_that_changes_mid_copy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);
        let wal = path.with_extension("db-wal");
        std::fs::write(&wal, [0u8; 32]).unwrap();
        let result =
            crate::sqlite::UntouchedConnection::open_snapshot_with_hook(&path, &wal, || {
                // Simulate an external write landing between the database and WAL copies.
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap();
                use std::io::Write;
                file.write_all(&[0u8; 64]).unwrap();
            });
        assert!(matches!(
            result,
            Err(SessionStoreError::SnapshotInconsistent { .. })
        ));
    }

    /// A live WAL holding a real uncheckpointed row is snapshotted rather than opened in place,
    /// so the uncheckpointed row is read while the original directory stays untouched (no `-shm`).
    #[test]
    fn snapshots_a_database_with_wal() {
        // Produce a real WAL-mode database + live WAL in a staging directory, then copy only the
        // DB and its `-wal` into the store directory so no `-shm` exists before reading.
        let staging = tempfile::tempdir().unwrap();
        let staged_db = staging.path().join("opencode.db");
        v2_database(&staged_db);
        let writer = Connection::open(&staged_db).unwrap();
        writer
            .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
            .unwrap();
        writer
            .execute_batch(&format!(
                "PRAGMA wal_checkpoint(TRUNCATE);
                 INSERT INTO session_v2 VALUES ('ses_wal_live', NULL, '/home/u/proj', 'Live WAL row',
                    {T0}, {T0}, 0, 0, 0, 0, 0, NULL, NULL);"
            ))
            .unwrap();

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        let wal = root.path().join("opencode.db-wal");
        std::fs::copy(&staged_db, &path).unwrap();
        std::fs::copy(staging.path().join("opencode.db-wal"), &wal).unwrap();
        drop(writer);

        let db_before = std::fs::read(&path).unwrap();
        let wal_before = std::fs::read(&wal).unwrap();
        let sessions = list_sessions(&path).unwrap();
        assert_eq!(sessions.len(), 3);
        assert!(
            sessions
                .iter()
                .any(|session| session.native_session_id == "ses_wal_live")
        );
        assert!(
            !path.with_extension("db-shm").exists(),
            "must not create -shm beside the store"
        );
        assert_eq!(std::fs::read(&path).unwrap(), db_before);
        assert_eq!(std::fs::read(&wal).unwrap(), wal_before);
    }

    /// A WAL sidecar is found by SQLite's own `<name>-wal` rule whatever the database is
    /// called. The sidecar holds a real uncheckpointed row: a zero-filled file would be ignored
    /// by SQLite and could not tell this rule from a missed sidecar, whereas here a missed WAL
    /// would list only the checkpointed sessions.
    #[test]
    fn finds_the_wal_beside_a_differently_named_database() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.sqlite");
        v2_database(&path);
        // The writer stays open: closing the last WAL-mode connection checkpoints and removes
        // the sidecar, which is exactly what the fixture needs to keep.
        let writer = Connection::open(&path).unwrap();
        writer
            .pragma_update(/*schema_name*/ None, "journal_mode", "WAL")
            .unwrap();
        writer
            .execute_batch(&format!(
                "PRAGMA wal_checkpoint(TRUNCATE);
                 INSERT INTO session_v2 VALUES ('ses_wal', NULL, '/home/u/proj', 'Only in WAL',
                    {T0}, {T0}, 0, 0, 0, 0, 0, NULL, NULL);"
            ))
            .unwrap();
        let wal = root.path().join("opencode.sqlite-wal");
        assert!(
            wal.metadata().is_ok_and(|meta| meta.len() > 0),
            "fixture must leave a live WAL"
        );
        let sessions = list_sessions(&path).unwrap();
        assert_eq!(sessions.len(), 3);
        assert!(
            sessions
                .iter()
                .any(|session| session.native_session_id == "ses_wal")
        );
    }

    /// The database path follows OPENCODE_DB, then XDG_DATA_HOME, then the user home.
    #[test]
    fn resolves_database_path_from_environment() {
        let path = |value: &str| Some(PathBuf::from(value).into_os_string());
        assert_eq!(
            database_path(&|name| (name == "OPENCODE_DB")
                .then(|| path("/data/custom.db"))
                .flatten()),
            Some(PathBuf::from("/data/custom.db"))
        );
        assert_eq!(
            database_path(&|name| (name == "XDG_DATA_HOME").then(|| path("/xdg")).flatten()),
            Some(PathBuf::from("/xdg/opencode/opencode.db"))
        );
        assert_eq!(
            database_path(&|name| (name == "USERPROFILE").then(|| path("/home/u")).flatten()),
            Some(PathBuf::from("/home/u/.local/share/opencode/opencode.db"))
        );
        assert_eq!(database_path(&|_| None), None);
    }

    /// Generation is stable across pages of one session, changes when that session gets a
    /// new message, and ignores writes to unrelated sessions in the same database.
    #[test]
    fn transcript_generation_tracks_only_target_session() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);

        let page1 = read_transcript(&path, "ses_1", 0, 1).unwrap();
        let page2 = read_transcript(&path, "ses_1", 1, 1).unwrap();
        assert_eq!(page1.generation, page2.generation);

        // Mutating another session leaves ses_1's generation untouched.
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO session_message VALUES ('msg_other', 'ses_untitled', 'user', 1, ?1, ?1, '{\"text\":\"other\"}')",
                [T0 + 20_000],
            )
            .unwrap();
        let after_other = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_eq!(page1.generation, after_other.generation);

        // Adding a message to ses_1 changes its generation.
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO session_message VALUES ('msg_3_s1', 'ses_1', 'user', 3, ?1, ?1, '{\"text\":\"follow up\"}')",
                [T0 + 30_000],
            )
            .unwrap();
        let after_self = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_ne!(page1.generation, after_self.generation);

        // Rewriting the newest message with a newer revision timestamp changes the generation
        // even though its seq is unchanged.
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE session_message SET time_updated = ?1 WHERE id = 'msg_3_s1'",
                [T0 + 40_000],
            )
            .unwrap();
        let after_edit = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_ne!(after_self.generation, after_edit.generation);

        // Updating only the session revision row also changes the generation.
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE session_v2 SET time_updated = ?1 WHERE id = 'ses_1'",
                [T0 + 50_000],
            )
            .unwrap();
        let after_session = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_ne!(after_edit.generation, after_session.generation);
    }

    /// Editing or deleting a message that is not the newest one must still change the
    /// generation, so a reader never stitches pages across a rewritten or shortened transcript.
    #[test]
    fn transcript_generation_tracks_middle_message_edits_and_deletes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("opencode.db");
        v2_database(&path);

        let before = read_transcript(&path, "ses_1", 0, 1).unwrap();

        // Rewrite a middle message's body and revision timestamp, newer than the newest row.
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE session_message
                 SET data = '{\"text\":\"why does login fail — edited\"}', time_updated = ?1
                 WHERE id = 'msg_1'",
                [T0 + 60_000],
            )
            .unwrap();
        let after_edit = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_ne!(before.generation, after_edit.generation);

        // Delete that middle message: the row count shrinks even though seq/max updated stay
        // inside the existing range.
        Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM session_message WHERE id = 'msg_1'", [])
            .unwrap();
        let after_delete = read_transcript(&path, "ses_1", 0, 1).unwrap();
        assert_ne!(after_edit.generation, after_delete.generation);
    }
}
