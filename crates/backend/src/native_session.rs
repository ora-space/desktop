//! Read-only use cases over agent-native session stores.
//!
//! This module is the Desktop-side consumer of `ora-session-store`. It owns three things the
//! store crate deliberately does not: mapping store errors onto the public contract, merging
//! every discovered store into one list alongside dynamic harness descriptors, and rendering
//! the resume command for the user's shell. It never writes to an agent's files or runs CLIs.

use crate::error::{BackendError, ErrorClassification};
use ora_contracts::*;
use ora_session_store::{
    NativeSessionStore, TranscriptRead, known_harnesses, process_env_lookup, resolve_stores,
    resume_cli_command,
};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Arc;

/// Largest transcript page a client may request, so one call cannot read an unbounded file.
const MAX_PAGE_ENTRIES: usize = 500;

/// Default page size when the client asks for zero.
const DEFAULT_PAGE_ENTRIES: usize = 200;

/// Reads one environment variable; store discovery is routed through this seam.
type EnvLookup = dyn Fn(&str) -> Option<OsString> + Send + Sync;

/// Read-only use cases over agent-native session stores, reached through a narrow handle so the
/// Desktop adapter never touches store discovery or error mapping itself.
///
/// The handle holds only the environment lookup that store discovery reads, so it is cheap to
/// clone; the stores themselves are discovered per call (see [`NativeSessions::list`]).
#[derive(Clone)]
pub struct NativeSessions {
    lookup: Arc<EnvLookup>,
}

impl Default for NativeSessions {
    /// Builds the handle over the live process environment.
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for NativeSessions {
    /// Names the handle without printing the lookup closure it carries.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeSessions")
    }
}

impl NativeSessions {
    /// Builds the handle over the live process environment; it owns no resources beyond that.
    pub fn new() -> Self {
        Self::with_lookup(process_env_lookup)
    }

    /// Builds the handle over an injected environment lookup, so tests can point store discovery
    /// at fixture directories without mutating the process environment.
    pub fn with_lookup(lookup: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static) -> Self {
        Self {
            lookup: Arc::new(lookup),
        }
    }

    /// Lists sessions from every native store on this machine, newest activity first, together
    /// with dynamic harness descriptors carrying per-agent counts and availability status.
    ///
    /// Stores are discovered on each call rather than cached: an agent installed while Desktop
    /// is running should appear without a restart, and discovery is a few `stat` calls.
    pub async fn list(
        &self,
        request: ListNativeSessionsRequest,
    ) -> Result<ListNativeSessionsResponse, BackendError> {
        let _ = request;
        let lookup = Arc::clone(&self.lookup);
        tokio::task::spawn_blocking(move || {
            let stores = resolve_stores(&*lookup);
            let mut sessions = Vec::new();
            let mut outcomes: HashMap<&'static str, (usize, &'static str)> = HashMap::new();
            for store in &stores {
                match store.list_sessions() {
                    Ok(found) => {
                        let count = found.len();
                        sessions.extend(found.into_iter().map(summary_dto));
                        outcomes.insert(store.harness_id(), (count, "available"));
                    }
                    Err(error) => {
                        outcomes.insert(store.harness_id(), (0, unavailable_reason(&error)));
                    }
                }
            }
            sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
            let harnesses = known_harnesses()
                .iter()
                .map(|descriptor| {
                    let (session_count, status) = outcomes
                        .get(descriptor.id)
                        .copied()
                        .unwrap_or((0, "not_installed"));
                    NativeHarnessDescriptor {
                        id: descriptor.id.to_owned(),
                        display_name: descriptor.display_name.to_owned(),
                        session_count,
                        status: status.to_owned(),
                    }
                })
                .collect();
            ListNativeSessionsResponse {
                sessions,
                harnesses,
            }
        })
        .await
        .map_err(|error| BackendError::internal("native session listing worker failed", error))
    }

    /// Reads one page of a native transcript from the store that owns the session.
    pub async fn get_transcript(
        &self,
        request: GetNativeTranscriptRequest,
    ) -> Result<GetNativeTranscriptResponse, BackendError> {
        if request.max_entries > MAX_PAGE_ENTRIES {
            return Err(invalid_request(&format!(
                "at most {MAX_PAGE_ENTRIES} transcript entries per page, requested {}",
                request.max_entries
            )));
        }
        let max_entries = match request.max_entries {
            0 => DEFAULT_PAGE_ENTRIES,
            requested => requested,
        };
        let harness = request.harness;
        let native_session_id = request.native_session_id;
        let offset_entries = request.offset_entries;
        let lookup = Arc::clone(&self.lookup);
        tokio::task::spawn_blocking(move || {
            let stores = resolve_stores(&*lookup);
            let store = stores
                .iter()
                .find(|store| store.harness_id() == harness)
                .ok_or_else(|| missing_store(&harness))?;
            let read = store
                .read_transcript(&native_session_id, offset_entries, max_entries)
                .map_err(|error| {
                    BackendError::with_source(
                        error_classification(&error),
                        PublicError::InternalError(EmptyErrorParams {}),
                        "failed to read the native transcript",
                        error,
                    )
                })?;
            Ok(transcript_dto(read))
        })
        .await
        .map_err(|error| BackendError::internal("native transcript worker failed", error))?
    }

    /// Renders the command that resumes a native session in its own agent's CLI.
    ///
    /// Pure string assembly: it never runs the command and never touches the store. Each agent
    /// names its resume flag differently, and each shell quotes paths differently, so both are
    /// explicit here rather than inferred by the client.
    pub fn resume_command(
        &self,
        request: GetNativeResumeCommandRequest,
    ) -> Result<GetNativeResumeCommandResponse, BackendError> {
        resume_command(request)
    }
}

/// Renders the resume command; see [`NativeSessions::resume_command`].
fn resume_command(
    request: GetNativeResumeCommandRequest,
) -> Result<GetNativeResumeCommandResponse, BackendError> {
    if request.native_session_id.trim().is_empty() {
        return Err(invalid_request("a native session id is required to resume"));
    }
    if request.cwd.trim().is_empty() {
        return Err(invalid_request("a working directory is required to resume"));
    }
    // Session ids are opaque agent strings. Reject anything that could break out of the
    // quoting below rather than trusting the store to have produced a safe identifier.
    if !is_safe_token(&request.native_session_id) {
        return Err(invalid_request(
            "the native session id contains characters that cannot be placed in a shell command",
        ));
    }
    let Some(resume) = resume_cli_command(&request.harness, &request.native_session_id) else {
        return Err(invalid_request(&format!(
            "unsupported native session harness: {}",
            request.harness
        )));
    };
    // Both shells accept forward slashes on Windows, so one display form serves every platform.
    let cwd = request.cwd.replace('\\', "/");
    let command = match request.shell {
        NativeResumeShell::Posix => format!("cd {} && {resume}", posix_quote(&cwd)),
        NativeResumeShell::PowerShell => format!(
            "Set-Location -LiteralPath {}; {resume}",
            powershell_quote(&cwd)
        ),
    };
    Ok(GetNativeResumeCommandResponse { command })
}

/// Builds an invalid-request failure with the public contract's generic code.
fn invalid_request(context: &str) -> BackendError {
    BackendError::new(
        ErrorClassification::InvalidRequest,
        PublicError::InvalidRequest(EmptyErrorParams {}),
        context.to_owned(),
    )
}

/// Converts one store summary into the list-row contract.
fn summary_dto(summary: ora_session_store::NativeSessionSummary) -> NativeSessionSummary {
    NativeSessionSummary {
        harness: summary.harness,
        native_session_id: summary.native_session_id,
        origin: summary.origin.as_str().to_owned(),
        cwd: summary.cwd,
        title: summary.title,
        first_prompt: summary.first_prompt,
        model: summary.model,
        created_at: summary.created_at,
        updated_at: summary.updated_at,
        usage: usage_dto(summary.usage),
        subagent_count: summary.subagent_count,
        message_count: summary.message_count,
        branch_count: summary.branch_count,
    }
}

/// Converts one transcript page into the contract response.
fn transcript_dto(read: TranscriptRead) -> GetNativeTranscriptResponse {
    GetNativeTranscriptResponse {
        entries: read
            .transcript
            .entries
            .into_iter()
            .map(|entry| NativeTranscriptEntry {
                role: entry.role,
                timestamp: entry.timestamp,
                model: entry.model,
                parts: entry.parts.into_iter().map(part_dto).collect(),
                subagent_of: entry.subagent_of,
            })
            .collect(),
        usage: usage_dto(read.transcript.usage),
        next_offset: read.next_offset,
    }
}

/// Converts one transcript part into the contract counterpart.
fn part_dto(part: ora_session_store::NativePart) -> NativePart {
    match part {
        ora_session_store::NativePart::Text { text } => NativePart::Text { text },
        ora_session_store::NativePart::Thinking { text } => NativePart::Thinking { text },
        ora_session_store::NativePart::ToolUse { id, name, input } => {
            NativePart::ToolUse { id, name, input }
        }
        ora_session_store::NativePart::ToolResult {
            tool_use_id,
            text,
            is_error,
        } => NativePart::ToolResult {
            tool_use_id,
            text,
            is_error,
        },
        ora_session_store::NativePart::Image { mime_type, data } => {
            NativePart::Image { mime_type, data }
        }
    }
}

/// Converts usage counters; the two types have the same fields and only differ by crate.
fn usage_dto(usage: ora_session_store::NativeUsage) -> NativeUsage {
    NativeUsage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        cost_usd: usage.cost_usd,
    }
}

/// Maps a store failure onto the closed set of reasons the contract exposes.
fn unavailable_reason(error: &ora_session_store::SessionStoreError) -> &'static str {
    use ora_session_store::SessionStoreError;
    match error {
        SessionStoreError::UnsupportedLayout { .. } => "unsupported_layout",
        SessionStoreError::Io { .. }
        | SessionStoreError::Sqlite { .. }
        | SessionStoreError::Parse { .. } => "read_failed",
    }
}

/// Classifies a store failure for the transcript endpoint, which surfaces errors directly.
fn error_classification(error: &ora_session_store::SessionStoreError) -> ErrorClassification {
    use ora_session_store::SessionStoreError;
    match error {
        SessionStoreError::UnsupportedLayout { .. } => ErrorClassification::NotFound,
        SessionStoreError::Parse { .. } => ErrorClassification::Unprocessable,
        SessionStoreError::Io { .. } | SessionStoreError::Sqlite { .. } => {
            ErrorClassification::Internal
        }
    }
}

/// Builds the error for a harness whose store is not present on this machine.
fn missing_store(harness: &str) -> BackendError {
    BackendError::new(
        ErrorClassification::NotFound,
        PublicError::InternalError(EmptyErrorParams {}),
        format!("no native session store is installed for {harness}"),
    )
}

/// Accepts only identifiers that are safe inside any of the shells we render for.
fn is_safe_token(token: &str) -> bool {
    !token.is_empty()
        && token.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

/// Quotes a path for a POSIX shell using single quotes, the only quoting that disables every
/// expansion. A literal single quote inside the path is closed, escaped and reopened.
fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Quotes a path for PowerShell using single quotes, where only the single quote itself is
/// special and is escaped by doubling it.
fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::{NativeSessions, is_safe_token, unavailable_reason};
    use crate::error::ErrorClassification;
    use ora_contracts::{GetNativeResumeCommandRequest, NativeResumeShell};
    use ora_session_store::SessionStoreError;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;

    /// Renders the resume command through the public handle.
    fn resume_command(
        request: GetNativeResumeCommandRequest,
    ) -> Result<ora_contracts::GetNativeResumeCommandResponse, crate::error::BackendError> {
        NativeSessions::new().resume_command(request)
    }

    /// Claude Code resumes with `--resume`; the POSIX form changes directory first.
    #[test]
    fn renders_posix_resume_for_claude() {
        let response = resume_command(GetNativeResumeCommandRequest {
            harness: "claude_code".to_owned(),
            native_session_id: "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f".to_owned(),
            cwd: "/home/user/my repo".to_owned(),
            shell: NativeResumeShell::Posix,
        })
        .expect("command");
        assert_eq!(
            response.command,
            "cd '/home/user/my repo' && claude --resume 3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f"
        );
    }

    /// OpenCode and Pi resume with `--session`; PowerShell uses `Set-Location -LiteralPath`.
    #[test]
    fn renders_powershell_resume_for_opencode_and_pi() {
        let opencode = resume_command(GetNativeResumeCommandRequest {
            harness: "opencode".to_owned(),
            native_session_id: "ses_abc123".to_owned(),
            cwd: "C:\\Users\\me\\proj".to_owned(),
            shell: NativeResumeShell::PowerShell,
        })
        .expect("command");
        assert_eq!(
            opencode.command,
            "Set-Location -LiteralPath 'C:/Users/me/proj'; opencode --session ses_abc123"
        );

        let pi = resume_command(GetNativeResumeCommandRequest {
            harness: "pi".to_owned(),
            native_session_id: "01a2270e-d805-77e5-9ab7-daa76c9cab00".to_owned(),
            cwd: "D:\\project\\circus".to_owned(),
            shell: NativeResumeShell::PowerShell,
        })
        .expect("pi command");
        assert_eq!(
            pi.command,
            "Set-Location -LiteralPath 'D:/project/circus'; pi --session 01a2270e-d805-77e5-9ab7-daa76c9cab00"
        );

        let cac = resume_command(GetNativeResumeCommandRequest {
            harness: "codeagentcli".to_owned(),
            native_session_id: "93a504a8-3790-48bd-9628-f46ca840d55a".to_owned(),
            cwd: "C:\\Users\\w00576782".to_owned(),
            shell: NativeResumeShell::PowerShell,
        })
        .expect("codeagentcli command");
        assert_eq!(
            cac.command,
            "Set-Location -LiteralPath 'C:/Users/w00576782'; cac --resume 93a504a8-3790-48bd-9628-f46ca840d55a"
        );
    }

    /// A single quote in a path is escaped per shell instead of ending the quoted string.
    #[test]
    fn escapes_single_quotes_in_paths() {
        let posix = resume_command(GetNativeResumeCommandRequest {
            harness: "claude_code".to_owned(),
            native_session_id: "id-1".to_owned(),
            cwd: "/tmp/it's".to_owned(),
            shell: NativeResumeShell::Posix,
        })
        .expect("command");
        assert_eq!(posix.command, "cd '/tmp/it'\\''s' && claude --resume id-1");
        let powershell = resume_command(GetNativeResumeCommandRequest {
            harness: "claude_code".to_owned(),
            native_session_id: "id-1".to_owned(),
            cwd: "/tmp/it's".to_owned(),
            shell: NativeResumeShell::PowerShell,
        })
        .expect("command");
        assert_eq!(
            powershell.command,
            "Set-Location -LiteralPath '/tmp/it''s'; claude --resume id-1"
        );
    }

    /// A session id carrying shell metacharacters or an unknown harness is rejected cleanly.
    #[test]
    fn rejects_unsafe_session_ids_and_unknown_harnesses() {
        let error = resume_command(GetNativeResumeCommandRequest {
            harness: "claude_code".to_owned(),
            native_session_id: "abc; rm -rf /".to_owned(),
            cwd: "/tmp".to_owned(),
            shell: NativeResumeShell::Posix,
        })
        .expect_err("must reject");
        assert_eq!(error.classification(), ErrorClassification::InvalidRequest);
        assert!(!is_safe_token("a b") && !is_safe_token("$(x)") && is_safe_token("a.b_c-1"));

        let unknown = resume_command(GetNativeResumeCommandRequest {
            harness: "unknown_agent".to_owned(),
            native_session_id: "id-1".to_owned(),
            cwd: "/tmp".to_owned(),
            shell: NativeResumeShell::Posix,
        })
        .expect_err("must reject unknown harness");
        assert_eq!(
            unknown.classification(),
            ErrorClassification::InvalidRequest
        );
    }

    /// An empty working directory or id is an invalid request, not a crash.
    #[test]
    fn rejects_empty_inputs() {
        for (id, cwd) in [("id", "   "), ("  ", "/tmp")] {
            let error = resume_command(GetNativeResumeCommandRequest {
                harness: "opencode".to_owned(),
                native_session_id: id.to_owned(),
                cwd: cwd.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("must reject");
            assert_eq!(error.classification(), ErrorClassification::InvalidRequest);
        }
    }

    /// Every store error maps onto a reason the contract can express.
    #[test]
    fn maps_store_errors_to_unavailable_reasons() {
        let unsupported = SessionStoreError::UnsupportedLayout {
            path: PathBuf::from("/x"),
        };
        assert_eq!(unavailable_reason(&unsupported), "unsupported_layout");
        let io = SessionStoreError::Io {
            path: PathBuf::from("/x"),
            source: std::io::Error::other("boom"),
        };
        assert_eq!(unavailable_reason(&io), "read_failed");
    }
}
