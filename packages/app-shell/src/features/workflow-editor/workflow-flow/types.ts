import type { ReactNode } from "react";
import type {
  Edge,
  Node,
  OnConnect,
  OnBeforeDelete,
  OnDelete,
  OnEdgesChange,
  OnNodesChange,
  OnNodeDrag,
  OnReconnect,
  Viewport,
  XYPosition,
} from "@xyflow/react";
import type {
  MockWorkflowVersion,
  WorkflowCapabilities,
  WorkflowAnnotationData,
  WorkflowAnnotationNode,
  WorkflowNodeData,
  WorkflowNodeKind,
} from "@ora/workflow-mock";
import type {
  WorkflowHistoryEvent,
  WorkflowHistoryStep,
} from "../workflow-history";
import type { WorkflowContainerInsertion } from "../workflow-container-insertion";

export type WorkflowCanvasNode =
  Node<WorkflowNodeData, "workflow"> | WorkflowAnnotationNode;

/** Defines the React Flow element boundary consumed by the workflow canvas. */
export interface WorkflowCanvasProps {
  capabilities: WorkflowCapabilities;
  nodes: Node<WorkflowNodeData, "workflow">[];
  annotations: WorkflowAnnotationNode[];
  edges: Edge[];
  initialViewport: Viewport;
  /** Presentation-only expansions requested when locating nodes; never authored graph data. */
  temporarilyExpandedIterationIds?: ReadonlySet<string>;
  onViewportEdit?: () => void;
  onNodesChange: OnNodesChange<WorkflowCanvasNode>;
  onEdgesChange: OnEdgesChange<Edge>;
  onAddNode: (kind: WorkflowNodeKind, position: XYPosition) => void;
  onInsertContainerNode: (
    kind: WorkflowNodeKind,
    insertion: WorkflowContainerInsertion,
  ) => void;
  onToggleIterationCollapsed: (iterationId: string) => void;
  onAddAnnotation: (position: XYPosition) => void;
  onUpdateAnnotation: (
    id: string,
    data: Partial<WorkflowAnnotationData>,
  ) => void;
  onOrganize: () => void;
  onConnect: OnConnect;
  onReconnect: OnReconnect<Edge>;
  onBeforeDelete: OnBeforeDelete<WorkflowCanvasNode, Edge>;
  onDelete: OnDelete<WorkflowCanvasNode, Edge>;
  onNodeDragStart: OnNodeDrag<WorkflowCanvasNode>;
  onNodeDragStop: OnNodeDrag<WorkflowCanvasNode>;
  onDeleteAnnotation: (id: string) => void;
  canPasteSelection: boolean;
  onCutSelection: (ids: string[]) => void;
  onCopySelection: (ids: string[]) => void;
  onPasteSelection: () => void;
  onDuplicateSelection: (ids: string[]) => void;
  onAlignSelection: (mode: "left" | "top" | "distribute-x") => void;
  canUndo: boolean;
  canRedo: boolean;
  historyPast: WorkflowHistoryStep[];
  historyFuture: WorkflowHistoryStep[];
  historyCurrentEvent: WorkflowHistoryEvent | null;
  historyCurrentMeta?: WorkflowHistoryStep["meta"];
  onUndo: () => void;
  onRedo: () => void;
  onHistoryJump: (direction: "past" | "future", steps: number) => void;
  onClearHistory: () => void;
  inspectorCollapsed: boolean;
  inspectorAvailable: boolean;
  onExpandInspector: () => void;
  onConfigureGlobalVariables: () => void;
  versionHistory: MockWorkflowVersion[];
  previewedVersion: MockWorkflowVersion | null;
  /** Version string of the workflow's currently active published snapshot, if any. */
  activeVersion: string | null;
  /** Formatted last-edit time of the draft (workflow_snapshots.updated_at). */
  draftUpdatedAt?: string;
  onPreviewVersion: (version: MockWorkflowVersion | null) => void;
  onActivateVersion: (version: MockWorkflowVersion) => void;
  /** Opens the same publish flow as the header, freezing the current draft. */
  onPublishDraft: () => void;
  onDeleteVersion: (version: MockWorkflowVersion) => void;
  /** Optional compact floating control stacked above the bottom dock. */
  scrollSelectedNode?: ReactNode;
  readOnly: boolean;
}
