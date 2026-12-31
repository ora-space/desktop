import { useEffect } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type {
  RemoteOperation,
  RemoteOperationScope,
  StopRemoteOperationRequest,
} from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { invalidateFilesScope } from "../data/files";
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

/** How often the output of a running command is read again; nothing announces it. */
const OUTPUT_INTERVAL_MS = 2000;

/** Reads the end of what a command has printed, again and again while it runs. */
export function useRemoteOutput(sessionId: string, operation: RemoteOperation) {
  const client = useContractsClient();
  const isOver = operation.finishedAt !== null && !operation.mayRun;
  return useQuery({
    queryKey: remoteOperationKeys.output(sessionId, operation.id, isOver),
    queryFn: () =>
      client.remoteOperation.output({ sessionId, operationId: operation.id }),
    refetchInterval: isOver ? false : OUTPUT_INTERVAL_MS,
    staleTime: 0,
  });
}

/** Ends a command of a session. While the server is away the host keeps the wish. */
export function useStopRemoteOperation(sessionId: string) {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: StopRemoteOperationRequest) =>
      client.remoteOperation.stop(request),
    onSettled: () => invalidateRemoteOperations(queryClient, sessionId),
  });
}

/** Asks what a deletion would end. Null if nothing on a server is affected. */
export function useRunningOnServer(scope: RemoteOperationScope | null) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteOperationKeys.running(
      scope ?? { kind: "sessions", sessionIds: [] },
    ),
    queryFn: () => client.remoteOperation.running({ scope: scope! }),
    enabled: scope !== null,
    // Something may have ended or begun since the last look.
    staleTime: 0,
    gcTime: 0,
  });
}

/**
 * Reads the files of a project on a server again when an operation of the session is over. Nothing
 * watches files there, and this is when they have most likely changed.
 */
export function useFilesAfterRemoteWork(
  operations: RemoteOperation[] | undefined,
  projectId: string | undefined,
) {
  const queryClient = useQueryClient();
  const last = operations?.reduce(
    (latest, { finishedAt }) => Math.max(latest, finishedAt ?? 0),
    0,
  );
  useEffect(() => {
    if (projectId === undefined || last === undefined || last === 0) return;
    void invalidateFilesScope(queryClient, { kind: "project", projectId });
  }, [last, projectId, queryClient]);
}
