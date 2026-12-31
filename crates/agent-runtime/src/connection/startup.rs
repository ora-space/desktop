//! Bringing one agent plugin up to an initialized ACP connection, and classifying why it failed.
//!
//! Separate from the supervisor loop because this is where a startup failure is judged worth
//! retrying or not; the loop only acts on that judgement.

use super::AgentAcpClient;
use crate::RuntimeError;
use crate::host::AgentAttach;
use crate::plugin_agent::{self, LaunchedPluginAgent, PluginAcpTransport, PluginAgentError};
use crate::suspend::{AgentProcess, stop_plugin_runtime};
use crate::{
    INITIALIZE_TIMEOUT, agent_not_installed, agent_start_failed, agent_timed_out, map_acp_error,
};
use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::AGENT_METHOD_NAMES;
use agent_client_protocol_schema::v1::{
    ClientCapabilities, ClientSessionCapabilities, Implementation, InitializeRequest,
    InitializeResponse, SessionConfigOptionsCapabilities,
};
use ora_acp::{AcpPeer, ReadEvent};
use ora_domain::PluginId;
use ora_plugin_lifecycle::{ConnectionError, RedactionRegistry};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::timeout;

/// Separates a startup failure worth retrying from one that can never succeed.
///
/// Almost every failure is retryable: an agent can be installed later, a crashed provider can come
/// back. A provider that does not implement the contract this host requires is different — it will
/// fail identically forever, so retrying only produces a warning every backoff interval and never
/// a working agent.
pub(super) enum StartFailure {
    Retryable(RuntimeError),
    Terminal(RuntimeError),
}

impl From<RuntimeError> for StartFailure {
    fn from(error: RuntimeError) -> Self {
        Self::Retryable(error)
    }
}

/// Holds everything one agent source produces before the ACP handshake runs.
struct StartedAgent<A: AgentAttach> {
    process: AgentProcess<A>,
    transport: PluginAcpTransport,
    messages: plugin_agent::PluginMessages,
    budget: crate::ingress::Budget,
}

/// One initialized agent process with the capabilities its ACP handshake reported.
pub(super) struct SharedProcess<A: AgentAttach> {
    pub process: AgentProcess<A>,
    pub budget: Option<crate::ingress::Budget>,
    pub client: AgentAcpClient,
    pub inbound: mpsc::UnboundedReceiver<ReadEvent>,
    pub load_session_supported: bool,
    pub http_mcp_supported: bool,
    pub steering_supported: bool,
    pub queue_safe: bool,
    pub image_prompt_supported: bool,
    pub list_session_supported: bool,
    pub close_session_supported: bool,
    pub delete_session_supported: bool,
    pub additional_directories_supported: bool,
}

/// Starts one agent in the neutral home directory and completes the ACP handshake.
///
/// The connection is only reported ready once ACP `initialize` has returned its capabilities, so
/// no caller can send a session request to a transport that is not yet carrying a live agent.
pub(super) async fn spawn_initialized_process<A: AgentAttach>(
    plugin_id: &PluginId,
    plugin_host: &Arc<A>,
    redactions: &RedactionRegistry,
    home_directory: &Path,
) -> Result<SharedProcess<A>, StartFailure> {
    let StartedAgent {
        process,
        transport,
        messages,
        budget,
    } = spawn_plugin_connection(plugin_id, plugin_host, redactions, home_directory).await?;
    let peer = AcpPeer::spawn(messages, transport);
    // Config options are only sent by agents that see the client advertise them,
    // so the model selector depends on this declaration. Boolean options stay
    // undeclared because Ora renders only select-style options today; claiming
    // support would invite payloads the client silently drops.
    let initialize = InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(
            ClientCapabilities::new().session(
                ClientSessionCapabilities::new()
                    .config_options(SessionConfigOptionsCapabilities::new()),
            ),
        )
        .client_info(Implementation::new("ora", env!("CARGO_PKG_VERSION")));
    let response = match timeout(
        INITIALIZE_TIMEOUT,
        peer.client
            .request::<_, InitializeResponse>(AGENT_METHOD_NAMES.initialize, &initialize),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            process.terminate_and_reap().await;
            return Err(StartFailure::Retryable(map_acp_error(error)));
        }
        Err(_) => {
            process.terminate_and_reap().await;
            return Err(StartFailure::Retryable(agent_timed_out(
                "agent initialization timed out",
            )));
        }
    };
    let (client, inbound) = peer.into_parts();
    Ok(SharedProcess {
        budget: Some(budget),
        process,
        client,
        inbound,
        steering_supported: supports_steering(&response),
        load_session_supported: response.agent_capabilities.load_session,
        http_mcp_supported: response.agent_capabilities.mcp_capabilities.http,
        // A successful stop reason must exclude adapter failures before unattended chaining.
        queue_safe: response
            .agent_info
            .as_ref()
            .is_some_and(|info| supports_follow_ups(&info.name, &info.version)),
        image_prompt_supported: response.agent_capabilities.prompt_capabilities.image,
        list_session_supported: response
            .agent_capabilities
            .session_capabilities
            .list
            .is_some(),
        close_session_supported: response
            .agent_capabilities
            .session_capabilities
            .close
            .is_some(),
        delete_session_supported: response
            .agent_capabilities
            .session_capabilities
            .delete
            .is_some(),
        additional_directories_supported: response
            .agent_capabilities
            .session_capabilities
            .additional_directories
            .is_some(),
    })
}

/// Attaches to one lifecycle-owned agent plugin and wires ACP over its notification channel.
async fn spawn_plugin_connection<A: AgentAttach>(
    plugin_id: &PluginId,
    plugin_host: &Arc<A>,
    redactions: &RedactionRegistry,
    home_directory: &Path,
) -> Result<StartedAgent<A>, StartFailure> {
    let attachment = plugin_host
        .attach_agent(plugin_id)
        .await
        .map_err(plugin_attach_error)?;
    let model_context = plugin_host.model_context();
    // The adapter token is delivered to the plugin in the start context; register it first so a
    // plugin that echoes it never persists it (ADR D2/D4).
    register_model_token(plugin_id, model_context.as_ref(), redactions);
    let LaunchedPluginAgent {
        runtime,
        messages,
        budget,
    } = match plugin_agent::attach(
        attachment,
        &plugin_id.canonical(),
        home_directory,
        env!("CARGO_PKG_VERSION"),
        model_context,
    )
    .await
    {
        Ok(launched) => launched,
        Err(error) => {
            stop_plugin_runtime(plugin_host.as_ref(), plugin_id).await;
            return Err(plugin_start_error(error));
        }
    };
    let transport = PluginAcpTransport::new(runtime.clone(), budget.clone());
    Ok(StartedAgent {
        process: AgentProcess {
            plugin_id: plugin_id.clone(),
            runtime,
            host: plugin_host.clone(),
        },
        transport,
        messages,
        budget,
    })
}

/// Registers the adapter token before it is delivered in the start context, so a plugin that echoes
/// it never persists it (ADR D2/D4).
fn register_model_token(
    plugin_id: &PluginId,
    model_context: Option<&ora_plugin_protocol::AgentModelContext>,
    redactions: &RedactionRegistry,
) {
    if let Some(context) = model_context {
        redactions.register(plugin_id, std::iter::once(context.token.clone()));
    }
}

/// Gate by adapter identity and the stable release line whose terminal reasons were tested.
/// New major versions must establish the same cancellation and failure semantics.
fn supports_follow_ups(name: &str, version: &str) -> bool {
    let Ok(actual) = semver::Version::parse(version) else {
        return false;
    };
    let minimum = match name {
        // 2.1.1 reports end_turn even for an upstream HTTP 400.
        "@agentclientprotocol/codex-acp" => semver::Version::new(2, 18, 0),
        "@agentclientprotocol/claude-agent-acp" => semver::Version::new(0, 89, 0),
        _ => return false,
    };
    actual.pre.is_empty() && actual.major == minimum.major && actual >= minimum
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_plugin_protocol::{
        AgentBoundModel, AgentModelConfiguration, AgentModelContext, AgentModelProtocol,
    };
    use ora_plugin_runtime::REDACTION_PLACEHOLDER;
    use pretty_assertions::assert_eq;

    #[test]
    fn follow_ups_require_verified_stable_adapter_lines() {
        let codex = "@agentclientprotocol/codex-acp";
        let claude = "@agentclientprotocol/claude-agent-acp";
        for (name, version) in [
            (codex, "2.19.0"),
            (codex, "2.18.0"),
            (claude, "0.89.0"),
            (claude, "0.113.0"),
            (claude, "0.120.1"),
        ] {
            assert!(supports_follow_ups(name, version));
        }
        for (name, version) in [
            (codex, "2.1.1"),
            (codex, "2.17.9"),
            (codex, "3.0.0"),
            (claude, "0.88.9"),
            (claude, "0.121.0-beta.1"),
            (claude, "1.0.0"),
            ("other", "2.18.0"),
            (codex, "unknown"),
        ] {
            assert!(!supports_follow_ups(name, version));
        }
    }

    /// Builds a minimal model context whose token is the only field under test.
    fn model_context(token: &str) -> AgentModelContext {
        AgentModelContext {
            configuration: AgentModelConfiguration {
                plugin_id: "official/example".to_string(),
                plugin_version: "1.0.0".to_string(),
                target: "adapter".to_string(),
                package_sha256: "sha".to_string(),
                schema_version: 1,
                declaration_fingerprint: "fp".to_string(),
                adapter_version: 1,
                configuration_revision: 1,
                settings_json: "{}".to_string(),
                protocol: AgentModelProtocol::OpenaiCompletions,
                model: AgentBoundModel {
                    id: "m1".to_string(),
                    name: "Model".to_string(),
                    context_window: 1000,
                    max_tokens: 100,
                },
            },
            proxy_base_url: "https://example.test".to_string(),
            token: token.to_string(),
        }
    }

    /// The adapter token is registered before delivery so a plugin echo never persists it.
    #[test]
    fn register_model_token_registers_the_token_before_delivery() {
        let registry = RedactionRegistry::default();
        let plugin_id = PluginId::parse("official/example").expect("plugin id");
        let receiver = registry.begin_generation(&plugin_id, 1);
        register_model_token(
            &plugin_id,
            Some(&model_context("sentinel-token")),
            &registry,
        );
        let mut text = "sentinel-token".to_string();
        receiver.borrow().redact_text(&mut text);
        assert_eq!(text, REDACTION_PLACEHOLDER);
    }

    /// Without a model context (the legacy route) nothing is registered.
    #[test]
    fn register_model_token_registers_nothing_without_a_context() {
        let registry = RedactionRegistry::default();
        let plugin_id = PluginId::parse("official/example").expect("plugin id");
        let receiver = registry.begin_generation(&plugin_id, 1);
        register_model_token(&plugin_id, None, &registry);
        assert!(receiver.borrow().is_empty());
    }
}

/// Maps a lifecycle refusal to start a plugin onto the supervisor's retry classification.
///
/// An uninstalled plugin is reported like a missing CLI so the supervisor retries without noisy
/// logging while package discovery catches up.
pub(super) fn plugin_attach_error(error: ConnectionError) -> StartFailure {
    match error {
        ConnectionError::NotFound | ConnectionError::NoProcess => StartFailure::Retryable(
            agent_not_installed("the plugin behind this agent is not available"),
        ),
        ConnectionError::Timeout => {
            StartFailure::Retryable(agent_timed_out("agent plugin start timed out"))
        }
        ConnectionError::Failed(_) | ConnectionError::NotReady | ConnectionError::NotRunning => {
            StartFailure::Retryable(agent_start_failed(error.to_string()))
        }
    }
}

/// Maps a plugin startup failure onto the supervisor's retry classification.
///
/// A plugin whose own agent process is not installed on this machine is an expected local
/// configuration, so it is reported exactly like an uninstalled plugin and retried without
/// logging: the user can install the CLI while Ora keeps running, and the next attempt picks it
/// up. A plugin that reports its own bundled agent as unusable is the opposite case — the same
/// package produces the same failure on every attempt — so it is abandoned like an unservable
/// contract rather than retried behind a quiet `agent_not_installed`.
pub(super) fn plugin_start_error(error: PluginAgentError) -> StartFailure {
    match error {
        PluginAgentError::AgentNotInstalled => StartFailure::Retryable(agent_not_installed(
            "the agent behind this plugin is not installed",
        )),
        PluginAgentError::AgentUnusable(detail) => {
            StartFailure::Terminal(agent_start_failed(detail))
        }
        PluginAgentError::ContractIncomplete(detail) => {
            StartFailure::Terminal(agent_start_failed(detail))
        }
        PluginAgentError::Failed(detail) => StartFailure::Retryable(agent_start_failed(detail)),
    }
}

/// The extension is optional even for known versions. Never infer it from a plugin id.
fn supports_steering(response: &InitializeResponse) -> bool {
    response
        .meta
        .as_ref()
        .and_then(|meta| meta.get("steering"))
        .and_then(|value| value.get("supported"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        && response
            .agent_info
            .as_ref()
            .is_some_and(|info| supports_follow_ups(&info.name, &info.version))
}

#[cfg(test)]
mod steering_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steering_requires_a_verified_version_and_explicit_capability() {
        for (name, version) in [
            ("@agentclientprotocol/codex-acp", "2.18.0"),
            ("@agentclientprotocol/claude-agent-acp", "0.89.0"),
            ("@agentclientprotocol/claude-agent-acp", "0.113.0"),
            ("@agentclientprotocol/claude-agent-acp", "0.120.1"),
        ] {
            let mut response = json!({"protocolVersion":1,"agentInfo":{"name":name,"version":version},"agentCapabilities":{}});
            let supports = |value: &serde_json::Value| {
                supports_steering(&serde_json::from_value(value.clone()).unwrap())
            };
            assert!(!supports(&response));
            for flag in [json!(false), json!("true"), json!(1), json!(null)] {
                response["_meta"] = json!({"steering":{"supported":flag}});
                assert!(!supports(&response));
            }
            response["_meta"] = json!({"steering":{"supported":true}});
            assert!(supports(&response));
            response["agentInfo"]["version"] = json!("other");
            assert!(!supports(&response));
            response["agentInfo"] = json!(null);
            assert!(!supports(&response));
        }
    }
}
