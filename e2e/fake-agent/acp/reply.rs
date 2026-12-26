//! Deterministic replies for rendered workflow prompts and direct chat.

/// Prefix a workflow task's deterministic answer carries so tests can tell the fake's replies
/// from user-authored template text.
const REPLY_PREFIX: &str = "Fake agent received: ";

/// Directive a scenario embeds in the task instructions to make the fake answer with exact
/// text (including JSON for structured-output nodes): `FAKE_REPLY: <text>`.
const REPLY_DIRECTIVE: &str = "FAKE_REPLY: ";

/// Marker line the workflow prompt assembler emits before the node's task instructions.
const TASK_INSTRUCTIONS_MARKER: &str = "Task instructions:\n";
/// Same marker for the zh-CN prompt copy. The assembler appends the half-width colon itself
/// (`writeln!(text, "{}:\n{prompt}", copy.task_instructions)`), so this must not use the
/// full-width `：` or Chinese runs never match and fall back to the whole-prompt echo.
const TASK_INSTRUCTIONS_MARKER_ZH: &str = "任务要求:\n";

/// Boundary every assembled workflow step block ends with. The host appends its injected
/// context (workflow overview, previous-failure summaries, structured-output contracts) only
/// after this boundary, so text beyond it is never user-authored task content.
const STEP_BLOCK_END: &str = "\n</current_workflow_step>";

/// Builds the fake's deterministic answer for one rendered prompt.
///
/// Precedence: a retry (previous-failure block after the step block) always answers
/// `"{\"ok\":true}"` so structured-output resume flows converge; an explicit `FAKE_REPLY:`
/// directive in the task instructions answers with exactly that text (exact equals-conditions,
/// JSON answers); a workflow task answers with the task-instruction text so outputs stay
/// production-realistic; anything else keeps the legacy whole-prompt echo (direct sessions,
/// held fixtures).
pub(super) fn fake_reply(prompt: &str) -> String {
    // Only text after the step block counts as a retry signal: the assembler appends the
    // previous-failure summary after `</current_workflow_step>`, while a task template that
    // merely quotes the failure heading must not trigger the retry answer.
    if prompt_after_step_block(prompt)
        .is_some_and(|tail| tail.contains("## Previous attempt") || tail.contains("## 上一次尝试"))
    {
        return r#"{"ok":true}"#.to_string();
    }
    if prompt.trim().is_empty() {
        return "Fake agent completed the prompt.".to_string();
    }
    let Some(task) = task_instructions(prompt) else {
        return format!("{REPLY_PREFIX}{prompt}");
    };
    if let Some(rest) = task.strip_prefix(REPLY_DIRECTIVE) {
        return rest.to_string();
    }
    format!("{REPLY_PREFIX}{task}")
}

/// Extracts the workflow step's task instructions (the user-authored prompt template with
/// variables already rendered) from an assembled workflow prompt.
///
/// A missing end boundary returns `None` on purpose: falling back to the legacy whole-prompt
/// echo makes exact-equality scenarios fail loudly when the assembler wording drifts, instead
/// of silently swallowing the injected context blocks that follow the step block.
fn task_instructions(prompt: &str) -> Option<&str> {
    let marker = if prompt.contains(TASK_INSTRUCTIONS_MARKER) {
        TASK_INSTRUCTIONS_MARKER
    } else if prompt.contains(TASK_INSTRUCTIONS_MARKER_ZH) {
        TASK_INSTRUCTIONS_MARKER_ZH
    } else {
        return None;
    };
    let start = prompt.rfind(marker)? + marker.len();
    let end = prompt[start..]
        .find(STEP_BLOCK_END)
        .map(|offset| start + offset)?;
    Some(&prompt[start..end])
}

/// Returns the host-injected text after the workflow step block, if the prompt carries one.
fn prompt_after_step_block(prompt: &str) -> Option<&str> {
    let end = prompt.rfind(STEP_BLOCK_END)? + STEP_BLOCK_END.len();
    Some(&prompt[end..])
}
