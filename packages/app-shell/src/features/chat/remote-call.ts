import type { ChatToolCall, ChatToolCallStatus, ChatTurnItem } from "@ora/chat";
import type { RemoteCall, RemoteOperation } from "@ora/contracts";

/** Written by the backend, see `REMOTE_CALL_META_KEY` and `LOCAL_CALL_META_KEY` there. */
export const REMOTE_CALL_KEY = "ora/remote-call";
const LOCAL_CALL_KEY = "ora/local-call";

/** What Ora itself did on a server for this call, if it was one of Ora's tools. */
export function remoteCall(tool: ChatToolCall): RemoteCall | undefined {
  const call = metadataValue(tool, REMOTE_CALL_KEY);
  if (typeof call !== "object" || call === null) return undefined;
  // Only the backend writes this key, and it writes the whole contract.
  return "tool" in call && "server" in call ? (call as RemoteCall) : undefined;
}

/** Whether the agent's own tool did this on the user's computer although the project is not there. */
export function isLocalCall(tool: ChatToolCall): boolean {
  return metadataValue(tool, LOCAL_CALL_KEY) === true;
}

function metadataValue(tool: ChatToolCall, key: string): unknown {
  const { metadata } = tool;
  return typeof metadata === "object" && metadata !== null
    ? (metadata as Record<string, unknown>)[key]
    : undefined;
}

/**
 * Lets Ora's record decide how calls on a server are shown.
 *
 * The state of the call and the state of what it started differ: a command goes on after the call
 * that started it has returned. Calls that only asked about an earlier operation are part of the
 * card of that one and disappear.
 */
export function presentRemoteCalls(items: ChatTurnItem[]): ChatTurnItem[] {
  if (!items.some((item) => item.kind === "toolCall" && remoteCall(item)))
    return items;
  return items.flatMap((item) => {
    const call = item.kind === "toolCall" ? remoteCall(item) : undefined;
    if (item.kind !== "toolCall" || call === undefined) return [item];
    if (call.belongsTo !== null) return [];
    if (call.operation === null) return [item];
    return [{ ...item, ...operationProgress(call.operation, item.status) }];
  });
}

/** Status and duration of the operation itself. */
function operationProgress(
  operation: RemoteOperation,
  callStatus: ChatToolCallStatus | undefined,
): Pick<ChatToolCall, "status" | "startedAt" | "durationMs"> {
  const { createdAt, finishedAt, state } = operation;
  return {
    status: operationStatus(state, callStatus),
    startedAt: createdAt,
    durationMs:
      finishedAt === null ? undefined : Math.max(0, finishedAt - createdAt),
  };
}

function operationStatus(
  state: RemoteOperation["state"],
  callStatus: ChatToolCallStatus | undefined,
): ChatToolCallStatus | undefined {
  switch (state.kind) {
    case "sent":
    case "running":
      return "in_progress";
    case "unknown":
      return "unknown";
    case "exited":
      return state.end.kind === "code" && state.end.value === 0
        ? "completed"
        : "failed";
    case "stopped":
      return state.reason === "requested" ? "cancelled" : "failed";
    case "written":
      return "completed";
    case "notExecuted":
      return callStatus === "completed" ? "failed" : callStatus;
  }
}
