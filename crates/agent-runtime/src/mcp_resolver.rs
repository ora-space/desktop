//! Pure Session MCP selection and ACP mapping shared by Desktop and Node hosts.
mod error;
mod member;
mod ports;
mod resolve;

use crate::{
    AgentSessionMcpCapabilities, SessionMcpMemberRevision, SessionMcpRevision, SessionMcpSnapshot,
    SessionMcpTransportKind,
};
use agent_client_protocol_schema::v1::McpServer;
pub use error::{SessionMcpError, SessionMcpErrorCode};
pub use member::{EligibleMcpMember, effective_members, find_eligible_member};
use ora_domain::SessionMcpSelection;
pub use ports::{
    InstalledMcpCandidate, McpConfigurationEligibility, SessionMcpCatalog,
    SessionMcpConfigurationSource,
};
pub use resolve::{resolve_session_mcp, resolve_session_mcp_revision, revalidate_stdio_command};

/// Collects the runtime values to redact before delivering one Session MCP setup: the raw `String`
/// Setting values of the selected plugin MCP members, plus the url and header values of host-owned
/// servers (ADR D4). Rendered stdio args/env are omitted because their raw Setting values are
/// already covered above and their literals are fixed, non-secret transport text.
pub(super) fn redactable_mcp_values(
    snapshot: &SessionMcpSnapshot,
    host_servers: &[McpServer],
) -> Vec<String> {
    let mut values = snapshot.redactable_values().to_vec();
    for server in host_servers {
        match server {
            McpServer::Http(http) => {
                values.push(http.url.clone());
                values.extend(http.headers.iter().map(|header| header.value.clone()));
            }
            McpServer::Sse(sse) => {
                values.push(sse.url.clone());
                values.extend(sse.headers.iter().map(|header| header.value.clone()));
            }
            // Stdio host servers and new transports carry no additional url/header secrets.
            _ => {}
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{HttpHeader, McpServerHttp};
    use pretty_assertions::assert_eq;

    /// The snapshot's raw String values and host http url/headers are collected for redaction; a
    /// stdio host server contributes nothing (ADR D4).
    #[test]
    fn redactable_mcp_values_collects_string_values_and_host_url_headers() {
        let snapshot = SessionMcpSnapshot::new(
            Vec::new(),
            SessionMcpRevision::default(),
            vec!["raw-setting-token".to_string()],
        );
        let host = vec![McpServer::Http(
            McpServerHttp::new("workflow".to_string(), "https://example.test/complete").headers(
                vec![HttpHeader::new("Authorization", "Bearer header-secret")],
            ),
        )];
        assert_eq!(
            redactable_mcp_values(&snapshot, &host),
            vec![
                "raw-setting-token".to_string(),
                "https://example.test/complete".to_string(),
                "Bearer header-secret".to_string(),
            ],
        );
    }
}
