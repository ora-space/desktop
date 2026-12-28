import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  cn,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@ora/ui";
import {
  IconCheck,
  IconChevronDown,
  IconDeviceLaptop,
  IconFolder,
  IconPlus,
  IconServer,
  IconSettings,
} from "@tabler/icons-react";
import { OverflowText } from "../../components/overflow-text";
import { useProjects } from "../../state/hooks/use-projects";
import { useRemoteConnections } from "../../state/hooks/use-remote-connections";
import {
  remoteLocation,
  useRemoteProject,
} from "../../state/hooks/use-remote-workspace";
import { useWorkspaces } from "../../state/hooks/use-workspaces";
import { startSessionDraft } from "../../state/session-drafts";
import { useUiStore } from "../../state/stores/ui-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { ConnectionStateLabel } from "../remote-connection/connection-text";

/**
 * Chooses the machine a new session works on: this computer, or a project on one of the servers.
 *
 * A machine alone is not enough to start in, so a server leads on to its projects. The session
 * keeps the machine afterwards, which is why this is only offered before it starts.
 */
export function MachineMenu({ className }: { className: string }) {
  const { t } = useTranslation();
  const projectId = useWorkspaceSelectionStore((s) => s.selection.projectId);
  const setDialog = useUiStore((s) => s.setDialog);
  const openSettingsAt = useUiStore((s) => s.openSettingsAt);
  const remote = useRemoteProject(projectId);
  const { data: connections = [] } = useRemoteConnections();
  const { data: projects } = useProjects();
  const { data: workspaces } = useWorkspaces();
  const { local, byConnection } = useMemo(() => {
    const locations = new Map(
      (workspaces ?? [])
        .filter((workspace) => workspace.kind === "main")
        .map((workspace) => [workspace.projectId, remoteLocation(workspace)]),
    );
    const local: { id: string; name: string }[] = [];
    const byConnection = new Map<
      string,
      { id: string; name: string; path: string }[]
    >();
    for (const { id, name } of projects ?? []) {
      const location = locations.get(id) ?? null;
      if (location === null) {
        local.push({ id, name });
        continue;
      }
      const listed = byConnection.get(location.connectionId) ?? [];
      listed.push({ id, name, path: location.path });
      byConnection.set(location.connectionId, listed);
    }
    return { local, byConnection };
  }, [projects, workspaces]);

  const name =
    remote === null
      ? t("remoteProject.machine.local")
      : remote.isConnectionDeleted
        ? t("remoteProject.machine.deleted")
        : (remote.connection?.name ?? t("remoteProject.machine.server"));
  const state = remote?.connection?.state;
  const open = (id: string) =>
    startSessionDraft({ projectId: id, taskId: null });
  const openLocal = () => {
    if (remote === null) return;
    const [first] = local;
    if (first === undefined) setDialog({ kind: "project" });
    else open(first.id);
  };

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className={className}
            aria-label={t("remoteProject.machine.select")}
            title={
              remote === null
                ? undefined
                : [
                    ...(state ? [t(`remote.state.${state.kind}`)] : []),
                    t("remoteProject.mode.hint", { name }),
                  ].join("\n")
            }
          />
        }
      >
        {remote === null ? (
          <IconDeviceLaptop className="size-3.5" />
        ) : (
          <IconServer className="size-3.5" />
        )}
        <span className="max-w-40 truncate">{name}</span>
        {/* Only whether work can start here; the title and the menu name the exact state. */}
        {state && (
          <span
            aria-hidden="true"
            data-connected={state.kind === "connected"}
            className={cn(
              "size-2 shrink-0 rounded-full",
              state.kind === "connected" ? "bg-emerald-500" : "bg-destructive",
            )}
          />
        )}
        <IconChevronDown
          className="size-3 opacity-50 transition-transform group-data-popup-open/context-trigger:rotate-180"
          aria-hidden="true"
        />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" side="top" className="w-80">
        <DropdownMenuItem onClick={openLocal}>
          <IconDeviceLaptop />
          {t("remoteProject.machine.local")}
          {remote === null && <IconCheck className="ml-auto" />}
        </DropdownMenuItem>
        {connections.map((connection) => {
          const listed = byConnection.get(connection.id) ?? [];
          return (
            <DropdownMenuSub key={connection.id}>
              <DropdownMenuSubTrigger>
                <IconServer />
                <OverflowText className="flex-1" text={connection.name} />
                <ConnectionStateLabel state={connection.state} />
                {remote?.connectionId === connection.id && <IconCheck />}
              </DropdownMenuSubTrigger>
              <DropdownMenuSubContent className="w-72">
                {listed.length === 0 && (
                  <p className="px-2 py-1.5 text-xs text-muted-foreground">
                    {t("remoteProject.machine.noProjects")}
                  </p>
                )}
                {listed.map((project) => (
                  <DropdownMenuItem
                    key={project.id}
                    aria-description={project.path}
                    onClick={() => open(project.id)}
                  >
                    <IconFolder />
                    {/* On the item itself the tooltip would get in the way of the menu. */}
                    <Tooltip>
                      <TooltipTrigger
                        render={<span className="min-w-0 flex-1 truncate" />}
                      >
                        {project.name}
                      </TooltipTrigger>
                      <TooltipContent
                        side="right"
                        sideOffset={12}
                        className="block max-w-80 text-left"
                      >
                        <span className="block break-words">
                          {project.name}
                        </span>
                        <span className="block break-all text-muted-foreground">
                          {project.path}
                        </span>
                      </TooltipContent>
                    </Tooltip>
                    {project.id === projectId && <IconCheck />}
                  </DropdownMenuItem>
                ))}
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  onClick={() =>
                    setDialog({
                      kind: "remoteProject",
                      from: "directory",
                      connectionId: connection.id,
                    })
                  }
                >
                  <IconPlus />
                  {t("remoteProject.machine.otherDirectory")}
                </DropdownMenuItem>
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          );
        })}
        <DropdownMenuSeparator />
        <DropdownMenuItem
          onClick={() =>
            setDialog({ kind: "remoteProject", from: "addServer" })
          }
        >
          <IconPlus />
          {t("remoteProject.chooseServer.add")}
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => openSettingsAt("ssh")}>
          <IconSettings />
          {t("remoteProject.chooseServer.manage")}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
