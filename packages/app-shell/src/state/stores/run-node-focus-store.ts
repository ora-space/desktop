import { create } from "zustand";

/** Asks the run view to open `nodeId` of `runId` on its stage. */
export interface RunNodeFocusRequest {
  runId: string;
  nodeId: string;
  /**
   * For a loop member, the loop round to show: the stage shows one round at a time and opens a
   * loop on its first. `null` for a node outside any loop.
   */
  roundId: string | null;
}

interface RunNodeFocusState {
  /** The newest unconsumed request; the run view clears it once it has focused the node. */
  request: RunNodeFocusRequest | null;
  requestFocus(runId: string, nodeId: string, roundId: string | null): void;
  /** Clears `request` only if it is still the current one, so a newer request survives. */
  consume(request: RunNodeFocusRequest): void;
  /**
   * The node (and, for a loop member, the round) the mounted run view has on its Theater stage, or
   * `null` in Overview, on the run's result, or with no run view mounted. A reminder for exactly
   * this node and round is one the user is already looking at.
   */
  staged: RunNodeFocusRequest | null;
  stage(staged: RunNodeFocusRequest): void;
  /** Clears `staged` only if it is still this one, so a newer stage survives a late cleanup. */
  unstage(staged: RunNodeFocusRequest): void;
}

/**
 * One-shot navigation into a node from outside the run view (desktop notification ADR D5).
 *
 * Node focus is the run view's own state; a reminder that opens a node selects the run first,
 * and the run view applies this request once that run has loaded.
 */
export const useRunNodeFocusStore = create<RunNodeFocusState>()((set) => ({
  request: null,
  requestFocus: (runId, nodeId, roundId) =>
    set({ request: { runId, nodeId, roundId } }),
  consume: (request) =>
    set((state) => (state.request === request ? { request: null } : state)),
  staged: null,
  stage: (staged) => set({ staged }),
  unstage: (staged) =>
    set((state) => (state.staged === staged ? { staged: null } : state)),
}));
