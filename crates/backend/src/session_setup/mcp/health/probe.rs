//! Binds one eligible MCP member onto the shared MCP probe transport and redacts failure logs.
//!
//! The binding uses `resolve_mcp_transport` — the same product Session setup interprets for ACP —
//! so the object a probe speaks to is the object that would be delivered, not a second
//! configuration parse of its own. Diagnostics returned by stdio probes are scrubbed against the
//! member's resolved Setting values before leaving the probe boundary.

use super::super::SessionMcpError;
use super::super::member::EligibleMcpMember;
use super::super::resolve::revalidate_stdio_command;
use ora_plugin_config::{
    McpArgument, McpTransport, McpValueExpression, ResolveMcpBindingError, ResolvedMcpArgument,
    ResolvedMcpTransport, SettingValue, resolve_mcp_transport,
};
use ora_plugin_runtime::Redactions;
use ora_utils::mcp::{ProbeDiagnostics, ProbeOperation, ProbePhase, ProbeTransport};
use std::collections::BTreeSet;
use std::path::Path;

/// Operator-log-only stdio diagnostics with known Setting values already redacted from stderr.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RedactedProbeDiagnostics {
    pub phase: Option<ProbePhase>,
    pub operation: Option<ProbeOperation>,
    pub io_error_kind: Option<String>,
    pub process_exited: Option<bool>,
    pub exit_code: Option<i32>,
    pub exit_code_hex: Option<String>,
    pub killed_by_host: Option<bool>,
    pub stderr_tail: Option<String>,
    pub stderr_truncated: bool,
}

/// Converts the same binding product Session setup uses into a probe transport.
///
/// Failures here are resolution problems (a missing Setting, a command that left the package).
/// They are not product Unhealthy codes from a completed handshake, so they are returned as the
/// setup diagnostic instead of being flattened into the health vocabulary.
pub(crate) fn bind_probe_transport(
    member: &EligibleMcpMember,
    cwd: Option<&Path>,
) -> Result<ProbeTransport, SessionMcpError> {
    let resolved = resolve_mcp_transport(&member.candidate.configuration, &member.values).map_err(
        |error| match error {
            ResolveMcpBindingError::MissingSetting { setting_id } => {
                SessionMcpError::SettingMissing {
                    plugin_id: member.candidate.plugin_id.clone(),
                    setting_id,
                    transport: member.transport_kind(),
                }
            }
            ResolveMcpBindingError::IllegalRuntimeText { setting_id } => {
                SessionMcpError::IllegalRuntimeText {
                    plugin_id: member.candidate.plugin_id.clone(),
                    setting_id,
                    transport: member.transport_kind(),
                }
            }
        },
    )?;
    match resolved {
        ResolvedMcpTransport::Stdio { command, args, env } => {
            let command_path = revalidate_stdio_command(
                &member.candidate.package_root,
                &command,
                &member.candidate.plugin_id,
            )?;
            let mut mapped_args = Vec::with_capacity(args.len());
            for argument in args {
                mapped_args.push(match argument {
                    ResolvedMcpArgument::Literal(value) => value,
                    ResolvedMcpArgument::WorkspaceContext => {
                        let Some(cwd) = cwd.filter(|path| path.is_absolute()) else {
                            return Err(SessionMcpError::WorkspaceCwdUnresolved {
                                plugin_id: member.candidate.plugin_id.clone(),
                            });
                        };
                        cwd.to_string_lossy().into_owned()
                    }
                });
            }
            Ok(ProbeTransport::Stdio {
                command: command_path,
                args: mapped_args,
                env,
                // The process working directory is not part of ACP delivery: workspace context is
                // an argv token, so the probe must not invent a different cwd for the process.
                cwd: None,
            })
        }
        ResolvedMcpTransport::Http { url, headers } => Ok(ProbeTransport::Http { url, headers }),
    }
}

/// Redacts all known Setting values and rendered Setting bindings from `diagnostics.stderr_tail`.
///
/// Fails closed on matcher build error by dropping `stderr_tail` rather than emitting unredacted
/// third-party output to operator logs.
pub(super) fn redact_probe_diagnostics(
    member: &EligibleMcpMember,
    diagnostics: ProbeDiagnostics,
) -> RedactedProbeDiagnostics {
    let exit_code_hex = diagnostics.exit_code_hex();
    let stderr_tail = diagnostics.stderr_tail.and_then(|mut tail| {
        let redactions = build_member_redactions(member)?;
        // A truncated ring tail can start inside a Setting value the matcher can no longer
        // recognize. Bound values never contain control characters, so dropping the first partial
        // line removes any such suffix; with no newline the whole tail is discarded.
        if diagnostics.stderr_truncated && !redactions.is_empty() {
            let line_start = tail.find('\n')? + 1;
            tail.drain(..line_start);
        }
        redactions.redact_text(&mut tail);
        Some(tail)
    });
    RedactedProbeDiagnostics {
        phase: diagnostics.phase,
        operation: diagnostics.operation,
        io_error_kind: diagnostics.io_error_kind.map(|kind| format!("{kind:?}")),
        process_exited: diagnostics.process_exited,
        exit_code: diagnostics.exit_code,
        exit_code_hex,
        killed_by_host: diagnostics.killed_by_host,
        stderr_tail,
        stderr_truncated: diagnostics.stderr_truncated,
    }
}

/// Builds a redaction matcher covering every non-empty Setting value for `member` in the same
/// runtime text form transport bindings use, as well as each rendered `prefix + value + suffix`
/// fragment. Bare booleans are excluded: `true`/`false` are not credentials and matching them
/// would erase ordinary words from diagnostic output.
fn build_member_redactions(member: &EligibleMcpMember) -> Option<Redactions> {
    let mut values = BTreeSet::new();
    // Include all non-empty Setting runtime values (strings, numbers, including short values below
    // the global plugin log threshold) so no Setting value can leak via a probe stderr snippet.
    for value in member.values.values() {
        let raw = value.as_runtime_text();
        // A bare `true`/`false` is no credential, and matching it would mangle ordinary output.
        if !matches!(value, SettingValue::Boolean(_)) && !raw.is_empty() {
            values.insert(raw);
        }
    }

    // Also include rendered Setting expressions (e.g. `Bearer <token>` or `--token=<value>`) so
    // prefix/suffix wrappers around a secret are collapsed into one `[REDACTED]` span.
    let expressions: Vec<&McpValueExpression> = match &member.candidate.configuration.transport {
        McpTransport::Stdio(transport) => transport
            .args
            .iter()
            .filter_map(|argument| match argument {
                McpArgument::Value(expression) => Some(expression),
                McpArgument::WorkspaceContext => None,
            })
            .chain(transport.env.values())
            .collect(),
        McpTransport::Http(transport) => transport.headers.values().collect(),
    };
    for expression in expressions {
        if let McpValueExpression::Setting { id, prefix, suffix } = expression
            && let Some(value) = member.values.get(id)
            && !matches!(value, SettingValue::Boolean(_))
        {
            let raw = value.as_runtime_text();
            if !raw.is_empty() && (!prefix.is_empty() || !suffix.is_empty()) {
                values.insert(format!("{prefix}{raw}{suffix}"));
            }
        }
    }

    Redactions::build(values).ok()
}
