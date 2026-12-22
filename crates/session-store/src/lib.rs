//! Read-only projections of agent-native session storage.
//!
//! Supported harnesses are discovered from the same filesystem paths and environment variables
//! each agent uses: Claude Code JSONL (`~/.claude/projects/`), OpenCode SQLite
//! (`$XDG_DATA_HOME/opencode/opencode.db`), Pi Agent tree-structured JSONL
//! (`~/.pi/agent/sessions/`), and CodeAgentCLI JSONL (`$CODEAGENT3_CONFIG_DIR` / `~/.cac`
//! `projects/`). Stores belong to the agent that wrote them: this crate never
//! creates, mutates, or locks those files.

mod cache_clock;
mod claude;
mod codeagent;
mod flight;
mod fs_util;
mod json;
mod opencode;
mod pi;
mod reader;
mod snapshot;
mod sqlite;
mod timestamp;
mod transcript_budget;
mod transcript_cache;
mod transcript_page;

pub use cache_clock::{NativeSessionClock, SystemCacheClock};
pub use reader::{NativeSessionReader, NativeSessionReaderConfig};
pub use snapshot::{SnapshotCachePolicy, default_snapshot_root};
pub use timestamp::cmp_optional_timestamp;
pub use transcript_budget::TranscriptLimits;
pub use transcript_cache::TranscriptCachePolicy;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Stable harness identifier for Claude Code.
pub const HARNESS_CLAUDE_CODE: &str = "claude_code";

/// Stable harness identifier for OpenCode.
pub const HARNESS_OPENCODE: &str = "opencode";

/// Stable harness identifier for Pi Agent.
pub const HARNESS_PI: &str = "pi";

/// Stable harness identifier for CodeAgentCLI (`$CODEAGENT3_CONFIG_DIR` / `~/.cac`).
pub const HARNESS_CODEAGENTCLI: &str = "codeagentcli";

/// Hard cap on list rows returned per harness, newest activity first (root ADR D6).
pub const MAX_LIST_SESSIONS: usize = 2000;

/// Hard cap on bytes read from one JSONL file for a transcript: the tail window (root ADR D6).
pub const MAX_TRANSCRIPT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Hard cap on bytes read by one multi-file JSONL transcript request (follow-up ADR D1).
pub const MAX_TRANSCRIPT_SESSION_BYTES: u64 = 128 * 1024 * 1024;

/// Hard cap on the summed source-byte charge retained in the transcript cache (follow-up D2).
pub const MAX_TRANSCRIPT_CACHE_BYTES: u64 = 128 * 1024 * 1024;

/// Idle expiry of a transcript-cache entry since its last hit or write (follow-up D2).
pub const TRANSCRIPT_CACHE_IDLE_TTL: Duration = Duration::from_secs(30);

/// Absolute expiry of a transcript-cache entry since it was written; hits never extend it.
pub const TRANSCRIPT_CACHE_ABSOLUTE_TTL: Duration = Duration::from_secs(120);

/// Hard cap on the combined main-database + WAL size copied into a private snapshot (root ADR D6).
pub const MAX_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;

/// Directory name of the Ora-owned snapshot subtree under the user's cache directory.
pub const SNAPSHOT_ROOT_DIRECTORY_NAME: &str = "native-session-snapshots";

/// Maximum number of cached OpenCode snapshots (follow-up D3).
pub const SNAPSHOT_CACHE_MAX_ENTRIES: usize = 4;

/// Idle expiry of a cached OpenCode snapshot since its last reuse (follow-up D3).
pub const SNAPSHOT_CACHE_IDLE_TTL: Duration = Duration::from_secs(15);

/// Absolute expiry of a cached OpenCode snapshot since its copy; hits never extend it.
pub const SNAPSHOT_CACHE_ABSOLUTE_TTL: Duration = Duration::from_secs(60);

/// Active sweep period for transcript-cache and snapshot-cache expiry (both ADRs specify 5 s).
pub const NATIVE_SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// Hard cap on list-metadata scanning of one JSONL session file: a head and a tail window of
/// [`MAX_LIST_SCAN_WINDOW_BYTES`] each (root ADR D6). Identity columns come from the head,
/// last activity from the tail; counts and usage spanning the unread middle are lower bounds.
pub const MAX_LIST_SCAN_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Size of each head/tail window used when a session file exceeds [`MAX_LIST_SCAN_FILE_BYTES`].
pub const MAX_LIST_SCAN_WINDOW_BYTES: u64 = 4 * 1024 * 1024;

/// Hard cap on total bytes scanned by one harness list query; files are scanned newest-mtime
/// first and the remainder is dropped with the descriptor's `truncated` flag (root ADR D6).
pub const MAX_LIST_SCAN_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

/// Static metadata for one supported agent harness so higher layers stay data-driven.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HarnessDescriptor {
    /// Stable wire identifier (for example `"claude_code"`, `"opencode"`, `"pi"`).
    pub id: &'static str,
    /// Human-readable product name shown in filters and badges.
    pub display_name: &'static str,
}

/// Every harness this build knows how to discover and read, in default display order.
const KNOWN_HARNESSES: &[HarnessDescriptor] = &[
    HarnessDescriptor {
        id: HARNESS_CLAUDE_CODE,
        display_name: "Claude Code",
    },
    HarnessDescriptor {
        id: HARNESS_OPENCODE,
        display_name: "OpenCode",
    },
    HarnessDescriptor {
        id: HARNESS_PI,
        display_name: "Pi Agent",
    },
    HarnessDescriptor {
        id: HARNESS_CODEAGENTCLI,
        display_name: "CodeAgentCLI",
    },
];

/// Boundary-test seam: Claude list scan with an explicit total byte budget. Production
/// callers go through [`NativeStore::list_sessions`], which applies [`MAX_LIST_SCAN_TOTAL_BYTES`].
pub use claude::list_sessions_with_budget as claude_list_sessions_with_budget;

/// Boundary-test seam: Pi list scan with an explicit total byte budget. Production
/// callers go through [`NativeStore::list_sessions`], which applies [`MAX_LIST_SCAN_TOTAL_BYTES`].
pub use pi::list_sessions_with_budget as pi_list_sessions_with_budget;

/// Boundary-test seam: CodeAgentCLI list scan with an explicit total byte budget. Production
/// callers go through [`NativeStore::list_sessions`], which applies [`MAX_LIST_SCAN_TOTAL_BYTES`].
pub use codeagent::list_sessions_with_budget as codeagent_list_sessions_with_budget;

/// Returns metadata for every harness supported by this crate.
pub fn known_harnesses() -> &'static [HarnessDescriptor] {
    KNOWN_HARNESSES
}

/// Returns the CLI invocation fragment that resumes `native_session_id` in `harness_id`,
/// or `None` when `harness_id` is not a known harness.
pub fn resume_cli_command(harness_id: &str, native_session_id: &str) -> Option<String> {
    match harness_id {
        HARNESS_CLAUDE_CODE => Some(format!("claude --resume {native_session_id}")),
        HARNESS_OPENCODE => Some(format!("opencode --session {native_session_id}")),
        HARNESS_PI => Some(format!("pi --session {native_session_id}")),
        HARNESS_CODEAGENTCLI => Some(format!("codeagent --sessions {native_session_id}")),
        _ => None,
    }
}

/// Internal shorthand for results produced by native store readers.
type Result<T> = std::result::Result<T, SessionStoreError>;

/// Error returned when a native store cannot be read; all variants are read-only failures.
#[derive(Debug, thiserror::Error)]
pub enum SessionStoreError {
    /// The on-disk layout does not match any layout this crate understands.
    #[error("unsupported native session store layout at {path:?}")]
    UnsupportedLayout { path: PathBuf },
    /// The requested session id is not present in this store (it may have been removed).
    #[error("native session not found at {path:?}")]
    SessionNotFound { path: PathBuf },
    /// A JSONL line or SQLite row could not be parsed; the rest of the store stays usable.
    #[error("failed to parse a record in {path:?}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    /// The filesystem returned an I/O failure.
    #[error("failed to read {path:?}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// SQLite could not open or query the native database.
    #[error("failed to query the native database {path:?}")]
    Sqlite {
        path: PathBuf,
        #[source]
        source: rusqlite::Error,
    },
    /// The store exceeds a declared hard limit and is not read at all (root ADR D6).
    #[error("native session store at {path:?} exceeds the {limit_bytes}-byte read limit")]
    StoreTooLarge { path: PathBuf, limit_bytes: u64 },
    /// The source changed while the snapshot copies were taken; the mixed-generation copy
    /// is discarded rather than served (read_failed, retryable on the next query).
    #[error("native session store at {path:?} changed during the snapshot copy")]
    SnapshotInconsistent { path: PathBuf },
}

/// Picks the first human-typed line from a user message, skipping agent-injected XML context
/// blocks such as `<available_skills>…</available_skills>` or `<system-reminder>…</system-reminder>`.
pub(crate) fn user_prompt_line(text: &str) -> Option<String> {
    let mut inside_block = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('<')
            && !trimmed.starts_with("</")
            && trimmed.ends_with('>')
            && !trimmed.contains("</")
        {
            inside_block = true;
            continue;
        }
        if trimmed.starts_with("</") {
            inside_block = false;
            continue;
        }
        if inside_block || trimmed.is_empty() {
            continue;
        }
        return Some(trimmed.chars().take(200).collect());
    }
    None
}

/// Token and cost counters that agents persist natively.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// Top-level facts shown in a session list, derived without reading the whole transcript.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionSummary {
    /// Stable harness identifier (e.g. `"claude_code"`, `"opencode"`, `"pi"`).
    pub harness: String,
    pub native_session_id: String,
    pub cwd: String,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub model: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub usage: NativeUsage,
    pub subagent_count: usize,
    /// Number of user/assistant conversation messages observed in the session.
    pub message_count: usize,
    /// Number of branches in tree-structured stores (1 for linear transcripts).
    pub branch_count: usize,
    /// Source file or database the summary was derived from.
    pub source_path: String,
    /// True when the file exceeded the list-scan budget and only head/tail windows were read:
    /// `message_count`, `usage` and `branch_count` are lower bounds, shown as "at least".
    pub stats_truncated: bool,
}

/// A single part of a transcript entry; the kind decides how the UI renders it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NativePart {
    /// Plain or markdown message text.
    Text { text: String },
    /// Assistant reasoning, shown collapsed by default.
    Thinking { text: String },
    /// A tool invocation with its raw input.
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// The result of a tool invocation, paired by tool id.
    ToolResult {
        tool_use_id: String,
        text: String,
        is_error: bool,
    },
    /// Base64-encoded inline image attachment.
    #[serde(rename_all = "camelCase")]
    Image { mime_type: String, data: String },
}

/// One entry in the transcript timeline.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTranscriptEntry {
    pub role: String,
    pub timestamp: Option<String>,
    pub model: Option<String>,
    pub parts: Vec<NativePart>,
    /// Set when a subagent wrote this entry; the id groups entries per subagent.
    pub subagent_of: Option<String>,
    /// Display label for the subagent block: its `.meta.json` description when readable,
    /// otherwise the stable file stem. Grouping always uses `subagent_of`, never this label,
    /// because two subagents may share the same description.
    pub subagent_label: Option<String>,
}

/// A transcript page: entries in order plus the usage accumulated over the whole session.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTranscript {
    pub harness: String,
    pub native_session_id: String,
    pub entries: Vec<NativeTranscriptEntry>,
    pub usage: NativeUsage,
    /// Number of source records that carried no displayable conversation content.
    pub skipped_entries: usize,
    /// True when a source file exceeded the byte limit and only its tail window was read;
    /// earlier entries are not available (root ADR D6).
    pub truncated: bool,
}

/// One fully parsed transcript before paging: entries in order plus the usage accumulated over
/// the whole session and whether any source file exceeded its own byte cap.
pub(crate) struct ParsedTranscript {
    pub(crate) entries: Vec<NativeTranscriptEntry>,
    pub(crate) usage: NativeUsage,
    pub(crate) skipped_entries: usize,
    pub(crate) truncated: bool,
}

/// A transcript page plus paging state for callers that read large sessions in chunks.
#[derive(Clone, Debug)]
pub struct TranscriptRead {
    /// The transcript view to hand to callers.
    pub transcript: NativeTranscript,
    /// True when more entries exist past this page.
    pub has_more: bool,
    /// Pass-back offset for the next page: the number of source records already consumed,
    /// which is entries for JSONL stores and conversation rows for OpenCode (a row that
    /// renders nothing still advances it). `None` on the last page.
    pub next_offset: Option<usize>,
    /// Opaque fingerprint of the session's underlying store state for this read; callers
    /// paging through a transcript compare it across pages to detect concurrent writes.
    pub generation: String,
}

/// Why a harness's session list dropped older sessions (root ADR D6).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListTruncationReason {
    /// The harness held more sessions than [`MAX_LIST_SESSIONS`].
    SessionCap,
    /// The list scan exhausted [`MAX_LIST_SCAN_TOTAL_BYTES`] before reading every file.
    ScanBudget,
}

/// A session list page plus the truncation state declared by root ADR D6.
#[derive(Clone, Debug)]
pub struct SessionListRead {
    /// Session summaries, newest activity first, at most [`MAX_LIST_SESSIONS`] rows.
    pub sessions: Vec<NativeSessionSummary>,
    /// True when older sessions were dropped to stay within the list cap or scan budget.
    pub truncated: bool,
    /// Why older sessions were dropped when `truncated` is true.
    pub truncation_reason: Option<ListTruncationReason>,
}

/// Orders files by modification time, newest first, so a scan budget keeps the freshest files.
pub(crate) fn sort_by_mtime_desc(files: &mut [PathBuf]) {
    files.sort_by(|left, right| {
        let modified = |path: &Path| {
            std::fs::symlink_metadata(path)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        };
        modified(right).cmp(&modified(left))
    });
}

/// Sorts summaries newest-first and applies the per-harness list cap (root ADR D6).
pub(crate) fn cap_list(mut sessions: Vec<NativeSessionSummary>) -> SessionListRead {
    sessions.sort_by(|left, right| {
        cmp_optional_timestamp(right.updated_at.as_deref(), left.updated_at.as_deref())
    });
    let truncated = sessions.len() > MAX_LIST_SESSIONS;
    sessions.truncate(MAX_LIST_SESSIONS);
    SessionListRead {
        sessions,
        truncated,
        truncation_reason: truncated.then_some(ListTruncationReason::SessionCap),
    }
}

/// Reads agent-native session storage without ever writing to it.
pub trait NativeSessionStore: Send + Sync {
    /// Returns the stable harness identifier this reader handles.
    fn harness_id(&self) -> &'static str;

    /// Lists session summaries, reading only what is needed for list columns.
    fn list_sessions(&self) -> Result<SessionListRead>;

    /// Returns the summary of the session `native_session_id` names, or `None` when the store
    /// has no such session. Reads only that session's own record, never the whole store, so a
    /// single lookup stays cheap however many sessions the agent keeps.
    fn session_summary(&self, native_session_id: &str) -> Result<Option<NativeSessionSummary>>;

    /// Reads the transcript of one session, starting after `offset_entries` entries.
    fn read_transcript(
        &self,
        native_session_id: &str,
        offset_entries: usize,
        max_entries: usize,
    ) -> Result<TranscriptRead>;
}

/// Every native store this machine has, as a read-only reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeStore {
    /// Claude Code JSONL sessions under the projects directory.
    Claude { root: PathBuf },
    /// OpenCode SQLite sessions in one database.
    OpenCode { database: PathBuf },
    /// Pi Agent JSONL sessions under the sessions directory.
    Pi { root: PathBuf },
    /// CodeAgentCLI JSONL sessions under `<CODEAGENT3_CONFIG_DIR | ~/.cac>/projects`.
    CodeAgentCli { root: PathBuf },
}

impl NativeStore {
    /// Returns the stable harness id of the agent whose sessions this store holds.
    pub fn harness_id(&self) -> &'static str {
        match self {
            Self::Claude { .. } => HARNESS_CLAUDE_CODE,
            Self::OpenCode { .. } => HARNESS_OPENCODE,
            Self::Pi { .. } => HARNESS_PI,
            Self::CodeAgentCli { .. } => HARNESS_CODEAGENTCLI,
        }
    }

    /// Returns the harness id this store reads and the path it reads from, for display.
    pub fn location(&self) -> (&'static str, &Path) {
        match self {
            Self::Claude { root } => (HARNESS_CLAUDE_CODE, root),
            Self::OpenCode { database } => (HARNESS_OPENCODE, database),
            Self::Pi { root } => (HARNESS_PI, root),
            Self::CodeAgentCli { root } => (HARNESS_CODEAGENTCLI, root),
        }
    }
}

impl NativeSessionStore for NativeStore {
    /// Returns the stable harness identifier this reader handles.
    fn harness_id(&self) -> &'static str {
        NativeStore::harness_id(self)
    }

    /// Lists session summaries, reading only what is needed for list columns.
    fn list_sessions(&self) -> Result<SessionListRead> {
        let read = match self {
            Self::Claude { root } => claude::list_sessions(root)?,
            Self::OpenCode { database } => {
                opencode::list_sessions(database).map(|sessions| SessionListRead {
                    sessions,
                    truncated: false,
                    truncation_reason: None,
                })?
            }
            Self::Pi { root } => pi::list_sessions(root)?,
            Self::CodeAgentCli { root } => codeagent::list_sessions(root)?,
        };
        let capped = cap_list(read.sessions);
        let truncation_reason = read.truncation_reason.or(capped.truncation_reason);
        Ok(SessionListRead {
            sessions: capped.sessions,
            truncated: truncation_reason.is_some(),
            truncation_reason,
        })
    }

    /// Returns the summary of the session `native_session_id` names, or `None` when the store
    /// has no such session.
    fn session_summary(&self, native_session_id: &str) -> Result<Option<NativeSessionSummary>> {
        match self {
            Self::Claude { root } => claude::session_summary(root, native_session_id),
            Self::OpenCode { database } => opencode::session_summary(database, native_session_id),
            Self::Pi { root } => pi::session_summary(root, native_session_id),
            Self::CodeAgentCli { root } => codeagent::session_summary(root, native_session_id),
        }
    }

    /// Reads the transcript of one session, starting after `offset_entries` entries.
    fn read_transcript(
        &self,
        native_session_id: &str,
        offset_entries: usize,
        max_entries: usize,
    ) -> Result<TranscriptRead> {
        match self {
            Self::Claude { root } => {
                claude::read_transcript(root, native_session_id, offset_entries, max_entries)
            }
            Self::OpenCode { database } => {
                opencode::read_transcript(database, native_session_id, offset_entries, max_entries)
            }
            Self::Pi { root } => {
                pi::read_transcript(root, native_session_id, offset_entries, max_entries)
            }
            Self::CodeAgentCli { root } => {
                codeagent::read_transcript(root, native_session_id, offset_entries, max_entries)
            }
        }
    }
}

/// Resolves where each agent keeps sessions on this machine, honouring the same environment
/// variables the agents themselves read. `lookup` reads a variable so callers can inject an
/// environment in tests instead of mutating the process environment.
pub fn resolve_stores(lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Vec<NativeStore> {
    let mut stores = Vec::new();
    if let Some(config_dir) = claude::config_dir(lookup) {
        let root = config_dir.join("projects");
        if root.is_dir() {
            stores.push(NativeStore::Claude { root });
        }
    }
    if let Some(database) = opencode::database_path(lookup)
        && database.is_file()
    {
        stores.push(NativeStore::OpenCode { database });
    }
    if let Some(root) = pi::sessions_dir(lookup)
        && root.is_dir()
    {
        stores.push(NativeStore::Pi { root });
    }
    if let Some(config_dir) = codeagent::config_dir(lookup) {
        let root = config_dir.join("projects");
        if root.is_dir() {
            stores.push(NativeStore::CodeAgentCli { root });
        }
    }
    stores
}

/// Reads environment variables from the live process, for production callers.
pub fn process_env_lookup(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

#[cfg(test)]
mod tests {
    use super::{
        HARNESS_CLAUDE_CODE, HARNESS_CODEAGENTCLI, HARNESS_OPENCODE, HARNESS_PI,
        NativeSessionStore, NativeStore, resolve_stores,
    };
    use pretty_assertions::assert_eq;

    /// Reads no variables: an agent that has never run here yields no stores.
    #[test]
    fn missing_agent_files_resolve_to_no_stores() {
        assert_eq!(resolve_stores(&|_| None), Vec::new());
    }

    /// All four supported agents are resolved from the same environment lookup when their
    /// files exist.
    #[test]
    fn resolves_all_known_agents_from_the_lookup() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("claude").join("projects")).unwrap();
        std::fs::create_dir_all(root.path().join("data").join("opencode")).unwrap();
        std::fs::create_dir_all(root.path().join("pi-sessions")).unwrap();
        std::fs::create_dir_all(root.path().join("cac").join("projects")).unwrap();
        std::fs::write(
            root.path()
                .join("data")
                .join("opencode")
                .join("opencode.db"),
            [],
        )
        .unwrap();
        let values = [
            ("CLAUDE_CONFIG_DIR", root.path().join("claude")),
            ("XDG_DATA_HOME", root.path().join("data")),
            (
                "PI_CODING_AGENT_SESSION_DIR",
                root.path().join("pi-sessions"),
            ),
            ("CODEAGENT3_CONFIG_DIR", root.path().join("cac")),
        ];
        let stores = resolve_stores(&|name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_os_str().to_os_string())
        });
        assert_eq!(
            stores
                .iter()
                .map(NativeStore::harness_id)
                .collect::<Vec<_>>(),
            vec![
                HARNESS_CLAUDE_CODE,
                HARNESS_OPENCODE,
                HARNESS_PI,
                HARNESS_CODEAGENTCLI,
            ]
        );
        assert_eq!(stores[0].list_sessions().unwrap().sessions, Vec::new());
        assert_eq!(stores[2].list_sessions().unwrap().sessions, Vec::new());
        assert_eq!(stores[3].list_sessions().unwrap().sessions, Vec::new());
    }

    /// CodeAgentCLI is discovered only when the projects directory exists: the config variable
    /// alone, without `projects/`, registers no store (A1 negative path).
    #[test]
    fn codeagent_store_requires_the_projects_directory() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("cac")).unwrap();
        let stores = resolve_stores(&|name| {
            (name == "CODEAGENT3_CONFIG_DIR").then(|| root.path().join("cac").into_os_string())
        });
        assert_eq!(stores, Vec::new());
    }

    /// Exceeding the per-harness row cap reports `SessionCap` truncation.
    #[test]
    fn cap_list_marks_session_cap_truncation() {
        let make = |index: usize| crate::NativeSessionSummary {
            harness: HARNESS_CLAUDE_CODE.to_owned(),
            native_session_id: format!("s-{index}"),
            cwd: "/repo".to_owned(),
            title: None,
            first_prompt: None,
            model: None,
            created_at: None,
            updated_at: Some(format!(
                "2026-01-01T{:02}:{:02}:{:02}Z",
                index / 3600,
                (index / 60) % 60,
                index % 60
            )),
            usage: crate::NativeUsage::default(),
            subagent_count: 0,
            message_count: 1,
            branch_count: 1,
            source_path: "/repo/s.jsonl".to_owned(),
            stats_truncated: false,
        };

        let within = crate::cap_list((0..2).map(make).collect());
        assert!(!within.truncated);
        assert_eq!(within.truncation_reason, None);

        let over = crate::cap_list((0..=crate::MAX_LIST_SESSIONS).map(make).collect());
        assert!(over.truncated);
        assert_eq!(
            over.truncation_reason,
            Some(crate::ListTruncationReason::SessionCap)
        );
        assert_eq!(over.sessions.len(), crate::MAX_LIST_SESSIONS);
        // Valid chronological timestamps order the newest row first; the cap drops the oldest.
        assert_eq!(
            over.sessions[0].native_session_id,
            format!("s-{}", crate::MAX_LIST_SESSIONS)
        );
        assert_eq!(over.sessions.last().unwrap().native_session_id, "s-1");
    }
}
