//! System-observed objective facts appended to direct predecessors in the workflow panorama.
//!
//! Facts come from persisted node-run payloads (`file_changes`, `file_changes_status`,
//! `checkpoint`, `retry_chain`) rather than the current worktree or model-written output. A
//! Condition predecessor is transparent: facts resolve through it to the nearest non-Condition
//! predecessors, while Start, Aggregator, containers and other control nodes never carry file
//! change facts.

use ora_application::{
    FileChange, NodeType, WorkflowGraph, WorkflowGraphNode, retry_chain_from_payload,
};
use ora_contracts::WorkflowRunLocale;
use ora_domain::{WorkflowNodeRun, WorkflowNodeStatus};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// Maximum number of changed paths listed in one predecessor fact summary.
pub(crate) const MAX_PREDECESSOR_FACT_FILES: usize = 20;

/// Persisted `payload.file_changes_status` values.
pub(crate) const FILE_CHANGES_RECORDED: &str = "recorded";
pub(crate) const FILE_CHANGES_UNAVAILABLE: &str = "unavailable";

/// Resolves the direct predecessors whose objective facts may be shown.
///
/// Condition predecessors are transparent: the traversal walks their incoming edges until it
/// reaches non-Condition nodes. The panorama still renders the original direct predecessor list;
/// facts attach to the resolved predecessor lines.
pub(crate) fn fact_predecessor_ids(
    graph: &WorkflowGraph,
    current: &WorkflowGraphNode,
) -> BTreeSet<String> {
    let mut resolved = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut queue: Vec<&str> = graph
        .predecessors(&current.id)
        .into_iter()
        .map(|node| node.id.as_str())
        .collect();
    while let Some(id) = queue.pop() {
        if !visited.insert(id.to_string()) {
            continue;
        }
        let Some(node) = graph.node(id) else {
            continue;
        };
        if node.node_type == NodeType::Condition {
            queue.extend(
                graph
                    .predecessors(&node.id)
                    .into_iter()
                    .map(|predecessor| predecessor.id.as_str()),
            );
        } else {
            resolved.insert(id.to_string());
        }
    }
    resolved
}

/// Returns the fact suffix for one panorama line, or `None` when the node carries no facts.
///
/// `history` holds every attempt that can touch this run's worktree — all scopes of this run
/// (including soft-deleted earlier attempts that retry chains reference) plus other runs of the
/// same workspace — so retry-chain aggregation and the parallel-window hint both see them.
pub(crate) fn predecessor_fact_suffix(
    graph: &WorkflowGraph,
    current: &WorkflowGraphNode,
    candidate: &WorkflowGraphNode,
    live_runs: &HashMap<&str, &WorkflowNodeRun>,
    history: &[WorkflowNodeRun],
    locale: WorkflowRunLocale,
) -> Option<String> {
    if !matches!(candidate.node_type, NodeType::Agent | NodeType::Script) {
        return None;
    }
    if !fact_predecessor_ids(graph, current).contains(&candidate.id) {
        return None;
    }
    let live = live_runs.get(candidate.id.as_str())?;
    if matches!(
        live.status,
        WorkflowNodeStatus::Running | WorkflowNodeStatus::Pending
    ) {
        return None;
    }
    let facts = collect_facts(live, history, candidate.node_type == NodeType::Script);
    let parallel = has_parallel_window(graph, live, history);
    Some(render_facts(
        &facts,
        candidate.node_type == NodeType::Script,
        parallel,
        locale,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttemptState {
    Recorded,
    Unavailable,
}

struct AttemptObservation {
    started: bool,
    checkpoint: Option<String>,
    checkpoint_error: Option<String>,
    file_changes: Vec<FileChange>,
    state: AttemptState,
    /// True for rows written before `file_changes_status` existed whose non-empty list is treated
    /// as recorded facts.
    legacy_recorded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FactKind {
    Recorded,
    Incomplete,
    Unavailable,
}

struct PredecessorFacts {
    kind: FactKind,
    file_changes: Vec<FileChange>,
    checkpoint: Option<String>,
    checkpoint_unavailable: bool,
}

fn parse_observation(row: &WorkflowNodeRun) -> AttemptObservation {
    let payload = row
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or(Value::Null);
    let checkpoint = payload
        .get("checkpoint")
        .and_then(Value::as_str)
        .map(str::to_string);
    let checkpoint_error = payload
        .get("checkpoint_error")
        .and_then(Value::as_str)
        .map(str::to_string);
    let file_changes: Vec<FileChange> = payload
        .get("file_changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some(FileChange {
                path: entry.get("path")?.as_str()?.to_string(),
                additions: entry.get("additions").and_then(Value::as_u64).unwrap_or(0),
                deletions: entry.get("deletions").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect();
    let status = payload
        .get("file_changes_status")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (state, legacy_recorded) = match status.as_deref() {
        Some(FILE_CHANGES_RECORDED) => (AttemptState::Recorded, false),
        Some(_) => (AttemptState::Unavailable, false),
        None if !file_changes.is_empty() => (AttemptState::Recorded, true),
        None => (AttemptState::Unavailable, false),
    };
    AttemptObservation {
        started: row.started_at.is_some(),
        checkpoint,
        checkpoint_error,
        file_changes,
        state,
        legacy_recorded,
    }
}

/// Aggregates one live row and its retry chain using the same merge policy as rollback.
fn collect_facts(
    live: &WorkflowNodeRun,
    history: &[WorkflowNodeRun],
    is_script: bool,
) -> PredecessorFacts {
    let chain_ids = retry_chain_from_payload(live.payload.as_deref());
    let history_by_id: HashMap<&str, &WorkflowNodeRun> =
        history.iter().map(|row| (row.id.as_ref(), row)).collect();
    let chain_live = chain_ids.is_empty();
    let mut rows: Vec<&WorkflowNodeRun> = Vec::new();
    let mut missing_chain_attempt = false;
    if !chain_live {
        for id in &chain_ids {
            match history_by_id.get(id.as_str()) {
                Some(row) => rows.push(row),
                None => missing_chain_attempt = true,
            }
        }
    }
    rows.push(live);

    let mut observations: Vec<AttemptObservation> =
        rows.iter().map(|row| parse_observation(row)).collect();
    let first = observations.first();
    let checkpoint = if missing_chain_attempt {
        None
    } else {
        first.and_then(|observation| observation.checkpoint.clone())
    };
    let checkpoint_error = observations
        .iter()
        .find_map(|observation| observation.checkpoint_error.clone());
    let mut merged: Vec<FileChange> = Vec::new();
    for change in observations
        .iter()
        .flat_map(|observation| observation.file_changes.clone())
    {
        match merged.iter_mut().find(|known| known.path == change.path) {
            Some(known) => {
                known.additions = known.additions.saturating_add(change.additions);
                known.deletions = known.deletions.saturating_add(change.deletions);
            }
            None => merged.push(change),
        }
    }
    let any_known = observations
        .iter()
        .any(|observation| observation.state == AttemptState::Recorded);
    let checkpoint_unavailable = checkpoint.is_none() || checkpoint_error.is_some();

    if chain_live {
        // Single settled row: legacy non-empty rows show recorded facts even without a status key.
        let observation = &observations[0];
        let kind = match observation.state {
            AttemptState::Recorded => FactKind::Recorded,
            AttemptState::Unavailable => FactKind::Unavailable,
        };
        return PredecessorFacts {
            kind,
            file_changes: merged,
            checkpoint,
            checkpoint_unavailable,
        };
    }

    // Chain completeness: every started attempt must carry its checkpoint (Agent only) and a
    // recorded status; a missing chain row also makes the chain incomplete.
    let mut complete = !missing_chain_attempt;
    if !is_script && checkpoint.is_none() {
        complete = false;
    }
    for observation in &observations {
        if !observation.started {
            continue;
        }
        if observation.state != AttemptState::Recorded {
            complete = false;
        }
        if !is_script && observation.checkpoint.is_none() {
            complete = false;
        }
        if !observation.legacy_recorded && observation.checkpoint_error.is_some() {
            complete = false;
        }
    }
    let kind = if !any_known {
        FactKind::Unavailable
    } else if complete {
        FactKind::Recorded
    } else {
        FactKind::Incomplete
    };
    let _ = &mut observations;
    PredecessorFacts {
        kind,
        file_changes: merged,
        checkpoint,
        checkpoint_unavailable,
    }
}

/// Reports whether another file-writing node attempt overlapped the predecessor's window.
///
/// `history` carries every attempt that can touch this run's worktree: all scopes of this run plus
/// the Agent and Script attempts of other runs in the same workspace (a run works in its
/// workspace's directory, and worktree admission is shared rather than exclusive, so a concurrent
/// run can change files inside this predecessor's window). Rows of another run resolve their type
/// from the persisted `node_type`, never from this run's frozen graph.
fn has_parallel_window(
    graph: &WorkflowGraph,
    live: &WorkflowNodeRun,
    history: &[WorkflowNodeRun],
) -> bool {
    let Some(started) = live.started_at else {
        return false;
    };
    let finished = live.finished_at.unwrap_or(i64::MAX);
    let mut own: BTreeSet<String> = retry_chain_from_payload(live.payload.as_deref())
        .into_iter()
        .collect();
    own.insert(live.id.to_string());
    history.iter().any(|other| {
        if own.contains(other.id.as_ref()) {
            return false;
        }
        let persisted_writer = matches!(other.node_type.as_str(), "agent" | "script");
        let is_file_writer = if other.run_id == live.run_id {
            match graph.node(&other.node_id) {
                Some(node) => matches!(node.node_type, NodeType::Agent | NodeType::Script),
                None => persisted_writer,
            }
        } else {
            persisted_writer
        };
        if !is_file_writer {
            return false;
        }
        let Some(other_started) = other.started_at else {
            return false;
        };
        let other_finished = other.finished_at.unwrap_or(i64::MAX);
        other_started < finished && other_finished > started
    })
}

fn render_facts(
    facts: &PredecessorFacts,
    is_script: bool,
    parallel: bool,
    locale: WorkflowRunLocale,
) -> String {
    let checkpoint_unavailable = is_script || facts.checkpoint_unavailable;
    let checkpoint = match &facts.checkpoint {
        Some(oid) if !is_script => short_oid(oid),
        _ => String::new(),
    };
    match locale {
        WorkflowRunLocale::ZhCn => {
            let mut text = match facts.kind {
                FactKind::Recorded if facts.file_changes.is_empty() => {
                    "系统记录的文件变更（该节点执行期间观测到的工作树变化）：未观测到文件内容改动"
                        .to_string()
                }
                FactKind::Recorded => format!(
                    "系统记录的文件变更（该节点执行期间观测到的工作树变化）：{}",
                    format_changes(&facts.file_changes, locale)
                ),
                FactKind::Incomplete => {
                    let known = if facts.file_changes.is_empty() {
                        "已知部分没有可用的文件变更记录".to_string()
                    } else {
                        format_changes(&facts.file_changes, locale)
                    };
                    format!(
                        "系统记录的文件变更（该节点执行期间观测到的工作树变化，记录不完整）：{known}"
                    )
                }
                FactKind::Unavailable => {
                    "系统记录的文件变更：改动不可判定（缺少基线或快照不可用）".to_string()
                }
            };
            if parallel && facts.kind != FactKind::Unavailable {
                text.push_str("；该节点执行期间同一工作树还有其他执行，变化可能包含其他执行的改动");
            }
            if checkpoint_unavailable {
                text.push_str("；检查点不可用");
            } else {
                text.push_str(&format!("；检查点 `{checkpoint}`"));
            }
            text
        }
        WorkflowRunLocale::EnUs => {
            let mut text = match facts.kind {
                FactKind::Recorded if facts.file_changes.is_empty() => {
                    "system-recorded file changes (worktree changes observed during this node's \
                     execution): no file content changes observed"
                        .to_string()
                }
                FactKind::Recorded => format!(
                    "system-recorded file changes (worktree changes observed during this node's \
                     execution): {}",
                    format_changes(&facts.file_changes, locale)
                ),
                FactKind::Incomplete => {
                    let known = if facts.file_changes.is_empty() {
                        "known part has no usable file change record".to_string()
                    } else {
                        format_changes(&facts.file_changes, locale)
                    };
                    format!(
                        "system-recorded file changes (worktree changes observed during this node's \
                         execution, incomplete record): {known}"
                    )
                }
                FactKind::Unavailable => {
                    "system-recorded file changes: change attribution undecidable (baseline or \
                     snapshot unavailable)"
                        .to_string()
                }
            };
            if parallel && facts.kind != FactKind::Unavailable {
                text.push_str(
                    "; other executions shared the same worktree during this node's window, so \
                     the changes may include their edits",
                );
            }
            if checkpoint_unavailable {
                text.push_str("; checkpoint unavailable");
            } else {
                text.push_str(&format!("; checkpoint `{checkpoint}`"));
            }
            text
        }
    }
}

fn short_oid(oid: &str) -> String {
    oid.chars().take(12).collect()
}

fn format_changes(changes: &[FileChange], locale: WorkflowRunLocale) -> String {
    let sorted: Vec<&FileChange> = {
        let mut sorted: Vec<&FileChange> = changes.iter().collect();
        sorted.sort_by(|left, right| left.path.cmp(&right.path));
        sorted
    };
    let total_additions: u64 = changes
        .iter()
        .fold(0_u64, |sum, change| sum.saturating_add(change.additions));
    let total_deletions: u64 = changes
        .iter()
        .fold(0_u64, |sum, change| sum.saturating_add(change.deletions));
    let listed: Vec<String> = sorted
        .iter()
        .take(MAX_PREDECESSOR_FACT_FILES)
        .map(|change| {
            format!(
                "{} (+{}/-{})",
                change.path, change.additions, change.deletions
            )
        })
        .collect();
    let remaining = sorted.len().saturating_sub(MAX_PREDECESSOR_FACT_FILES);
    match locale {
        WorkflowRunLocale::ZhCn => {
            let mut text = format!(
                "{} 个文件（+{total_additions}/-{total_deletions}）",
                sorted.len()
            );
            if !listed.is_empty() {
                text.push_str(" — ");
                text.push_str(&listed.join(", "));
            }
            if remaining > 0 {
                text.push_str(&format!(", 另有 {remaining} 个文件"));
            }
            text
        }
        WorkflowRunLocale::EnUs => {
            let mut text = format!(
                "{} file(s) (+{total_additions}/-{total_deletions})",
                sorted.len()
            );
            if !listed.is_empty() {
                text.push_str(" — ");
                text.push_str(&listed.join(", "));
            }
            if remaining > 0 {
                text.push_str(&format!(", and {remaining} more file(s)"));
            }
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::WorkflowGraph;
    use ora_domain::{AuditFields, WorkflowNodeRunId, WorkflowRunId};
    use serde_json::json;

    const GRAPH: &str = r#"{"nodes":[
        {"id":"start","data":{"kind":"start","title":"Start"}},
        {"id":"research","data":{"kind":"agent","title":"Research","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}},
        {"id":"cond","data":{"kind":"condition","title":"Gate"}},
        {"id":"review","data":{"kind":"agent","title":"Review","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}}
    ],"edges":[
        {"source":"start","target":"research"},
        {"source":"research","target":"cond"},
        {"source":"cond","sourceHandle":"else","target":"review"}
    ]}"#;

    fn published_graph() -> WorkflowGraph {
        WorkflowGraph::parse(GRAPH).unwrap()
    }

    fn row(
        id: &str,
        node_id: &str,
        status: WorkflowNodeStatus,
        payload: Value,
        started: i64,
        finished: Option<i64>,
    ) -> WorkflowNodeRun {
        WorkflowNodeRun::new(
            WorkflowNodeRunId::new(id),
            WorkflowRunId::new("run-1"),
            ora_domain::WorkflowScopeId::new("root:test"),
            node_id,
            "agent",
            /*session_id*/ None,
            status,
            /*input*/ None,
            /*output*/ None,
            /*error*/ None,
            Some(payload.to_string()),
            Some(started),
            finished,
            AuditFields::new(started, finished.unwrap_or(started), false),
        )
    }

    /// Condition predecessors resolve transparently to the nearest non-Condition predecessor.
    #[test]
    fn condition_is_transparent_and_control_nodes_have_no_facts() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let ids = fact_predecessor_ids(&graph, current);
        assert!(ids.contains("research"));
        assert!(!ids.contains("cond"));
        let history = vec![
            row(
                "nr-1",
                "research",
                WorkflowNodeStatus::Succeeded,
                json!({"file_changes_status":"recorded","file_changes":[],"checkpoint":"abcdef1234567890"}),
                1,
                Some(2),
            ),
            row(
                "nr-cond",
                "cond",
                WorkflowNodeStatus::Succeeded,
                json!({"file_changes_status":"recorded","file_changes":[]}),
                2,
                Some(3),
            ),
        ];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let research = graph.node("research").unwrap();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            research,
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("未观测到文件内容改动"));
        assert!(fact.contains("abcdef123456"));
        let cond = graph.node("cond").unwrap();
        assert!(
            predecessor_fact_suffix(
                &graph,
                current,
                cond,
                &live,
                &history,
                WorkflowRunLocale::ZhCn
            )
            .is_none()
        );
    }

    /// More than 20 paths keep totals and explicitly state the remaining count.
    #[test]
    fn change_summary_lists_twenty_paths_and_announces_the_rest() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let changes: Vec<Value> = (0..23)
            .map(|index| json!({"path": format!("src/{index:02}.rs"), "additions": 1, "deletions": 0}))
            .collect();
        let history = vec![row(
            "nr-1",
            "research",
            WorkflowNodeStatus::Succeeded,
            json!({"file_changes_status":"recorded","file_changes":changes,"checkpoint":"abcdef1234567890"}),
            1,
            Some(2),
        )];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            graph.node("research").unwrap(),
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("23 个文件（+23/-0）"));
        assert!(fact.contains("src/00.rs (+1/-0)"));
        assert!(fact.contains("src/19.rs (+1/-0)"));
        assert!(!fact.contains("src/20.rs"));
        assert!(fact.contains("另有 3 个文件"));
    }

    /// Retry chains aggregate every attempt and mark incomplete chains without claiming no changes.
    #[test]
    fn retry_chain_merges_attempts_and_marks_incomplete_records() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let history = vec![
            row(
                "nr-1",
                "research",
                WorkflowNodeStatus::Failed,
                json!({
                    "file_changes_status":"recorded",
                    "file_changes":[{"path":"a.rs","additions":2,"deletions":1}],
                    "checkpoint":"1111111111111111"
                }),
                1,
                Some(2),
            ),
            row(
                "nr-2",
                "research",
                WorkflowNodeStatus::Succeeded,
                json!({
                    "retry_chain":["nr-1"],
                    "file_changes_status":"recorded",
                    "file_changes":[],
                    "checkpoint":"2222222222222222"
                }),
                3,
                Some(4),
            ),
        ];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            graph.node("research").unwrap(),
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("a.rs (+2/-1)"));
        assert!(fact.contains("111111111111"));

        // A missing checkpoint on the second attempt makes the chain incomplete.
        let history = vec![
            row(
                "nr-1",
                "research",
                WorkflowNodeStatus::Failed,
                json!({
                    "file_changes_status":"recorded",
                    "file_changes":[{"path":"a.rs","additions":2,"deletions":1}],
                    "checkpoint":"1111111111111111"
                }),
                1,
                Some(2),
            ),
            row(
                "nr-2",
                "research",
                WorkflowNodeStatus::Succeeded,
                json!({
                    "retry_chain":["nr-1"],
                    "file_changes_status":"recorded",
                    "file_changes":[],
                    "checkpoint_error":"git failed"
                }),
                3,
                Some(4),
            ),
        ];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            graph.node("research").unwrap(),
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("记录不完整"));
        assert!(fact.contains("a.rs (+2/-1)"));
        assert!(!fact.contains("未观测到文件内容改动"));
        assert!(fact.contains("检查点不可用"));
    }

    /// Unavailable statuses and legacy empty rows render undecidable; legacy non-empty shows facts.
    #[test]
    fn unavailable_and_legacy_rows_distinguish_undecidable_from_no_changes() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let check = |payload: Value| {
            let history = vec![row(
                "nr-1",
                "research",
                WorkflowNodeStatus::Succeeded,
                payload,
                1,
                Some(2),
            )];
            let live: HashMap<&str, &WorkflowNodeRun> = history
                .iter()
                .map(|row| (row.node_id.as_str(), row))
                .collect();
            predecessor_fact_suffix(
                &graph,
                current,
                graph.node("research").unwrap(),
                &live,
                &history,
                WorkflowRunLocale::ZhCn,
            )
            .unwrap()
        };
        assert!(
            check(json!({"file_changes_status":"unavailable"}))
                .contains("改动不可判定（缺少基线或快照不可用）")
        );
        assert!(check(json!({})).contains("改动不可判定"));
        let legacy = check(
            json!({"file_changes":[{"path":"legacy.rs","additions":1,"deletions":1}],"checkpoint":"abcdef123456"}),
        );
        assert!(legacy.contains("legacy.rs (+1/-1)"));
    }

    /// A script predecessor shows its own changes and always marks the checkpoint unavailable.
    #[test]
    fn script_predecessor_reports_changes_with_unavailable_checkpoint() {
        let graph_json = r#"{"nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"script","data":{"kind":"script","scriptConfig":{"runtime":"bash","source":{"kind":"inline","code":"true"},"inputs":[],"outputs":[]}}},
            {"id":"review","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"p"}}}
        ],"edges":[{"source":"start","target":"script"},{"source":"script","target":"review"}]}"#;
        let graph = WorkflowGraph::parse(graph_json).unwrap();
        let current = graph.node("review").unwrap();
        let history = vec![row(
            "nr-1",
            "script",
            WorkflowNodeStatus::Succeeded,
            json!({"file_changes_status":"recorded","file_changes":[{"path":"out.txt","additions":3,"deletions":0}]}),
            1,
            Some(2),
        )];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            graph.node("script").unwrap(),
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("out.txt (+3/-0)"));
        assert!(fact.contains("检查点不可用"));
    }

    /// Overlapping sibling executions append the parallel ownership hint.
    #[test]
    fn overlapping_parallel_attempt_adds_the_shared_worktree_hint() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let mut research = row(
            "nr-1",
            "research",
            WorkflowNodeStatus::Succeeded,
            json!({
                "file_changes_status":"recorded",
                "file_changes":[{"path":"a.rs","additions":1,"deletions":0}],
                "checkpoint":"abcdef123456"
            }),
            1,
            Some(4),
        );
        research.scope_id = ora_domain::WorkflowScopeId::new("root:test");
        let sibling = row(
            "nr-2",
            "other",
            WorkflowNodeStatus::Succeeded,
            json!({}),
            2,
            Some(5),
        );
        let history = vec![research, sibling];
        let live: HashMap<&str, &WorkflowNodeRun> = history
            .iter()
            .map(|row| (row.node_id.as_str(), row))
            .collect();
        let fact = predecessor_fact_suffix(
            &graph,
            current,
            graph.node("research").unwrap(),
            &live,
            &history,
            WorkflowRunLocale::ZhCn,
        )
        .unwrap();
        assert!(fact.contains("可能包含其他执行的改动"));
    }

    /// Attempts of another scope and of another run in the same workspace also add the hint, while
    /// windows that do not overlap and non-writing rows do not.
    #[test]
    fn other_scope_and_other_run_attempts_add_the_hint_only_when_they_overlap() {
        let graph = published_graph();
        let current = graph.node("review").unwrap();
        let research = row(
            "nr-1",
            "research",
            WorkflowNodeStatus::Succeeded,
            json!({
                "file_changes_status":"recorded",
                "file_changes":[{"path":"a.rs","additions":1,"deletions":0}],
                "checkpoint":"abcdef123456"
            }),
            10,
            Some(20),
        );
        // A Loop/foreach member of this run, in its own round scope, running inside the window.
        let mut member = row(
            "nr-member",
            "writer",
            WorkflowNodeStatus::Succeeded,
            json!({}),
            12,
            Some(14),
        );
        member.scope_id = ora_domain::WorkflowScopeId::new("round:loop-1:1");
        // Another run of the same workspace sharing the worktree during the window.
        let mut other_run = row(
            "nr-other",
            "other-agent",
            WorkflowNodeStatus::Succeeded,
            json!({}),
            15,
            Some(18),
        );
        other_run.run_id = WorkflowRunId::new("run-2");
        // A container row performs no worktree write of its own.
        let mut container = row(
            "nr-loop",
            "loop",
            WorkflowNodeStatus::Succeeded,
            json!({}),
            12,
            Some(14),
        );
        container.node_type = "loop".to_string();
        // An attempt that ended before this predecessor started.
        let mut earlier = row(
            "nr-earlier",
            "writer",
            WorkflowNodeStatus::Succeeded,
            json!({}),
            1,
            Some(5),
        );
        earlier.scope_id = ora_domain::WorkflowScopeId::new("round:loop-1:0");

        let fact_with = |extra: WorkflowNodeRun| {
            let history = vec![research.clone(), extra];
            let live: HashMap<&str, &WorkflowNodeRun> = history
                .iter()
                .map(|row| (row.node_id.as_str(), row))
                .collect();
            predecessor_fact_suffix(
                &graph,
                current,
                graph.node("research").unwrap(),
                &live,
                &history,
                WorkflowRunLocale::ZhCn,
            )
            .unwrap()
        };
        assert!(fact_with(member).contains("可能包含其他执行的改动"));
        assert!(fact_with(other_run).contains("可能包含其他执行的改动"));
        assert!(!fact_with(container).contains("可能包含其他执行的改动"));
        assert!(!fact_with(earlier).contains("可能包含其他执行的改动"));
    }
}
