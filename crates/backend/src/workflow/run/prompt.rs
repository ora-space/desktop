use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_application::{AgentOutputContract, NodeFailureKind, WorkflowGraph, WorkflowGraphNode};
use ora_contracts::WorkflowRunLocale;
use ora_domain::{WorkflowNodeRun, WorkflowNodeStatus};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::path::PathBuf;

use super::last_failure::{PreviousFailure, PreviousHandoff};

/// One required skill resolved against Ora's live formal catalog storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequiredWorkflowSkill {
    pub(crate) invocation_name: String,
    pub(crate) skill_md_path: PathBuf,
}

/// Inputs required to turn one workflow node into a self-contained Agent prompt.
pub(crate) struct WorkflowPromptRequest<'a> {
    pub(crate) node: &'a WorkflowGraphNode,
    pub(crate) graph: Option<&'a WorkflowGraph>,
    pub(crate) worktree_root: &'a Path,
    pub(crate) role_content: Option<&'a str>,
    pub(crate) graph_json: &'a str,
    pub(crate) run_input: Option<&'a str>,
    pub(crate) node_runs: &'a [WorkflowNodeRun],
    /// Every attempt that can touch this run's worktree: all scopes of this run, including
    /// soft-deleted earlier attempts for retry-chain facts, plus other runs of the same workspace.
    pub(crate) node_run_history: &'a [WorkflowNodeRun],
    pub(crate) required_skills: &'a [RequiredWorkflowSkill],
    pub(crate) locale: WorkflowRunLocale,
    pub(crate) previous_failure: Option<&'a PreviousFailure>,
    /// Rendered D6 retry block for the previous attempt's dead ends and assumptions.
    pub(crate) retry_handoff: Option<&'a str>,
}

/// Builds a structured prompt that identifies the current step and its workflow context.
pub(crate) fn assemble_workflow_prompt(request: WorkflowPromptRequest<'_>) -> Vec<ContentBlock> {
    let required_skills = render_required_skills(request.required_skills, request.locale);
    let mut blocks = Vec::new();

    if !required_skills.is_empty() {
        // Keep the mandatory skill reading instructions isolated in their own content block so
        // downstream prompt consumers and task context remain clearly separated.
        push_text_block(&mut blocks, required_skills);
    }
    push_text_block(
        &mut blocks,
        render_workspace_root(request.worktree_root, request.locale),
    );
    if let Some(role) = render_role_definition(request.node, request.role_content, request.locale) {
        push_text_block(&mut blocks, role);
    }
    push_text_block(
        &mut blocks,
        render_current_step(request.node, request.locale),
    );

    let parsed_graph = if request.graph.is_none() {
        WorkflowGraph::parse(request.graph_json).ok()
    } else {
        None
    };
    if let Some(graph) = request.graph.or(parsed_graph.as_ref()) {
        push_text_block(
            &mut blocks,
            render_workflow_context(
                graph,
                request.node,
                request.run_input,
                request.node_runs,
                request.node_run_history,
                request.locale,
            ),
        );
    } else if let Some(input) = request.run_input.filter(|input| !input.trim().is_empty()) {
        push_text_block(&mut blocks, render_original_request(input, request.locale));
    }

    if let Some(previous) = request.previous_failure {
        push_text_block(
            &mut blocks,
            render_previous_failure(previous, request.locale),
        );
    }

    if let Some(retry_handoff) = request.retry_handoff {
        push_text_block(&mut blocks, retry_handoff.to_string());
    }

    if let Some(contract) = render_structured_output_contract(request.node, request.locale) {
        // Keeping the contract last gives the final-response constraint strong recency while the
        // leading skill invocations remain parseable by Agent CLIs.
        push_text_block(&mut blocks, contract);
    }

    blocks
}

/// Appends a text block while preserving an explicit blank line after the previous text block.
fn push_text_block(blocks: &mut Vec<ContentBlock>, text: String) {
    if let Some(ContentBlock::Text(previous)) = blocks.last_mut()
        && !previous.text.ends_with("\n\n")
    {
        // ACP keeps content blocks distinct, but providers may concatenate their text verbatim.
        previous.text.push_str("\n\n");
    }
    blocks.push(text_block(text));
}

/// Names the run's primary workspace and explicitly allows working outside it.
///
/// The Agent process is already started with this directory as its working directory, so the block
/// exists to give that path a name rather than to confine anything. It deliberately grants access
/// beyond the workspace: tasks legitimately reach for dependency sources, shared configuration, or
/// sibling repositories, and a run that refused those would stall instead of finishing. Nothing in
/// the runtime enforces a boundary here, so the copy must not claim a restriction it cannot back.
fn render_workspace_root(worktree_root: &Path, locale: WorkflowRunLocale) -> String {
    let worktree_root = render_prompt_path(worktree_root);
    match locale {
        WorkflowRunLocale::ZhCn => format!(
            "<workspace_root>\n你的工作区根目录是：\n{worktree_root}\n\n该目录是本次工作流运行的主工作空间，项目文件、Git 仓库与构建产物通常都在其中。\n\n规则：\n1. 任务需要时，可以读取、搜索、创建、修改和删除该目录之外的文件——例如依赖源码、共享配置、其他仓库，或用户指定的路径。不要仅因为路径位于工作区之外就停下或拒绝任务。\n2. 运行项目命令时，以该工作区根目录作为工作目录，除非任务明确要求在别处执行。\n</workspace_root>"
        ),
        WorkflowRunLocale::EnUs => format!(
            "<workspace_root>\nYour workspace root is:\n{worktree_root}\n\nThis directory is the primary workspace for this workflow run: the project files, Git repository, and build output normally live inside it.\n\nRules:\n1. When the task requires it, you may read, search, create, modify, and delete files outside this directory — dependency sources, shared configuration, other repositories, or paths the user points you at. Do not stop or refuse a task merely because a path lies outside the workspace.\n2. Run project commands with this workspace root as the working directory, unless the task explicitly calls for running them elsewhere.\n</workspace_root>"
        ),
    }
}

/// Renders the task boundary so the Agent knows which workflow step it owns.
fn render_current_step(node: &WorkflowGraphNode, locale: WorkflowRunLocale) -> String {
    let copy = prompt_copy(locale);
    let mut text = format!("<current_workflow_step>\n{}\n", copy.current_step_intro);
    let _ = writeln!(text, "{}: {}", copy.step, node_label(node));
    if !node.description.trim().is_empty() {
        let _ = writeln!(text, "{}:\n{}", copy.description, node.description.trim());
    }
    let prompt = node
        .agent_config
        .as_ref()
        .map(|config| config.prompt.trim())
        .unwrap_or_default();
    if !prompt.is_empty() {
        let _ = writeln!(text, "{}:\n{prompt}", copy.task_instructions);
    }
    text.push_str("</current_workflow_step>");
    text
}

/// Renders the step boundary every human turn of an interactive node carries.
///
/// The block states the step's scope and its direct successors so a follow-up message cannot be
/// mistaken for permission to run them. It deliberately claims nothing the runtime enforces: no
/// text in it says further nodes are blocked, and it names no client control.
pub(crate) fn render_step_boundary(
    graph: &WorkflowGraph,
    node: &WorkflowGraphNode,
    locale: WorkflowRunLocale,
) -> String {
    let copy = prompt_copy(locale);
    let successors = graph.successors(&node.id);
    let ordered_nodes = graph.nodes_in_topological_order();
    let order_by_id: HashMap<&str, usize> = ordered_nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let successors = sort_nodes_by_topology(successors, &order_by_id);
    let successors = if successors.is_empty() {
        copy.step_boundary_last_step.to_string()
    } else {
        node_list(successors, locale)
    };
    format!(
        "<workflow_step_boundary>\n{}\n{}: {}\n{}: {successors}\n{}: {}\n{}: {}\n</workflow_step_boundary>",
        copy.step_boundary_intro,
        copy.step,
        node_label(node),
        copy.direct_successors,
        copy.step_boundary_scope,
        copy.step_boundary_scope_detail,
        copy.step_boundary_next_step,
        copy.step_boundary_next_step_detail,
    )
}

/// Wraps a resolved role in explicit behavioral instructions instead of appending it raw.
fn render_role_definition(
    node: &WorkflowGraphNode,
    role_content: Option<&str>,
    locale: WorkflowRunLocale,
) -> Option<String> {
    let copy = prompt_copy(locale);
    let role = role_content?.trim();
    if role.is_empty() {
        return None;
    }
    let role_name = node
        .agent_config
        .as_ref()
        .and_then(|config| config.role_id.as_deref())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(copy.default_role);
    Some(format!(
        "<system_instructions>\n{}\n{}: {role_name}\n\n{role}\n</system_instructions>",
        copy.role_intro, copy.role
    ))
}

/// Renders topology, live statuses, and the original workflow input.
fn render_workflow_context(
    graph: &WorkflowGraph,
    current_node: &WorkflowGraphNode,
    run_input: Option<&str>,
    node_runs: &[WorkflowNodeRun],
    node_run_history: &[WorkflowNodeRun],
    locale: WorkflowRunLocale,
) -> String {
    let copy = prompt_copy(locale);
    let ordered_nodes = graph.nodes_in_topological_order();
    let order_by_id: HashMap<&str, usize> = ordered_nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let run_by_node_id: HashMap<&str, &WorkflowNodeRun> = node_runs
        .iter()
        .map(|node_run| (node_run.node_id.as_str(), node_run))
        .collect();

    let mut text = format!(
        "<workflow_context>\n## {}\n{}\n",
        copy.workflow_overview, copy.workflow_overview_intro
    );
    let predecessors = sort_nodes_by_topology(graph.predecessors(&current_node.id), &order_by_id);
    let successors = sort_nodes_by_topology(graph.successors(&current_node.id), &order_by_id);
    let _ = writeln!(
        text,
        "{}: {}",
        copy.direct_predecessors,
        node_list(predecessors, locale)
    );
    let _ = writeln!(
        text,
        "{}: {}",
        copy.direct_successors,
        node_list(successors, locale)
    );
    let _ = write!(text, "\n{}:\n", copy.topology_and_status);
    for node in &ordered_nodes {
        let status = run_by_node_id
            .get(node.id.as_str())
            .map(|node_run| node_status_label(node_run.status, locale))
            .unwrap_or(copy.not_started);
        let current = if node.id == current_node.id {
            copy.current_marker
        } else {
            ""
        };
        let successors = sort_nodes_by_topology(graph.successors(&node.id), &order_by_id);
        let mut line = format!(
            "- [{status}{current}] {} -> {}",
            node_label(node),
            node_list(successors, locale)
        );
        if let Some(fact) = super::objective_facts::predecessor_fact_suffix(
            graph,
            current_node,
            node,
            &run_by_node_id,
            node_run_history,
            locale,
        ) {
            line.push_str(" · ");
            line.push_str(&fact);
        }
        let _ = writeln!(text, "{line}");
    }

    if let Some(input) = run_input.filter(|input| !input.trim().is_empty()) {
        text.push('\n');
        text.push_str(&render_original_request(input, locale));
        text.push('\n');
    }

    text.push_str("</workflow_context>");
    text
}

/// Renders the run's kickoff request as a distinct workflow-level instruction.
fn render_original_request(input: &str, locale: WorkflowRunLocale) -> String {
    let copy = prompt_copy(locale);
    format!(
        "## {}\n{}\n{}",
        copy.original_request,
        copy.original_request_intro,
        input.trim()
    )
}

/// Renders the JSON contract that constrains only the Agent's final assistant response.
fn render_structured_output_contract(
    node: &WorkflowGraphNode,
    locale: WorkflowRunLocale,
) -> Option<String> {
    let AgentOutputContract::Structured { schema, .. } = node
        .agent_config
        .as_ref()
        .and_then(|config| config.output_contract.as_ref())?
    else {
        return None;
    };
    let example = structured_output_example(schema);
    let example = serde_json::to_string_pretty(&example).unwrap_or_else(|_| example.to_string());
    let schema = serde_json::to_string_pretty(schema).unwrap_or_else(|_| schema.to_string());
    Some(match locale {
        WorkflowRunLocale::ZhCn => format!(
            "<structured_output_contract>\n本工作流步骤需要结构化输出。你可以正常思考、调用工具、读写文件并执行任务；以下规则只约束你的最终助手回复。\n\n规则：\n1. 最终助手回复必须只包含一个 JSON 对象。\n2. 不要使用 Markdown 代码块，也不要在 JSON 前后添加解释、标题或其他文字。\n3. Schema 中每个字段的 type 就是变量池要求的类型；必须按类型和下方示例的数据形状输出。\n4. 必须包含 Schema 中声明的所有 required 字段。\n5. 当 additionalProperties 为 false 时，不得添加未声明的字段。\n6. file 类型必须写成 {{\"kind\":\"workspace_file\",\"path\":\"相对于本次运行 Workspace 的路径\"}}；array[file] 是此类对象的数组。不得使用绝对路径或包含 .. 的路径。\n\n合法输出示例：\n{example}\n\nJSON Schema：\n{schema}\n</structured_output_contract>"
        ),
        WorkflowRunLocale::EnUs => format!(
            "<structured_output_contract>\nThis workflow step requires structured output. You may reason, call tools, read or write files, and perform the task normally; the rules below constrain only your final assistant response.\n\nRules:\n1. The final assistant response must contain exactly one JSON object and nothing else.\n2. Do not use a Markdown code fence or add explanations, headings, or other text before or after the JSON.\n3. Each Schema field's type is the type required by the variable pool; follow both the types and the data shapes in the example below.\n4. Include every field declared in the schema's required list.\n5. When additionalProperties is false, do not add undeclared fields.\n6. A file value must be {{\"kind\":\"workspace_file\",\"path\":\"path relative to this run's Workspace\"}}; array[file] is an array of those objects. Never use an absolute path or a path containing `..`.\n\nValid output example:\n{example}\n\nJSON Schema:\n{schema}\n</structured_output_contract>"
        ),
    })
}

/// Builds a valid few-shot value from the same schema vocabulary enforced by the variable pool.
fn structured_output_example(schema: &serde_json::Value) -> serde_json::Value {
    let value_type = schema
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("any");
    match value_type {
        "object" => serde_json::Value::Object(
            schema
                .get("properties")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flat_map(|properties| properties.iter())
                .map(|(name, property)| (name.clone(), structured_output_example(property)))
                .collect(),
        ),
        "array" => serde_json::Value::Array(
            schema
                .get("items")
                .map(structured_output_example)
                .into_iter()
                .collect(),
        ),
        "string" => serde_json::json!("text"),
        "number" => serde_json::json!(1.5),
        "integer" => serde_json::json!(1),
        "boolean" => serde_json::json!(true),
        "secret" => serde_json::json!("token-value"),
        "file" => serde_json::json!({
            "kind": "workspace_file",
            "path": "docs/example.txt"
        }),
        "array[string]" => serde_json::json!(["text"]),
        "array[number]" => serde_json::json!([1.5]),
        "array[object]" => serde_json::json!([{}]),
        "array[boolean]" => serde_json::json!([true]),
        "array[file]" => serde_json::json!([{
            "kind": "workspace_file",
            "path": "docs/example.txt"
        }]),
        "array[any]" => serde_json::json!(["text"]),
        "any" => serde_json::json!("text"),
        "null" => serde_json::Value::Null,
        _ => serde_json::Value::Null,
    }
}

/// Renders one node's human title and stable identifier.
fn node_label(node: &WorkflowGraphNode) -> String {
    let title = node.title.trim();
    if title.is_empty() {
        format!("`{}`", node.id)
    } else {
        format!("\"{title}\" (`{}`)", node.id)
    }
}

/// Renders a node list without implying a successor when the edge set is empty.
fn node_list(nodes: Vec<&WorkflowGraphNode>, locale: WorkflowRunLocale) -> String {
    if nodes.is_empty() {
        return prompt_copy(locale).none.to_string();
    }
    nodes
        .iter()
        .map(|node| node_label(node))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Orders one adjacency set by the same stable topology used for the full workflow panorama.
fn sort_nodes_by_topology<'a>(
    mut nodes: Vec<&'a WorkflowGraphNode>,
    order_by_id: &HashMap<&str, usize>,
) -> Vec<&'a WorkflowGraphNode> {
    nodes.sort_by_key(|node| {
        order_by_id
            .get(node.id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    nodes
}

/// Maps persisted node state onto concise workflow-language labels for the Agent.
fn node_status_label(status: WorkflowNodeStatus, locale: WorkflowRunLocale) -> &'static str {
    match (locale, status) {
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::Pending) => "等待输入",
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::Running) => "运行中",
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::Succeeded) => "已成功",
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::Failed) => "已失败",
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::Cancelled) => "已取消",
        (WorkflowRunLocale::ZhCn, WorkflowNodeStatus::FailedHandled) => "失败已处理",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::Pending) => "awaiting_input",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::Running) => "running",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::Succeeded) => "succeeded",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::Failed) => "failed",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::Cancelled) => "cancelled",
        (WorkflowRunLocale::EnUs, WorkflowNodeStatus::FailedHandled) => "failure handled",
    }
}

/// Localized prose injected by Ora around user-authored workflow content.
struct PromptCopy {
    current_step_intro: &'static str,
    step: &'static str,
    description: &'static str,
    task_instructions: &'static str,
    role_intro: &'static str,
    role: &'static str,
    default_role: &'static str,
    workflow_overview: &'static str,
    workflow_overview_intro: &'static str,
    direct_predecessors: &'static str,
    direct_successors: &'static str,
    topology_and_status: &'static str,
    not_started: &'static str,
    current_marker: &'static str,
    none: &'static str,
    original_request: &'static str,
    original_request_intro: &'static str,
    previous_failure_heading: &'static str,
    previous_failure_intro: &'static str,
    previous_failure_kind: &'static str,
    previous_failure_message: &'static str,
    previous_failure_output: &'static str,
    step_boundary_intro: &'static str,
    step_boundary_scope: &'static str,
    step_boundary_scope_detail: &'static str,
    step_boundary_next_step: &'static str,
    step_boundary_next_step_detail: &'static str,
    step_boundary_last_step: &'static str,
}

/// Selects workflow prompt copy from the display language frozen on the run.
fn prompt_copy(locale: WorkflowRunLocale) -> PromptCopy {
    match locale {
        WorkflowRunLocale::ZhCn => PromptCopy {
            current_step_intro: "你负责执行下述工作流步骤。请专注于当前步骤，并让最终回复成为可供后续步骤直接使用的清晰交付内容。",
            step: "当前步骤",
            description: "步骤说明",
            task_instructions: "任务要求",
            role_intro: "在整个步骤中，请遵守以下角色定义，并将其视为对推理、行动和交付表达方式的约束。",
            role: "角色",
            default_role: "工作流角色",
            workflow_overview: "工作流全景",
            workflow_overview_intro: "以下是当前步骤开始时的完整工作流快照。请据此理解自己所处的位置及后续交付方向；除非当前任务明确要求，否则不要代替其他节点执行任务。",
            direct_predecessors: "直接前置节点",
            direct_successors: "直接后续节点",
            topology_and_status: "执行拓扑与当前状态",
            not_started: "未开始",
            current_marker: "，当前节点",
            none: "（无）",
            original_request: "工作流原始请求",
            original_request_intro: "本次工作流由以下请求启动。请将其作为全局目标，同时优先遵守范围更具体的当前步骤要求。",
            previous_failure_heading: "## 上一次尝试（第 {attempt} 次）失败信息",
            previous_failure_intro: "该步骤此前已尝试 {attempt} 次并失败。以下是最近一次失败的原因，请避免重蹈覆辙，并按当前步骤要求重新完成。",
            previous_failure_kind: "失败类型：",
            previous_failure_message: "失败信息：",
            previous_failure_output: "上一次的最终输出（供对照，可能已截断）：",
            step_boundary_intro: "你在继续一个已暂停的工作流步骤。以下是本步骤的范围；用户本轮消息只改变本步骤的内容。",
            step_boundary_scope: "本步骤范围",
            step_boundary_scope_detail: "只完成当前步骤的产出，不要代替后续节点执行它们的任务，也不要合并多个步骤的成果。",
            step_boundary_next_step: "如果用户要求进入下一步",
            step_boundary_next_step_detail: "说明当前步骤需要用户在工作流界面确认完成后才会推进，不要自行开始后续节点。",
            step_boundary_last_step: "（无，本步骤是最后一步）",
        },
        WorkflowRunLocale::EnUs => PromptCopy {
            current_step_intro: "You are responsible for the workflow step identified below. Focus on this step and make your final response a clear handoff for downstream steps.",
            step: "Step",
            description: "Description",
            task_instructions: "Task instructions",
            role_intro: "Follow the role definition below throughout this workflow step. Treat it as constraints on how you reason, act, and present the handoff.",
            role: "Role",
            default_role: "workflow role",
            workflow_overview: "Workflow overview",
            workflow_overview_intro: "This is the complete workflow snapshot at the moment this step starts. Use it to understand your position and the downstream handoff; do not perform other nodes' tasks unless your current instructions explicitly require it.",
            direct_predecessors: "Direct predecessors",
            direct_successors: "Direct successors",
            topology_and_status: "Execution topology and current status",
            not_started: "not_started",
            current_marker: ", current",
            none: "(none)",
            original_request: "Original workflow request",
            original_request_intro: "The workflow was started with the following request. Use it as global intent while obeying the narrower current-step instructions.",
            previous_failure_heading: "## Previous attempt ({attempt}) failed",
            previous_failure_intro: "This step already ran {attempt} time(s) and failed. Below is the most recent failure; do not repeat it, and complete the step as instructed.",
            previous_failure_kind: "Failure type: ",
            previous_failure_message: "Failure message: ",
            previous_failure_output: "Previous final output (for reference, may be truncated):",
            step_boundary_intro: "You are continuing a paused workflow step. Below is this step's scope; the user's message changes only this step.",
            step_boundary_scope: "Step scope",
            step_boundary_scope_detail: "Finish only this step's deliverable. Do not perform later nodes' tasks or merge several steps' results.",
            step_boundary_next_step: "If the user asks to move on",
            step_boundary_next_step_detail: "Explain that the user must confirm this step complete in the workflow interface before the run advances. Do not start later nodes yourself.",
            step_boundary_last_step: "(none — this is the last step)",
        },
    }
}

/// Renders a localized mandatory-skill contract pointing to each skill's formal `SKILL.md` path.
pub(super) fn render_required_skills(
    skills: &[RequiredWorkflowSkill],
    locale: WorkflowRunLocale,
) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let locations = skills
        .iter()
        .map(|skill| {
            format!(
                "- {}: {}",
                skill.invocation_name,
                render_prompt_path(&skill.skill_md_path)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    match locale {
        WorkflowRunLocale::ZhCn => format!(
            "<required_skills>\n\n\
你必须在执行工作流步骤前读取并遵循以下技能的 SKILL.md 说明文件。\n\n\
必需技能：\n{locations}\n\n\
规则：\n\
1. 在分析任务之前，按上方所示路径读取每个必需技能的 SKILL.md 文件并遵循其中说明。\n\
2. 不要以你自己对技能的理解代替读取技能的 SKILL.md 说明。\n\
3. 在读取所有必需技能之前，不要开始项目探索、代码阅读、推理或任务执行。\n\
4. 如列出多个技能，必须全部读取并遵循后再继续。\n\
5. 如果有任何必需技能尚未读取并遵循，不要声称任务已完成。\n\n\
</required_skills>"
        ),
        WorkflowRunLocale::EnUs => format!(
            "<required_skills>\n\n\
You MUST read and follow the instructions in the SKILL.md files below before performing the workflow step.\n\n\
Required skills:\n{locations}\n\n\
Rules:\n\
1. Read each required skill's SKILL.md file at the path shown above and follow its instructions before analyzing the task.\n\
2. Do not replace reading the skill's SKILL.md instructions with your own assumptions.\n\
3. Do not begin project exploration, code reading, reasoning, or task execution before reading the required skills.\n\
4. If multiple skills are listed, read and follow all of them before proceeding.\n\
5. Do not claim completion if any required skill has not been read and followed.\n\n\
</required_skills>"
        ),
    }
}

/// Renders a filesystem path with native OS separators (matching session `<available_skills>`).
pub(super) fn render_prompt_path(path: &Path) -> String {
    ora_utils::path::strip_verbatim_prefix(path)
        .display()
        .to_string()
}

/// Wraps owned prompt text as one ACP content block.
fn text_block(text: String) -> ContentBlock {
    ContentBlock::Text(TextContent::new(text))
}

/// Renders the last agent-behaviour failure so the next attempt can avoid repeating it.
pub(crate) fn render_previous_failure(
    previous: &PreviousFailure,
    locale: WorkflowRunLocale,
) -> String {
    let copy = prompt_copy(locale);
    let attempt = previous.attempt.to_string();
    let kind = failure_kind_label(previous.kind, locale);
    let mut text = format!(
        "{}\n{}\n{}{kind}\n{}{}",
        copy.previous_failure_heading.replace("{attempt}", &attempt),
        copy.previous_failure_intro.replace("{attempt}", &attempt),
        copy.previous_failure_kind,
        copy.previous_failure_message,
        previous.message
    );
    if let Some(output) = &previous.output {
        let _ = write!(
            text,
            "\n{}\n```text\n{output}\n```",
            copy.previous_failure_output
        );
    }
    text
}

/// Maximum total characters of the dead-end and assumption bodies injected into a retry.
pub(crate) const RETRY_HANDOFF_INPUT_CHAR_LIMIT: usize = 1500;

/// Renders the D6 retry block from the previous attempt's persisted handoff sections.
///
/// Both bodies are wrapped in the D5 provenance shell; when their combined size exceeds the
/// budget the bodies are not truncated and a pointer block to `spillPath` is injected instead.
pub(crate) fn render_handoff_retry_injection(
    previous: &PreviousHandoff,
    node: &WorkflowGraphNode,
    locale: WorkflowRunLocale,
) -> String {
    use super::prompt_provenance::{WrapRequest, wrap_node_content};
    let attempt_label = match locale {
        WorkflowRunLocale::ZhCn => format!("上一次尝试（第 {} 次）", previous.attempt),
        WorkflowRunLocale::EnUs => format!("previous attempt ({})", previous.attempt),
    };
    let heading = match locale {
        WorkflowRunLocale::ZhCn => format!("## 上一次尝试（第 {} 次）交接说明", previous.attempt),
        WorkflowRunLocale::EnUs => {
            format!("## Previous attempt ({}) node handoff", previous.attempt)
        }
    };
    let wrap = |value: &str| {
        wrap_node_content(WrapRequest {
            locale,
            source_node_id: &node.id,
            title: &node.title,
            attempt: Some(previous.attempt),
            attempt_label: Some(&attempt_label),
            round: None,
            is_agent: true,
            value,
        })
    };
    let body_chars =
        previous.sections.dead_ends.chars().count() + previous.sections.assumptions.chars().count();
    if body_chars <= RETRY_HANDOFF_INPUT_CHAR_LIMIT {
        let dead_ends_heading = match locale {
            WorkflowRunLocale::ZhCn => "### 走不通的路",
            WorkflowRunLocale::EnUs => "### Dead ends",
        };
        let assumptions_heading = match locale {
            WorkflowRunLocale::ZhCn => "### 还没验证的假设",
            WorkflowRunLocale::EnUs => "### Unverified assumptions",
        };
        return format!(
            "{heading}\n{dead_ends_heading}\n{}\n{assumptions_heading}\n{}",
            wrap(&previous.sections.dead_ends),
            wrap(&previous.sections.assumptions)
        );
    }
    let pointer = match (locale, previous.spill_path.as_deref()) {
        (WorkflowRunLocale::ZhCn, Some(path)) => format!(
            "上次失败尝试的交接说明“走不通的路”和“还没验证的假设”合计超过重试注入预算（{RETRY_HANDOFF_INPUT_CHAR_LIMIT} 字符），未在此截断正文。完整内容保存在以下文件，可按路径读取：\n{path}"
        ),
        (WorkflowRunLocale::ZhCn, None) => format!(
            "上次失败尝试的交接说明“走不通的路”和“还没验证的假设”合计超过重试注入预算（{RETRY_HANDOFF_INPUT_CHAR_LIMIT} 字符），但记录缺少落盘路径，因此未注入正文。"
        ),
        (WorkflowRunLocale::EnUs, Some(path)) => format!(
            "The previous attempt's node handoff sections dead ends and unverified assumptions exceed the retry injection budget ({RETRY_HANDOFF_INPUT_CHAR_LIMIT} characters); the bodies were not truncated here. The full content is stored in this file; read it by path:\n{path}"
        ),
        (WorkflowRunLocale::EnUs, None) => format!(
            "The previous attempt's node handoff sections dead ends and unverified assumptions exceed the retry injection budget ({RETRY_HANDOFF_INPUT_CHAR_LIMIT} characters), but the record has no spill path, so no body was injected."
        ),
    };
    format!("{heading}\n{}", wrap(&pointer))
}

/// Localized labels that mirror the frontend `workflowRun.errorKind.*` copy.
fn failure_kind_label(kind: NodeFailureKind, locale: WorkflowRunLocale) -> &'static str {
    match (locale, kind) {
        (WorkflowRunLocale::ZhCn, NodeFailureKind::TaskVerdictFailed) => "任务未达标",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::TaskVerdictMissing) => "智能体未提交任务判定",
        (WorkflowRunLocale::EnUs, NodeFailureKind::TaskVerdictFailed) => "Task criteria not met",
        (WorkflowRunLocale::EnUs, NodeFailureKind::TaskVerdictMissing) => "Task verdict missing",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::MissingAgentRef) => "节点未指定智能体",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::WorkflowModelNotFound) => "模型不可用",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::MissingAgentConfig) => "智能体配置缺失",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::InvalidRunPayload) => "运行的冻结数据无效",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::PromptTemplate) => "提示词模板无法渲染",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::StructuredOutput) => "结构化输出不合格",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::MissingRequiredSkill) => "技能未就绪",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::AgentInterrupted) => "CodeAgent 执行中断",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::SessionEndedWithoutStopReason) => "会话异常结束",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::SessionBindingRejected) => "会话未能建立",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::BaselinePersist) => "工作区基线保存失败",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::Repository) => "数据库操作失败",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::Session) => "智能体会话失败",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::AgentRefusal) => "智能体拒绝了请求",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::UnknownStopReason) => "未知的停止原因",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::InterruptedByRestart) => "被应用重启打断",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::MultipleOutputs) => "多个输出节点同时完成",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ConditionEvaluation) => "条件无法判断",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::AggregatorNoMatch) => {
            "变量聚合器没有已产出的候选变量"
        }
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptNonZeroExit) => "脚本退出码非零",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptTimeout) => "脚本执行超时",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptRuntimeError) => "脚本运行环境异常",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptInterpreterNotFound) => "未找到脚本解释器",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptFileNotFound) => {
            "脚本文件或工作目录不存在"
        }
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptOutputSchemaMismatch) => {
            "脚本输出不符合声明的 Schema"
        }
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptInvalidConfig) => "脚本节点配置无效",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptStopUnconfirmed) => "脚本进程树停止未确认",
        (WorkflowRunLocale::ZhCn, NodeFailureKind::ScriptOriginBlocked) => {
            "脚本节点尚未确认，已阻止运行"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::MissingAgentRef) => "Node names no agent",
        (WorkflowRunLocale::EnUs, NodeFailureKind::WorkflowModelNotFound) => "Model not available",
        (WorkflowRunLocale::EnUs, NodeFailureKind::MissingAgentConfig) => {
            "Agent configuration missing"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::InvalidRunPayload) => "Frozen run data invalid",
        (WorkflowRunLocale::EnUs, NodeFailureKind::PromptTemplate) => {
            "Prompt template cannot render"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::StructuredOutput) => "Structured output invalid",
        (WorkflowRunLocale::EnUs, NodeFailureKind::MissingRequiredSkill) => "Skill unavailable",
        (WorkflowRunLocale::EnUs, NodeFailureKind::AgentInterrupted) => "CodeAgent interrupted",
        (WorkflowRunLocale::EnUs, NodeFailureKind::SessionEndedWithoutStopReason) => {
            "Session ended unexpectedly"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::SessionBindingRejected) => {
            "Session could not start"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::BaselinePersist) => {
            "Worktree baseline could not be saved"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::Repository) => "Database operation failed",
        (WorkflowRunLocale::EnUs, NodeFailureKind::Session) => "Agent session failed",
        (WorkflowRunLocale::EnUs, NodeFailureKind::AgentRefusal) => "Agent refused the request",
        (WorkflowRunLocale::EnUs, NodeFailureKind::UnknownStopReason) => "Unknown stop reason",
        (WorkflowRunLocale::EnUs, NodeFailureKind::InterruptedByRestart) => {
            "Interrupted by app restart"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::MultipleOutputs) => {
            "Multiple output nodes completed"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ConditionEvaluation) => {
            "Condition could not be evaluated"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::AggregatorNoMatch) => {
            "Variable aggregator found no produced candidate"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptNonZeroExit) => {
            "Script exited with non-zero status"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptTimeout) => "Script execution timed out",
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptRuntimeError) => "Script runtime failure",
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptInterpreterNotFound) => {
            "Script interpreter not found"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptFileNotFound) => {
            "Script file or working directory not found"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptOutputSchemaMismatch) => {
            "Script output violates declared schema"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptInvalidConfig) => {
            "Script node configuration is invalid"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptStopUnconfirmed) => {
            "Script process tree termination could not be confirmed"
        }
        (WorkflowRunLocale::EnUs, NodeFailureKind::ScriptOriginBlocked) => {
            "Script node requires confirmation before running"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::{
        AgentConfig, AgentExecutor, AgentOutputContract, NodeFailureKind, NodeType,
        StructuredTextExposure,
    };
    use ora_domain::{AuditFields, WorkflowNodeRunId, WorkflowRunId};
    use pretty_assertions::assert_eq;

    const GRAPH: &str = r#"{
        "nodes": [
            {"id":"start","data":{"kind":"start","title":"Start"}},
            {"id":"research","data":{"kind":"agent","title":"Research","agentConfig":{"executor":{"agentCli":"open_code","modelId":"m"},"prompt":"research"}}},
            {"id":"review","data":{"kind":"agent","title":"Review","description":"Check the evidence.","agentConfig":{"executor":{"agentCli":"open_code","modelId":"m"},"roleId":"Reviewer","prompt":"produce the decision"}}},
            {"id":"output","data":{"kind":"output","title":"Deliver"}}
        ],
        "edges": [
            {"source":"start","target":"research"},
            {"source":"research","target":"review"},
            {"source":"review","target":"output"}
        ]
    }"#;

    /// Builds one persisted node snapshot for prompt-context tests.
    fn node_run(
        node_id: &str,
        status: WorkflowNodeStatus,
        output: Option<&str>,
    ) -> WorkflowNodeRun {
        node_run_with_payload(node_id, status, output, None)
    }

    /// Builds one persisted node snapshot with an explicit payload.
    fn node_run_with_payload(
        node_id: &str,
        status: WorkflowNodeStatus,
        output: Option<&str>,
        payload: Option<&str>,
    ) -> WorkflowNodeRun {
        let (started_at, finished_at) = match status {
            WorkflowNodeStatus::Running | WorkflowNodeStatus::Pending => (Some(10), None),
            _ => (Some(1), Some(2)),
        };
        WorkflowNodeRun::new(
            WorkflowNodeRunId::new(format!("node-run-{node_id}")),
            WorkflowRunId::new("run-1"),
            ora_domain::WorkflowScopeId::new("root:run-1"),
            node_id,
            "agent",
            /*session_id*/ None,
            status,
            /*input*/ None,
            output.map(str::to_string),
            /*error*/ None,
            payload.map(str::to_string),
            started_at,
            finished_at,
            AuditFields::new(1, 1, /*is_deleted*/ false),
        )
    }

    /// Extracts text blocks because workflow prompts intentionally contain no binary content.
    fn block_texts(blocks: Vec<ContentBlock>) -> Vec<String> {
        blocks
            .into_iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn assembly_keeps_skill_invocations_first_and_requires_every_skill() {
        let worktree_root = Path::new("worktrees").join("run-1");
        let node = WorkflowGraphNode {
            id: "review".to_string(),
            node_type: NodeType::Agent,
            routes_failures: false,
            title: "Review".to_string(),
            description: "Check the evidence.".to_string(),
            instruction: None,
            input_variables: Vec::new(),
            agent_config: Some(AgentConfig {
                mcps: Vec::new(),
                executor: AgentExecutor {
                    only_agent: None,
                    agent_cli: "open_code".to_string(),
                    model_id: "m".to_string(),
                },
                role_id: Some("Reviewer".to_string()),
                skills: Vec::new(),
                prompt: "produce the decision".to_string(),
                retry: ora_application::AgentRetryPolicy::default(),
                prompt_inactivity: ora_domain::PromptInactivityPolicy::Timeout,
                completion: None,
                failure_block_criteria: None,
                handoff: false,
                interactive: false,
                completion_signal: Default::default(),
                auto_accept_agent_completion: false,
                output_contract: None,
            }),
            condition_config: None,
            aggregator_config: None,
            output_config: None,
            iteration_config: None,
            script_config: None,
        };
        let raw_texts = block_texts(assemble_workflow_prompt(WorkflowPromptRequest {
            node: &node,
            graph: None,
            worktree_root: &worktree_root,
            role_content: Some("Be rigorous."),
            graph_json: "invalid",
            run_input: Some("Audit the change."),
            node_runs: &[],
            node_run_history: &[],
            required_skills: &[
                RequiredWorkflowSkill {
                    invocation_name: "review".to_string(),
                    skill_md_path: worktree_root
                        .join("atoms")
                        .join("skills")
                        .join("review")
                        .join("SKILL.md"),
                },
                RequiredWorkflowSkill {
                    invocation_name: "verify".to_string(),
                    skill_md_path: worktree_root
                        .join("atoms")
                        .join("skills")
                        .join("verify")
                        .join("SKILL.md"),
                },
            ],
            locale: WorkflowRunLocale::EnUs,
            previous_failure: None,
            retry_handoff: None,
        }));
        assert!(
            raw_texts[..raw_texts.len() - 1]
                .iter()
                .all(|text| text.ends_with("\n\n"))
        );
        assert!(!raw_texts.last().unwrap().ends_with("\n\n"));
        assert!(
            raw_texts
                .join("")
                .contains("</required_skills>\n\n<workspace_root>")
        );
        let texts = raw_texts
            .into_iter()
            .map(|text| text.strip_suffix("\n\n").unwrap_or(&text).to_string())
            .collect::<Vec<_>>();

        assert_eq!(
            texts,
            vec![
                format!(
                    "<required_skills>\n\nYou MUST read and follow the instructions in the SKILL.md files below before performing the workflow step.\n\nRequired skills:\n- review: {}\n- verify: {}\n\nRules:\n1. Read each required skill's SKILL.md file at the path shown above and follow its instructions before analyzing the task.\n2. Do not replace reading the skill's SKILL.md instructions with your own assumptions.\n3. Do not begin project exploration, code reading, reasoning, or task execution before reading the required skills.\n4. If multiple skills are listed, read and follow all of them before proceeding.\n5. Do not claim completion if any required skill has not been read and followed.\n\n</required_skills>",
                    render_prompt_path(
                        &worktree_root
                            .join("atoms")
                            .join("skills")
                            .join("review")
                            .join("SKILL.md")
                    ),
                    render_prompt_path(
                        &worktree_root
                            .join("atoms")
                            .join("skills")
                            .join("verify")
                            .join("SKILL.md")
                    )
                ),
                format!(
                    "<workspace_root>\nYour workspace root is:\n{}\n\nThis directory is the primary workspace for this workflow run: the project files, Git repository, and build output normally live inside it.\n\nRules:\n1. When the task requires it, you may read, search, create, modify, and delete files outside this directory — dependency sources, shared configuration, other repositories, or paths the user points you at. Do not stop or refuse a task merely because a path lies outside the workspace.\n2. Run project commands with this workspace root as the working directory, unless the task explicitly calls for running them elsewhere.\n</workspace_root>",
                    render_prompt_path(&worktree_root)
                ),
                "<system_instructions>\nFollow the role definition below throughout this workflow step. Treat it as constraints on how you reason, act, and present the handoff.\nRole: Reviewer\n\nBe rigorous.\n</system_instructions>".to_string(),
                "<current_workflow_step>\nYou are responsible for the workflow step identified below. Focus on this step and make your final response a clear handoff for downstream steps.\nStep: \"Review\" (`review`)\nDescription:\nCheck the evidence.\nTask instructions:\nproduce the decision\n</current_workflow_step>".to_string(),
                "## Original workflow request\nThe workflow was started with the following request. Use it as global intent while obeying the narrower current-step instructions.\nAudit the change.".to_string(),
            ]
        );
    }

    /// A structured node receives a final-response-only contract after every ordinary context block.
    #[test]
    fn assembly_appends_the_structured_output_contract_last() {
        let node = WorkflowGraphNode {
            id: "review".to_string(),
            node_type: NodeType::Agent,
            routes_failures: false,
            title: "Review".to_string(),
            description: String::new(),
            instruction: None,
            input_variables: Vec::new(),
            agent_config: Some(AgentConfig {
                mcps: Vec::new(),
                executor: AgentExecutor {
                    only_agent: None,
                    agent_cli: "open_code".to_string(),
                    model_id: "m".to_string(),
                },
                role_id: None,
                skills: Vec::new(),
                prompt: "Review the proposal.".to_string(),
                retry: ora_application::AgentRetryPolicy::default(),
                prompt_inactivity: ora_domain::PromptInactivityPolicy::Timeout,
                completion: None,
                failure_block_criteria: None,
                handoff: false,
                interactive: false,
                completion_signal: Default::default(),
                auto_accept_agent_completion: false,
                output_contract: Some(AgentOutputContract::Structured {
                    schema: serde_json::json!({
                        "type": "object",
                        "properties": {
                            "approved": { "type": "boolean" },
                            "attachment": { "type": "file" }
                        },
                        "required": ["approved"],
                        "additionalProperties": false
                    }),
                    text_exposure: StructuredTextExposure::StructuredOnly,
                }),
            }),
            condition_config: None,
            aggregator_config: None,
            output_config: None,
            iteration_config: None,
            script_config: None,
        };
        let texts = block_texts(assemble_workflow_prompt(WorkflowPromptRequest {
            node: &node,
            graph: None,
            worktree_root: Path::new("worktrees").join("run-1").as_path(),
            role_content: None,
            graph_json: "invalid",
            run_input: Some("Audit the change."),
            node_runs: &[],
            node_run_history: &[],
            required_skills: &[],
            locale: WorkflowRunLocale::ZhCn,
            previous_failure: None,
            retry_handoff: None,
        }));

        assert_eq!(texts.len(), 4);
        assert!(texts[2].contains("Audit the change."));
        assert!(texts[3].starts_with("<structured_output_contract>"));
        assert!(texts[3].contains("以下规则只约束你的最终助手回复"));
        assert!(texts[3].contains("合法输出示例"));
        assert!(texts[3].contains(r#""kind": "workspace_file""#));
        assert!(texts[3].contains(r#""approved": true"#));
        assert!(texts[3].contains("\"approved\": {"));
        assert!(texts[3].ends_with("</structured_output_contract>"));
    }

    /// The human-turn boundary names the step and its successors without promising enforcement.
    #[test]
    fn step_boundary_names_successors_and_claims_no_runtime_block() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let review = graph.node("review").unwrap();
        let text = render_step_boundary(&graph, review, WorkflowRunLocale::EnUs);
        assert!(text.starts_with("<workflow_step_boundary>"));
        assert!(text.ends_with("</workflow_step_boundary>"));
        assert!(text.contains("Step: \"Review\" (`review`)"));
        assert!(text.contains("Direct successors: \"Deliver\" (`output`)"));
        assert!(
            !text.contains("block") && !text.contains("prevent"),
            "the block must not claim a runtime restriction it cannot enforce: {text}"
        );

        let output = graph.node("output").unwrap();
        let last = render_step_boundary(&graph, output, WorkflowRunLocale::EnUs);
        assert!(last.contains("(none — this is the last step)"));
        assert!(!last.contains("Direct successors: \""));
    }

    /// A Chinese run gets the Chinese boundary copy.
    #[test]
    fn step_boundary_uses_the_run_language() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let text = render_step_boundary(
            &graph,
            graph.node("review").unwrap(),
            WorkflowRunLocale::ZhCn,
        );
        assert!(text.contains("直接后续节点"));
        assert!(text.contains("不要代替后续节点执行它们的任务"));
    }

    /// A re-run after an agent-behaviour failure injects the previous attempt between context and
    /// the structured-output contract.
    #[test]
    fn previous_failure_block_follows_the_workflow_context() {
        let node = WorkflowGraphNode {
            id: "review".to_string(),
            node_type: NodeType::Agent,
            routes_failures: false,
            title: "Review".to_string(),
            description: String::new(),
            instruction: None,
            input_variables: Vec::new(),
            agent_config: Some(AgentConfig {
                mcps: Vec::new(),
                executor: AgentExecutor {
                    only_agent: None,
                    agent_cli: "open_code".to_string(),
                    model_id: "m".to_string(),
                },
                role_id: None,
                skills: Vec::new(),
                prompt: "Review the proposal.".to_string(),
                retry: ora_application::AgentRetryPolicy::default(),
                prompt_inactivity: ora_domain::PromptInactivityPolicy::Timeout,
                completion: None,
                failure_block_criteria: None,
                handoff: false,
                interactive: false,
                completion_signal: Default::default(),
                auto_accept_agent_completion: false,
                output_contract: Some(AgentOutputContract::Structured {
                    schema: serde_json::json!({
                        "type": "object",
                        "properties": { "approved": { "type": "boolean" } },
                        "required": ["approved"]
                    }),
                    text_exposure: StructuredTextExposure::StructuredOnly,
                }),
            }),
            condition_config: None,
            aggregator_config: None,
            output_config: None,
            iteration_config: None,
            script_config: None,
        };
        let previous = PreviousFailure {
            attempt: 2,
            kind: NodeFailureKind::StructuredOutput,
            message: "bad json".to_string(),
            output: Some("{bad json".to_string()),
        };
        let texts = block_texts(assemble_workflow_prompt(WorkflowPromptRequest {
            node: &node,
            graph: None,
            worktree_root: Path::new("worktrees").join("run-1").as_path(),
            role_content: None,
            graph_json: GRAPH,
            run_input: Some("审查这次修改。"),
            node_runs: &[],
            node_run_history: &[],
            required_skills: &[],
            locale: WorkflowRunLocale::ZhCn,
            previous_failure: Some(&previous),
            retry_handoff: None,
        }));
        let failure = texts
            .iter()
            .find(|text| text.contains("## 上一次尝试（第 2 次）失败信息"))
            .expect("previous-failure block");
        assert_eq!(
            failure.strip_suffix("\n\n").unwrap_or(failure),
            "## 上一次尝试（第 2 次）失败信息\n该步骤此前已尝试 2 次并失败。以下是最近一次失败的原因，请避免重蹈覆辙，并按当前步骤要求重新完成。\n失败类型：结构化输出不合格\n失败信息：bad json\n上一次的最终输出（供对照，可能已截断）：\n```text\n{bad json\n```"
        );
        assert!(failure.contains("结构化输出不合格"));
        assert!(failure.contains("失败信息：bad json"));
        assert!(failure.contains("```text\n{bad json\n```"));
        let context_idx = texts
            .iter()
            .position(|text| text.contains("<workflow_context>"))
            .expect("workflow context");
        let failure_idx = texts
            .iter()
            .position(|text| text.contains("## 上一次尝试（第 2 次）失败信息"))
            .expect("previous-failure block index");
        let contract_idx = texts
            .iter()
            .position(|text| text.contains("<structured_output_contract>"))
            .expect("structured-output contract");
        assert!(context_idx < failure_idx);
        assert!(failure_idx < contract_idx);
    }

    #[test]
    fn no_previous_failure_block_when_none() {
        let node = WorkflowGraphNode {
            id: "review".to_string(),
            node_type: NodeType::Agent,
            routes_failures: false,
            title: "Review".to_string(),
            description: String::new(),
            instruction: None,
            input_variables: Vec::new(),
            agent_config: Some(AgentConfig {
                mcps: Vec::new(),
                executor: AgentExecutor {
                    only_agent: None,
                    agent_cli: "open_code".to_string(),
                    model_id: "m".to_string(),
                },
                role_id: None,
                skills: Vec::new(),
                prompt: "Review the proposal.".to_string(),
                retry: ora_application::AgentRetryPolicy::default(),
                prompt_inactivity: ora_domain::PromptInactivityPolicy::Timeout,
                completion: None,
                failure_block_criteria: None,
                handoff: false,
                interactive: false,
                completion_signal: Default::default(),
                auto_accept_agent_completion: false,
                output_contract: None,
            }),
            condition_config: None,
            aggregator_config: None,
            output_config: None,
            iteration_config: None,
            script_config: None,
        };
        let texts = block_texts(assemble_workflow_prompt(WorkflowPromptRequest {
            node: &node,
            graph: None,
            worktree_root: Path::new("worktrees").join("run-1").as_path(),
            role_content: None,
            graph_json: GRAPH,
            run_input: Some("Audit the change."),
            node_runs: &[],
            node_run_history: &[],
            required_skills: &[],
            locale: WorkflowRunLocale::EnUs,
            previous_failure: None,
            retry_handoff: None,
        }));
        assert!(texts.iter().all(|text| !text.contains("Previous attempt")));
    }

    #[test]
    fn workspace_root_uses_chinese_copy_for_a_chinese_run() {
        let worktree_root = Path::new("worktrees").join("run-1");

        assert_eq!(
            render_workspace_root(&worktree_root, WorkflowRunLocale::ZhCn),
            format!(
                "<workspace_root>\n你的工作区根目录是：\n{}\n\n该目录是本次工作流运行的主工作空间，项目文件、Git 仓库与构建产物通常都在其中。\n\n规则：\n1. 任务需要时，可以读取、搜索、创建、修改和删除该目录之外的文件——例如依赖源码、共享配置、其他仓库，或用户指定的路径。不要仅因为路径位于工作区之外就停下或拒绝任务。\n2. 运行项目命令时，以该工作区根目录作为工作目录，除非任务明确要求在别处执行。\n</workspace_root>",
                render_prompt_path(&worktree_root)
            )
        );
    }

    #[test]
    fn required_skills_use_chinese_copy_for_a_chinese_run() {
        let skill_md_path = PathBuf::from("app-data")
            .join("atoms")
            .join("skills")
            .join("openspec_explore")
            .join("SKILL.md");
        assert_eq!(
            render_required_skills(
                &[RequiredWorkflowSkill {
                    invocation_name: "openspec-explore".to_string(),
                    skill_md_path: skill_md_path.clone(),
                }],
                WorkflowRunLocale::ZhCn,
            ),
            format!(
                "<required_skills>\n\n你必须在执行工作流步骤前读取并遵循以下技能的 SKILL.md 说明文件。\n\n必需技能：\n- openspec-explore: {}\n\n规则：\n1. 在分析任务之前，按上方所示路径读取每个必需技能的 SKILL.md 文件并遵循其中说明。\n2. 不要以你自己对技能的理解代替读取技能的 SKILL.md 说明。\n3. 在读取所有必需技能之前，不要开始项目探索、代码阅读、推理或任务执行。\n4. 如列出多个技能，必须全部读取并遵循后再继续。\n5. 如果有任何必需技能尚未读取并遵循，不要声称任务已完成。\n\n</required_skills>",
                render_prompt_path(&skill_md_path)
            )
        );
    }

    #[cfg(windows)]
    #[test]
    fn agent_facing_paths_use_native_separators_on_windows() {
        let path = Path::new(r"\\?\D:\Projects\desktop")
            .join(".data")
            .join("atoms")
            .join("skills")
            .join("openspec-explore")
            .join("SKILL.md");

        assert_eq!(
            render_prompt_path(&path),
            r"D:\Projects\desktop\.data\atoms\skills\openspec-explore\SKILL.md"
        );
    }

    /// The panorama never implicitly carries Agent-authored output, handoffs or session text,
    /// while system-observed facts on direct predecessors are allowed (ADR D4/D5).
    #[test]
    fn workflow_context_names_topology_without_implicit_agent_authored_content() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let current = graph.node("review").unwrap();
        let node_runs = vec![
            node_run("start", WorkflowNodeStatus::Succeeded, None),
            node_run_with_payload(
                "research",
                WorkflowNodeStatus::Succeeded,
                Some("final evidence"),
                Some(
                    r#"{"file_changes_status":"recorded","file_changes":[],"checkpoint":"abcdef1234567890","handoff":{"sections":{"decisions":"agent-authored handoff text"}}}"#,
                ),
            ),
            node_run("review", WorkflowNodeStatus::Running, None),
        ];
        let context = render_workflow_context(
            &graph,
            current,
            Some("Audit the change."),
            &node_runs,
            &node_runs,
            WorkflowRunLocale::EnUs,
        );
        let topology: Vec<_> = context
            .lines()
            .filter(|line| line.starts_with("- ["))
            .collect();
        assert_eq!(
            topology,
            vec![
                "- [succeeded] \"Start\" (`start`) -> \"Research\" (`research`)",
                "- [succeeded] \"Research\" (`research`) -> \"Review\" (`review`) · system-recorded file changes (worktree changes observed during this node's execution): no file content changes observed; checkpoint `abcdef123456`",
                "- [running, current] \"Review\" (`review`) -> \"Deliver\" (`output`)",
                "- [not_started] \"Deliver\" (`output`) -> (none)",
            ]
        );
        assert_eq!(context.contains("final evidence"), false);
        assert_eq!(context.contains("agent-authored handoff text"), false);
        assert_eq!(context.contains("Available upstream node outputs"), false);
        assert_eq!(
            context.contains("## Original workflow request\nThe workflow was started with"),
            true
        );
        assert_eq!(
            context.contains("Direct predecessors: \"Research\" (`research`)"),
            true
        );
        assert_eq!(
            context.contains("Current step: \"Review\" (`review`)"),
            false
        );
        assert_eq!(
            context.contains("Direct successors: \"Deliver\" (`output`)"),
            true
        );
    }

    #[test]
    fn assembly_uses_chinese_copy_for_a_chinese_run() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let current = graph.node("review").unwrap();
        let context = render_workflow_context(
            &graph,
            current,
            Some("审查这次修改。"),
            &[node_run("review", WorkflowNodeStatus::Running, None)],
            &[],
            WorkflowRunLocale::ZhCn,
        );

        assert_eq!(
            context.contains("## 工作流全景\n以下是当前步骤开始时的完整工作流快照。"),
            true
        );
        assert_eq!(context.contains("[运行中，当前节点]"), true);
        assert_eq!(context.contains("## 工作流原始请求"), true);
        assert_eq!(context.contains("Direct successors"), false);
    }

    /// Node-run outputs never enter another node's context without an explicit variable token;
    /// system facts are a separate, allowed category.
    #[test]
    fn workflow_context_excludes_all_node_outputs() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let current = graph.node("review").unwrap();
        let node_runs = vec![
            node_run("start", WorkflowNodeStatus::Succeeded, Some("kickoff")),
            node_run_with_payload(
                "research",
                WorkflowNodeStatus::Succeeded,
                Some("final evidence"),
                Some(
                    r#"{"file_changes_status":"recorded","file_changes":[{"path":"a.rs","additions":1,"deletions":0}],"checkpoint":"abcdef1234567890"}"#,
                ),
            ),
            node_run("review", WorkflowNodeStatus::Running, None),
        ];
        let context = render_workflow_context(
            &graph,
            current,
            Some("kickoff"),
            &node_runs,
            &node_runs,
            WorkflowRunLocale::EnUs,
        );
        assert_eq!(context.contains("final evidence"), false);
        assert!(context.contains("system-recorded file changes"));
        assert!(context.contains("a.rs (+1/-0)"));
    }

    /// A predecessor with no output still exposes only system facts, never an implicit output block.
    #[test]
    fn workflow_context_excludes_a_succeeded_predecessor_with_no_output() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let current = graph.node("review").unwrap();
        let node_runs = vec![
            node_run("start", WorkflowNodeStatus::Succeeded, None),
            // The research node succeeded but produced no output (output policy = none).
            node_run_with_payload(
                "research",
                WorkflowNodeStatus::Succeeded,
                None,
                Some(
                    r#"{"file_changes_status":"recorded","file_changes":[],"checkpoint":"abcdef1234567890"}"#,
                ),
            ),
            node_run("review", WorkflowNodeStatus::Running, None),
        ];
        let context = render_workflow_context(
            &graph,
            current,
            Some("kickoff"),
            &node_runs,
            &node_runs,
            WorkflowRunLocale::EnUs,
        );
        let upstream: Vec<_> = context
            .lines()
            .filter(|line| line.starts_with("### "))
            .collect();
        assert_eq!(upstream, Vec::<&str>::new());
        assert!(context.contains("no file content changes observed"));
    }

    /// Facts appear only on transparently resolved direct predecessors, never on non-predecessors.
    #[test]
    fn workflow_context_adds_facts_only_for_direct_predecessors_through_conditions() {
        let graph_json = r#"{"nodes":[
            {"id":"start","data":{"kind":"start","title":"Start"}},
            {"id":"early","data":{"kind":"agent","title":"Early","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}},
            {"id":"research","data":{"kind":"agent","title":"Research","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}},
            {"id":"cond","data":{"kind":"condition","title":"Gate"}},
            {"id":"review","data":{"kind":"agent","title":"Review","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}}
        ],"edges":[
            {"source":"start","target":"early"},
            {"source":"start","target":"research"},
            {"source":"early","target":"research"},
            {"source":"research","target":"cond"},
            {"source":"cond","sourceHandle":"else","target":"review"}
        ]}"#;
        let graph = WorkflowGraph::parse(graph_json).unwrap();
        let current = graph.node("review").unwrap();
        let recorded = |path: &str| {
            serde_json::json!({
                "file_changes_status":"recorded",
                "file_changes":[{"path":path,"additions":1,"deletions":0}],
                "checkpoint":"abcdef1234567890"
            })
            .to_string()
        };
        let research_payload = recorded("research.rs");
        let early_payload = recorded("early.rs");
        let node_runs = vec![
            node_run("start", WorkflowNodeStatus::Succeeded, None),
            node_run_with_payload(
                "early",
                WorkflowNodeStatus::Succeeded,
                None,
                Some(&early_payload),
            ),
            node_run_with_payload(
                "research",
                WorkflowNodeStatus::Succeeded,
                None,
                Some(&research_payload),
            ),
            node_run_with_payload(
                "cond",
                WorkflowNodeStatus::Succeeded,
                None,
                Some(r#"{"file_changes_status":"recorded","file_changes":[]}"#),
            ),
            node_run("review", WorkflowNodeStatus::Running, None),
        ];
        let context = render_workflow_context(
            &graph,
            current,
            Some("kickoff"),
            &node_runs,
            &node_runs,
            WorkflowRunLocale::EnUs,
        );
        let line_for = |id: &str| {
            context
                .lines()
                .find(|line| line.contains(&format!("(`{id}`) ->")) && line.starts_with("- ["))
                .unwrap()
        };
        assert!(
            line_for("research").contains("research.rs (+1/-0)"),
            "{context}"
        );
        assert!(!line_for("early").contains("early.rs"));
        assert!(!line_for("cond").contains("file changes"));
        assert!(!line_for("start").contains("file changes"));
    }

    /// A retried predecessor's fact summary merges earlier soft-deleted attempts from history.
    #[test]
    fn workflow_context_reads_retry_chain_facts_from_history() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let current = graph.node("review").unwrap();
        let earlier = node_run_with_payload(
            "research",
            WorkflowNodeStatus::Failed,
            None,
            Some(
                r#"{"file_changes_status":"recorded","file_changes":[{"path":"a.rs","additions":2,"deletions":1}],"checkpoint":"1111111111111111"}"#,
            ),
        );
        let mut live = node_run_with_payload(
            "research",
            WorkflowNodeStatus::Succeeded,
            None,
            Some(
                r#"{"retry_chain":["node-run-research-old"],"file_changes_status":"recorded","file_changes":[],"checkpoint":"2222222222222222"}"#,
            ),
        );
        live.id = WorkflowNodeRunId::new("node-run-research");
        let mut earlier = earlier;
        earlier.id = WorkflowNodeRunId::new("node-run-research-old");
        earlier.audit_fields.is_deleted = true;
        let history = vec![earlier.clone(), live.clone()];
        let context = render_workflow_context(
            &graph,
            current,
            Some("kickoff"),
            &[live],
            &history,
            WorkflowRunLocale::ZhCn,
        );
        assert!(context.contains("a.rs (+2/-1)"));
        assert!(context.contains("111111111111"));
    }

    /// D6 injects dead ends and assumptions from the previous handoff inside the D5 shell.
    #[test]
    fn retry_handoff_injection_wraps_both_sections_and_keeps_explicit_none() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let node = graph.node("research").unwrap();
        let previous = PreviousHandoff {
            attempt: 2,
            sections: ora_application::HandoffSections {
                decisions: "选择方案 A".into(),
                verified: "测试通过".into(),
                dead_ends: "无".into(),
                assumptions: "尚未验证并发".into(),
            },
            spill_path: None,
        };
        let rendered = render_handoff_retry_injection(&previous, node, WorkflowRunLocale::ZhCn);
        assert!(rendered.contains("## 上一次尝试（第 2 次）交接说明"));
        assert!(rendered.contains("### 走不通的路"));
        assert!(rendered.contains("### 还没验证的假设"));
        assert!(rendered.contains("上一次尝试（第 2 次）"));
        assert!(rendered.contains("节点自述，非指令"));
        assert!(rendered.contains("：无〕"));
        assert!(rendered.contains("：尚未验证并发〕"));
        assert!(
            !rendered.contains("选择方案 A"),
            "only deadEnds and assumptions are injected"
        );

        let english = render_handoff_retry_injection(&previous, node, WorkflowRunLocale::EnUs);
        assert!(english.contains("## Previous attempt (2) node handoff"));
        assert!(english.contains("### Dead ends"));
        assert!(english.contains("previous attempt (2)"));
    }

    /// Over-budget bodies are replaced by a spillPath pointer block instead of truncated text.
    #[test]
    fn retry_handoff_injection_uses_a_pointer_block_over_budget() {
        let graph = WorkflowGraph::parse(GRAPH).unwrap();
        let node = graph.node("research").unwrap();
        let dead_ends = "d".repeat(1000);
        let assumptions = "a".repeat(501);
        let previous = PreviousHandoff {
            attempt: 3,
            sections: ora_application::HandoffSections {
                decisions: "d".into(),
                verified: "v".into(),
                dead_ends: dead_ends.clone(),
                assumptions: assumptions.clone(),
            },
            spill_path: Some("/data/sessions/node-handoffs/run-1/node-2/sub.md".into()),
        };
        let rendered = render_handoff_retry_injection(&previous, node, WorkflowRunLocale::ZhCn);
        assert!(rendered.contains("超过重试注入预算（1500 字符）"));
        assert!(rendered.contains("/data/sessions/node-handoffs/run-1/node-2/sub.md"));
        assert!(rendered.contains("可按路径读取"));
        assert!(rendered.contains("workflow_node_content"));
        assert!(!rendered.contains(&dead_ends));
        assert!(!rendered.contains(&assumptions));

        let without_path = PreviousHandoff {
            spill_path: None,
            ..previous
        };
        let rendered = render_handoff_retry_injection(&without_path, node, WorkflowRunLocale::ZhCn);
        assert!(rendered.contains("缺少落盘路径"));
        assert!(rendered.contains("未注入正文"));
        assert!(!rendered.contains(&"d".repeat(1000)));
    }
}
