//! Read-only projections of agent-native session storage.
//!
//! Supported harnesses are discovered from the same filesystem paths and environment variables
//! each agent uses: Claude Code JSONL (`~/.claude/projects/`), OpenCode SQLite
//! (`$XDG_DATA_HOME/opencode/opencode.db`), and Pi Agent tree-structured JSONL
//! (`~/.pi/agent/sessions/`). Stores belong to the agent that wrote them: this crate never
//! creates, mutates, or locks those files.

mod claude;
mod codeagent;
mod json;
mod opencode;
mod pi;
mod sqlite;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Stable harness identifier for Claude Code.
pub const HARNESS_CLAUDE_CODE: &str = "claude_code";

/// Stable harness identifier for OpenCode.
pub const HARNESS_OPENCODE: &str = "opencode";

/// Stable harness identifier for Pi Agent.
pub const HARNESS_PI: &str = "pi";

/// Stable harness identifier for CodeAgentCLI (`$CODEAGENT3_CONFIG_DIR` / `~/.cac`).
pub const HARNESS_CODEAGENTCLI: &str = "codeagentcli";

/// Static metadata for one supported agent harness so higher layers stay data-driven.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HarnessDescriptor {
    /// Stable wire identifier (for example `"claude_code"`, `"opencode"`, `"pi"`, `"codeagentcli"`).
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
        HARNESS_CODEAGENTCLI => Some(format!("cac --resume {native_session_id}")),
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
}

/// Distinguishes Ora-started sessions from sessions the user ran in a plain terminal.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrigin {
    /// The session ran inside an Ora-managed worktree or installation.
    Ora,
    /// The session was started outside Ora, typically from a terminal.
    External,
}

impl SessionOrigin {
    /// Stable wire token for the session origin.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ora => "ora",
            Self::External => "external",
        }
    }
}

/// Infers whether a session originated from an Ora worktree based on its working directory.
pub(crate) fn infer_origin(cwd: &str) -> SessionOrigin {
    let normalized = cwd.replace('\\', "/");
    if normalized.contains("/.ora/worktrees/") {
        SessionOrigin::Ora
    } else {
        SessionOrigin::External
    }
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
    pub origin: SessionOrigin,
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
}

/// A transcript page plus paging state for callers that read large sessions in chunks.
#[derive(Clone, Debug)]
pub struct TranscriptRead {
    /// The transcript view to hand to callers.
    pub transcript: NativeTranscript,
    /// True when more entries exist past this page.
    pub has_more: bool,
    /// Index of the first entry that was not returned, used as the next `offset_entries`.
    pub next_offset: Option<usize>,
}

/// Reads agent-native session storage without ever writing to it.
pub trait NativeSessionStore: Send + Sync {
    /// Returns the stable harness identifier this reader handles.
    fn harness_id(&self) -> &'static str;

    /// Lists session summaries, reading only what is needed for list columns.
    fn list_sessions(&self) -> Result<Vec<NativeSessionSummary>>;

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
    fn list_sessions(&self) -> Result<Vec<NativeSessionSummary>> {
        match self {
            Self::Claude { root } => claude::list_sessions(root),
            Self::OpenCode { database } => opencode::list_sessions(database),
            Self::Pi { root } => pi::list_sessions(root),
            Self::CodeAgentCli { root } => codeagent::list_sessions(root),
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

    /// All four agents are resolved from the same environment lookup when their files exist.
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
                HARNESS_CODEAGENTCLI
            ]
        );
        assert_eq!(stores[0].list_sessions().unwrap(), Vec::new());
        assert_eq!(stores[2].list_sessions().unwrap(), Vec::new());
        assert_eq!(stores[3].list_sessions().unwrap(), Vec::new());
    }
}
