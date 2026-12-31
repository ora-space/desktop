import { useSettingsStore } from "../stores/settings-store";
import {
  workflowSessionExecutions,
  type WorkflowSessionExecution,
} from "./workflow-session-executions";
import {
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
  type QueryClient,
} from "@tanstack/react-query";
import {
  computeInactiveNodes,
  isTerminalRunStatus,
  parseWorkflowGraph,
  projectNodeStatus,
  projectRunStatus,
  toListRunStatus,
  type GraphWorkflowNodeState,
  type GraphWorkflowNodeStatus,
  type GraphWorkflowRun,
  type WorkflowDefinition,
  type WorkflowNodeConversationItem,
  type WorkflowNodeAgentSignal,
  type WorkflowNodeCompletion,
  type WorkflowNodeCompletionBlocker,
  type WorkflowNodeCompletionConfirmation,
  type WorkflowNodeDeliverableChecklist,
  type WorkflowNodeDeliverableChecklistChange,
  type WorkflowNodeDeliverableChecklistConfirmation,
  type WorkflowNodeDeliverableChecklistDeclaration,
  type WorkflowNodeDeliverableChecklistDiff,
  type WorkflowNodeDeliverableChecklistItem,
  type WorkflowNodeDeliverableChecklistObservation,
  type WorkflowNodeErrorDetail,
  type WorkflowNodeAiDiagnosis,
  type WorkflowNodeFileChange,
  type WorkflowNodeHandoff,
  type WorkflowNodeParkKind,
  type WorkflowNodeRetryWait,
  type WorkflowNodeStopCause,
  type WorkflowNodeTurnOrigin,
} from "@ora/workflow-runtime";
import { useContractsClient } from "../../contracts-client-context";
import { useWorkspaceSelectionStore } from "../stores/workspace-selection-store";
import {
  attemptHistoryKey,
  groupFailedAttempts,
  isRetryAbandoned,
  parseAutoRetry,
  parseRetryWait,
  projectFailedAttempts,
  recordedAttemptNumber,
  type PersistedFailedAttempt,
} from "./workflow-run-retry";
import type {
  ContractsClient,
  WorkflowRunCancelTeardown,
  GetWorkflowAssetImpactRequest,
  ConfirmWorkflowRunScriptsRequest,
  PreviewWorkflowRunScriptConfirmationRequest,
  ResumeWorkflowRunRequest,
  WorkflowRunSummary,
} from "@ora/contracts";
import { activeLocale } from "../../i18n/i18n-instance";

/** Persisted runs deliberately do not share the mock runtime detail tuple. */
export const workflowRunKeys = {
  byProject: (projectId: string) =>
    ["workflowRun", "byProject", projectId] as const,
  detail: (runId: string) => ["workflowRun", "detail", runId] as const,
  all: ["workflowRun"] as const,
  projectLists: ["workflowRun", "byProject"] as const,
  workflowLists: ["workflowRun", "byWorkflow"] as const,
  assetImpact: ["workflowRun", "assetImpact"] as const,
};

/** Reads active dependency warnings afresh whenever a removal confirmation opens. */
export function useWorkflowAssetImpact(
  request: GetWorkflowAssetImpactRequest,
  enabled: boolean,
) {
  const client = useContractsClient();
  return useQuery({
    queryKey: [...workflowRunKeys.assetImpact, request],
    queryFn: ({ signal }) =>
      client.workflowRun.assetImpact(request, { signal }),
    enabled,
    networkMode: "always",
    staleTime: 0,
    refetchOnMount: "always",
    refetchInterval: 5000,
    retry: false,
  });
}

/** Refreshes cached run lists and detail after a workflow is archived. */
export function invalidateWorkflowRunArchives(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: workflowRunKeys.all });
}

/** Refreshes the open Theater view and every project sidebar list after a run mutates. */
function invalidateRunViews(queryClient: QueryClient, runId: string) {
  void queryClient.invalidateQueries({
    queryKey: workflowRunKeys.detail(runId),
  });
  void queryClient.invalidateQueries({
    queryKey: workflowRunKeys.projectLists,
  });
}

/** True while any run in the list is still pending, executing, or waiting on HITL. */
function hasActiveRun(runs: WorkflowRunSummary[] | undefined): boolean {
  return (
    runs?.some(
      (run) =>
        run.status === "pending" ||
        run.status === "running" ||
        run.status === "awaitingInput",
    ) ?? false
  );
}

/** Invalidates one run's detail and the run lists after a backend state transition.
 *
 * The backend publishes `workflow_run_invalidated` after every committed run or node-run
 * transition; the event carries no state, so the only correct reaction is to re-query the
 * authoritative run detail and lists. A dropped event leaves a stale view until the next
 * event or the polling fallback converges it.
 */
export function invalidateWorkflowRun(queryClient: QueryClient, runId: string) {
  void queryClient.invalidateQueries({ queryKey: workflowRunKeys.assetImpact });
  void queryClient.invalidateQueries({
    queryKey: workflowRunKeys.detail(runId),
  });
  void queryClient.invalidateQueries({
    queryKey: workflowRunKeys.projectLists,
  });
  void queryClient.invalidateQueries({
    queryKey: workflowRunKeys.workflowLists,
  });
}

/** Run invalidations refresh history alongside detail; stopping receipts also recover missed events. */
export function useWorkflowDebugHistory(runId: string) {
  const client = useContractsClient();
  return useQuery({
    queryKey: [...workflowRunKeys.detail(runId), "debugHistory"],
    queryFn: async ({ signal }) =>
      (await client.workflowRun.debugHistory({ runId }, { signal })).entries,
    refetchInterval: (query) =>
      query.state.data?.some((entry) => entry.operation.state === "stopping")
        ? 4000
        : false,
    refetchOnMount: "always",
  });
}

export function useWorkflowDebugAttempt(runId: string, nodeRunId: string) {
  const client = useContractsClient();
  return useQuery({
    queryKey: [...workflowRunKeys.detail(runId), "debugAttempt", nodeRunId],
    queryFn: ({ signal }) =>
      client.workflowRun.debugAttempt({ runId, nodeRunId }, { signal }),
  });
}

/** Lists the persisted workflow runs of one project. */
export function useWorkflowRunsByProject(
  projectId: string | null | undefined,
  options?: { enabled?: boolean },
) {
  const client = useContractsClient();
  const enabled =
    projectId != null && projectId !== "" && (options?.enabled ?? true);
  return useQuery({
    queryKey: workflowRunKeys.byProject(projectId ?? ""),
    queryFn: async () =>
      (await client.workflowRun.list({ projectId: projectId! })).runs,
    enabled,
    // Completion is backend-driven with no frontend event, so poll while any run is active.
    refetchInterval: (query) =>
      enabled && hasActiveRun(query.state.data) ? 4000 : false,
  });
}

/**
 * Lists persisted runs for many projects so sidebar search can match run titles
 * before those project rows expand and mount their own list queries.
 */
export function useWorkflowRunListsByProjects(projectIds: readonly string[]) {
  const client = useContractsClient();
  return useQueries({
    queries: projectIds.map((projectId) => ({
      queryKey: workflowRunKeys.byProject(projectId),
      queryFn: async () => (await client.workflowRun.list({ projectId })).runs,
      enabled: projectId.length > 0,
      refetchInterval: (query: {
        state: { data: WorkflowRunSummary[] | undefined };
      }) => (hasActiveRun(query.state.data) ? 4000 : false),
    })),
  });
}

/** Creates one pending WorkflowRun directly against the selected Workspace. */
export function useCreateWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: {
      workspaceId: string;
      workflowId: string;
      name: string;
      projectId?: string;
      snapshotId?: string;
      allowAgentSwitch?: boolean;
      injectLastFailure?: boolean;
    }) =>
      client.workflowRun.create({
        ...(input.allowAgentSwitch === false
          ? { allowAgentSwitch: false }
          : {}),
        preferredAgent:
          useSettingsStore.getState().settings.agentCli ?? undefined,
        workspaceId: input.workspaceId,
        workflowId: input.workflowId,
        name: input.name,
        locale: activeLocale(),
        ...(input.snapshotId !== undefined
          ? { snapshotId: input.snapshotId }
          : {}),
        ...(input.injectLastFailure !== undefined
          ? { injectLastFailure: input.injectLastFailure }
          : {}),
      }),
    onSuccess: (_result, variables) => {
      if (variables.projectId !== undefined) {
        void queryClient.invalidateQueries({
          queryKey: workflowRunKeys.byProject(variables.projectId),
        });
      }
    },
  });
}

/**
 * Soft-deletes one non-active workflow run and refreshes its project's run list.
 *
 * If the deleted run is the one open in the workspace, its selection must be
 * retired too: `WorkspaceView` renders the run view for any non-null
 * `workflowRunId`, and without a clear the graph would linger over the project
 * after the sidebar row is gone. Mirrors the mock-engine delete, which clears
 * the same selection leg.
 */
export function useDeleteWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string; projectId?: string }) =>
      client.workflowRun.delete({ runId: input.runId }),
    onSuccess: (_result, variables) => {
      if (variables.projectId != null) {
        void queryClient.invalidateQueries({
          queryKey: workflowRunKeys.byProject(variables.projectId),
        });
      }
      // The run no longer exists; drop its detail cache so nothing can resurrect
      // a stale graph after the selection clear unmounts the run workspace.
      queryClient.removeQueries({
        queryKey: workflowRunKeys.detail(variables.runId),
      });
      const selection = useWorkspaceSelectionStore.getState().selection;
      if (selection.workflowRunId === variables.runId) {
        useWorkspaceSelectionStore
          .getState()
          .clearWorkflowRunSelection(selection.projectId ?? "");
      }
    },
  });
}

/** Starts one pending workflow run through the execution engine. */
export function useStartWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string }) => client.workflowRun.start(input),
    onSuccess: (_result, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
  });
}

/** Cancels one running workflow run through the execution engine. */
export function useCancelWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string }) => client.workflowRun.cancel(input),
    onSuccess: (_result, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
  });
}

/** Restarts one finished workflow run through the execution engine. */
export function useRestartWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string }) => client.workflowRun.restart(input),
    onSuccess: (_result, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
  });
}

/** Previews rollback options for a failed run. Runs git, so this is a mutation opened on demand. */
export function usePreviewWorkflowRunResume() {
  const client = useContractsClient();
  return useMutation({
    mutationFn: (input: { runId: string }) =>
      client.workflowRun.previewResume(input),
  });
}

/** Previews script nodes in a non-local workflow run that require explicit user confirmation. */
export function usePreviewWorkflowRunScriptConfirmation() {
  const client = useContractsClient();
  return useMutation({
    mutationFn: (input: PreviewWorkflowRunScriptConfirmationRequest) =>
      client.workflowRun.previewScriptConfirmation(input),
  });
}

/** Persists explicit user confirmations bound to the reviewed script fingerprints of a run. */
export function useConfirmWorkflowRunScripts() {
  const client = useContractsClient();
  return useMutation({
    mutationFn: (input: ConfirmWorkflowRunScriptsRequest) =>
      client.workflowRun.confirmScripts(input),
  });
}

/** Resumes one failed or cancelled workflow run from its failed nodes, keeping succeeded work. */
export function useResumeWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: ResumeWorkflowRunRequest) =>
      client.workflowRun.resumeFromFailure(input),
    onSuccess: (_result, variables) => {
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail(variables.runId),
      });
    },
  });
}

/** Asks the node's own agent to guess why a failed agent node failed. */
export function useDiagnoseWorkflowNodeFailure() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string; nodeId: string }) =>
      client.workflowRun.diagnoseNodeFailure(input),
    onSuccess: (_result, variables) => {
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail(variables.runId),
      });
    },
  });
}

/** Sets the kickoff input of a pending run, used as the start node's input on start. */
export function useUpdateWorkflowRunInput() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: {
      runId: string;
      input: string;
      variables?: Record<string, unknown>;
    }) =>
      client.workflowRun.updateInput({
        runId: input.runId,
        input: input.input,
        ...(input.variables === undefined
          ? {}
          : { variables: input.variables }),
      }),
    onSuccess: (_result, variables) => {
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail(variables.runId),
      });
    },
  });
}

/** Restarts only the blocked attempt selected by the user. */
export function useRetryBlockedWorkflowNode() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: {
      runId: string;
      nodeRunId: string;
      additionalPrompt?: string;
    }) => client.workflowRun.retryBlockedNode(request),
    onSettled: (_result, _error, request) => {
      invalidateRunViews(queryClient, request.runId);
    },
  });
}

/** Completes one awaiting interactive node so the workflow advances. */
export function useCompleteWorkflowNode() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: {
      runId: string;
      nodeId: string;
      nodeRunId: string;
      force?: boolean;
      /**
       * Explicitly accepts the workflow's opening turn. `confirmInitialTurn` only lifts
       * `turn_unconfirmed`; it is a normal completion and must never be combined with `force`.
       */
      confirmInitialTurn?: boolean;
      /** Confirms the accepted agent signal the user saw; a stale id is rejected. */
      confirmAgentCompletion?: { signalId: string };
    }) =>
      client.workflowRun.completeNode({
        runId: input.runId,
        nodeId: input.nodeId,
        nodeRunId: input.nodeRunId,
        force: input.force ?? false,
        ...(input.confirmInitialTurn === undefined
          ? {}
          : { confirmInitialTurn: input.confirmInitialTurn }),
        ...(input.confirmAgentCompletion === undefined
          ? {}
          : { confirmAgentCompletion: input.confirmAgentCompletion }),
      }),
    onSuccess: (_result, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
    // Turn/digest conflicts mean the preview is stale: refresh the run the same way a
    // successful mutation does so the next attempt reads the committed turn state.
    onError: (_error, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
  });
}

/** Confirms the runtime deliverable checklist revision a human is looking at. */
export function useConfirmWorkflowNodeChecklist() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: {
      runId: string;
      nodeId: string;
      nodeRunId: string;
      /** Current checklist revision the user saw; a stale revision is rejected. */
      revision: number;
      /** Canonical digest of the current revision; bound together with `revision`. */
      digest: string;
    }) =>
      client.workflowRun.confirmChecklist({
        runId: input.runId,
        nodeId: input.nodeId,
        nodeRunId: input.nodeRunId,
        revision: input.revision,
        digest: input.digest,
      }),
    // A confirmation only rewrites `payload.deliverableChecklist.confirmation`, so the run
    // projection must be re-read; a rejected confirmation (changed revision, corrupt checklist)
    // also refreshes so the card stops showing the revision that no longer exists.
    onSuccess: (_result, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
    onError: (_error, variables) => {
      invalidateRunViews(queryClient, variables.runId);
    },
  });
}

/** Renames one persisted workflow run in its Workspace-owned display name field. */
export function useRenameWorkflowRun() {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { runId: string; name: string; projectId?: string }) =>
      client.workflowRun.rename({
        runId: input.runId,
        name: input.name,
      }),
    onSuccess: (result, variables) => {
      if (variables.projectId) {
        queryClient.setQueryData<WorkflowRunSummary[]>(
          workflowRunKeys.byProject(variables.projectId),
          (current) =>
            current?.map((run) =>
              run.id === variables.runId
                ? { ...run, name: variables.name }
                : run,
            ),
        );
      }
      queryClient.setQueryData<RealWorkflowRunDetail>(
        workflowRunKeys.detail(variables.runId),
        (current) =>
          current === undefined
            ? current
            : {
                ...current,
                run: {
                  ...current.run,
                  name: result.run.name,
                },
              },
      );
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.detail(variables.runId),
      });
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.projectLists,
      });
      void queryClient.invalidateQueries({
        queryKey: workflowRunKeys.workflowLists,
      });
    },
  });
}

/**
 * Fetches one run detail in the shape cached under `workflowRunKeys.detail`.
 *
 * Every reader of that cache entry goes through this function, so the Theater and the
 * reminder text never store different shapes under the same key.
 */
export async function fetchRealWorkflowRunDetail(
  client: ContractsClient,
  queryClient: QueryClient,
  runId: string,
): Promise<RealWorkflowRunDetail> {
  const detail = await client.workflowRun.get({ runId });
  const { snapshot } = await client.workflow.getSnapshot({
    snapshotId: detail.run.snapshotId,
  });
  const run = buildDisplayRun(detail, snapshot.graph);
  // Theater polls faster than the sidebar list and is the source of truth for
  // HITL (`awaiting_input`). Copy that status onto the list cache so the tree
  // dot cannot stay on a stale `running` / `succeeded` colour.
  queryClient.setQueryData<WorkflowRunSummary[]>(
    workflowRunKeys.byProject(detail.projectId),
    (current) =>
      current?.map((item) =>
        item.id === run.id
          ? {
              ...item,
              status: toListRunStatus(run.status),
              workflowDeleted: detail.workflowDeleted,
            }
          : item,
      ),
  );
  return {
    run,
    workflowDeleted: detail.workflowDeleted,
    cancelTeardown: detail.cancelTeardown,
    sessionExecutions: workflowSessionExecutions(detail),
    snapshotGraph: snapshot.graph,
    workspaceId: detail.workspaceId,
    projectId: detail.projectId,
  };
}

/**
 * Loads one persisted workflow run and projects it into the frontend display model.
 *
 * The backend run is lean (no name, graph, or node state), so the adapter composes the run
 * detail with its frozen snapshot graph and node-runs to satisfy the Theater/Overview canvas.
 * The run keeps its direct Workspace identity; no Task projection is involved.
 */
export function useRealWorkflowRun(runId: string | null | undefined) {
  const client = useContractsClient();
  const queryClient = useQueryClient();
  return useQuery({
    queryKey: workflowRunKeys.detail(runId ?? ""),
    queryFn: () => fetchRealWorkflowRunDetail(client, queryClient, runId!),
    enabled: runId != null && runId !== "",
    // Terminal runs with a cancel fence still need live stop evidence until it settles.
    refetchInterval: (query) =>
      isTerminalRunStatus(query.state.data?.run?.status ?? "pending") &&
      query.state.data?.cancelTeardown === undefined
        ? false
        : 1500,
  });
}

/** Persisted run detail plus its direct Workspace identity. */
export type RealWorkflowRunDetail = {
  workflowDeleted: boolean;
  cancelTeardown?: WorkflowRunCancelTeardown;
  run: GraphWorkflowRun;
  sessionExecutions?: WorkflowSessionExecution[];
  /** Execution analysis must inspect the frozen source, never the repaired render projection. */
  snapshotGraph: string;
  workspaceId: string;
  projectId: string;
};

/** Resolves a `[nodeId, varName, ...nested]` variable selector against the root variable map. */
function resolveVariableSelector(
  variableValues: ReadonlyMap<string, unknown>,
  selector: readonly string[] | undefined,
): unknown {
  if (selector === undefined || selector.length < 2) {
    return undefined;
  }
  let current = variableValues.get(`${selector[0]}.${selector[1]}`);
  for (const segment of selector.slice(2)) {
    if (
      current === null ||
      typeof current !== "object" ||
      Array.isArray(current) ||
      !Object.prototype.hasOwnProperty.call(current, segment)
    ) {
      return undefined;
    }
    current = (current as Record<string, unknown>)[segment];
  }
  return current;
}

/** Projects a persisted run detail onto the Theater/Overview display model. */
export function buildDisplayRun(
  detail: {
    rootScopeId?: string;
    run: {
      id: string;
      workflowId: string;
      status: string;
      state: string | null;
      input: string | null;
      output?: string | null;
      snapshotId?: string;
      startedAt: bigint | null;
      finishedAt: bigint | null;
      createdAt: bigint;
      updatedAt: bigint;
    };
    name: string;
    projectId: string;
    variables: Array<{ selector: string[]; value?: unknown }>;
    conditionDecisions: Record<string, string>;
    scopes?: Array<{
      conditionDecisions?: Record<string, string>;
      id: string;
      parentLoopNodeRunId: string;
      roundIndex: number;
      status: "pending" | "running" | "succeeded" | "failed" | "cancelled";
      createdAt: bigint;
      updatedAt: bigint;
    }>;
    nodes: Array<{
      id?: string;
      scopeId?: string;
      nodeId: string;
      status: string;
      startedAt: bigint | null;
      finishedAt: bigint | null;
      error: string | null;
      output: string | null;
      payload: string | null;
      sessionId?: string | null;
      /** Composite-region round; null for outer rows. */
      iteration?: number | null;
    }>;
    /** Effective foreach input totals keyed by container node id; absent on older hosts. */
    iterationTotalItems?: Record<string, number>;
    iterationConditionDecisions?: Record<string, string>;
    /** Earlier failed attempts, oldest first; absent from backends that predate the field. */
    failedAttempts?: PersistedFailedAttempt[];
  },
  graph: string,
): GraphWorkflowRun {
  const envelope = parseWorkflowGraph(graph);
  const loopScopeIds = new Set((detail.scopes ?? []).map((scope) => scope.id));
  const attemptGroups = groupFailedAttempts(
    detail.failedAttempts ?? [],
    loopScopeIds,
  );
  const currentNodes = parseCurrentNodes(detail.run.state);
  // The start node's input is the run's kickoff input. Editing it on a pending run stores
  // the value on the run, not on the frozen snapshot, so overlay the committed run input on the
  // start node (falling back to the snapshot input until an input has been saved).
  const kickoffInput = detail.run.input;
  const variableValues = new Map(
    detail.variables.map((variable) => [
      variable.selector.join("."),
      variable.value,
    ]),
  );
  const nodesWithRunInput =
    kickoffInput != null
      ? envelope.nodes.map((node) =>
          node.data.kind === "start"
            ? { ...node, data: { ...node.data, input: kickoffInput } }
            : node,
        )
      : envelope.nodes;
  const nodes = nodesWithRunInput.map((node) =>
    node.data.kind === "start"
      ? {
          ...node,
          data: {
            ...node.data,
            inputVariables: (node.data.inputVariables ?? []).map((variable) => {
              const selector = `${node.id}.${variable.name}`;
              return variableValues.has(selector)
                ? { ...variable, value: variableValues.get(selector) }
                : { ...variable, value: undefined };
            }),
          },
        }
      : node,
  );
  const definitionSnapshot: WorkflowDefinition = {
    stageLayout: envelope.stageLayout,
    id: detail.run.workflowId,
    name: detail.name,
    description: envelope.description ?? "",
    updatedAt: toIso(detail.run.updatedAt),
    viewport: envelope.viewport,
    nodes,
    edges: envelope.edges,
  };
  const rootNodeIds = new Set(
    definitionSnapshot.nodes
      .filter((node) => node.data.containerId === undefined)
      .map((node) => node.id),
  );
  // Region nodes hold one row per iteration round; outer nodes hold at most one row. Group
  // rows by node id in (iteration, createdAt) order so each region node exposes its rounds
  // while outer nodes keep their single row (ADR "iteration composite runtime" D7).
  const rowsByNodeId = new Map<string, typeof detail.nodes>();
  for (const nodeRun of detail.nodes.filter((row) =>
    rootNodeIds.has(row.nodeId),
  )) {
    const rows = rowsByNodeId.get(nodeRun.nodeId) ?? [];
    rows.push(nodeRun);
    rowsByNodeId.set(nodeRun.nodeId, rows);
  }
  for (const rows of rowsByNodeId.values()) {
    rows.sort((left, right) => {
      const leftRound = left.iteration ?? -1;
      const rightRound = right.iteration ?? -1;
      if (leftRound !== rightRound) {
        return leftRound - rightRound;
      }
      return Number(left.startedAt ?? 0n) - Number(right.startedAt ?? 0n);
    });
  }

  const nodeStates: Record<string, GraphWorkflowNodeState> = {};
  const roundStates: Record<string, GraphWorkflowNodeState[]> = {};
  for (const node of definitionSnapshot.nodes) {
    const rows = rowsByNodeId.get(node.id) ?? [];
    if (rows.length === 0) {
      nodeStates[node.id] = { status: "idle" };
      continue;
    }
    const states = rows.map((row) => {
      // Foreach members share the root scope even across a full container resume.
      // Its current physical owner bounds historical fallback matching.
      const ownerRows =
        row.iteration != null && node.parentId !== undefined
          ? (rowsByNodeId.get(node.parentId) ?? []).filter(
              (owner) =>
                owner.iteration == null && owner.scopeId === row.scopeId,
            )
          : [];
      const owner = ownerRows.length === 1 ? ownerRows[0] : undefined;
      const projected = projectPersistedNodeState(
        node.data.kind,
        row,
        detail.run.id,
        {
          attempts:
            attemptGroups.get(
              attemptHistoryKey(row.nodeId, row.iteration, null),
            ) ?? [],
          ...(row.iteration != null && {
            iterationOwner: {
              startedAt: owner?.startedAt ?? null,
              finishedAt: owner?.finishedAt ?? null,
            },
          }),
        },
      );
      const decisions = detail.iterationConditionDecisions;
      if (
        node.data.kind === "condition" &&
        row.iteration != null &&
        row.id &&
        projected.status === "succeeded" &&
        decisions &&
        Object.hasOwn(decisions, row.id)
      ) {
        return { ...projected, selectedBranchId: decisions[row.id] };
      }
      return projected;
    });
    if (states.length > 1 || states[0]?.iteration != null) {
      roundStates[node.id] = states;
    }
    // The node-level state is the latest round's state for region nodes.
    nodeStates[node.id] = states[states.length - 1] ?? { status: "idle" };
    if (node.data.kind === "iteration") {
      // The backend resolves each live container attempt's total from its effective revised
      // graph; fall back to the frozen snapshot selector only for older hosts that omit
      // iterationTotalItems entirely. When a newer host returns the map without this container,
      // leave totalItems unset so the view falls back to the started count instead of the stale
      // frozen snapshot array.
      const effectiveTotalItems = detail.iterationTotalItems?.[node.id];
      if (
        typeof effectiveTotalItems === "number" &&
        Number.isSafeInteger(effectiveTotalItems) &&
        effectiveTotalItems >= 0
      ) {
        nodeStates[node.id].totalItems = effectiveTotalItems;
      } else if (detail.iterationTotalItems === undefined) {
        const source = resolveVariableSelector(
          variableValues,
          node.data.iterationConfig?.iteratorSelector,
        );
        if (Array.isArray(source)) {
          nodeStates[node.id].totalItems = source.length;
        }
      }
      if (nodeStates[node.id].status === "running") {
        const index = variableValues.get(`${node.id}.index`);
        if (
          typeof index === "number" &&
          Number.isSafeInteger(index) &&
          index >= 0
        )
          nodeStates[node.id].boundItemIndex = index;
      }
    }
  }
  // A node behind a lost condition branch has no node-run and never will; mark it inactive so the
  // overview distinguishes it from a node still waiting on the active path.
  const conditionDecisions = detail.conditionDecisions;
  for (const [id, decision] of Object.entries(conditionDecisions)) {
    if (Object.hasOwn(nodeStates, id))
      nodeStates[id] = { ...nodeStates[id], selectedBranchId: decision };
  }
  const nodeStatuses: Record<string, GraphWorkflowNodeStatus> = {};
  for (const [nodeId, state] of Object.entries(nodeStates)) {
    nodeStatuses[nodeId] = state.status;
  }
  for (const nodeId of computeInactiveNodes(
    definitionSnapshot,
    nodeStatuses,
    conditionDecisions,
  )) {
    nodeStates[nodeId] = { ...nodeStates[nodeId], status: "inactive" };
  }
  return {
    id: detail.run.id,
    ...(detail.rootScopeId && { rootScopeId: detail.rootScopeId }),
    projectId: detail.projectId,
    definitionId: detail.run.workflowId,
    definitionSnapshot,
    name: detail.name,
    status: projectRunStatus(
      detail.run.status as
        | "pending"
        | "running"
        | "succeeded"
        | "failed"
        | "cancelled"
        | "awaitingInput",
      currentNodes,
    ),
    kickoffInput: kickoffInput ?? undefined,
    finalOutput: detail.run.output ?? undefined,
    nodeStates,
    rounds: (detail.scopes ?? []).map((scope) => {
      const parentRun = detail.nodes.find(
        (node) => node.id === scope.parentLoopNodeRunId,
      );
      const scopedRuns = detail.nodes.filter(
        (node) => node.scopeId === scope.id,
      );
      return {
        id: scope.id,
        parentLoopNodeRunId: scope.parentLoopNodeRunId,
        parentLoopNodeId: parentRun?.nodeId ?? "",
        roundIndex: scope.roundIndex,
        status: scope.status,
        nodeStates: Object.fromEntries(
          scopedRuns.map((nodeRun) => {
            const definitionNode = definitionSnapshot.nodes.find(
              (node) => node.id === nodeRun.nodeId,
            );
            return [
              nodeRun.nodeId,
              {
                ...projectPersistedNodeState(
                  definitionNode?.data.kind,
                  nodeRun,
                  detail.run.id,
                  {
                    attempts:
                      attemptGroups.get(
                        attemptHistoryKey(
                          nodeRun.nodeId,
                          nodeRun.iteration,
                          scope.id,
                        ),
                      ) ?? [],
                    loopRoundIndex: scope.roundIndex,
                  },
                ),
                ...(definitionNode?.data.kind === "condition" &&
                scope.conditionDecisions?.[nodeRun.nodeId] !== undefined
                  ? {
                      selectedBranchId:
                        scope.conditionDecisions[nodeRun.nodeId],
                    }
                  : {}),
              },
            ];
          }),
        ),
        createdAt: toIso(scope.createdAt),
        updatedAt: toIso(scope.updatedAt),
      };
    }),
    ...(Object.keys(roundStates).length > 0 ? { roundStates } : {}),
    openHitls: [],
    createdAt: toIso(detail.run.createdAt),
    updatedAt: toIso(detail.run.updatedAt),
    ...(detail.run.finishedAt != null
      ? { finishedAt: toIso(detail.run.finishedAt) }
      : {}),
    ...(typeof detail.run.snapshotId === "string" &&
    detail.run.snapshotId !== ""
      ? { snapshotId: detail.run.snapshotId }
      : {}),
  };
}

type PersistedNodeRunProjection = Parameters<
  typeof buildDisplayRun
>[0]["nodes"][number];

/**
 * Projects a row's backend status. A waiting retry is a `running` row with no start time and a
 * `payload.retry_wait` marker; it has no session yet, so it gets its own display status.
 */
function projectPersistedNodeStatus(
  nodeRun: PersistedNodeRunProjection,
  retryWait: WorkflowNodeRetryWait | undefined,
  taskVerdict:
    NonNullable<GraphWorkflowNodeState["taskVerdict"]>["status"] | undefined,
): GraphWorkflowNodeStatus {
  if (
    nodeRun.status === "running" &&
    nodeRun.startedAt == null &&
    retryWait !== undefined
  ) {
    return "retry_waiting";
  }
  return projectNodeStatus({
    status: nodeRun.status as
      | "pending"
      | "running"
      | "succeeded"
      | "failed"
      | "cancelled"
      | "failedHandled",
    ...(taskVerdict === undefined ? {} : { taskVerdict }),
  });
}

/** Maps one execution instance without mixing it with another Loop round sharing the node id. */
function projectPersistedNodeState(
  nodeKind: string | undefined,
  nodeRun: PersistedNodeRunProjection,
  runId: string,
  history: {
    /** Earlier failed attempts of this row's node execution, oldest first. */
    attempts: PersistedFailedAttempt[];
    /** Loop round of a Loop body row, so each attempt can name its round. */
    loopRoundIndex?: number;
    /** Live foreach owner, when this row belongs to an iteration. */
    iterationOwner?: { startedAt: bigint | null; finishedAt: bigint | null };
  },
): GraphWorkflowNodeState {
  const payload =
    nodeRun.payload != null ? parseNodePayload(nodeRun.payload) : null;
  const completion = parseCompletion(payload?.completion, payload);
  const checklist = parseDeliverableChecklist(payload?.deliverableChecklist);
  const errorDetail = parseErrorDetail(payload?.error_detail);
  const aiDiagnosis = parseAiDiagnosis(payload?.ai_diagnosis);
  const handoff = parseHandoff(payload?.handoff);
  const parsedRetryWait = parseRetryWait(payload?.retry_wait);
  const interactiveVerdict =
    payload?.completion != null &&
    typeof payload.completion === "object" &&
    "taskVerdict" in payload.completion
      ? payload.completion.taskVerdict
      : undefined;
  const taskVerdict =
    nodeKind === "agent"
      ? interactiveVerdict !== undefined
        ? parseTaskVerdict(interactiveVerdict, undefined, true)
        : parseTaskVerdict(payload?.taskVerdict, payload?.blockedOutcome)
      : undefined;
  const status = projectPersistedNodeStatus(
    nodeRun,
    parsedRetryWait,
    taskVerdict?.status,
  );
  const retryWait = status === "retry_waiting" ? parsedRetryWait : undefined;
  const autoRetry = parseAutoRetry(payload?.auto_retry);
  const failedAttempts = projectFailedAttempts(
    history.attempts,
    {
      scopeId: nodeRun.scopeId,
      iterationOwner: history.iterationOwner,
      retryChain: payload?.retry_chain,
      autoRetry,
      attempt:
        retryWait?.attempt ?? recordedAttemptNumber(payload?.error_detail),
      started: nodeRun.startedAt != null,
    },
    history.loopRoundIndex,
  );
  const conversation =
    nodeKind === "agent" && nodeRun.output != null
      ? conversationFromNodeOutput(
          nodeRun.output,
          runId,
          nodeRun.nodeId,
          nodeRun.sessionId ?? undefined,
          nodeRun.startedAt != null ? Number(nodeRun.startedAt) : undefined,
        )
      : undefined;
  return {
    ...(nodeRun.id !== undefined ? { nodeRunId: nodeRun.id } : {}),
    ...(nodeRun.iteration != null ? { iteration: nodeRun.iteration } : {}),
    status,
    ...(taskVerdict === undefined ? {} : { taskVerdict }),
    ...(handoff === undefined ? {} : { handoff }),
    ...(nodeRun.sessionId != null && nodeRun.sessionId !== ""
      ? { sessionId: nodeRun.sessionId }
      : {}),
    ...(nodeRun.startedAt != null
      ? { startedAt: toIso(nodeRun.startedAt) }
      : {}),
    ...(nodeRun.finishedAt != null
      ? { finishedAt: toIso(nodeRun.finishedAt) }
      : {}),
    ...(nodeRun.error != null ? { errorMessage: nodeRun.error } : {}),
    ...(errorDetail != null ? { errorDetail } : {}),
    ...(payload?.executorRoute ? { executorRoute: payload.executorRoute } : {}),
    ...(payload?.effectiveExecutor
      ? { effectiveExecutor: payload.effectiveExecutor }
      : {}),
    ...(aiDiagnosis != null ? { aiDiagnosis } : {}),
    ...(retryWait !== undefined ? { retryWait } : {}),
    ...(autoRetry !== undefined ? { autoRetry } : {}),
    ...(isRetryAbandoned(nodeRun.status, nodeRun.error)
      ? { retryAbandoned: true }
      : {}),
    ...(failedAttempts.length > 0 ? { failedAttempts } : {}),
    ...(payload?.snapshot_id != null
      ? { snapshotId: payload.snapshot_id }
      : {}),
    ...(payload?.injected_failure_context != null
      ? { injectedFailureContext: payload.injected_failure_context }
      : {}),
    ...(payload?.stop_reason != null
      ? { stopReason: payload.stop_reason }
      : {}),
    ...(completion !== undefined ? { completion } : {}),
    ...(checklist !== undefined ? { checklist } : {}),
    ...(payload?.file_changes_status
      ? { fileChangesStatus: payload.file_changes_status }
      : {}),
    ...(payload?.file_changes != null && payload.file_changes.length > 0
      ? { fileChanges: payload.file_changes }
      : {}),
    ...(nodeRun.output != null ? { output: { summary: nodeRun.output } } : {}),
    ...(conversation != null && conversation.length > 0
      ? { conversation }
      : {}),
  };
}

/** Projects a node run's `output` conversation array onto node-conversation messages.
 *
 * The executor writes the accumulated user/assistant transcript as
 * `[{"role":"text"}]`; control-node outputs are plain strings and yield nothing.
 * Entries carry no timestamps, so each message is stamped sequentially from the
 * node's start time to keep ordering stable.
 */
function conversationFromNodeOutput(
  output: string,
  runId: string,
  nodeId: string,
  sessionId: string | undefined,
  baseMs: number | undefined,
): WorkflowNodeConversationItem[] {
  try {
    const entries = JSON.parse(output) as Array<{
      role?: unknown;
      text?: unknown;
    }>;
    const startMs = baseMs ?? 0;
    let index = 0;
    const items: WorkflowNodeConversationItem[] = [];
    for (const entry of entries) {
      if (
        (entry.role !== "user" && entry.role !== "assistant") ||
        typeof entry.text !== "string" ||
        entry.text.trim() === ""
      ) {
        continue;
      }
      const timestamp = new Date(startMs + index * 1000).toISOString();
      items.push({
        kind: "message",
        id: `node-output-${index}`,
        runId,
        nodeId,
        sessionId: sessionId ?? "",
        role: entry.role,
        markdown: entry.text,
        status: "complete",
        createdAt: timestamp,
        updatedAt: timestamp,
      });
      index += 1;
    }
    return items;
  } catch {
    return [];
  }
}

/** Reads the ACP stop reason, file changes, failure detail, and retry markers from a node run's
 * `payload` JSON, tolerating malformed payloads. */
function parseNodePayload(payload: string): {
  stop_reason?: string;
  taskVerdict?: unknown;
  blockedOutcome?: unknown;
  file_changes?: WorkflowNodeFileChange[];
  file_changes_status?: GraphWorkflowNodeState["fileChangesStatus"];
  error_detail?: unknown;
  snapshot_id?: string;
  injected_failure_context?: string;
  executorRoute?: GraphWorkflowNodeState["executorRoute"];
  effectiveExecutor?: GraphWorkflowNodeState["effectiveExecutor"];
  ai_diagnosis?: unknown;
  retry_wait?: unknown;
  retry_chain?: string[];
  auto_retry?: unknown;
  completion?: unknown;
  completionPolicy?: unknown;
  agentSignal?: unknown;
  confirmation?: unknown;
  requester?: unknown;
  autoAcceptAgentCompletion?: unknown;
  handoff?: unknown;
  deliverableChecklist?: unknown;
} | null {
  try {
    const value = JSON.parse(payload) as {
      stop_reason?: unknown;
      taskVerdict?: unknown;
      blockedOutcome?: unknown;
      file_changes_status?: unknown;
      file_changes?: Array<{
        path?: unknown;
        additions?: unknown;
        deletions?: unknown;
      }>;
      error_detail?: unknown;
      snapshot_id?: unknown;
      injected_failure_context?: unknown;
      executorRoute?: GraphWorkflowNodeState["executorRoute"];
      effectiveExecutor?: { agentCli?: unknown; modelId?: unknown };
      ai_diagnosis?: unknown;
      retry_wait?: unknown;
      retry_chain?: unknown;
      auto_retry?: unknown;
      completion?: unknown;
      completionPolicy?: unknown;
      agentSignal?: unknown;
      confirmation?: unknown;
      requester?: unknown;
      autoAcceptAgentCompletion?: unknown;
      handoff?: unknown;
      deliverableChecklist?: unknown;
    };
    return {
      taskVerdict: value.taskVerdict,
      blockedOutcome: value.blockedOutcome,
      ...(typeof value.stop_reason === "string"
        ? { stop_reason: value.stop_reason }
        : {}),
      ...(value.file_changes_status === "unavailable" ||
      value.file_changes_status === "recorded"
        ? { file_changes_status: value.file_changes_status }
        : {}),
      ...(Array.isArray(value.file_changes)
        ? {
            file_changes: value.file_changes.flatMap((change) =>
              change != null &&
              typeof change.path === "string" &&
              typeof change.additions === "number" &&
              typeof change.deletions === "number"
                ? [
                    {
                      path: change.path,
                      additions: change.additions,
                      deletions: change.deletions,
                    },
                  ]
                : [],
            ),
          }
        : {}),
      ...(value.error_detail !== undefined
        ? { error_detail: value.error_detail }
        : {}),
      ...(typeof value.snapshot_id === "string" && value.snapshot_id !== ""
        ? { snapshot_id: value.snapshot_id }
        : {}),
      ...(typeof value.injected_failure_context === "string"
        ? { injected_failure_context: value.injected_failure_context }
        : {}),
      ...(typeof value.executorRoute?.requested?.agentCli === "string" &&
      typeof value.executorRoute.requested.modelId === "string" &&
      typeof value.executorRoute.reason === "string" &&
      Array.isArray(value.executorRoute.skipped) &&
      value.executorRoute.skipped.every(
        (item) =>
          typeof item?.agent === "string" && typeof item.reason === "string",
      )
        ? { executorRoute: value.executorRoute }
        : {}),
      ...(typeof value.effectiveExecutor?.agentCli === "string" &&
      typeof value.effectiveExecutor.modelId === "string"
        ? {
            effectiveExecutor: {
              agentCli: value.effectiveExecutor.agentCli,
              modelId: value.effectiveExecutor.modelId,
            },
          }
        : {}),
      ...(value.ai_diagnosis !== undefined
        ? { ai_diagnosis: value.ai_diagnosis }
        : {}),
      ...(value.retry_wait !== undefined
        ? { retry_wait: value.retry_wait }
        : {}),
      ...(Array.isArray(value.retry_chain) &&
      value.retry_chain.every((id) => typeof id === "string")
        ? { retry_chain: value.retry_chain }
        : {}),
      ...(value.auto_retry !== undefined
        ? { auto_retry: value.auto_retry }
        : {}),
      ...(value.completion !== undefined
        ? { completion: value.completion }
        : {}),
      ...(value.completionPolicy !== undefined
        ? { completionPolicy: value.completionPolicy }
        : {}),
      ...(value.agentSignal !== undefined
        ? { agentSignal: value.agentSignal }
        : {}),
      ...(value.confirmation !== undefined
        ? { confirmation: value.confirmation }
        : {}),
      ...(value.requester !== undefined ? { requester: value.requester } : {}),
      ...(value.autoAcceptAgentCompletion !== undefined
        ? { autoAcceptAgentCompletion: value.autoAcceptAgentCompletion }
        : {}),
      ...(value.handoff !== undefined ? { handoff: value.handoff } : {}),
      ...(value.deliverableChecklist !== undefined
        ? { deliverableChecklist: value.deliverableChecklist }
        : {}),
    };
  } catch {
    return null;
  }
}

/** Projects persisted `payload.handoff` without reading session history. */
function parseHandoff(value: unknown): WorkflowNodeHandoff | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const handoff = value as Record<string, unknown>;
  if (
    (handoff.status !== "submitted" &&
      handoff.status !== "missing" &&
      handoff.status !== "unsupported") ||
    typeof handoff.agentCli !== "string" ||
    typeof handoff.attempt !== "number" ||
    typeof handoff.attemptId !== "string"
  )
    return undefined;
  const sections = handoff.sections;
  const parsedSections =
    typeof sections === "object" &&
    sections !== null &&
    typeof (sections as Record<string, unknown>).decisions === "string" &&
    typeof (sections as Record<string, unknown>).verified === "string" &&
    typeof (sections as Record<string, unknown>).deadEnds === "string" &&
    typeof (sections as Record<string, unknown>).assumptions === "string"
      ? (sections as WorkflowNodeHandoff["sections"])
      : undefined;
  return {
    status: handoff.status,
    agentCli: handoff.agentCli,
    attempt: handoff.attempt,
    attemptId: handoff.attemptId,
    ...(handoff.storage === "inline" || handoff.storage === "spilled"
      ? { storage: handoff.storage }
      : {}),
    ...(typeof handoff.chars === "number" ? { chars: handoff.chars } : {}),
    ...(parsedSections !== undefined ? { sections: parsedSections } : {}),
    ...(typeof handoff.spillPath === "string"
      ? { spillPath: handoff.spillPath }
      : {}),
    ...(typeof handoff.variableValue === "string"
      ? { variableValue: handoff.variableValue }
      : {}),
    ...(typeof handoff.excludedReason === "string"
      ? { excludedReason: handoff.excludedReason }
      : {}),
  };
}

/** Projects the parked fact from persisted JSON without querying the session or workspace. */
function parseTaskVerdict(
  value: unknown,
  outcome: unknown,
  interactive = false,
): GraphWorkflowNodeState["taskVerdict"] {
  if (typeof value !== "object" || value === null) return undefined;
  const verdict = value as Record<string, unknown>;
  const { status, criteriaSnapshot, reason, unmetCriteria } = verdict;
  if (
    (status !== "passed" && status !== "failed" && status !== "missing") ||
    typeof criteriaSnapshot !== "string"
  )
    return undefined;
  const candidateValid =
    interactive ||
    (typeof outcome === "object" &&
      outcome !== null &&
      "outputContractSatisfied" in outcome &&
      outcome.outputContractSatisfied === true);
  return {
    status,
    criteria: criteriaSnapshot,
    ...(status !== "missing" && typeof reason === "string" ? { reason } : {}),
    unmetCriteria: Array.isArray(unmetCriteria)
      ? unmetCriteria.filter(
          (entry): entry is string => typeof entry === "string",
        )
      : [],
    candidateValid,
  };
}

/**
 * Maps a persisted `payload.completion` snapshot onto the read projection.
 *
 * A malformed or absent snapshot returns `undefined`, which callers must treat as the
 * conservative `turn_unknown` state rather than inferring readiness from old node runs.
 */
function parseCompletion(
  value: unknown,
  payload:
    | {
        completionPolicy?: unknown;
        agentSignal?: unknown;
        confirmation?: unknown;
        requester?: unknown;
        autoAcceptAgentCompletion?: unknown;
      }
    | null
    | undefined,
): WorkflowNodeCompletion | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const snapshot = value as {
    userSeq?: unknown;
    turnKey?: unknown;
    stopReason?: unknown;
    turnOrigin?: unknown;
    stopCause?: unknown;
    parkKind?: unknown;
    blockers?: unknown;
    warnings?: unknown;
    outputDigest?: unknown;
    provisional?: unknown;
  };
  if (!Array.isArray(snapshot.blockers)) {
    return undefined;
  }
  const blockers = snapshot.blockers.flatMap((raw) => {
    if (raw == null || typeof raw !== "object" || Array.isArray(raw)) {
      return [];
    }
    const entry = raw as { kind?: unknown; params?: unknown };
    if (typeof entry.kind !== "string") {
      return [];
    }
    return [
      {
        kind: normalizeCompletionBlockerKind(entry.kind),
        params:
          entry.params != null &&
          typeof entry.params === "object" &&
          !Array.isArray(entry.params)
            ? (entry.params as Record<string, unknown>)
            : {},
      },
    ];
  });
  const provisional =
    typeof snapshot.provisional === "boolean" ? snapshot.provisional : false;
  const turnKey = parseTurnKey(snapshot.turnKey);
  const turnOrigin = parseTurnOrigin(snapshot.turnOrigin);
  const stopCause = parseStopCause(snapshot.stopCause);
  const parkKind = parseParkKind(snapshot.parkKind);
  const completionPolicy: WorkflowNodeCompletion["completionPolicy"] =
    payload?.completionPolicy === "agent" ? "agent" : "end_turn";
  const agentSignal = parseAgentSignal(payload?.agentSignal);
  const confirmation = parseCompletionConfirmation(payload?.confirmation);
  const autoAcceptAgentCompletion = payload?.autoAcceptAgentCompletion === true;
  const requester: WorkflowNodeCompletion["requester"] =
    payload?.requester === "agent"
      ? "agent"
      : payload?.requester === "human"
        ? "human"
        : undefined;
  // The backend materializes the agent gate into blockers, so the card derives its state from the
  // same fact as readiness. A precise stop already won the gate and carries no signal blocker, so
  // an abnormal park with an accepted signal must not offer a confirmation that cannot succeed.
  const requiresAgentConfirmation = blockers.some(
    (blocker) => blocker.kind === "agent_confirmation_pending",
  );
  const awaitsAgentSignal = blockers.some(
    (blocker) => blocker.kind === "agent_signal_pending",
  );
  return {
    ...(typeof snapshot.userSeq === "number"
      ? { userSeq: snapshot.userSeq }
      : {}),
    ...(turnKey !== undefined ? { turnKey } : {}),
    ...(typeof snapshot.stopReason === "string"
      ? { stopReason: snapshot.stopReason }
      : {}),
    ...(turnOrigin !== undefined ? { turnOrigin } : {}),
    ...(stopCause !== undefined ? { stopCause } : {}),
    ...(parkKind !== undefined ? { parkKind } : {}),
    blockers,
    warnings: Array.isArray(snapshot.warnings)
      ? snapshot.warnings.filter(
          (warning): warning is string => typeof warning === "string",
        )
      : [],
    ...(typeof snapshot.outputDigest === "string"
      ? { outputDigest: snapshot.outputDigest }
      : {}),
    provisional,
    completionPolicy,
    ...(agentSignal !== undefined ? { agentSignal } : {}),
    ...(confirmation !== undefined ? { confirmation } : {}),
    ...(requester !== undefined ? { requester } : {}),
    ...(autoAcceptAgentCompletion ? { autoAcceptAgentCompletion } : {}),
    ready: blockers.length === 0 && !provisional,
    needsConfirmation:
      !provisional &&
      blockers.length === 1 &&
      blockers[0]?.kind === "turn_unconfirmed",
    requiresAgentConfirmation,
    awaitsAgentSignal,
  };
}

/** Parses one accepted agent signal, dropping a malformed id or turn key. */
function parseAgentSignal(value: unknown): WorkflowNodeAgentSignal | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const signal = value as {
    signalId?: unknown;
    requestedAt?: unknown;
    turnKey?: unknown;
  };
  const turnKey = parseTurnKey(signal.turnKey);
  if (
    typeof signal.signalId !== "string" ||
    signal.signalId === "" ||
    typeof signal.requestedAt !== "number" ||
    turnKey === undefined
  ) {
    return undefined;
  }
  return {
    signalId: signal.signalId,
    requestedAt: signal.requestedAt,
    turnKey,
  };
}

/** Parses the committed approval of an accepted agent signal. */
function parseCompletionConfirmation(
  value: unknown,
): WorkflowNodeCompletionConfirmation | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const confirmation = value as { by?: unknown; at?: unknown };
  if (
    (confirmation.by !== "human" && confirmation.by !== "auto") ||
    typeof confirmation.at !== "number"
  ) {
    return undefined;
  }
  return { by: confirmation.by, at: confirmation.at };
}

/** Maximum number of items one runtime checklist revision or confirmation snapshot may carry. */
const MAX_DELIVERABLE_CHECKLIST_ITEMS = 32;

/** Narrows one unknown value to a plain record without accepting arrays. */
function isChecklistRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Parses one checklist item, rejecting malformed shapes instead of guessing defaults. */
function parseChecklistItem(
  value: unknown,
): WorkflowNodeDeliverableChecklistItem | undefined {
  if (!isChecklistRecord(value)) {
    return undefined;
  }
  const { path, mustChange, description } = value;
  if (typeof path !== "string" || path.trim() === "") {
    return undefined;
  }
  if (mustChange !== undefined && typeof mustChange !== "boolean") {
    return undefined;
  }
  if (description !== undefined && typeof description !== "string") {
    return undefined;
  }
  return {
    path,
    ...(mustChange !== undefined ? { mustChange } : {}),
    ...(description !== undefined ? { description } : {}),
  };
}

/** Parses one 1–32 item list, rejecting duplicates so a corrupt list never reads as valid. */
function parseChecklistItems(
  value: unknown,
): WorkflowNodeDeliverableChecklistItem[] | undefined {
  if (
    !Array.isArray(value) ||
    value.length < 1 ||
    value.length > MAX_DELIVERABLE_CHECKLIST_ITEMS
  ) {
    return undefined;
  }
  const items: WorkflowNodeDeliverableChecklistItem[] = [];
  const paths = new Set<string>();
  for (const raw of value) {
    const item = parseChecklistItem(raw);
    if (item === undefined || paths.has(item.path)) {
      return undefined;
    }
    paths.add(item.path);
    items.push(item);
  }
  return items;
}

/** Parses the sealed `current` declaration; any malformed field makes it `invalid`. */
function parseChecklistDeclaration(
  value: unknown,
): WorkflowNodeDeliverableChecklistDeclaration | undefined {
  if (!isChecklistRecord(value)) {
    return undefined;
  }
  const turnKey = parseTurnKey(value.turnKey);
  const items = parseChecklistItems(value.items);
  if (
    typeof value.revision !== "number" ||
    !Number.isInteger(value.revision) ||
    value.revision < 1 ||
    typeof value.declarationId !== "string" ||
    value.declarationId === "" ||
    typeof value.attemptId !== "string" ||
    value.attemptId === "" ||
    turnKey === undefined ||
    typeof value.declaredAt !== "number" ||
    !Number.isFinite(value.declaredAt) ||
    typeof value.digest !== "string" ||
    value.digest === "" ||
    items === undefined
  ) {
    return undefined;
  }
  return {
    revision: value.revision,
    declarationId: value.declarationId,
    attemptId: value.attemptId,
    turnKey,
    declaredAt: value.declaredAt,
    digest: value.digest,
    items,
  };
}

/** Parses a human confirmation; a missing or malformed one only yields `unconfirmed`. */
function parseChecklistConfirmation(
  value: unknown,
): WorkflowNodeDeliverableChecklistConfirmation | undefined {
  if (!isChecklistRecord(value)) {
    return undefined;
  }
  const items = parseChecklistItems(value.items);
  if (
    typeof value.revision !== "number" ||
    !Number.isInteger(value.revision) ||
    value.revision < 1 ||
    typeof value.digest !== "string" ||
    value.digest === "" ||
    value.by !== "human" ||
    typeof value.at !== "number" ||
    !Number.isFinite(value.at) ||
    items === undefined
  ) {
    return undefined;
  }
  return {
    revision: value.revision,
    digest: value.digest,
    by: "human",
    at: value.at,
    items,
  };
}

/** Parses the park-time observation; a malformed one is dropped instead of guessed. */
function parseChecklistObservation(
  value: unknown,
): WorkflowNodeDeliverableChecklistObservation | undefined {
  if (!isChecklistRecord(value)) {
    return undefined;
  }
  const turnKey = parseTurnKey(value.turnKey);
  if (
    typeof value.revision !== "number" ||
    !Number.isInteger(value.revision) ||
    value.revision < 1 ||
    turnKey === undefined ||
    !Array.isArray(value.undecidablePaths) ||
    !value.undecidablePaths.every((path) => typeof path === "string")
  ) {
    return undefined;
  }
  return {
    revision: value.revision,
    turnKey,
    undecidablePaths: [...value.undecidablePaths],
  };
}

/** Two checklist items are equal when their normalized fields carry the same values. */
function checklistItemsEqual(
  left: WorkflowNodeDeliverableChecklistItem,
  right: WorkflowNodeDeliverableChecklistItem,
): boolean {
  return (
    left.path === right.path &&
    (left.mustChange ?? false) === (right.mustChange ?? false) &&
    (left.description ?? "") === (right.description ?? "")
  );
}

/**
 * Computes the add/remove/change diff of the confirmation snapshot against current items.
 *
 * Items are keyed by `path`, which is unique inside one checklist; a changed item names the
 * fields whose value moved so the card can show what actually differs rather than only saying
 * the checklist was updated.
 */
function computeChecklistDiff(
  confirmed: readonly WorkflowNodeDeliverableChecklistItem[],
  current: readonly WorkflowNodeDeliverableChecklistItem[],
): WorkflowNodeDeliverableChecklistDiff {
  const confirmedByPath = new Map(
    confirmed.map((item) => [item.path, item] as const),
  );
  const currentByPath = new Map(
    current.map((item) => [item.path, item] as const),
  );
  const added = current.filter((item) => !confirmedByPath.has(item.path));
  const removed = confirmed.filter((item) => !currentByPath.has(item.path));
  const changed: WorkflowNodeDeliverableChecklistChange[] = [];
  for (const item of current) {
    const previous = confirmedByPath.get(item.path);
    if (previous === undefined || checklistItemsEqual(previous, item)) {
      continue;
    }
    const fields: WorkflowNodeDeliverableChecklistChange["fields"] = [];
    if ((previous.mustChange ?? false) !== (item.mustChange ?? false)) {
      fields.push("mustChange");
    }
    if ((previous.description ?? "") !== (item.description ?? "")) {
      fields.push("description");
    }
    changed.push({ path: item.path, fields, previous, current: item });
  }
  return {
    added,
    removed,
    changed,
    unchanged:
      added.length === 0 && removed.length === 0 && changed.length === 0,
  };
}

/**
 * Projects persisted `payload.deliverableChecklist` without reading history or the workspace.
 *
 * The status boundary follows D5.3: an absent key or absent `current` is `missing`; a `current`
 * that cannot be parsed is `invalid`; a valid `current` with a missing, corrupt or stale
 * confirmation stays `unconfirmed`; only a valid confirmation sealed against the exact current
 * revision and digest with the same items reads as `confirmed`. Unknown or malformed values never
 * derive `confirmed`.
 */
function parseDeliverableChecklist(
  value: unknown,
): WorkflowNodeDeliverableChecklist | undefined {
  if (value === undefined) {
    return undefined;
  }
  if (!isChecklistRecord(value)) {
    return { status: "missing" };
  }
  if (value.current === undefined || value.current === null) {
    return { status: "missing" };
  }
  const current = parseChecklistDeclaration(value.current);
  if (current === undefined) {
    return { status: "invalid" };
  }
  const confirmation = parseChecklistConfirmation(value.confirmation);
  const observation = parseChecklistObservation(value.observation);
  const diff =
    confirmation === undefined
      ? undefined
      : computeChecklistDiff(confirmation.items, current.items);
  const confirmed =
    confirmation !== undefined &&
    diff !== undefined &&
    diff.unchanged &&
    confirmation.revision === current.revision &&
    confirmation.digest === current.digest;
  return {
    status: confirmed ? "confirmed" : "unconfirmed",
    current,
    ...(confirmation !== undefined ? { confirmation } : {}),
    ...(observation !== undefined ? { observation } : {}),
    ...(diff !== undefined ? { diff } : {}),
  };
}

/** Keeps an unknown future turn origin absent instead of guessing whose turn it was. */
function parseTurnOrigin(value: unknown): WorkflowNodeTurnOrigin | undefined {
  switch (value) {
    case "workflow":
    case "human":
      return value;
    default:
      return undefined;
  }
}

/** Parses the stop cause; an explicit `null` stays null while a missing field stays undefined. */
function parseStopCause(
  value: unknown,
): WorkflowNodeStopCause | null | undefined {
  if (value === null) {
    return null;
  }
  if (typeof value !== "string") {
    return undefined;
  }
  switch (value) {
    case "user_stopped":
    case "prompt_timed_out":
    case "stream_dropped":
    case "session_crashed":
    case "unknown":
      return value;
    default:
      return undefined;
  }
}

/** Keeps an unknown future park kind absent so the UI falls back to the legacy presentation. */
function parseParkKind(value: unknown): WorkflowNodeParkKind | undefined {
  switch (value) {
    case "awaiting_user":
    case "abnormal":
      return value;
    default:
      return undefined;
  }
}

/** Parses the turn identity without letting one bad field invalidate the whole snapshot. */
function parseTurnKey(
  value: unknown,
): { userSeq: number; endedSeq: number } | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const key = value as { userSeq?: unknown; endedSeq?: unknown };
  return typeof key.userSeq === "number" && typeof key.endedSeq === "number"
    ? { userSeq: key.userSeq, endedSeq: key.endedSeq }
    : undefined;
}

/** Keeps an unrecognized future blocker kind blocking instead of accidentally reading as ready. */
function normalizeCompletionBlockerKind(
  kind: string,
): WorkflowNodeCompletionBlocker["kind"] {
  switch (kind) {
    case "turn_stopped":
    case "turn_truncated":
    case "turn_refused":
    case "turn_unknown":
    case "turn_unconfirmed":
    case "agent_signal_pending":
    case "agent_confirmation_pending":
    case "task_verdict_failed":
    case "task_verdict_missing":
    case "task_verdict_expired":
    case "structured_invalid":
    case "output_missing":
      return kind;
    default:
      return "turn_unknown";
  }
}

/** Maps a persisted `error_detail` object onto camelCase node-state fields. */
function parseErrorDetail(value: unknown): WorkflowNodeErrorDetail | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const detail = value as {
    kind?: unknown;
    message?: unknown;
    source_chain?: unknown;
    attempt?: unknown;
    resumable?: unknown;
    injects_previous_failure?: unknown;
    auto_retryable?: unknown;
    recorded_at?: unknown;
  };
  if (typeof detail.kind !== "string") {
    return undefined;
  }
  return {
    kind: detail.kind,
    message: typeof detail.message === "string" ? detail.message : "",
    sourceChain: Array.isArray(detail.source_chain)
      ? detail.source_chain.filter(
          (item): item is string => typeof item === "string",
        )
      : [],
    attempt: typeof detail.attempt === "number" ? detail.attempt : 1,
    resumable: typeof detail.resumable === "boolean" ? detail.resumable : true,
    // Rows written before 2026-09-17 lack it; absent must not read as "the run injects nothing".
    ...(typeof detail.injects_previous_failure === "boolean"
      ? { injectsPreviousFailure: detail.injects_previous_failure }
      : {}),
    // Older rows lack the field; leaving it absent keeps the view from guessing.
    ...(typeof detail.auto_retryable === "boolean"
      ? { autoRetryable: detail.auto_retryable }
      : {}),
    recordedAt: typeof detail.recorded_at === "number" ? detail.recorded_at : 0,
  };
}

/** Maps a persisted `ai_diagnosis` object onto camelCase node-state fields. */
function parseAiDiagnosis(value: unknown): WorkflowNodeAiDiagnosis | undefined {
  if (value == null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }
  const diagnosis = value as {
    text?: unknown;
    agent_cli?: unknown;
    model?: unknown;
    generated_at?: unknown;
  };
  if (
    typeof diagnosis.text !== "string" ||
    typeof diagnosis.agent_cli !== "string" ||
    typeof diagnosis.model !== "string" ||
    typeof diagnosis.generated_at !== "number"
  ) {
    return undefined;
  }
  return {
    text: diagnosis.text,
    agentCli: diagnosis.agent_cli,
    model: diagnosis.model,
    generatedAt: diagnosis.generated_at,
  };
}

/** Parses the run's `{"current_nodes":[...]}` state blob into a node-id list. */
function parseCurrentNodes(state: string | null): string[] {
  if (state == null) {
    return [];
  }
  try {
    const parsed: unknown = JSON.parse(state);
    const nodes = (parsed as { current_nodes?: unknown })?.current_nodes;
    return Array.isArray(nodes)
      ? nodes.filter((node): node is string => typeof node === "string")
      : [];
  } catch {
    return [];
  }
}

/** Converts a backend epoch-millis timestamp into the editor's ISO string form. */
function toIso(millis: bigint): string {
  return new Date(Number(millis)).toISOString();
}
