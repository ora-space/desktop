import { followsRunner } from "../../state/data/workflow-executor";
import { appI18n } from "../../i18n/i18n-instance";
import {
  resolveWorkflowAgentRetryPolicy,
  workflowAgentRetryApplies,
} from "@ora/workflow-mock";
import type {
  GraphWorkflowNodeState,
  WorkflowAgentConfig,
  WorkflowNodeData,
} from "@ora/workflow-runtime";
import {
  agentLabel,
  type AgentEntry,
} from "../../state/hooks/use-agent-catalog";

/**
 * Formats `agent · modelId`, naming the agent the way its package does.
 *
 * A run can outlive the package that supplied its agent, so an identity the catalog no longer
 * carries falls back to the identity itself: that is what the run was actually executed on.
 */
export function formatAgentExecutorLabel(
  executor: WorkflowAgentConfig["executor"] | undefined,
  agents: readonly AgentEntry[],
): string {
  if (!executor) return "—";
  if (followsRunner(executor))
    return appI18n.t("settings.workflow.automaticModel");
  // Runtime snapshots may predate the current executor contract, so each identity
  // component degrades to an em dash instead of rendering the string "undefined".
  const cliLabel =
    typeof executor.agentCli === "string" && executor.agentCli !== ""
      ? agentLabel(agents, executor.agentCli)
      : "—";
  const modelLabel =
    typeof executor.modelId === "string" && executor.modelId !== ""
      ? executor.modelId
      : "—";
  return `${cliLabel} · ${modelLabel}`;
}

/** A running node can arrive before the first route event. Keep the authored
 * preference out of the active model field until the session is bound. */
export function isAwaitingExecutor(state: GraphWorkflowNodeState): boolean {
  return (
    !state.effectiveExecutor &&
    (!!state.executorRoute || (state.status === "running" && !state.sessionId))
  );
}

/** Which node field the Theater detail line reports, so the stage can name it. */
export type TheaterActDetailKind = "tool" | "condition" | "executor";

function trimmedField(value: unknown): string | undefined {
  const trimmed = typeof value === "string" ? value.trim() : undefined;
  return trimmed === undefined || trimmed === "" ? undefined : trimmed;
}

/**
 * Resolves which field carries the Theater detail line: flat tool or condition first, else the
 * Agent executor. `resolveTheaterActDetail` reads the value through this one precedence.
 */
export function resolveTheaterActDetailKind(
  data: WorkflowNodeData,
): TheaterActDetailKind | undefined {
  if (trimmedField(data.tool) !== undefined) return "tool";
  if (trimmedField(data.condition) !== undefined) return "condition";
  if (data.agentConfig != null) return "executor";
  return undefined;
}

/**
 * Theater detail value: flat tool/condition first, else agent executor.
 * Keeps the stage glance to one quiet line.
 */
export function resolveTheaterActDetail(
  data: WorkflowNodeData,
  agents: readonly AgentEntry[],
  // null denotes an unfinished binding, undefined a legacy snapshot.
  effective?: WorkflowAgentConfig["executor"] | null,
): string | undefined {
  const kind = resolveTheaterActDetailKind(data);
  if (kind === "tool") return trimmedField(data.tool);
  if (kind === "condition") return trimmedField(data.condition);
  if (kind === "executor" && effective !== null && data.agentConfig != null) {
    return formatAgentExecutorLabel(
      effective ?? data.agentConfig.executor,
      agents,
    );
  }
  return undefined;
}

/**
 * Theater instruction body: Start input, then the flat node instruction, else Agent prompt.
 *
 * Start nodes read their kickoff text from `input`; every other node prefers the flat
 * `instruction` (Human prompt, or a legacy Agent instruction retained on older saved graphs)
 * and falls back to `agentConfig.prompt` for Agent nodes authored under the current model.
 * The text is returned verbatim so copying keeps its leading and trailing whitespace; the
 * stage decides when a whitespace-only value reads as empty.
 */
export function resolveTheaterActInstruction(data: WorkflowNodeData): string {
  const text =
    data.kind === "start"
      ? (data.input ?? "")
      : (data.instruction ?? data.agentConfig?.prompt ?? "");
  return typeof text === "string" ? text : "";
}

/**
 * What the run inspector reports about a node's automatic retry: interactive nodes are never
 * retried, a turned-off policy is shown as such, an enabled policy with zero retries never
 * reruns either, and any other enabled one says whether it is the default (field absent in the
 * snapshot) or the author's own values.
 */
export type AgentRetryDisplay =
  | { kind: "interactive" }
  | { kind: "disabled" }
  | { kind: "noRetries" }
  | {
      kind: "enabled";
      source: "default" | "configured";
      maxRetries: number;
      initialDelaySeconds: number;
    };

/** Resolves the retry policy the engine applies to this node's snapshot configuration. */
export function resolveAgentRetryDisplay(
  config: WorkflowAgentConfig,
): AgentRetryDisplay {
  if (!workflowAgentRetryApplies(config)) {
    return { kind: "interactive" };
  }
  const policy = resolveWorkflowAgentRetryPolicy(config);
  if (!policy.enabled) {
    return { kind: "disabled" };
  }
  if (policy.maxRetries === 0) {
    return { kind: "noRetries" };
  }
  return {
    kind: "enabled",
    source: config.retry == null ? "default" : "configured",
    maxRetries: policy.maxRetries,
    initialDelaySeconds: policy.initialDelaySeconds,
  };
}
