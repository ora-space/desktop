//! ACP session values the executor interprets: model selection and stop-reason labels.

use super::NodeExecutionError;
use agent_client_protocol_schema::v1::{
    SessionConfigOption, SessionConfigSelectOption, SessionConfigSelectOptions, StopReason,
};

/// Finds the model option and the value to select for the graph's `modelId`.
///
/// Matching follows the confirmed order: a `Model`-category select, falling back to the sole
/// select option; then an exact value match, then a label-contains match. No match fails the
/// node instead of silently using the CLI default.
pub(super) fn match_model_value(
    config_options: &[SessionConfigOption],
    agent_ref: &str,
    model_id: &str,
) -> Result<(String, String), NodeExecutionError> {
    let Some((id, select)) = ora_agent_runtime::model_selector(config_options) else {
        return Err(NodeExecutionError::WorkflowModelNotFound {
            agent_ref: agent_ref.to_string(),
            model_id: model_id.to_string(),
        });
    };
    let options: Vec<&SessionConfigSelectOption> = match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .collect(),
        // New option container shapes require an explicit selection policy before
        // workflow execution can choose a model from them.
        _ => {
            return Err(NodeExecutionError::WorkflowModelNotFound {
                agent_ref: agent_ref.to_string(),
                model_id: model_id.to_string(),
            });
        }
    };
    let matched = options
        .iter()
        .find(|option| option.value.0.as_ref() == model_id || option.name.contains(model_id));
    match matched {
        Some(option) => Ok((id.0.to_string(), option.value.0.to_string())),
        None => Err(NodeExecutionError::WorkflowModelNotFound {
            agent_ref: agent_ref.to_string(),
            model_id: model_id.to_string(),
        }),
    }
}

/// Renders an ACP stop reason as its snake-case label, matching the wire form persisted on the
/// node's completion payload.
pub(crate) fn stop_reason_label(reason: StopReason) -> String {
    match reason {
        StopReason::EndTurn => "end_turn".to_string(),
        StopReason::MaxTokens => "max_tokens".to_string(),
        StopReason::MaxTurnRequests => "max_turn_requests".to_string(),
        StopReason::Refusal => "refusal".to_string(),
        StopReason::Cancelled => "cancelled".to_string(),
        // A newer ACP stop reason has no label Ora can persist faithfully; the caller decides
        // whether to fall back to a failure.
        _ => "unknown".to_string(),
    }
}

/// Only the first non-interactive attempt can delegate one continuation to CodeAgent.
pub(super) fn workflow_recovery(
    agent: &str,
    retry: &ora_application::AgentRetryPolicy,
    interactive: bool,
    first: impl FnOnce() -> bool,
) -> ora_agent_runtime::WorkflowRecovery {
    use ora_agent_runtime::WorkflowRecovery::*;
    if agent != "official/ora-space.codeagent" {
        NotApplicable
    } else if retry.enabled && retry.max_retries > 0 && !interactive && first() {
        Allowed
    } else {
        Forbidden
    }
}

/// Before acceptance the original failure owns retry and routing. A confirmed
/// interactive cancellation is a terminal turn that must still park the session.
pub(super) fn opening_failure(
    recovery: ora_agent_runtime::WorkflowRecovery,
    accepted: bool,
    interactive: bool,
    stop: Option<&StopReason>,
    end: Option<ora_agent_runtime::PromptEndCause>,
    error: Option<NodeExecutionError>,
) -> Option<NodeExecutionError> {
    if accepted
        && recovery != ora_agent_runtime::WorkflowRecovery::NotApplicable
        && (stop.is_none() || (!interactive && stop == Some(&StopReason::Cancelled)))
        && !matches!(error, Some(NodeExecutionError::SessionBindingRejected))
    {
        let cause = error.or_else(|| {
            stop.is_none()
                .then_some(NodeExecutionError::SessionEndedWithoutStopReason)
        });
        Some(NodeExecutionError::AgentInterrupted {
            source: cause.map(Box::new),
            user_stopped: matches!(end, Some(ora_agent_runtime::PromptEndCause::UserStopped)),
        })
    } else {
        error
    }
}

/// A manual resume may have no retry markers. Ordinary positions need no extra
/// lookup. When the node also ran in another scope, compare logical Loop rounds.
pub(super) fn first_attempt(
    current: Option<&ora_domain::WorkflowNodeRun>,
    history: &[ora_domain::WorkflowNodeRun],
    repository: &ora_db::SqliteWorkflowRunEngineRepository,
) -> bool {
    let Some(row) = current else { return false };
    if !no_retry_marker(row.payload.as_deref()) {
        return false;
    }
    let mut found = false;
    for prior in history.iter().filter(|prior| {
        prior.run_id == row.run_id
            && prior.node_id == row.node_id
            && prior.iteration == row.iteration
    }) {
        if prior.scope_id != row.scope_id {
            return repository.is_only_attempt_at_position(row).unwrap_or(false);
        }
        if prior.id != row.id || found || prior.audit_fields.is_deleted {
            return false;
        }
        found = true;
    }
    found
}

/// Malformed history cannot establish eligibility for another continuation.
fn no_retry_marker(payload: Option<&str>) -> bool {
    let Some(raw) = payload else { return true };
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw).is_ok_and(|p| {
        !p.contains_key("retry_chain")
            && !p.contains_key("auto_retry")
            && !p.contains_key("retry_wait")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{
        SessionConfigId, SessionConfigKind, SessionConfigOptionCategory, SessionConfigSelect,
        SessionConfigValueId,
    };
    use pretty_assertions::assert_eq;

    /// No interruption wrapper may hide failures outside the accepted CodeAgent turn.
    #[test]
    fn opening_failure_respects_acceptance_and_provider() {
        use ora_agent_runtime::WorkflowRecovery::*;
        for (grant, accepted) in [(Allowed, false), (Forbidden, false), (NotApplicable, true)] {
            assert!(matches!(
                opening_failure(
                    grant,
                    accepted,
                    /*interactive*/ false,
                    /*stop*/ None,
                    /*end*/ None,
                    Some(NodeExecutionError::SessionEndedWithoutStopReason)
                ),
                Some(NodeExecutionError::SessionEndedWithoutStopReason)
            ));
        }
        assert!(
            opening_failure(
                Forbidden,
                /*accepted*/ true,
                /*interactive*/ true,
                Some(&StopReason::Cancelled),
                /*end*/ None,
                /*error*/ None
            )
            .is_none()
        );
        assert!(matches!(
            opening_failure(
                Forbidden,
                /*accepted*/ true,
                /*interactive*/ false,
                Some(&StopReason::Cancelled),
                /*end*/ None,
                /*error*/ None
            ),
            Some(NodeExecutionError::AgentInterrupted {
                user_stopped: false,
                ..
            })
        ));
    }

    /// Exercise each independent gate with a literal provider identity.
    #[test]
    fn recovery_grant_requires_every_gate() {
        use ora_agent_runtime::WorkflowRecovery::*;
        let code = "official/ora-space.codeagent";
        for (agent, enabled, max_retries, interactive, first, expected) in [
            (code, true, 1, false, true, Allowed),
            (code, false, 1, false, true, Forbidden),
            (code, true, 0, false, true, Forbidden),
            (code, true, 1, true, true, Forbidden),
            (code, true, 1, false, false, Forbidden),
            (
                "official/ora-space.opencode",
                true,
                1,
                false,
                true,
                NotApplicable,
            ),
        ] {
            let retry = ora_application::AgentRetryPolicy {
                enabled,
                max_retries,
                initial_delay_seconds: 0,
            };
            assert_eq!(
                workflow_recovery(agent, &retry, interactive, || first),
                expected
            );
        }
    }

    #[test]
    fn continuation_requires_unambiguous_no_retry_marker() {
        assert!(no_retry_marker(None));
        assert!(no_retry_marker(Some("{}")));
        for payload in [
            r#"{"retry_chain":["prior"]}"#,
            r#"{"retry_chain":null}"#,
            r#"{"auto_retry":null}"#,
            r#"{"retry_wait":{}}"#,
            "broken",
            "null",
        ] {
            assert!(!no_retry_marker(Some(payload)));
        }
    }

    #[test]
    fn interrupted_agent_allows_manual_resume_and_failure_routing() {
        let kind = NodeExecutionError::AgentInterrupted {
            source: None,
            user_stopped: false,
        }
        .into_failure_report()
        .kind;
        assert_eq!(kind.as_str(), "agent_interrupted");
        assert!(kind.can_route());
        assert!(!kind.inject_into_prompt());
        assert!(kind.resumable());
        assert!(!kind.auto_retry());
    }

    /// Builds one select option with a wire value and a display label.
    fn select_option(value: &str, name: &str) -> SessionConfigSelectOption {
        SessionConfigSelectOption::new(
            SessionConfigValueId::new(value.to_string()),
            name.to_string(),
        )
    }

    /// Builds one model-category selector around the given options.
    fn model_option(options: Vec<SessionConfigSelectOption>) -> SessionConfigOption {
        SessionConfigOption::new(
            SessionConfigId::new("model".to_string()),
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                SessionConfigValueId::new("current".to_string()),
                SessionConfigSelectOptions::Ungrouped(options),
            )),
        )
        .category(SessionConfigOptionCategory::Model)
    }

    #[test]
    fn match_model_value_prefers_exact_value_then_label() {
        let options = vec![
            select_option("fast", "Fast model"),
            select_option("deepseek/deepseek-v4-pro", "DeepSeek V4 Pro"),
        ];
        let config = vec![model_option(options)];
        assert_eq!(
            match_model_value(&config, "open_code", "deepseek/deepseek-v4-pro").unwrap(),
            ("model".to_string(), "deepseek/deepseek-v4-pro".to_string())
        );
        // A label-contains match also works (case-sensitive, per the confirmed model rule).
        assert_eq!(
            match_model_value(&config, "open_code", "DeepSeek").unwrap(),
            ("model".to_string(), "deepseek/deepseek-v4-pro".to_string())
        );
    }

    #[test]
    fn match_model_value_fails_when_no_option_matches() {
        let config = vec![model_option(vec![select_option("fast", "Fast model")])];
        assert!(matches!(
            match_model_value(&config, "open_code", "missing-model"),
            Err(NodeExecutionError::WorkflowModelNotFound { .. })
        ));
    }

    #[test]
    fn match_model_value_falls_back_to_the_lone_select() {
        let option = SessionConfigOption::new(
            SessionConfigId::new("model".to_string()),
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                SessionConfigValueId::new("smart".to_string()),
                SessionConfigSelectOptions::Ungrouped(vec![select_option("smart", "Smart")]),
            )),
        );
        assert_eq!(
            match_model_value(&[option], "open_code", "smart").unwrap(),
            ("model".to_string(), "smart".to_string())
        );
    }
}
