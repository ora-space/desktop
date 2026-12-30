import { useStageMap } from "../workflow-stage-context";
import { collapsedIterationAncestorIds } from "./scroll-geometry";
import { StageNavigation } from "../workflow-stage-navigation";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { select } from "d3-selection";
import { useTranslation } from "react-i18next";
import {
  applyNodeChanges,
  Background,
  BackgroundVariant,
  MarkerType,
  ReactFlow,
  useReactFlow,
  useStoreApi,
  ViewportPortal,
  type Connection,
  type DefaultEdgeOptions,
  type Edge,
  type FinalConnectionState,
  type HandleType,
  type NodeChange,
  type OnConnectStartParams,
  type Viewport,
  type XYPosition,
} from "@xyflow/react";
import {
  WORKFLOW_ITERATION_COLLAPSED_HEIGHT,
  WORKFLOW_ITERATION_COLLAPSED_WIDTH,
  type WorkflowNodeData,
  type WorkflowNodeKind,
} from "@ora/workflow-mock";
import { toast } from "@ora/ui";
import { WorkflowNodeCatalog } from "../workflow-node-catalog";
import {
  DEFAULT_WORKFLOW_PAN,
  DEFAULT_WORKFLOW_ZOOM,
  MAX_WORKFLOW_ZOOM,
  MIN_WORKFLOW_ZOOM,
} from "../../workflow-node-chrome/viewport";
import {
  WORKFLOW_FLOW_EDGE_TYPE,
  WORKFLOW_FLOW_NODE_TYPE,
  WORKFLOW_SNAP_GRID,
  containWorkflowCanvasNodes,
  isNodeDragGestureActive,
  nodePositionAt,
  preserveLiveMeasurements,
  snapNodePosition,
  withoutExtentClampPositions,
} from "./layout";
import {
  applyDragAlignment,
  WORKFLOW_ALIGNMENT_SCREEN_PX,
  type AlignmentGuide,
} from "./alignment";
import { WorkflowConnectionStateProvider } from "./connection-state";
import { nearestCandidateOutput } from "./connection-target";
import { WorkflowConnectionLine } from "./connection-line";
import {
  WorkflowCanvasControls,
  WorkflowCanvasInspectorRestore,
} from "./controls";
import { WorkflowFlowEdgeView } from "./edge";
import { WorkflowFlowNodeView } from "./node";
import { WorkflowFlowOverview } from "./overview";
import {
  WorkflowAnnotationActionsProvider,
  WorkflowAnnotationView,
} from "./annotation";
import { WorkflowCanvasTools, type CanvasInteractionMode } from "./tools";
import { WorkflowHistoryControls } from "./history-controls";
import type { WorkflowCanvasNode, WorkflowCanvasProps } from "./types";
import { WorkflowVersionHistory } from "./version-history";
import {
  iterationExpandedSize,
  projectIterationEdges,
} from "../workflow-iteration-graph";
import {
  isPointInCanvasResizeGuard,
  isPointInInspectorEdgeBuffer,
} from "../workflow-inspector-layout";
import { WorkflowIterationActionsProvider } from "./iteration-actions";
import {
  WorkflowEdgeHoverBridge,
  WorkflowEdgeHoverProvider,
} from "./workflow-edge-hover";
import {
  WORKFLOW_ANNOTATION_Z_INDEX,
  WORKFLOW_NODE_Z_INDEX,
  WORKFLOW_SELECTED_NODE_Z_INDEX,
} from "./z-index";
import {
  candidateEndpointOf,
  connectionForCandidate,
  isUnchangedReconnect,
  reconnectDraft,
  type ConnectionDraft,
} from "./connection-gesture";
import { isValidWorkflowConnection } from "./connection-validation";
import { selectionAlignRootCount } from "./selection-align";
import { WorkflowSelectionMenu } from "./selection-menu";
import { isCuttableWorkflowNode } from "./duplicate-selection";
import "@xyflow/react/dist/style.css";
import "./workflow-flow.css";

const nodeTypes = {
  [WORKFLOW_FLOW_NODE_TYPE]: WorkflowFlowNodeView,
  annotation: WorkflowAnnotationView,
};

const edgeTypes = {
  [WORKFLOW_FLOW_EDGE_TYPE]: WorkflowFlowEdgeView,
};

const DEFAULT_VIEWPORT: Viewport = {
  x: DEFAULT_WORKFLOW_PAN.x,
  y: DEFAULT_WORKFLOW_PAN.y,
  zoom: DEFAULT_WORKFLOW_ZOOM,
};
const DEFAULT_EDGE_OPTIONS = {
  type: WORKFLOW_FLOW_EDGE_TYPE,
  reconnectable: true,
  ariaRole: "button",
  markerEnd: {
    type: MarkerType.ArrowClosed,
    width: 18,
    height: 18,
    markerUnits: "userSpaceOnUse",
    color: "color-mix(in oklab, var(--foreground) 44%, transparent)",
  },
} satisfies DefaultEdgeOptions;
const CONNECTION_LINE_STYLE = {
  stroke: "var(--wf-accent)",
  strokeWidth: 2.25,
  strokeDasharray: "5 4",
} satisfies CSSProperties;
const WORKFLOW_ANNOTATION_WIDTH = 240;
const WORKFLOW_ANNOTATION_HEIGHT = 140;
// Hoisted so React Flow's memoized internals are not invalidated every render.
const WORKFLOW_DELETE_KEY_CODES = ["Backspace", "Delete"];
const WORKFLOW_MULTI_SELECT_KEY_CODES = ["Shift", "Control", "Meta"];
const WORKFLOW_NO_KEY_CODES: string[] = [];
const WORKFLOW_PAN_ON_DRAG_POINTER = [1];
const WORKFLOW_PAN_ON_DRAG_HAND = [0, 1];

/** Reports whether a DOM event target is the blank React Flow canvas pane. */
function isBlankCanvasPaneTarget(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.matches(".react-flow__pane, .react-flow__nodesselection-rect")
  );
}

/**
 * Caches iteration presentation `data` across canvas projections. Module-scoped
 * (not a render ref) so `useMemo` can reuse entries without `react-hooks/refs`.
 */
const iterationPresentationDataCache = new Map<
  string,
  {
    source: WorkflowNodeData;
    count: number;
    data: WorkflowNodeData;
  }
>();

/**
 * Reuses projected RF node objects for undragged cards. Remapping `{...node}`
 * every pointer move breaks `memo` on Agent/Start views.
 */
const projectedCanvasNodeCache = new Map<
  string,
  {
    source: WorkflowCanvasNode;
    data: WorkflowNodeData | WorkflowCanvasNode["data"];
    extent: "parent" | undefined;
    expandParent: boolean | undefined;
    zIndex: number;
    hidden: boolean;
    projected: WorkflowCanvasNode;
  }
>();

/** Finds a workflow card body under a pointer so the whole card remains a
 * forgiving drop zone. Explicit ports belong to React Flow's own hit testing:
 * falling back to their card would override a rejected same-type connection. */
function workflowNodeAtClientPoint(
  clientX: number,
  clientY: number,
): string | null {
  const element = document.elementFromPoint(clientX, clientY);
  if (
    !(element instanceof Element) ||
    element.closest(".react-flow__handle") !== null
  ) {
    return null;
  }
  return (
    element.closest<HTMLElement>("[data-workflow-node-id]")?.dataset
      .workflowNodeId ?? null
  );
}

/** Normalizes mouse and touch releases for whole-card connection fallback. */
function connectionEndClientPoint(
  event: MouseEvent | TouchEvent,
): XYPosition | null {
  if ("changedTouches" in event) {
    const touch = event.changedTouches.item(0);
    return touch === null ? null : { x: touch.clientX, y: touch.clientY };
  }
  return { x: event.clientX, y: event.clientY };
}

/** The whole-card drop target under a pointer, with the one output port it must
 * commit as `sourceHandle` when the card provides the source end. A card that
 * provides the source end but renders no output port is not a candidate: its
 * edge would have no anchor and no visible branch. */
interface ConnectionCandidate {
  nodeId: string;
  sourceHandleId: string | null;
}

function connectionCandidateAtPoint(
  draft: ConnectionDraft,
  point: XYPosition,
): ConnectionCandidate | null {
  const nodeId = workflowNodeAtClientPoint(point.x, point.y);
  if (nodeId === null) {
    return null;
  }
  if (candidateEndpointOf(draft) === "target") {
    return { nodeId, sourceHandleId: null };
  }
  const output = nearestCandidateOutput(nodeId, point);
  return output === null ? null : { nodeId, sourceHandleId: output.id };
}

/** Wraps the flow in a provider so catalog drop can convert screen coordinates. */
export function WorkflowCanvas(props: WorkflowCanvasProps) {
  return (
    <WorkflowAnnotationActionsProvider
      value={{
        readOnly: props.readOnly,
        update: props.onUpdateAnnotation,
        remove: props.onDeleteAnnotation,
      }}
    >
      <WorkflowCanvasInner {...props} />
    </WorkflowAnnotationActionsProvider>
  );
}

/** Renders and manipulates the node graph without coupling it to persistence or preview behavior. */
function WorkflowCanvasInner({
  capabilities,
  nodes,
  annotations,
  edges,
  initialViewport,
  temporarilyExpandedIterationIds: externalExpansion,
  onViewportEdit,
  onNodesChange,
  onEdgesChange,
  onAddNode,
  onInsertContainerNode,
  onToggleIterationCollapsed,
  onAddAnnotation,
  onOrganize,
  onConnect,
  onReconnect,
  onBeforeDelete,
  onDelete,
  onNodeDragStart,
  onNodeDragStop,
  canPasteSelection,
  onCutSelection,
  onCopySelection,
  onPasteSelection,
  onDuplicateSelection,
  onAlignSelection,
  canUndo,
  canRedo,
  historyPast,
  historyFuture,
  historyCurrentEvent,
  historyCurrentMeta,
  onUndo,
  onRedo,
  onHistoryJump,
  onClearHistory,
  inspectorCollapsed,
  inspectorAvailable,
  onExpandInspector,
  onConfigureGlobalVariables,
  versionHistory,
  previewedVersion,
  activeVersion,
  draftUpdatedAt,
  onPreviewVersion,
  onActivateVersion,
  onPublishDraft,
  onDeleteVersion,
  scrollSelectedNode,
  readOnly,
}: WorkflowCanvasProps) {
  const { t } = useTranslation();
  const canvasRef = useRef<HTMLDivElement>(null);
  const [flowElement, setFlowElement] = useState<HTMLDivElement | null>(null);
  const inspectorOpen = inspectorAvailable && !inspectorCollapsed;
  const [interactionMode, setInteractionMode] =
    useState<CanvasInteractionMode>("pointer");
  const [selectionMenu, setSelectionMenu] = useState<{
    x: number;
    y: number;
    deleteIds: string[];
  } | null>(null);
  const closeSelectionMenu = useCallback(() => {
    setSelectionMenu(null);
  }, []);
  const [connectionDraft, setConnectionDraft] =
    useState<ConnectionDraft | null>(null);
  const connectionDraftRef = useRef<ConnectionDraft | null>(null);
  const updateConnectionDraft = useCallback(
    (draft: ConnectionDraft | null): void => {
      connectionDraftRef.current = draft;
      setConnectionDraft(draft);
    },
    [],
  );
  const connectionCandidateFrameRef = useRef<number | null>(null);
  const connectionCandidatePointRef = useRef<XYPosition | null>(null);
  const connectionCandidateNodeIdRef = useRef<string | null>(null);
  const connectionCandidateHandleIdRef = useRef<string | null>(null);
  const [connectionCandidateNodeId, setConnectionCandidateNodeId] = useState<
    string | null
  >(null);
  const [connectionCandidateHandleId, setConnectionCandidateHandleId] =
    useState<string | null>(null);
  const {
    deleteElements,
    fitView,
    screenToFlowPosition,
    setViewport,
    getInternalNode,
    getViewport,
  } = useReactFlow<WorkflowCanvasNode, Edge>();
  const store = useStoreApi();
  const gestureStart = useRef<Viewport | null>(null);
  useLayoutEffect(() => {
    const pane = canvasRef.current?.querySelector(".react-flow__renderer");
    return () => {
      // React Flow 12.11.2 leaves D3's namespaced DOM listeners attached.
      if (pane) select(pane).on(".zoom", null);
    };
  }, []);
  const stages = useStageMap();
  const [manualFolds, setManualFolds] = useState<{
    stage: string;
    ids: ReadonlySet<string>;
  } | null>(null);
  if (manualFolds && manualFolds.stage !== stages?.active) {
    setManualFolds(null);
  }
  const stageAncestors = useMemo(() => {
    if (!stages?.active) return new Set<string>();
    const members = nodes
      .filter((node) => stages.marks.get(node.id)?.stage.id === stages.active)
      .map((node) => node.id);
    return new Set(collapsedIterationAncestorIds(members, nodes));
  }, [nodes, stages]);
  const temporarilyExpandedIterationIds = useMemo(() => {
    if (!stageAncestors.size) return externalExpansion;
    const expanded = new Set(externalExpansion);
    for (const id of stageAncestors) {
      if (!manualFolds?.ids.has(id)) expanded.add(id);
    }
    return expanded;
  }, [stageAncestors, manualFolds, externalExpansion]);

  // Folding a temporary reveal must not flip the authored collapsed flag.
  function toggleIteration(id: string) {
    if (!stages?.active || !stageAncestors.has(id)) {
      onToggleIterationCollapsed(id);
      return;
    }
    // External focus can reveal the same container at the same time.
    if (externalExpansion?.has(id)) onToggleIterationCollapsed(id);
    const ids = new Set(manualFolds?.ids);
    if (temporarilyExpandedIterationIds?.has(id)) ids.add(id);
    else ids.delete(id);
    setManualFolds({ stage: stages.active, ids });
  }
  // Collapsed iteration frames hide their region members: the members stay in the
  // graph (the frozen structure is authoritative); only the canvas presentation folds.
  const collapsedIterations = useMemo(() => {
    const collapsed = new Set<string>();
    for (const node of nodes) {
      if (
        node.data.kind === "iteration" &&
        node.data.collapsed === true &&
        !temporarilyExpandedIterationIds?.has(node.id)
      ) {
        collapsed.add(node.id);
      }
    }
    return collapsed;
  }, [nodes, temporarilyExpandedIterationIds]);
  // Region member counts feed the iteration frames' collapsed summary badge.
  const memberCountByIteration = useMemo(() => {
    const counts = new Map<string, number>();
    for (const node of nodes) {
      if (node.parentId !== undefined) {
        counts.set(node.parentId, (counts.get(node.parentId) ?? 0) + 1);
      }
    }
    return counts;
  }, [nodes]);
  const canvasNodes = useMemo<WorkflowCanvasNode[]>(() => {
    const iterationIds = new Set(
      nodes
        .filter((node) => node.data.kind === "iteration")
        .map((node) => node.id),
    );
    const presentationCache = iterationPresentationDataCache;
    const projectionCache = projectedCanvasNodeCache;
    const liveIds = new Set<string>();
    const executableNodes = containWorkflowCanvasNodes(nodes).map((node) => {
      liveIds.add(node.id);
      let data = node.data;
      if (node.data.kind === "iteration") {
        const count = memberCountByIteration.get(node.id) ?? 0;
        const collapsed = temporarilyExpandedIterationIds?.has(node.id)
          ? false
          : node.data.collapsed;
        const cachedData = presentationCache.get(node.id);
        if (
          cachedData !== undefined &&
          cachedData.source === node.data &&
          cachedData.count === count &&
          cachedData.data.collapsed === collapsed
        ) {
          data = cachedData.data;
        } else {
          data = { ...node.data, collapsed, regionMemberCount: count };
          presentationCache.set(node.id, {
            source: node.data,
            count,
            data,
          });
        }
      }
      // parentId is persisted graph structure; React Flow constraints are presentation only.
      // Loop bodies still use expandParent. Iteration members must not: frames already
      // grow through expandIterationFrames, and stacking both on nested regions fights
      // over parent size on every measurement and makes the canvas thrash.
      const extent =
        node.parentId !== undefined &&
        (node.data.containerId !== undefined || iterationIds.has(node.parentId))
          ? ("parent" as const)
          : undefined;
      const expandParent =
        node.parentId !== undefined && node.data.containerId !== undefined
          ? true
          : undefined;
      // Notes reserve the bottom layer, while selected executable nodes keep
      // React Flow's usual elevation over their executable peers.
      const zIndex =
        node.data.kind === "loop"
          ? 0
          : node.selected
            ? WORKFLOW_SELECTED_NODE_Z_INDEX
            : WORKFLOW_NODE_Z_INDEX;
      const hidden =
        node.parentId !== undefined && collapsedIterations.has(node.parentId);
      const cached = projectionCache.get(node.id);
      if (
        cached !== undefined &&
        cached.source === node &&
        cached.data === data &&
        cached.extent === extent &&
        cached.expandParent === expandParent &&
        cached.zIndex === zIndex &&
        cached.hidden === hidden
      ) {
        return cached.projected;
      }
      const projected: WorkflowCanvasNode = {
        ...node,
        data,
        extent,
        expandParent,
        zIndex,
        ...(hidden ? { hidden: true } : { hidden: undefined }),
      };
      projectionCache.set(node.id, {
        source: node,
        data,
        extent,
        expandParent,
        zIndex,
        hidden,
        projected,
      });
      return projected;
    });
    for (const cachedId of presentationCache.keys()) {
      if (!liveIds.has(cachedId)) {
        presentationCache.delete(cachedId);
      }
    }
    const projectedAnnotations = annotations.map((annotation) => {
      liveIds.add(annotation.id);
      const cached = projectionCache.get(annotation.id);
      if (
        cached !== undefined &&
        cached.source === annotation &&
        cached.zIndex === WORKFLOW_ANNOTATION_Z_INDEX &&
        cached.hidden === false
      ) {
        return cached.projected;
      }
      const projected: WorkflowCanvasNode = {
        ...annotation,
        zIndex: WORKFLOW_ANNOTATION_Z_INDEX,
      };
      projectionCache.set(annotation.id, {
        source: annotation,
        data: annotation.data,
        extent: undefined,
        expandParent: undefined,
        zIndex: WORKFLOW_ANNOTATION_Z_INDEX,
        hidden: false,
        projected,
      });
      return projected;
    });
    for (const cachedId of projectionCache.keys()) {
      if (!liveIds.has(cachedId)) {
        projectionCache.delete(cachedId);
      }
    }
    return [
      ...projectedAnnotations,
      ...executableNodes.filter((node) => node.parentId === undefined),
      ...executableNodes.filter((node) => node.parentId !== undefined),
    ];
  }, [
    annotations,
    nodes,
    collapsedIterations,
    memberCountByIteration,
    temporarilyExpandedIterationIds,
  ]);
  const canvasEdges = useMemo(
    () => projectIterationEdges({ nodes, edges }, collapsedIterations),
    [collapsedIterations, edges, nodes],
  );
  // React Flow only reports drag positions through `onNodesChange`; in this
  // controlled setup a dragged card moves on screen only when the changes are
  // applied back to the `nodes` prop. The editor deliberately keeps mid-drag
  // ticks off its top-level state (re-rendering the whole editor per pointer
  // move caused the drag jitter), so the canvas mirrors live drag geometry
  // into this local overlay instead. It is discarded the moment the drop
  // commit (or an aborted gesture) lands.
  const [liveDragNodes, setLiveDragNodes] = useState<
    WorkflowCanvasNode[] | null
  >(null);
  const [alignmentGuides, setAlignmentGuides] = useState<AlignmentGuide[]>([]);
  const renderedNodes = useMemo(() => {
    const all = liveDragNodes ?? canvasNodes;
    if (!stages?.active) return all;
    const visible = new Set(
      all
        .filter((n) => stages.marks.get(n.id)?.stage.id === stages.active)
        .flatMap((n) => [n.id, n.parentId]),
    );
    return all.map((n) =>
      visible.has(n.id) ? n : { ...n, style: { ...n.style, opacity: 0.28 } },
    );
  }, [liveDragNodes, canvasNodes, stages]);
  const reconnectingEdgeIdRef = useRef<string | null>(null);

  /** Rejects self-loops, duplicate directed edges, and edges that cross an iteration
   * region boundary in a direction the composite runtime cannot honor: a member's edge
   * must stay inside its region, and only the owner's internal-start handle may enter. */
  const isValidConnection = useCallback(
    (connection: Connection | Edge): boolean =>
      isValidWorkflowConnection({
        connection,
        nodes,
        edges,
        reconnectingEdgeId: reconnectingEdgeIdRef.current,
      }),
    [nodes, edges],
  );

  const connectionState = useMemo(() => {
    const draft = connectionDraft;
    return {
      connectionCandidateEndpoint:
        connectionCandidateNodeId !== null && draft !== null
          ? candidateEndpointOf(draft)
          : null,
      connectionCandidateNodeId,
      connectionCandidateHandleId,
    };
  }, [connectionCandidateNodeId, connectionCandidateHandleId, connectionDraft]);

  useEffect(
    () => () => {
      if (connectionCandidateFrameRef.current !== null) {
        cancelAnimationFrame(connectionCandidateFrameRef.current);
      }
    },
    [],
  );

  const appliedPreviewRef = useRef<typeof previewedVersion | undefined>(
    undefined,
  );
  useEffect(() => {
    // Version preview replaces the displayed graph without remounting the
    // history popover, so the viewport follows that snapshot. Autosave also
    // writes the live viewport back into state; reapplying it here snaps the
    // camera away from "scroll to selected node".
    if (appliedPreviewRef.current === previewedVersion) {
      return;
    }
    appliedPreviewRef.current = previewedVersion;
    void setViewport(initialViewport);
  }, [initialViewport, previewedVersion, setViewport]);

  /**
   * Mirrors mid-drag position ticks into the local overlay so dragged cards
   * track the pointer, while the editor records the same ticks on workflowRef
   * and commits once on drop. The overlay applies the editor's exact filtered
   * change set so what you see is what the drop will commit. Kept referentially
   * stable so React Flow's memoized graph view skips re-rendering mid-drag.
   */
  const handleNodesChange = useCallback(
    (changes: NodeChange<WorkflowCanvasNode>[]): void => {
      const appliedChanges = withoutExtentClampPositions(changes);
      const dragMove = isNodeDragGestureActive(appliedChanges);
      const dragStop = appliedChanges.some(
        (change) => change.type === "position" && change.dragging === false,
      );
      if (dragMove || dragStop) {
        const base = preserveLiveMeasurements(canvasNodes, getInternalNode);
        const proposed = applyNodeChanges(appliedChanges, base);
        const zoom = getViewport().zoom;
        const aligned = applyDragAlignment(
          appliedChanges,
          proposed,
          WORKFLOW_ALIGNMENT_SCREEN_PX / (zoom > 0 ? zoom : 1),
        );
        // applyNodeChanges and the editor both take a mutable change list.
        const alignedChanges = [...aligned.changes];
        if (dragMove) {
          setLiveDragNodes(applyNodeChanges(alignedChanges, base));
          setAlignmentGuides(aligned.guides);
        } else {
          // The final drop tick lands right before onNodeDragStop and also after
          // an aborted gesture (e.g. the dragged node was deleted mid-drag), where
          // no drag-stop callback follows. Never let the overlay linger stale.
          setLiveDragNodes(null);
          setAlignmentGuides([]);
        }
        onNodesChange(alignedChanges);
        return;
      }
      onNodesChange(changes);
    },
    [canvasNodes, getInternalNode, getViewport, onNodesChange],
  );

  /** Drops the live drag overlay once the editor publishes the drop commit. */
  const handleNodeDragStop = useCallback(
    (
      event: MouseEvent | TouchEvent,
      node: WorkflowCanvasNode,
      draggedNodes: WorkflowCanvasNode[],
    ): void => {
      setLiveDragNodes(null);
      onNodeDragStop(event, node, draggedNodes);
    },
    [onNodeDragStop],
  );

  /** Updates candidate state only when the card or its chosen port changes. */
  const commitConnectionCandidate = useCallback(
    (candidate: ConnectionCandidate | null): void => {
      const candidateNodeId = candidate?.nodeId ?? null;
      const candidateHandleId = candidate?.sourceHandleId ?? null;
      if (
        connectionCandidateNodeIdRef.current === candidateNodeId &&
        connectionCandidateHandleIdRef.current === candidateHandleId
      ) {
        return;
      }
      connectionCandidateNodeIdRef.current = candidateNodeId;
      connectionCandidateHandleIdRef.current = candidateHandleId;
      setConnectionCandidateNodeId(candidateNodeId);
      setConnectionCandidateHandleId(candidateHandleId);
    },
    [],
  );

  /** Clears connection-only state after React Flow has completed or cancelled a gesture. */
  const finishConnectionGesture = useCallback((): void => {
    if (connectionCandidateFrameRef.current !== null) {
      cancelAnimationFrame(connectionCandidateFrameRef.current);
      connectionCandidateFrameRef.current = null;
    }
    connectionCandidatePointRef.current = null;
    updateConnectionDraft(null);
    reconnectingEdgeIdRef.current = null;
    commitConnectionCandidate(null);
  }, [commitConnectionCandidate, updateConnectionDraft]);

  /** Records either drag direction so nearby cards can provide a forgiving endpoint. */
  const startConnection = useCallback(
    (params: OnConnectStartParams): void => {
      // React Flow also emits the generic connection lifecycle while reconnecting.
      // The reconnect draft must remain authoritative or a moved endpoint becomes
      // an accidental new edge.
      if (reconnectingEdgeIdRef.current !== null || params.nodeId === null) {
        return;
      }
      if (params.handleType !== "source" && params.handleType !== "target") {
        return;
      }
      updateConnectionDraft(
        params.handleType === "source"
          ? {
              kind: "new",
              endpoint: "source",
              source: params.nodeId,
              sourceHandle: params.handleId,
            }
          : {
              kind: "new",
              endpoint: "target",
              target: params.nodeId,
              targetHandle: params.handleId,
            },
      );
    },
    [updateConnectionDraft],
  );

  /** Reopens a collapsed inspector for a workflow card click; drag-collapse keeps
   * the node selected, so a same-node click is a no-op for React Flow selection. */
  const handleNodeClick = useCallback(
    (event: ReactMouseEvent, node: WorkflowCanvasNode): void => {
      // Keep pointer selection on the canvas when the inspector changes focus.
      if (
        event.target instanceof Element &&
        !event.target.closest("button, input, textarea, [contenteditable]")
      ) {
        const graph = event.target.closest<HTMLElement>(
          "[data-workflow-graph]",
        );
        if (
          graph &&
          (event.shiftKey ||
            event.ctrlKey ||
            event.metaKey ||
            !graph.contains(document.activeElement))
        ) {
          graph.focus({ preventScroll: true });
        }
      }
      if (
        node.type === WORKFLOW_FLOW_NODE_TYPE &&
        inspectorCollapsed &&
        inspectorAvailable
      ) {
        onExpandInspector();
      }
    },
    [inspectorCollapsed, inspectorAvailable, onExpandInspector],
  );

  const openSelectionMenu = useCallback(
    (
      event: {
        clientX: number;
        clientY: number;
        preventDefault: () => void;
        stopPropagation: () => void;
      },
      deleteIds: readonly string[],
    ): void => {
      event.preventDefault();
      event.stopPropagation();
      setSelectionMenu({
        x: event.clientX,
        y: event.clientY,
        deleteIds: [...deleteIds],
      });
    },
    [],
  );

  /** Preserve the existing selection when right-clicking one of its nodes. */
  const handleNodeContextMenu = useCallback(
    (event: ReactMouseEvent, node: WorkflowCanvasNode): void => {
      if (readOnly) {
        return;
      }
      const selectedIds = nodes
        .filter((candidate) => candidate.selected)
        .map((candidate) => candidate.id);
      openSelectionMenu(
        event,
        node.type === WORKFLOW_FLOW_NODE_TYPE && node.selected === true
          ? selectedIds
          : [node.id],
      );
      if (node.type !== WORKFLOW_FLOW_NODE_TYPE || node.selected === true) {
        return;
      }
      onNodesChange([
        ...selectedIds.map((id) => ({
          id,
          type: "select" as const,
          selected: false,
        })),
        { id: node.id, type: "select" as const, selected: true },
      ]);
    },
    [nodes, onNodesChange, openSelectionMenu, readOnly],
  );

  const handlePaneContextMenu = useCallback(
    (event: ReactMouseEvent | MouseEvent): void => {
      if (readOnly) {
        return;
      }
      openSelectionMenu(
        event,
        nodes
          .filter((candidate) => candidate.selected)
          .map((candidate) => candidate.id),
      );
    },
    [nodes, openSelectionMenu, readOnly],
  );

  /** Multi-select draws a selection rect; right-clicks there do not hit a node. */
  const handleSelectionContextMenu = useCallback(
    (event: ReactMouseEvent, selectedNodes: WorkflowCanvasNode[]): void => {
      if (readOnly) {
        return;
      }
      openSelectionMenu(
        event,
        selectedNodes
          .filter((node) => node.type === WORKFLOW_FLOW_NODE_TYPE)
          .map((node) => node.id),
      );
    },
    [openSelectionMenu, readOnly],
  );

  const deleteMenuNodes = useCallback((): void => {
    if (selectionMenu === null || selectionMenu.deleteIds.length === 0) {
      return;
    }
    void deleteElements({
      nodes: selectionMenu.deleteIds.map((id) => ({ id })),
    });
  }, [deleteElements, selectionMenu]);
  const menuWorkflowNodes =
    selectionMenu === null
      ? []
      : nodes.filter((node) => selectionMenu.deleteIds.includes(node.id));

  /** Deletes an edge on double click through React Flow's own removal pipeline. */
  const handleEdgeDoubleClick = useCallback(
    (_event: unknown, edge: Edge): void => {
      void deleteElements({ edges: [edge] });
    },
    [deleteElements],
  );

  /** Marks the reconnecting edge so the generic connect lifecycle cannot overtake it. */
  const handleReconnectStart = useCallback(
    (_event: unknown, edge: Edge, handleType: HandleType): void => {
      reconnectingEdgeIdRef.current = edge.id;
      updateConnectionDraft(reconnectDraft(edge, handleType));
    },
    [updateConnectionDraft],
  );

  /** Forwards React Flow's generic connect-start lifecycle to the draft tracker. */
  const handleConnectStart = useCallback(
    (_event: unknown, params: OnConnectStartParams): void => {
      startConnection(params);
    },
    [startConnection],
  );

  /** Adds a note centered in the visible canvas rather than at the graph origin. */
  function addAnnotationAtViewportCenter(): void {
    const bounds = canvasRef.current?.getBoundingClientRect();
    if (bounds === undefined) {
      return;
    }
    const center = screenToFlowPosition({
      x: bounds.left + bounds.width / 2,
      y: bounds.top + bounds.height / 2,
    });
    onAddAnnotation(
      snapNodePosition({
        x: center.x - WORKFLOW_ANNOTATION_WIDTH / 2,
        y: center.y - WORKFLOW_ANNOTATION_HEIGHT / 2,
      }),
    );
  }

  /** Applies layout, then frames executable nodes after React Flow receives their positions. */
  function organizeAndFrameNodes(): void {
    onOrganize();
    requestAnimationFrame(() => {
      void fitView({
        nodes: nodes.map((node) => ({ id: node.id })),
        duration: 240,
        maxZoom: 1,
        minZoom: MIN_WORKFLOW_ZOOM,
        padding: 0.16,
      });
    });
  }

  /**
   * Coalesces whole-card hit testing to one check per animation frame so React
   * Flow can update the preview endpoint before candidate detection does DOM work.
   */
  function updateConnectionCandidate(
    event: ReactPointerEvent<HTMLDivElement>,
  ): void {
    if (connectionDraft === null) {
      return;
    }
    connectionCandidatePointRef.current = {
      x: event.clientX,
      y: event.clientY,
    };
    if (connectionCandidateFrameRef.current !== null) {
      return;
    }
    connectionCandidateFrameRef.current = requestAnimationFrame(() => {
      connectionCandidateFrameRef.current = null;
      const draft = connectionDraft;
      const point = connectionCandidatePointRef.current;
      if (draft === null || point === null) {
        return;
      }
      const candidate = connectionCandidateAtPoint(draft, point);
      commitConnectionCandidate(
        candidate !== null &&
          isValidConnection(
            connectionForCandidate(
              draft,
              candidate.nodeId,
              candidate.sourceHandleId,
            ),
          )
          ? candidate
          : null,
      );
    });
  }

  /** Commits a card drop when React Flow did not hit the card's smaller target handle. */
  const finishNewConnection = useCallback(
    (
      event: MouseEvent | TouchEvent,
      connectionState: FinalConnectionState,
    ): void => {
      const draft = connectionDraft;
      // A reconnect has its own end callback. Clearing it from this generic
      // callback makes the later reconnect end look like a cancelled gesture.
      if (draft?.kind !== "new") {
        return;
      }
      const point = connectionEndClientPoint(event);
      if (connectionState.isValid !== true && point !== null) {
        const candidate = connectionCandidateAtPoint(draft, point);
        if (candidate !== null) {
          const connection = connectionForCandidate(
            draft,
            candidate.nodeId,
            candidate.sourceHandleId,
          );
          if (isValidConnection(connection)) {
            onConnect(connection);
          }
        }
      }
      finishConnectionGesture();
    },
    [connectionDraft, isValidConnection, onConnect, finishConnectionGesture],
  );

  /** Commits a source or target reconnect when it is released anywhere on a valid card. */
  const finishReconnect = useCallback(
    (
      event: MouseEvent | TouchEvent,
      edge: Edge,
      _handleType: HandleType,
      connectionState: FinalConnectionState,
    ): void => {
      // React Flow captures this callback on mousedown, before the reconnect
      // draft reaches React state. Read the ref so a whole-card release sees it.
      const draft = connectionDraftRef.current;
      const point = connectionEndClientPoint(event);
      if (connectionState.isValid !== true && draft?.kind === "reconnect") {
        const candidate =
          point === null ? null : connectionCandidateAtPoint(draft, point);
        if (candidate !== null) {
          const connection = connectionForCandidate(
            draft,
            candidate.nodeId,
            candidate.sourceHandleId,
          );
          // Released back on its own card: same edge, nothing to commit.
          if (
            !isUnchangedReconnect(edge, connection) &&
            isValidConnection(connection)
          ) {
            onReconnect(edge, connection);
          }
        }
      }
      finishConnectionGesture();
    },
    [isValidConnection, onReconnect, finishConnectionGesture],
  );

  /** Adds a clicked catalog item to the center of the currently visible canvas. */
  function addNodeAtViewportCenter(kind: WorkflowNodeKind): void {
    const bounds = canvasRef.current?.getBoundingClientRect();
    if (bounds === undefined) {
      onAddNode(kind, nodePositionAt({ x: 0, y: 0 }));
      return;
    }
    const point = screenToFlowPosition(
      {
        x: bounds.left + bounds.width / 2,
        y: bounds.top + bounds.height / 2,
      },
      { snapToGrid: false },
    );
    onAddNode(kind, snapNodePosition(nodePositionAt(point)));
  }

  /** Adds a pointer-dragged catalog node only when it is released over this canvas. */
  function dropNodeAtClientPosition(
    kind: WorkflowNodeKind,
    position: XYPosition,
  ): void {
    const bounds = canvasRef.current?.getBoundingClientRect();
    if (
      bounds === undefined ||
      position.x < bounds.left ||
      position.x > bounds.right ||
      position.y < bounds.top ||
      position.y > bounds.bottom
    ) {
      return;
    }
    const flowPoint = screenToFlowPosition(
      { x: position.x, y: position.y },
      { snapToGrid: false },
    );
    const droppedOverIteration = nodes.some((node) => {
      if (node.data.kind !== "iteration") {
        return false;
      }
      const size = iterationExpandedSize(node);
      const width = collapsedIterations.has(node.id)
        ? WORKFLOW_ITERATION_COLLAPSED_WIDTH
        : size.width;
      const height = collapsedIterations.has(node.id)
        ? WORKFLOW_ITERATION_COLLAPSED_HEIGHT
        : size.height;
      return (
        flowPoint.x >= node.position.x &&
        flowPoint.x <= node.position.x + width &&
        flowPoint.y >= node.position.y &&
        flowPoint.y <= node.position.y + height
      );
    });
    if (droppedOverIteration) {
      toast.message(t("settings.workflow.iteration.useInternalAdd"));
      return;
    }
    onAddNode(kind, snapNodePosition(nodePositionAt(flowPoint)));
  }

  /**
   * Blocks pan starts in the thin horizontal strip where resizable panel
   * handles overlap the canvas, and absorbs blank-pane presses inside the
   * open inspector's left-edge buffer so near-miss clicks never collapse it.
   */
  function handleCanvasPointerDown(
    event: ReactPointerEvent<HTMLDivElement>,
  ): void {
    const bounds = event.currentTarget.getBoundingClientRect();
    const blankPane = isBlankCanvasPaneTarget(event.target);
    if (
      isPointInCanvasResizeGuard(event.clientX, bounds) ||
      (blankPane &&
        isPointInInspectorEdgeBuffer(event.clientX, bounds, inspectorOpen))
    ) {
      event.stopPropagation();
      return;
    }
    if (
      event.button === 0 &&
      blankPane &&
      event.target instanceof HTMLElement
    ) {
      event.target.closest<HTMLElement>("[data-workflow-graph]")?.focus({
        preventScroll: true,
      });
    }
  }

  /**
   * Guards blank-pane clicks inside the open inspector's left-edge buffer, and
   * otherwise syncs React Flow's `multiSelectionActive` flag to the click
   * event's actual modifier state right before node/edge click handlers read it.
   * `@xyflow/react`'s `useKeyPress` clears `multiSelectionActive` on any `keyup`
   * while a modifier is still held (for example after `Ctrl+C` while keeping
   * `Ctrl` down), which would otherwise replace the selection on the next click.
   */
  function handleCanvasClickCapture(
    event: ReactMouseEvent<HTMLDivElement>,
  ): void {
    if (isBlankCanvasPaneTarget(event.target) && inspectorOpen) {
      const bounds = event.currentTarget.getBoundingClientRect();
      if (isPointInInspectorEdgeBuffer(event.clientX, bounds, true)) {
        event.stopPropagation();
        event.preventDefault();
        return;
      }
    }

    const multiSelect =
      !readOnly && (event.ctrlKey || event.metaKey || event.shiftKey);
    const previous = store.getState().multiSelectionActive;
    if (previous === multiSelect) {
      return;
    }
    store.setState({ multiSelectionActive: multiSelect });
    queueMicrotask(() => {
      if (store.getState().multiSelectionActive === multiSelect) {
        store.setState({ multiSelectionActive: previous });
      }
    });
  }

  return (
    <div className="relative min-h-0 min-w-0 flex-1">
      <div
        ref={canvasRef}
        className="absolute inset-0 touch-none outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        aria-label={t("settings.workflow.canvas")}
        data-workflow-edge-count={edges.length}
        data-workflow-node-count={nodes.length}
        onClickCapture={handleCanvasClickCapture}
        onPointerDownCapture={handleCanvasPointerDown}
        onPointerMoveCapture={updateConnectionCandidate}
      >
        <WorkflowConnectionStateProvider value={connectionState}>
          <WorkflowIterationActionsProvider
            capabilities={capabilities}
            nodes={nodes}
            edges={edges}
            readOnly={readOnly}
            onInsert={onInsertContainerNode}
            onToggleCollapsed={toggleIteration}
          >
            <WorkflowEdgeHoverProvider>
              <WorkflowEdgeHoverBridge>
                {(edgeHover) => (
                  <ReactFlow
                    ref={setFlowElement}
                    className="workflow-flow bg-[var(--wf-surface-canvas)]"
                    data-workflow-graph=""
                    tabIndex={-1}
                    data-interaction-mode={interactionMode}
                    nodes={renderedNodes}
                    onlyRenderVisibleElements={renderedNodes.length >= 80}
                    edges={canvasEdges}
                    nodeTypes={nodeTypes}
                    edgeTypes={edgeTypes}
                    defaultViewport={initialViewport}
                    minZoom={MIN_WORKFLOW_ZOOM}
                    maxZoom={MAX_WORKFLOW_ZOOM}
                    proOptions={{ hideAttribution: true }}
                    nodesFocusable
                    edgesFocusable
                    nodesDraggable={!readOnly}
                    nodesConnectable={!readOnly}
                    elementsSelectable={!readOnly}
                    elevateNodesOnSelect={false}
                    edgesReconnectable={!readOnly}
                    reconnectRadius={28}
                    connectionRadius={24}
                    deleteKeyCode={
                      readOnly
                        ? WORKFLOW_NO_KEY_CODES
                        : WORKFLOW_DELETE_KEY_CODES
                    }
                    multiSelectionKeyCode={
                      readOnly
                        ? WORKFLOW_NO_KEY_CODES
                        : WORKFLOW_MULTI_SELECT_KEY_CODES
                    }
                    snapGrid={WORKFLOW_SNAP_GRID}
                    snapToGrid
                    // Auto-pan under a clamped iteration member moves the viewport while
                    // the node sticks to the frame edge, so the card jitters relative to
                    // the pointer. Users can still pan with the hand tool / middle drag.
                    autoPanOnNodeDrag={false}
                    panOnScroll={false}
                    zoomOnScroll
                    zoomOnPinch
                    // Left-drag box-selects multiple nodes; middle-drag keeps panning.
                    panOnDrag={
                      interactionMode === "hand"
                        ? WORKFLOW_PAN_ON_DRAG_HAND
                        : WORKFLOW_PAN_ON_DRAG_POINTER
                    }
                    selectionOnDrag={!readOnly && interactionMode === "pointer"}
                    selectNodesOnDrag={false}
                    isValidConnection={isValidConnection}
                    onMoveStart={(_, viewport) => {
                      gestureStart.current = viewport;
                    }}
                    onMoveEnd={(event, viewport) => {
                      const start = gestureStart.current;
                      gestureStart.current = null;
                      if (
                        event &&
                        !readOnly &&
                        (!start ||
                          start.x !== viewport.x ||
                          start.y !== viewport.y ||
                          start.zoom !== viewport.zoom)
                      )
                        onViewportEdit?.();
                    }}
                    onNodesChange={handleNodesChange}
                    onEdgesChange={onEdgesChange}
                    onBeforeDelete={onBeforeDelete}
                    onDelete={onDelete}
                    onNodeDragStart={onNodeDragStart}
                    onNodeDragStop={handleNodeDragStop}
                    onNodeClick={handleNodeClick}
                    onNodeContextMenu={handleNodeContextMenu}
                    onSelectionContextMenu={handleSelectionContextMenu}
                    onPaneContextMenu={handlePaneContextMenu}
                    onConnectStart={handleConnectStart}
                    onConnect={onConnect}
                    onConnectEnd={finishNewConnection}
                    onReconnectStart={handleReconnectStart}
                    onReconnect={onReconnect}
                    onReconnectEnd={finishReconnect}
                    onEdgeDoubleClick={handleEdgeDoubleClick}
                    onEdgeMouseEnter={edgeHover.onEdgeMouseEnter}
                    onEdgeMouseLeave={edgeHover.onEdgeMouseLeave}
                    connectionLineComponent={WorkflowConnectionLine}
                    elevateEdgesOnSelect
                    defaultEdgeOptions={DEFAULT_EDGE_OPTIONS}
                    connectionLineStyle={CONNECTION_LINE_STYLE}
                  >
                    <Background
                      id="workflow-dots"
                      variant={BackgroundVariant.Dots}
                      gap={20}
                      size={1.25}
                      color="color-mix(in oklab, var(--foreground) 14%, transparent)"
                    />
                    <WorkflowAlignmentGuides guides={alignmentGuides} />
                    <WorkflowFlowOverview
                      flowElement={flowElement}
                      nodeCount={nodes.length}
                    />
                  </ReactFlow>
                )}
              </WorkflowEdgeHoverBridge>
            </WorkflowEdgeHoverProvider>
          </WorkflowIterationActionsProvider>
        </WorkflowConnectionStateProvider>

        {/* Keep inspector restore, stage nav, and version history on one top strip clear of the minimap below. */}
        <div className="pointer-events-none absolute inset-x-3 top-3 z-40 flex items-center gap-2">
          {inspectorCollapsed && inspectorAvailable && (
            <div className="pointer-events-auto shrink-0">
              <WorkflowCanvasInspectorRestore
                onExpandInspector={onExpandInspector}
              />
            </div>
          )}
          <div className="min-w-0 flex-1">
            <StageNavigation />
          </div>
          <div className="pointer-events-auto ml-auto flex min-w-0 shrink-0 items-center gap-2">
            <WorkflowVersionHistory
              versions={versionHistory}
              previewedVersion={previewedVersion}
              activeVersion={activeVersion}
              draftUpdatedAt={draftUpdatedAt}
              onPreviewVersion={onPreviewVersion}
              onActivateVersion={onActivateVersion}
              onPublishDraft={onPublishDraft}
              onDeleteVersion={onDeleteVersion}
            />
          </div>
        </div>
        <WorkflowCanvasTools
          mode={interactionMode}
          readOnly={readOnly}
          onModeChange={setInteractionMode}
          onConfigureGlobalVariables={onConfigureGlobalVariables}
          onAddAnnotation={addAnnotationAtViewportCenter}
          onOrganize={organizeAndFrameNodes}
        />
      </div>

      {/* Keep history, add-node catalog, viewport controls, and the floating scroll pill in one bottom overlay stack outside the canvas capture root; narrow bars wrap the catalog onto its own row via container query without colliding with the floating pill above it. */}
      <div className="pointer-events-none absolute inset-x-3 bottom-3 z-40 flex flex-col gap-2">
        {scrollSelectedNode !== undefined && scrollSelectedNode !== null && (
          <div className="flex justify-center">
            <div className="pointer-events-auto">{scrollSelectedNode}</div>
          </div>
        )}
        <div
          data-workflow-bottom-bar=""
          className="flex w-full flex-wrap items-end justify-between gap-2"
        >
          <div className="pointer-events-auto shrink-0">
            <WorkflowHistoryControls
              canUndo={canUndo}
              canRedo={canRedo}
              past={historyPast}
              future={historyFuture}
              currentEvent={historyCurrentEvent}
              currentMeta={historyCurrentMeta}
              readOnly={readOnly}
              onUndo={onUndo}
              onRedo={onRedo}
              onJump={onHistoryJump}
              onClear={onClearHistory}
            />
          </div>
          {!readOnly && (
            <div
              data-workflow-controls
              data-workflow-bottom-bar-catalog=""
              className="flex min-w-0 flex-1 justify-center"
            >
              <div className="pointer-events-auto min-w-0 max-w-full">
                <WorkflowNodeCatalog
                  capabilities={capabilities}
                  hasStartNode={nodes.some(
                    (node) => node.data.kind === "start",
                  )}
                  onAdd={addNodeAtViewportCenter}
                  onDrop={dropNodeAtClientPosition}
                />
              </div>
            </div>
          )}
          <div className="pointer-events-auto shrink-0">
            <WorkflowCanvasControls defaultViewport={DEFAULT_VIEWPORT} inline />
          </div>
        </div>
      </div>
      {selectionMenu !== null && !readOnly && (
        <WorkflowSelectionMenu
          point={selectionMenu}
          selectedCount={selectionMenu.deleteIds.length}
          canCopy={menuWorkflowNodes.length > 0}
          canCut={menuWorkflowNodes.some(isCuttableWorkflowNode)}
          canPaste={canPasteSelection}
          canDelete={selectionMenu.deleteIds.length > 0}
          canAlign={
            selectionAlignRootCount(nodes, selectionMenu.deleteIds) >= 2
          }
          canDistribute={
            selectionAlignRootCount(nodes, selectionMenu.deleteIds) >= 3
          }
          onCut={() => onCutSelection(selectionMenu.deleteIds)}
          onCopy={() => onCopySelection(selectionMenu.deleteIds)}
          onPaste={onPasteSelection}
          onDuplicate={() => onDuplicateSelection(selectionMenu.deleteIds)}
          onAlign={onAlignSelection}
          onDelete={deleteMenuNodes}
          onClose={closeSelectionMenu}
        />
      )}
    </div>
  );
}

/** Draws alignment guides in flow space so they follow pan and zoom. */
function WorkflowAlignmentGuides({ guides }: { guides: AlignmentGuide[] }) {
  if (guides.length === 0) {
    return null;
  }
  return (
    <ViewportPortal>
      <svg
        className="pointer-events-none overflow-visible"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          width: 1,
          height: 1,
          overflow: "visible",
          zIndex: 1000,
        }}
      >
        {guides.map((guide) => (
          <line
            key={`${guide.orientation}:${guide.position}:${guide.start}:${guide.end}`}
            data-workflow-alignment-guide={guide.orientation}
            x1={guide.orientation === "vertical" ? guide.position : guide.start}
            y1={guide.orientation === "vertical" ? guide.start : guide.position}
            x2={guide.orientation === "vertical" ? guide.position : guide.end}
            y2={guide.orientation === "vertical" ? guide.end : guide.position}
            stroke="var(--wf-accent)"
            strokeWidth={1}
            strokeDasharray="3 3"
            vectorEffect="non-scaling-stroke"
          />
        ))}
      </svg>
    </ViewportPortal>
  );
}
