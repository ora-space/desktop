import { isEdge, isNode } from "@xyflow/react";
import {
  WORKFLOW_ANNOTATION_THEMES,
  type WorkflowAnnotationNode,
} from "./annotation-data";
import {
  workflowAgentChecklistIssue,
  workflowAgentCompletionHasChecklist,
  workflowAgentCompletionIssues,
} from "./agent-completion";
import { validateWorkflowAgentRetry } from "./agent-retry";
import { WORKFLOW_NODE_KINDS, type WorkflowAgentConfig } from "./node-data";
import type { DemoWorkflow } from "./fixtures";

/** Validates imported React Flow elements before they enter the canvas. */
export function isDemoWorkflow(value: unknown): value is DemoWorkflow {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Partial<DemoWorkflow>;
  if (!(
    typeof candidate.id === "string" &&
    candidate.id.trim() !== "" &&
    typeof candidate.name === "string" &&
    candidate.name.trim() !== "" &&
    typeof candidate.description === "string" &&
    typeof candidate.updatedAt === "string" &&
    typeof candidate.viewport === "object" &&
    candidate.viewport !== null &&
    Number.isFinite(candidate.viewport.x) &&
    Number.isFinite(candidate.viewport.y) &&
    Number.isFinite(candidate.viewport.zoom) &&
    candidate.viewport.zoom > 0 &&
    Array.isArray(candidate.nodes) &&
    Array.isArray(candidate.edges) &&
    (candidate.annotations === undefined ||
      (Array.isArray(candidate.annotations) &&
        candidate.annotations.every(isWorkflowAnnotation))) &&
    candidate.nodes.every(
      (node) =>
        isNode(node) &&
        typeof node.id === "string" &&
        node.id.trim() !== "" &&
        node.type === "workflow" &&
        Number.isFinite(node.position?.x) &&
        Number.isFinite(node.position?.y) &&
        typeof node.data === "object" &&
        node.data !== null &&
        WORKFLOW_NODE_KINDS.includes(node.data.kind) &&
        (node.data.kind !== "start" || node.deletable === false) &&
        typeof node.data.title === "string" &&
        typeof node.data.description === "string" &&
        (node.data.kind !== "agent" ||
          (isWorkflowAgentConfig(node.data.agentConfig) &&
            workflowAgentFailureBlockIssue(
              node.data.agentConfig,
              node.data.containerId != null
                ? "loop"
                : node.parentId != null
                  ? "iteration"
                  : "root",
            ) === null &&
            workflowAgentChecklistIssue(
              node.data.agentConfig,
              node.data.containerId != null
                ? "loop"
                : node.parentId != null
                  ? "iteration"
                  : "root",
            ) === null)) &&
        (node.data.kind === "agent" ||
          !workflowAgentConfigHasHandoffKey(node.data.agentConfig)),
    ) &&
    candidate.edges.every(
      (edge) =>
        isEdge(edge) &&
        typeof edge.id === "string" &&
        edge.id.trim() !== "" &&
        edge.type === "workflow" &&
        typeof edge.source === "string" &&
        typeof edge.target === "string" &&
        (edge.sourceHandle === undefined ||
          edge.sourceHandle === null ||
          typeof edge.sourceHandle === "string") &&
        (edge.targetHandle === undefined ||
          edge.targetHandle === null ||
          typeof edge.targetHandle === "string"),
    )
  )) {
    return false;
  }

  if (
    candidate.nodes.some(
      (node) =>
        node.data.kind === "loopExit" &&
        (!candidate.nodes!.some(
          (owner) =>
            owner.id === node.data.containerId && owner.data.kind === "loop",
        ) ||
          (node.parentId !== undefined &&
            node.parentId !== node.data.containerId) ||
          candidate.edges!.some((edge) => edge.source === node.id)),
    )
  )
    return false;

  const nodeIds = new Set(candidate.nodes.map((node) => node.id));
  const edgeIds = new Set(candidate.edges.map((edge) => edge.id));
  const annotationIds = new Set(
    (candidate.annotations ?? []).map((annotation) => annotation.id),
  );
  return (
    nodeIds.size === candidate.nodes.length &&
    edgeIds.size === candidate.edges.length &&
    annotationIds.size === (candidate.annotations?.length ?? 0) &&
    new Set([...nodeIds, ...edgeIds, ...annotationIds]).size ===
      candidate.nodes.length +
        candidate.edges.length +
        (candidate.annotations?.length ?? 0) &&
    candidate.nodes.filter((node) => node.data.kind === "start").length === 1 &&
    candidate.edges.every(
      (edge) =>
        edge.source !== edge.target &&
        nodeIds.has(edge.source) &&
        nodeIds.has(edge.target),
    ) &&
    new Set(candidate.edges.map((edge) => `${edge.source}\u0000${edge.target}`))
      .size === candidate.edges.length
  );
}

/** Validates editor-only notes without allowing them into executable node validation. */
function isWorkflowAnnotation(value: unknown): value is WorkflowAnnotationNode {
  if (!isNode(value) || value.type !== "annotation") {
    return false;
  }
  return (
    typeof value.id === "string" &&
    value.id.trim() !== "" &&
    Number.isFinite(value.position?.x) &&
    Number.isFinite(value.position?.y) &&
    typeof value.data?.text === "string" &&
    WORKFLOW_ANNOTATION_THEMES.some((theme) => theme === value.data.theme)
  );
}

/**
 * Returns whether any field that requires the version-4 shape is present.
 *
 * The editor and the validator share this predicate so removing the last completion file never
 * downgrades a node that still carries a completion policy or its auto-accept flag.
 */
export function agentConfigNeedsSchemaVersion4(
  config: Pick<
    Partial<WorkflowAgentConfig>,
    "completion" | "completionSignal" | "autoAcceptAgentCompletion"
  >,
): boolean {
  return (
    config.completion != null ||
    config.completionSignal != null ||
    config.autoAcceptAgentCompletion != null
  );
}

/** Container scope of an Agent node for schema-version gating. */
export type WorkflowAgentConfigScope = "root" | "iteration" | "loop";

/**
 * Returns whether an Agent config version meets a minimum capability version.
 *
 * Capability versions are supersets of every lower version, so gates compare with `>=` instead
 * of enumerating each accepted version and forgetting the next one.
 */
export function workflowAgentConfigVersionAtLeast(
  version: unknown,
  minimum: number,
): boolean {
  return (
    typeof version === "number" &&
    Number.isInteger(version) &&
    version >= minimum
  );
}

/** Highest agentConfig schema version this build understands; older builds reject higher ones. */
export const WORKFLOW_AGENT_CONFIG_MAX_VERSION = 10;

/** Returns whether a serialized agentConfig schemaVersion is supported by this build. */
export function isWorkflowAgentConfigVersionSupported(
  version: unknown,
): boolean {
  return (
    workflowAgentConfigVersionAtLeast(version, 3) &&
    typeof version === "number" &&
    version <= WORKFLOW_AGENT_CONFIG_MAX_VERSION
  );
}

/** Validates scoped interactive and task-gate rules on saved and imported execution graphs. */
export function workflowAgentFailureBlockIssue(
  config: {
    schemaVersion?: unknown;
    failureBlock?: unknown;
    interactive?: unknown;
    completionSignal?: unknown;
  },
  scope: boolean | WorkflowAgentConfigScope,
): string | null {
  const inContainer =
    scope === true || scope === "iteration" || scope === "loop";
  const inIteration = scope === "iteration";
  if (
    inIteration &&
    config.interactive === true &&
    !workflowAgentConfigVersionAtLeast(config.schemaVersion, 9)
  )
    return "interactive Agent inside foreach requires agentConfig.schemaVersion 9";
  const block = config.failureBlock;
  if (block == null) return null;
  if (inContainer && config.interactive === true) {
    if (!workflowAgentConfigVersionAtLeast(config.schemaVersion, 9))
      return "agentConfig.failureBlock requires agentConfig.schemaVersion 9";
    if (config.completionSignal !== "agent")
      return "agentConfig.failureBlock on an interactive Agent requires completionSignal agent";
  } else if (inContainer) {
    if (!workflowAgentConfigVersionAtLeast(config.schemaVersion, 8))
      return "agentConfig.failureBlock in containers requires agentConfig.schemaVersion 8";
  } else if (config.interactive === true) {
    if (!workflowAgentConfigVersionAtLeast(config.schemaVersion, 7))
      return "agentConfig.failureBlock requires agentConfig.schemaVersion 7";
    if (config.completionSignal !== "agent")
      return "agentConfig.failureBlock on an interactive Agent requires completionSignal agent";
  } else if (!workflowAgentConfigVersionAtLeast(config.schemaVersion, 5)) {
    return "agentConfig.failureBlock requires agentConfig.schemaVersion 5";
  }
  if (
    typeof block !== "object" ||
    Array.isArray(block) ||
    !("criteria" in block) ||
    Object.keys(block).length !== 1 ||
    typeof block.criteria !== "string" ||
    block.criteria.trim().length === 0 ||
    Array.from(block.criteria.trim()).length > 4000
  ) {
    return "agentConfig.failureBlock.criteria must contain 1 to 4000 characters";
  }
  return null;
}

/** Reports whether a raw config carries a `handoff` key, including an explicit null or false. */
export function workflowAgentConfigHasHandoffKey(config: unknown): boolean {
  return (
    typeof config === "object" &&
    config !== null &&
    !Array.isArray(config) &&
    Object.prototype.hasOwnProperty.call(config, "handoff") &&
    (config as { handoff?: unknown }).handoff !== undefined
  );
}

/** Chooses the lowest supported schema that preserves the editor's declared behavior. */
export function workflowAgentConfigVersion(
  config: Pick<
    WorkflowAgentConfig,
    | "completion"
    | "completionSignal"
    | "autoAcceptAgentCompletion"
    | "failureBlock"
    | "handoff"
    | "interactive"
  > &
    Partial<Pick<WorkflowAgentConfig, "schemaVersion">>,
  inContainer = false,
): WorkflowAgentConfig["schemaVersion"] {
  // The runtime deliverable checklist is the highest capability and must be checked first; the
  // static `completion` fields alone would otherwise pick version 4, 6 or 7.
  if (workflowAgentCompletionHasChecklist(config.completion)) return 10;
  if (inContainer && config.interactive === true) return 9;
  if (
    config.failureBlock != null &&
    (inContainer || config.schemaVersion === 8)
  )
    return 8;
  if (config.interactive === true && config.failureBlock != null) return 7;
  // Any present `handoff` key requires version 6, including an explicit `false` or `null`:
  // the graph gate rejects a `handoff` key below version 6, so downgrading a node that keeps the
  // key would produce a definition the backend refuses.
  if (config.handoff !== undefined) return 6;
  if (config.failureBlock != null) return 5;
  return agentConfigNeedsSchemaVersion4(config) ? 4 : 3;
}

/** Validates the serialized Agent contract before a definition can be edited or run. */
function isWorkflowAgentConfig(value: unknown): value is WorkflowAgentConfig {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const config = value as Partial<WorkflowAgentConfig>;
  const completionIssues = workflowAgentCompletionIssues(config.completion);
  const hasHandoff = workflowAgentConfigHasHandoffKey(config);
  const handoffValue = (config as { handoff?: unknown }).handoff;
  const version = config.schemaVersion;
  return (
    isWorkflowAgentConfigVersionSupported(version) &&
    // Any present `handoff` key requires version 6 or higher and a boolean value.
    (!hasHandoff ||
      (workflowAgentConfigVersionAtLeast(version, 6) &&
        typeof handoffValue === "boolean")) &&
    // Version 3 forbids every field that belongs to the version-4 shape.
    (!agentConfigNeedsSchemaVersion4(config) || version !== 3) &&
    workflowAgentChecklistIssue(config) === null &&
    (config.completionSignal === undefined ||
      config.completionSignal === null ||
      config.completionSignal === "agent" ||
      config.completionSignal === "end_turn") &&
    (config.autoAcceptAgentCompletion === undefined ||
      typeof config.autoAcceptAgentCompletion === "boolean") &&
    completionIssues.length === 0 &&
    typeof config.executor === "object" &&
    config.executor !== null &&
    typeof config.executor.agentCli === "string" &&
    config.executor.agentCli.trim() !== "" &&
    typeof config.executor.modelId === "string" &&
    config.executor.modelId.trim() !== "" &&
    typeof config.roleId === "string" &&
    config.roleId.trim() !== "" &&
    Array.isArray(config.skills) &&
    config.skills.every(
      (skill) =>
        typeof skill === "object" &&
        skill !== null &&
        typeof skill.skillId === "string" &&
        skill.skillId.trim() !== "" &&
        typeof skill.enabled === "boolean",
    ) &&
    new Set(config.skills.map((skill) => skill.skillId)).size ===
      config.skills.length &&
    Array.isArray(config.mcps) &&
    config.mcps.every(
      (mcp) =>
        typeof mcp === "object" &&
        mcp !== null &&
        typeof mcp.mcpId === "string" &&
        mcp.mcpId.trim() !== "" &&
        typeof mcp.enabled === "boolean",
    ) &&
    new Set(config.mcps.map((mcp) => mcp.mcpId)).size === config.mcps.length &&
    typeof config.prompt === "string" &&
    isWorkflowPromptInactivity(config.promptInactivity) &&
    validateWorkflowAgentRetry(config.retry).length === 0
  );
}

/** Supported frozen values at workflow graph and file-import boundaries. */
export function isWorkflowPromptInactivity(value: unknown): boolean {
  return (
    value == null ||
    value === "timeout" ||
    value === "wait" ||
    value === "unbounded"
  );
}
