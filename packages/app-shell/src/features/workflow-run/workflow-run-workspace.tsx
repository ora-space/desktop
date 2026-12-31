import { RemoteContractError } from "@ora/contracts";
import { useQueryClient } from "@tanstack/react-query";
import { RunSessionIndex } from "./run-session-index";
import {
  type RunFocusRequest,
  type RunNodeFocusRequest,
  useRunNodeFocusStore,
} from "../../state/stores/run-node-focus-store";
import {
  excludedWorkflowNodeIds,
  unrecognizedWorkflowKinds,
  useWorkflowAnalysis,
} from "../../state/data/workflow-analysis";
import { executableRun } from "./executable-run";
import { isLoopHistoryNode } from "./loop-round-state";
import { WorkflowMembershipProvider } from "../workflow-node-chrome";
import {
  type NodeRunRound,
  type GraphWorkflowNodeState,
  type GraphWorkflowRun,
  isTerminalRunStatus,
  locateNodeRun,
} from "@ora/workflow-runtime";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { localizeContractError } from "../../i18n/contract-error";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
  Spinner,
  toast,
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from "@ora/ui";
import {
  IconLayoutSidebarLeftExpand,
  IconMap,
  IconPlayerPlay,
  IconPlayerStop,
  IconTheater,
} from "@tabler/icons-react";
import { useChatStore } from "../../chat-store-context";
import { DragRegion } from "../../components/drag-region";
import { WindowControls } from "../../components/window-controls";
import { useUiStore } from "../../state/stores/ui-store";
import { useRollbackRecoveryStore } from "../../state/stores/rollback-recovery-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { useWorkspaceDiffLiveSync } from "../../state/hooks/use-workspace-diff-live-sync";
import {
  pollWorkspaceReview,
  refreshWorkspaceReview,
} from "../../state/data/workspace-review";
import { useTasks } from "../../state/hooks/use-tasks";
import { useWorkspaces } from "../../state/hooks/use-workspaces";
import { useSkills } from "../../state/hooks/use-skills";
import { useGraphWorkflowRunLive } from "../../state/data/mock-workflow-runs";
import {
  useCancelWorkflowRun,
  usePreviewWorkflowRunResume,
  useRealWorkflowRun,
  useRestartWorkflowRun,
  useStartWorkflowRun,
  useUpdateWorkflowRunInput,
} from "../../state/data/workflow-runs";
import {
  resolveCompletionAdvanceNodeId,
  resolveStageFocusNodeId,
  resolveTheaterFocus,
  shouldAdvanceAutomaticConversation,
  shouldReleaseLivePinToFollow,
  shouldStealFocusForArtifactReveal,
  type TheaterFocusStatusSample,
} from "./run-focus";
import { useStageFold } from "../workflow-editor/use-stage-fold";
import { RunOverviewCanvas } from "./run-overview-canvas";
import { RunTheater } from "./run-theater";
import { RunStatusBadge } from "./run-status-mark";
import { runStatusTone } from "./run-status-style";
import type { WorkflowRunViewMode } from "./run-view-mode";
import { WorkflowRunStartDialog } from "./workflow-run-start-dialog";
import { ScriptConfirmationDialog } from "./script-confirmation-dialog";
import { ResumeRunDialog } from "./resume-run-dialog";
import { openEditorForAmbiguity } from "./skill-ambiguity-navigation";
import { frozenLocalSkillRecovery } from "./stale-local-skill-recovery";
import { RollbackRecoveryDialog } from "./rollback-recovery-dialog";
import { RunDebugHistory } from "./run-debug-history";
import { RunChatWorkspace } from "./run-chat-workspace";
import { LocationActionsButton } from "../workspace/location-actions-button";
import {
  type WorkspaceReviewContext,
  WorkspaceReviewLayout,
} from "../workspace/workspace-review-layout";

/** Below this width, Overview → Theater skips auto-opening the act inspector. */
const NARROW_THEATER_INSPECTOR_AUTO_OPEN_WIDTH = 1_000;

interface WorkflowRunWorkspaceProps {
  runId: string;
}

/**
 * Graph workflow run workspace: Theater / Overview.
 * Outcomes open in the Theater act inspector rail.
 */
export function WorkflowRunWorkspace({ runId }: WorkflowRunWorkspaceProps) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((s) => s.setSidebarCollapsed);
  const selectWorkflowRun = useWorkspaceSelectionStore(
    (s) => s.selectWorkflowRun,
  );
  const projectId = useWorkspaceSelectionStore((s) => s.selection.projectId);
  const runQuery = useRealWorkflowRun(runId);
  const fullRun = runQuery.data?.run ?? null;
  // A render projection may detach unsafe parents or omit malformed records.
  // Sending it to the engine would hide the author's structural validation errors.
  const analysisGraph =
    runQuery.data?.snapshotGraph ?? '{"nodes":[],"edges":[]}';
  const analysis = useWorkflowAnalysis(runId, analysisGraph);
  const unrecognizedNodes = analysis.data?.unrecognizedNodes ?? [];
  const excludedNodeIds = useMemo(
    () => excludedWorkflowNodeIds(analysis.data),
    [analysis.data],
  );
  const unrecognizedKinds = useMemo(
    () => unrecognizedWorkflowKinds(analysis.data),
    [analysis.data],
  );
  const run = useMemo(
    () => (fullRun === null ? null : executableRun(fullRun, excludedNodeIds)),
    [fullRun, excludedNodeIds],
  );
  const chatStore = useChatStore();
  const queryClient = useQueryClient();
  const workspaceId = runQuery.data?.workspaceId ?? null;
  // Workflow node sessions are excluded from standalone `session.list`, so the run workspace
  // feeds its own node sessions into live diff sync keyed by the stable set of session ids.
  const runSessionIdsKey = useMemo(() => {
    const ids = new Set<string>();
    for (const execution of runQuery.data?.sessionExecutions ?? []) {
      if (execution.sessionId !== undefined) ids.add(execution.sessionId);
    }
    return [...ids].sort().join("\0");
  }, [runQuery.data?.sessionExecutions]);
  const diffSyncSessions = useMemo(
    () =>
      workspaceId === null || runSessionIdsKey === ""
        ? []
        : runSessionIdsKey.split("\0").map((id) => ({ id, workspaceId })),
    [runSessionIdsKey, workspaceId],
  );
  useWorkspaceDiffLiveSync(chatStore, diffSyncSessions);
  // Unopened node conversations have no tool events and may keep the same
  // progress signature throughout a long edit. Sample only visible reviews.
  const running = fullRun?.status === "running";
  useEffect(() => {
    if (!running || workspaceId === null) return;
    const timer = setInterval(() => {
      if (!document.hidden) void pollWorkspaceReview(queryClient, workspaceId);
    }, 2000);
    return () => clearInterval(timer);
  }, [queryClient, running, workspaceId]);
  // Background nodes (unopened agent conversations or Script nodes) do not stream through
  // `chatStore`, so invalidate workspace review caches whenever persisted node progress or
  // recorded file changes advance on subsequent polls.
  const runDiffSignature = useMemo(
    () => (fullRun === null ? null : runDiffProgressSignature(fullRun)),
    [fullRun],
  );
  const lastRunDiffSignatureRef = useRef<{
    runId: string;
    signature: string;
  } | null>(null);
  useEffect(() => {
    if (workspaceId === null || runDiffSignature === null) return;
    const previous = lastRunDiffSignatureRef.current;
    lastRunDiffSignatureRef.current = { runId, signature: runDiffSignature };
    if (previous === null || previous.runId !== runId) return;
    if (previous.signature !== runDiffSignature) {
      void refreshWorkspaceReview(queryClient, workspaceId);
    }
  }, [queryClient, runDiffSignature, runId, workspaceId]);
  const changedFileCount = useMemo(() => countRunChangedFiles(run), [run]);
  const tasksQuery = useTasks();
  const workspaces = useWorkspaces();
  const skillsQuery = useSkills(false);
  const runTask = useMemo(
    () =>
      workspaceId === null
        ? undefined
        : tasksQuery.data?.find((item) => item.workspaceId === workspaceId),
    [tasksQuery.data, workspaceId],
  );
  const startRun = useStartWorkflowRun();
  const updateRunInput = useUpdateWorkflowRunInput();
  const cancelRun = useCancelWorkflowRun();
  const rerun = useRestartWorkflowRun();
  const previewResume = usePreviewWorkflowRunResume();

  const [viewMode, setViewMode] = useState<WorkflowRunViewMode>("overview");
  const [focusNodeId, setFocusNodeId] = useState<string | null>(null);
  /** Node whose session dock is open — survives Overview ↔ Theater remounts. */
  const [conversationNodeId, setConversationNodeId] = useState<string | null>(
    null,
  );
  /** Node completion held until refreshed state exposes its next active node. */
  const [completionAdvanceFromNodeId, setCompletionAdvanceFromNodeId] =
    useState<string | null>(null);
  const [stopOpen, setStopOpen] = useState(false);
  const [startOpen, setStartOpen] = useState(false);
  const [resumeOpen, setResumeOpen] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const recovery = useRollbackRecoveryStore((state) => state.recoveries[runId]);
  const recordRecovery = useRollbackRecoveryStore((state) => state.record);
  const clearRecovery = useRollbackRecoveryStore((state) => state.clear);
  const [scriptConfirmAction, setScriptConfirmAction] = useState<
    "start" | "restart" | null
  >(null);
  /** One-shot: Overview node click should open Theater's act inspector. */
  const [openInspectorOnTheaterEnter, setOpenInspectorOnTheaterEnter] =
    useState(false);
  /** True while Changes/Files review panel is open (side or expanded). */
  const [reviewPanelOpen, setReviewPanelOpen] = useState(false);
  /** Re-fit Overview when the header control is activated (including while already there). */
  const stageFold = useStageFold(
    JSON.stringify([
      fullRun?.id,
      fullRun?.snapshotId,
      fullRun?.definitionSnapshot.id,
    ]),
    true,
  );
  const [overviewFitRequestKey, setOverviewFitRequestKey] = useState(0);
  const stageAreaRef = useRef<HTMLDivElement | null>(null);

  /** Same-node status edge: live pin just finished -> resume auto-follow. */
  const focusStatusSampleRef = useRef<TheaterFocusStatusSample | null>(null);
  /** Open automatic-session edge: its running turn just finished -> open its successor. */
  const conversationStatusSampleRef = useRef<TheaterFocusStatusSample | null>(
    null,
  );
  const viewModeRef = useRef(viewMode);
  viewModeRef.current = viewMode;

  // Shared run subscribe: artifacts cache + HITL toast + result-act focus clear.
  const artifactsQuery = useGraphWorkflowRunLive(runId, {
    onHitlRequired: (request) => {
      const clarify = request.schema.kind === "clarify";
      toast.message(t("workflowRun.hitl.toastTitle"), {
        description: clarify
          ? t("workflowRun.hitl.toastClarifyDescription")
          : t("workflowRun.hitl.toastDescription"),
        action: {
          label: t("workflowRun.hitl.toastAction"),
          onClick: () => {
            setFocusNodeId(request.nodeId);
            setOpenInspectorOnTheaterEnter(false);
            setViewMode("theater");
          },
        },
      });
    },
    onRunFinished: () => {
      // Drop live/auto pins in every view so Overview ↔ Theater cannot revive a
      // stale path focus after the run ends; explicit post-run picks still stick
      // because they happen after this clear.
      setFocusNodeId(null);
      setConversationNodeId(null);
      setCompletionAdvanceFromNodeId(null);
      if (viewModeRef.current === "overview") {
        toast.message(t("workflowRun.result.finishedToastTitle"), {
          description: t("workflowRun.result.finishedToastDescription"),
          action: {
            label: t("workflowRun.result.finishedToastAction"),
            onClick: () => {
              setOpenInspectorOnTheaterEnter(false);
              setViewMode("theater");
            },
          },
        });
      }
    },
  });

  // Reset local chrome when switching runs; mode is primed once below. State
  // resets follow the render-adjust pattern; the live-pin sample is ref-only.
  const [previousRunId, setPreviousRunId] = useState(runId);
  if (previousRunId !== runId) {
    setPreviousRunId(runId);
    setFocusNodeId(null);
    setConversationNodeId(null);
    setCompletionAdvanceFromNodeId(null);
    setStopOpen(false);
    setStartOpen(false);
    setRecoveryOpen(false);
    setScriptConfirmAction(null);
    setOpenInspectorOnTheaterEnter(false);
    setReviewPanelOpen(false);
  }
  useEffect(() => {
    focusStatusSampleRef.current = null;
    conversationStatusSampleRef.current = null;
  }, [runId]);

  // Interactive completion and automatic-session status edges share this intent. Consume it
  // exactly when refreshed state exposes the successor, without another effect-driven render.
  if (run !== null && completionAdvanceFromNodeId !== null) {
    const nextNodeId = resolveCompletionAdvanceNodeId(
      run,
      completionAdvanceFromNodeId,
    );
    if (nextNodeId !== null) {
      setCompletionAdvanceFromNodeId(null);
      setConversationNodeId(nextNodeId);
      setFocusNodeId(nextNodeId);
      setOpenInspectorOnTheaterEnter(false);
      setViewMode("theater");
    } else if (isTerminalRunStatus(run.status)) {
      setCompletionAdvanceFromNodeId(null);
      setConversationNodeId(null);
      setFocusNodeId(null);
    }
  }

  const conversationNodeIdRef = useRef<string | null>(null);
  conversationNodeIdRef.current = conversationNodeId;

  // An open automatic node has no completion button to create the existing advance intent.
  // Detect the same running -> terminal edge and feed it into that shared successor resolver.
  useEffect(() => {
    if (
      run === null ||
      conversationNodeId === null ||
      isLoopHistoryNode(run, conversationNodeId)
    ) {
      conversationStatusSampleRef.current = null;
      return;
    }
    const currentStatus = run.nodeStates[conversationNodeId]?.status;
    const interactive =
      run.definitionSnapshot.nodes.find(
        (node) => node.id === conversationNodeId,
      )?.data.agentConfig?.interactive === true;
    if (
      shouldAdvanceAutomaticConversation(
        conversationStatusSampleRef.current,
        conversationNodeId,
        currentStatus,
        interactive,
      )
    ) {
      conversationStatusSampleRef.current = null;
      setCompletionAdvanceFromNodeId(conversationNodeId);
      return;
    }
    if (currentStatus !== undefined) {
      conversationStatusSampleRef.current = {
        nodeId: conversationNodeId,
        status: currentStatus,
      };
    }
  }, [run, conversationNodeId]);

  /**
   * Session dock is sticky attention: pin the act and ignore auto-follow /
   * artifact steals until the reader closes it or picks another path node.
   */
  function setSessionConversationNodeId(nodeId: string | null): void {
    setConversationNodeId(nodeId);
    if (nodeId !== null) {
      setFocusNodeId(nodeId);
    }
  }

  /** Effective Theater/Overview focus — session pin wins over any raced auto focus. */
  const stageFocusNodeId = resolveStageFocusNodeId(
    conversationNodeId,
    focusNodeId,
  );

  // If anything drifted focus while a session is open, snap it back.
  if (conversationNodeId !== null && focusNodeId !== conversationNodeId) {
    setFocusNodeId(conversationNodeId);
  }

  // Live pin release: only when the focused act itself just left live -> terminal.
  // History pins stay; an open node session is also sticky.
  useEffect(() => {
    if (
      run === null ||
      focusNodeId === null ||
      isLoopHistoryNode(run, focusNodeId)
    ) {
      focusStatusSampleRef.current = null;
      return;
    }
    const currentStatus = run.nodeStates[focusNodeId]?.status;
    if (
      shouldReleaseLivePinToFollow(
        conversationNodeIdRef.current,
        focusStatusSampleRef.current,
        focusNodeId,
        currentStatus,
      )
    ) {
      focusStatusSampleRef.current = null;
      setFocusNodeId(null);
      return;
    }
    if (currentStatus !== undefined) {
      focusStatusSampleRef.current = {
        nodeId: focusNodeId,
        status: currentStatus,
      };
    }
  }, [run, focusNodeId]);

  // New artifact on the stage: one-shot focus on the producing act.
  // Skip once terminal / while a node session is open; still consume the reveal
  // so closing the session does not suddenly jump to a stale artifact.
  const lastFocusedRevealRef = useRef<string | null>(null);
  useEffect(() => {
    lastFocusedRevealRef.current = null;
  }, [runId]);
  useEffect(() => {
    if (
      run === null ||
      isTerminalRunStatus(run.status) ||
      artifactsQuery.revealedId === null ||
      viewMode !== "theater" ||
      lastFocusedRevealRef.current === artifactsQuery.revealedId
    ) {
      return;
    }
    const artifact = artifactsQuery.artifacts.find(
      (item) => item.id === artifactsQuery.revealedId,
    );
    if (artifact === undefined) {
      return;
    }
    lastFocusedRevealRef.current = artifactsQuery.revealedId;
    // A new file must not move the reader away from selected loop history.
    if (focusNodeId !== null && isLoopHistoryNode(run, focusNodeId)) {
      return;
    }
    const preferredFocus = resolveStageFocusNodeId(
      conversationNodeIdRef.current,
      focusNodeId,
    );
    const stagePrimary = resolveTheaterFocus(run, preferredFocus).primaryId;
    if (
      !shouldStealFocusForArtifactReveal({
        conversationNodeId: conversationNodeIdRef.current,
        stagePrimaryId: stagePrimary,
        artifactNodeId: artifact.nodeId,
      })
    ) {
      return;
    }
    setFocusNodeId(artifact.nodeId);
  }, [
    run,
    focusNodeId,
    artifactsQuery.revealedId,
    artifactsQuery.artifacts,
    viewMode,
  ]);

  // Prime view once per selected run: pending/terminal -> Overview, live -> Theater.
  // Later status ticks must not steal Overview if the user chose it mid-run.
  const [primedRunId, setPrimedRunId] = useState<string | null>(null);
  if (run !== null && run.id === runId && primedRunId !== runId) {
    setPrimedRunId(runId);
    if (run.status === "running" || run.status === "awaiting_input") {
      setViewMode("theater");
    } else {
      setViewMode("overview");
    }
  }

  // A reminder opened one node of this run, or its result. Applied after priming so the primed
  // mode cannot override it, and consumed so a later visit to the run starts fresh.
  const nodeFocusRequest = useRunNodeFocusStore((state) => state.request);
  const [appliedNodeFocus, setAppliedNodeFocus] =
    useState<RunFocusRequest | null>(null);
  const [requestedRound, setRequestedRound] =
    useState<RunNodeFocusRequest | null>(null);
  const clearRequestedRound = useCallback(() => setRequestedRound(null), []);
  if (
    nodeFocusRequest !== null &&
    nodeFocusRequest !== appliedNodeFocus &&
    nodeFocusRequest.runId === runId &&
    run !== null &&
    run.id === runId &&
    primedRunId === runId
  ) {
    setAppliedNodeFocus(nodeFocusRequest);
    let toNode = nodeFocusRequest.view === "node" ? nodeFocusRequest : null;
    if (toNode?.nodeRunId !== undefined) {
      const located = locateNodeRun(run, toNode.nodeRunId);
      toNode =
        located?.nodeId === toNode.nodeId
          ? { ...toNode, round: located.round }
          : null;
    }
    const retiredAttempt = nodeFocusRequest.view === "node" && toNode === null;
    setRequestedRound(toNode);
    setConversationNodeId(null);
    // The result act owns the stage only while nothing is pinned.
    setFocusNodeId(toNode?.nodeId ?? null);
    if (toNode === null) setCompletionAdvanceFromNodeId(null);
    setOpenInspectorOnTheaterEnter(false);
    setViewMode(
      nodeFocusRequest.view === "overview" ||
        (retiredAttempt && !isTerminalRunStatus(run.status))
        ? "overview"
        : "theater",
    );
  }
  // Query data can be replaced before Theater consumes the request. Recheck the exact
  // attempt against the data that the stage would render.
  if (
    (nodeFocusRequest === null || nodeFocusRequest === appliedNodeFocus) &&
    requestedRound?.nodeRunId !== undefined &&
    run !== null &&
    requestedRound.runId === run.id &&
    locateNodeRun(run, requestedRound.nodeRunId)?.nodeId !==
      requestedRound.nodeId
  ) {
    setRequestedRound(null);
    setConversationNodeId(null);
    setFocusNodeId(null);
    setCompletionAdvanceFromNodeId(null);
    setViewMode(isTerminalRunStatus(run.status) ? "theater" : "overview");
  }
  useEffect(() => {
    if (appliedNodeFocus !== null) {
      useRunNodeFocusStore.getState().consume(appliedNodeFocus);
    }
  }, [appliedNodeFocus]);

  // Esc from Theater returns to Overview.
  useEffect(() => {
    if (viewMode !== "theater") {
      return;
    }
    function onKeyDown(event: KeyboardEvent): void {
      if (event.key !== "Escape" || event.defaultPrevented) {
        return;
      }
      setOpenInspectorOnTheaterEnter(false);
      setViewMode("overview");
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [viewMode]);

  const archived = runQuery.data?.workflowDeleted === true;
  const cancelTeardown = runQuery.data?.cancelTeardown;
  const canStart = !archived && run?.status === "pending";
  const canStop =
    run !== null &&
    (run.status === "running" || run.status === "awaiting_input");
  const canRunAgain =
    !archived && run !== null && isTerminalRunStatus(run.status);
  const canResume =
    !archived &&
    run !== null &&
    (run.status === "failed" || run.status === "cancelled");
  const resumeDisabled =
    cancelTeardown !== undefined ||
    (previewResume.data !== undefined &&
      previewResume.data.resumable === false);
  const previewResumeMutate = previewResume.mutate;
  useEffect(() => {
    if (!canResume || run === null || cancelTeardown !== undefined) {
      return;
    }
    previewResumeMutate({ runId: run.id });
  }, [canResume, run, previewResumeMutate, cancelTeardown]);
  const startNode =
    run?.definitionSnapshot.nodes.find((node) => node.data.kind === "start") ??
    null;
  const startVariables = startNode?.data.inputVariables ?? [];
  const runTone = run !== null ? runStatusTone(run.status) : null;
  const actionBusy =
    startRun.isPending ||
    updateRunInput.isPending ||
    cancelRun.isPending ||
    rerun.isPending;

  // Derive review context from the run's workspace ownership: runs launched inside
  // a Task worktree get `kind: "task"` (enabling branch/committed diff and task-scoped
  // file browsing); project-level runs use `kind: "project"`. The loading spinner gate
  // below waits for `tasksQuery` to settle before mounting `WorkspaceReviewLayout`, so
  // a cold start mounts once with its final context instead of remounting through `none`.
  const reviewContext = useMemo<WorkspaceReviewContext>(() => {
    const runProjectId = runQuery.data?.projectId ?? projectId;
    if (runProjectId === null || workspaceId === null) {
      return { kind: "none" };
    }
    if (runTask !== undefined) {
      return {
        kind: "task",
        taskId: runTask.id,
        projectId: runProjectId,
        workspaceId,
      };
    }
    // Without a task, Files reads the project's main checkout. Never route
    // run-relative paths there until its identity matches the run workspace.
    const main = workspaces.data?.find(
      (item) => item.projectId === runProjectId && item.kind === "main",
    );
    return {
      kind: "project",
      projectId: runProjectId,
      workspaceId,
      filesScope: workspaces.isPending
        ? "pending"
        : main?.id === workspaceId
          ? "ready"
          : "unavailable",
    };
  }, [
    projectId,
    runQuery.data?.projectId,
    runTask,
    workspaceId,
    workspaces.data,
    workspaces.isPending,
  ]);

  // If the run finishes while the stop dialog is open, dismiss it so Confirm
  // (which preventDefault + early-returns when !canStop) cannot leave a stuck modal.
  if (stopOpen && !canStop && !cancelRun.isPending) {
    setStopOpen(false);
  }

  function focusNode(nodeId: string): void {
    // Explicit path / carousel picks leave the session dock.
    if (conversationNodeId !== null && conversationNodeId !== nodeId) {
      setConversationNodeId(null);
    }
    setFocusNodeId(nodeId);
  }

  function focusNodeFromOverview(nodeId: string, round?: NodeRunRound): void {
    if (excludedNodeIds.includes(nodeId)) return;
    if (run && round)
      setRequestedRound({ view: "node", runId: run.id, nodeId, round });
    setConversationNodeId(null);
    setFocusNodeId(nodeId);
    const waiting =
      run !== null && run.nodeStates[nodeId]?.status === "awaiting_input";
    const stageWidth =
      stageAreaRef.current?.getBoundingClientRect().width ??
      Number.POSITIVE_INFINITY;
    // Narrow stages cannot host the act card and inspector without crushing the card.
    const wideEnoughForInspector =
      stageWidth >= NARROW_THEATER_INSPECTOR_AUTO_OPEN_WIDTH;
    enterTheater({
      openInspector: !waiting && wideEnoughForInspector,
    });
  }

  function enterTheater(options?: { openInspector?: boolean }): void {
    setOpenInspectorOnTheaterEnter(options?.openInspector === true);
    setViewMode("theater");
  }

  /**
   * Header Theater: keep an explicit path pin across Overview ↔ Theater.
   * A second header click while already on Theater (terminal + pin) returns
   * to the result act.
   */
  function enterTheaterFromHeader(): void {
    if (
      viewMode === "theater" &&
      run !== null &&
      isTerminalRunStatus(run.status) &&
      focusNodeId !== null
    ) {
      setFocusNodeId(null);
      setConversationNodeId(null);
      return;
    }
    enterTheater();
  }

  function clearPathFocus(): void {
    setFocusNodeId(null);
    setConversationNodeId(null);
  }

  /**
   * Surfaces a frozen-run start/restart failure. A missing local Skill keeps its exact frozen
   * catalog ID; distinguish a conflicting re-imported ID, an unreadable bound package, and
   * re-import recovery.
   */
  async function showRunActionError(
    error: unknown,
    title: string,
  ): Promise<void> {
    if (
      error instanceof RemoteContractError &&
      error.payload.code === "workflow_skill_not_found" &&
      error.payload.params.localSkillName !== undefined
    ) {
      const catalog = await skillsQuery.refetch();
      const skills =
        catalog.error === null
          ? (catalog.data?.skills ?? [])
          : (skillsQuery.data ?? []);
      const recovery = frozenLocalSkillRecovery(
        error.payload.params.skillId,
        error.payload.params.localSkillName,
        skills,
      );
      const workflowId = run?.definitionId;
      const nodeId = error.payload.params.nodeId;
      const differentLocalSkill = recovery === "different-local-id";
      const description =
        recovery === "read-failed"
          ? t("errors.workflow_local_skill_read_failed", error.payload.params)
          : [
              localizeContractError(error, t),
              differentLocalSkill
                ? t("workflowRun.resume.localSkillGuidance")
                : t("workflowRun.resume.localSkillReimportGuidance", {
                    name: error.payload.params.localSkillName,
                  }),
            ].join("\n");
      toast.error(title, {
        description,
        ...(workflowId === undefined || !differentLocalSkill
          ? {}
          : {
              action: {
                label: t("workflowRun.disambiguation.openEditor"),
                onClick: () => {
                  void openEditorForAmbiguity(workflowId, [nodeId]);
                },
              },
            }),
      });
      return;
    }
    showContractError(error, title);
  }

  /**
   * Applies the Start dialog's submitted values to whichever action opened it.
   *
   * A fresh pending run starts; a terminal run edits its input and restarts in place with the new
   * parameters. Restart keeps the run id, so the workspace selection must be preserved.
   */
  async function handleStartFromDialog(
    initialPrompt: string,
    variables: Record<string, unknown>,
  ): Promise<void> {
    if (run === null || (!canStart && !canRunAgain)) {
      return;
    }
    try {
      await updateRunInput.mutateAsync({
        runId: run.id,
        input: initialPrompt,
        variables,
      });
      if (canRunAgain) {
        await rerun.mutateAsync({ runId: run.id });
        clearRecovery(run.id);
        selectWorkflowRun(run.id, run.projectId);
      } else {
        await startRun.mutateAsync({
          runId: run.id,
        });
        enterTheater();
      }
      setStartOpen(false);
    } catch (error) {
      if (
        error instanceof RemoteContractError &&
        error.code === "workflow_script_origin_blocked"
      ) {
        setStartOpen(false);
        setScriptConfirmAction(canRunAgain ? "restart" : "start");
        return;
      }
      // The localized contract error names the exact Start variable (e.g. a required value
      // that is missing or a mistyped value), so surface it instead of a generic failure.
      await showRunActionError(
        error,
        canRunAgain
          ? t("workflowRun.rerunFailed")
          : t("workflowRun.startFailed"),
      );
    }
  }

  async function handleScriptConfirmed(): Promise<void> {
    if (run === null || scriptConfirmAction === null) {
      return;
    }
    const action = scriptConfirmAction;
    setScriptConfirmAction(null);
    try {
      if (action === "restart") {
        await rerun.mutateAsync({ runId: run.id });
        clearRecovery(run.id);
        selectWorkflowRun(run.id, run.projectId);
      } else {
        await startRun.mutateAsync({ runId: run.id });
        enterTheater();
      }
    } catch (error) {
      await showRunActionError(
        error,
        action === "restart"
          ? t("workflowRun.rerunFailed")
          : t("workflowRun.startFailed"),
      );
    }
  }

  async function handleConfirmStop(): Promise<void> {
    // Race: run may have reached a terminal status between open and confirm.
    if (run === null || !canStop) {
      setStopOpen(false);
      return;
    }
    try {
      await cancelRun.mutateAsync({
        runId: run.id,
      });
    } catch {
      toast.error(t("workflowRun.cancelFailed"));
    } finally {
      setStopOpen(false);
    }
  }

  return (
    <main
      id="main-content"
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      <header className="@container/run-toolbar flex h-12 shrink-0 items-center gap-2 border-b border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-3">
        {sidebarCollapsed && (
          <Button
            variant="ghost"
            size="icon"
            className="size-8"
            onClick={() => setSidebarCollapsed(false)}
            aria-label={t("sidebar.expand")}
          >
            <IconLayoutSidebarLeftExpand />
          </Button>
        )}
        <DragRegion className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <p className="min-w-0 truncate text-[13.5px] font-semibold tracking-[-0.01em] text-foreground">
              {run?.name ?? t("workflowRun.loading")}
            </p>
            {runTone ? (
              <RunStatusBadge
                status={run!.status}
                quiet
                className="inline-flex shrink-0"
              />
            ) : (
              <p className="truncate text-[11px] text-muted-foreground">
                {t("workflowRun.placeholderSubtitle")}
              </p>
            )}
          </div>
        </DragRegion>
        {run && run.status !== "pending" && (
          <RunDebugHistory key={`debug-history:${runId}`} runId={runId} />
        )}
        {runQuery.data && (
          <RunSessionIndex
            key={runId}
            runId={runId}
            executions={runQuery.data.sessionExecutions ?? []}
          />
        )}

        <div
          className="flex shrink-0 items-center gap-1.5"
          role="group"
          aria-label={t("workflowRun.viewMode.label")}
        >
          <div className="inline-flex items-center rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-0.5">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className={
                viewMode === "theater"
                  ? "h-7 gap-1.5 rounded-[var(--wf-radius-chip)] bg-[var(--wf-surface-card)] px-2.5 text-xs font-medium text-foreground shadow-xs hover:bg-[var(--wf-surface-card)]"
                  : "h-7 gap-1.5 rounded-[var(--wf-radius-chip)] px-2.5 text-xs font-medium text-muted-foreground hover:bg-transparent hover:text-foreground"
              }
              aria-pressed={viewMode === "theater"}
              onClick={() => enterTheaterFromHeader()}
            >
              <IconTheater className="size-3.5" />
              {t("workflowRun.viewMode.theater")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className={
                viewMode === "overview"
                  ? "h-7 gap-1.5 rounded-[var(--wf-radius-chip)] bg-[var(--wf-surface-card)] px-2.5 text-xs font-medium text-foreground shadow-xs hover:bg-[var(--wf-surface-card)]"
                  : "h-7 gap-1.5 rounded-[var(--wf-radius-chip)] px-2.5 text-xs font-medium text-muted-foreground hover:bg-transparent hover:text-foreground"
              }
              aria-pressed={viewMode === "overview"}
              onClick={() => {
                setOpenInspectorOnTheaterEnter(false);
                setViewMode("overview");
                if (viewMode === "overview") {
                  stageFold.remember();
                  setOverviewFitRequestKey((key) => key + 1);
                }
              }}
            >
              <IconMap className="size-3.5" />
              {t("workflowRun.viewMode.overview")}
            </Button>
          </div>
          {canStart && run && (
            <Button
              type="button"
              size="sm"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={actionBusy}
              onClick={() => setStartOpen(true)}
            >
              {startRun.isPending ? (
                <Spinner className="size-3.5" />
              ) : (
                <IconPlayerPlay className="size-3.5" />
              )}
              {t("workflowRun.startAction")}
            </Button>
          )}
          {canStop && run && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={actionBusy}
              onClick={() => setStopOpen(true)}
            >
              <IconPlayerStop className="size-3.5" />
              {t("workflowRun.stopAction")}
            </Button>
          )}
          {canRunAgain && run && (
            <Button
              type="button"
              size="sm"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={actionBusy || cancelTeardown !== undefined}
              onClick={() => setStartOpen(true)}
            >
              {rerun.isPending ? (
                <Spinner className="size-3.5" />
              ) : (
                <IconPlayerPlay className="size-3.5" />
              )}
              {t("workflowRun.runAgainAction")}
            </Button>
          )}
          {recovery && run && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-7 px-2.5 text-xs"
              disabled={cancelTeardown !== undefined}
              onClick={() => setRecoveryOpen(true)}
            >
              {t("workflowRun.recovery.action")}
            </Button>
          )}
          {canResume && run && (
            <TooltipProvider>
              <Tooltip disabled={!resumeDisabled}>
                <TooltipTrigger render={<span className="inline-flex" />}>
                  <Button
                    type="button"
                    size="sm"
                    className="h-7 gap-1.5 px-2.5 text-xs"
                    disabled={actionBusy || resumeDisabled}
                    onClick={() => setResumeOpen(true)}
                  >
                    <IconPlayerPlay className="size-3.5" />
                    {t("workflowRun.resumeFromFailure")}
                  </Button>
                </TooltipTrigger>
                {resumeDisabled ? (
                  <TooltipContent>
                    {t(
                      cancelTeardown === "stopping"
                        ? "errors.workflow_run_cancel_teardown_pending"
                        : cancelTeardown === "stopUnconfirmed"
                          ? "errors.workflow_run_cancel_teardown_unconfirmed"
                          : "workflowRun.resume.reason.not_resumable",
                    )}
                  </TooltipContent>
                ) : null}
              </Tooltip>
            </TooltipProvider>
          )}
        </div>
        <LocationActionsButton workspaceId={workspaceId} />
        <WindowControls />
      </header>
      {cancelTeardown !== undefined && (
        <p
          role="status"
          className="border-b border-amber-500/25 bg-amber-500/[0.06] px-4 py-1.5 text-xs text-amber-900 dark:text-amber-200"
        >
          {t(
            cancelTeardown === "stopping"
              ? "errors.workflow_run_cancel_teardown_pending"
              : "errors.workflow_run_cancel_teardown_unconfirmed",
          )}
        </p>
      )}
      {unrecognizedNodes.length > 0 && (
        <p
          role="status"
          className="border-b border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-4 py-1.5 text-xs text-muted-foreground"
        >
          {t("workflowRun.unrecognizedNodes", {
            count: unrecognizedNodes.length,
            kinds: unrecognizedKinds,
          })}
        </p>
      )}

      {(runQuery.isLoading && run === null) ||
      // A nested chat may retry a failed task query on mount. Keep its editor
      // mounted while retrying or the next remount starts the same retry again.
      (run !== null &&
        workspaceId !== null &&
        tasksQuery.isPending &&
        !tasksQuery.isFetched) ? (
        <div className="flex flex-1 items-center justify-center gap-2 text-sm text-muted-foreground">
          <Spinner className="size-4" />
          {t("workflowRun.loading")}
        </div>
      ) : run === null ? (
        <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
          {t("workflowRun.missing")}
        </div>
      ) : (
        <WorkspaceReviewLayout
          key={runId}
          context={reviewContext}
          onOpenChange={setReviewPanelOpen}
          preserveWorkspaceOnReviewOpen
        >
          <div
            ref={stageAreaRef}
            className="flex min-h-0 min-w-0 flex-1 flex-col"
          >
            {viewMode === "theater" ? (
              <RunChatWorkspace.Provider value={reviewContext}>
                <RunTheater
                  run={run}
                  archived={archived}
                  focusNodeId={stageFocusNodeId}
                  requestedRound={requestedRound}
                  onRequestedRoundApplied={clearRequestedRound}
                  onFocusNode={focusNode}
                  onClearFocus={clearPathFocus}
                  changedFileCount={changedFileCount}
                  artifacts={artifactsQuery.artifacts}
                  conversationByNodeId={artifactsQuery.conversationByNodeId}
                  revealedArtifactId={artifactsQuery.revealedId}
                  openInspectorOnMount={openInspectorOnTheaterEnter}
                  onOpenInspectorOnMountConsumed={() => {
                    setOpenInspectorOnTheaterEnter(false);
                  }}
                  reviewPanelOpen={reviewPanelOpen}
                  reserveReviewControls={
                    reviewContext.kind !== "none" && !reviewPanelOpen
                  }
                  sessionConversationNodeId={conversationNodeId}
                  onSessionConversationNodeIdChange={
                    setSessionConversationNodeId
                  }
                  onNodeCompleted={setCompletionAdvanceFromNodeId}
                  onShowOverview={() => {
                    setOpenInspectorOnTheaterEnter(false);
                    setViewMode("overview");
                  }}
                />
              </RunChatWorkspace.Provider>
            ) : (
              <WorkflowMembershipProvider unusedNodeIds={excludedNodeIds}>
                <RunOverviewCanvas
                  stageFold={stageFold}
                  run={fullRun ?? run}
                  progressRun={run}
                  focusedNodeId={stageFocusNodeId}
                  onFocusNode={focusNodeFromOverview}
                  artifacts={artifactsQuery.artifacts}
                  fitRequestKey={overviewFitRequestKey}
                  reserveReviewControls={
                    reviewContext.kind !== "none" && !reviewPanelOpen
                  }
                />
              </WorkflowMembershipProvider>
            )}
          </div>
        </WorkspaceReviewLayout>
      )}

      <AlertDialog open={stopOpen} onOpenChange={setStopOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("workflowRun.stopTitle")}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("workflowRun.stopDescription", {
                name: run?.name ?? "",
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={cancelRun.isPending}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={cancelRun.isPending || !canStop}
              onClick={(event) => {
                event.preventDefault();
                void handleConfirmStop();
              }}
            >
              {cancelRun.isPending
                ? t("workflowRun.stopping")
                : t("workflowRun.stopConfirmAction")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {!archived && run !== null && (
        <WorkflowRunStartDialog
          open={startOpen}
          runName={run.name}
          initialPrompt={startNode?.data.input ?? run.kickoffInput ?? ""}
          variables={startVariables}
          busy={
            updateRunInput.isPending || startRun.isPending || rerun.isPending
          }
          onOpenChange={setStartOpen}
          onStart={handleStartFromDialog}
        />
      )}
      {run !== null && (resumeOpen || !archived) && (
        <ResumeRunDialog
          open={resumeOpen}
          runId={run.id}
          workflowId={run.definitionId}
          onOpenChange={setResumeOpen}
          onResumed={(activePrompt) => {
            clearRecovery(run.id);
            if (activePrompt) selectWorkflowRun(run.id, run.projectId);
          }}
          onRecoveryAvailable={(checkpoint, error, openPrompt) => {
            recordRecovery(run.id, { checkpoint, error });
            if (openPrompt) setRecoveryOpen(true);
          }}
        />
      )}
      {recovery && recoveryOpen && (
        <RollbackRecoveryDialog
          key={`${runId}:${recovery.checkpoint}`}
          runId={runId}
          checkpoint={recovery.checkpoint}
          resumeError={recovery.error}
          onClose={(completed) => {
            setRecoveryOpen(false);
            if (completed) {
              clearRecovery(runId);
              if (workspaceId)
                void refreshWorkspaceReview(queryClient, workspaceId);
            }
          }}
        />
      )}
      {!archived && run !== null && (
        <ScriptConfirmationDialog
          open={scriptConfirmAction !== null}
          runId={run.id}
          intent={scriptConfirmAction ?? undefined}
          onOpenChange={(open) => {
            if (!open) setScriptConfirmAction(null);
          }}
          onConfirmed={handleScriptConfirmed}
        />
      )}
    </main>
  );
}

/** Collects every node state snapshot projected on a run, including iteration/loop rounds. */
function allRunNodeStates(run: GraphWorkflowRun): GraphWorkflowNodeState[] {
  const states: GraphWorkflowNodeState[] = Object.values(run.nodeStates);
  if (run.roundStates !== undefined) {
    for (const rounds of Object.values(run.roundStates)) {
      states.push(...rounds);
    }
  }
  for (const round of run.rounds ?? []) {
    states.push(...Object.values(round.nodeStates));
  }
  return states;
}

/** Counts distinct workspace-relative paths recorded in node `fileChanges` across the run. */
function countRunChangedFiles(run: GraphWorkflowRun | null): number {
  if (run === null) return 0;
  const paths = new Set<string>();
  for (const state of allRunNodeStates(run)) {
    for (const file of state.fileChanges ?? []) {
      paths.add(file.path);
    }
  }
  return paths.size;
}

/** Stable progress fingerprint used to refresh workspace diff caches after background node changes. */
function runDiffProgressSignature(run: GraphWorkflowRun): string {
  const nodeParts = Object.entries(run.nodeStates)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([nodeId, state]) => nodeStateDiffSignature(nodeId, state));
  const roundParts = Object.entries(run.roundStates ?? {})
    .sort(([a], [b]) => a.localeCompare(b))
    .flatMap(([nodeId, states]) =>
      states.map((state, index) =>
        nodeStateDiffSignature(`${nodeId}#${state.iteration ?? index}`, state),
      ),
    );
  const loopParts = (run.rounds ?? [])
    .flatMap((round) =>
      Object.entries(round.nodeStates).map(([nodeId, state]) =>
        nodeStateDiffSignature(`${round.id}#${nodeId}`, state),
      ),
    )
    .sort();
  return `${run.status}|${nodeParts.join(";")}|${roundParts.join(";")}|${loopParts.join(
    ";",
  )}`;
}

function nodeStateDiffSignature(
  key: string,
  state: GraphWorkflowNodeState,
): string {
  const files = (state.fileChanges ?? [])
    .map((file) => `${file.path}:+${file.additions}-${file.deletions}`)
    .sort()
    .join(",");
  return `${key}:${state.nodeRunId ?? ""}:${state.status}:${files}`;
}
