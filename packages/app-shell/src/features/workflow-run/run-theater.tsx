import { StageProvider } from "../workflow-editor/workflow-stage-navigation";
import { isTerminalRunStatus, memberLoopId } from "@ora/workflow-runtime";
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { Badge, cn } from "@ora/ui";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import { useUpdateWorkflowRunInput } from "../../state/data/workflow-runs";
import {
  useRunNodeFocusStore,
  type RunNodeFocusRequest,
} from "../../state/stores/run-node-focus-store";
import { filterArtifacts, latestArtifact } from "./artifact-filter";
import {
  projectLoopRoundNodeStates,
  selectedLoopRound,
  type LoopRoundSelection,
} from "./loop-round-state";
import {
  iterationItemIndices,
  iterationTotalRounds,
  pendingDebugPosition,
} from "./run-debug-position";
import { RunActInspector } from "./run-act-inspector";
import { RunResultAct } from "./run-result-act";
import { RunLoopStage } from "./run-loop-stage";
import { RunTheaterActCard } from "./run-theater-act-card";
import { RunTheaterParallelStage } from "./run-theater-parallel-stage";
import { RunTheaterPathRail } from "./run-theater-path-rail";
import { RunTheaterRegionContext } from "./run-theater-region-context";
import {
  projectRunPathStructure,
  type RunPathRegionStage,
} from "./run-path-structure";
import { resolveTheaterFocus } from "./run-focus";
import { directSuccessorNodeTitles } from "./run-node-completion";
import { downstreamReferencesNodeHandoff } from "./run-handoff-reference";
import { isNodeWorking } from "./run-status-style";
import {
  animateOverlayWidth,
  cancelOverlayWidthAnimation,
} from "./theater-overlay-motion";
import { useTheaterHitl } from "./use-theater-hitl";
import {
  DEFAULT_INSPECTOR_WIDTH,
  MIN_INSPECTOR_WIDTH,
  fitInspectorWidth,
} from "./run-theater-inspector-layout";
import type {
  GraphWorkflowRun,
  WorkflowArtifact,
  WorkflowNodeConversationItem,
} from "@ora/workflow-runtime";
import "./theater-motion.css";

const INSPECTOR_COLLAPSE_THRESHOLD = 180;
const INSPECTOR_FADE_START = 120;
const PANEL_SETTLE_DURATION = 180;

interface RunTheaterProps {
  archived?: boolean;
  run: GraphWorkflowRun;
  focusNodeId: string | null;
  onFocusNode: (nodeId: string) => void;
  /** Clears path pin so the terminal result act can own the stage. */
  onClearFocus?: () => void;
  /** Total files the run-task worktree changed, shown on the terminal result act. */
  changedFileCount?: number;
  artifacts: WorkflowArtifact[];
  conversationByNodeId: Map<string, WorkflowNodeConversationItem[]>;
  revealedArtifactId: string | null;
  /** Opens the companion rail once when seeded (Overview → Theater enter). */
  openInspectorOnMount?: boolean;
  /** Clears the one-shot mount flag after the rail has been requested (or skipped). */
  onOpenInspectorOnMountConsumed?: () => void;
  /**
   * When Changes/Files is open, suppress *automatic* inspector opens (seeded
   * mount, artifact reveal). Intentional node-detail actions still open the rail so
   * Diff and the inspector can coexist on the stage.
   */
  reviewPanelOpen?: boolean;
  /** True when the floating Changes/Files pill sits over the top-right corner of the rail. */
  reserveReviewControls?: boolean;
  /** Result act CTA — return to Overview path map. */
  onShowOverview: () => void;
  /** Which node's session dock is open — lifted across Overview remounts. */
  sessionConversationNodeId?: string | null;
  onSessionConversationNodeIdChange?: (nodeId: string | null) => void;
  /** Reports a completed interactive node so the workspace can follow its successor. */
  onNodeCompleted?: (nodeId: string) => void;
  /**
   * A node a reminder asked to open, with the container round to show. A named round is applied
   * once it is in `run`; a `null` one drops the round picked earlier, so the container shows its
   * default again. Either is then reported through `onRequestedRoundApplied`.
   */
  requestedRound?: RunNodeFocusRequest | null;
  onRequestedRoundApplied?: () => void;
}

/**
 * Focused act stage + path rail + overlay companion inspector.
 * HITL lives in `useTheaterHitl`; path chrome in `RunTheaterPathRail`.
 * Terminal + no path pin → result act. Esc (workspace) returns to Overview.
 */
export function RunTheater({
  run,
  archived = false,
  focusNodeId,
  onFocusNode,
  onClearFocus,
  changedFileCount = 0,
  artifacts,
  conversationByNodeId,
  revealedArtifactId,
  openInspectorOnMount = false,
  onOpenInspectorOnMountConsumed,
  reviewPanelOpen = false,
  reserveReviewControls = false,
  onShowOverview,
  sessionConversationNodeId = null,
  onSessionConversationNodeIdChange,
  onNodeCompleted,
  requestedRound = null,
  onRequestedRoundApplied,
}: RunTheaterProps) {
  const { t } = useTranslation();
  const updateInput = useUpdateWorkflowRunInput();
  const showContractError = useContractErrorToast();
  // Local draft of the Start input while the user edits it. Committed to the run's
  // kickoff input only by the explicit save action, so per-keystroke refetches cannot clobber
  // an in-progress edit or fire one mutation per character.
  const [instructionDraft, setInstructionDraft] = useState<string | null>(null);
  /** Theater round viewer: the round of the focused region node being inspected. */
  const [selectedRound, setSelectedRound] = useState<number | null>(null);
  const [variableDraft, setVariableDraft] = useState<Record<
    string,
    unknown
  > | null>(null);
  const inspectorAnimationRef = useRef<number | null>(null);
  const inspectorWidthRef = useRef(DEFAULT_INSPECTOR_WIDTH);
  const inspectorCurrentWidthRef = useRef(0);
  /**
   * The user's intended open state. Animation frames keep the visible width
   * above zero while the rail is closing, so width re-fits must follow this
   * intent instead of the in-flight frame width.
   */
  const inspectorOpenIntentRef = useRef(false);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const stageWidthRef = useRef(0);
  /** Last measured stage width already applied to an open rail, so each change settles once. */
  const fittedStageWidthRef = useRef(0);
  const [stageWidth, setStageWidth] = useState(0);
  const resizeDragRef = useRef<{ startX: number; startWidth: number } | null>(
    null,
  );
  const [debugSessionOpen, setDebugSessionOpen] = useState(false);
  const [inspectorCollapsed, setInspectorCollapsed] = useState(true);
  const [inspectorVisualWidth, setInspectorVisualWidth] = useState(0);
  const pathScrollOpenSigRef = useRef<string>("");
  const pathRailRef = useRef<HTMLDivElement | null>(null);
  const [loopRoundSelection, setLoopRoundSelection] =
    useState<LoopRoundSelection>({});
  const [loopResultId, setLoopResultId] = useState<string | null>(null);
  const [loopRoundSelectionRunId, setLoopRoundSelectionRunId] = useState(
    run.id,
  );
  if (loopRoundSelectionRunId !== run.id) {
    setLoopRoundSelectionRunId(run.id);
    setLoopRoundSelection({});
    setLoopResultId(null);
  }
  // The round can trail the request: the run view may still hold a read from before it began.
  const requested = requestedRound?.runId === run.id ? requestedRound : null;
  const requestedLoopRoundId =
    requested?.round?.kind === "loop" ? requested.round.roundId : null;
  const requestedLoopRound = run.rounds?.find(
    (round) => round.id === requestedLoopRoundId,
  );
  if (
    requestedLoopRound !== undefined &&
    loopRoundSelection[requestedLoopRound.parentLoopNodeId] !==
      requestedLoopRound.id
  ) {
    setLoopRoundSelection((current) => ({
      ...current,
      [requestedLoopRound.parentLoopNodeId]: requestedLoopRound.id,
    }));
    setLoopResultId(null);
  }

  // Applied once per request, so a round picked after it is kept.
  const [defaultedRequest, setDefaultedRequest] =
    useState<RunNodeFocusRequest | null>(null);
  const requestedDefaultRound = requested !== null && requested.round === null;
  if (requestedDefaultRound && requested !== defaultedRequest) {
    setDefaultedRequest(requested);
    setSelectedRound(null);
    const loopId = memberLoopId(run, requested.nodeId) ?? requested.nodeId;
    setLoopRoundSelection((current) => {
      const next = { ...current };
      delete next[loopId];
      return next;
    });
    setLoopResultId(null);
  }

  const visibleNodeStates = useMemo(
    () => projectLoopRoundNodeStates(run, loopRoundSelection),
    [run, loopRoundSelection],
  );
  const visibleRun = useMemo(
    () => ({ ...run, nodeStates: visibleNodeStates }),
    [run, visibleNodeStates],
  );
  const nodeById = useMemo(
    () => new Map(run.definitionSnapshot.nodes.map((node) => [node.id, node])),
    [run.definitionSnapshot.nodes],
  );
  // The parked step card names the direct next step; empty means this is the last step.
  const nextNodeTitlesByNodeId = useMemo(
    () => directSuccessorNodeTitles(run),
    [run],
  );
  const handoffReferencedByDownstream = useMemo(() => {
    const referenced: Record<string, boolean> = {};
    for (const node of run.definitionSnapshot.nodes) {
      if (node.data.kind === "agent") {
        referenced[node.id] = downstreamReferencesNodeHandoff(run, node.id);
      }
    }
    return referenced;
  }, [run]);
  const pathStructure = useMemo(
    () => projectRunPathStructure(run.definitionSnapshot),
    [run.definitionSnapshot],
  );

  const focus = useMemo(
    () => resolveTheaterFocus(visibleRun, focusNodeId),
    [visibleRun, focusNodeId],
  );
  const primaryId = focus.primaryId;
  const primaryNode = primaryId === null ? undefined : nodeById.get(primaryId);
  const primaryLoopId =
    primaryNode?.data.kind === "loop"
      ? primaryNode.id
      : nodeById.get(
            primaryNode?.data.containerId ?? primaryNode?.parentId ?? "",
          )?.data.kind === "loop"
        ? (primaryNode?.data.containerId ?? primaryNode?.parentId ?? null)
        : null;
  const primaryLoopRound =
    primaryLoopId === null
      ? undefined
      : selectedLoopRound(run, primaryLoopId, loopRoundSelection);
  /** Entering a container always returns to round one; member focus preserves its scope. */
  function focusPathNode(nodeId: string) {
    if (nodeById.get(nodeId)?.data.kind === "loop") {
      setLoopRoundSelection((current) => {
        const next = { ...current };
        delete next[nodeId];
        return next;
      });
    }
    setLoopResultId(null);
    onFocusNode(nodeId);
  }
  function selectLoopRound(roundId: string) {
    if (primaryLoopId === null) return;
    setLoopRoundSelection((current) => ({
      ...current,
      [primaryLoopId]: roundId,
    }));
    setLoopResultId(null);
  }
  const primaryRegionId =
    (primaryNode?.parentId !== undefined &&
    nodeById.get(primaryNode.parentId)?.data.kind === "iteration"
      ? primaryNode.parentId
      : undefined) ??
    (primaryNode?.data.kind === "iteration" ? primaryNode.id : null);
  const primaryRegion =
    primaryNode?.parentId === undefined
      ? null
      : (pathStructure.find(
          (stage): stage is RunPathRegionStage =>
            stage.type === "region" && stage.nodeId === primaryNode.parentId,
        ) ?? null);
  const primaryRegionNode =
    primaryRegion === null ? undefined : nodeById.get(primaryRegion.nodeId);
  const primaryRegionPhase = primaryRegion?.phases.find((phase) =>
    phase.nodeIds.includes(primaryId ?? ""),
  );
  const primaryRegionPeerIndex =
    primaryRegionPhase?.nodeIds.indexOf(primaryId ?? "") ?? -1;
  const parallel = focus.activeIds.length > 1;
  const parallelCarouselFocus =
    primaryId !== null &&
    parallel &&
    focus.activeIds.length > 1 &&
    focus.activeIds.includes(primaryId) &&
    primaryNode?.parentId === undefined;
  const showParallelCarousel = parallelCarouselFocus;
  const showResultAct = isTerminalRunStatus(run.status) && focusNodeId === null;

  // Publishes what the stage shows, so a reminder for it stays silent while the user looks at
  // it: an auto-followed node as much as a pinned one, and for a loop member only the round on
  // screen. The result act shows no node.
  const stagedNodeId = showResultAct ? null : primaryId;
  const stagedRoundId =
    primaryLoopId !== null && primaryLoopId !== primaryId
      ? (primaryLoopRound?.id ?? null)
      : null;

  const {
    openHitls,
    primaryHasHitl,
    hitlExpanded,
    hitlComposer,
    renderHitlComposer,
    expandHitlForRequest,
    collapseHitl,
  } = useTheaterHitl({
    run: visibleRun,
    focusNodeId,
    primaryId,
    onFocusNode,
  });

  // Scroll path rail when the open-gate set changes — not on every primary tick.
  useEffect(() => {
    const requestSig = openHitls
      .map((item) => item.id)
      .sort()
      .join("|");
    const openSig = requestSig === "" ? "" : `${run.id}:${requestSig}`;
    if (openSig === "" || openSig === pathScrollOpenSigRef.current) {
      return;
    }
    pathScrollOpenSigRef.current = openSig;
    const targetId = openHitls.some((item) => item.nodeId === primaryId)
      ? primaryId
      : (openHitls[0]?.nodeId ?? primaryId);
    if (targetId === null || pathRailRef.current === null) {
      return;
    }
    const chip = pathRailRef.current.querySelector(
      `[data-path-node="${CSS.escape(targetId)}"]`,
    );
    if (chip instanceof HTMLElement) {
      chip.scrollIntoView({
        behavior: "smooth",
        inline: "nearest",
        block: "nearest",
      });
    }
  }, [openHitls, primaryId, run.id]);

  const primaryState =
    primaryId !== null ? visibleNodeStates[primaryId] : undefined;
  const primaryRounds =
    primaryId !== null ? (run.roundStates?.[primaryId] ?? []) : [];
  const regionRoundNumbers = useMemo(() => {
    if (primaryRegionId === null) return [];
    const members = run.definitionSnapshot.nodes.filter(
      (node) => node.parentId === primaryRegionId,
    );
    return iterationItemIndices(
      run,
      primaryRegionId,
      members.map((node) => node.id),
    );
  }, [primaryRegionId, run]);
  // Round selection belongs to the region, not an individual member. Sibling switches therefore
  // preserve the round while leaving/re-entering the region resumes automatic latest-round follow.
  const regionSelectionKey = `${run.id}:${primaryRegionId ?? "outer"}`;
  const [roundRegionKey, setRoundRegionKey] = useState(regionSelectionKey);
  if (regionSelectionKey !== roundRegionKey) {
    setRoundRegionKey(regionSelectionKey);
    setSelectedRound(null);
  }
  const requestedIteration =
    requested?.round?.kind === "iteration" &&
    requested.nodeId === primaryId &&
    regionRoundNumbers.includes(requested.round.iteration)
      ? requested.round.iteration
      : null;
  if (
    requestedIteration !== null &&
    regionSelectionKey === roundRegionKey &&
    selectedRound !== requestedIteration
  ) {
    setSelectedRound(requestedIteration);
  }
  const requestedRoundApplied =
    requestedDefaultRound ||
    requestedLoopRound !== undefined ||
    requestedIteration !== null;
  useEffect(() => {
    if (requestedRoundApplied) onRequestedRoundApplied?.();
  }, [requestedRound, requestedRoundApplied, onRequestedRoundApplied]);
  const regionSelectedRound =
    regionSelectionKey === roundRegionKey ? selectedRound : null;
  const effectiveRegionRound =
    primaryRegionId === null
      ? null
      : (regionSelectedRound ??
        regionRoundNumbers[regionRoundNumbers.length - 1] ??
        null);
  const selectedPrimaryRound =
    primaryNode?.parentId !== undefined && effectiveRegionRound !== null
      ? primaryRounds.find((round) => round.iteration === effectiveRegionRound)
      : undefined;
  const primaryDisplayState =
    primaryNode?.parentId !== undefined && effectiveRegionRound !== null
      ? (selectedPrimaryRound ?? {
          status: "inactive" as const,
          iteration: effectiveRegionRound,
        })
      : primaryState;
  const stagedBlockedNodeRunId =
    primaryDisplayState?.status === "task_blocked" ||
    primaryDisplayState?.status === "awaiting_input"
      ? primaryDisplayState.nodeRunId
      : undefined;
  useEffect(() => {
    if (stagedNodeId === null) return;
    const staged = {
      runId: run.id,
      nodeId: stagedNodeId,
      roundId: stagedRoundId,
      ...(stagedBlockedNodeRunId !== undefined && {
        blockedNodeRunId: stagedBlockedNodeRunId,
      }),
    };
    useRunNodeFocusStore.getState().stage(staged);
    return () => useRunNodeFocusStore.getState().unstage(staged);
  }, [run.id, stagedNodeId, stagedRoundId, stagedBlockedNodeRunId]);
  // The Start input is editable whenever the run is not executing — a not-started pending
  // run or any terminal run — so the kickoff input can be changed before a restart re-runs it.
  const isEditableStart =
    !archived &&
    (run.status === "pending" || isTerminalRunStatus(run.status)) &&
    primaryNode?.data?.kind === "start";

  // Drop an uncommitted draft the moment the run leaves pending (or the run switches) so a stale
  // draft cannot reappear on the start node after a restart. Implemented as a render-time reset
  // keyed on the last pending lifecycle state instead of an effect to avoid a cascading render.
  const [draftPendingKey, setDraftPendingKey] = useState("");
  const nextDraftPendingKey = run.status === "pending" ? run.id : "";
  if (nextDraftPendingKey !== draftPendingKey) {
    setDraftPendingKey(nextDraftPendingKey);
    setInstructionDraft(null);
    setVariableDraft(null);
  }
  const primaryArtifacts = useMemo(
    () =>
      primaryId === null ||
      (primaryLoopId !== null && primaryId !== primaryLoopId)
        ? []
        : filterArtifacts(artifacts, { type: "node", nodeId: primaryId }),
    [artifacts, primaryId, primaryLoopId],
  );
  const primaryRealConversation = primaryDisplayState?.conversation;
  const primaryConversation = useMemo(() => {
    if (
      primaryLoopId !== null ||
      (primaryNode?.parentId !== undefined && effectiveRegionRound !== null)
    ) {
      // Region history is round-scoped. Falling back to the node-level projection here would
      // silently show another round's session when this member did not execute in the selection.
      return primaryRealConversation ?? [];
    }
    // The real adapter projects the node's conversation from its run output; the mock
    // runtime provides it through the live snapshot instead.
    const mockItems =
      primaryId === null ? [] : (conversationByNodeId.get(primaryId) ?? []);
    return primaryRealConversation != null && primaryRealConversation.length > 0
      ? primaryRealConversation
      : mockItems;
  }, [
    primaryId,
    primaryLoopId,
    primaryNode?.parentId,
    effectiveRegionRound,
    conversationByNodeId,
    primaryRealConversation,
  ]);
  const artifactCountByNode = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const artifact of artifacts) {
      counts[artifact.nodeId] = (counts[artifact.nodeId] ?? 0) + 1;
    }
    return counts;
  }, [artifacts]);
  const parallelActs = useMemo(() => {
    if (!parallel) {
      return [];
    }
    return focus.activeIds.flatMap((nodeId) => {
      const node = nodeById.get(nodeId);
      const state = visibleNodeStates[nodeId];
      if (node === undefined || state === undefined) {
        return [];
      }
      return [
        {
          nodeId,
          data: node.data,
          state,
          artifactCount: artifactCountByNode[nodeId] ?? 0,
          nextNodeTitles: nextNodeTitlesByNodeId[nodeId] ?? [],
          downstreamReferencesHandoff:
            handoffReferencedByDownstream[nodeId] ?? false,
          conversation:
            state.conversation != null && state.conversation.length > 0
              ? state.conversation
              : (conversationByNodeId.get(nodeId) ?? []),
        },
      ];
    });
  }, [
    parallel,
    focus.activeIds,
    nodeById,
    visibleNodeStates,
    artifactCountByNode,
    conversationByNodeId,
    nextNodeTitlesByNodeId,
    handoffReferencedByDownstream,
  ]);

  useEffect(() => {
    return () => cancelOverlayWidthAnimation(inspectorAnimationRef);
  }, []);

  // Enforce the stage floor against the theater's real column width, so the
  // inspector follows window, sidebar, and review-panel changes without a
  // hardcoded window breakpoint.
  useEffect(() => {
    const stage = stageRef.current;
    if (stage === null || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.target !== stage) {
          continue;
        }
        const next = Math.max(0, Math.round(entry.contentRect.width));
        if (next === stageWidthRef.current) {
          continue;
        }
        stageWidthRef.current = next;
        setStageWidth(next);
      }
    });
    observer.observe(stage);
    return () => observer.disconnect();
  }, []);

  // Re-fit the open rail whenever the shared column changes: it clamps to the
  // room above the stage floor, or yields entirely when even its minimum width
  // no longer fits. Collapsed rails stay closed; only an explicit open reopens.
  useEffect(() => {
    if (stageWidth <= 0 || stageWidth === fittedStageWidthRef.current) {
      return;
    }
    fittedStageWidthRef.current = stageWidth;
    if (!inspectorOpenIntentRef.current) {
      return;
    }
    const current = inspectorCurrentWidthRef.current;
    const target = fitInspectorWidth(inspectorWidthRef.current, stageWidth);
    if (target < MIN_INSPECTOR_WIDTH) {
      // No room left: the rail yields and stays closed until reopened.
      inspectorOpenIntentRef.current = false;
    }
    if (Math.abs(target - current) < 1) {
      return;
    }
    animateOverlayWidth({
      animationRef: inspectorAnimationRef,
      duration: PANEL_SETTLE_DURATION,
      fromWidth: current,
      onCollapsed: () => setInspectorCollapsed(true),
      onFrame: (width) => applyInspectorWidth(width),
      targetWidth: target,
    });
  }, [stageWidth]);

  function applyInspectorWidth(width: number, recordPreferred = false): void {
    const next = fitInspectorWidth(width, stageWidthRef.current);
    inspectorCurrentWidthRef.current = next;
    setInspectorVisualWidth(next);
    setInspectorCollapsed(next < 1);
    if (recordPreferred && next >= MIN_INSPECTOR_WIDTH) {
      inspectorWidthRef.current = next;
    }
  }

  /**
   * Opens the act inspector. Automatic triggers stay quiet while Diff/Files is
   * open; explicit user actions open the rail beside an open Diff as long as the
   * stage keeps its readable floor. When no usable width remains, the rail yields.
   */
  function openInspector(reason: "automatic" | "user"): void {
    if (reason === "automatic" && reviewPanelOpen) {
      return;
    }
    const targetWidth = fitInspectorWidth(
      inspectorWidthRef.current,
      stageWidthRef.current,
    );
    if (targetWidth < MIN_INSPECTOR_WIDTH) {
      return;
    }
    // Only fold an expanded HITL once the rail is certain to take its place.
    if (hitlExpanded) {
      collapseHitl();
    }
    inspectorOpenIntentRef.current = true;
    setInspectorCollapsed(false);
    animateOverlayWidth({
      animationRef: inspectorAnimationRef,
      duration: PANEL_SETTLE_DURATION,
      fromWidth: inspectorCurrentWidthRef.current,
      onCollapsed: () => setInspectorCollapsed(true),
      onFrame: (width) => applyInspectorWidth(width),
      targetWidth,
    });
  }

  function closeInspector(): void {
    inspectorOpenIntentRef.current = false;
    animateOverlayWidth({
      animationRef: inspectorAnimationRef,
      duration: PANEL_SETTLE_DURATION,
      fromWidth: inspectorCurrentWidthRef.current,
      onCollapsed: () => setInspectorCollapsed(true),
      onFrame: (width) => applyInspectorWidth(width),
      targetWidth: 0,
    });
  }

  /** Uses the card's persistent header control as the single inspector toggle. */
  function toggleInspector(): void {
    if (!inspectorOpenIntentRef.current) {
      openInspector("user");
      return;
    }
    closeInspector();
  }

  // Commits the drafted Start input to the run's kickoff input in one request and
  // clears the draft on success (the refetched run then surfaces the saved input).
  function saveInstructionDraft(): void {
    if (instructionDraft === null && variableDraft === null) {
      return;
    }
    updateInput.mutate(
      {
        runId: run.id,
        input: instructionDraft ?? primaryNode?.data.input ?? "",
        ...(variableDraft === null ? {} : { variables: variableDraft }),
      },
      {
        onSuccess: () => {
          setInstructionDraft(null);
          setVariableDraft(null);
        },
        onError: (error) =>
          showContractError(error, t("workflowRun.updateFailed")),
      },
    );
  }

  // Expanded HITL and the inspector rail compete for the same stage edge.
  useEffect(() => {
    if (!hitlExpanded || inspectorCollapsed) {
      return;
    }
    closeInspector();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
  }, [hitlExpanded]);

  // Seeded open from Overview → Theater. Skipped (and retried) while Diff/Files
  // owns the workspace so opening Changes does not auto-pop the rail.
  useEffect(() => {
    if (!openInspectorOnMount || reviewPanelOpen) {
      return;
    }
    const frame = window.requestAnimationFrame(() => {
      openInspector("automatic");
      onOpenInspectorOnMountConsumed?.();
    });
    return () => window.cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
  }, [openInspectorOnMount, reviewPanelOpen]);

  function settleInspectorAfterUserResize(): void {
    const width = inspectorCurrentWidthRef.current;
    if (width <= 0) {
      // Dragged all the way shut: close clears the open intent recorded at
      // pointer-down, so a later stage widen cannot reopen the rail.
      closeInspector();
      return;
    }
    if (width >= MIN_INSPECTOR_WIDTH) {
      return;
    }
    const targetWidth = fitInspectorWidth(
      width < INSPECTOR_COLLAPSE_THRESHOLD ? 0 : MIN_INSPECTOR_WIDTH,
      stageWidthRef.current,
    );
    inspectorOpenIntentRef.current = targetWidth >= MIN_INSPECTOR_WIDTH;
    animateOverlayWidth({
      animationRef: inspectorAnimationRef,
      duration: PANEL_SETTLE_DURATION,
      fromWidth: width,
      onCollapsed: () => setInspectorCollapsed(true),
      onFrame: (next) => applyInspectorWidth(next, true),
      targetWidth,
    });
  }

  function onResizePointerDown(event: ReactPointerEvent<HTMLDivElement>): void {
    if (event.button !== 0) {
      return;
    }
    cancelOverlayWidthAnimation(inspectorAnimationRef);
    inspectorOpenIntentRef.current = true;
    resizeDragRef.current = {
      startX: event.clientX,
      startWidth: inspectorCurrentWidthRef.current,
    };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function onResizePointerMove(event: ReactPointerEvent<HTMLDivElement>): void {
    const drag = resizeDragRef.current;
    if (drag === null) {
      return;
    }
    applyInspectorWidth(drag.startWidth + (drag.startX - event.clientX), true);
  }

  function onResizePointerUp(event: ReactPointerEvent<HTMLDivElement>): void {
    if (resizeDragRef.current === null) {
      return;
    }
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    resizeDragRef.current = null;
    settleInspectorAfterUserResize();
  }

  // Artifact reveal: open the rail only when the stage just moved onto the
  // producing act. If we were already there, skip — re-tweening the inspector
  // collapses HITL and flashes the card for no navigation benefit.
  const previousPrimaryForRevealRef = useRef<string | null>(primaryId);
  useEffect(() => {
    const previousPrimary = previousPrimaryForRevealRef.current;
    previousPrimaryForRevealRef.current = primaryId;

    if (
      revealedArtifactId === null ||
      showResultAct ||
      sessionConversationNodeId !== null
    ) {
      return;
    }
    const artifact = artifacts.find((item) => item.id === revealedArtifactId);
    if (artifact === undefined || artifact.nodeId !== primaryId) {
      return;
    }
    if (previousPrimary === artifact.nodeId) {
      return;
    }
    openInspector("automatic");
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
  }, [
    revealedArtifactId,
    primaryId,
    showResultAct,
    sessionConversationNodeId,
    artifacts,
  ]);

  useEffect(() => {
    if (!showResultAct || debugSessionOpen || inspectorCollapsed) {
      return;
    }
    closeInspector();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
  }, [showResultAct, debugSessionOpen]);

  const primaryConversationOpen =
    primaryNode?.data.kind === "agent" &&
    sessionConversationNodeId === primaryNode.id;
  const inspectorBlockedByWidth =
    stageWidth > 0 && fitInspectorWidth(MIN_INSPECTOR_WIDTH, stageWidth) < 1;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <RunTheaterPathRail
        run={visibleRun}
        primaryId={primaryId}
        activeIds={focus.activeIds}
        openHitls={openHitls}
        artifactCountByNode={artifactCountByNode}
        showResultAct={showResultAct}
        selectedRound={effectiveRegionRound}
        onRoundChange={setSelectedRound}
        pathRailRef={pathRailRef}
        onFocusNode={focusPathNode}
        loopRound={primaryLoopRound}
        onLoopRoundChange={selectLoopRound}
        loopResultSelected={
          primaryLoopId !== null && loopResultId === primaryLoopId
        }
        onLoopOverview={() => {
          if (primaryLoopId !== null) {
            setLoopResultId(null);
            onFocusNode(primaryLoopId);
          }
        }}
        onLoopResult={() => {
          if (primaryLoopId !== null) {
            setLoopResultId(primaryLoopId);
            onFocusNode(primaryLoopId);
          }
        }}
        onExpandHitl={expandHitlForRequest}
        onShowResultAct={
          isTerminalRunStatus(run.status) ? onClearFocus : undefined
        }
        reserveReviewControls={reserveReviewControls}
      />

      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-[var(--wf-surface-canvas)]">
        <div
          ref={stageRef}
          data-slot="theater-stage"
          className="relative min-h-0 flex-1 overflow-hidden"
        >
          <div
            data-slot="theater-stage-content"
            className={cn(
              "absolute inset-0 flex flex-col",
              primaryConversationOpen
                ? "overflow-hidden px-4 py-3"
                : // Folding a card can remove the scrollbar. Keep the same
                  // wrapping width for the instruction observer either way.
                  "overflow-auto px-6 pt-5 pb-10 [scrollbar-gutter:stable] [scrollbar-color:color-mix(in_oklab,var(--muted-foreground)_45%,transparent)_transparent] [scrollbar-width:thin] dark:scheme-dark",
            )}
            style={{ right: inspectorVisualWidth }}
          >
            <div
              className={cn(
                "relative w-full",
                primaryConversationOpen
                  ? "flex h-full min-h-0 max-w-none flex-1 flex-col"
                  : "mx-auto w-full max-w-4xl shrink-0",
              )}
            >
              {showResultAct ? (
                <RunResultAct
                  run={run}
                  artifactCount={artifacts.length}
                  changedFileCount={changedFileCount}
                  onShowOverview={onShowOverview}
                  onOpenArtifacts={
                    artifacts.length > 0
                      ? () => {
                          const recent = latestArtifact(artifacts);
                          if (recent !== null) {
                            onFocusNode(recent.nodeId);
                          }
                          openInspector("user");
                        }
                      : undefined
                  }
                />
              ) : primaryNode?.data.kind === "loop" ? (
                <RunLoopStage
                  run={run}
                  loopId={primaryNode.id}
                  round={primaryLoopRound}
                  showResult={loopResultId === primaryNode.id}
                  inspectorOpen={!inspectorCollapsed}
                  onToggleInspector={toggleInspector}
                  onFocusNode={focusPathNode}
                />
              ) : showParallelCarousel && !primaryConversationOpen ? (
                <div className="space-y-3">
                  <RunTheaterParallelStage
                    runId={run.id}
                    acts={parallelActs}
                    primaryId={primaryId!}
                    onFocusNode={onFocusNode}
                    inspectorOpen={!inspectorCollapsed}
                    onToggleInspector={toggleInspector}
                    sessionConversationNodeId={sessionConversationNodeId}
                    onSessionConversationNodeIdChange={
                      onSessionConversationNodeIdChange
                    }
                    onNodeCompleted={onNodeCompleted}
                    primaryInteraction={
                      primaryHasHitl
                        ? ({ accessory }) =>
                            renderHitlComposer(accessory ?? undefined)
                        : undefined
                    }
                  />
                  {!primaryHasHitl && hitlComposer !== null && (
                    <div className="px-0.5">{hitlComposer}</div>
                  )}
                </div>
              ) : primaryNode && primaryDisplayState ? (
                <div
                  key={primaryNode.id}
                  className={cn(
                    // duration-300 also sets transition-duration. Do not tween flex-grow
                    // from zero when the mounted summary becomes a full-height session.
                    "transition-none animate-in duration-300 ease-[var(--wf-ease-out)] fill-mode-both motion-reduce:animate-none",
                    // The carousel unmounts on entry. Keep the new session visible on
                    // its first frame without restarting the animation on return.
                    primaryConversationOpen
                      ? "flex h-full min-h-0 w-full flex-1 flex-col overflow-hidden"
                      : "fade-in zoom-in-95 slide-in-from-bottom-2",
                  )}
                >
                  {primaryLoopId !== null && primaryLoopRound !== undefined && (
                    <nav
                      aria-label={t("workflowRun.theater.executionContext")}
                      className="mb-2.5 flex min-w-0 items-center gap-1.5 overflow-hidden px-1 text-[11.5px] leading-snug text-muted-foreground"
                    >
                      <span className="truncate">
                        {nodeById.get(primaryLoopId)?.data.title}
                      </span>
                      <span aria-hidden className="text-muted-foreground/50">
                        /
                      </span>
                      <span className="shrink-0 tabular-nums">
                        {t("workflowRun.loopRounds.round", {
                          round: primaryLoopRound.roundIndex,
                        })}
                      </span>
                      <span aria-hidden className="text-muted-foreground/50">
                        /
                      </span>
                      <span className="truncate font-medium text-foreground">
                        {primaryNode.data.title}
                      </span>
                    </nav>
                  )}
                  {primaryRegion !== null &&
                    primaryRegionNode !== undefined &&
                    primaryRegionPhase !== undefined &&
                    primaryRegionPeerIndex >= 0 &&
                    effectiveRegionRound !== null && (
                      <RunTheaterRegionContext
                        regionTitle={primaryRegionNode.data.title}
                        nodeTitle={primaryNode.data.title}
                        round={effectiveRegionRound}
                        roundCount={iterationTotalRounds(
                          run,
                          primaryRegion.nodeId,
                          regionRoundNumbers.length,
                        )}
                        phaseKind={primaryRegionPhase.kind}
                        peerIndex={primaryRegionPeerIndex}
                        peerCount={primaryRegionPhase.nodeIds.length}
                      />
                    )}
                  <RunTheaterActCard
                    key={
                      primaryDisplayState.sessionId ??
                      `${run.id}:${primaryLoopRound?.id ?? effectiveRegionRound}:${primaryNode.id}`
                    }
                    data={primaryNode.data}
                    state={primaryDisplayState}
                    runId={run.id}
                    nodeId={primaryNode.id}
                    live={isNodeWorking(primaryDisplayState.status)}
                    artifactCount={primaryArtifacts.length}
                    conversation={primaryConversation}
                    conversationEnabled={primaryNode.data.kind === "agent"}
                    conversationOpen={
                      sessionConversationNodeId === primaryNode.id
                    }
                    onConversationOpenChange={(open) => {
                      onSessionConversationNodeIdChange?.(
                        open ? primaryNode.id : null,
                      );
                    }}
                    onNodeCompleted={
                      primaryLoopId === null ? onNodeCompleted : undefined
                    }
                    nextNodeTitles={
                      nextNodeTitlesByNodeId[primaryNode.id] ?? []
                    }
                    downstreamReferencesHandoff={
                      handoffReferencedByDownstream[primaryNode.id] ?? false
                    }
                    variant="stage"
                    showCompletedOutput={primaryLoopId !== null}
                    inspectorOpen={!inspectorCollapsed}
                    onToggleInspector={toggleInspector}
                    interaction={
                      primaryHasHitl
                        ? ({ accessory }) =>
                            renderHitlComposer(accessory ?? undefined)
                        : undefined
                    }
                  />
                  {!primaryHasHitl && hitlComposer !== null && (
                    <div className="mt-3">{hitlComposer}</div>
                  )}
                </div>
              ) : (
                <p className="text-center text-sm text-muted-foreground">
                  {t("workflowRun.theater.empty")}
                </p>
              )}

              {!showResultAct &&
                !primaryConversationOpen &&
                parallel &&
                primaryNode?.parentId === undefined &&
                !showParallelCarousel && (
                  <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
                    <Badge variant="secondary" className="tabular-nums">
                      {t("workflowRun.theater.parallelCount", {
                        count: focus.activeIds.length,
                      })}
                    </Badge>
                  </div>
                )}
              {!showResultAct && !primaryConversationOpen && (
                <p className="mt-3 text-center text-[11px] text-muted-foreground/75">
                  {hitlExpanded
                    ? t("workflowRun.theater.hitlHint")
                    : inspectorBlockedByWidth
                      ? t("workflowRun.theater.inspectorNarrowHint")
                      : inspectorCollapsed
                        ? t("workflowRun.theater.inspectorHint")
                        : t("workflowRun.theater.returnOverviewHint")}
                </p>
              )}
            </div>
          </div>

          <aside
            data-slot="theater-inspector"
            className={cn(
              "absolute inset-y-0 right-0 z-30 flex",
              inspectorVisualWidth < 1 && "pointer-events-none",
            )}
            style={{ width: inspectorVisualWidth }}
            aria-hidden={inspectorCollapsed}
          >
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label={t("workflowRun.inspector.resize")}
              title={t("workflowRun.inspector.resize")}
              tabIndex={inspectorCollapsed ? -1 : 0}
              className={cn(
                "relative z-20 flex w-px shrink-0 cursor-col-resize items-center justify-center bg-border/80 transition-colors",
                "after:absolute after:inset-y-0 after:left-1/2 after:w-3 after:-translate-x-1/2",
                "hover:bg-[var(--wf-accent)] focus-visible:bg-[var(--wf-accent)] focus-visible:outline-none",
                "hover:[&>span]:opacity-100 focus-visible:[&>span]:opacity-100",
                inspectorVisualWidth < 1 && "opacity-0",
              )}
              onPointerDown={onResizePointerDown}
              onPointerMove={onResizePointerMove}
              onPointerUp={onResizePointerUp}
              onPointerCancel={onResizePointerUp}
              onDoubleClick={() => {
                cancelOverlayWidthAnimation(inspectorAnimationRef);
                inspectorWidthRef.current = DEFAULT_INSPECTOR_WIDTH;
                const resetWidth = fitInspectorWidth(
                  DEFAULT_INSPECTOR_WIDTH,
                  stageWidthRef.current,
                );
                inspectorOpenIntentRef.current =
                  resetWidth >= MIN_INSPECTOR_WIDTH;
                animateOverlayWidth({
                  animationRef: inspectorAnimationRef,
                  duration: PANEL_SETTLE_DURATION,
                  fromWidth: inspectorCurrentWidthRef.current,
                  onCollapsed: () => setInspectorCollapsed(true),
                  onFrame: (width) => applyInspectorWidth(width),
                  targetWidth: resetWidth,
                });
              }}
              onKeyDown={(event) => {
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  applyInspectorWidth(
                    inspectorCurrentWidthRef.current + 16,
                    true,
                  );
                }
                if (event.key === "ArrowRight") {
                  event.preventDefault();
                  applyInspectorWidth(
                    inspectorCurrentWidthRef.current - 16,
                    true,
                  );
                  settleInspectorAfterUserResize();
                }
              }}
            >
              <span
                className="pointer-events-none z-10 h-5 w-0.5 rounded-full bg-muted-foreground/45 opacity-0 transition-opacity"
                aria-hidden
              />
            </div>
            <div
              className="flex min-h-0 min-w-0 flex-1 overflow-hidden bg-[var(--wf-surface-card)] shadow-[-6px_0_24px_-8px_rgba(15,23,42,0.10)] dark:shadow-[-8px_0_28px_-6px_rgba(0,0,0,0.45)]"
              style={{
                opacity: Math.max(
                  0,
                  Math.min(
                    1,
                    (inspectorVisualWidth - INSPECTOR_FADE_START) /
                      (MIN_INSPECTOR_WIDTH - INSPECTOR_FADE_START),
                  ),
                ),
              }}
            >
              <StageProvider
                raw={run.definitionSnapshot.stageLayout}
                nodes={run.definitionSnapshot.nodes}
              >
                <RunActInspector
                  archived={archived}
                  onDebugSessionChange={setDebugSessionOpen}
                  runId={run.id}
                  pendingPosition={
                    primaryDisplayState?.nodeRunId
                      ? undefined
                      : pendingDebugPosition(
                          run,
                          primaryNode,
                          primaryLoopRound,
                          effectiveRegionRound,
                        )
                  }
                  roundStates={run.roundStates}
                  selectedRound={effectiveRegionRound}
                  onRoundChange={setSelectedRound}
                  showRoundSelector={primaryNode?.parentId === undefined}
                  nodeId={primaryId}
                  data={primaryNode?.data ?? null}
                  state={primaryDisplayState ?? null}
                  artifacts={primaryArtifacts}
                  revealedArtifactId={revealedArtifactId}
                  runStatus={run.status}
                  runSnapshotId={run.snapshotId}
                  loopRounds={
                    primaryNode?.data.kind === "loop"
                      ? (run.rounds ?? []).filter(
                          (round) => round.parentLoopNodeId === primaryNode.id,
                        )
                      : undefined
                  }
                  loopChildTitles={
                    primaryNode?.data.kind === "loop"
                      ? Object.fromEntries(
                          run.definitionSnapshot.nodes
                            .filter(
                              (node) =>
                                node.data.containerId === primaryNode.id,
                            )
                            .map((node) => [node.id, node.data.title]),
                        )
                      : undefined
                  }
                  selectedLoopRoundId={
                    primaryNode?.data.kind === "loop"
                      ? (primaryLoopRound?.id ?? null)
                      : undefined
                  }
                  onSelectedLoopRoundChange={
                    primaryNode?.data.kind === "loop"
                      ? selectLoopRound
                      : undefined
                  }
                  editable={isEditableStart}
                  onPatchNode={
                    isEditableStart
                      ? (patch) => {
                          // The start node's input is the run's kickoff input; the backend has no
                          // way to edit other nodes of the frozen snapshot, so description patches are
                          // intentionally ignored. Edits stay in a local draft until save.
                          if (patch.input != null) {
                            setInstructionDraft(patch.input);
                          }
                        }
                      : undefined
                  }
                  instructionDraft={isEditableStart ? instructionDraft : null}
                  variableDraft={isEditableStart ? variableDraft : null}
                  onInstructionDraftChange={
                    isEditableStart ? setInstructionDraft : undefined
                  }
                  onVariableDraftChange={
                    isEditableStart
                      ? (name, value) =>
                          setVariableDraft((current) => ({
                            ...(current ?? {}),
                            [name]: value,
                          }))
                      : undefined
                  }
                  onSaveInstruction={
                    isEditableStart ? saveInstructionDraft : undefined
                  }
                  onDiscardInstructionDraft={
                    isEditableStart
                      ? () => {
                          setInstructionDraft(null);
                          setVariableDraft(null);
                        }
                      : undefined
                  }
                  instructionSavePending={
                    isEditableStart ? updateInput.isPending : false
                  }
                  onClose={
                    primaryNode === undefined ? closeInspector : undefined
                  }
                />
              </StageProvider>
            </div>
          </aside>
        </div>
      </div>
    </div>
  );
}
