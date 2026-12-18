import { isTerminalRunStatus } from "@ora/workflow-runtime";
import {
  workflowPathOrder,
  type GraphWorkflowNodeStatus,
  type GraphWorkflowRun,
} from "@ora/workflow-runtime";

/**
 * A node waiting to retry is still part of the live run: the engine will start it again without
 * user action, so the stage keeps following it instead of falling back to the last finished node.
 */
const ACTIVE_STATUSES: ReadonlySet<GraphWorkflowNodeStatus> = new Set([
  "running",
  "awaiting_input",
  "task_blocked",
  "retry_waiting",
]);

const TERMINAL_NODE_STATUSES: ReadonlySet<GraphWorkflowNodeStatus> = new Set([
  "failed_handled",
  "succeeded",
  "failed",
  "cancelled",
]);

export interface TheaterFocus {
  /** Primary act shown large on stage. */
  primaryId: string | null;
  /**
   * All currently active acts (running, awaiting_input, retry_waiting), path order
   * (topo + canvas position). Length > 1 means genuine parallelism from
   * the UI's point of view.
   */
  activeIds: string[];
}

/** Last observed status for the Theater preferred focus (edge detection). */
export interface TheaterFocusStatusSample {
  nodeId: string;
  status: GraphWorkflowNodeStatus;
}

function isActiveStatus(status: GraphWorkflowNodeStatus): boolean {
  return ACTIVE_STATUSES.has(status);
}

function isTerminalNodeStatus(status: GraphWorkflowNodeStatus): boolean {
  return TERMINAL_NODE_STATUSES.has(status);
}

/**
 * True when the same focused act just left live —terminal.
 * Clears a live pin so Theater can resume auto-follow; history pins
 * (clicked while already non-live) must not release.
 */
export function shouldReleaseFocusToFollow(
  prev: TheaterFocusStatusSample | null,
  focusNodeId: string | null,
  currentStatus: GraphWorkflowNodeStatus | undefined,
): boolean {
  if (
    prev === null ||
    focusNodeId === null ||
    currentStatus === undefined ||
    prev.nodeId !== focusNodeId
  ) {
    return false;
  }
  return isActiveStatus(prev.status) && isTerminalNodeStatus(currentStatus);
}

/** Path order keeps parallel chips stable and aligned with the Theater rail. */
function orderedActiveIds(run: GraphWorkflowRun): string[] {
  return workflowPathOrder(run.definitionSnapshot).filter((nodeId) => {
    const state = run.nodeStates[nodeId];
    return state !== undefined && isActiveStatus(state.status);
  });
}

/** Picks the first active successor surface using the Theater's stable path ordering. */
export function resolveCompletionAdvanceNodeId(
  run: GraphWorkflowRun,
  completedNodeId: string,
): string | null {
  const completedStatus = run.nodeStates[completedNodeId]?.status;
  if (completedStatus === undefined || !isTerminalNodeStatus(completedStatus)) {
    return null;
  }
  return (
    orderedActiveIds(run).find((nodeId) => nodeId !== completedNodeId) ?? null
  );
}

/**
 * Among active acts, prefer awaiting_input, then latest startedAt, then path order. A waiting retry
 * has no startedAt, so a running peer wins over it.
 */
function pickPrimaryAmongActive(
  run: GraphWorkflowRun,
  activeIds: string[],
): string | null {
  if (activeIds.length === 0) {
    return null;
  }

  const awaiting = activeIds.filter(
    (nodeId) =>
      run.nodeStates[nodeId]?.status === "awaiting_input" ||
      run.nodeStates[nodeId]?.status === "task_blocked",
  );
  const pool = awaiting.length > 0 ? awaiting : activeIds;

  let bestId = pool[0]!;
  let bestStarted = run.nodeStates[bestId]?.startedAt ?? "";
  for (const nodeId of pool.slice(1)) {
    const started = run.nodeStates[nodeId]?.startedAt ?? "";
    if (started.localeCompare(bestStarted) > 0) {
      bestId = nodeId;
      bestStarted = started;
    }
  }
  return bestId;
}

function pickFallbackPrimary(run: GraphWorkflowRun): string | null {
  let latestSucceeded: { nodeId: string; finishedAt: string } | null = null;
  for (const node of run.definitionSnapshot.nodes) {
    const state = run.nodeStates[node.id];
    if (state?.status === "succeeded" && state.finishedAt !== undefined) {
      if (
        latestSucceeded === null ||
        state.finishedAt.localeCompare(latestSucceeded.finishedAt) > 0
      ) {
        latestSucceeded = { nodeId: node.id, finishedAt: state.finishedAt };
      }
    }
  }
  if (latestSucceeded !== null) {
    return latestSucceeded.nodeId;
  }
  return workflowPathOrder(run.definitionSnapshot)[0] ?? null;
}

/**
 * Resolves Theater spotlight under sequential or parallel execution.
 *
 * - `activeIds`: every running / awaiting_input / retry_waiting node (may be many).
 * - `primaryId`: user preference if still valid; else policy among actives;
 *   else last succeeded / first node.
 * Live pins are released by the workspace when the focused act just finishes
 * (`shouldReleaseFocusToFollow`); history pins stay sticky here.
 */
export function resolveTheaterFocus(
  run: GraphWorkflowRun,
  preferredNodeId: string | null,
): TheaterFocus {
  const activeIds = orderedActiveIds(run);

  if (
    preferredNodeId !== null &&
    run.nodeStates[preferredNodeId] !== undefined
  ) {
    // Keep user focus even after the act leaves "active", until they pick another
    // or the workspace releases a live pin that just finished.
    return { primaryId: preferredNodeId, activeIds };
  }

  const primaryId =
    pickPrimaryAmongActive(run, activeIds) ?? pickFallbackPrimary(run);
  return { primaryId, activeIds };
}

/**
 * Overview selection ring. Terminal + no pin stays unselected so Theater's
 * result act and the graph do not disagree on "who is focused".
 */
export function resolveOverviewFocusedId(
  run: GraphWorkflowRun,
  focusedNodeId: string | null,
): string | null {
  if (focusedNodeId === null && isTerminalRunStatus(run.status)) {
    return null;
  }
  return resolveTheaterFocus(run, focusedNodeId).primaryId;
}

/**
 * Effective stage focus: an open node session wins over path / auto-follow pins.
 */
export function resolveStageFocusNodeId(
  conversationNodeId: string | null,
  focusNodeId: string | null,
): string | null {
  return conversationNodeId ?? focusNodeId;
}

/**
 * Live-pin release is suppressed while a node session owns attention.
 */
export function shouldReleaseLivePinToFollow(
  conversationNodeId: string | null,
  prev: TheaterFocusStatusSample | null,
  focusNodeId: string | null,
  currentStatus: GraphWorkflowNodeStatus | undefined,
): boolean {
  if (conversationNodeId !== null) {
    return false;
  }
  return shouldReleaseFocusToFollow(prev, focusNodeId, currentStatus);
}

/**
 * True when an open non-interactive session just finished and should follow the workflow onward.
 * Interactive sessions advance through their explicit completion action instead.
 */
export function shouldAdvanceAutomaticConversation(
  prev: TheaterFocusStatusSample | null,
  conversationNodeId: string | null,
  currentStatus: GraphWorkflowNodeStatus | undefined,
  interactive: boolean,
): boolean {
  return (
    !interactive &&
    shouldReleaseFocusToFollow(prev, conversationNodeId, currentStatus)
  );
}

/**
 * After a reveal is consumed, whether Theater should jump to the producing act.
 * Skip when a session is open or the stage is already on that act (avoids flash).
 */
export function shouldStealFocusForArtifactReveal(options: {
  conversationNodeId: string | null;
  stagePrimaryId: string | null;
  artifactNodeId: string;
}): boolean {
  if (options.conversationNodeId !== null) {
    return false;
  }
  return options.stagePrimaryId !== options.artifactNodeId;
}

/** @deprecated Prefer resolveTheaterFocus —kept for older call sites. */
export function resolveFocusNodeId(
  run: GraphWorkflowRun,
  preferredNodeId: string | null,
): string | null {
  return resolveTheaterFocus(run, preferredNodeId).primaryId;
}
