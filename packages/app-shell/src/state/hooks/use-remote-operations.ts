import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useContractsClient } from "../../contracts-client-context";
import {
  invalidateRemoteOperations,
  remoteOperationKeys,
} from "../data/remote-operations";

/** Reads what a session has started on its server; the host announces every change to it. */
export function useRemoteOperations(sessionId: string | null) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteOperationKeys.session(sessionId ?? ""),
    queryFn: () => client.remoteOperation.list({ sessionId: sessionId ?? "" }),
    enabled: sessionId !== null,
  });
}

/** Lets the agent of a session go on with the results it has not got yet. */
export function useContinueRemoteSession(sessionId: string) {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => client.remoteOperation.continue({ sessionId }),
    onSettled: () => invalidateRemoteOperations(queryClient, sessionId),
  });
}
