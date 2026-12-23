//! Read-only use cases over agent-native session stores.
//!
//! This module is the Desktop-side consumer of `ora-session-store`. It owns three things the
//! store crate deliberately does not: mapping store errors onto the public contract, merging
//! every discovered store into one list alongside dynamic harness descriptors, and rendering
//! the resume command for the user's shell. It never writes to an agent's files or runs CLIs.

use crate::error::{BackendError, ErrorClassification};
use ora_contracts::*;
use ora_db::SqliteSessionRepository;
use ora_logging::ora_warn;
use ora_session_store::{
    ListTruncationReason, NativeSessionReader, NativeSessionReaderConfig, TranscriptRead,
    default_snapshot_root, known_harnesses, process_env_lookup, resolve_stores, resume_cli_command,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Largest transcript page a client may request, so one call cannot read an unbounded file.
const MAX_PAGE_ENTRIES: usize = 500;

/// Default page size when the client asks for zero.
const DEFAULT_PAGE_ENTRIES: usize = 200;

/// Reads one environment variable; store discovery is routed through this seam.
type EnvLookup = dyn Fn(&str) -> Option<OsString> + Send + Sync;

/// Lazily creates the lifecycle reader from the handle's environment lookup. Deferring
/// construction keeps a backend that never touches native sessions from creating a snapshot
/// instance under the real user cache directory, and a handle that replaces its lookup gets a
/// fresh slot whose snapshot root follows that lookup.
struct ReaderSlot {
    lookup: Arc<EnvLookup>,
    reader: OnceLock<NativeSessionReader>,
}

impl ReaderSlot {
    fn new(lookup: Arc<EnvLookup>) -> Arc<Self> {
        Arc::new(Self {
            lookup,
            reader: OnceLock::new(),
        })
    }

    fn get(&self) -> &NativeSessionReader {
        self.reader.get_or_init(|| {
            let lookup = Arc::clone(&self.lookup);
            let mut config = NativeSessionReaderConfig::production();
            config.snapshot_root = default_snapshot_root(&|name| lookup(name));
            NativeSessionReader::with_config(config)
        })
    }

    fn shutdown(&self) {
        if let Some(reader) = self.reader.get() {
            reader.shutdown();
        }
    }
}

impl Drop for ReaderSlot {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Read-only use cases over agent-native session stores, reached through a narrow handle so the
/// Desktop adapter never touches store discovery or error mapping itself.
///
/// The handle holds the environment lookup that store discovery reads and the Ora binding
/// facts that prove which native sessions Ora itself created; both are cheap to clone, and the
/// stores themselves are discovered per call (see [`NativeSessions::list`]).
#[derive(Clone)]
pub struct NativeSessions {
    lookup: Arc<EnvLookup>,
    bindings: OraBindingSource,
    reader: Arc<ReaderSlot>,
}

/// The Ora-owned facts behind native-session ownership: the session repository's current
/// bindings and the binding histories beside it. Read-only; never starts plugins.
#[derive(Clone)]
struct OraBindingSource {
    repository: SqliteSessionRepository,
    sessions_root: PathBuf,
    cache: Arc<crate::session::bindings::BindingProjectionCache>,
    limits: crate::session::bindings::BindingLimits,
}

impl std::fmt::Debug for NativeSessions {
    /// Names the handle without printing the lookup closure it carries.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeSessions")
    }
}

impl NativeSessions {
    /// Builds the handle over the live process environment and the shared session store.
    pub fn new(repository: SqliteSessionRepository, sessions_root: PathBuf) -> Self {
        Self::with_lookup(repository, sessions_root, process_env_lookup)
    }

    /// Builds the handle over an injected environment lookup, so tests can point store discovery
    /// at fixture directories without mutating the process environment. Ownership still reads
    /// the real session repository and binding histories.
    pub fn with_lookup(
        repository: SqliteSessionRepository,
        sessions_root: PathBuf,
        lookup: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static,
    ) -> Self {
        let lookup: Arc<EnvLookup> = Arc::new(lookup);
        Self {
            lookup: Arc::clone(&lookup),
            bindings: OraBindingSource {
                repository,
                sessions_root,
                cache: Arc::new(crate::session::bindings::BindingProjectionCache::new()),
                limits: crate::session::bindings::BindingLimits::DEFAULT,
            },
            reader: ReaderSlot::new(lookup),
        }
    }

    /// Stops the active cache sweeper and clears the transcript cache and this instance's
    /// private OpenCode snapshots on normal Desktop exit.
    pub fn shutdown(&self) {
        self.reader.shutdown();
    }

    /// Replaces only the store-discovery environment, keeping the ownership facts; used by
    /// composed-backend tests that point discovery at fixture stores.
    pub fn with_store_lookup(
        mut self,
        lookup: impl Fn(&str) -> Option<OsString> + Send + Sync + 'static,
    ) -> Self {
        self.lookup = Arc::new(lookup);
        self.reader = ReaderSlot::new(Arc::clone(&self.lookup));
        self
    }

    /// Overrides the streaming binding limits for deterministic limit tests without writing 1 GiB files.
    #[cfg(test)]
    pub(crate) fn with_binding_limits(
        mut self,
        limits: crate::session::bindings::BindingLimits,
    ) -> Self {
        self.bindings.limits = limits;
        self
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
        let bindings = self.bindings.clone();
        let reader = self.reader.get().clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                let stores = resolve_stores(&*lookup);
                let mut found_sessions = Vec::new();
                let mut outcomes: HashMap<
                    &'static str,
                    (usize, &'static str, NativeListTruncationReason),
                > = HashMap::new();
                for store in &stores {
                    match reader.list_sessions(store) {
                        Ok(found) => {
                            let count = found.sessions.len();
                            found_sessions.extend(found.sessions);
                            outcomes.insert(
                                store.harness_id(),
                                (
                                    count,
                                    "available",
                                    list_truncation_reason_dto(found.truncation_reason),
                                ),
                            );
                        }
                        Err(error) => {
                            outcomes.insert(
                                store.harness_id(),
                                (
                                    0,
                                    unavailable_reason(&error),
                                    NativeListTruncationReason::None,
                                ),
                            );
                        }
                    }
                }
                // Ownership comes from Ora's binding facts, never from directory shape. When the
                // projection is unreadable or incomplete, unmatched rows are marked "unknown"
                // (never "external": no match found is not proof of external ownership), and
                // resume generation fails closed separately.
                let projection = match owned_projection(&bindings) {
                    Ok(projection) => projection,
                    Err(error) => {
                        ora_warn!(
                            error = %error,
                            "native session ownership projection unavailable; marking unknown"
                        );
                        OwnershipProjection {
                            owned: HashSet::new(),
                            complete: false,
                            blocked_ids: HashSet::new(),
                        }
                    }
                };
                let mut sessions: Vec<NativeSessionSummary> = found_sessions
                    .into_iter()
                    .map(|summary| {
                        let origin = if projection
                            .owned
                            .contains(&(summary.harness.clone(), summary.native_session_id.clone()))
                        {
                            "ora"
                        } else if harness_fails_closed(&summary.harness)
                            || !projection.complete
                            || projection.blocked_ids.contains(&summary.native_session_id)
                        {
                            "unknown"
                        } else {
                            "external"
                        };
                        summary_dto(summary, origin)
                    })
                    .collect();
                sessions.sort_by(|left, right| {
                    ora_session_store::cmp_optional_timestamp(
                        right.updated_at.as_deref(),
                        left.updated_at.as_deref(),
                    )
                });
                let harnesses = known_harnesses()
                    .iter()
                    .map(|descriptor| {
                        let (session_count, status, truncation_reason) = outcomes
                            .get(descriptor.id)
                            .copied()
                            .unwrap_or((0, "not_installed", NativeListTruncationReason::None));
                        NativeHarnessDescriptor {
                            id: descriptor.id.to_owned(),
                            display_name: descriptor.display_name.to_owned(),
                            session_count,
                            status: status.to_owned(),
                            truncation_reason,
                        }
                    })
                    .collect();
                ListNativeSessionsResponse {
                    sessions,
                    harnesses,
                }
            })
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
        let reader = self.reader.get().clone();
        tokio::task::spawn_blocking(move || {
            let stores = resolve_stores(&*lookup);
            let store = stores
                .iter()
                .find(|store| store.harness_id() == harness)
                .ok_or_else(|| missing_store(&harness))?;
            let read = reader
                .read_transcript(store, &native_session_id, offset_entries, max_entries)
                .map_err(|error| {
                    BackendError::with_source(
                        error_classification(&error),
                        store_public_error(&error),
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
    /// String assembly never runs the command and never writes to the store. Two things are
    /// verified before anything is rendered, both from the host's own facts rather than the
    /// request: the working directory comes from the agent's record for that session (the
    /// caller cannot redirect the command elsewhere), and ownership is checked against Ora's
    /// binding facts, because a session Ora created must be continued in its Ora session, never
    /// double-written from a terminal. When ownership cannot be verified the command is
    /// refused (fail closed) rather than risking a double write.
    pub async fn resume_command(
        &self,
        request: GetNativeResumeCommandRequest,
    ) -> Result<GetNativeResumeCommandResponse, BackendError> {
        let (harness, native_session_id) = validate_resume_target(&request)?;
        // D5 fail-closed harness-wide: the official CodeAgent plugin can write Ora-created
        // sessions into the browsed store, and its ACP-id-to-store-id equivalence has not
        // been verified with the real plugin (circus#1967). Until a verified mapping is
        // registered, no codeagentcli session can be proven external, so resume is refused
        // for the whole harness rather than risking a double write.
        if harness_fails_closed(&harness) {
            return Err(invalid_request(
                "codeagentcli ownership mapping is unverified; resume is refused for this harness until it is registered",
            ));
        }
        let shell = request.shell;
        let lookup = Arc::clone(&self.lookup);
        let bindings = self.bindings.clone();
        let reader = self.reader.get().clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                let stores = resolve_stores(&*lookup);
                let store = stores
                    .iter()
                    .find(|store| store.harness_id() == harness)
                    .ok_or_else(|| missing_store(&harness))?;
                let summary = reader
                    .session_summary(store, &native_session_id)
                    .map_err(|error| {
                        BackendError::with_source(
                            error_classification(&error),
                            store_public_error(&error),
                            "failed to read the native session's record",
                            error,
                        )
                    })?
                    .ok_or_else(|| missing_session(&harness, &native_session_id))?;
                let cwd = resume_directory(&summary.cwd, summary.stats_truncated)?;
                let projection = owned_projection(&bindings).map_err(|error| {
                    BackendError::with_source(
                        ErrorClassification::HostUnavailable,
                        PublicError::InvalidRequest(EmptyErrorParams {}),
                        "cannot verify whether this native session belongs to Ora; resume refused",
                        error,
                    )
                })?;
                if !projection.complete {
                    return Err(BackendError::new(
                        ErrorClassification::HostUnavailable,
                        PublicError::InvalidRequest(EmptyErrorParams {}),
                        "Ora binding history is incomplete; resume refused until ownership is verifiable"
                            .to_owned(),
                    ));
                }
                if projection.blocked_ids.contains(&native_session_id) {
                    return Err(BackendError::new(
                        ErrorClassification::HostUnavailable,
                        PublicError::InvalidRequest(EmptyErrorParams {}),
                        "this session's id matches a binding under an unregistered agent; resume refused until ownership is verifiable"
                            .to_owned(),
                    ));
                }
                if projection
                    .owned
                    .contains(&(harness.clone(), native_session_id.clone()))
                {
                    return Err(BackendError::new(
                        ErrorClassification::InvalidRequest,
                        PublicError::InvalidRequest(EmptyErrorParams {}),
                        "this native session was created by Ora; continue it in its Ora session"
                            .to_owned(),
                    ));
                }
                Ok(GetNativeResumeCommandResponse {
                    command: render_resume_command(&harness, &native_session_id, &cwd, shell)?,
                })
            })
        })
        .await
        .map_err(|error| BackendError::internal("native resume ownership worker failed", error))?
    }
}

/// Projects Ora's binding facts into the set of `(harness, nativeSessionId)` pairs Ora owns,
/// whether that knowledge is complete, and the ids blocked by unregistered agent references.
///
/// An unregistered `agent_ref` cannot be proven to write any known harness's store, so its
/// binding blocks exactly the native sessions whose id equals its `agent_session_id` (in any
/// harness) — not the whole list (root ADR D5, scoped fail-closed).
fn owned_projection(
    bindings: &OraBindingSource,
) -> Result<OwnershipProjection, ora_application::RepositoryError> {
    let owned = crate::session::bindings::owned_agent_session_ids_with_limits(
        &bindings.repository,
        &bindings.sessions_root,
        &bindings.cache,
        bindings.limits,
    )?;
    for (session_id, limit) in &owned.oversized_files {
        ora_warn!(
            session_id = %session_id,
            history_file = %limit.history_file,
            max_bytes = limit.max_bytes,
            "session binding history exceeded abnormal file protection limit; ownership projection failed closed",
        );
    }
    let complete = owned.complete;
    let mut set = HashSet::new();
    let mut blocked_ids = HashSet::new();
    for (agent_ref, native_session_id) in owned.pairs {
        match registered_harness(&agent_ref) {
            Some(RegisteredHarness::Maps(harness)) => {
                set.insert((harness.to_owned(), native_session_id));
            }
            None => {
                blocked_ids.insert(native_session_id);
            }
        }
    }
    Ok(OwnershipProjection {
        owned: set,
        complete,
        blocked_ids,
    })
}

/// The ownership facts one projection pass proves over the native session stores.
struct OwnershipProjection {
    /// `(harness, nativeSessionId)` pairs proven to belong to Ora.
    owned: HashSet<(String, String)>,
    /// False when the repository or any binding history was unreadable or incomplete.
    complete: bool,
    /// Session ids blocked by bindings under unregistered agent references (any harness).
    blocked_ids: HashSet<String>,
}

/// What a registered agent reference is verified to write.
enum RegisteredHarness {
    /// The agent's ACP session ids are its native store's session ids in this harness.
    Maps(&'static str),
}

/// Registry of verified agent references, keyed by the FULL source-derived canonical id
/// (`<namespace>/<identifier>`): same-identifier plugins from different sources are different
/// plugins and must never be attributed by bare name (root ADR D5). Each entry carries the
/// per-harness premise that the ACP `agent_session_id` equals the native store id — true by
/// construction for the bundled official adapters, re-verified with real plugins on adapter
/// upgrades (see the core case). Unregistered references fail the projection closed.
///
/// The ADR also allows registering a reference as verified to write no first-batch harness.
/// No reference has that evidence yet, so none is registered; such an entry is added together
/// with its verification, and until then the reference is unregistered like any other.
fn registered_harness(agent_ref: &str) -> Option<RegisteredHarness> {
    match agent_ref {
        "official/ora-space.claude" => Some(RegisteredHarness::Maps(
            ora_session_store::HARNESS_CLAUDE_CODE,
        )),
        "official/ora-space.opencode" => {
            Some(RegisteredHarness::Maps(ora_session_store::HARNESS_OPENCODE))
        }
        _ => None,
    }
}

/// Harnesses whose ACP-id-to-store-id equivalence has NOT been verified with the real
/// plugin (root ADR D5). The official CodeAgent adapter (`official/ora-space.codeagent`)
/// writes Ora-created sessions into the same `~/.cac/projects` store the browser reads
/// when the install is not department-managed, and its ACP ids may differ from the store's
/// file names. Until circus#1967 registers a verified mapping, such a harness fails closed
/// harness-wide: unmatched rows are `unknown` (never `external`) and resume is refused.
fn harness_fails_closed(harness: &str) -> bool {
    harness == ora_session_store::HARNESS_CODEAGENTCLI
}

/// Checks the resume target the request names and returns it in owned form: the id must be a
/// non-empty shell-safe token and the harness a known one. A leading `-` is refused because
/// the CLI would read it as an option rather than a session id.
fn validate_resume_target(
    request: &GetNativeResumeCommandRequest,
) -> Result<(String, String), BackendError> {
    let id = request.native_session_id.trim();
    if id.is_empty() {
        return Err(invalid_request("a native session id is required to resume"));
    }
    // Session ids are opaque agent strings. Reject anything that could break out of the
    // quoting below rather than trusting the store to have produced a safe identifier.
    if !is_safe_token(id) {
        return Err(invalid_request(
            "the native session id contains characters that cannot be placed in a shell command",
        ));
    }
    if resume_cli_command(&request.harness, id).is_none() {
        return Err(invalid_request(&format!(
            "unsupported native session harness: {}",
            request.harness
        )));
    }
    Ok((request.harness.clone(), id.to_owned()))
}

/// Reports whether `ch` is a Unicode bidirectional formatting character that could visually
/// reorder a rendered shell command (Trojan Source / bidi spoofing).
fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Validates the working directory recorded for a session before it is placed in a command.
///
/// Leading and trailing spaces are preserved verbatim because POSIX paths may legitimately
/// contain them; only empty strings, control characters, and Unicode bidi formatting characters
/// are refused. An empty directory on a truncated scan is unknown metadata, not a session that
/// records no directory, so the refusal names the truncation.
fn resume_directory(cwd: &str, stats_truncated: bool) -> Result<String, BackendError> {
    if cwd.is_empty() {
        if stats_truncated {
            return Err(invalid_request(
                "the native session's file exceeds the list scan window, so its working directory is unknown; resume is refused",
            ));
        }
        return Err(invalid_request(
            "the native session records no working directory to resume in",
        ));
    }
    if cwd
        .chars()
        .any(|character| character.is_control() || is_bidi_control(character))
    {
        return Err(invalid_request(
            "the native session's working directory contains control or bidirectional formatting characters",
        ));
    }
    Ok(cwd.to_owned())
}

/// Renders the one-line resume command for `shell`. The id is already a safe token; the
/// directory is quoted per shell.
fn render_resume_command(
    harness: &str,
    native_session_id: &str,
    cwd: &str,
    shell: NativeResumeShell,
) -> Result<String, BackendError> {
    let resume = resume_cli_command(harness, native_session_id).ok_or_else(|| {
        invalid_request(&format!("unsupported native session harness: {harness}"))
    })?;
    let command = match shell {
        // `--` ends option parsing so a directory that happens to start with `-` is still a
        // path. Backslashes are kept: on POSIX they are ordinary filename characters.
        NativeResumeShell::Posix => format!("cd -- {} && {resume}", posix_quote(cwd)),
        // PowerShell accepts forward slashes everywhere, so the command shows one form on
        // every platform; `-LiteralPath` takes the value verbatim without wildcard expansion.
        // `-ErrorAction Stop` turns a missing directory into a terminating error, so the agent
        // never starts in whatever happens to be the current directory (verified on
        // powershell.exe 5.1: without it the `;` lets the resume command run regardless).
        NativeResumeShell::PowerShell => format!(
            "Set-Location -LiteralPath {} -ErrorAction Stop; {resume}",
            powershell_quote(&cwd.replace('\\', "/"))
        ),
    };
    Ok(command)
}

/// Builds an invalid-request failure with the public contract's generic code.
fn invalid_request(context: &str) -> BackendError {
    BackendError::new(
        ErrorClassification::InvalidRequest,
        PublicError::InvalidRequest(EmptyErrorParams {}),
        context.to_owned(),
    )
}

/// Converts one store summary into the list-row contract, stamping the proven origin.
fn summary_dto(
    summary: ora_session_store::NativeSessionSummary,
    origin: &str,
) -> NativeSessionSummary {
    NativeSessionSummary {
        harness: summary.harness,
        native_session_id: summary.native_session_id,
        origin: origin.to_owned(),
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
        stats_truncated: summary.stats_truncated,
    }
}

/// Converts one store truncation reason into the contract enum.
fn truncation_reason_dto(reason: ListTruncationReason) -> NativeListTruncationReason {
    match reason {
        ListTruncationReason::SessionCap => NativeListTruncationReason::SessionCap,
        ListTruncationReason::ScanBudget => NativeListTruncationReason::ScanBudget,
    }
}

/// Projects a store's optional list truncation reason onto the descriptor's closed enum.
fn list_truncation_reason_dto(reason: Option<ListTruncationReason>) -> NativeListTruncationReason {
    reason.map_or(NativeListTruncationReason::None, truncation_reason_dto)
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
                subagent_label: entry.subagent_label,
            })
            .collect(),
        usage: usage_dto(read.transcript.usage),
        next_offset: read.next_offset,
        truncated: read.transcript.truncated,
        generation: read.generation,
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
        // The list endpoints never look up one session; this only keeps the closed status set total.
        SessionStoreError::SessionNotFound { .. } => "read_failed",
        SessionStoreError::Io { .. }
        | SessionStoreError::Sqlite { .. }
        | SessionStoreError::Parse { .. }
        | SessionStoreError::StoreTooLarge { .. }
        | SessionStoreError::SnapshotInconsistent { .. } => "read_failed",
    }
}

/// Classifies a store failure for the transcript endpoint, which surfaces errors directly.
fn error_classification(error: &ora_session_store::SessionStoreError) -> ErrorClassification {
    use ora_session_store::SessionStoreError;
    match error {
        SessionStoreError::UnsupportedLayout { .. } => ErrorClassification::Unprocessable,
        SessionStoreError::SessionNotFound { .. } => ErrorClassification::NotFound,
        SessionStoreError::Parse { .. }
        | SessionStoreError::StoreTooLarge { .. }
        | SessionStoreError::SnapshotInconsistent { .. } => ErrorClassification::Unprocessable,
        SessionStoreError::Io { .. } | SessionStoreError::Sqlite { .. } => {
            ErrorClassification::Internal
        }
    }
}

/// Maps a store failure onto the public contract error code so the UI can distinguish
/// missing sessions, oversized stores, and transient unprocessable reads from internal faults.
fn store_public_error(error: &ora_session_store::SessionStoreError) -> PublicError {
    use ora_session_store::SessionStoreError;
    match error {
        SessionStoreError::UnsupportedLayout { .. } => {
            PublicError::NativeSessionUnsupportedLayout(EmptyErrorParams {})
        }
        SessionStoreError::SessionNotFound { .. } => {
            PublicError::NativeSessionNotFound(EmptyErrorParams {})
        }
        SessionStoreError::StoreTooLarge { .. } => {
            PublicError::NativeSessionStoreTooLarge(EmptyErrorParams {})
        }
        SessionStoreError::Parse { .. } | SessionStoreError::SnapshotInconsistent { .. } => {
            PublicError::NativeSessionUnprocessable(EmptyErrorParams {})
        }
        SessionStoreError::Io { .. } | SessionStoreError::Sqlite { .. } => {
            PublicError::InternalError(Box::default())
        }
    }
}

/// Builds the error for a harness whose store is not present on this machine.
fn missing_store(harness: &str) -> BackendError {
    BackendError::new(
        ErrorClassification::NotFound,
        PublicError::NativeSessionNotFound(EmptyErrorParams {}),
        format!("no native session store is installed for {harness}"),
    )
}

/// Builds the error for a session the harness's store does not hold.
fn missing_session(harness: &str, native_session_id: &str) -> BackendError {
    BackendError::new(
        ErrorClassification::NotFound,
        PublicError::NativeSessionNotFound(EmptyErrorParams {}),
        format!("no native session {native_session_id} in the {harness} store"),
    )
}

/// Accepts only identifiers that are safe inside any of the shells we render for. A leading
/// dash would be parsed as an option by the resuming CLI, so it is refused too.
fn is_safe_token(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

/// Quotes a path for a POSIX shell using single quotes, the only quoting that disables every
/// expansion. A literal single quote inside the path is closed, escaped and reopened.
fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Every character PowerShell's parser accepts as a single quote: ASCII `'` plus the four
/// typographic single quotes. Each one ends a single-quoted string, so each must be doubled.
const POWERSHELL_SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

/// Quotes a path for PowerShell using single quotes, where the only special character is the
/// single quote itself (in any of its accepted spellings), escaped by doubling it.
fn powershell_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for character in value.chars() {
        if POWERSHELL_SINGLE_QUOTES.contains(&character) {
            quoted.push(character);
        }
        quoted.push(character);
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::{
        NativeSessions, RegisteredHarness, error_classification, harness_fails_closed,
        is_safe_token, list_truncation_reason_dto, registered_harness, render_resume_command,
        store_public_error, truncation_reason_dto, unavailable_reason,
    };
    use crate::error::ErrorClassification;
    use crate::test_backend::backend_paths;
    use ora_application::SessionRepository;
    use ora_contracts::{GetNativeResumeCommandRequest, NativeResumeShell};
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteSessionRepository, default_migration_catalog,
    };
    use ora_domain::{AgentRef, AuditFields, Session, SessionId, WorkspaceId};
    use ora_session_store::SessionStoreError;
    use pretty_assertions::assert_eq;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// One composed backend over a temporary data root, with a current-thread runtime for the
    /// async use cases and a second pool for seeding session rows the way session tests do.
    struct Fixture {
        backend: crate::Backend,
        runtime: tokio::runtime::Runtime,
        temporary: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let temporary = tempfile::TempDir::new().expect("fixture root");
            let backend = crate::Backend::open(backend_paths(temporary.path(), temporary.path()))
                .expect("backend");
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            Self {
                backend,
                runtime,
                temporary,
            }
        }

        /// A native-session handle whose store discovery reads fixture directories under the
        /// temporary root while ownership reads the real composed session repository.
        fn native(&self) -> NativeSessions {
            let root = self.temporary.path().to_path_buf();
            let cache = root.join("cache");
            let home = root.join("home");
            self.backend
                .native_sessions()
                .with_store_lookup(move |name| match name {
                    "CLAUDE_CONFIG_DIR" => Some(root.join("claude").into_os_string()),
                    "XDG_DATA_HOME" => Some(root.join("data").into_os_string()),
                    "PI_CODING_AGENT_SESSION_DIR" => {
                        Some(root.join("pi-sessions").into_os_string())
                    }
                    "CODEAGENT3_CONFIG_DIR" => Some(root.join("cac").into_os_string()),
                    "XDG_CACHE_HOME" | "LOCALAPPDATA" => Some(cache.clone().into_os_string()),
                    "HOME" | "USERPROFILE" => Some(home.clone().into_os_string()),
                    _ => None,
                })
        }

        fn resume(
            &self,
            request: GetNativeResumeCommandRequest,
        ) -> Result<ora_contracts::GetNativeResumeCommandResponse, crate::error::BackendError>
        {
            self.runtime.block_on(self.native().resume_command(request))
        }

        /// Seeds one Ora session row bound to `agent_session_id` under `agent_ref`, with the
        /// Meta history header the runtime writes at session creation, so the ownership
        /// projection is complete the way a real session's is.
        fn seed_session(&self, id: &str, agent_ref: &str, agent_session_id: &str) {
            self.backend
                .projects()
                .create(ora_contracts::CreateProjectRequest {
                    name: "Native fixture".to_string(),
                    main_workspace_path: self.temporary.path().to_string_lossy().into_owned(),
                })
                .expect("project");
            let workspace_id = self
                .backend
                .workspaces()
                .list(ora_contracts::ListWorkspacesRequest {})
                .expect("workspaces")
                .workspaces
                .remove(0)
                .id;
            self.repository()
                .create_session(Session::new(
                    SessionId::new(id),
                    WorkspaceId::new(workspace_id),
                    AgentRef::parse(agent_ref).expect("agent identity"),
                    agent_session_id,
                    ora_domain::SessionStatus::Stopped,
                    ora_domain::SessionMcpSelection::Automatic,
                    AuditFields::new(1, 1, /*is_deleted*/ false),
                ))
                .expect("session row");
            self.write_meta_history(id, agent_ref, agent_session_id);
        }

        /// Writes the Meta header record for a seeded session.
        fn write_meta_history(&self, id: &str, agent_ref: &str, agent_session_id: &str) {
            use ora_history::{HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};
            let root = self.temporary.path().join("sessions");
            let path = ora_history::history_path(&root, id).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let workspace_id = self
                .backend
                .workspaces()
                .list(ora_contracts::ListWorkspacesRequest {})
                .unwrap()
                .workspaces
                .remove(0)
                .id;
            let meta = HistoryRecord::Meta(SessionMeta {
                schema_version: SCHEMA_VERSION,
                session_id: id.into(),
                workspace_id,
                agent_ref: AgentRef::parse(agent_ref).unwrap(),
                agent_session_id: agent_session_id.into(),
                cwd: self.temporary.path().into(),
            });
            let line = HistoryLine::new("2026-11-20T10:00:00+08:00", 0, meta);
            std::fs::write(path, format!("{}\n", serde_json::to_string(&line).unwrap())).unwrap();
        }

        fn repository(&self) -> SqliteSessionRepository {
            let database = self.temporary.path().join("ora.sqlite3");
            let pool = DatabaseBootstrapper::system()
                .bootstrap_repository_pool(
                    &DatabaseLocation::path(&database),
                    &default_migration_catalog().expect("catalog"),
                )
                .expect("fixture pool");
            SqliteSessionRepository::new(pool)
        }

        /// Writes one Claude Code session file whose id and cwd are fixed for assertions.
        fn write_claude_session(&self, native_session_id: &str, cwd: &str) {
            let directory = self
                .temporary
                .path()
                .join("claude")
                .join("projects")
                .join("p");
            std::fs::create_dir_all(&directory).unwrap();
            let line = serde_json::json!({
                "type": "user", "cwd": cwd, "sessionId": native_session_id,
                "timestamp": "2026-11-20T08:00:00.000Z",
                "message": {"role": "user", "content": "hello"}
            });
            std::fs::write(
                directory.join(format!("{native_session_id}.jsonl")),
                format!("{line}\n"),
            )
            .unwrap();
        }

        /// Writes one OpenCode 2.x session row whose directory is fixed for assertions.
        fn write_opencode_session(&self, native_session_id: &str, cwd: &str) {
            let directory = self.temporary.path().join("data").join("opencode");
            std::fs::create_dir_all(&directory).unwrap();
            let connection = rusqlite::Connection::open(directory.join("opencode.db")).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT,
                        title TEXT, time_created INTEGER, time_updated INTEGER, tokens_input INTEGER,
                        tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                        tokens_cache_write INTEGER, cost REAL, model TEXT);
                     CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
                        seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);",
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO session_v2 VALUES (?1, NULL, ?2, NULL, 0, 0, 0, 0, 0, 0, 0, NULL, NULL)",
                    rusqlite::params![native_session_id, cwd],
                )
                .unwrap();
        }

        /// Writes one Pi session file (header plus one message) whose cwd is fixed for assertions.
        fn write_pi_session(&self, native_session_id: &str, cwd: &str) {
            let directory = self.temporary.path().join("pi-sessions").join("--p");
            std::fs::create_dir_all(&directory).unwrap();
            let header = serde_json::json!({
                "type": "session", "version": 3, "id": native_session_id,
                "timestamp": "2026-11-20T08:00:00.000Z", "cwd": cwd
            });
            let message = serde_json::json!({
                "type": "message", "id": "m1", "parentId": null,
                "timestamp": "2026-11-20T08:00:01.000Z",
                "message": {"role": "user", "content": [{"type": "text", "text": "hello"}]}
            });
            std::fs::write(
                directory.join(format!(
                    "2026-11-20T08-00-00-000Z_{native_session_id}.jsonl"
                )),
                format!("{header}\n{message}\n"),
            )
            .unwrap();
        }
        /// Writes one CodeAgentCLI session file (a genuine prompt plus one streamed answer)
        /// under the cac projects root, with fixed cwd for assertions.
        fn write_codeagent_session(&self, native_session_id: &str, cwd: &str) {
            let directory = self
                .temporary
                .path()
                .join("cac")
                .join("projects")
                .join("C--Users-dev");
            std::fs::create_dir_all(&directory).unwrap();
            let prompt = serde_json::json!({
                "type": "user", "cwd": cwd, "sessionId": native_session_id,
                "timestamp": "2026-12-14T15:00:00.000+08:00", "isUserPrompt": true,
                "message": {"role": "user", "content": "hello"}
            });
            let answer = serde_json::json!({
                "type": "assistant", "sessionId": native_session_id,
                "timestamp": "2026-12-14T07:00:01.000Z", "_cac_modelId": "m",
                "message": {"id": "m1", "role": "assistant",
                    "content": [{"type": "text", "text": "hi"}],
                    "usage": {"input_tokens": 10, "output_tokens": 3}}
            });
            std::fs::write(
                directory.join(format!("{native_session_id}.jsonl")),
                format!("{prompt}\n{answer}\n"),
            )
            .unwrap();
        }

        /// Writes one Claude Code session file with an explicit `timestamp`, so ordering tests
        /// can mix parsable and unparsable values across harnesses.
        fn write_claude_session_at(&self, native_session_id: &str, cwd: &str, timestamp: &str) {
            let directory = self
                .temporary
                .path()
                .join("claude")
                .join("projects")
                .join("p");
            std::fs::create_dir_all(&directory).unwrap();
            let line = serde_json::json!({
                "type": "user", "cwd": cwd, "sessionId": native_session_id,
                "timestamp": timestamp,
                "message": {"role": "user", "content": "hello"}
            });
            std::fs::write(
                directory.join(format!("{native_session_id}.jsonl")),
                format!("{line}\n"),
            )
            .unwrap();
        }

        /// Writes one Pi session file with an explicit `timestamp` (see
        /// [`Self::write_claude_session_at`]).
        fn write_pi_session_at(&self, native_session_id: &str, cwd: &str, timestamp: &str) {
            let directory = self.temporary.path().join("pi-sessions").join("--p");
            std::fs::create_dir_all(&directory).unwrap();
            let header = serde_json::json!({
                "type": "session", "version": 3, "id": native_session_id,
                "timestamp": timestamp, "cwd": cwd
            });
            let message = serde_json::json!({
                "type": "message", "id": "m1", "parentId": null,
                "timestamp": timestamp,
                "message": {"role": "user", "content": [{"type": "text", "text": "hello"}]}
            });
            std::fs::write(
                directory.join(format!(
                    "2026-11-20T08-00-00-000Z_{native_session_id}.jsonl"
                )),
                format!("{header}\n{message}\n"),
            )
            .unwrap();
        }
    }

    /// A resume request names only the session and shell; the directory comes from the store.
    fn resume_request(
        harness: &str,
        native_session_id: &str,
        shell: NativeResumeShell,
    ) -> GetNativeResumeCommandRequest {
        GetNativeResumeCommandRequest {
            harness: harness.to_owned(),
            native_session_id: native_session_id.to_owned(),
            shell,
        }
    }

    /// Claude Code resumes with `--resume`; the POSIX form changes directory first with `--`
    /// so a directory starting with a dash is still a path, and keeps backslashes as the
    /// ordinary filename characters they are on POSIX.
    #[test]
    fn renders_posix_resume_for_claude() {
        let fixture = Fixture::new();
        fixture.write_claude_session("3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f", "/home/user/my repo");
        let response = fixture
            .resume(resume_request(
                "claude_code",
                "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f",
                NativeResumeShell::Posix,
            ))
            .expect("command");
        assert_eq!(
            response.command,
            "cd -- '/home/user/my repo' && claude --resume 3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f"
        );

        fixture.write_claude_session("dash-dir", "-weird/dir\\name");
        let dashed = fixture
            .resume(resume_request(
                "claude_code",
                "dash-dir",
                NativeResumeShell::Posix,
            ))
            .expect("dashed directory");
        assert_eq!(
            dashed.command,
            "cd -- '-weird/dir\\name' && claude --resume dash-dir"
        );

        // Leading and trailing spaces are valid POSIX directory characters and must not be trimmed.
        fixture.write_claude_session("spaced-dir", " /tmp/trailing space ");
        let spaced = fixture
            .resume(resume_request(
                "claude_code",
                "spaced-dir",
                NativeResumeShell::Posix,
            ))
            .expect("spaced directory");
        assert_eq!(
            spaced.command,
            "cd -- ' /tmp/trailing space ' && claude --resume spaced-dir"
        );
    }

    /// OpenCode and Pi resume with `--session`; PowerShell uses `Set-Location -LiteralPath`
    /// and shows forward slashes. Each harness reads the directory from its own store.
    #[test]
    fn renders_powershell_resume_for_opencode_and_pi() {
        let fixture = Fixture::new();
        fixture.write_opencode_session("ses_abc123", "C:\\Users\\me\\proj");
        let opencode = fixture
            .resume(resume_request(
                "opencode",
                "ses_abc123",
                NativeResumeShell::PowerShell,
            ))
            .expect("command");
        assert_eq!(
            opencode.command,
            "Set-Location -LiteralPath 'C:/Users/me/proj' -ErrorAction Stop; opencode --session ses_abc123"
        );

        fixture.write_pi_session(
            "01a2270e-d805-77e5-9ab7-daa76c9cab00",
            "D:\\project\\circus",
        );
        let pi = fixture
            .resume(resume_request(
                "pi",
                "01a2270e-d805-77e5-9ab7-daa76c9cab00",
                NativeResumeShell::PowerShell,
            ))
            .expect("pi command");
        assert_eq!(
            pi.command,
            "Set-Location -LiteralPath 'D:/project/circus' -ErrorAction Stop; pi --session 01a2270e-d805-77e5-9ab7-daa76c9cab00"
        );
    }

    /// The codeagentcli resume fragment is `codeagent --sessions` (real-machine verified,
    /// circus#1726), assembled per shell like every other harness. The use-case gate refuses
    /// the harness separately (D5 fail-closed, circus#1967); this pins the rendering that a
    /// future verified mapping will re-enable.
    #[test]
    fn renders_resume_for_codeagentcli() {
        let id = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";
        let powershell = render_resume_command(
            "codeagentcli",
            id,
            "C:\\Users\\dev",
            NativeResumeShell::PowerShell,
        )
        .expect("codeagentcli command");
        assert_eq!(
            powershell,
            "Set-Location -LiteralPath 'C:/Users/dev' -ErrorAction Stop; codeagent --sessions 7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f"
        );
        let posix = render_resume_command(
            "codeagentcli",
            id,
            "C:\\Users\\dev",
            NativeResumeShell::Posix,
        )
        .expect("posix command");
        assert_eq!(
            posix,
            "cd -- 'C:\\Users\\dev' && codeagent --sessions 7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f"
        );
    }

    /// D5 fail-closed harness-wide: with a complete, empty ownership projection a codeagentcli
    /// row is still `unknown` (never `external`), and resume is refused for the harness even
    /// though the session exists and its id is shell-safe, while the verified harnesses stay
    /// resumable (circus#1960 review, circus#1967). Written with assertion macros only so a
    /// mutation that inverts the gate or the origin fails via a clean assertion red.
    #[test]
    fn codeagentcli_d5_fails_closed_origin_and_resume() {
        let fixture = Fixture::new();
        let codeagent_id = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";
        let claude_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_codeagent_session(codeagent_id, "C:\\Users\\dev");
        fixture.write_claude_session(claude_id, "C:\\Users\\dev");
        let listed = fixture.runtime.block_on(
            fixture
                .native()
                .list(ora_contracts::ListNativeSessionsRequest {}),
        );
        assert!(listed.is_ok(), "list must succeed");
        let response = listed.unwrap();
        let codeagent_origin = response
            .sessions
            .iter()
            .find(|session| session.harness == "codeagentcli")
            .map(|session| session.origin.clone());
        assert_eq!(
            codeagent_origin.as_deref(),
            Some("unknown"),
            "codeagentcli row must be unknown, never external"
        );
        // The complete projection still marks other harnesses' unmatched rows external.
        let claude_origin = response
            .sessions
            .iter()
            .find(|session| session.harness == "claude_code")
            .map(|session| session.origin.clone());
        assert_eq!(claude_origin.as_deref(), Some("external"));
        // codeagentcli resume is refused for both shells before any store read.
        for shell in [NativeResumeShell::PowerShell, NativeResumeShell::Posix] {
            let refused = fixture.resume(GetNativeResumeCommandRequest {
                harness: "codeagentcli".to_owned(),
                native_session_id: codeagent_id.to_owned(),
                shell,
            });
            assert!(
                refused.is_err(),
                "codeagentcli resume must fail closed for {shell:?}"
            );
            assert_eq!(
                refused.unwrap_err().classification(),
                ErrorClassification::InvalidRequest
            );
        }
        // The verified harnesses stay resumable: inverting the gate to refuse them is a bug.
        let claude_resume = fixture.resume(GetNativeResumeCommandRequest {
            harness: "claude_code".to_owned(),
            native_session_id: claude_id.to_owned(),
            shell: NativeResumeShell::Posix,
        });
        assert!(
            claude_resume.is_ok(),
            "a verified external harness must stay resumable"
        );
        // The refusal fires BEFORE any store read: an id with no file still gets the
        // unverified-mapping InvalidRequest, never a store-derived NotFound/read error.
        let absent = fixture.resume(GetNativeResumeCommandRequest {
            harness: "codeagentcli".to_owned(),
            native_session_id: "00000000-0000-4000-8000-000000000000".to_owned(),
            shell: NativeResumeShell::PowerShell,
        });
        assert!(
            absent.is_err(),
            "absent codeagentcli id must still be refused"
        );
        assert_eq!(
            absent.unwrap_err().classification(),
            ErrorClassification::InvalidRequest,
            "the fail-closed gate must precede the store lookup (not NotFound)"
        );
        // Target validation still applies to codeagentcli: an unsafe id is refused.
        let unsafe_id = fixture.resume(GetNativeResumeCommandRequest {
            harness: "codeagentcli".to_owned(),
            native_session_id: "-leading-dash".to_owned(),
            shell: NativeResumeShell::PowerShell,
        });
        assert!(
            unsafe_id.is_err(),
            "an unsafe codeagentcli id must be refused"
        );
        assert_eq!(
            unsafe_id.unwrap_err().classification(),
            ErrorClassification::InvalidRequest
        );
    }

    /// The codeagentcli fail-closed origin is independent of whether the projection owns any
    /// session: even with a readable Ora-owned Claude binding present, an unmatched codeagentcli
    /// row stays `unknown` because its mapping is still unverified (circus#1967).
    #[test]
    fn codeagentcli_d5_unknown_even_with_owned_bindings() {
        let fixture = Fixture::new();
        let codeagent_id = "7d1e2f30-8a4b-4c5d-9e6f-0a1b2c3d4e5f";
        let claude_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_codeagent_session(codeagent_id, "C:\\Users\\dev");
        fixture.write_claude_session(claude_id, "C:\\Users\\dev");
        // A real Ora-owned Claude binding makes the projection own a session.
        fixture.seed_session("session-1", "official/ora-space.claude", claude_id);
        let listed = fixture.runtime.block_on(
            fixture
                .native()
                .list(ora_contracts::ListNativeSessionsRequest {}),
        );
        assert!(listed.is_ok(), "list must succeed");
        let response = listed.unwrap();
        let claude_origin = response
            .sessions
            .iter()
            .find(|session| session.harness == "claude_code")
            .map(|session| session.origin.clone());
        assert_eq!(
            claude_origin.as_deref(),
            Some("ora"),
            "the seeded Claude binding must be proven Ora-owned"
        );
        let codeagent_origin = response
            .sessions
            .iter()
            .find(|session| session.harness == "codeagentcli")
            .map(|session| session.origin.clone());
        assert_eq!(
            codeagent_origin.as_deref(),
            Some("unknown"),
            "codeagentcli stays unknown even when other sessions are Ora-owned"
        );
    }

    /// A single quote in a path is escaped per shell instead of ending the quoted string.
    #[test]
    fn escapes_single_quotes_in_paths() {
        let fixture = Fixture::new();
        fixture.write_claude_session("id-1", "/tmp/it's");
        let posix = fixture
            .resume(resume_request(
                "claude_code",
                "id-1",
                NativeResumeShell::Posix,
            ))
            .expect("command");
        assert_eq!(
            posix.command,
            "cd -- '/tmp/it'\\''s' && claude --resume id-1"
        );
        let powershell = fixture
            .resume(resume_request(
                "claude_code",
                "id-1",
                NativeResumeShell::PowerShell,
            ))
            .expect("command");
        assert_eq!(
            powershell.command,
            "Set-Location -LiteralPath '/tmp/it''s' -ErrorAction Stop; claude --resume id-1"
        );
    }

    /// PowerShell ends a single-quoted string at any of its four typographic single quotes as
    /// well as at `'`. Each must be doubled, or a directory recorded by the agent could close
    /// the string and run the rest of its name as a command; a plain `Bob’s project` must
    /// survive too. Spellings verified against powershell.exe.
    #[test]
    fn doubles_every_powershell_single_quote() {
        let fixture = Fixture::new();
        let injected = "C:/work/x’; Write-Output INJECTED; ’";
        fixture.write_claude_session("id-1", injected);
        let powershell = fixture
            .resume(resume_request(
                "claude_code",
                "id-1",
                NativeResumeShell::PowerShell,
            ))
            .expect("command");
        assert_eq!(
            powershell.command,
            "Set-Location -LiteralPath 'C:/work/x’’; Write-Output INJECTED; ’’' -ErrorAction Stop; claude --resume id-1"
        );
        // POSIX shells know only the ASCII quote: the path is one literal single-quoted word.
        let posix = fixture
            .resume(resume_request(
                "claude_code",
                "id-1",
                NativeResumeShell::Posix,
            ))
            .expect("command");
        assert_eq!(
            posix.command,
            "cd -- 'C:/work/x’; Write-Output INJECTED; ’' && claude --resume id-1"
        );

        fixture.write_claude_session("id-2", "C:/work/Bob’s project");
        let benign = fixture
            .resume(resume_request(
                "claude_code",
                "id-2",
                NativeResumeShell::PowerShell,
            ))
            .expect("command");
        assert_eq!(
            benign.command,
            "Set-Location -LiteralPath 'C:/work/Bob’’s project' -ErrorAction Stop; claude --resume id-2"
        );

        for quote in ['\u{2018}', '\u{201A}', '\u{201B}'] {
            assert_eq!(
                super::powershell_quote(&format!("a{quote}b")),
                format!("'a{quote}{quote}b'")
            );
        }
    }

    /// A session id carrying shell metacharacters, a leading dash, or an unknown harness is
    /// rejected before any store is read.
    #[test]
    fn rejects_unsafe_session_ids_and_unknown_harnesses() {
        let fixture = Fixture::new();
        for id in [
            "abc; rm -rf /",
            "--dangerously-skip-permissions",
            "-",
            "it's",
        ] {
            let error = fixture
                .resume(resume_request("claude_code", id, NativeResumeShell::Posix))
                .expect_err("must reject");
            assert_eq!(
                error.classification(),
                ErrorClassification::InvalidRequest,
                "{id}"
            );
            assert_eq!(
                error.public_error(),
                &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
            );
        }
        assert!(!is_safe_token("a b") && !is_safe_token("$(x)") && is_safe_token("a.b_c-1"));

        let unknown = fixture
            .resume(resume_request(
                "unknown_agent",
                "id-1",
                NativeResumeShell::Posix,
            ))
            .expect_err("must reject unknown harness");
        assert_eq!(
            unknown.classification(),
            ErrorClassification::InvalidRequest
        );
        assert_eq!(
            unknown.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );
    }

    /// An empty id is an invalid request; a session whose record carries no usable directory
    /// (empty, or containing control characters) is refused rather than rendered into a
    /// command that a newline or bell could break.
    #[test]
    fn rejects_empty_ids_and_unusable_directories() {
        let fixture = Fixture::new();
        let error = fixture
            .resume(resume_request("opencode", "  ", NativeResumeShell::Posix))
            .expect_err("must reject");
        assert_eq!(error.classification(), ErrorClassification::InvalidRequest);
        assert_eq!(
            error.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );

        fixture.write_claude_session("no-cwd", "");
        fixture.write_claude_session("bell-cwd", "D:/work\u{7}");
        fixture.write_claude_session("newline-cwd", "D:/work\nrm -rf /");
        fixture.write_claude_session("bidi-rlo", "D:/work/\u{202E}txt");
        fixture.write_claude_session("bidi-lri", "D:/work/\u{2066}dir\u{2069}");
        fixture.write_claude_session("bidi-rlm", "D:/work/\u{200F}dir");
        for id in [
            "no-cwd",
            "bell-cwd",
            "newline-cwd",
            "bidi-rlo",
            "bidi-lri",
            "bidi-rlm",
        ] {
            for shell in [NativeResumeShell::Posix, NativeResumeShell::PowerShell] {
                let error = fixture
                    .resume(resume_request("claude_code", id, shell))
                    .expect_err("must refuse the directory");
                assert_eq!(
                    error.classification(),
                    ErrorClassification::InvalidRequest,
                    "{id}"
                );
                assert_eq!(
                    error.public_error(),
                    &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
                );
            }
        }
        // Cover every Unicode bidi range directly.
        for bidi in [
            '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
            '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            let error =
                super::resume_directory(&format!("/tmp/a{bidi}b"), /*stats_truncated*/ false)
                    .expect_err("bidi character must be rejected");
            assert_eq!(error.classification(), ErrorClassification::InvalidRequest);
            assert_eq!(
                error.public_error(),
                &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
            );
        }
    }

    /// A session the harness's store does not hold, or a harness whose store is not
    /// installed, is reported as not found instead of rendering a command from request data.
    #[test]
    fn rejects_sessions_missing_from_the_store() {
        let fixture = Fixture::new();
        let missing = fixture
            .resume(resume_request(
                "claude_code",
                "absent",
                NativeResumeShell::Posix,
            ))
            .expect_err("no Claude store yet");
        assert_eq!(missing.classification(), ErrorClassification::NotFound);
        assert_eq!(
            missing.public_error(),
            &ora_contracts::PublicError::NativeSessionNotFound(ora_contracts::EmptyErrorParams {})
        );

        fixture.write_claude_session("present", "/tmp");
        let present = fixture
            .resume(resume_request(
                "claude_code",
                "present",
                NativeResumeShell::Posix,
            ))
            .expect("command");
        assert_eq!(present.command, "cd -- '/tmp' && claude --resume present");
        let other_id = fixture
            .resume(resume_request(
                "claude_code",
                "absent",
                NativeResumeShell::Posix,
            ))
            .expect_err("store holds no such session");
        assert_eq!(other_id.classification(), ErrorClassification::NotFound);
        assert_eq!(
            other_id.public_error(),
            &ora_contracts::PublicError::NativeSessionNotFound(ora_contracts::EmptyErrorParams {})
        );
        let other_harness = fixture
            .resume(resume_request("pi", "present", NativeResumeShell::Posix))
            .expect_err("no Pi store");
        assert_eq!(
            other_harness.classification(),
            ErrorClassification::NotFound
        );
        assert_eq!(
            other_harness.public_error(),
            &ora_contracts::PublicError::NativeSessionNotFound(ora_contracts::EmptyErrorParams {})
        );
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
        let too_large = SessionStoreError::StoreTooLarge {
            path: PathBuf::from("/x"),
            limit_bytes: 1,
        };
        assert_eq!(unavailable_reason(&too_large), "read_failed");
        assert_eq!(
            store_public_error(&too_large),
            ora_contracts::PublicError::NativeSessionStoreTooLarge(
                ora_contracts::EmptyErrorParams {}
            )
        );
        let inconsistent = SessionStoreError::SnapshotInconsistent {
            path: PathBuf::from("/x"),
        };
        assert_eq!(unavailable_reason(&inconsistent), "read_failed");
        assert_eq!(
            store_public_error(&inconsistent),
            ora_contracts::PublicError::NativeSessionUnprocessable(
                ora_contracts::EmptyErrorParams {}
            )
        );
        assert_eq!(
            error_classification(&unsupported),
            ErrorClassification::Unprocessable
        );
        assert_eq!(
            store_public_error(&unsupported),
            ora_contracts::PublicError::NativeSessionUnsupportedLayout(
                ora_contracts::EmptyErrorParams {}
            )
        );
        let missing = SessionStoreError::SessionNotFound {
            path: PathBuf::from("/x"),
        };
        assert_eq!(unavailable_reason(&missing), "read_failed");
        assert_eq!(
            error_classification(&missing),
            ErrorClassification::NotFound
        );
        assert_eq!(
            store_public_error(&missing),
            ora_contracts::PublicError::NativeSessionNotFound(ora_contracts::EmptyErrorParams {})
        );
        assert_eq!(
            store_public_error(&io),
            ora_contracts::PublicError::InternalError(Box::default())
        );
    }

    /// List truncation reasons project onto the descriptor's closed enum, including the
    /// no-truncation variant when the store reports no reason.
    #[test]
    fn projects_list_truncation_reason_to_descriptor_enum() {
        assert_eq!(
            truncation_reason_dto(ora_session_store::ListTruncationReason::SessionCap),
            ora_contracts::NativeListTruncationReason::SessionCap
        );
        assert_eq!(
            truncation_reason_dto(ora_session_store::ListTruncationReason::ScanBudget),
            ora_contracts::NativeListTruncationReason::ScanBudget
        );
        assert_eq!(
            list_truncation_reason_dto(None),
            ora_contracts::NativeListTruncationReason::None
        );
        assert_eq!(
            list_truncation_reason_dto(Some(ora_session_store::ListTruncationReason::SessionCap)),
            ora_contracts::NativeListTruncationReason::SessionCap
        );
        assert_eq!(
            list_truncation_reason_dto(Some(ora_session_store::ListTruncationReason::ScanBudget)),
            ora_contracts::NativeListTruncationReason::ScanBudget
        );
    }

    /// An unsupported store layout surfaces on the transcript endpoint as its own typed
    /// public error instead of claiming the session was not found.
    #[test]
    fn transcript_unsupported_layout_returns_typed_public_error() {
        let fixture = Fixture::new();
        let directory = fixture.temporary.path().join("data").join("opencode");
        std::fs::create_dir_all(&directory).unwrap();
        rusqlite::Connection::open(directory.join("opencode.db"))
            .unwrap()
            .execute_batch("CREATE TABLE foreign_table (x)")
            .unwrap();

        let error =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "opencode".to_owned(),
                        native_session_id: "ses_1".to_owned(),
                        offset_entries: 0,
                        max_entries: 10,
                    },
                ))
                .expect_err("unsupported layout must fail");
        assert_eq!(error.classification(), ErrorClassification::Unprocessable);
        assert_eq!(
            error.public_error(),
            &ora_contracts::PublicError::NativeSessionUnsupportedLayout(
                ora_contracts::EmptyErrorParams {}
            )
        );
    }

    /// Transcript responses carry a non-empty generation token that changes when the store grows,
    /// and missing sessions return `NativeSessionNotFound`.
    #[test]
    fn transcript_carries_generation_and_missing_returns_not_found_public_error() {
        let fixture = Fixture::new();
        fixture.write_claude_session("gen-1", "/repo");
        let first =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "claude_code".to_owned(),
                        native_session_id: "gen-1".to_owned(),
                        offset_entries: 0,
                        max_entries: 10,
                    },
                ))
                .expect("transcript");
        assert!(!first.generation.is_empty());

        let missing =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "claude_code".to_owned(),
                        native_session_id: "absent".to_owned(),
                        offset_entries: 0,
                        max_entries: 10,
                    },
                ))
                .expect_err("missing session");
        assert_eq!(
            missing.public_error(),
            &ora_contracts::PublicError::NativeSessionNotFound(ora_contracts::EmptyErrorParams {})
        );
    }

    /// A transcript page request at the exact hard cap (500) is accepted, while one entry above
    /// (501) is rejected before any store read.
    #[test]
    fn rejects_transcript_pages_above_the_hard_cap() {
        let fixture = Fixture::new();
        fixture.write_claude_session("id-1", "/tmp/proj");
        let accepted =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "claude_code".to_owned(),
                        native_session_id: "id-1".to_owned(),
                        offset_entries: 0,
                        max_entries: 500,
                    },
                ))
                .expect("exact page cap must be accepted");
        assert_eq!(accepted.entries.len(), 1);

        let error =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "claude_code".to_owned(),
                        native_session_id: "id-1".to_owned(),
                        offset_entries: 0,
                        max_entries: 501,
                    },
                ))
                .expect_err("must reject");
        assert_eq!(error.classification(), ErrorClassification::InvalidRequest);
    }

    /// The default per-harness scan budget is 256 MiB, list truncation projects onto the
    /// harness descriptor's `truncated` flag, and a hard-limit failure (`StoreTooLarge`) in one
    /// harness leaves the remaining harnesses `available` and readable.
    #[test]
    fn projects_truncation_and_isolates_hard_limit_failures_across_harnesses() {
        assert_eq!(
            ora_session_store::MAX_LIST_SCAN_TOTAL_BYTES,
            256 * 1024 * 1024
        );
        let fixture = Fixture::new();
        // Claude hits the list cap (2001 sessions -> truncationReason = session_cap, available).
        for index in 0..=ora_session_store::MAX_LIST_SESSIONS {
            fixture.write_claude_session(&format!("c-{index}"), "/tmp/claude");
        }
        // OpenCode exceeds MAX_SNAPSHOT_BYTES -> StoreTooLarge -> status = read_failed.
        fixture.write_opencode_session("oc-1", "/tmp/opencode");
        let wal = fixture
            .temporary
            .path()
            .join("data")
            .join("opencode")
            .join("opencode.db-wal");
        let wal_file = std::fs::File::create(&wal).unwrap();
        wal_file
            .set_len(ora_session_store::MAX_SNAPSHOT_BYTES + 1)
            .unwrap();
        drop(wal_file);
        // Pi stays healthy and under every limit.
        fixture.write_pi_session("pi-healthy", "/tmp/pi");

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list succeeds despite one harness hitting hard limit");
        let harness = |id: &str| {
            response
                .harnesses
                .iter()
                .find(|descriptor| descriptor.id == id)
                .unwrap_or_else(|| panic!("descriptor for {id}"))
        };
        let claude = harness("claude_code");
        assert_eq!(claude.status, "available");
        assert_eq!(
            claude.truncation_reason,
            ora_contracts::NativeListTruncationReason::SessionCap
        );
        assert_eq!(claude.session_count, ora_session_store::MAX_LIST_SESSIONS);

        let opencode = harness("opencode");
        assert_eq!(opencode.status, "read_failed");
        assert_eq!(
            opencode.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );
        assert_eq!(opencode.session_count, 0);

        let pi = harness("pi");
        assert_eq!(pi.status, "available");
        assert_eq!(
            pi.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );
        assert_eq!(pi.session_count, 1);

        // Remaining healthy harnesses stay readable for transcripts and resume commands.
        let pi_transcript =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "pi".to_owned(),
                        native_session_id: "pi-healthy".to_owned(),
                        offset_entries: 0,
                        max_entries: 50,
                    },
                ))
                .expect("pi transcript remains readable");
        assert_eq!(pi_transcript.entries.len(), 1);
        let pi_resume = fixture
            .resume(resume_request("pi", "pi-healthy", NativeResumeShell::Posix))
            .expect("pi resume remains available");
        assert_eq!(
            pi_resume.command,
            "cd -- '/tmp/pi' && pi --session pi-healthy"
        );
    }

    /// All four descriptor statuses appear in one list query: Claude Code is `available`,
    /// OpenCode's foreign database layout is `unsupported_layout`, a Pi session that cannot be
    /// opened is `read_failed`, and a missing CodeAgentCLI store is `not_installed`. The healthy
    /// harness stays listed, readable, and resumable while the others report their own state.
    #[test]
    fn list_reports_all_four_descriptor_states_together() {
        let fixture = Fixture::new();
        fixture.write_claude_session("claude-healthy", "/tmp/claude");

        // OpenCode: a present database with a foreign schema is unsupported, never empty.
        let opencode_dir = fixture.temporary.path().join("data").join("opencode");
        std::fs::create_dir_all(&opencode_dir).unwrap();
        rusqlite::Connection::open(opencode_dir.join("opencode.db"))
            .unwrap()
            .execute_batch("CREATE TABLE foreign_table (x)")
            .unwrap();

        // Pi: a real session file that cannot be opened makes the whole harness read_failed.
        fixture.write_pi_session("pi-fail", "/tmp/pi");
        let pi_file = fixture
            .temporary
            .path()
            .join("pi-sessions")
            .join("--p")
            .join("2026-11-20T08-00-00-000Z_pi-fail.jsonl");
        #[cfg(unix)]
        let pi_permissions = {
            use std::os::unix::fs::PermissionsExt;
            let original = std::fs::metadata(&pi_file).unwrap().permissions();
            std::fs::set_permissions(&pi_file, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(&pi_file).is_ok() {
                // A privileged host (root) bypasses mode 000; skip the read_failed state.
                std::fs::set_permissions(&pi_file, original).unwrap();
                eprintln!(
                    "privileged host bypasses mode 000; skipping the read_failed Pi descriptor probe"
                );
                return;
            }
            original
        };
        #[cfg(windows)]
        let _pi_lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&pi_file)
                .unwrap()
        };
        // CodeAgentCLI: no `cac/projects` directory at all -> not_installed.

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list succeeds with all four descriptor states");
        assert_eq!(
            response
                .sessions
                .iter()
                .map(|session| session.native_session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["claude-healthy"]
        );
        let harness = |id: &str| {
            response
                .harnesses
                .iter()
                .find(|descriptor| descriptor.id == id)
                .unwrap_or_else(|| panic!("descriptor for {id}"))
        };

        let claude = harness("claude_code");
        assert_eq!(claude.status, "available");
        assert_eq!(claude.session_count, 1);
        assert_eq!(
            claude.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );

        let opencode = harness("opencode");
        assert_eq!(opencode.status, "unsupported_layout");
        assert_eq!(opencode.session_count, 0);
        assert_eq!(
            opencode.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );

        let pi = harness("pi");
        assert_eq!(pi.status, "read_failed");
        assert_eq!(pi.session_count, 0);
        assert_eq!(
            pi.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );

        let codeagent = harness("codeagentcli");
        assert_eq!(codeagent.status, "not_installed");
        assert_eq!(codeagent.session_count, 0);
        assert_eq!(
            codeagent.truncation_reason,
            ora_contracts::NativeListTruncationReason::None
        );

        // The available harness stays readable and resumable beside the failed stores.
        let transcript =
            fixture
                .runtime
                .block_on(fixture.native().get_transcript(
                    ora_contracts::GetNativeTranscriptRequest {
                        harness: "claude_code".to_owned(),
                        native_session_id: "claude-healthy".to_owned(),
                        offset_entries: 0,
                        max_entries: 50,
                    },
                ))
                .expect("healthy harness transcript remains readable");
        assert_eq!(transcript.entries.len(), 1);
        let resumed = fixture
            .resume(resume_request(
                "claude_code",
                "claude-healthy",
                NativeResumeShell::Posix,
            ))
            .expect("healthy harness remains resumable");
        assert_eq!(
            resumed.command,
            "cd -- '/tmp/claude' && claude --resume claude-healthy"
        );

        #[cfg(unix)]
        std::fs::set_permissions(&pi_file, pi_permissions).unwrap();
    }

    /// Cross-harness ordering stays a total order when parsable and unparsable timestamps mix:
    /// the list must never panic (a cyclic comparator fails every harness at once) and
    /// unknown-time rows land on one fixed side instead of interleaving with real instants.
    /// A timestamp whose UTC conversion leaves the supported range joins them: normalization must
    /// fall back to the raw string instead of panicking the whole list.
    #[test]
    fn cross_harness_sort_with_unparsable_timestamps_stays_a_total_order() {
        let fixture = Fixture::new();
        fixture.write_claude_session_at("claude-parsable", "/tmp/claude", "2026-11-20T08:00:00Z");
        fixture.write_claude_session_at(
            "claude-fraction",
            "/tmp/claude",
            "2026-11-20T08:00:00.001Z",
        );
        // No offset: unparsable, and lexicographically between the two instants above.
        fixture.write_claude_session_at(
            "claude-unparsable",
            "/tmp/claude",
            "2026-11-20T08:00:00.5",
        );
        fixture.write_pi_session_at("pi-parsable", "/tmp/pi", "2026-11-20T09:00:00Z");
        fixture.write_pi_session_at("pi-unparsable", "/tmp/pi", "not-a-timestamp");
        // Parsable, but its UTC conversion would leave the supported range and panic.
        fixture.write_claude_session_at(
            "claude-out-of-range",
            "/tmp/claude",
            "9999-12-31T23:59:59-01:00",
        );

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("mixed timestamps must not fail the list");
        assert_eq!(
            response
                .sessions
                .iter()
                .map(|session| session.native_session_id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "claude-out-of-range",
                "pi-parsable",
                "claude-fraction",
                "claude-parsable",
                "pi-unparsable",
                "claude-unparsable",
            ]
        );
    }

    /// The registry keys on the full source-derived agent_ref: a same-identifier plugin from
    /// another source is unregistered, and so is codex, which has no verification evidence
    /// that it writes none of the first-batch stores.
    #[test]
    fn registry_keys_on_full_agent_refs() {
        assert!(matches!(
            registered_harness("official/ora-space.claude"),
            Some(RegisteredHarness::Maps("claude_code"))
        ));
        assert!(matches!(
            registered_harness("official/ora-space.opencode"),
            Some(RegisteredHarness::Maps("opencode"))
        ));
        // Bare names, other sources and unverified agents never match by identifier alone.
        assert!(registered_harness("official/ora-space.codex").is_none());
        assert!(registered_harness("ora-space.claude").is_none());
        assert!(registered_harness("other/ora-space.claude").is_none());
        assert!(registered_harness("official/ora-space.pi").is_none());
        // The official CodeAgent plugin stays unregistered until circus#1967 verifies its
        // ACP-id-to-store-id mapping; its harness fails closed instead.
        assert!(registered_harness("official/ora-space.codeagent").is_none());
        assert!(registered_harness("ora-space.codeagentcli").is_none());
        assert!(harness_fails_closed("codeagentcli"));
        assert!(!harness_fails_closed("claude_code"));
        assert!(!harness_fails_closed("opencode"));
        assert!(!harness_fails_closed("pi"));
    }
    /// A native session proven by the current binding is marked Ora and never resumable, while
    /// an external session in the same store stays resumable. Directory shape is irrelevant:
    /// the external session sits inside an Ora-looking worktree path and must stay external.
    #[test]
    fn ora_owned_sessions_are_marked_and_never_resumable() {
        let fixture = Fixture::new();
        let owned_id = "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f";
        let external_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_claude_session(owned_id, "D:/plain/project");
        fixture.write_claude_session(external_id, "C:/Users/u/.ora/worktrees/dadb0e76");
        fixture.seed_session("session-1", "official/ora-space.claude", owned_id);

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list");
        let owned = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == owned_id)
            .expect("owned row");
        assert_eq!(owned.origin, "ora");
        let external = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == external_id)
            .expect("external row");
        assert_eq!(external.origin, "external");

        let refused = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: owned_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("Ora-owned session must not be resumable");
        assert_eq!(
            refused.classification(),
            ErrorClassification::InvalidRequest
        );
        assert_eq!(
            refused.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );

        let allowed = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: external_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect("external session stays resumable");
        assert!(allowed.command.contains(external_id));
    }

    /// A binding id that was rotated away is still an Ora ownership fact: the history segment
    /// keeps the old native session marked and unresumable after the current binding moved on.
    #[test]
    fn rotated_binding_ids_still_mark_ora_sessions() {
        use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

        let fixture = Fixture::new();
        let old_id = "11111111-2222-3333-4444-555555555555";
        let current_id = "66666666-7777-8888-9999-aaaaaaaaaaaa";
        fixture.write_claude_session(old_id, "D:/plain/project");
        fixture.seed_session("session-1", "official/ora-space.claude", current_id);

        // The history records the original binding and the switch that rotated it away.
        let root = fixture.temporary.path().join("sessions");
        let path = ora_history::history_path(&root, "session-1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let records = [
            HistoryRecord::Meta(SessionMeta {
                schema_version: SCHEMA_VERSION,
                session_id: "session-1".into(),
                workspace_id: fixture
                    .backend
                    .workspaces()
                    .list(ora_contracts::ListWorkspacesRequest {})
                    .unwrap()
                    .workspaces
                    .remove(0)
                    .id,
                agent_ref: agent.clone(),
                agent_session_id: old_id.into(),
                cwd: fixture.temporary.path().into(),
            }),
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: agent.clone(),
                to: agent,
                agent_session_id: current_id.into(),
            }),
        ];
        let mut bytes = String::new();
        for (seq, record) in records.into_iter().enumerate() {
            let line = HistoryLine::new("2026-11-20T10:00:00+08:00", seq as u32, record);
            bytes.push_str(&serde_json::to_string(&line).unwrap());
            bytes.push('\n');
        }
        std::fs::write(path, bytes).unwrap();

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list");
        let old = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == old_id)
            .expect("rotated row");
        assert_eq!(old.origin, "ora");
        let refused = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: old_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("rotated Ora session must not be resumable");
        assert_eq!(
            refused.classification(),
            ErrorClassification::InvalidRequest
        );
        assert_eq!(
            refused.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );
    }

    /// When the ownership projection cannot be read, resume generation fails closed instead of
    /// risking a double write; the list itself still renders.
    #[test]
    fn unverifiable_ownership_refuses_resume() {
        let fixture = Fixture::new();
        let id = "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f";
        fixture.write_claude_session(id, "D:/plain/project");
        // Break the session store so the ownership projection fails: drop the sessions table
        // through an independent connection, the way a corrupted database would fail reads.
        let database = fixture.temporary.path().join("ora.sqlite3");
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute_batch("DROP TABLE sessions;")
            .unwrap();

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list still renders");
        assert_eq!(response.sessions.len(), 1);
        assert_eq!(response.sessions[0].origin, "unknown");

        let refused = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("must fail closed");
        assert_eq!(
            refused.classification(),
            ErrorClassification::HostUnavailable
        );
        assert_eq!(
            refused.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );
    }

    /// A binding under an unregistered agent_ref (same identifier, different source) blocks
    /// exactly the native sessions whose id equals its agent_session_id; other sessions in the
    /// same store stay external and resumable (scoped fail-closed, root ADR D5).
    #[test]
    fn unregistered_agent_ref_blocks_only_matching_ids() {
        let fixture = Fixture::new();
        let blocked_id = "3f9a1c20-7d2e-4b1a-9c33-2a1b0c9d8e7f";
        let free_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_claude_session(blocked_id, "D:/plain/project");
        fixture.write_claude_session(free_id, "D:/plain/project");
        fixture.seed_session("session-1", "other/ora-space.claude", blocked_id);

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list still renders");
        let blocked = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == blocked_id)
            .expect("blocked row");
        assert_eq!(blocked.origin, "unknown");
        let free = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == free_id)
            .expect("free row");
        assert_eq!(free.origin, "external");

        let refused = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: blocked_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("id matching an unregistered binding must fail closed");
        assert_eq!(
            refused.classification(),
            ErrorClassification::HostUnavailable
        );
        assert_eq!(
            refused.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );

        let allowed = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: free_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect("unmatched sessions stay resumable");
        assert!(allowed.command.contains(free_id));
    }

    /// Ownership comes from binding facts, never directory shape: a terminal session Z running
    /// inside an Ora worktree directory is `external` (and resumable) even while a bound Ora
    /// session X in that same directory is `ora`; a rotated history id Y and a normal-directory
    /// Ora session W stay `ora`; and a same-identifier binding from another source is not
    /// attributed to the registered harness (V is `unknown`, never `ora`).
    #[test]
    fn worktree_terminal_session_is_external_beside_current_rotated_normal_and_other_source_bindings()
     {
        use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

        let fixture = Fixture::new();
        let x_id = "11111111-2222-3333-4444-555555555555";
        let y_old = "22222222-3333-4444-5555-666666666666";
        let y_current = "33333333-4444-5555-6666-777777777777";
        let w_id = "44444444-5555-6666-7777-888888888888";
        let z_id = "55555555-6666-7777-8888-999999999999";
        let v_id = "66666666-7777-8888-9999-aaaaaaaaaaaa";
        let worktree_cwd = "C:/Users/u/.ora/worktrees/dadb0e76";
        fixture.write_claude_session(x_id, worktree_cwd);
        fixture.write_claude_session(y_old, "D:/plain/rotated");
        fixture.write_claude_session(w_id, "D:/plain/project");
        fixture.write_claude_session(z_id, worktree_cwd);
        fixture.write_claude_session(v_id, "D:/plain/project");

        // X creates the project/workspace; the remaining rows bind into that same workspace.
        fixture.seed_session("session-x", "official/ora-space.claude", x_id);
        let workspace_id = fixture
            .backend
            .workspaces()
            .list(ora_contracts::ListWorkspacesRequest {})
            .unwrap()
            .workspaces
            .remove(0)
            .id;
        let seed_binding = |session_id: &str, agent_ref: &str, agent_session_id: &str| {
            fixture
                .repository()
                .create_session(Session::new(
                    SessionId::new(session_id),
                    WorkspaceId::new(workspace_id.clone()),
                    AgentRef::parse(agent_ref).expect("agent identity"),
                    agent_session_id,
                    ora_domain::SessionStatus::Stopped,
                    ora_domain::SessionMcpSelection::Automatic,
                    AuditFields::new(1, 1, /*is_deleted*/ false),
                ))
                .expect("session row");
            fixture.write_meta_history(session_id, agent_ref, agent_session_id);
        };
        seed_binding("session-w", "official/ora-space.claude", w_id);
        seed_binding("session-y", "official/ora-space.claude", y_current);
        seed_binding("session-v", "other/ora-space.claude", v_id);

        // session-y rotated from y_old to y_current: y_old survives only in its history segment.
        let root = fixture.temporary.path().join("sessions");
        let path = ora_history::history_path(&root, "session-y").unwrap();
        let agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let records = [
            HistoryRecord::Meta(SessionMeta {
                schema_version: SCHEMA_VERSION,
                session_id: "session-y".into(),
                workspace_id: workspace_id.clone(),
                agent_ref: agent.clone(),
                agent_session_id: y_old.into(),
                cwd: fixture.temporary.path().into(),
            }),
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: agent.clone(),
                to: agent,
                agent_session_id: y_current.into(),
            }),
        ];
        let mut bytes = String::new();
        for (seq, record) in records.into_iter().enumerate() {
            let line = HistoryLine::new("2026-11-20T10:00:00+08:00", seq as u32, record);
            bytes.push_str(&serde_json::to_string(&line).unwrap());
            bytes.push('\n');
        }
        std::fs::write(&path, bytes).unwrap();

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list");
        assert_eq!(response.sessions.len(), 5);
        let origin = |id: &str| {
            response
                .sessions
                .iter()
                .find(|session| session.native_session_id == id)
                .unwrap_or_else(|| panic!("row for {id}"))
                .origin
                .as_str()
        };
        assert_eq!(origin(x_id), "ora");
        assert_eq!(origin(y_old), "ora");
        assert_eq!(origin(w_id), "ora");
        assert_eq!(origin(z_id), "external");
        assert_eq!(origin(v_id), "unknown");

        for (id, expected) in [
            (x_id, ErrorClassification::InvalidRequest),
            (y_old, ErrorClassification::InvalidRequest),
            (w_id, ErrorClassification::InvalidRequest),
            (v_id, ErrorClassification::HostUnavailable),
        ] {
            let refused = fixture
                .resume(resume_request("claude_code", id, NativeResumeShell::Posix))
                .expect_err("non-external rows must not be resumable");
            assert_eq!(refused.classification(), expected, "refusal for {id}");
        }
        let resumable = fixture
            .resume(resume_request(
                "claude_code",
                z_id,
                NativeResumeShell::Posix,
            ))
            .expect("worktree terminal session stays resumable");
        assert_eq!(
            resumable.command,
            format!("cd -- '{worktree_cwd}' && claude --resume {z_id}")
        );
    }

    /// An old binding that only exists past the 8 MiB matched binding record budget is unknown,
    /// not external: once the streamed binding records exceed that budget the projection fails
    /// closed and the rotated native session is neither marked external nor resumable.
    #[test]
    fn truncated_history_fails_the_projection_closed() {
        use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

        let fixture = Fixture::new();
        let old_id = "11111111-2222-3333-4444-555555555555";
        let current_id = "66666666-7777-8888-9999-aaaaaaaaaaaa";
        fixture.write_claude_session(old_id, "D:/plain/project");
        fixture.write_claude_session(current_id, "D:/plain/project");
        fixture.seed_session("session-1", "official/ora-space.claude", current_id);

        // Rebuild the history past the 8 MiB matched binding record budget: Meta, then enough
        // rotations to push the switch back to old_id beyond that budget.
        let root = fixture.temporary.path().join("sessions");
        let path = ora_history::history_path(&root, "session-1").unwrap();
        let agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let workspace_id = fixture
            .backend
            .workspaces()
            .list(ora_contracts::ListWorkspacesRequest {})
            .unwrap()
            .workspaces
            .remove(0)
            .id;
        let mut bytes = String::new();
        let meta = HistoryRecord::Meta(SessionMeta {
            schema_version: SCHEMA_VERSION,
            session_id: "session-1".into(),
            workspace_id,
            agent_ref: agent.clone(),
            agent_session_id: "start-id".into(),
            cwd: fixture.temporary.path().into(),
        });
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new("2026-11-20T10:00:00+08:00", 0, meta))
                .unwrap(),
        );
        bytes.push('\n');
        let mut seq = 1u32;
        // Each padded rotation is ~300 bytes; 40000 of them exceed the 8 MiB matched binding
        // record budget.
        for index in 0..40_000 {
            let switch = HistoryRecord::AgentSwitched(AgentSwitch {
                from: agent.clone(),
                to: agent.clone(),
                agent_session_id: format!("pad-{index:0>200}"),
            });
            bytes.push_str(
                &serde_json::to_string(&HistoryLine::new("2026-11-20T10:00:00+08:00", seq, switch))
                    .unwrap(),
            );
            bytes.push('\n');
            seq += 1;
        }
        let final_switch = HistoryRecord::AgentSwitched(AgentSwitch {
            from: agent.clone(),
            to: agent,
            agent_session_id: old_id.into(),
        });
        bytes.push_str(
            &serde_json::to_string(&HistoryLine::new(
                "2026-11-20T10:00:00+08:00",
                seq,
                final_switch,
            ))
            .unwrap(),
        );
        bytes.push('\n');
        assert!(bytes.len() > 8 * 1024 * 1024);
        std::fs::write(path, bytes).unwrap();

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list still renders");
        let old = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == old_id)
            .expect("rotated row");
        assert_eq!(old.origin, "unknown");
        // The list comparison in the truncated projection still marks the current binding
        // `ora`; only the unmatched rotated id loses ownership proof.
        let current = response
            .sessions
            .iter()
            .find(|session| session.native_session_id == current_id)
            .expect("current-binding row");
        assert_eq!(current.origin, "ora");

        let refused = fixture
            .resume(GetNativeResumeCommandRequest {
                harness: "claude_code".to_owned(),
                native_session_id: old_id.to_owned(),
                shell: NativeResumeShell::Posix,
            })
            .expect_err("truncated history must fail closed");
        assert_eq!(
            refused.classification(),
            ErrorClassification::HostUnavailable
        );
        assert_eq!(
            refused.public_error(),
            &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
        );
    }

    /// A rebound Ora session whose history file was truncated to zero bytes has lost the only
    /// record of its old binding. An empty file is not a readable history (the runtime writes
    /// Meta before persisting the session row, so no healthy session has one): the projection
    /// fails closed, the rotated native session is `unknown` rather than `external`, and no
    /// resume command is rendered while the current binding still marks its own session `ora`.
    #[test]
    fn empty_history_fails_the_projection_closed() {
        use ora_history::{AgentSwitch, HistoryLine, HistoryRecord, SCHEMA_VERSION, SessionMeta};

        let fixture = Fixture::new();
        let old_id = "11111111-2222-3333-4444-555555555555";
        let current_id = "66666666-7777-8888-9999-aaaaaaaaaaaa";
        let outsider_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_claude_session(old_id, "D:/plain/project");
        fixture.write_claude_session(current_id, "D:/plain/project");
        fixture.write_claude_session(outsider_id, "C:/Users/u/scratch");
        fixture.seed_session("session-1", "official/ora-space.claude", current_id);

        // The history once recorded the original binding and its rotation, then was truncated.
        let root = fixture.temporary.path().join("sessions");
        let path = ora_history::history_path(&root, "session-1").unwrap();
        let agent = AgentRef::parse("official/ora-space.claude").unwrap();
        let workspace_id = fixture
            .backend
            .workspaces()
            .list(ora_contracts::ListWorkspacesRequest {})
            .unwrap()
            .workspaces
            .remove(0)
            .id;
        let records = [
            HistoryRecord::Meta(SessionMeta {
                schema_version: SCHEMA_VERSION,
                session_id: "session-1".into(),
                workspace_id,
                agent_ref: agent.clone(),
                agent_session_id: old_id.into(),
                cwd: fixture.temporary.path().into(),
            }),
            HistoryRecord::AgentSwitched(AgentSwitch {
                from: agent.clone(),
                to: agent,
                agent_session_id: current_id.into(),
            }),
        ];
        let mut bytes = Vec::new();
        for (seq, record) in records.into_iter().enumerate() {
            let line = HistoryLine::new("2026-11-20T10:00:00+08:00", seq as u32, record);
            serde_json::to_writer(&mut bytes, &line).unwrap();
            bytes.push(b'\n');
        }
        std::fs::write(&path, &bytes).unwrap();
        let before = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .unwrap();
        assert_eq!(
            before
                .sessions
                .iter()
                .find(|session| session.native_session_id == old_id)
                .unwrap()
                .origin,
            "ora"
        );
        std::fs::write(&path, []).unwrap();

        let response = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list still renders");
        let origin = |id: &str| {
            response
                .sessions
                .iter()
                .find(|session| session.native_session_id == id)
                .unwrap_or_else(|| panic!("row for {id}"))
                .origin
                .as_str()
        };
        // The current binding still comes from the row; everything else is unknown.
        assert_eq!(origin(current_id), "ora");
        assert_eq!(origin(old_id), "unknown");
        assert_eq!(origin(outsider_id), "unknown");

        for id in [old_id, outsider_id] {
            let refused = fixture
                .resume(GetNativeResumeCommandRequest {
                    harness: "claude_code".to_owned(),
                    native_session_id: id.to_owned(),
                    shell: NativeResumeShell::Posix,
                })
                .expect_err("an empty binding history must fail closed");
            assert_eq!(
                refused.classification(),
                ErrorClassification::HostUnavailable
            );
            assert_eq!(
                refused.public_error(),
                &ora_contracts::PublicError::InvalidRequest(ora_contracts::EmptyErrorParams {})
            );
        }
    }

    /// A windowed session whose only working directory was in an unreadable oversized first
    /// line is listed with `stats_truncated: true`, empty `cwd` and unknown `created_at`; resume
    /// is refused with a truncation-specific reason rather than claiming the session records no
    /// directory, while a genuinely directory-less session keeps the ordinary refusal.
    #[test]
    fn resume_refusal_distinguishes_truncated_cwd_from_missing_cwd() {
        let fixture = Fixture::new();
        fixture.write_claude_session("no-cwd", "");
        let missing = fixture
            .resume(resume_request(
                "claude_code",
                "no-cwd",
                NativeResumeShell::Posix,
            ))
            .expect_err("empty recorded cwd must be refused");
        assert_eq!(
            missing.classification(),
            ErrorClassification::InvalidRequest
        );
        assert!(
            missing.to_string().contains("records no working directory"),
            "unexpected reason: {missing}"
        );

        let directory = fixture
            .temporary
            .path()
            .join("claude")
            .join("projects")
            .join("p");
        std::fs::create_dir_all(&directory).unwrap();
        let huge = serde_json::json!({
            "type": "user", "cwd": "D:/hidden/only-in-first-line", "sessionId": "truncated-cwd",
            "timestamp": "2026-11-20T08:00:00.000Z",
            "message": {"role": "user",
                "content": "x".repeat(ora_session_store::MAX_LIST_SCAN_WINDOW_BYTES as usize + 1024)}
        });
        let padding = serde_json::json!({
            "type": "assistant", "sessionId": "truncated-cwd",
            "timestamp": "2026-11-20T08:00:01.000Z",
            "message": {"id": "m_pad", "model": "m",
                "content": [{"type": "text", "text": "p".repeat(5 * 1024 * 1024)}]}
        });
        let tail = serde_json::json!({
            "type": "assistant", "sessionId": "truncated-cwd",
            "timestamp": "2026-11-20T08:00:02.000Z",
            "message": {"id": "m_tail", "model": "m",
                "content": [{"type": "text", "text": "tail answer"}]}
        });
        let mut body = String::new();
        for line in [huge, padding, tail] {
            body.push_str(&line.to_string());
            body.push('\n');
        }
        assert!(
            body.len() as u64 > ora_session_store::MAX_LIST_SCAN_FILE_BYTES,
            "fixture must exceed the list scan window"
        );
        std::fs::write(directory.join("truncated-cwd.jsonl"), body).unwrap();

        let listed = fixture
            .runtime
            .block_on(
                fixture
                    .native()
                    .list(ora_contracts::ListNativeSessionsRequest {}),
            )
            .expect("list");
        let row = listed
            .sessions
            .iter()
            .find(|session| session.native_session_id == "truncated-cwd")
            .expect("truncated row");
        assert!(row.stats_truncated);
        assert_eq!(row.cwd, "");
        assert_eq!(row.created_at, None);
        assert!(row.updated_at.is_some());

        let truncated = fixture
            .resume(resume_request(
                "claude_code",
                "truncated-cwd",
                NativeResumeShell::Posix,
            ))
            .expect_err("truncated unknown cwd must fail closed");
        assert_eq!(
            truncated.classification(),
            ErrorClassification::InvalidRequest
        );
        assert!(
            truncated
                .to_string()
                .contains("exceeds the list scan window"),
            "truncated refusal must name the truncation: {truncated}"
        );
        assert!(
            !truncated
                .to_string()
                .contains("records no working directory"),
            "truncated unknown must not be reported as a real empty cwd: {truncated}"
        );
    }

    /// Listing, reading transcripts, and rendering resume commands leave Ora's session
    /// repository rows and binding history files unchanged: no Ora Session is created,
    /// modified, or bound by a native session read.
    ///
    /// The same queries run twice. The first pass installs no traps: an attempted write whose
    /// error is swallowed (for example `list()` logs an ownership projection failure and keeps
    /// rendering) still lands, so the before/after row and byte snapshots catch it. The second
    /// pass installs direct write traps (SQLite triggers that abort every session-row DML and a
    /// read-only binding history file that rejects appends): an attempted write that propagates
    /// its error now fails the query path, while the snapshots still catch writes the traps do
    /// not intercept.
    #[test]
    fn read_only_queries_do_not_write_ora_sessions_or_binding_history() {
        let fixture = Fixture::new();
        let owned_id = "11111111-2222-3333-4444-555555555555";
        let external_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fixture.write_claude_session(owned_id, "D:/plain/project");
        fixture.write_claude_session(external_id, "D:/plain/other");
        fixture.seed_session("session-1", "official/ora-space.claude", owned_id);

        let history_root = fixture.temporary.path().join("sessions");
        let history_path = ora_history::history_path(&history_root, "session-1").unwrap();

        let run_queries = || {
            let listed = fixture
                .runtime
                .block_on(
                    fixture
                        .native()
                        .list(ora_contracts::ListNativeSessionsRequest {}),
                )
                .expect("list");
            assert_eq!(listed.sessions.len(), 2);
            for id in [owned_id, external_id] {
                fixture
                    .runtime
                    .block_on(fixture.native().get_transcript(
                        ora_contracts::GetNativeTranscriptRequest {
                            harness: "claude_code".to_owned(),
                            native_session_id: id.to_owned(),
                            offset_entries: 0,
                            max_entries: 50,
                        },
                    ))
                    .expect("transcript");
            }
            fixture
                .resume(resume_request(
                    "claude_code",
                    external_id,
                    NativeResumeShell::Posix,
                ))
                .expect("external session stays resumable");
        };

        // First pass: no traps. Swallowed writes persist and show up in the snapshots.
        let sessions_before = fixture.repository().list_sessions().unwrap();
        let history_before = snapshot_tree(&history_root);
        run_queries();
        assert_eq!(
            fixture.repository().list_sessions().unwrap(),
            sessions_before,
            "native session reads must not create or mutate Ora Session rows"
        );
        assert_eq!(
            snapshot_tree(&history_root),
            history_before,
            "native session reads must not create, modify, or bind binding history"
        );

        // Second pass: trap session-row DML and binding history appends, then rerun the same
        // queries; writes that surface their errors now fail instead of passing quietly.
        let database = fixture.temporary.path().join("ora.sqlite3");
        {
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection
                .execute_batch(
                    "CREATE TRIGGER sessions_no_insert BEFORE INSERT ON sessions
                     BEGIN SELECT RAISE(ABORT, 'write trap: sessions insert'); END;
                     CREATE TRIGGER sessions_no_update BEFORE UPDATE ON sessions
                     BEGIN SELECT RAISE(ABORT, 'write trap: sessions update'); END;
                     CREATE TRIGGER sessions_no_delete BEFORE DELETE ON sessions
                     BEGIN SELECT RAISE(ABORT, 'write trap: sessions delete'); END;",
                )
                .unwrap();
            let workspace_id: String = connection
                .query_row(
                    "SELECT workspace_id FROM sessions WHERE id = 'session-1'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let insert_error = connection
                .execute(
                    "INSERT INTO sessions (id, workspace_id, agent_cli, agent_session_id, created_at, updated_at)
                     VALUES ('write-trap', ?1, 'official/ora-space.claude', 'id', 1, 1)",
                    rusqlite::params![workspace_id],
                )
                .unwrap_err()
                .to_string();
            assert!(insert_error.contains("write trap"), "{insert_error}");
            let update_error = connection
                .execute(
                    "UPDATE sessions SET title = 'trap' WHERE id = 'session-1'",
                    [],
                )
                .unwrap_err()
                .to_string();
            assert!(update_error.contains("write trap"), "{update_error}");
            let delete_error = connection
                .execute("DELETE FROM sessions WHERE id = 'session-1'", [])
                .unwrap_err()
                .to_string();
            assert!(delete_error.contains("write trap"), "{delete_error}");
        }

        let history_permissions = std::fs::metadata(&history_path).unwrap().permissions();
        let mut readonly = history_permissions.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&history_path, readonly).unwrap();
        let append_trap_enforced = std::fs::OpenOptions::new()
            .append(true)
            .open(&history_path)
            .is_err();
        assert!(
            append_trap_enforced || cfg!(unix),
            "the read-only binding history file must reject appends before the query"
        );
        if !append_trap_enforced {
            // A privileged host (root) can bypass file modes; keep the byte-snapshot check.
            eprintln!(
                "privileged host bypasses the read-only binding history trap; skipping the append positive control"
            );
        }

        let trapped_sessions_before = fixture.repository().list_sessions().unwrap();
        let trapped_history_before = snapshot_tree(&history_root);
        run_queries();
        std::fs::set_permissions(&history_path, history_permissions).unwrap();
        assert_eq!(
            fixture.repository().list_sessions().unwrap(),
            trapped_sessions_before,
            "native session reads must not create or mutate Ora Session rows"
        );
        assert_eq!(
            snapshot_tree(&history_root),
            trapped_history_before,
            "native session reads must not create, modify, or bind binding history"
        );
    }

    /// Captures every file under `root` and its exact bytes, or an empty map when the root has
    /// not been created.
    fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(base: &Path, current: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let Ok(entries) = std::fs::read_dir(current) else {
                return;
            };
            for entry in entries {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_dir() {
                    collect(base, &path, out);
                } else {
                    out.insert(
                        path.strip_prefix(base).unwrap().to_path_buf(),
                        std::fs::read(&path).unwrap(),
                    );
                }
            }
        }
        let mut files = BTreeMap::new();
        collect(root, root, &mut files);
        files
    }
}
