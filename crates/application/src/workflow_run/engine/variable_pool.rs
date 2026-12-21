use crate::workflow_run::engine::aggregator::AggregatorConfig;
use crate::workflow_run::engine::graph::{AgentOutputContract, WorkflowGraph, WorkflowGraphNode};
use crate::workflow_run::engine::iteration::IterationConfig;
use crate::workflow_run::engine::node_type::NodeType;
use crate::workflow_run::engine::structured_output::declared_property_type;
use crate::workflow_run::engine::variable_value::normalize_workflow_value;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;

/// A declared workflow variable and the node that owns writes to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowVariableDefinition {
    pub value_type: String,
    pub writer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
}

/// The run-scoped variable pool persisted inside `workflow_runs.payload`.
///
/// Selectors use the Dify-style fully qualified form `{node_id}.{variable_name}`. The qualified
/// key keeps lookup unambiguous while still allowing different nodes to expose the same short
/// variable name, such as `agent-a.text` and `agent-b.text`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowVariablePool {
    pub revision: u64,
    pub catalog: BTreeMap<String, WorkflowVariableDefinition>,
    pub values: BTreeMap<String, Value>,
}

/// A fully-qualified reference to one workflow variable: `{node_id}.{root}` plus an optional
/// nested object path, serialized on the wire as `["node_id", "root", ...path]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableSelector {
    pub node_id: String,
    pub root: String,
    pub nested: Vec<String>,
}

impl VariableSelector {
    /// Builds a selector from its fully-qualified parts.
    pub fn new(node_id: String, root: String, nested: Vec<String>) -> Self {
        Self {
            node_id,
            root,
            nested,
        }
    }

    /// Parses the wire form `["node-id", "root", ...nested]`, rejecting empty node ids or roots.
    pub fn try_from_parts(parts: &[String]) -> Option<Self> {
        let mut parts = parts.iter();
        let node_id = parts.next()?;
        let root = parts.next()?;
        if node_id.is_empty() || root.is_empty() {
            return None;
        }
        Some(Self {
            node_id: node_id.clone(),
            root: root.clone(),
            nested: parts.cloned().collect(),
        })
    }

    /// The pool key, `{node_id}.{root}`, which is unique within one run.
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.node_id, self.root)
    }
}

/// Errors raised when a node attempts to access or mutate the run variable pool.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorkflowVariablePoolError {
    #[error("workflow variable is not declared: {selector}")]
    Undeclared { selector: String },
    #[error("workflow variable is owned by {expected_writer}, not {actual_writer}: {selector}")]
    InvalidWriter {
        selector: String,
        expected_writer: String,
        actual_writer: String,
    },
    #[error("workflow variable value does not match declared type {value_type}: {selector}")]
    TypeMismatch {
        selector: String,
        value_type: String,
    },
    #[error("workflow variable value exceeds maximum length {max_length}: {selector}")]
    LengthExceeded { selector: String, max_length: usize },
    #[error("workflow variable has no object path segment {segment}: {selector}")]
    PathMissing { selector: String, segment: String },
    #[error("workflow variable is not an object, so path {path} cannot be resolved: {selector}")]
    PathNotObject { selector: String, path: String },
}

/// Why an iteration node's selectors cannot be statically typed against the graph's variable
/// declarations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum IterationDeclarationError {
    #[error("iteration source {selector} is not declared")]
    IteratorUndeclared { selector: String },
    #[error("iteration source {selector} must be an array type, but is {value_type}")]
    IteratorNotArray {
        selector: String,
        value_type: String,
    },
    #[error("iteration source {selector} is produced inside the iteration's own region")]
    IteratorInsideOwnRegion { selector: String },
    #[error("collect target {selector} is not a node inside the iteration region")]
    CollectOutsideRegion { selector: String },
    #[error("collect target {selector} is not a declared variable")]
    CollectUndeclared { selector: String },
}

/// Why an aggregator node's selectors cannot be statically validated against the graph's
/// variable declarations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum AggregatorDeclarationError {
    #[error("aggregator selector {selector} is not declared")]
    SelectorUndeclared { selector: String },
    #[error(
        "aggregator selector {selector} is produced by {producer}, which is not a transitive predecessor"
    )]
    ProducerNotPredecessor { selector: String, producer: String },
    #[error(
        "aggregator selector {selector} has type {actual}, but the aggregation requires {expected}"
    )]
    SelectorTypeMismatch {
        selector: String,
        expected: String,
        actual: String,
    },
}

/// Why a derived (iteration or aggregator) node's selectors cannot be statically typed against
/// the graph's variable declarations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum DerivedDeclarationError {
    #[error(transparent)]
    Iteration(#[from] IterationDeclarationError),
    #[error(transparent)]
    Aggregator(#[from] AggregatorDeclarationError),
}

impl WorkflowVariablePool {
    /// Proves that the user-global namespace still contains its immutable graph declarations
    /// and initial values. A node owning that namespace makes the proof ambiguous.
    pub fn has_stable_user_globals(&self, graph: &WorkflowGraph) -> bool {
        if graph
            .nodes()
            .any(|node| node.id == "global" || node.id.starts_with("global."))
        {
            return false;
        }
        let globals = graph
            .global_variables()
            .iter()
            .filter(|v| v.name.starts_with("global."));
        let mut count = 0;
        for global in globals {
            count += 1;
            if self.catalog.get(&global.name).is_none_or(|definition| {
                definition.writer != "global"
                    || definition.value_type != global.value_type
                    || definition.max_length.is_some()
            }) || global.value.is_none()
                || self.values.get(&global.name) != global.value.as_ref()
            {
                return false;
            }
        }
        count > 0
            && count
                == self
                    .catalog
                    .iter()
                    .filter(|(key, definition)| {
                        key.starts_with("global.") || definition.writer == "global"
                    })
                    .count()
    }

    /// Creates declarations for explicit Start inputs and node outputs in the current graph.
    ///
    /// Composite (iteration) nodes are declared in a second pass: their exposed types derive
    /// from the base catalog, and sequential iterations may iterate over an earlier iteration's
    /// exposed arrays, so they are processed in topological order.
    pub fn from_graph(graph: &WorkflowGraph) -> Self {
        let mut pool = Self::default();

        for variable in graph.global_variables() {
            let writer = variable.name.split('.').next().unwrap_or("global");
            pool.declare(&variable.name, &variable.value_type, writer);
            if let Some(value) = variable.value.clone() {
                pool.values.insert(variable.name.clone(), value);
            }
        }

        for node in graph.nodes() {
            declare_base_node_variables(&mut pool, node);
            if let Some((config, _)) = graph.loop_body(&node.id) {
                for output in &config.outputs {
                    pool.declare(&format!("{}.{}", node.id, output.name), "any", &node.id);
                }
            }
        }

        // Parsed graphs already passed `validate_derived_declarations`, so declaration
        // failures here are impossible; skipping keeps `from_graph` total for hand-built
        // graphs in tests.
        let _ = declare_derived_variables(&mut pool, graph);
        pool
    }

    /// Declares one fully qualified variable if it has not already been declared.
    pub fn declare(&mut self, selector: &str, value_type: &str, writer: &str) {
        self.catalog
            .entry(selector.to_string())
            .or_insert_with(|| WorkflowVariableDefinition {
                value_type: value_type.to_string(),
                writer: writer.to_string(),
                max_length: None,
            });
    }

    /// Reads a variable value without exposing the mutable backing map to callers.
    pub fn get(&self, selector: &str) -> Result<Option<&Value>, WorkflowVariablePoolError> {
        if !self.catalog.contains_key(selector) {
            return Err(WorkflowVariablePoolError::Undeclared {
                selector: selector.to_string(),
            });
        }
        Ok(self.values.get(selector))
    }

    /// Resolves a fully-qualified selector, walking nested object fields past the root variable.
    ///
    /// `Ok(None)` means the variable is declared but not yet assigned; a declared selector whose
    /// object path cannot be traversed is a hard error so callers fail instead of misreading.
    pub fn resolve(
        &self,
        selector: &VariableSelector,
    ) -> Result<Option<&Value>, WorkflowVariablePoolError> {
        let qualified = selector.qualified();
        if !self.catalog.contains_key(&qualified) {
            return Err(WorkflowVariablePoolError::Undeclared {
                selector: qualified,
            });
        }
        let Some(mut value) = self.values.get(&qualified) else {
            return Ok(None);
        };
        for segment in &selector.nested {
            match value {
                Value::Object(map) => {
                    value =
                        map.get(segment)
                            .ok_or_else(|| WorkflowVariablePoolError::PathMissing {
                                selector: format!("{qualified}.{}", selector.nested.join(".")),
                                segment: segment.clone(),
                            })?;
                }
                _ => {
                    return Err(WorkflowVariablePoolError::PathNotObject {
                        selector: qualified.clone(),
                        path: selector.nested.join("."),
                    });
                }
            }
        }
        Ok(Some(value))
    }

    /// Writes a variable only through its declared owner and advances the mutation revision.
    pub fn set(
        &mut self,
        selector: &str,
        writer: &str,
        value: Value,
    ) -> Result<(), WorkflowVariablePoolError> {
        let definition =
            self.catalog
                .get(selector)
                .ok_or_else(|| WorkflowVariablePoolError::Undeclared {
                    selector: selector.to_string(),
                })?;
        if definition.writer != writer {
            return Err(WorkflowVariablePoolError::InvalidWriter {
                selector: selector.to_string(),
                expected_writer: definition.writer.clone(),
                actual_writer: writer.to_string(),
            });
        }
        let value = normalize_workflow_value(value, &definition.value_type).ok_or_else(|| {
            WorkflowVariablePoolError::TypeMismatch {
                selector: selector.to_string(),
                value_type: definition.value_type.clone(),
            }
        })?;
        if let (Some(max_length), Value::String(value)) = (definition.max_length, &value)
            && value.chars().count() > max_length
        {
            return Err(WorkflowVariablePoolError::LengthExceeded {
                selector: selector.to_string(),
                max_length,
            });
        }
        self.values.insert(selector.to_string(), value);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
}

/// Declares one non-composite node's base variables: the shared `.output` for data-producing
/// nodes, Start inputs, and structured-output objects. Iteration and aggregator nodes declare
/// nothing here; their exposed variables derive from these declarations in a second pass.
fn declare_base_node_variables(pool: &mut WorkflowVariablePool, node: &WorkflowGraphNode) {
    if node.routes_failures {
        pool.declare(&format!("{}.errorType", node.id), "string", &node.id);
        pool.declare(&format!("{}.errorMessage", node.id), "string", &node.id);
    }
    if !matches!(
        node.node_type,
        NodeType::Start | NodeType::Condition | NodeType::Iteration | NodeType::Aggregator
    ) {
        pool.declare(&format!("{}.output", node.id), "string", &node.id);
    }
    match node.node_type {
        NodeType::Start => {
            // `{start_id}.input` is the reserved free-text selector for the run's kickoff
            // instruction. It matches the stable selector the editor catalog always exposes,
            // so a prompt may reference it even when no run has supplied text yet.
            pool.declare(&format!("{}.input", node.id), "string", &node.id);
            for variable in &node.input_variables {
                let selector = format!("{}.{}", node.id, variable.name);
                pool.declare(&selector, &variable.value_type, &node.id);
                if let Some(definition) = pool.catalog.get_mut(&selector) {
                    definition.max_length = variable.max_length;
                }
                if let Some(value) = variable.value.clone() {
                    pool.values.insert(selector, value);
                }
            }
        }
        NodeType::Agent => {
            if let Some(config) = node.agent_config.as_ref() {
                if let Some(AgentOutputContract::Structured { .. }) =
                    config.output_contract.as_ref()
                {
                    pool.declare(
                        &format!("{}.structured_output", node.id),
                        "object",
                        &node.id,
                    );
                }
                if config.handoff {
                    let selector = format!("{}.handoff", node.id);
                    pool.declare(&selector, "string", &node.id);
                    if let Some(definition) = pool.catalog.get_mut(&selector) {
                        definition.max_length =
                            Some(crate::workflow_run::engine::handoff::HANDOFF_VARIABLE_MAX_LENGTH);
                    }
                }
            }
        }
        NodeType::Script => {
            pool.declare(&format!("{}.stdout", node.id), "string", &node.id);
            pool.declare(&format!("{}.stderr", node.id), "string", &node.id);
            pool.declare(&format!("{}.exitCode", node.id), "number", &node.id);
            if let Some(config) = node.script_config.as_ref() {
                for output in &config.outputs {
                    pool.declare(
                        &format!("{}.{}", node.id, output.name),
                        &output.value_type,
                        &node.id,
                    );
                }
            }
        }
        _ => {}
    }
}

/// Derives the element type an iteration's `{iter}.item` binds from the source array type
/// (`array[string]` → `string`; untyped arrays → `any`).
fn iteration_item_type(source_type: &str) -> &str {
    match source_type {
        "array" | "array[any]" => "any",
        "array[string]" => "string",
        "array[number]" => "number",
        "array[object]" => "object",
        "array[boolean]" => "boolean",
        "array[file]" => "file",
        _ => "any",
    }
}

/// Validates one iteration config against the working catalog and declares its five variables:
/// `item`, `index`, `output`, `entries`, and `failed_count` (ADR "iteration composite runtime"
/// D3). Called in topological order so a later iteration may iterate an earlier one's arrays.
fn declare_iteration_input(
    pool: &mut WorkflowVariablePool,
    graph: &WorkflowGraph,
    node_id: &str,
    config: &IterationConfig,
) -> Result<(), IterationDeclarationError> {
    let selector = &config.iterator_selector;
    let root = selector.qualified();
    let iterator_selector = if selector.nested.is_empty() {
        root.clone()
    } else {
        format!("{root}.{}", selector.nested.join("."))
    };
    let undeclared = || IterationDeclarationError::IteratorUndeclared {
        selector: iterator_selector.clone(),
    };
    let definition = pool.catalog.get(&root).ok_or_else(undeclared)?;
    let source_type = if selector.nested.is_empty() {
        definition.value_type.clone()
    } else {
        // Runtime values live under the root key. Only the producer's schema can type a path
        // before the Agent runs, so a bare object declaration cannot authorize a nested source.
        let contract = graph
            .node(&selector.node_id)
            .and_then(|node| node.agent_config.as_ref())
            .and_then(|config| config.output_contract.as_ref());
        match contract {
            Some(AgentOutputContract::Structured { schema, .. })
                if selector.root == "structured_output"
                    && definition.writer == selector.node_id =>
            {
                declared_property_type(schema, &selector.nested).ok_or_else(undeclared)?
            }
            _ => return Err(undeclared()),
        }
    };
    if !source_type.starts_with("array") {
        return Err(IterationDeclarationError::IteratorNotArray {
            selector: iterator_selector,
            value_type: source_type,
        });
    }
    if graph
        .region(node_id)
        .is_some_and(|region| region.contains(&definition.writer))
    {
        return Err(IterationDeclarationError::IteratorInsideOwnRegion {
            selector: iterator_selector,
        });
    }

    pool.declare(
        &format!("{node_id}.item"),
        iteration_item_type(&source_type),
        node_id,
    );
    pool.declare(&format!("{node_id}.index"), "number", node_id);
    Ok(())
}

/// Declares results after the region's derived producers have been typed.
fn declare_iteration_output(
    pool: &mut WorkflowVariablePool,
    graph: &WorkflowGraph,
    node_id: &str,
    config: &IterationConfig,
) -> Result<(), IterationDeclarationError> {
    // The collect target must be a region member that declares the collected variable; its
    // declared type T fixes `{iter}.output` as `array[T]` for every error strategy.
    let collect_selector = config.collect_selector.qualified();
    if !graph
        .region(node_id)
        .is_some_and(|region| region.contains(&config.collect_selector.node_id))
    {
        return Err(IterationDeclarationError::CollectOutsideRegion {
            selector: collect_selector,
        });
    }
    let collect_type = pool
        .catalog
        .get(&collect_selector)
        .map(|definition| definition.value_type.clone())
        .ok_or(IterationDeclarationError::CollectUndeclared {
            selector: collect_selector,
        })?;

    pool.declare(
        &format!("{node_id}.output"),
        &format!("array[{collect_type}]"),
        node_id,
    );
    pool.declare(&format!("{node_id}.entries"), "array[object]", node_id);
    pool.declare(&format!("{node_id}.failed_count"), "number", node_id);
    Ok(())
}

/// Declares every iteration or aggregator node's exposed variables in topological order.
///
/// Returns the failing node's id together with the error so parse-time validation can point
/// the author at the offending node. Both kinds share one pass because they feed each other:
/// an aggregator may consume an iteration's exposed arrays, and a downstream iteration may
/// iterate an aggregator's output.
fn declare_derived_variables(
    pool: &mut WorkflowVariablePool,
    graph: &WorkflowGraph,
) -> Result<(), (String, DerivedDeclarationError)> {
    for node in graph.nodes_in_topological_order() {
        let failure = if let Some(config) = node.iteration_config.as_ref() {
            let iteration_error =
                |error| (node.id.clone(), DerivedDeclarationError::Iteration(error));
            declare_iteration_input(pool, graph, &node.id, config).map_err(iteration_error)?;
            for member in graph
                .nodes_in_topological_order()
                .into_iter()
                .filter(|member| graph.region_owner(&member.id) == Some(node.id.as_str()))
            {
                if let Some(config) = &member.aggregator_config {
                    declare_one_aggregator(pool, graph, &member.id, config).map_err(|error| {
                        (
                            member.id.clone(),
                            DerivedDeclarationError::Aggregator(error),
                        )
                    })?;
                }
            }
            declare_iteration_output(pool, graph, &node.id, config)
                .map_err(DerivedDeclarationError::Iteration)
        } else if let Some(config) = node.aggregator_config.as_ref() {
            if graph.region_owner(&node.id).is_none() {
                declare_one_aggregator(pool, graph, &node.id, config)
                    .map_err(DerivedDeclarationError::Aggregator)
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        if let Err(error) = failure {
            return Err((node.id.clone(), error));
        }
    }
    Ok(())
}

/// Validates one aggregator config against the working catalog and declares its typed
/// `{id}.output` (V1 contract: source must be a global or a static transitive predecessor,
/// all selectors share one declared type).
///
/// Mutual exclusion between sibling branches is irrelevant here: producers on both branches are
/// predecessors because their edges feed the aggregator, so each candidate is available exactly
/// when its branch ran. Only producers outside the upstream closure — self, downstream, or
/// unrelated nodes — are rejected, because their variables can never be assigned when the
/// aggregator runs.
fn declare_one_aggregator(
    pool: &mut WorkflowVariablePool,
    graph: &WorkflowGraph,
    node_id: &str,
    config: &AggregatorConfig,
) -> Result<(), AggregatorDeclarationError> {
    let predecessors: HashSet<&str> = graph
        .transitive_predecessors(node_id)
        .iter()
        .map(|node| node.id.as_str())
        .collect();
    let mut expected_type: Option<String> = None;
    for selector in &config.variables {
        let qualified = selector.qualified();
        // Producer identity separates node variables (the qualified prefix names a graph node,
        // so it must be upstream) from global/system variables (declared without a producer
        // node, always available). The predecessor check runs first so self, downstream, and
        // lateral references all report the reachability failure even before typing.
        if graph.node(&selector.node_id).is_some()
            && !predecessors.contains(selector.node_id.as_str())
        {
            return Err(AggregatorDeclarationError::ProducerNotPredecessor {
                selector: qualified,
                producer: selector.node_id.clone(),
            });
        }
        let declared = pool.catalog.get(&qualified).ok_or_else(|| {
            AggregatorDeclarationError::SelectorUndeclared {
                selector: qualified.clone(),
            }
        })?;
        let actual = declared.value_type.clone();
        match &expected_type {
            None => expected_type = Some(actual),
            Some(expected) if *expected != actual => {
                return Err(AggregatorDeclarationError::SelectorTypeMismatch {
                    selector: qualified,
                    expected: expected.clone(),
                    actual,
                });
            }
            _ => {}
        }
    }
    pool.declare(
        &format!("{node_id}.output"),
        expected_type.as_deref().unwrap_or("any"),
        node_id,
    );
    Ok(())
}

/// Graph-parse-time validation of every iteration, aggregator, and script node's selectors against
/// the graph's derived variable declarations. Graphs without any of those kinds short-circuit so
/// per-wave parsing pays nothing.
pub(super) fn validate_derived_declarations(
    graph: &WorkflowGraph,
) -> Result<(), crate::workflow_run::engine::graph::GraphError> {
    let has_script_inputs = graph.execution_scopes().into_iter().any(|scope| {
        scope.nodes().any(|node| {
            node.script_config
                .as_ref()
                .is_some_and(|config| !config.inputs.is_empty())
        })
    });
    if !has_script_inputs
        && !graph.nodes().any(|node| {
            node.node_type == NodeType::Iteration || node.node_type == NodeType::Aggregator
        })
    {
        return Ok(());
    }
    let mut pool = WorkflowVariablePool::default();
    for variable in graph.global_variables() {
        let writer = variable.name.split('.').next().unwrap_or("global");
        pool.declare(&variable.name, &variable.value_type, writer);
    }
    for node in graph.nodes() {
        declare_base_node_variables(&mut pool, node);
        if let Some((config, _)) = graph.loop_body(&node.id) {
            for output in &config.outputs {
                pool.declare(&format!("{}.{}", node.id, output.name), "any", &node.id);
            }
        }
    }
    declare_derived_variables(&mut pool, graph).map_err(|(node_id, error)| match error {
        DerivedDeclarationError::Iteration(iteration) => {
            crate::workflow_run::engine::graph::GraphError::InvalidIteration {
                node_id,
                reason: iteration.to_string(),
            }
        }
        DerivedDeclarationError::Aggregator(aggregator) => {
            crate::workflow_run::engine::graph::GraphError::InvalidAggregator {
                node_id,
                reason: aggregator.to_string(),
            }
        }
    })?;
    if has_script_inputs {
        validate_script_input_declarations(graph, &pool)?;
        for node in graph.nodes() {
            if let Some((loop_config, body)) = graph.loop_body(&node.id) {
                let mut loop_pool = pool.clone();
                loop_pool.declare(&format!("{}.iteration", node.id), "number", &node.id);
                for variable in &loop_config.variables {
                    loop_pool.declare(
                        &format!("{}.{}", node.id, variable.name),
                        &variable.value_type,
                        &node.id,
                    );
                }
                for body_node in body.nodes() {
                    declare_base_node_variables(&mut loop_pool, body_node);
                }
                let _ = declare_derived_variables(&mut loop_pool, body);
                validate_script_input_declarations(body, &loop_pool)?;
            }
        }
    }
    Ok(())
}

/// Validates that every `script` node's `inputs` selector refers to a declared variable in `pool`
/// and, when it names a node in `graph`, that producer is a static transitive predecessor.
fn validate_script_input_declarations(
    graph: &WorkflowGraph,
    pool: &WorkflowVariablePool,
) -> Result<(), crate::workflow_run::engine::graph::GraphError> {
    for node in graph.nodes() {
        let Some(config) = node.script_config.as_ref() else {
            continue;
        };
        if config.inputs.is_empty() {
            continue;
        }
        let predecessors: HashSet<&str> = graph
            .transitive_predecessors(&node.id)
            .iter()
            .map(|pred| pred.id.as_str())
            .collect();
        for binding in &config.inputs {
            let selector = &binding.variable_selector;
            let qualified = selector.qualified();
            if graph.node(&selector.node_id).is_some()
                && !predecessors.contains(selector.node_id.as_str())
            {
                return Err(
                    crate::workflow_run::engine::graph::GraphError::InvalidScript {
                        node_id: node.id.clone(),
                        reason: format!(
                            "script input `{}` references non-predecessor node `{}` ({qualified})",
                            binding.name, selector.node_id
                        ),
                    },
                );
            }
            if !pool.catalog.contains_key(&qualified) {
                return Err(
                    crate::workflow_run::engine::graph::GraphError::InvalidScript {
                        node_id: node.id.clone(),
                        reason: format!(
                            "script input `{}` references undeclared variable `{qualified}`",
                            binding.name
                        ),
                    },
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Allows identical short names on different nodes while keeping full selectors unique.
    #[test]
    fn selectors_are_qualified_by_node_id() {
        let mut pool = WorkflowVariablePool::default();
        pool.declare("agent-a.text", "string", "agent-a");
        pool.declare("agent-b.text", "string", "agent-b");

        pool.set("agent-a.text", "agent-a", Value::String("a".into()))
            .unwrap();
        pool.set("agent-b.text", "agent-b", Value::String("b".into()))
            .unwrap();

        assert_eq!(pool.values.len(), 2);
        assert_eq!(pool.revision, 2);
    }

    /// Rejects writes from a node that does not own the selected variable.
    #[test]
    fn rejects_writes_from_another_node() {
        let mut pool = WorkflowVariablePool::default();
        pool.declare("agent-a.text", "string", "agent-a");

        let error = pool
            .set("agent-a.text", "agent-b", Value::String("no".into()))
            .unwrap_err();

        assert_eq!(
            error,
            WorkflowVariablePoolError::InvalidWriter {
                selector: "agent-a.text".into(),
                expected_writer: "agent-a".into(),
                actual_writer: "agent-b".into(),
            }
        );
    }

    /// Rejects deployment values that do not satisfy the Start declaration's type.
    #[test]
    fn rejects_values_with_the_wrong_declared_type() {
        let mut pool = WorkflowVariablePool::default();
        pool.declare("start.count", "integer", "start");

        let error = pool
            .set(
                "start.count",
                "start",
                Value::String("not an integer".into()),
            )
            .unwrap_err();

        assert_eq!(
            error,
            WorkflowVariablePoolError::TypeMismatch {
                selector: "start.count".into(),
                value_type: "integer".into(),
            }
        );
    }

    /// Enforces Start text constraints again when deployment values enter the persisted pool.
    #[test]
    fn rejects_start_values_over_the_declared_maximum_length() {
        let graph = WorkflowGraph::parse(
            r#"{
                "nodes": [
                    {"id":"start","data":{"kind":"start","inputVariables":[{
                        "name":"summary",
                        "displayName":"Summary",
                        "valueType":"string",
                        "maxLength":4
                    }]}}
                ],
                "edges": []
            }"#,
        )
        .unwrap();
        let mut pool = WorkflowVariablePool::from_graph(&graph);

        assert_eq!(
            pool.set("start.summary", "start", Value::String("longer".into())),
            Err(WorkflowVariablePoolError::LengthExceeded {
                selector: "start.summary".into(),
                max_length: 4,
            })
        );
    }

    /// File arrays migrate legacy path strings but reject mixed or unsafe entries.
    #[test]
    fn normalizes_and_validates_file_arrays() {
        let mut pool = WorkflowVariablePool::default();
        pool.declare("start.files", "array[file]", "start");

        pool.set(
            "start.files",
            "start",
            serde_json::json!(["one.txt", "nested/two.txt"]),
        )
        .unwrap();
        assert_eq!(
            pool.values.get("start.files"),
            Some(&serde_json::json!([
                { "kind": "workspace_file", "path": "one.txt" },
                { "kind": "workspace_file", "path": "nested/two.txt" }
            ]))
        );

        assert!(matches!(
            pool.set(
                "start.files",
                "start",
                serde_json::json!(["safe.txt", "../unsafe.txt"]),
            ),
            Err(WorkflowVariablePoolError::TypeMismatch { .. })
        ));
    }

    /// Data-producing nodes declare outputs while Conditions remain control-flow-only.
    #[test]
    fn graph_pool_excludes_condition_variables() {
        let graph = WorkflowGraph::parse(
            r#"{
                "nodes": [
                    {"id":"start","data":{"kind":"start","inputVariables":[{"name":"limit","valueType":"integer"}]}},
                    {"id":"agent-1","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":""}}},
                    {"id":"condition-1","data":{"kind":"condition"}},
                    {"id":"output-1","data":{"kind":"output"}}
                ],
                "edges": [{"source":"start","target":"agent-1"},{"source":"agent-1","target":"condition-1"},{"source":"condition-1","target":"output-1"}]
            }"#,
        )
        .unwrap();

        assert_eq!(
            WorkflowVariablePool::from_graph(&graph).catalog,
            BTreeMap::from([
                (
                    "agent-1.output".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "string".to_string(),
                        writer: "agent-1".to_string(),
                        max_length: None,
                    },
                ),
                (
                    "output-1.output".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "string".to_string(),
                        writer: "output-1".to_string(),
                        max_length: None,
                    },
                ),
                (
                    "start.input".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "string".to_string(),
                        writer: "start".to_string(),
                        max_length: None,
                    },
                ),
                (
                    "start.limit".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "integer".to_string(),
                        writer: "start".to_string(),
                        max_length: None,
                    },
                ),
                (
                    "sys.timestamp".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "number".to_string(),
                        writer: "sys".to_string(),
                        max_length: None,
                    },
                ),
                (
                    "sys.workflow_id".to_string(),
                    WorkflowVariableDefinition {
                        value_type: "string".to_string(),
                        writer: "sys".to_string(),
                        max_length: None,
                    },
                ),
            ])
        );
    }

    /// A Loop's named exports are declared in the outer pool for atomic publication at completion.
    #[test]
    fn graph_pool_declares_loop_outputs() {
        let graph = WorkflowGraph::parse(
            r#"{
                "schemaVersion": 2,
                "nodes": [
                    {"id":"start","data":{"kind":"start"}},
                    {"id":"loop","data":{"kind":"loop","loopConfig":{
                        "maxIterations":2,
                        "variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":""},"feedback":["writer","output"]}],
                        "until":{"logic":"and","conditions":[{"variableSelector":["writer","output"],"operator":"equals","value":"done"}]},
                        "outputs":[{"name":"result","variableSelector":["writer","output"]}]
                    }}},
                    {"id":"entry","parentId":"loop","data":{"kind":"start","containerId":"loop"}},
                    {"id":"writer","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":"claude","modelId":"model"},"prompt":"Write"}}}
                ],
                "edges":[{"source":"start","target":"loop"},{"source":"entry","target":"writer"}]
            }"#,
        )
        .unwrap();

        assert_eq!(
            WorkflowVariablePool::from_graph(&graph)
                .catalog
                .get("loop.result"),
            Some(&WorkflowVariableDefinition {
                value_type: "any".into(),
                writer: "loop".into(),
                max_length: None,
            })
        );
    }
}
