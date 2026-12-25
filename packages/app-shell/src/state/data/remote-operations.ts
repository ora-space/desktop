import type { QueryClient } from "@tanstack/react-query";
import type { RemoteOperationScope } from "@ora/contracts";

/** Cache identity of what the agent of a session has started on its server. */
export const remoteOperationKeys = {
  all: ["remote-operations"] as const,
  session: (sessionId: string) => ["remote-operations", sessionId] as const,
  output: (sessionId: string, operationId: string, isOver: boolean) =>
    ["remote-output", sessionId, operationId, isOver] as const,
  running: (scope: RemoteOperationScope) => ["remote-running", scope] as const,
};

/** Reads one session's operations again after the host announced a change. */
export function invalidateRemoteOperations(
  queryClient: QueryClient,
  sessionId: string,
) {
  return queryClient.invalidateQueries({
    queryKey: remoteOperationKeys.session(sessionId),
  });
}

/** Reads every session's operations again after announcements were missed. */
export function invalidateAllRemoteOperations(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: remoteOperationKeys.all });
}
