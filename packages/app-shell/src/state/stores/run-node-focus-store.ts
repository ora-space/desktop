import type { NodeRunRound } from "@ora/workflow-runtime";
import { create } from "zustand";

/** Asks the run view to open one node of `runId` on its stage. */
export interface RunNodeFocusRequest {
  runId: string;
  view: "node";
  nodeId: string;
  /** Exact attempt named by a task verdict notification. */
  nodeRunId?: string;
  /**
   * For a container member, the round to show: the stage shows one round at a time, opening a loop
   * on its first and an iteration on its latest. `null` asks for that default, even
   * over a round the user picked earlier.
   */
  round: NodeRunRound | null;
}

/** Asks the run view to show the run's result, dropping any node it has pinned. */
export interface RunResultFocusRequest {
  runId: string;
  view: "result";
}

/** Opens the run without selecting an execution attempt. */
export interface RunOverviewFocusRequest {
  runId: string;
  view: "overview";
}

export type RunFocusRequest =
  RunNodeFocusRequest | RunResultFocusRequest | RunOverviewFocusRequest;

/** The node, and for a loop member the round, on the mounted run view's stage. */
export interface StagedRunNode {
  runId: string;
  nodeId: string;
  roundId: string | null;
  /** Current blocked attempt, so older reminders cannot match a replacement. */
  blockedNodeRunId?: string;
}

interface RunNodeFocusState {
  /** The newest unconsumed request; the run view clears it once it has shown the target. */
  request: RunFocusRequest | null;
  requestFocus(
    runId: string,
    nodeId: string,
    round: NodeRunRound | null,
    nodeRunId?: string,
  ): void;
  requestResult(runId: string): void;
  requestOverview(runId: string): void;
  /** Clears `request` only if it is still the current one, so a newer request survives. */
  consume(request: RunFocusRequest): void;
  /**
   * The node (and, for a loop member, the round) the mounted run view has on its Theater stage, or
   * `null` in Overview, on the run's result, or with no run view mounted. A reminder for exactly
   * this node and round is one the user is already looking at.
   */
  staged: StagedRunNode | null;
  stage(staged: StagedRunNode): void;
  /** Clears `staged` only if it is still this one, so a newer stage survives a late cleanup. */
  unstage(staged: StagedRunNode): void;
}

/**
 * One-shot navigation into a run from outside the run view (desktop notification ADR D5).
 *
 * What the stage shows is the run view's own state; a reminder that opens a node or the result
 * selects the run first, and the run view applies this request once that run has loaded.
 */
export const useRunNodeFocusStore = create<RunNodeFocusState>()((set) => ({
  request: null,
  requestFocus: (runId, nodeId, round, nodeRunId) =>
    set({
      request: {
        runId,
        view: "node",
        nodeId,
        round,
        ...(nodeRunId !== undefined && { nodeRunId }),
      },
    }),
  requestResult: (runId) => set({ request: { runId, view: "result" } }),
  requestOverview: (runId) => set({ request: { runId, view: "overview" } }),
  consume: (request) =>
    set((state) => (state.request === request ? { request: null } : state)),
  staged: null,
  stage: (staged) => set({ staged }),
  unstage: (staged) =>
    set((state) => (state.staged === staged ? { staged: null } : state)),
}));
