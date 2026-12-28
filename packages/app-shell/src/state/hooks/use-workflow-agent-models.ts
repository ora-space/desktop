import { useAgentRuntimeStatus } from "./use-agent-runtime-status";
import { useMemo, useRef, useEffect } from "react";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import type { WorkflowAgentModel } from "@ora/workflow-mock";
import { useContractsClient } from "../../contracts-client-context";
import type { AgentEntry } from "./use-agent-catalog";
import { useAvailableAgents } from "./use-available-agents";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import { agentRuntimeKeys, reusableChatDiscovery } from "../data/agent-runtime";
import { useProjects } from "./use-projects";
import { useTasks } from "./use-tasks";
import { useWorkspaces } from "./use-workspaces";

/** Per-agent discovery state so the inspector can show a spinner or retry per row. */
export interface WorkflowAgentCliStatus {
  isFetching?: boolean;
  isRefetchError?: boolean;
  defaultId?: string;
  isLoading: boolean;
  isError: boolean;
}

/** Discovered agent × model pairs for workflow node configuration. */
export interface WorkflowAgentModelsCatalog {
  missingWorkspace?: boolean;
  /** The agents this installation can offer, in the order the picker lists them. */
  previewBlocked?: boolean;
  defaultIds?: ReadonlyMap<string, string>;
  agents: AgentEntry[];
  agentModels: WorkflowAgentModel[];
  /** Models grouped by agent, mirroring the two-section picker in chat. */
  modelsByCli: ReadonlyMap<string, WorkflowAgentModel[]>;
  /** Loading/error state for every offered agent, keyed by its identity. */
  cliStatus: Readonly<Record<string, WorkflowAgentCliStatus>>;
  isLoading: boolean;
  isError: boolean;
  refetch: () => void;
}

/**
 * Discovers real models through each agent plugin
 * and flattens them into the workflow inspector's single picker list.
 *
 * Discovery requires a cwd-bearing workspace. Preference order matches chat surfaces,
 * then falls back to the first listed project so Settings can still discover
 * models when no workspace selection is active.
 */
export function useWorkflowAgentModels(): WorkflowAgentModelsCatalog {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const agents = useAvailableAgents();
  const runtime = useAgentRuntimeStatus();
  const selection = useWorkspaceSelectionStore((state) => state.selection);
  const projectsQuery = useProjects();
  const tasksQuery = useTasks();
  const workspacesQuery = useWorkspaces();
  const workspaceId = discoveryWorkspaceId(
    selection,
    projectsQuery.data?.[0]?.id ?? null,
    tasksQuery.data ?? [],
    workspacesQuery.data ?? [],
  );
  const projectsPending =
    projectsQuery.isPending &&
    selection.projectId === null &&
    selection.taskId === null;

  // A supervisor retries a missing CLI in the background. Keep its picker row
  // visible during startup, but wait for Ready before asking for models.
  const ready = useMemo(
    () =>
      new Set(
        runtime.data
          ?.filter((s) => s.status === "ready")
          .map((s) => s.agentRef),
      ),
    [runtime.data],
  );
  // A new connection may expose a different catalog even inside staleTime.
  const previousReady = useRef(ready);
  useEffect(() => {
    for (const agent of previousReady.current) {
      if (ready.has(agent)) continue;
      const filters = {
        queryKey: agentRuntimeKeys.agentDiscoveryForAgent(agent),
      };
      void queryClient.cancelQueries(filters);
      void queryClient.invalidateQueries({ ...filters, refetchType: "none" });
    }
    previousReady.current = ready;
  }, [queryClient, ready]);

  const modelQueries = useQueries({
    queries: agents.map((agent) => ({
      queryKey: agentRuntimeKeys.agentDiscovery(
        agent.agentRef,
        workspaceId,
        "models",
      ),
      enabled: workspaceId !== null && ready.has(agent.agentRef),
      // A discovery made for a chat answers this too, so opening the editor right after one does
      // not start the agent again. The reverse never holds.
      initialData: () =>
        reusableChatDiscovery(queryClient, agent.agentRef, workspaceId)?.data,
      initialDataUpdatedAt: () =>
        reusableChatDiscovery(queryClient, agent.agentRef, workspaceId)
          ?.dataUpdatedAt,
      queryFn: () =>
        client.agentRuntime.discover({
          workspaceId: workspaceId!,
          agentRef: agent.agentRef,
          includeCommands: false,
        }),
      retry: false,
    })),
  });

  const agentModels = useMemo(() => {
    // Derive from the same offered-agent list the chat picker renders, so an agent
    // installed while Ora runs is discovered here too without a second list to sync.
    const models: WorkflowAgentModel[] = [];
    for (const [index, agent] of agents.entries()) {
      if (!ready.has(agent.agentRef)) continue;
      const discovered = modelQueries[index]?.data?.models ?? [];
      for (const model of discovered) {
        models.push({
          agentCli: agent.agentRef,
          modelId: model.id,
          label: `${agent.label} · ${model.displayName}`,
        });
      }
    }
    return models;
  }, [agents, modelQueries, ready]);

  const modelsByCli = useMemo(() => {
    const byCli = new Map<string, WorkflowAgentModel[]>();
    for (const model of agentModels) {
      const existing = byCli.get(model.agentCli);
      if (existing === undefined) {
        byCli.set(model.agentCli, [model]);
      } else {
        existing.push(model);
      }
    }
    return byCli;
  }, [agentModels]);

  const cliStatus = useMemo(
    () =>
      Object.fromEntries(
        agents.map((agent, index) => {
          const query = modelQueries[index];
          return [
            agent.agentRef,
            {
              isLoading:
                !runtime.isError &&
                workspaceId !== null &&
                (!ready.has(agent.agentRef) || query?.isPending === true),
              isFetching: query?.isFetching === true,
              defaultId: query?.data?.models.find(
                (m) => m.default && m.id.trim(),
              )?.id,
              isRefetchError: query?.isRefetchError === true,
              isError: runtime.isError || query?.isLoadingError === true,
            },
          ];
        }),
      ),
    [agents, modelQueries, workspaceId, ready, runtime.isError],
  );

  const isLoading =
    projectsPending ||
    (selection.taskId !== null && tasksQuery.isPending) ||
    (selection.taskId === null &&
      selection.projectId !== null &&
      workspacesQuery.isPending) ||
    (workspaceId !== null && modelQueries.some((query) => query.isLoading));
  const isError =
    workspaceId !== null &&
    !isLoading &&
    (runtime.isError || modelQueries.every((query) => query.isError)) &&
    agentModels.length === 0;

  const defaultIds = new Map<string, string>();
  for (const agent of agents) {
    const id = cliStatus[agent.agentRef]?.defaultId;
    if (id) defaultIds.set(agent.agentRef, id);
  }
  return {
    missingWorkspace:
      workspaceId === null &&
      !isLoading &&
      !(selection.taskId !== null
        ? tasksQuery.isError
        : workspacesQuery.isError ||
          (selection.projectId === null && projectsQuery.isError)),
    previewBlocked:
      workspaceId === null ||
      !runtime.data ||
      runtime.isError ||
      runtime.data.some(
        (entry) =>
          entry.agentRef === "official/ora-space.codeagent" &&
          (entry.status === "unavailable" || entry.status === "failing"),
      ),
    defaultIds,
    agents,
    agentModels,
    modelsByCli,
    cliStatus,
    isLoading,
    isError,
    refetch: () => {
      void projectsQuery.refetch();
      void tasksQuery.refetch();
      void workspacesQuery.refetch();
      if (runtime.isError) {
        void runtime.refetch();
        return;
      }
      if (workspaceId === null) return;
      for (const [index, agent] of agents.entries()) {
        if (ready.has(agent.agentRef)) void modelQueries[index]?.refetch();
      }
    },
  };
}

/** Picks the cwd target used to discover models for the workflow editor. */
function discoveryWorkspaceId(
  selection: { projectId: string | null; taskId: string | null },
  fallbackProjectId: string | null,
  tasks: readonly { id: string; workspaceId: string }[],
  workspaces: readonly {
    id: string;
    projectId: string;
    kind: "main" | "isolated";
  }[],
): string | null {
  if (selection.taskId !== null) {
    const task = tasks.find((candidate) => candidate.id === selection.taskId);
    return task === undefined ? null : task.workspaceId;
  }
  if (selection.projectId !== null) {
    const workspace = workspaces.find(
      (candidate) =>
        candidate.projectId === selection.projectId &&
        candidate.kind === "main",
    );
    return workspace === undefined ? null : workspace.id;
  }
  if (fallbackProjectId !== null) {
    const workspace = workspaces.find(
      (candidate) =>
        candidate.projectId === fallbackProjectId && candidate.kind === "main",
    );
    return workspace === undefined ? null : workspace.id;
  }
  return null;
}
