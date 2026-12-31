import { type ReactNode } from "react";
import {
  TaskChangesNavigationContext,
  type FileNavigationLocation,
  type TaskChangesNavigation,
} from "./task-changes-navigation-context";

interface TaskChangesNavigationProviderProps extends Pick<
  TaskChangesNavigation,
  | "workspaceCwd"
  | "onServer"
  | "workspaceId"
  | "workspaceCwdPending"
  | "filesScope"
> {
  children: ReactNode;
  onOpenDiff: (path: string, location?: FileNavigationLocation) => void;
  onOpenWorkspaceFile: (
    path: string,
    location?: FileNavigationLocation,
  ) => void;
  onOpenWorkspaceDirectory?: (path: string) => void;
  onOpenWorkspaceArtifact?: (
    path: string,
    line?: number,
    column?: number,
  ) => void;
}

/** Shares Diff and Files navigation actions with nested conversation content. */
export function TaskChangesNavigationProvider({
  children,
  workspaceCwd,
  onServer = false,
  workspaceId,
  workspaceCwdPending,
  filesScope,
  onOpenDiff,
  onOpenWorkspaceFile,
  onOpenWorkspaceDirectory,
  onOpenWorkspaceArtifact,
}: TaskChangesNavigationProviderProps) {
  return (
    <TaskChangesNavigationContext.Provider
      value={{
        workspaceCwd,
        onServer,
        workspaceId,
        workspaceCwdPending,
        filesScope,
        openDiff: onOpenDiff,
        openWorkspaceFile: onOpenWorkspaceFile,
        openWorkspaceDirectory: onOpenWorkspaceDirectory,
        openWorkspaceArtifact: onOpenWorkspaceArtifact,
      }}
    >
      {children}
    </TaskChangesNavigationContext.Provider>
  );
}
