import { useEffect } from "react";
import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useContractsClient } from "../../contracts-client-context";
import { remoteProjectKeys } from "../data/remote-projects";
import { invalidateRemoteConnections } from "../data/remote-connections";
import { invalidateFilesScope } from "../data/files";
import { cacheCreatedProject } from "../data/workspace";
import { startSessionDraft } from "../session-drafts";
import type { RemoteWorkspace } from "./use-remote-workspace";

/**
 * Lists the directories below one directory of a server.
 *
 * Results are reused until the caller drops them with `forgetRemoteDirectories`. The previous list
 * stays visible while the next one loads.
 */
export function useRemoteDirectories(
  connectionId: string,
  request: { path: string; namePrefix: string } | null,
) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteProjectKeys.directories(
      connectionId,
      request?.path ?? "",
      request?.namePrefix ?? "",
    ),
    queryFn: ({ signal }) =>
      client.remoteProject.listDirectories(
        {
          connectionId,
          path: request!.path,
          namePrefix: request!.namePrefix,
        },
        { signal },
      ),
    enabled: request !== null,
    placeholderData: keepPreviousData,
    retry: false,
    staleTime: Infinity,
  });
}

/** Looks for projects on a server. Searches once per opened choice and never in the background. */
export function useFoundRemoteProjects(connectionId: string, enabled: boolean) {
  const client = useContractsClient();
  return useQuery({
    queryKey: remoteProjectKeys.found(connectionId),
    queryFn: ({ signal }) =>
      client.remoteProject.find({ connectionId }, { signal }),
    enabled,
    retry: false,
    staleTime: Infinity,
    gcTime: 0,
  });
}

/** Creates a project on a server and selects it once the host confirmed the directory. */
export function useCreateRemoteProject() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: {
      name: string;
      connectionId: string;
      path: string;
    }) =>
      client.remoteProject.create(request).then((response) => response.project),
    onSuccess: (project) => {
      cacheCreatedProject(queryClient, project);
      startSessionDraft({ projectId: project.id, taskId: null });
    },
  });
}

/**
 * Keeps the project on screen in step with its server.
 *
 * Opening a project or one of its sessions connects a disconnected server when that needs no input;
 * the host leaves a login that failed for the person to repeat. Only opening does this: a panel that reads files must not undo a deliberate disconnect. The files are
 * read again on opening and whenever the connection comes back, because nothing watches them.
 *
 * `openedKey` names what the user opened, so moving to another session of the project counts.
 */
export function useOpenRemoteProject(
  remote: RemoteWorkspace | null,
  workspaceId: string | undefined,
  projectId: string | null,
  openedKey: string,
) {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const isOnServer = remote !== null;
  const isConnected = remote?.isConnected ?? false;

  useEffect(() => {
    if (!isOnServer || workspaceId === undefined) return;
    // A failure shows as the state of the connection, wherever the server is named.
    void client.remoteProject
      .openWorkspace({ workspaceId })
      .catch(() => undefined)
      .then(() => invalidateRemoteConnections(queryClient));
  }, [client, isOnServer, openedKey, queryClient, workspaceId]);

  useEffect(() => {
    if (!isConnected || projectId === null) return;
    void invalidateFilesScope(queryClient, { kind: "project", projectId });
  }, [isConnected, projectId, queryClient]);
}
