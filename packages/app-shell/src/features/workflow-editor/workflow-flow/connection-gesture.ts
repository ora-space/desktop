import type { Connection, Edge, HandleType } from "@xyflow/react";

/** The graph facts that must survive whole-card connection fallback. */
export type ConnectionDraft =
  | {
      kind: "new";
      endpoint: "source";
      source: string;
      sourceHandle: string | null;
    }
  | {
      kind: "new";
      endpoint: "target";
      target: string;
      targetHandle: string | null;
    }
  | {
      kind: "reconnect";
      edgeId: string;
      endpoint: HandleType;
      source: string;
      target: string;
      sourceHandle: string | null;
      targetHandle: string | null;
    };

/** The end of the connection a whole-card drop on the candidate must provide:
 * the opposite of the fixed end for a new edge, the moved end for a reconnect. */
export function candidateEndpointOf(
  draft: ConnectionDraft,
): "source" | "target" {
  return draft.kind === "new"
    ? draft.endpoint === "source"
      ? "target"
      : "source"
    : draft.endpoint;
}

/**
 * Resolves a whole-card drop without losing handles on the fixed side of the
 * gesture. When the candidate provides the source end, `candidateSourceHandleId`
 * names one of its output ports (`null` for the port rendered without an id),
 * so a card with several branches commits the branch the user saw highlighted.
 */
export function connectionForCandidate(
  draft: ConnectionDraft,
  candidateNodeId: string,
  candidateSourceHandleId: string | null,
): Connection {
  if (draft.kind === "new") {
    return draft.endpoint === "source"
      ? {
          source: draft.source,
          target: candidateNodeId,
          sourceHandle: draft.sourceHandle,
          targetHandle: null,
        }
      : {
          source: candidateNodeId,
          target: draft.target,
          sourceHandle: candidateSourceHandleId,
          targetHandle: draft.targetHandle,
        };
  }
  return draft.endpoint === "source"
    ? {
        source: candidateNodeId,
        target: draft.target,
        sourceHandle: candidateSourceHandleId,
        targetHandle: draft.targetHandle,
      }
    : {
        source: draft.source,
        target: candidateNodeId,
        sourceHandle: draft.sourceHandle,
        targetHandle: null,
      };
}

/** Captures the persisted handles needed when reconnecting an edge by its whole card. */
export function reconnectDraft(
  edge: Edge,
  reportedFixedHandle: HandleType,
): ConnectionDraft {
  return {
    kind: "reconnect",
    edgeId: edge.id,
    // React Flow reports the fixed opposite handle, so the moved endpoint is inverted.
    endpoint: reportedFixedHandle === "target" ? "source" : "target",
    source: edge.source,
    target: edge.target,
    sourceHandle: edge.sourceHandle ?? null,
    targetHandle: edge.targetHandle ?? null,
  };
}

/**
 * True when a reconnect leaves both ends of the edge where they were. Dropping
 * a dragged endpoint back on its own card (or port) resolves to the same edge;
 * committing it would rewrite the edge and add an empty history step.
 */
export function isUnchangedReconnect(
  edge: Pick<Edge, "source" | "target" | "sourceHandle" | "targetHandle">,
  connection: Pick<
    Connection,
    "source" | "target" | "sourceHandle" | "targetHandle"
  >,
): boolean {
  return (
    connection.source === edge.source &&
    connection.target === edge.target &&
    (connection.sourceHandle ?? null) === (edge.sourceHandle ?? null) &&
    (connection.targetHandle ?? null) === (edge.targetHandle ?? null)
  );
}
