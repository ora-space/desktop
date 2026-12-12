import { create } from "zustand";

/** Asks the run view to open `nodeId` of `runId` on its stage. */
export interface RunNodeFocusRequest {
  runId: string;
  nodeId: string;
}

interface RunNodeFocusState {
  /** The newest unconsumed request; the run view clears it once it has focused the node. */
  request: RunNodeFocusRequest | null;
  requestFocus(runId: string, nodeId: string): void;
  /** Clears `request` only if it is still the current one, so a newer request survives. */
  consume(request: RunNodeFocusRequest): void;
}

/**
 * One-shot navigation into a node from outside the run view (desktop notification ADR D5).
 *
 * Node focus is the run view's own state; a reminder that opens a node selects the run first,
 * and the run view applies this request once that run has loaded.
 */
export const useRunNodeFocusStore = create<RunNodeFocusState>()((set) => ({
  request: null,
  requestFocus: (runId, nodeId) => set({ request: { runId, nodeId } }),
  consume: (request) =>
    set((state) => (state.request === request ? { request: null } : state)),
}));
