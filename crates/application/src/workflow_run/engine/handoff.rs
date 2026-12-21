//! Node handoff text rules shared by graph declaration, host tool submission and prompt use.
//!
//! One canonical rendering fixes the four section headings for a run's frozen locale so the
//! variable value, the persisted payload and a spilled file always describe the same text.

use ora_contracts::WorkflowRunLocale;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// Maximum inline length (Unicode scalar count) of the canonical handoff text and variable value.
pub const HANDOFF_INLINE_MAX_CHARS: usize = 1500;

/// Maximum allowed length (Unicode scalar count) of one submission's canonical text.
pub const HANDOFF_HARD_MAX_CHARS: usize = 10000;

/// Maximum declared length of `{node}.handoff` in the variable pool.
pub const HANDOFF_VARIABLE_MAX_LENGTH: usize = 1500;

/// The four required handoff sections submitted through the host tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSections {
    pub decisions: String,
    pub verified: String,
    pub dead_ends: String,
    pub assumptions: String,
}

/// Why one submitted handoff section was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HandoffSectionError {
    #[error("field {field} must contain non-whitespace text")]
    Empty { field: &'static str },
}

impl HandoffSections {
    /// Rejects empty or whitespace-only sections while preserving accepted content verbatim.
    pub fn validate(&self) -> Result<(), HandoffSectionError> {
        for (field, value) in [
            ("decisions", &self.decisions),
            ("verified", &self.verified),
            ("deadEnds", &self.dead_ends),
            ("assumptions", &self.assumptions),
        ] {
            if value.trim().is_empty() {
                return Err(HandoffSectionError::Empty { field });
            }
        }
        Ok(())
    }
}

/// Counts Unicode scalar values, the unit every handoff length limit uses.
pub fn handoff_char_count(text: &str) -> usize {
    text.chars().count()
}

/// Final settlement status of one attempt's handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    /// A legal submission was accepted for this attempt.
    Submitted,
    /// The tool was available but the attempt submitted no legal content.
    Missing,
    /// The agent connection does not support HTTP MCP, so the tool was not delivered.
    Unsupported,
}

/// Where an accepted submission's canonical text is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStorage {
    /// The canonical text fits the inline limit and is the variable value itself.
    Inline,
    /// The canonical text was written to a host-managed file; the variable holds a pointer.
    Spilled,
}

/// The durable per-attempt handoff observation persisted as `payload.handoff`.
///
/// `variable_value` is the exact string a successful completion writes to `{node}.handoff`;
/// readers that only need the public shape can ignore it.
///
/// Every optional field serializes even when absent. Parking merges the new payload into the
/// stored one with SQLite `json_patch`, which keeps keys a document omits, so a turn that submits
/// nothing would otherwise leave the previous turn's sections, storage, spill path and exclusion
/// reason under the new turn's name; an explicit `null` makes the merge drop the key instead
/// (ADR D2.5: a seal keeps only the winning submission and clears `spillPath`). `#[serde(default)]`
/// keeps reading rows written before this shape existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRecord {
    pub status: HandoffStatus,
    pub agent_cli: String,
    pub attempt: u32,
    pub attempt_id: String,
    #[serde(default)]
    pub storage: Option<HandoffStorage>,
    #[serde(default)]
    pub chars: Option<usize>,
    #[serde(default)]
    pub sections: Option<HandoffSections>,
    #[serde(default)]
    pub spill_path: Option<String>,
    #[serde(default)]
    pub variable_value: Option<String>,
    /// Non-sample reason (cancelled turn, crashed session, turn_unknown); excluded from U1.
    #[serde(default)]
    pub excluded_reason: Option<String>,
}

impl HandoffRecord {
    /// Builds the minimal record for an attempt that submitted nothing legal.
    pub fn missing(agent_cli: &str, attempt: u32, attempt_id: &str) -> Self {
        Self {
            status: HandoffStatus::Missing,
            agent_cli: agent_cli.to_string(),
            attempt,
            attempt_id: attempt_id.to_string(),
            storage: None,
            chars: None,
            sections: None,
            spill_path: None,
            variable_value: None,
            excluded_reason: None,
        }
    }

    /// Marks this observation as excluded from the U1 denominator with a diagnostic reason.
    pub fn with_excluded_reason(mut self, reason: impl Into<String>) -> Self {
        self.excluded_reason = Some(reason.into());
        self
    }

    /// Builds the record for an agent connection that does not support HTTP MCP.
    pub fn unsupported(agent_cli: &str, attempt: u32, attempt_id: &str) -> Self {
        Self {
            status: HandoffStatus::Unsupported,
            ..Self::missing(agent_cli, attempt, attempt_id)
        }
    }

    /// Returns the string a successful completion writes to `{node}.handoff`.
    pub fn variable_value(&self) -> Option<&str> {
        (self.status == HandoffStatus::Submitted)
            .then_some(self.variable_value.as_deref())
            .flatten()
    }
}

/// Renders the canonical handoff text with fixed localized headings and verbatim section bodies.
pub fn render_canonical_handoff(sections: &HandoffSections, locale: WorkflowRunLocale) -> String {
    let headings = match locale {
        WorkflowRunLocale::ZhCn => [
            "做了什么决定及为什么",
            "确认过什么",
            "试过但走不通的路",
            "还没验证的假设",
        ],
        WorkflowRunLocale::EnUs => [
            "Decisions made and why",
            "What was verified",
            "Dead ends tried",
            "Unverified assumptions",
        ],
    };
    format!(
        "## {}\n{}\n\n## {}\n{}\n\n## {}\n{}\n\n## {}\n{}",
        headings[0],
        sections.decisions,
        headings[1],
        sections.verified,
        headings[2],
        sections.dead_ends,
        headings[3],
        sections.assumptions
    )
}

/// Renders the short variable pointer used when the canonical text exceeds the inline limit.
pub fn render_handoff_pointer(path: &Path, locale: WorkflowRunLocale) -> String {
    let path = ora_utils::path::strip_verbatim_prefix(path)
        .display()
        .to_string();
    match locale {
        WorkflowRunLocale::ZhCn => format!(
            "交接说明已超过内联上限（{HANDOFF_INLINE_MAX_CHARS} 字符），未在此处截断；完整内容保存在以下文件，请按路径读取：\n{path}"
        ),
        WorkflowRunLocale::EnUs => format!(
            "This handoff exceeds the inline limit ({HANDOFF_INLINE_MAX_CHARS} characters) and was not truncated here. The full content is stored in this file; read it by path:\n{path}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn sections(
        decisions: &str,
        verified: &str,
        dead_ends: &str,
        assumptions: &str,
    ) -> HandoffSections {
        HandoffSections {
            decisions: decisions.to_string(),
            verified: verified.to_string(),
            dead_ends: dead_ends.to_string(),
            assumptions: assumptions.to_string(),
        }
    }

    /// Chinese and English canonical text keep the fixed order and verbatim bodies.
    #[test]
    fn canonical_text_uses_fixed_headings_in_each_locale() {
        let value = sections("选择方案 A", "测试通过", "无", "尚未验证并发");
        assert_eq!(
            render_canonical_handoff(&value, WorkflowRunLocale::ZhCn),
            "## 做了什么决定及为什么\n选择方案 A\n\n## 确认过什么\n测试通过\n\n## 试过但走不通的路\n无\n\n## 还没验证的假设\n尚未验证并发"
        );
        assert_eq!(
            render_canonical_handoff(&value, WorkflowRunLocale::EnUs),
            "## Decisions made and why\n选择方案 A\n\n## What was verified\n测试通过\n\n## Dead ends tried\n无\n\n## Unverified assumptions\n尚未验证并发"
        );
    }

    /// Empty or whitespace-only sections are rejected; explicit `无` is accepted.
    #[test]
    fn validates_each_section_after_trimming_whitespace() {
        assert!(sections("a", "b", "无", "c").validate().is_ok());
        assert_eq!(
            sections("  ", "b", "无", "c").validate(),
            Err(HandoffSectionError::Empty { field: "decisions" })
        );
        assert_eq!(
            sections("a", "b", "\n\t", "c").validate(),
            Err(HandoffSectionError::Empty { field: "deadEnds" })
        );
    }

    /// The pointer names the absolute file path and stays within the variable limit.
    #[test]
    fn pointer_text_names_the_path_without_truncating_the_body() {
        let path = Path::new("/data/sessions/node-handoffs/run-1/node-1/sub-1.md");
        let zh = render_handoff_pointer(path, WorkflowRunLocale::ZhCn);
        let en = render_handoff_pointer(path, WorkflowRunLocale::EnUs);
        assert!(zh.contains("/data/sessions/node-handoffs/run-1/node-1/sub-1.md"));
        assert!(en.contains("/data/sessions/node-handoffs/run-1/node-1/sub-1.md"));
        assert!(handoff_char_count(&zh) <= HANDOFF_INLINE_MAX_CHARS);
        assert!(handoff_char_count(&en) <= HANDOFF_INLINE_MAX_CHARS);
    }

    /// Length limits count Unicode scalars rather than UTF-8 bytes.
    #[test]
    fn char_count_counts_scalars() {
        assert_eq!(handoff_char_count("界a"), 2);
        assert_eq!(HANDOFF_VARIABLE_MAX_LENGTH, HANDOFF_INLINE_MAX_CHARS);
    }

    /// An absent optional field is written as an explicit `null`, so parking a later turn with
    /// `json_patch` clears the previous turn's value instead of keeping it (ADR D2.5).
    #[test]
    fn absent_optional_fields_serialize_as_explicit_nulls() {
        let value = serde_json::to_value(HandoffRecord::missing("claude_code", 2, "turn-2"))
            .expect("record serializes");
        for key in [
            "storage",
            "chars",
            "sections",
            "spillPath",
            "variableValue",
            "excludedReason",
        ] {
            assert_eq!(
                value.get(key),
                Some(&serde_json::Value::Null),
                "{key} must serialize as null so a later park can clear it"
            );
        }
    }

    /// Rows written before optional fields were always emitted still deserialize.
    #[test]
    fn records_written_without_optional_keys_still_deserialize() {
        let record: HandoffRecord = serde_json::from_value(serde_json::json!({
            "status": "missing",
            "agentCli": "claude_code",
            "attempt": 1,
            "attemptId": "turn-1"
        }))
        .expect("legacy record deserializes");
        assert_eq!(record, HandoffRecord::missing("claude_code", 1, "turn-1"));
    }
}
