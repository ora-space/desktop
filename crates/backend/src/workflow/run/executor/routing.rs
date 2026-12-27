//! Resolve the runner's preference before publishing a session or sending a prompt.
use super::*;
use ora_contracts::{AgentRuntimeStatus, AgentStatus, PublicError};

const CODE_AGENT: &str = "official/ora-space.codeagent";
pub(super) const AUTO: &str = "@auto";

/// An explicit choice gets first refusal. Defaults are distinct attempts only if needed.
fn candidates(
    statuses: Vec<AgentRuntimeStatus>,
    preferred: Option<&str>,
    requested: &str,
) -> Vec<String> {
    let mut agents: Vec<_> = statuses
        .into_iter()
        .filter(|entry| {
            entry.agent_ref == CODE_AGENT
                || (entry.agent_ref == requested && entry.status != AgentStatus::Failing)
                || matches!(entry.status, AgentStatus::Ready | AgentStatus::Starting)
        })
        .map(|entry| entry.agent_ref)
        .collect();
    agents.sort();
    agents.sort_by_key(|agent| (agent != CODE_AGENT, Some(agent.as_str()) != preferred));
    // An empty catalog must not synthesize a startup attempt for an absent provider.
    if requested != AUTO && agents.iter().any(|agent| agent == requested) {
        agents.insert(0, requested.to_owned());
    }
    agents
}

/// Fail closed on stale current values, including labels that merely contain another model ID.
fn active_model(
    options: &[agent_client_protocol_schema::v1::SessionConfigOption],
) -> Option<String> {
    let (_, select) = ora_agent_runtime::model_selector(options)?;
    let value = select.current_value.0.as_ref();
    if value.trim().is_empty() {
        return None;
    }
    let (_, matched) = super::session::match_model_value(options, "", value).ok()?;
    (matched == value).then_some(matched)
}

/// Prefer the provider default over catalog order.
fn alternative(models: &[ora_contracts::AgentModel]) -> Option<String> {
    models
        .iter()
        .filter(|model| !model.id.trim().is_empty())
        .min_by_key(|model| !model.default)
        .map(|model| model.id.clone())
}

/// Only bounded reason codes are persisted. Provider error prose can contain credentials.
#[derive(Default)]
pub(super) struct Route {
    skipped: Vec<serde_json::Value>,
    reason: Option<&'static str>,
}

impl Route {
    /// Record a candidate without retaining any provider configuration.
    fn skip(&mut self, agent: &str, reason: &str) {
        self.skipped
            .push(serde_json::json!({"agent":agent, "reason":reason}));
    }

    /// Normal automatic selection is silent, including when CodeAgent is not installed.
    pub(super) fn used_fallback(&self) -> bool {
        !self.skipped.is_empty()
    }

    /// Keep the original preference distinct from the admitted session.
    pub(super) fn evidence(&self, config: &AgentConfig) -> serde_json::Value {
        serde_json::json!({"requested":config.executor, "reason":self.reason.unwrap_or("unavailable"), "skipped":self.skipped})
    }
}

/// Preserve any destination that may have received a prompt during this retry budget.
pub(super) fn retry_binding(
    repository: &SqliteWorkflowRunEngineRepository,
    attempt: Option<&ora_domain::WorkflowNodeRun>,
    scope_id: &ora_domain::WorkflowScopeId,
    node: &WorkflowGraphNode,
    config: &AgentConfig,
) -> Result<Option<ora_application::AgentExecutor>, NodeExecutionError> {
    let chain =
        ora_application::retry_chain_from_payload(attempt.and_then(|row| row.payload.as_deref()));
    // A retry is not proof that the prior prompt had no effects. Once admitted,
    // every subsequent attempt in the same budget must retain the same destination.
    let mut pinned = None;
    if !chain.is_empty() {
        let history = repository.list_node_run_history_in_scope(scope_id)?;
        for id in &chain {
            let row = history
                .iter()
                .find(|row| row.node_id == node.id && row.id.as_ref() == id)
                .ok_or(NodeExecutionError::SessionBindingRejected)?;
            if row.session_id.is_some() {
                let previous = ora_application::AgentExecutor::from_attempt(row.payload.as_deref())
                    .unwrap_or_else(|| config.executor.clone());
                if previous.agent_cli == AUTO
                    || pinned.as_ref().is_some_and(|prior| prior != &previous)
                {
                    return Err(NodeExecutionError::SessionBindingRejected);
                }
                pinned = Some(previous);
            }
        }
    }

    Ok(pinned)
}

/// Resolve each candidate against its own handshake, never a stale editor catalog.
/// The loop ends before any attempt token, checkpoint, tool or user prompt exists.
#[allow(clippy::too_many_arguments)]
pub(super) async fn start_routed_session(
    route: &mut Route,
    runtime: &AgentRuntimeManager,
    config: &AgentConfig,
    workspace: &str,
    run_id: &ora_domain::WorkflowRunId,
    payload: &WorkflowRunPayload,
    pinned: Option<&ora_application::AgentExecutor>,
    capabilities: SessionHostCapabilities,
    driver: &mut super::loop_exit::DriverGuard,
) -> Result<(SessionId, String, Option<String>), NodeExecutionError> {
    let preference = pinned.unwrap_or(&config.executor);
    let preferred = payload.preferred_agent.as_deref().map(str::trim);
    let requested = resolve_agent_ref(preference.agent_cli.trim())?;
    let model = &preference.model_id;
    let missing = || NodeExecutionError::WorkflowModelNotFound {
        agent_ref: requested.clone(),
        model_id: model.clone(),
    };
    if model.trim().is_empty() || ((requested == AUTO) != (model == AUTO)) {
        return Err(missing());
    }
    let mut agents = candidates(
        runtime.agent_runtime_status().statuses,
        preferred,
        &requested,
    );
    if pinned.is_some() {
        agents = vec![requested.clone()];
    } else if preference.only_agent == Some(true) || payload.allow_agent_switch == Some(false) {
        let fixed = if requested == AUTO {
            preferred
        } else {
            Some(requested.as_str())
        };
        agents.retain(|agent| Some(agent.as_str()) == fixed);
    }
    if requested != AUTO && !agents.contains(&requested) {
        route.skip(&requested, "notReady");
    }
    let mut agents = agents.into_iter().enumerate().peekable();
    let mut last_failure = None;
    let mut unavailable = HashSet::new();
    while let Some((index, agent)) = agents.next() {
        if unavailable.contains(&agent) {
            continue;
        }
        if *driver.startup_cancellation().borrow() {
            return Err(NodeExecutionError::SessionBindingRejected);
        }
        let explicit = index == 0 && agent == requested;
        let target = if explicit {
            Some(model.clone())
        } else {
            // Discovery is a hint. Only the new session can confirm the current value.
            let request = ora_contracts::DiscoverAgentRequest::models_only(
                agent.clone(),
                workspace.to_owned(),
            );
            let mut cancellation = driver.startup_cancellation();
            if *cancellation.borrow_and_update() {
                return Err(NodeExecutionError::SessionBindingRejected);
            }
            let discovery = tokio::select! {
                _ = cancellation.changed() => return Err(NodeExecutionError::SessionBindingRejected),
                result = tokio::time::timeout(std::time::Duration::from_secs(5), runtime.discover_agent(request)) => result,
            };
            discovery
                .ok()
                .and_then(Result::ok)
                .and_then(|catalog| alternative(&catalog.models))
        };
        driver.mark_starting();
        let started = runtime
            .start_workflow_node_session_with_startup_cancellation(
                StartSessionRequest {
                    workspace_id: workspace.to_owned(),
                    agent_ref: agent.clone(),
                    model: target,
                },
                crate::session_setup::SessionMcpSelection::Explicit(
                    config
                        .mcps
                        .iter()
                        .filter(|mcp| mcp.enabled)
                        .map(|mcp| mcp.mcp_id.clone())
                        .collect(),
                ),
                capabilities,
                Some(driver.startup_cancellation()),
            )
            .await;
        let started = match started {
            Err(error) if error.is_workflow_start_cancelled() => {
                driver.mark_isolated();
                return Err(NodeExecutionError::SessionBindingRejected);
            }
            Err(error) if error.is_before_provider_session() => {
                driver.mark_isolated();
                // A missing transport belongs to this provider. A missing plugin or
                // incomplete configuration is shared by every candidate.
                let capability = match error.public_error() {
                    PublicError::SessionLoadUnsupported(_) => true,
                    PublicError::SessionMcpSetupFailed(params) => {
                        params.error_code
                            == ora_agent_runtime::SessionMcpErrorCode::HttpCapabilityMissing
                                .as_str()
                    }
                    _ => false,
                };
                route.skip(&agent, if capability { "capability" } else { "startup" });
                if capability
                    || ((agent != CODE_AGENT
                        || matches!(error.public_error(), PublicError::AgentNotInstalled(_)))
                        && !error.is_mcp_admission()
                        && matches!(
                            error.public_error(),
                            PublicError::AgentNotInstalled(_)
                                | PublicError::AgentRuntimeUnavailable(_)
                                | PublicError::AgentAuthenticationRequired(_)
                                | PublicError::AgentStartFailed(_)
                                | PublicError::AgentTimedOut(_)
                        ))
                {
                    last_failure = Some(NodeExecutionError::from(error));
                    unavailable.insert(agent);
                    continue;
                }
                return Err(error.into());
            }
            Err(error) => {
                route.skip(&agent, "startup");
                return Err(error.into());
            }
            Ok(started) => started,
        };
        let session_id = SessionId::new(started.session.id);
        if runtime.workflow_model_unconfirmed(&session_id) {
            route.skip(&agent, "startup");
            return Ok((session_id, agent, None));
        }
        if let Some(active) = active_model(&started.config_options)
            && (!explicit
                || active == *model
                || (pinned.is_none() && agents.peek().is_some_and(|(_, next)| *next == agent)))
        {
            if explicit && active != *model {
                route.skip(&agent, "model");
            }
            route.reason = Some(if pinned.is_some() {
                "retry"
            } else if explicit && active == *model {
                "explicit"
            } else if agent == CODE_AGENT {
                "code"
            } else if Some(agent.as_str()) == preferred {
                "personal"
            } else {
                "available"
            });
            return Ok((session_id, agent, Some(active)));
        }
        last_failure = Some(missing());
        route.skip(&agent, "model");
        // A stale current ID with a selector can still be corrected by discovery.
        if ora_agent_runtime::model_selector(&started.config_options).is_none()
            && agents.peek().is_some_and(|(_, next)| *next == agent)
        {
            agents.next();
        }
        if agents.peek().is_none() {
            // Let the owning driver report failure while its teardown fence remains live.
            return Ok((session_id, agent, None));
        }
        // Do not cross the provider boundary until the rejected session is provably retired.
        // Keep the original close request alive even if the user-facing wait expires.
        let owner = runtime.clone();
        let mut guard = driver.clone();
        let cleanup = tokio::spawn(async move {
            super::agent_node::cleanup_failed_session(&owner, &session_id, &mut guard, true).await
        });
        if !matches!(
            tokio::time::timeout(std::time::Duration::from_secs(5), cleanup).await,
            Ok(Ok(true))
        ) {
            driver.retain_failed_startup(run_id);
            return Err(missing());
        }
    }
    Err(last_failure.unwrap_or_else(missing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn discovery_prefers_the_declared_default_and_ignores_empty_ids() {
        let models = ["", "first", "preferred"].map(|id| ora_contracts::AgentModel {
            id: id.into(),
            display_name: id.into(),
            default: id != "first",
        });
        assert_eq!(alternative(&models), Some("preferred".into()));
        assert_eq!(alternative(&models[..2]), Some("first".into()));
        assert_eq!(alternative(&[]), None);
    }

    #[test]
    fn managed_startup_failure_cannot_silently_skip_to_personal() {
        let statuses = vec![
            AgentRuntimeStatus {
                agent_ref: "personal".into(),
                status: AgentStatus::Ready,
            },
            AgentRuntimeStatus {
                agent_ref: "official/ora-space.codeagent".into(),
                status: AgentStatus::Failing,
            },
        ];
        assert_eq!(
            candidates(statuses, Some("personal"), AUTO),
            ["official/ora-space.codeagent", "personal"]
        );
    }

    /// A filtered provider must not reappear just because the catalog has no alternatives.
    #[test]
    fn failing_explicit_provider_leaves_no_candidate_except_for_managed_admission() {
        let failing = |id: &str| AgentRuntimeStatus {
            agent_ref: id.into(),
            status: AgentStatus::Failing,
        };
        assert!(candidates(vec![failing("official/other")], None, "official/other").is_empty());
        // Managed startup errors must still reach the policy check.
        assert_eq!(
            candidates(vec![failing(CODE_AGENT)], None, AUTO),
            [CODE_AGENT]
        );
    }

    #[test]
    fn preserves_explicit_then_code_then_personal_then_catalog() {
        let statuses = [
            ("a", AgentStatus::Ready),
            ("b", AgentStatus::Starting),
            ("disabled", AgentStatus::Unavailable),
            ("dead", AgentStatus::Failing),
            ("official/ora-space.codeagent", AgentStatus::Ready),
        ]
        .into_iter()
        .map(|(id, status)| AgentRuntimeStatus {
            agent_ref: id.into(),
            status,
        })
        .collect::<Vec<_>>();
        assert_eq!(
            candidates(statuses.clone(), Some("b"), "a"),
            vec!["a", CODE_AGENT, "b", "a"]
        );
        assert_eq!(
            candidates(statuses.clone(), Some("b"), "disabled"),
            ["disabled", CODE_AGENT, "b", "a", "disabled"]
        );
        for choice in [AUTO, "dead", "missing"] {
            assert_eq!(
                candidates(statuses.clone(), Some("b"), choice),
                vec![CODE_AGENT, "b", "a"]
            );
        }
        assert!(candidates(Vec::new(), None, "unknown").is_empty());
        assert!(candidates(Vec::new(), None, AUTO).is_empty());
    }
}
