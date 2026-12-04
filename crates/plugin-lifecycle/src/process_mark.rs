//! Marks every process of one Agent plugin generation with `ORA_PLUGIN_PROCESS`, and ends those
//! still running after the generation ends.
//!
//! A generation is one launch of a plugin process. Its token reaches the Deno process, every
//! process the plugin starts directly (they inherit its environment) and every process it asks the
//! host to start, and descendants inherit it across `fork` and `execve` whatever process group or
//! session they move to. After the existing process-tree termination, a reclaim ends what still
//! carries the token: background jobs started with `&`, `nohup` or `setsid` that left the tree.
//! The same token also tells one session's processes from those a user started from a terminal on
//! the same provider session, which is why the agent runtime reads it back from the runtime.

use std::ffi::{OsStr, OsString};

/// The variable that carries a generation's token. Its value is not secret and not redacted.
pub const PLUGIN_PROCESS_ENV: &str = "ORA_PLUGIN_PROCESS";

/// Separates the tokens of nested launches inside one value, as environment marks do.
const SEPARATOR: char = ':';

/// Whether a host marks Agent plugin generations and reclaims their processes.
///
/// Desktop enables it. A host whose sessions already end every process of an attempt through its
/// own mark (Node) keeps it disabled, so its plugin processes do not carry `ORA_PLUGIN_PROCESS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentProcessReclaim {
    Enabled,
    Disabled,
}

/// The token of one generation: the host session id and the launch attempt, which together are
/// unique among the generations alive on the machine. Characters an environment mark cannot hold
/// are replaced, so the token is always usable.
pub(crate) fn generation_token(host_session_id: &str, attempt: u64) -> String {
    let session: String = host_session_id
        .chars()
        .map(|char| match char {
            SEPARATOR | '\0' | '=' => '-',
            other => other,
        })
        .collect();
    format!("{session}-{attempt}")
}

/// The value the generation's processes receive. A value inherited from an enclosing launch, such
/// as an Ora that itself runs inside another Ora's plugin tree, stays in front so that launch
/// still finds this one's processes.
pub(crate) fn generation_value(token: &str, inherited: Option<&OsStr>) -> String {
    match inherited.and_then(OsStr::to_str) {
        Some(inherited) if !inherited.is_empty() => format!("{inherited}{SEPARATOR}{token}"),
        Some(_) | None => token.to_string(),
    }
}

/// The value inherited from this host's own environment, if any.
pub(crate) fn inherited_value() -> Option<OsString> {
    std::env::var_os(PLUGIN_PROCESS_ENV)
}

/// Reads the clock process start times are measured in, where this host can reclaim processes
/// by their marks (Linux); `None` elsewhere, which leaves session-level reclaim off.
pub fn session_process_clock() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        match ora_utils::process::linux_boot_ticks() {
            Ok(ticks) => Some(ticks),
            Err(error) => {
                ora_logging::ora_warn!(
                    error = %error,
                    "process clock unreadable; session processes will not be reclaimed"
                );
                None
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// One provider session registration's processes: they carry the generation's token in
/// `ORA_PLUGIN_PROCESS` and the provider session id in the agent's declared variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionProcesses {
    /// The agent plugin's canonical id, for logs.
    pub plugin_id: String,
    pub generation_mark: String,
    pub session_mark_env: String,
    pub provider_session_id: String,
    /// [`session_process_clock`] read just before the registration's attach request.
    pub registration_started: u64,
}

/// Ends what one provider session registration left running: processes of this host's user that
/// carry both marks and started after the registration did, with what they started. Bounded by a
/// five-second budget, time queued behind other reclaims included; every problem is only logged.
pub async fn reclaim_session_processes(processes: SessionProcesses) {
    #[cfg(target_os = "linux")]
    reclaim::session(processes).await;
    #[cfg(not(target_os = "linux"))]
    let _ = processes;
}

/// Ends, on Linux, the processes of one generation that outlived its process-tree termination.
#[cfg(target_os = "linux")]
pub(crate) mod reclaim {
    use super::PLUGIN_PROCESS_ENV;
    use ora_logging::{ora_debug, ora_warn};
    use ora_utils::process::{EnvironmentMark, MarkScope, linux_boot_ticks};
    use std::time::Duration;

    /// How long one plugin-level reclaim may take, time spent queued included.
    const BUDGET: Duration = Duration::from_secs(5);

    /// The scope of one generation, read just before its process starts, and kept for the
    /// application's exit until the generation's own reclaim ran.
    pub(crate) struct GenerationScope {
        scope: MarkScope,
        _kept: ora_process::KeptScope,
    }

    impl GenerationScope {
        /// Records the processes the generation may claim: those carrying `token` that start from
        /// now on and belong to this host's user. `None`, with a warning, when the clock or the
        /// token cannot be used; the generation then simply is not reclaimed.
        pub(crate) fn begin(plugin_id: &str, token: &str) -> Option<Self> {
            let scope = EnvironmentMark::new(PLUGIN_PROCESS_ENV, token)
                .and_then(|mark| Ok(MarkScope::new(mark, linux_boot_ticks()?, current_user())));
            match scope {
                Ok(scope) => {
                    let scope = scope.scope_user_only();
                    Some(Self {
                        _kept: ora_process::keep_for_exit(scope.clone()),
                        scope,
                    })
                }
                Err(error) => {
                    ora_warn!(
                        plugin_id = %plugin_id,
                        error = %error,
                        "plugin generation cannot be reclaimed by its process mark"
                    );
                    None
                }
            }
        }

        /// Ends what still carries the generation's token. Failures and timeouts are only
        /// reported: the generation has ended either way.
        pub(crate) async fn reclaim(self, plugin_id: &str) {
            let began = std::time::Instant::now();
            match ora_process::reclaim_marked(self.scope, BUDGET).await {
                Some(report) if ora_process::reclaim_completed(&report) && report.resumed == 0 => {
                    ora_debug!(
                        plugin_id = %plugin_id,
                        claimed = report.claimed,
                        elapsed_ms = began.elapsed().as_millis(),
                        "plugin generation processes reclaimed"
                    );
                }
                Some(report) => {
                    ora_warn!(
                        plugin_id = %plugin_id,
                        claimed = report.claimed,
                        resumed = report.resumed,
                        end = ?report.end,
                        elapsed_ms = began.elapsed().as_millis(),
                        "plugin generation reclaim did not finish cleanly"
                    );
                }
                None => {
                    ora_warn!(plugin_id = %plugin_id, "plugin generation reclaim could not run");
                }
            }
        }
    }

    /// Ends one session registration's processes (see [`super::reclaim_session_processes`]).
    pub(super) async fn session(processes: super::SessionProcesses) {
        let super::SessionProcesses {
            plugin_id,
            generation_mark,
            session_mark_env,
            provider_session_id,
            registration_started,
        } = processes;
        // A provider session id that is empty or holds `:` or NUL cannot be a whole token, so
        // nothing could be matched safely by it.
        let scope = EnvironmentMark::new(PLUGIN_PROCESS_ENV, generation_mark).and_then(|mark| {
            Ok(MarkScope::new(mark, registration_started, current_user())
                .requiring(EnvironmentMark::new(session_mark_env, provider_session_id)?)
                .scope_user_only())
        });
        let scope = match scope {
            Ok(scope) => scope,
            Err(error) => {
                ora_warn!(
                    plugin_id = %plugin_id,
                    error = %error,
                    "session processes cannot be reclaimed by their marks"
                );
                return;
            }
        };
        let began = std::time::Instant::now();
        match ora_process::reclaim_marked(scope, BUDGET).await {
            Some(report) if ora_process::reclaim_completed(&report) && report.resumed == 0 => {
                ora_debug!(
                    plugin_id = %plugin_id,
                    claimed = report.claimed,
                    elapsed_ms = began.elapsed().as_millis(),
                    "session processes reclaimed"
                );
            }
            Some(report) => {
                ora_warn!(
                    plugin_id = %plugin_id,
                    claimed = report.claimed,
                    resumed = report.resumed,
                    end = ?report.end,
                    elapsed_ms = began.elapsed().as_millis(),
                    "session process reclaim did not finish cleanly"
                );
            }
            None => {
                ora_warn!(plugin_id = %plugin_id, "session process reclaim could not run");
            }
        }
    }

    /// The effective user this host runs as.
    pub(crate) fn current_user() -> u32 {
        // SAFETY: geteuid only reads this process's credentials.
        unsafe { libc::geteuid() }
    }
}

#[cfg(test)]
mod tests {
    use super::{generation_token, generation_value};
    use pretty_assertions::assert_eq;
    use std::ffi::OsStr;

    /// Tokens never carry a separator, and an inherited value stays in front of this launch's.
    #[test]
    fn generation_values_nest_behind_an_inherited_one() {
        let token = generation_token("host:session\0=id", 7);
        assert_eq!(
            (
                token.clone(),
                generation_value(&token, None),
                generation_value(&token, Some(OsStr::new(""))),
                generation_value(&token, Some(OsStr::new("outer"))),
            ),
            (
                "host-session--id-7".to_string(),
                "host-session--id-7".to_string(),
                "host-session--id-7".to_string(),
                "outer:host-session--id-7".to_string(),
            )
        );
    }
}
