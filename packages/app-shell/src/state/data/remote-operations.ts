import type { QueryClient } from "@tanstack/react-query";

/** Cache identity of what the agent of a session has started on its server. */
export const remoteOperationKeys = {
  all: ["remote-operations"] as const,
  session: (sessionId: string) => ["remote-operations", sessionId] as const,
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
