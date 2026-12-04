use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use ts_rs::TS;

/// Immutable capabilities published by a plugin after its registration is validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginRegistration {
    pub methods: HashSet<String>,
    pub emits: HashSet<String>,
    /// The environment variable an agent sets on every command it starts to that command's
    /// provider session id.
    pub session_mark_env: SessionMarkDeclaration,
}

/// What a registration said about the variable that marks an agent's commands with their session.
///
/// A declaration never fails the handshake: a plugin that names an unusable variable connects as
/// if it named none, and the host reports why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SessionMarkDeclaration {
    /// The registration carries no `sessionMarkEnv`.
    #[default]
    Undeclared,
    Declared(SessionMarkEnv),
    /// The registration carried a `sessionMarkEnv` that is not a usable name, for this reason.
    Rejected(String),
}

impl SessionMarkDeclaration {
    /// The usable variable name, if one was declared.
    pub fn declared(&self) -> Option<&SessionMarkEnv> {
        match self {
            Self::Declared(name) => Some(name),
            Self::Undeclared | Self::Rejected(_) => None,
        }
    }
}

/// A validated session mark variable name: ASCII letters, digits and underscores, not starting
/// with a digit, and outside the host's reserved `ORA_` namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMarkEnv(String);

impl SessionMarkEnv {
    /// Accepts a name that is the same variable on every platform and cannot shadow a host one.
    ///
    /// `ORA_` is refused whatever its case, because Windows matches variable names without case.
    pub fn parse(name: &str) -> Result<Self, String> {
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return Err("sessionMarkEnv must not be empty".to_string());
        };
        if !(first.is_ascii_alphabetic() || first == '_')
            || !chars.all(|char| char.is_ascii_alphanumeric() || char == '_')
        {
            return Err(format!(
                "sessionMarkEnv {name:?} must be ASCII letters, digits and underscores, not starting with a digit"
            ));
        }
        if name
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ORA_"))
        {
            return Err(format!(
                "sessionMarkEnv {name:?} uses the reserved ORA_ prefix"
            ));
        }
        Ok(Self(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Wire payload of the `ora/register` notification.
#[derive(Debug, Clone, Default, Deserialize, Serialize, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "registration.ts")]
pub struct PluginRegistrationParams {
    pub methods: Vec<String>,
    #[serde(default)]
    pub emits: Vec<String>,
    /// The environment variable an agent sets on every command it starts to that command's
    /// provider session id (ACP `sessionId`), so the host can end a session's background processes
    /// when the session ends. Only agent plugins use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_mark_env: Option<String>,
}

/// Parses a strict registration payload without losing duplicate method declarations.
///
/// Unknown legacy fields such as `effectResources` are ignored so plugins compiled against older
/// SDK versions still connect cleanly. An unusable `sessionMarkEnv` is kept as rejected rather
/// than failing the handshake.
pub fn parse_registration(params: Option<&Value>) -> Result<PluginRegistration, String> {
    let methods = parse_method_list(params, "methods")?
        .ok_or_else(|| "plugin registration is missing a methods array".to_string())?;
    let emits = parse_method_list(params, "emits")?.unwrap_or_default();
    let session_mark_env = match params.and_then(|params| params.get("sessionMarkEnv")) {
        None | Some(Value::Null) => SessionMarkDeclaration::Undeclared,
        Some(Value::String(name)) => match SessionMarkEnv::parse(name) {
            Ok(name) => SessionMarkDeclaration::Declared(name),
            Err(reason) => SessionMarkDeclaration::Rejected(reason),
        },
        Some(_) => SessionMarkDeclaration::Rejected("sessionMarkEnv must be a string".to_string()),
    };
    Ok(PluginRegistration {
        methods,
        emits,
        session_mark_env,
    })
}

/// Reads one optional registration array into a duplicate-free method set.
fn parse_method_list(
    params: Option<&Value>,
    field: &str,
) -> Result<Option<HashSet<String>>, String> {
    let Some(value) = params.and_then(|params| params.get(field)) else {
        return Ok(None);
    };
    let entries = value
        .as_array()
        .ok_or_else(|| format!("plugin registration field {field} must be an array"))?;
    let mut parsed = HashSet::with_capacity(entries.len());
    for entry in entries {
        let entry = entry
            .as_str()
            .filter(|entry| !entry.is_empty())
            .ok_or_else(|| {
                format!("plugin registration field {field} contains an invalid entry")
            })?;
        if !parsed.insert(entry.to_string()) {
            return Err(format!("plugin registered duplicate {field} entry {entry}"));
        }
    }
    Ok(Some(parsed))
}

/// Exports the registration DTO family into one TypeScript module.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    PluginRegistrationParams::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{SessionMarkDeclaration, SessionMarkEnv, parse_registration};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// The declared session mark name, or why it was refused, for one `sessionMarkEnv` value.
    fn declaration(value: serde_json::Value) -> Result<SessionMarkDeclaration, String> {
        parse_registration(Some(
            &json!({"methods": ["agent/start"], "sessionMarkEnv": value}),
        ))
        .map(|registration| registration.session_mark_env)
    }

    /// A valid name is declared; an absent, null, malformed or reserved one leaves the agent
    /// undeclared without failing the handshake.
    ///
    /// Evidence for specs/test-cases/node/agent-runtime/agent-background-process-reclaim.md
    /// "A Session Mark Declaration Degrades Safely".
    #[test]
    fn session_mark_declarations_degrade_instead_of_failing_the_handshake() -> Result<(), String> {
        let missing = parse_registration(Some(&json!({"methods": ["agent/start"]})))?;
        let rejected = |value| match declaration(value) {
            Ok(SessionMarkDeclaration::Rejected(_)) => true,
            Ok(SessionMarkDeclaration::Undeclared | SessionMarkDeclaration::Declared(_))
            | Err(_) => false,
        };
        assert_eq!(
            (
                missing.session_mark_env,
                declaration(json!(null))?,
                declaration(json!("OPENCODE_SESSION_ID"))?,
                declaration(json!("_x1"))?,
            ),
            (
                SessionMarkDeclaration::Undeclared,
                SessionMarkDeclaration::Undeclared,
                SessionMarkDeclaration::Declared(SessionMarkEnv::parse("OPENCODE_SESSION_ID")?),
                SessionMarkDeclaration::Declared(SessionMarkEnv::parse("_x1")?),
            )
        );
        assert_eq!(
            [
                json!(""),
                json!("1ABC"),
                json!("A-B"),
                json!("A=B"),
                json!("ÄBC"),
                json!("ORA_PLUGIN_PROCESS"),
                json!("ora_session"),
                json!(42),
                json!(["A"]),
            ]
            .map(rejected),
            [true; 9]
        );
        Ok(())
    }
}
