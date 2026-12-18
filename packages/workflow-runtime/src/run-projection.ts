import type {
  GraphWorkflowNodeStatus,
  GraphWorkflowRound,
  GraphWorkflowRun,
  GraphWorkflowRunStatus,
  WorkflowTaskVerdict,
} from "./types";

/** Backend run lifecycle states that the adapter projection maps onto. */
export type BackendRunStatus =
  | "pending"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "awaitingInput";

/** Backend node-run lifecycle states that the adapter projection maps onto. */
export type BackendNodeStatus =
  | "pending"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "failedHandled";

/**
 * Projects a backend run status onto the frontend display model.
 *
 * The backend models a HITL pause as `Pending` with a non-empty `current_nodes` set, so the
 * `awaiting_input` display state is derived here instead of being a wire status. `partial_failed`
 * has no backend equivalent (a node failure fails the whole run) and is never produced.
 */
export function projectRunStatus(
  status: BackendRunStatus,
  currentNodes: readonly string[],
): GraphWorkflowRunStatus {
  if (status === "pending") {
    return currentNodes.length > 0 ? "awaiting_input" : "pending";
  }
  if (status === "awaitingInput") {
    return "awaiting_input";
  }
  return status;
}

/** Maps a list/wire run status onto the Theater display status. */
export function toDisplayRunStatus(
  status: BackendRunStatus,
): GraphWorkflowRunStatus {
  return projectRunStatus(status, []);
}

/** Maps a Theater display status back onto the list/wire status. */
export function toListRunStatus(
  status: GraphWorkflowRunStatus,
): BackendRunStatus {
  return status === "awaiting_input" ? "awaitingInput" : status;
}

/**
 * Projects one backend node-run onto the frontend display model.
 *
 * A graph node with no node-run row is `idle`; a `Pending` node-run is a paused HITL gate
 * (`awaiting_input`). `skipped` has no backend equivalent — condition branches that were not
 * taken simply have no node-run rows and project as `idle`.
 */
export function projectNodeStatus(
  nodeRun: {
    status: BackendNodeStatus;
    taskVerdict?: WorkflowTaskVerdict["status"];
  } | null,
): GraphWorkflowNodeStatus {
  if (nodeRun === null) {
    return "idle";
  }
  if (nodeRun.status === "pending") {
    return nodeRun.taskVerdict === "failed" || nodeRun.taskVerdict === "missing"
      ? "task_blocked"
      : "awaiting_input";
  }
  if (nodeRun.status === "failedHandled") {
    return "failed_handled";
  }
  return nodeRun.status;
}

/** Run-level terminal statuses. */
export function isTerminalRunStatus(status: GraphWorkflowRunStatus): boolean {
  return (
    status === "succeeded" || status === "failed" || status === "cancelled"
  );
}

/** The loop `nodeId` is a member of, or `null` for a node outside any loop. */
export function memberLoopId(
  run: GraphWorkflowRun,
  nodeId: string,
): string | null {
  const nodes = run.definitionSnapshot.nodes;
  const member = nodes.find((node) => node.id === nodeId);
  const containerId = member?.data.containerId ?? member?.parentId;
  return nodes.find((node) => node.id === containerId)?.data.kind === "loop"
    ? (containerId ?? null)
    : null;
}

/**
 * The latest round of its loop's current attempt that a loop member ran in: the round a member
 * waiting now waits in. `null` outside any loop, or while no round holds the member yet.
 */
export function latestMemberRoundId(
  run: GraphWorkflowRun,
  nodeId: string,
): string | null {
  const loopId = memberLoopId(run, nodeId);
  if (loopId === null) return null;
  const currentAttempt = run.nodeStates[loopId]?.nodeRunId;
  const latest = (run.rounds ?? [])
    .filter(
      (round) =>
        round.parentLoopNodeId === loopId &&
        (!currentAttempt || round.parentLoopNodeRunId === currentAttempt) &&
        round.nodeStates[nodeId] !== undefined,
    )
    .reduce<GraphWorkflowRound | undefined>(
      (found, round) =>
        found === undefined || round.roundIndex > found.roundIndex
          ? round
          : found,
      undefined,
    );
  return latest?.id ?? null;
}

/** The round of a container that one execution of its member ran in. */
export type NodeRunRound =
  { kind: "loop"; roundId: string } | { kind: "iteration"; iteration: number };

/**
 * Finds the node and round one node run belongs to, or `null` when the run no longer holds it: a
 * resume or restart replaces earlier executions. `round` is `null` outside any container.
 */
export function locateNodeRun(
  run: GraphWorkflowRun,
  nodeRunId: string,
): { nodeId: string; round: NodeRunRound | null } | null {
  for (const round of run.rounds ?? []) {
    for (const [nodeId, state] of Object.entries(round.nodeStates)) {
      if (state.nodeRunId === nodeRunId)
        return { nodeId, round: { kind: "loop", roundId: round.id } };
    }
  }
  // Iteration members keep one state per round here; `nodeStates` holds only their latest one.
  for (const [nodeId, states] of Object.entries(run.roundStates ?? {})) {
    for (const { nodeRunId: id, iteration } of states) {
      if (id === nodeRunId && iteration !== undefined)
        return { nodeId, round: { kind: "iteration", iteration } };
    }
  }
  for (const [nodeId, state] of Object.entries(run.nodeStates)) {
    if (state.nodeRunId === nodeRunId) return { nodeId, round: null };
  }
  return null;
}
