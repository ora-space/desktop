//! What agents pass to the tools. Unknown names are refused, so that a made-up argument such as
//! another server is not silently ignored.

use ora_remote_protocol::{OperationId, TextPosition};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Read {
    pub(crate) path: String,
    pub(crate) start_line: Option<u64>,
    pub(crate) max_lines: Option<u32>,
    pub(crate) continue_from: Option<Continuation>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Search {
    pub(crate) mode: SearchMode,
    pub(crate) pattern: String,
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) globs: Vec<String>,
    #[serde(default)]
    pub(crate) ignore_case: bool,
    #[serde(default)]
    pub(crate) include_ignored: bool,
    #[serde(default)]
    pub(crate) skip: u64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SearchMode {
    Content,
    Files,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    pub(crate) path: String,
    pub(crate) old_text: String,
    pub(crate) new_text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Write {
    pub(crate) path: String,
    pub(crate) content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exec {
    pub(crate) command: String,
    pub(crate) directory: Option<String>,
    pub(crate) timeout_seconds: Option<u64>,
    #[serde(default)]
    pub(crate) background: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Wait {
    pub(crate) operation: OperationId,
    pub(crate) stdout_from: Option<u64>,
    pub(crate) stderr_from: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stop {
    pub(crate) operation: OperationId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoadSkill {
    pub(crate) skill_id: String,
}

/// Where a read goes on, written as `line:byte`. A line number alone would not do, because a very
/// long line is returned in several parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Continuation(pub(crate) TextPosition);

impl TryFrom<String> for Continuation {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.split_once(':')
            .and_then(|(line, byte)| {
                Some(Self(TextPosition {
                    line: line.parse().ok()?,
                    byte: byte.parse().ok()?,
                }))
            })
            .ok_or("continue_from must be a value returned by an earlier read")
    }
}

impl std::fmt::Display for Continuation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", self.0.line, self.0.byte)
    }
}

/// Reads the arguments of one tool. Agents may leave out an empty object.
pub(crate) fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    let arguments = match arguments {
        Value::Null => Value::Object(serde_json::Map::new()),
        arguments => arguments,
    };
    serde_json::from_value(arguments).map_err(|error| format!("invalid arguments: {error}"))
}
