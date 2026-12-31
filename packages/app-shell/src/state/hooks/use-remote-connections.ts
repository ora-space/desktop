import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type {
  ContractsClient,
  ListRemoteConnectionsResponse,
} from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import {
  invalidateRemoteConnections,
  remoteConnectionKeys,
} from "../data/remote-connections";

/** Reads the one list of SSH connections; the host announces every change to it. */
function useConnectionList<Shown>(
  select: (listed: ListRemoteConnectionsResponse) => Shown,
  enabled = true,
) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteConnectionKeys.list,
    queryFn: () => client.remoteConnection.list({}),
    select,
    enabled,
  });
}

/** The servers that were added. */
export function useRemoteConnections(enabled = true) {
  return useConnectionList(({ connections }) => connections, enabled);
}

/** The servers that are only being added, which nothing but their dialog and logins may show. */
export function useRemoteConnectionDrafts() {
  return useConnectionList(({ drafts }) => drafts);
}

/** Reads which projects and sessions use a connection. */
export function useRemoteConnectionDependents(id: string, enabled: boolean) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteConnectionKeys.dependents(id),
    queryFn: async () =>
      (await client.remoteConnection.dependents({ id })).dependents,
    enabled,
    // A project may have been added since the last look, which no connection event announces.
    staleTime: 0,
  });
}

/**
 * Runs one operation on the connections and reads them again afterwards, whether it worked or not.
 * It stays pending until they are read, so nothing that waits for it acts on the list as it was.
 * Several can run at once, for example a test and the answer it waits for.
 */
export function useRemoteConnectionAction<Input, Output>(
  run: (
    client: ContractsClient["remoteConnection"],
    input: Input,
  ) => Promise<Output>,
) {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: Input) => run(client.remoteConnection, input),
    // The input can be a password, which must not stay in the cache once its dialog is gone.
    gcTime: 0,
    onSettled: () => invalidateRemoteConnections(queryClient),
  });
}
