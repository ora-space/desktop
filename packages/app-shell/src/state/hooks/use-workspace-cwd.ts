import { useQuery } from "@tanstack/react-query";
import { useOptionalPlatform } from "../../platform";
import { workspaceKeys } from "../data/workspace";
import { remoteLocation } from "./use-remote-workspace";
import { useWorkspaces } from "./use-workspaces";

/**
 * Resolves a Workspace's local execution directory through the injected host adapter.
 *
 * A Workspace on a server has none and the host refuses; `useWorkspaceRoot` covers both.
 */
function useWorkspaceCwd(workspaceId: string | undefined) {
  const platform = useOptionalPlatform();
  return useQuery({
    queryKey: workspaceKeys.workspaceCwd(workspaceId ?? ""),
    queryFn: () => {
      if (platform === null || workspaceId === undefined) {
        return Promise.reject(
          new Error("Workspace path resolver not available"),
        );
      }
      return platform.locationActions.resolveWorkspaceCwd(workspaceId);
    },
    enabled: workspaceId !== undefined && platform !== null,
    retry: false,
  });
}

/**
 * The absolute project directory that paths in chats and in the file panel are relative to.
 *
 * For a project on a server this is the directory there. It only relates paths to each other and
 * must never be opened on this computer.
 */
export function useWorkspaceRoot(workspaceId: string | undefined): {
  root: string | undefined;
  /** True while no root is known, also after the host failed to resolve one. */
  isUnresolved: boolean;
  /** True only while the root is still being looked up. */
  isPending: boolean;
  /** The directory is on a server: its paths are case-sensitive and nothing here can open them. */
  onServer: boolean;
} {
  const { data: workspaces, isPending } = useWorkspaces();
  const location = remoteLocation(
    workspaces?.find((workspace) => workspace.id === workspaceId),
  );
  // Only the list tells where the project is, and the host reports a failure if it is asked for one
  // on a server. Without a list a local project still works.
  const isLocal = !isPending && location === null;
  const cwd = useWorkspaceCwd(isLocal ? workspaceId : undefined);
  const root = location?.path ?? cwd.data;
  return {
    root,
    isUnresolved: root === undefined,
    isPending: location === null && cwd.isPending,
    onServer: location !== null,
  };
}
