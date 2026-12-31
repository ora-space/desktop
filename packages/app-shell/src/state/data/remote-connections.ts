import type { QueryClient } from "@tanstack/react-query";

/** Cache identity of the saved SSH connections, shared by every place that shows them. */
export const remoteConnectionKeys = {
  all: ["remote-connections"] as const,
  list: ["remote-connections", "list"] as const,
  dependents: (id: string) => ["remote-connections", "dependents", id] as const,
};

/** Reads the connections again after the host announced a change or announcements were missed. */
export function invalidateRemoteConnections(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: remoteConnectionKeys.all });
}
