import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";
import { usePlatform } from "../../platform";
import { useManagedPermissions } from "../../state/hooks/use-managed-chats";
import { useManagedChats } from "../../state/hooks/use-managed-chats";
import { useSessions } from "../../state/hooks/use-sessions";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RemoteContractError, type ProjectBranch } from "@ora/contracts";
import {
  toast,
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@ora/ui";
import { IconTrash } from "@tabler/icons-react";
import { EntityDialog, type EntityField } from "./entity-dialog";
import { LocationSwitch } from "../remote-project/location-switch";
import { RemoteProjectDialog } from "../remote-project/remote-project-dialog";
import { RunWorkflowDialog } from "../workflow-run/run-workflow-dialog";
import {
  useCreateProject,
  useDeleteProject,
  useCreateTask,
  useDeleteTask,
  useCreateSession,
  useDeleteSession,
} from "../../state/hooks/use-workspace-mutations";
import { useDeleteWorkflowRun } from "../../state/data/workflow-runs";
import {
  useUiStore,
  type DialogState,
  type DeleteTarget,
} from "../../state/stores/ui-store";
import { useSettingsStore } from "../../state/stores/settings-store";
import { localizeContractError } from "../../i18n/contract-error";
import { useProjectBranches } from "../../state/hooks/use-project-branches";
import {
  useRemoteProject,
  useRemoteWorkspace,
} from "../../state/hooks/use-remote-workspace";
import { useRunningOnServer } from "../../state/hooks/use-remote-operations";
import { RunningOnServer } from "../remote-connection/running-on-server";
import { useWorkspaceGitAvailability } from "../../state/hooks/use-workspace-git";
import { projectNameFromPath } from "../../lib/project-name";

/**
 * Hosts every workspace create/delete dialog.
 *
 * Tree rename is inline on the row; these dialogs stay for create flows and
 * delete confirmation. They are driven entirely by `useUiStore`, so any surface
 * can open one by setting `dialog`/`deleteTarget`. Mounting them at the app
 * shell rather than inside the sidebar is what makes that true: the sidebar
 * unmounts when it is collapsed, which would otherwise take the dialogs down
 * with it and silently break callers such as the composer's project picker.
 */
export function WorkspaceDialogs() {
  const dialog = useUiStore((s) => s.dialog);
  const setDialog = useUiStore((s) => s.setDialog);
  const deleteTarget = useUiStore((s) => s.deleteTarget);
  const setDeleteTarget = useUiStore((s) => s.setDeleteTarget);
  const runWorkflowDialog = dialog?.kind === "runWorkflow" ? dialog : null;
  const remoteProjectDialog = dialog?.kind === "remoteProject" ? dialog : null;
  const entityDialog =
    dialog && dialog.kind !== "runWorkflow" && dialog.kind !== "remoteProject"
      ? dialog
      : null;

  return (
    <>
      {entityDialog && (
        <WorkspaceEntityDialog
          dialog={entityDialog}
          onOpenChange={(open) => !open && setDialog(null)}
        />
      )}
      {remoteProjectDialog && (
        <RemoteProjectDialog
          dialog={remoteProjectDialog}
          onClose={() => setDialog(null)}
        />
      )}
      <RunWorkflowDialog
        open={runWorkflowDialog !== null}
        workflow={
          runWorkflowDialog
            ? {
                id: runWorkflowDialog.workflowId,
                name: runWorkflowDialog.workflowName,
              }
            : null
        }
        target={
          runWorkflowDialog
            ? {
                projectId: runWorkflowDialog.projectId,
                workspaceId: runWorkflowDialog.workspaceId,
                taskId: runWorkflowDialog.taskId,
              }
            : null
        }
        onOpenChange={(open) => !open && setDialog(null)}
      />
      <DeleteEntityDialog
        key={deleteTarget?.id ?? "none"}
        target={deleteTarget}
        onOpenChange={(open) => !open && setDeleteTarget(null)}
      />
    </>
  );
}

/** Confirms destructive tree mutations and prevents duplicate requests while cascading deletes run. */
function DeleteEntityDialog({
  target,
  onOpenChange,
}: {
  target: DeleteTarget | null;
  onOpenChange: (open: boolean) => void;
}) {
  const { t } = useTranslation();
  const queuedCount = useStore(useChatStore(), (state) => {
    const ids =
      !target || target.kind === "workflowRun"
        ? []
        : target.kind === "session"
          ? (target.versions?.map(([id]) => id) ?? [target.id])
          : target.sessionIds;
    return ids.reduce(
      (total, id) => total + (state.queues[id]?.items.length ?? 0),
      0,
    );
  });
  const [needsConfirmation, setNeedsConfirmation] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const managed = useManagedChats();
  const { locationActions } = usePlatform();
  const sessions = useSessions();
  const info =
    target?.kind === "session"
      ? managed.data?.chats.find(
          (c) =>
            c.workspaceId ===
            sessions.data?.find((s) => s.id === target.id)?.workspaceId,
        )
      : undefined;
  const deleteProject = useDeleteProject();
  const deleteTask = useDeleteTask();
  const deleteSession = useDeleteSession();
  const deleteWorkflowRun = useDeleteWorkflowRun();
  const remote = useRemoteProject(
    target?.kind === "project" ? target.id : null,
  );

  const sessionId = target?.kind === "session" ? target.id : null;
  const sessionRemote = useRemoteWorkspace(
    sessions.data?.find((session) => session.id === sessionId)?.workspaceId,
  );
  const affected =
    target?.kind === "project" && remote !== null
      ? target.sessionIds
      : target?.kind === "session" && sessionRemote !== null
        ? // Every version of the conversation is deleted with it.
          (target.versions?.map(([id]) => id) ?? [target.id])
        : null;
  const running = useRunningOnServer(
    affected === null ? null : { kind: "sessions", sessionIds: affected },
  );

  const confirmDelete = async () => {
    if (!target || deleting) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      if (target.kind === "project") {
        // Project deletion has the same running-session guard as task deletion.
        // Stop and remove every descendant session before cascading the project.
        for (const sessionId of target.sessionIds) {
          await deleteSession.mutateAsync({
            sessionId,
            listSync: "defer",
          });
        }
        const { keptAgentDirectory } = await deleteProject.mutateAsync({
          projectId: target.id,
        });
        if (keptAgentDirectory !== undefined) {
          // Stays until dismissed: nothing in Ora leads to this directory afterwards.
          toast.warning(t("delete.keptAgentDirectory"), {
            description: keptAgentDirectory,
            duration: Infinity,
            closeButton: true,
          });
        }
      }
      if (target.kind === "task") {
        // The backend protects every task with a running provider session.
        // Stop and remove each child session before deleting either task mode.
        for (const sessionId of target.sessionIds) {
          await deleteSession.mutateAsync({
            sessionId,
            listSync: "defer",
          });
        }
        await deleteTask.mutateAsync({ taskId: target.id });
      }
      if (target.kind === "session") {
        await deleteSession.mutateAsync({
          sessionId: target.id,
          expectedVersions: target.versions,
        });
        if (info) {
          for (const [id] of target.versions ?? [])
            useManagedPermissions.getState().set(id, false);
          void managed.refetch();
          toast.success(t("managed.retained"), {
            action:
              info.state === "available" && info.path
                ? {
                    label: t("surface.openDirectory"),
                    onClick: async () => {
                      try {
                        const path = await locationActions.resolveWorkspaceCwd(
                          info.workspaceId,
                        );
                        if (!path || path !== info.path) throw new Error();
                        await locationActions.open("explorer", path);
                      } catch {
                        toast.error(t("managed.unavailable"));
                      }
                    },
                  }
                : undefined,
          });
        }
      }
      if (target.kind === "workflowRun") {
        await deleteWorkflowRun.mutateAsync({
          runId: target.id,
          projectId: target.projectId,
        });
      }
      onOpenChange(false);
    } catch (error) {
      if (
        target.kind === "session" &&
        error instanceof RemoteContractError &&
        error.code === "session_busy"
      ) {
        setNeedsConfirmation(true);
        setDeleteError(t("delete.versionsChanged"));
        return;
      }
      setDeleteError(
        error instanceof RemoteContractError && error.code === "resource_in_use"
          ? t("delete.failed")
          : localizeContractError(error, t),
      );
    } finally {
      setDeleting(false);
    }
  };

  return (
    <AlertDialog
      open={target !== null}
      onOpenChange={(open) => !deleting && onOpenChange(open)}
    >
      <AlertDialogContent className="grid-cols-1 overflow-x-hidden">
        <AlertDialogHeader>
          <AlertDialogTitle className="max-w-full break-words">
            {t("delete.title", { name: target?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription className="max-w-full break-words">
            {target?.kind === "session" && target.versions
              ? t("delete.entryDescription", {
                  total: target.versions.length - (target.pending ?? 0),
                  pending: target.pending ?? 0,
                })
              : target === null
                ? ""
                : target.kind === "project" && remote !== null
                  ? t("delete.remoteProjectDescription", { path: remote.path })
                  : t(`delete.${target.kind}Description`)}
            {queuedCount > 0 && t("delete.queued", { total: queuedCount })}
            {info && (
              <>
                {" "}
                {t("managed.keep")} {info.path ?? info.relativePath}
              </>
            )}
          </AlertDialogDescription>
          <RunningOnServer running={running} />
          {deleteError && (
            <p
              role="alert"
              data-selectable
              className="text-sm text-destructive"
            >
              {deleteError}
            </p>
          )}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={deleting}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={deleting || needsConfirmation || running.isLoading}
            onClick={() => void confirmDelete()}
          >
            <IconTrash />
            {deleting ? t("delete.deleting") : t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** Adapts the generic entity form to the selected workspace entity and mutation. */
function WorkspaceEntityDialog({
  dialog,
  onOpenChange,
}: {
  dialog: Exclude<DialogState, { kind: "runWorkflow" | "remoteProject" }>;
  onOpenChange: (open: boolean) => void;
}) {
  const { t } = useTranslation();
  const createProject = useCreateProject();
  const createTask = useCreateTask();
  const createSession = useCreateSession();
  const settingsAgentCli = useSettingsStore((state) => state.settings.agentCli);
  const taskProjectId = dialog.kind === "task" ? dialog.projectId : null;
  // The sidebar hides the worktree entry for a plain folder, but the dialog can still be opened
  // from stale state; explain instead of listing branches that cannot exist. Branches wait for
  // the folder check so a plain folder never issues a Git branch listing.
  const projectGit = useWorkspaceGitAvailability({ projectId: taskProjectId });
  const worktreeUnavailable =
    projectGit === "notRepository" || projectGit === "onServer";
  const { data: projectBranches = [], isLoading: branchesLoading } =
    useProjectBranches(projectGit === "available" ? taskProjectId : null);
  let title: string;
  let description: string | undefined;
  let fields: EntityField[];
  let submitLabel: string;
  let submit: (values: Record<string, string>) => Promise<void>;
  const pendingLabel =
    dialog.kind === "session" && dialog.entity !== undefined
      ? t("common.saving")
      : t("common.creating");

  if (dialog.kind === "project") {
    title = t("dialog.addProject");
    description = undefined;
    submitLabel = t("dialog.addProject");
    fields = [
      {
        kind: "path",
        name: "rootPath",
        label: t("dialog.projectFolder"),
        value: "",
        selectionKind: "directory",
        placeholder: "C:\\workspace\\project",
      },
    ];
    submit = async (values) => {
      // Pasted paths often carry surrounding whitespace that is never part of the folder name.
      const rootPath = values.rootPath!.trim();
      // The host owns the filesystem check. Its `project_workspace_not_directory` rejection
      // propagates to the dialog, which stays open and shows it beside the path to correct.
      await createProject.mutateAsync({
        name: projectNameFromPath(rootPath),
        mainWorkspacePath: rootPath,
      });
    };
  } else if (dialog.kind === "task" && worktreeUnavailable) {
    title = t("dialog.createWorktree");
    description =
      projectGit === "onServer"
        ? t("errors.workspace_location_unsupported")
        : t("dialog.worktreeRequiresGitRepository");
    submitLabel = t("dialog.createTask");
    fields = [];
    submit = async () => {};
  } else if (dialog.kind === "task") {
    title = t("dialog.createWorktree");
    description = t("dialog.worktreeDescription");
    submitLabel = t("dialog.createTask");
    fields = [
      {
        kind: "text",
        name: "title",
        label: t("dialog.taskTitle"),
        value: "",
      },
      {
        kind: "searchable-select",
        name: "baseBranch",
        label: t("dialog.baseBranch"),
        value: preferredBaseBranch(projectBranches),
        options: projectBranches.map((branch) => ({
          label: branch.displayName,
          value: branch.refName,
          keywords: branch.name,
        })),
        loading: branchesLoading || projectGit === "checking",
      },
    ];
    submit = async (values) => {
      await createTask.mutateAsync({
        projectId: dialog.projectId,
        title: values.title!,
        baseBranch: values.baseBranch!,
      });
    };
  } else {
    title = dialog.entity ? t("dialog.editSession") : t("dialog.startSession");
    description = t("dialog.sessionDescription");
    submitLabel = dialog.entity
      ? t("dialog.saveSession")
      : t("dialog.startSession");
    fields = [];
    submit = async () => {
      if (!dialog.entity) {
        if (settingsAgentCli === null) throw new Error(t("chat.pickAgent"));
        await createSession.mutateAsync({
          workspaceId: dialog.workspaceId,
          agentCli: settingsAgentCli,
        });
      }
    };
  }

  const dialogKey =
    dialog.kind === "session"
      ? `${dialog.kind}-${dialog.entity?.id ?? "new"}`
      : `${dialog.kind}-new`;

  return (
    <EntityDialog
      key={dialogKey}
      open
      title={title}
      description={description}
      submitLabel={submitLabel}
      pendingLabel={pendingLabel}
      fields={fields}
      header={
        dialog.kind === "project" ? <LocationSwitch location="local" /> : null
      }
      submitBlocked={worktreeUnavailable}
      onOpenChange={onOpenChange}
      onSubmit={submit}
    />
  );
}

/** Prefers a fetched conventional primary branch while preserving repositories with custom defaults. */
function preferredBaseBranch(branches: ProjectBranch[]): string {
  return (
    branches.find((branch) => branch.name === "main")?.refName ??
    branches.find((branch) => branch.name === "master")?.refName ??
    branches[0]?.refName ??
    ""
  );
}
