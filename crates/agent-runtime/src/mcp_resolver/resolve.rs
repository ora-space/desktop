//! Pure Session MCP resolver: Effective MCP Set → ACP `mcpServers` + secret-free revision.

use super::member::{EligibleMcpMember, effective_members};
use super::{
    AgentSessionMcpCapabilities, SessionMcpCatalog, SessionMcpConfigurationSource, SessionMcpError,
    SessionMcpMemberRevision, SessionMcpRevision, SessionMcpSelection, SessionMcpSnapshot,
    SessionMcpTransportKind,
};
use agent_client_protocol_schema::v1::{
    EnvVariable, HttpHeader, McpServer, McpServerHttp, McpServerStdio,
};
use ora_plugin_config::{
    CompiledMcpConfiguration, McpArgument, McpTransport, McpValueExpression,
    ResolveMcpBindingError, ResolvedMcpArgument, ResolvedMcpTransport, resolve_mcp_transport,
};
use ora_utils::path::CanonicalPathRoot;
use std::collections::BTreeSet;
use std::path::Path;

const MAX_REVISION_RETRIES: usize = 3;

/// Builds the secret-free Desired revision without producing ACP payloads.
///
/// Prompt admission and wakeup paths use this so Setting values never enter digest comparison.
pub fn resolve_session_mcp_revision(
    catalog: &impl SessionMcpCatalog,
    configurations: &impl SessionMcpConfigurationSource,
    selection: &SessionMcpSelection,
) -> Result<SessionMcpRevision, SessionMcpError> {
    let selected = effective_members(catalog, configurations, selection)?;
    Ok(revision_from_selected(&selected))
}

/// Resolves one complete, ordered Session MCP Snapshot for a single ACP setup or refresh.
///
/// The function is side-effect free. If any selected member's package version or configuration
/// revision changes while it runs, it regenerates the whole Snapshot rather than splicing
/// revisions. A remaining mismatch fails closed so a partial `mcpServers` list is never returned.
pub fn resolve_session_mcp(
    catalog: &impl SessionMcpCatalog,
    configurations: &impl SessionMcpConfigurationSource,
    cwd: &Path,
    capabilities: AgentSessionMcpCapabilities,
    selection: &SessionMcpSelection,
) -> Result<SessionMcpSnapshot, SessionMcpError> {
    for _ in 0..MAX_REVISION_RETRIES {
        let selected = effective_members(catalog, configurations, selection)?;
        let snapshot = build_snapshot(&selected, cwd, capabilities)?;
        let current = effective_members(catalog, configurations, selection)?;
        if identities_match(&selected, &current) {
            return Ok(snapshot);
        }
    }
    Err(SessionMcpError::RevisionChanged { plugin_id: None })
}

/// Compares identities without ever hashing runtime values.
fn identities_match(left: &[EligibleMcpMember], right: &[EligibleMcpMember]) -> bool {
    revision_from_selected(left) == revision_from_selected(right)
}

/// Describes the whole ordered set using package and configuration identities only.
fn revision_from_selected(selected: &[EligibleMcpMember]) -> SessionMcpRevision {
    SessionMcpRevision::new(
        selected
            .iter()
            .map(|member| SessionMcpMemberRevision {
                plugin_id: member.candidate.plugin_id.clone(),
                package_version: member.candidate.version.clone(),
                configuration_revision: member.configuration_revision,
                transport: match member.candidate.configuration.transport {
                    ora_plugin_config::McpTransport::Stdio(_) => SessionMcpTransportKind::Stdio,
                    ora_plugin_config::McpTransport::Http(_) => SessionMcpTransportKind::Http,
                },
            })
            .collect(),
    )
}

/// Maps every selected member into ACP servers, failing the whole Snapshot if one member cannot.
fn build_snapshot(
    selected: &[EligibleMcpMember],
    cwd: &Path,
    capabilities: AgentSessionMcpCapabilities,
) -> Result<SessionMcpSnapshot, SessionMcpError> {
    if !selected.is_empty() && !capabilities.load_session {
        return Err(SessionMcpError::LoadCapabilityMissing);
    }
    let mut servers = Vec::with_capacity(selected.len());
    for member in selected {
        servers.push(map_member(member, cwd, capabilities)?);
    }
    // The raw `String` Setting values drive redaction (ADR D4): only the settings a transport
    // actually references (args/env/url/headers) are registered, keeping the original text rather
    // than a rendered `Bearer <token>` payload and excluding unbound settings that were never sent.
    let redactable_values = selected
        .iter()
        .flat_map(|member| {
            referenced_setting_ids(&member.candidate.configuration)
                .into_iter()
                .filter_map(|id| match member.values.get(&id) {
                    Some(ora_plugin_config::SettingValue::String(value)) => Some(value.clone()),
                    _ => None,
                })
        })
        .collect();
    Ok(SessionMcpSnapshot::new(
        servers,
        revision_from_selected(selected),
        redactable_values,
    ))
}

/// Collects the Setting IDs a compiled MCP configuration references in its transport bindings, so
/// only bound values are registered for redaction (ADR D4).
fn referenced_setting_ids(configuration: &CompiledMcpConfiguration) -> BTreeSet<String> {
    let expressions: Vec<&McpValueExpression> = match &configuration.transport {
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
    expressions
        .into_iter()
        .filter_map(|expression| match expression {
            McpValueExpression::Setting { id, .. } => Some(id.clone()),
            McpValueExpression::Literal(_) => None,
        })
        .collect()
}

/// Maps one validated member while keeping all failures free of runtime values.
fn map_member(
    member: &EligibleMcpMember,
    cwd: &Path,
    capabilities: AgentSessionMcpCapabilities,
) -> Result<McpServer, SessionMcpError> {
    let transport = match member.candidate.configuration.transport {
        ora_plugin_config::McpTransport::Stdio(_) => SessionMcpTransportKind::Stdio,
        ora_plugin_config::McpTransport::Http(_) => SessionMcpTransportKind::Http,
    };
    if transport == SessionMcpTransportKind::Http && !capabilities.http {
        return Err(SessionMcpError::HttpCapabilityMissing {
            plugin_id: member.candidate.plugin_id.clone(),
        });
    }
    let resolved = resolve_mcp_transport(&member.candidate.configuration, &member.values).map_err(
        |error| match error {
            ResolveMcpBindingError::MissingSetting { setting_id } => {
                SessionMcpError::SettingMissing {
                    plugin_id: member.candidate.plugin_id.clone(),
                    setting_id,
                    transport,
                }
            }
            ResolveMcpBindingError::IllegalRuntimeText { setting_id } => {
                SessionMcpError::IllegalRuntimeText {
                    plugin_id: member.candidate.plugin_id.clone(),
                    setting_id,
                    transport,
                }
            }
        },
    )?;
    let name = member.candidate.plugin_id.canonical();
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
                        if !cwd.is_absolute() {
                            return Err(SessionMcpError::WorkspaceCwdUnresolved {
                                plugin_id: member.candidate.plugin_id.clone(),
                            });
                        }
                        cwd.to_string_lossy().into_owned()
                    }
                });
            }
            Ok(McpServer::Stdio(
                McpServerStdio::new(name, command_path)
                    .args(mapped_args)
                    .env(
                        env.into_iter()
                            .map(|(env_name, value)| EnvVariable::new(env_name, value))
                            .collect(),
                    ),
            ))
        }
        ResolvedMcpTransport::Http { url, headers } => Ok(McpServer::Http(
            McpServerHttp::new(name, url.as_str()).headers(
                headers
                    .into_iter()
                    .map(|(header_name, value)| HttpHeader::new(header_name, value))
                    .collect(),
            ),
        )),
    }
}

/// Re-checks that the stdio command is still an ordinary file inside this exact package version.
pub fn revalidate_stdio_command(
    package_root: &Path,
    command: &ora_utils::path::PortableRelativePath,
    plugin_id: &ora_domain::PluginId,
) -> Result<std::path::PathBuf, SessionMcpError> {
    let not_in_package = || SessionMcpError::CommandNotInPackage {
        plugin_id: plugin_id.clone(),
    };
    let root = CanonicalPathRoot::new(package_root).map_err(|_| not_in_package())?;
    let resolved = root
        .resolve_existing(command)
        .map_err(|_| not_in_package())?;
    if !resolved.is_file() {
        return Err(not_in_package());
    }
    root.relative_path(&resolved)
        .map_err(|_| not_in_package())?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_resolver::{EligibleMcpMember, InstalledMcpCandidate};
    use ora_domain::PluginId;
    use ora_plugin_config::{McpHttpTransport, McpStdioTransport, SettingValue};
    use ora_utils::path::PortableRelativePath;
    use pretty_assertions::assert_eq;
    use semver::Version;
    use std::collections::BTreeMap;
    use url::Url;

    /// Only the settings a transport references are collected: a `--key=` prefix on the argument is
    /// irrelevant to the collected id, and literals, the workspace placeholder and unbound settings
    /// contribute nothing (ADR D4).
    #[test]
    fn referenced_setting_ids_collects_only_bound_settings() {
        let configuration = CompiledMcpConfiguration {
            schema_version: 1,
            settings: None,
            transport: McpTransport::Stdio(McpStdioTransport {
                command: PortableRelativePath::parse("server.cmd").expect("relative path"),
                args: vec![
                    McpArgument::Value(McpValueExpression::Setting {
                        id: "token".to_string(),
                        prefix: "--key=".to_string(),
                        suffix: String::new(),
                    }),
                    McpArgument::Value(McpValueExpression::Literal("static".to_string())),
                    McpArgument::WorkspaceContext,
                ],
                env: BTreeMap::from([(
                    "SERVER_TOKEN".to_string(),
                    McpValueExpression::Setting {
                        id: "token".to_string(),
                        prefix: String::new(),
                        suffix: String::new(),
                    },
                )]),
            }),
        };
        assert_eq!(
            referenced_setting_ids(&configuration),
            BTreeSet::from(["token".to_string()]),
        );
    }

    /// Builds one stdio member whose transport binds two distinct argument ids and one env id.
    fn stdio_member(root: &std::path::Path) -> EligibleMcpMember {
        let configuration = CompiledMcpConfiguration {
            schema_version: 1,
            settings: None,
            transport: McpTransport::Stdio(McpStdioTransport {
                command: PortableRelativePath::parse("server.cmd").expect("relative path"),
                args: vec![
                    McpArgument::Value(McpValueExpression::Setting {
                        id: "token".to_string(),
                        prefix: "Bearer ".to_string(),
                        suffix: String::new(),
                    }),
                    McpArgument::Value(McpValueExpression::Setting {
                        id: "region".to_string(),
                        prefix: String::new(),
                        suffix: String::new(),
                    }),
                ],
                env: BTreeMap::from([(
                    "SERVER_TOKEN".to_string(),
                    McpValueExpression::Setting {
                        id: "env_token".to_string(),
                        prefix: String::new(),
                        suffix: String::new(),
                    },
                )]),
            }),
        };
        EligibleMcpMember {
            candidate: InstalledMcpCandidate {
                plugin_id: PluginId::parse("official/example").expect("plugin id"),
                version: Version::new(1, 0, 0),
                package_root: root.to_path_buf(),
                configuration,
            },
            configuration_revision: 1,
            values: BTreeMap::from([
                (
                    "token".to_string(),
                    SettingValue::String("secret-token".to_string()),
                ),
                (
                    "region".to_string(),
                    SettingValue::String("us-east".to_string()),
                ),
                (
                    "env_token".to_string(),
                    SettingValue::String("env-secret".to_string()),
                ),
                (
                    "unbound".to_string(),
                    SettingValue::String("unbound-value".to_string()),
                ),
            ]),
        }
    }

    /// `build_snapshot` registers only the String values the transport actually binds: distinct args
    /// and env ids are all kept as their original text (a `Bearer ` prefix does not change the value),
    /// while an unbound setting never reaches the snapshot (ADR D4).
    #[test]
    fn build_snapshot_registers_only_bound_string_settings() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        std::fs::write(directory.path().join("server.cmd"), "").expect("write command");
        let snapshot = build_snapshot(
            &[stdio_member(directory.path())],
            directory.path(),
            AgentSessionMcpCapabilities::new(/*load_session*/ true, /*http*/ false),
        )
        .expect("build snapshot");
        assert_eq!(
            snapshot.redactable_values(),
            &[
                "env-secret".to_string(),
                "us-east".to_string(),
                "secret-token".to_string(),
            ],
        );
    }

    /// Http headers reference the same `Bearer ` prefixed setting, and the snapshot keeps the raw
    /// token text rather than the rendered header value.
    #[test]
    fn build_snapshot_registers_bound_header_settings() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let configuration = CompiledMcpConfiguration {
            schema_version: 1,
            settings: None,
            transport: McpTransport::Http(McpHttpTransport {
                url: Url::parse("https://mcp.example.test").expect("url"),
                headers: BTreeMap::from([(
                    "Authorization".to_string(),
                    McpValueExpression::Setting {
                        id: "token".to_string(),
                        prefix: "Bearer ".to_string(),
                        suffix: String::new(),
                    },
                )]),
            }),
        };
        let member = EligibleMcpMember {
            candidate: InstalledMcpCandidate {
                plugin_id: PluginId::parse("official/example").expect("plugin id"),
                version: Version::new(1, 0, 0),
                package_root: directory.path().to_path_buf(),
                configuration,
            },
            configuration_revision: 1,
            values: BTreeMap::from([
                (
                    "token".to_string(),
                    SettingValue::String("secret-token".to_string()),
                ),
                (
                    "unbound".to_string(),
                    SettingValue::String("unbound-value".to_string()),
                ),
            ]),
        };
        let snapshot = build_snapshot(
            &[member],
            directory.path(),
            AgentSessionMcpCapabilities::new(/*load_session*/ true, /*http*/ true),
        )
        .expect("build snapshot");
        assert_eq!(snapshot.redactable_values(), &["secret-token".to_string()],);
    }
}
