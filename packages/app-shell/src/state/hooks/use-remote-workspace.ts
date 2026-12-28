import { useMemo } from "react";
import type { RemoteConnection, Workspace } from "@ora/contracts";
import { useRemoteConnections } from "./use-remote-connections";
import { useWorkspaces } from "./use-workspaces";

/** Where a project on a server is: which saved connection, and the directory on that server. */
export interface RemoteLocation {
  connectionId: string;
  path: string;
}

/** A project directory on a server together with what is known about that server right now. */
export interface RemoteWorkspace extends RemoteLocation {
  /** Undefined until the connection list has loaded, and for a connection that was deleted. */
  connection: RemoteConnection | undefined;
  /**
   * The connection was deleted while this project stayed. Its sessions can still be read, but
   * nothing can be done on the server any more.
   */
  isConnectionDeleted: boolean;
  /** Whether the server can be asked for something now. */
  isConnected: boolean;
}

/** Reads the server location of a listed workspace; null for every directory on this computer. */
export function remoteLocation(
  workspace: Workspace | undefined,
): RemoteLocation | null {
  return workspace?.directory.kind === "ssh"
    ? {
        connectionId: workspace.directory.connectionId,
        path: workspace.directory.path,
      }
    : null;
}

/** Joins a workspace with its connection. Asks for the connections only when it is on a server. */
function useRemoteLocation(
  workspace: Workspace | undefined,
): RemoteWorkspace | null {
  const location = remoteLocation(workspace);
  const { data: connections, isFetching } = useRemoteConnections(
    location !== null,
  );
  const connection = connections?.find(
    (candidate) => candidate.id === location?.connectionId,
  );
  // A list that is being read again may not have a server yet that was added a moment ago.
  const isConnectionDeleted =
    connections !== undefined && !isFetching && connection === undefined;
  const connectionId = location?.connectionId;
  const path = location?.path;
  return useMemo(
    () =>
      connectionId === undefined || path === undefined
        ? null
        : {
            connectionId,
            path,
            connection,
            isConnectionDeleted,
            isConnected: connection?.state.kind === "connected",
          },
    [connection, connectionId, isConnectionDeleted, path],
  );
}

/** The server side of one workspace, or null when it is on this computer or not listed yet. */
export function useRemoteWorkspace(
  workspaceId: string | null | undefined,
): RemoteWorkspace | null {
  const { data: workspaces } = useWorkspaces();
  return useRemoteLocation(
    workspaces?.find((workspace) => workspace.id === workspaceId),
  );
}

/** The server side of a project's main workspace, or null when it is on this computer. */
export function useRemoteProject(
  projectId: string | null | undefined,
): RemoteWorkspace | null {
  const { data: workspaces } = useWorkspaces();
  return useRemoteLocation(
    workspaces?.find(
      (workspace) =>
        workspace.projectId === projectId && workspace.kind === "main",
    ),
  );
}

/** The projects whose directory is on a server, for lists that must leave them out. */
export function useRemoteProjectIds(): ReadonlySet<string> {
  const { data: workspaces } = useWorkspaces();
  return useMemo(
    () =>
      new Set(
        (workspaces ?? [])
          .filter((workspace) => remoteLocation(workspace) !== null)
          .map((workspace) => workspace.projectId),
      ),
    [workspaces],
  );
}
