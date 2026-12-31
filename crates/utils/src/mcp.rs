//! Domain-free MCP client handshake used for bounded health probes.
//!
//! This module speaks MCP over stdio (newline-delimited JSON-RPC) and Streamable HTTP. It
//! performs only `initialize`, `notifications/initialized`, and `tools/list`, then tears the
//! connection down. Callers own identity, caching, and product error codes; this crate returns
//! transport-level failure kinds without Ora domain vocabulary, never copies OS or HTTP response
//! text into `ProbeError`, and optionally captures bounded stdio diagnostics for operator logs.

mod http;
mod protocol;
mod stdio;
#[cfg(windows)]
mod windows_job;

#[cfg(test)]
mod tests;

pub use http::probe_http;
pub use protocol::{
    DEFAULT_PROBE_TIMEOUT, MAX_STDERR_BYTES, ProbeDiagnostics, ProbeError, ProbeFailure,
    ProbeOperation, ProbePhase, ProbeTransport,
};
pub use stdio::handshake as probe_stdio_handshake;
pub use stdio::{probe_stdio, probe_stdio_with_diagnostics};

use std::time::Duration;

/// Runs one bounded MCP handshake for the given transport.
///
/// Success means `initialize` and `tools/list` both completed within `timeout`. Cleanup can
/// finish later, including best-effort HTTP session deletion. A successful stdio probe
/// has confirmed its child process was reaped before returning. Failure kinds are stable
/// classifications suitable for mapping into product error codes.
pub async fn probe(transport: ProbeTransport, timeout: Duration) -> Result<(), ProbeError> {
    probe_with_diagnostics(transport, timeout)
        .await
        .map_err(|failure| failure.error)
}

/// Runs one bounded MCP handshake and retains transport-level diagnostics on stdio failures.
///
/// Callers remain responsible for redacting any secrets before writing diagnostics to operator
/// logs and for keeping diagnostics out of public DTOs, events, and UI state.
pub async fn probe_with_diagnostics(
    transport: ProbeTransport,
    timeout: Duration,
) -> Result<(), ProbeFailure> {
    match transport {
        ProbeTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => probe_stdio_with_diagnostics(command, args, env, cwd, timeout).await,
        ProbeTransport::Http { url, headers } => {
            probe_http(url, headers, timeout)
                .await
                .map_err(|error| ProbeFailure {
                    error,
                    diagnostics: None,
                })
        }
    }
}
