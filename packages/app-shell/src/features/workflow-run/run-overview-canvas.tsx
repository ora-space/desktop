import { StageOverview } from "../workflow-editor/stage-overview";
import {
  useStageOverview,
  useStageFold,
  type StageFold,
} from "../workflow-editor/use-stage-fold";
import { showStageStatus, stageProgress } from "./stage-progress";
import { runStatusTone } from "./run-status-style";
import { StageProvider } from "../workflow-editor/workflow-stage-navigation";
import { RunStageNavigation } from "./run-stage-navigation";
import {
  type MutableRefObject,
  type RefObject,
  useEffect,
  useMemo,
  useRef,
} from "react";
import { useTranslation } from "react-i18next";
import {
  Background,
  BackgroundVariant,
  type DefaultEdgeOptions,
  type Edge,
  MarkerType,
  type Node,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  useViewport,
} from "@xyflow/react";
import { IconArrowsMaximize, IconMinus, IconPlus } from "@tabler/icons-react";
import {
  WORKFLOW_ITERATION_NODE_HEIGHT,
  WORKFLOW_ITERATION_NODE_WIDTH,
} from "@ora/workflow-mock";
import { Button, cn } from "@ora/ui";
import {
  MAX_WORKFLOW_ZOOM,
  MIN_WORKFLOW_ZOOM,
} from "../workflow-node-chrome/viewport";
import { projectLoopRoundNodeStates } from "./loop-round-state";
import { createRunOverviewNodes } from "./run-overview-layout";
import { resolveOverviewFocusedId, resolveTheaterFocus } from "./run-focus";
import {
  RunOverviewNode,
  type RunOverviewNodeData,
  RunOverviewStatusProvider,
} from "./run-overview-node";
import { RunOverviewEdge } from "./run-overview-edge";
import type {
  GraphWorkflowRun,
  WorkflowArtifact,
  NodeRunRound,
} from "@ora/workflow-runtime";
import "@xyflow/react/dist/style.css";

const NODE_TYPE = "workflow" as const;
const EDGE_TYPE = "workflow" as const;
const FIT_PADDING = 0.12;
const RESIZE_FIT_DEBOUNCE_MS = 160;

const nodeTypes = { [NODE_TYPE]: RunOverviewNode };
const edgeTypes = { [EDGE_TYPE]: RunOverviewEdge };

const DEFAULT_EDGE_OPTIONS = {
  type: EDGE_TYPE,
  selectable: false,
  focusable: false,
  markerEnd: {
    type: MarkerType.ArrowClosed,
    width: 22,
    height: 22,
    markerUnits: "userSpaceOnUse",
    color: "color-mix(in oklab, var(--foreground) 42%, transparent)",
  },
} satisfies DefaultEdgeOptions;

interface RunOverviewCanvasProps {
  stageFold?: StageFold;
  /** Progress excludes disconnected nodes that remain visible on the canvas. */
  progressRun?: GraphWorkflowRun;
  run: GraphWorkflowRun;
  focusedNodeId: string | null;
  onFocusNode: (nodeId: string, round?: NodeRunRound) => void;
  /** Used for a soft per-node artifact affordance (count only). */
  artifacts?: WorkflowArtifact[];
  /**
   * Bump to re-run fitView and re-enable resize auto-fit (e.g. user clicks
   * Overview again after a manual pan/zoom).
   */
  fitRequestKey?: number;
  /** Reserves right clearance when WorkspaceReviewLayout floats Changes/Files over top-right. */
  reserveReviewControls?: boolean;
}

/**
 * Fits on demand and on container resize until the user pan/zooms the graph.
 * Explicit fitRequest / snapshot change clears the manual lock.
 * Mode-enter and resize fits are instant — animated fitView after remount
 * reads as a top-to-bottom jump when switching from Theater.
 */
function OverviewViewportController({
  memory,
  containerRef,
  snapshotId,
  fitRequestKey,
  userAdjustedRef,
}: {
  memory?: StageFold["saved"];
  containerRef: RefObject<HTMLDivElement | null>;
  snapshotId: string;
  fitRequestKey: number;
  userAdjustedRef: MutableRefObject<boolean>;
}) {
  const { fitView, setViewport } = useReactFlow();
  const suppressResizeFitRef = useRef(true);

  useEffect(() => {
    const saved = memory?.();
    userAdjustedRef.current = !!saved;
    // Ignore ResizeObserver callbacks that fire from the Theater→Overview
    // layout swap; those would otherwise queue a second fit right after mount.
    suppressResizeFitRef.current = true;
    const frame = requestAnimationFrame(() => {
      if (saved) void setViewport(saved);
      else void fitView({ padding: FIT_PADDING, duration: 0 });
      // Allow resize auto-fit only after the enter fit has committed.
      requestAnimationFrame(() => {
        suppressResizeFitRef.current = false;
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [
    fitRequestKey,
    fitView,
    snapshotId,
    userAdjustedRef,
    memory,
    setViewport,
  ]);

  useEffect(() => {
    const container = containerRef.current;
    if (container === null || typeof ResizeObserver === "undefined") {
      return;
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    const observer = new ResizeObserver(() => {
      if (userAdjustedRef.current || suppressResizeFitRef.current) {
        return;
      }
      if (timer !== null) {
        clearTimeout(timer);
      }
      timer = setTimeout(() => {
        timer = null;
        if (!userAdjustedRef.current && !suppressResizeFitRef.current) {
          void fitView({ padding: FIT_PADDING, duration: 0 });
        }
      }, RESIZE_FIT_DEBOUNCE_MS);
    });
    observer.observe(container);
    return () => {
      observer.disconnect();
      if (timer !== null) {
        clearTimeout(timer);
      }
    };
  }, [containerRef, fitView, userAdjustedRef]);

  return null;
}

/** Gives the read-only run canvas explicit zoom controls in addition to gestures. */
function RunOverviewViewportControls({ onFit }: { onFit: () => void }) {
  const { t } = useTranslation();
  const { fitView, zoomTo } = useReactFlow();
  const { zoom } = useViewport();

  return (
    <div
      className="pointer-events-auto flex shrink-0 items-center gap-0.5 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
      role="toolbar"
      aria-label={t("workflowRun.overview.zoomControls")}
    >
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-7 rounded-[var(--wf-radius-control)]"
        aria-label={t("workflowRun.overview.zoomOut")}
        disabled={zoom <= MIN_WORKFLOW_ZOOM}
        onClick={() => {
          void zoomTo(Math.max(MIN_WORKFLOW_ZOOM, zoom - 0.1));
        }}
      >
        <IconMinus />
      </Button>
      <span className="flex h-7 w-10 items-center justify-center text-[11px] font-medium tabular-nums text-muted-foreground">
        {Math.round(zoom * 100)}%
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-7 rounded-[var(--wf-radius-control)]"
        aria-label={t("workflowRun.overview.zoomIn")}
        disabled={zoom >= MAX_WORKFLOW_ZOOM}
        onClick={() => {
          void zoomTo(Math.min(MAX_WORKFLOW_ZOOM, zoom + 0.1));
        }}
      >
        <IconPlus />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-7 rounded-[var(--wf-radius-control)]"
        aria-label={t("workflowRun.overview.fitView")}
        onClick={() => {
          onFit();
          void fitView({ padding: FIT_PADDING, duration: 180 });
        }}
      >
        <IconArrowsMaximize />
      </Button>
    </div>
  );
}

/**
 * Read-only React Flow overview of a frozen run snapshot + live nodeStates.
 * Clicking a node focuses it for Theater (caller switches mode).
 */
export function RunOverviewCanvas({
  stageFold,
  progressRun,
  run,
  focusedNodeId,
  onFocusNode,
  artifacts = [],
  fitRequestKey = 0,
  reserveReviewControls = false,
}: RunOverviewCanvasProps) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const userAdjustedRef = useRef(false);
  const snapshot = run.definitionSnapshot;
  const localFold = useStageFold(snapshot.id, true);
  const fold = stageFold ?? localFold;
  const overview = useStageOverview(snapshot, fold);
  const groups = useMemo(
    () => (overview ? stageProgress(progressRun ?? run) : null),
    [overview, progressRun, run],
  );
  const unused = useMemo(() => {
    const active = new Set(
      (progressRun ?? run).definitionSnapshot.nodes.map((n) => n.id),
    );
    return new Set(
      snapshot.nodes.filter((n) => !active.has(n.id)).map((n) => n.id),
    );
  }, [progressRun, run, snapshot]);
  const nodeStates = useMemo(() => projectLoopRoundNodeStates(run, {}), [run]);
  const visibleRun = useMemo(() => ({ ...run, nodeStates }), [run, nodeStates]);
  const focus = useMemo(
    () => resolveTheaterFocus(visibleRun, focusedNodeId),
    [visibleRun, focusedNodeId],
  );
  // Terminal + no pin: do not paint Theater's fallback as selected —
  // Theater shows the result act for the same state.
  const overviewFocusedId = useMemo(
    () => resolveOverviewFocusedId(visibleRun, focusedNodeId),
    [visibleRun, focusedNodeId],
  );
  const artifactCountByNode = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const artifact of artifacts) {
      counts[artifact.nodeId] = (counts[artifact.nodeId] ?? 0) + 1;
    }
    return counts;
  }, [artifacts]);
  const memberCountByIteration = useMemo(() => {
    const counts = new Map<string, number>();
    for (const node of snapshot.nodes) {
      if (node.parentId !== undefined) {
        counts.set(node.parentId, (counts.get(node.parentId) ?? 0) + 1);
      }
    }
    return counts;
  }, [snapshot.nodes]);

  const nodes = useMemo((): Node<RunOverviewNodeData, "workflow">[] => {
    return createRunOverviewNodes(snapshot, nodeStates).map((node) => {
      const isIteration = node.data.kind === "iteration";
      const width = Math.max(
        WORKFLOW_ITERATION_NODE_WIDTH,
        finiteDimension(node.initialWidth, WORKFLOW_ITERATION_NODE_WIDTH),
      );
      const height = Math.max(
        WORKFLOW_ITERATION_NODE_HEIGHT,
        finiteDimension(node.initialHeight, WORKFLOW_ITERATION_NODE_HEIGHT),
      );
      return {
        ...node,
        type: NODE_TYPE,
        selectable: true,
        draggable: false,
        connectable: false,
        deletable: false,
        zIndex:
          isIteration || node.data.kind === "loop"
            ? 0
            : node.parentId === undefined
              ? 1
              : 2,
        ...(isIteration ? { style: { width, height } } : {}),
        data: {
          ...node.data,
          ...(isIteration
            ? {
                collapsed: false,
                regionMemberCount: memberCountByIteration.get(node.id) ?? 0,
              }
            : {}),
          runStatus: nodeStates[node.id]?.status ?? "idle",
        },
      };
    });
  }, [memberCountByIteration, snapshot, nodeStates]);

  const edges = useMemo((): Edge[] => {
    return snapshot.edges.map((edge) => {
      const sourceStatus = nodeStates[edge.source]?.status ?? "idle";
      const activePath = sourceStatus !== "idle";
      return {
        ...edge,
        type: EDGE_TYPE,
        selectable: false,
        focusable: false,
        reconnectable: false,
        data: { ...(edge.data ?? {}), activePath },
      };
    });
  }, [snapshot.edges, nodeStates]);

  if (overview && fold.mode.kind === "overview")
    return (
      <div
        className="relative min-h-0 flex-1"
        aria-label={t("workflowRun.overview.label")}
      >
        <StageProvider
          raw={snapshot.stageLayout}
          nodes={snapshot.nodes}
          fold={fold}
        >
          <StageOverview
            view={overview}
            fold={fold}
            fitKey={fitRequestKey}
            reserve={reserveReviewControls}
            unused={unused}
            onSelect={onFocusNode}
            status={(ids, stage) => {
              if (!stage)
                return ids.map((id) => {
                  const state = nodeStates[id];
                  return state ? (
                    <span key={id}>
                      {t(runStatusTone(state.status).labelKey)}
                    </span>
                  ) : null;
                });
              const members = new Set(ids);
              const notices = new Set<string>();
              const entries = (groups?.get(stage) ?? []).flatMap((g) =>
                g.members
                  .filter((m) => {
                    if (!members.has(m.id)) return false;
                    if (m.uncertain)
                      notices.add(t("workflowRun.stage.unknown"));
                    if (showStageStatus(g, m.status, m.uncertain)) return true;
                    if (g.position.terminal)
                      notices.add(
                        t(runStatusTone(g.position.terminal).labelKey),
                      );
                    return false;
                  })
                  .map((m) => ({ m, p: g.position })),
              );
              const statuses = [...new Set(entries.map((e) => e.m.status))];
              return (
                <>
                  {[...notices].map((label) => (
                    <span key={label}>{label}</span>
                  ))}
                  {statuses.map((status) => {
                    const tone = runStatusTone(
                      status === "skipped" ? "inactive" : status,
                    );
                    const label = t(
                      status === "skipped"
                        ? "workflowRun.stage.skipped"
                        : status === "idle"
                          ? "workflowRun.stage.unstarted"
                          : tone.labelKey,
                    );
                    const positions = entries.filter(
                      (e) => e.m.status === status,
                    );
                    return (
                      <details key={status} className="max-w-full">
                        <summary
                          className={
                            "cursor-pointer rounded px-1 " + tone.badge
                          }
                        >
                          {label} {positions.length}
                        </summary>
                        {positions.map(({ m, p }) => (
                          <button
                            type="button"
                            key={JSON.stringify([m.id, p.owner, p.key])}
                            className="block truncate underline"
                            onClick={() =>
                              onFocusNode(
                                m.id,
                                p.kind === "round" && p.established
                                  ? { kind: "loop", roundId: p.key }
                                  : p.kind === "item" && p.index !== undefined
                                    ? { kind: "iteration", iteration: p.index }
                                    : undefined,
                              )
                            }
                          >
                            {m.title}{" "}
                            {p.owner
                              ? t("workflowRun.stage." + p.kind) +
                                " " +
                                (p.index ?? "–")
                              : ""}
                          </button>
                        ))}
                      </details>
                    );
                  })}
                </>
              );
            }}
          >
            <RunStageNavigation
              run={progressRun ?? run}
              onFocus={onFocusNode}
            />
          </StageOverview>
        </StageProvider>
      </div>
    );
  return (
    <div
      ref={containerRef}
      className="relative min-h-0 flex-1 bg-[var(--wf-surface-canvas)]"
      aria-label={t("workflowRun.overview.label")}
    >
      <ReactFlowProvider>
        <StageProvider
          fold={overview ? fold : undefined}
          key={run.snapshotId ?? run.id}
          raw={snapshot.stageLayout}
          nodes={snapshot.nodes}
        >
          <RunOverviewStatusProvider
            states={nodeStates}
            focusedNodeId={overviewFocusedId}
            activeNodeIds={focus.activeIds}
            artifactCountByNode={artifactCountByNode}
          >
            <ReactFlow
              nodes={nodes}
              edges={edges}
              nodeTypes={nodeTypes}
              edgeTypes={edgeTypes}
              defaultEdgeOptions={DEFAULT_EDGE_OPTIONS}
              nodesDraggable={false}
              nodesConnectable={false}
              elementsSelectable
              edgesReconnectable={false}
              panOnScroll={false}
              zoomOnScroll
              zoomOnPinch
              panOnDrag
              minZoom={MIN_WORKFLOW_ZOOM}
              maxZoom={MAX_WORKFLOW_ZOOM}
              proOptions={{ hideAttribution: true }}
              onMoveEnd={(event, viewport) => {
                if (overview) fold.remember(viewport);
                // Programmatic fitView reports a null event; user gestures do not.
                if (event !== null) {
                  userAdjustedRef.current = true;
                }
              }}
              onNodeClick={(_event, node) => {
                onFocusNode(node.id);
              }}
              className="h-full w-full"
            >
              <OverviewViewportController
                memory={overview ? fold.saved : undefined}
                containerRef={containerRef}
                snapshotId={snapshot.id}
                fitRequestKey={fitRequestKey}
                userAdjustedRef={userAdjustedRef}
              />
              <Background
                id="run-overview-dots"
                variant={BackgroundVariant.Dots}
                gap={22}
                size={1.15}
                color="color-mix(in oklab, var(--foreground) 14%, transparent)"
              />
            </ReactFlow>
          </RunOverviewStatusProvider>
          <div
            className={cn(
              "pointer-events-none absolute inset-x-3 top-2 z-20 flex flex-wrap items-center gap-2",
              reserveReviewControls && "pr-44",
            )}
          >
            <RunOverviewViewportControls
              onFit={() => {
                userAdjustedRef.current = false;
              }}
            />
            <RunStageNavigation
              run={progressRun ?? run}
              onFocus={onFocusNode}
            />
          </div>
        </StageProvider>
      </ReactFlowProvider>
      <p className="pointer-events-none absolute bottom-3 left-3 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 px-2.5 py-1 text-[11px] text-muted-foreground shadow-xs backdrop-blur-sm">
        {t("workflowRun.overview.hint")}
      </p>
    </div>
  );
}

/** Accepts persisted dimensions only when they are positive finite numbers. */
function finiteDimension(value: number | undefined, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? value
    : fallback;
}
