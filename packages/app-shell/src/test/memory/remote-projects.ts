import {
  RemoteContractError,
  type CreateRemoteProjectRequest,
  type RemoteConnection,
  type RemoteConnectionState,
} from "@ora/contracts";
import type { TestHandlers } from "../contracts-transport";
import type { WorkspaceMemoryState } from "./workspaces";

/** The state of a server that can be used. */
export const CONNECTED: RemoteConnectionState = {
  kind: "connected",
  server: {
    architecture: "x86_64",
    kernel: "Linux 6.1",
    user: "alice",
    home: "/home/alice",
    privateDirectory: "/home/alice/.ora-remote",
    logoutCleanup: "endsProcesses",
    loginOutput: "",
  },
};

/** One saved server, connected unless a test says otherwise. */
export function serverConnection(
  changes: Partial<RemoteConnection> = {},
): RemoteConnection {
  return {
    id: "c1",
    name: "server-b",
    host: "b.example",
    port: null,
    user: "alice",
    login: { kind: "password" },
    sshProgram: null,
    credentialSaved: false,
    state: CONNECTED,
    prompt: null,
    notice: null,
    ...changes,
  };
}

/** Servers, what is on them, and what the host was asked to do. */
export interface RemoteProjectMemoryState {
  connections: RemoteConnection[];
  /** Directory names below each absolute directory of the server. */
  directories: Record<string, { name: string; accessible: boolean }[]>;
  found: { paths: string[]; incomplete: boolean };
  created: CreateRemoteProjectRequest[];
  calls: string[];
}

/** Creates an independent memory of servers. */
export function createRemoteProjectMemory(
  connections: RemoteConnection[] = [serverConnection()],
): RemoteProjectMemoryState {
  return {
    connections,
    directories: {},
    found: { paths: [], incomplete: false },
    created: [],
    calls: [],
  };
}

/** Adds a project on a server the way the host lists it afterwards. */
export function addServerProject(
  state: WorkspaceMemoryState,
  id: string,
  path: string,
  connectionId = "c1",
) {
  const project = { id, name: path.split("/").at(-1)! };
  state.projects.push(project);
  state.workspaces.push({
    id: `workspace-${id}`,
    projectId: id,
    kind: "main",
    lifecycle: "active",
    directory: { kind: "ssh", connectionId, path },
  });
  return project;
}

/** Builds the error the host answers with, as the client surfaces it. */
export function hostError(
  code:
    | "remote_connection_unavailable"
    | "file_system_path_not_found"
    | "file_system_file_too_large"
    | "file_system_file_not_text"
    | "file_system_path_outside_workspace"
    | "workspace_location_unsupported",
): RemoteContractError {
  return new RemoteContractError(
    { code, params: {}, requestId: "eb093a72-6961-4e9f-966a-3d5187958476" },
    null,
  );
}

/** Registers the operations of servers and of projects on them. */
export function remoteProjectHandlers(
  state: WorkspaceMemoryState & { remote: RemoteProjectMemoryState },
) {
  const { remote } = state;
  /** Moves one server to a state and records the request that did it. */
  const moveTo =
    (name: string, next: RemoteConnectionState) =>
    async ({ id }: { id: string }) => {
      remote.calls.push(`${name} ${id}`);
      remote.connections = remote.connections.map((connection) =>
        connection.id === id ? { ...connection, state: next } : connection,
      );
      return {};
    };
  return {
    listRemoteConnections: async () => ({
      connections: remote.connections,
      drafts: [],
    }),
    connectRemote: moveTo("connect", CONNECTED),
    disconnectRemote: moveTo("disconnect", { kind: "disconnected" }),
    renameRemoteConnection: async ({ id, name }) => {
      remote.connections = remote.connections.map((connection) =>
        connection.id === id ? { ...connection, name } : connection,
      );
      return {};
    },
    deleteRemoteConnection: async ({ id, cleanServer }) => {
      remote.calls.push(`delete ${id}${cleanServer ? " and clean" : ""}`);
      remote.connections = remote.connections.filter(
        (connection) => connection.id !== id,
      );
      return { kind: "deleted", credentialRemoved: true, mayRun: [] };
    },
    openRemoteWorkspace: async ({ workspaceId }) => {
      remote.calls.push(`open ${workspaceId}`);
      return {};
    },
    findRemoteProjects: async () => remote.found,
    listRemoteDirectories: async ({ path, namePrefix }) => {
      remote.calls.push(`list ${path} ${namePrefix}`);
      const absolute = path.replace(/^~/, "/home/alice");
      const directories = remote.directories[absolute];
      if (directories === undefined)
        throw hostError("file_system_path_not_found");
      return {
        path: absolute,
        directories: directories.filter(({ name }) =>
          name.startsWith(namePrefix),
        ),
        truncated: false,
      };
    },
    createRemoteProject: async (request) => {
      remote.created.push(request);
      return {
        project: addServerProject(
          state,
          `remote-${remote.created.length}`,
          request.path,
          request.connectionId,
        ),
      };
    },
  } satisfies TestHandlers;
}
