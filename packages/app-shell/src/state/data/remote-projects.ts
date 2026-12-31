import type { QueryClient } from "@tanstack/react-query";
import { RemoteContractError } from "@ora/contracts";

/** Cache identity of what a server was asked while the user chooses a project directory. */
export const remoteProjectKeys = {
  allDirectories: (connectionId: string) =>
    ["remote-directories", connectionId] as const,
  directories: (connectionId: string, path: string, namePrefix: string) =>
    ["remote-directories", connectionId, path, namePrefix] as const,
  found: (connectionId: string) =>
    ["remote-projects-found", connectionId] as const,
};

/** Drops listed directories once a choice is over, so the next one asks the server again. */
export function forgetRemoteDirectories(
  queryClient: QueryClient,
  connectionId: string,
) {
  queryClient.removeQueries({
    queryKey: remoteProjectKeys.allDirectories(connectionId),
  });
}

/** True when a request failed only because the server is not connected right now. */
export function isServerDisconnectedError(error: unknown): boolean {
  return (
    error instanceof RemoteContractError &&
    error.code === "remote_connection_unavailable"
  );
}
