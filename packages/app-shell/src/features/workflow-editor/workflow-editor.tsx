import { SummaryCatalog } from "./workflow-flow/summary-catalog";
import { changesPorts } from "./stage-overview-layout";
import { StageOverview } from "./stage-overview";
import { useStageFold, useStageOverview } from "./use-stage-fold";
import { StageProvider, StageNavigation } from "./workflow-stage-navigation";
import { StageEditContext } from "./workflow-stage-context";
import { readStages, copyStages, type StageLayout } from "./workflow-stages";
import {
  LocalModelPreview,
  localModelPreview,
  noPreview,
} from "./local-model-preview";
import { useSettingsStore } from "../../state/stores/settings-store";
import { useAgentModelPreferenceStore } from "../../state/stores/agent-model-preference-store";
import { NewAgentModelDialog } from "./new-agent-model";
import { newAgentModel } from "./creation-model";
import {
  localSkillNameForReference,
  localSkillReferenceName,
  resolveWorkflowSkill,
  unresolvedWorkflowSkillLabel,
  workflowSkillLabel,
} from "./workflow-skill-reference";
import {
  currentLocalSkillReplacement,
  isMissingLocalSkill,
  bindsLocalSkill,
  localSkillReplacementCandidates,
  localSkillReplacementsStillValid,
  replaceLocalSkills,
  type LocalSkillReplacement,
} from "./workflow-skill-replacement";
import type { WorkflowContainerInsertion } from "./workflow-container-insertion";
import {
  insertOnCanvasEdge,
  nextNodeSequence,
  occupiedNodeIds,
} from "./workflow-canvas-graph";
import { insertLoopMember } from "./workflow-loop-graph";
import {
  excludedWorkflowNodeIds,
  unrecognizedWorkflowKinds,
  useWorkflowAnalysis,
} from "../../state/data/workflow-analysis";
import { WorkflowMembershipProvider } from "../workflow-node-chrome";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  addEdge,
  applyEdgeChanges,
  applyNodeChanges,
  ReactFlowProvider,
  reconnectEdge as reconnectReactFlowEdge,
  useReactFlow,
  type Connection,
  type Edge,
  type EdgeChange,
  type Node,
  type NodeChange,
  type ReactFlowJsonObject,
  type XYPosition,
} from "@xyflow/react";
import {
  IconArrowLeft,
  IconDownload,
  IconLayoutSidebarLeftExpand,
  IconRoute,
  IconVersions,
} from "@tabler/icons-react";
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
  Input,
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
  toast,
  type ResizablePanelHandle,
} from "@ora/ui";
import { DragRegion } from "../../components/drag-region";
import { WindowControls } from "../../components/window-controls";
import { useUiStore } from "../../state/stores/ui-store";
import { registerWorkflowEditorLeave } from "../../state/stores/workflow-editor-leave";
import {
  createMockWorkflowCapabilities,
  createMockWorkflowLoopGroup,
  createMockWorkflowNode,
  deriveWorkflowVariableCatalog,
  normalizeWorkflowGlobalVariables,
  normalizeWorkflowNodeAgentConfigs,
  supportsWorkflowNodeScope,
  type DemoWorkflow,
  type MockWorkflowVersion,
  type WorkflowCapabilities,
  type WorkflowGlobalVariable,
  type WorkflowAnnotationData,
  type WorkflowAnnotationNode,
  type WorkflowNodeData,
  type WorkflowNodeKind,
  type WorkflowAgentConfig,
} from "@ora/workflow-mock";
import {
  normalizeWorkflowDocument,
  WorkflowDefinitionValidationError,
  WorkflowExtensionConflict,
  parseWorkflowGraphWithReport,
  serializeWorkflowGraph,
  workflowTimestampToIso,
  type WorkflowGraphParseResult,
} from "@ora/workflow-runtime";
import type { EditorWorkflowVariable } from "./workflow-variable-display";
import { usePlatform } from "../../platform";
import { useContractsClient } from "../../contracts-client-context";
import { useAgents } from "../../state/hooks/use-agents";
import {
  availableSkills,
  resolveLocalSkillNamesForExport,
  useSkills,
} from "../../state/hooks/use-skills";
import { useProjects } from "../../state/hooks/use-projects";
import { useWorkspaces } from "../../state/hooks/use-workspaces";
import { useWorkflowAgentModels } from "../../state/hooks/use-workflow-agent-models";
import { localizeContractError } from "../../i18n/contract-error";
import { WorkflowCanvas } from "./workflow-canvas";
import { WorkflowScrollSelectedNode } from "./workflow-flow/controls";
import { isUnchangedReconnect } from "./workflow-flow/connection-gesture";
import {
  captureSelection,
  isCuttableWorkflowNode,
  isTextEntryTarget,
  materializeCopy,
  selectionFitsWorkflow,
  selectionPasteOffset,
  workflowRootStartId,
  type WorkflowSelectionCopy,
} from "./workflow-flow/duplicate-selection";
import {
  alignSelectedNodes,
  type SelectionAlignMode,
} from "./workflow-flow/selection-align";
import { collapsedIterationAncestorIds } from "./workflow-flow/scroll-geometry";
import {
  authoredWorkflowNodesEqual,
  isNodeDragGestureActive,
  isNonAuthoringNodeChanges,
  iterationFrameSizesEqual,
  organizeWorkflowNodes,
  shouldPersistWorkflowNodeChanges,
  withoutExtentClampPositions,
} from "./workflow-flow/layout";
import type { WorkflowCanvasNode } from "./workflow-flow/types";
import { WorkflowInspector } from "./workflow-inspector";
import { applyIterationDragRules } from "./workflow-iteration-containment";
import {
  applyIterationFrameResize,
  expandIterationFrames,
  insertIterationMember,
  repairIterationGraphAfterNodeDeletion,
  resolveIterationDeletionCascade,
} from "./workflow-iteration-graph";
import { WorkflowGlobalVariablesDialog } from "./workflow-global-variables-dialog";
import { workflowMcpChoices } from "./mcp-catalog";
import {
  useInstalledPlugins,
  usePluginSourceName,
} from "../../state/hooks/use-installed-plugins";
import {
  useWorkflowEditorStore,
  type WorkflowEditorLibraryActions,
} from "./workflow-editor-store";
import {
  useActivateWorkflow,
  useCopyWorkflow,
  useCreateWorkflow,
  useDeleteWorkflow,
  useDeleteWorkflowSnapshot,
  usePublishWorkflow,
  useRenameWorkflow,
  useUpdateWorkflowDraft,
  useWorkflowDraft,
  useWorkflowLibrary,
  useWorkflowVersionSnapshot,
  useWorkflowVersions,
} from "../../state/data/workflows";
import { WorkflowDraftSaveStatusLabel } from "./workflow-draft-save-status";
import { WorkflowHeaderDescription } from "./workflow-header-description";
import {
  WorkflowImportDialog,
  type WorkflowImportChoices,
  type WorkflowImportState,
} from "./workflow-import-dialog";
import { WorkflowExportDialog } from "./workflow-export-dialog";
import {
  MAX_WORKFLOW_IMPORT_BYTES,
  collectWorkflowDependencies,
  importPublishVersion,
  parseWorkflowImportFile,
  workflowExportDocument,
  serializeWorkflowExport,
} from "./workflow-transfer";
import { useLocalSkillDigests } from "./use-local-skill-digests";
import { localSkillNames } from "./workflow-skill-digest";
import { useWorkflowDraftAutosave } from "./use-workflow-draft-autosave";
import { useWorkflowHistory } from "./use-workflow-history";
import {
  captureWorkflowHistorySnapshot,
  restoreWorkflowHistorySnapshot,
  type WorkflowHistoryEvent,
  type WorkflowHistoryMeta,
} from "./workflow-history";
import {
  animatePanelWidth as animateWorkflowPanel,
  cancelPanelWidthAnimation as cancelWorkflowPanelAnimation,
} from "../../lib/panel-motion";
import {
  DEFAULT_WORKFLOW_INSPECTOR_WIDTH,
  MAX_WORKFLOW_INSPECTOR_WIDTH,
  MIN_WORKFLOW_CANVAS_WIDTH,
  MIN_WORKFLOW_INSPECTOR_WIDTH,
  resolveCommittedInspectorWidth,
  resolveWorkflowCanvasMinWidth,
  resolveWorkflowInspectorOpacity,
  resolveWorkflowInspectorWidth,
  settleWorkflowInspectorResize,
} from "./workflow-inspector-layout";

const WORKFLOW_PANEL_SETTLE_DURATION = 180;

interface WorkflowMutationOptions {
  persist?: boolean;
  history?: {
    event: WorkflowHistoryEvent;
    meta?: WorkflowHistoryMeta;
    group?: string;
  };
}

interface PendingIterationDeleteConfirmation {
  memberCount: number;
  resolve: (confirmed: boolean) => void;
}

export interface WorkflowEditorProps {
  capabilities?: WorkflowCapabilities;
}

/** Finds the first readable graph ID that does not collide with session elements. */
function uniqueGraphId(
  prefix: string,
  existingIds: Iterable<string>,
): {
  id: string;
  sequence: number;
} {
  const existing = new Set(existingIds);
  let sequence = 1;
  while (existing.has(`${prefix}-${sequence}`)) {
    sequence += 1;
  }
  return { id: `${prefix}-${sequence}`, sequence };
}

/**
 * Keeps a still-valid selection, otherwise the first remaining library row.
 * Derived during render so a cached library can start the draft query on the
 * first paint instead of flashing the loading pane until an effect writes the id.
 *
 * Create prepends the new summary to the library cache before writing this id,
 * so a just-created workflow is already "in the library" here. A missing id is
 * treated as deleted so the first remaining row can take over.
 */
function resolveSelectedWorkflowId(
  selectedWorkflowId: string | null,
  library: readonly { id: string }[] | undefined,
): string | null {
  if (library === undefined) {
    return selectedWorkflowId;
  }
  if (
    selectedWorkflowId !== null &&
    library.some((item) => item.id === selectedWorkflowId)
  ) {
    return selectedWorkflowId;
  }
  return library[0]?.id ?? null;
}

/** Narrows editor notes so they can be split from executable React Flow nodes. */
function isWorkflowAnnotationNode(
  node: WorkflowCanvasNode,
): node is WorkflowAnnotationNode {
  return node.type === "annotation";
}

function deselectCanvasElement<T extends { selected?: boolean }>(
  element: T,
): T {
  return element.selected ? { ...element, selected: false } : element;
}

/**
 * Rebuilds the live editor workflow from React Flow's mixed editor-node snapshot.
 * Selection survives because the editor owns it as UI state (the inspector reads it);
 * the persisted definition drops it at its own boundary.
 */
function workflowFromCanvasSnapshot(
  workflow: DemoWorkflow,
  graph: ReactFlowJsonObject<WorkflowCanvasNode, Edge>,
): DemoWorkflow {
  // React Flow carries a temporary collapse override to render focused iteration members.
  // The authored graph still owns the collapse flag, including whether it was absent.
  const authoredNodes = new Map(workflow.nodes.map((node) => [node.id, node]));
  const annotationDataById = new Map(
    (workflow.annotations ?? []).map((annotation) => [
      annotation.id,
      annotation.data,
    ]),
  );
  return {
    ...workflow,
    nodes: graph.nodes
      .filter(
        (node): node is Node<WorkflowNodeData, "workflow"> =>
          !isWorkflowAnnotationNode(node),
      )
      .map((node) =>
        stripDerivedWorkflowNodeFields(
          { ...node, style: authoredNodes.get(node.id)?.style },
          authoredNodes.get(node.id)?.data,
        ),
      ),
    annotations: graph.nodes
      .filter(isWorkflowAnnotationNode)
      .map((annotation) => ({
        ...annotation,
        // React Flow owns live geometry, while React state owns note content and
        // may be one render ahead when an autosave timer fires after typing.
        data: annotationDataById.get(annotation.id) ?? annotation.data,
      })),
    edges: graph.edges,
    viewport: graph.viewport,
  };
}

/**
 * Removes render-only React Flow fields before a graph is saved or exported.
 * `selected` is deliberately kept: it is editor UI state, not a render probe, and
 * dropping it here would close the open node inspector on every autosave publish.
 */
function stripDerivedWorkflowNodeFields(
  node: Node<WorkflowNodeData, "workflow">,
  authoredData: WorkflowNodeData | undefined,
): Node<WorkflowNodeData, "workflow"> {
  const persisted = { ...node };
  delete persisted.extent;
  delete persisted.expandParent;
  delete persisted.hidden;
  delete persisted.zIndex;
  delete persisted.measured;
  delete persisted.dragging;
  delete persisted.resizing;
  const data = { ...node.data };
  delete data.regionMemberCount;
  if (data.kind === "iteration" && authoredData?.kind === "iteration") {
    if (authoredData.collapsed === undefined) {
      delete data.collapsed;
    } else {
      data.collapsed = authoredData.collapsed;
    }
  }
  return { ...persisted, data };
}

/**
 * Analysis only needs reachability topology. Geometry and live probes must stay
 * out of the query key or every ResizeObserver tick re-runs analyzeWorkflow and
 * repaints unused badges that remeasure the same cards.
 */
function stripWorkflowNodeForAnalysis(
  node: Node<WorkflowNodeData, "workflow">,
): Node<WorkflowNodeData, "workflow"> {
  const data = { ...node.data };
  delete data.regionMemberCount;
  return {
    id: node.id,
    type: node.type,
    position: { x: 0, y: 0 },
    data,
    ...(node.parentId === undefined ? {} : { parentId: node.parentId }),
  };
}

/** True when selected flags match for every node id. */
function workflowSelectionEqual(
  left: readonly { id: string; selected?: boolean }[],
  right: readonly { id: string; selected?: boolean }[],
): boolean {
  if (left.length !== right.length) {
    return false;
  }
  const selectedById = new Map(
    right.map((node) => [node.id, node.selected === true]),
  );
  return left.every(
    (node) => selectedById.get(node.id) === (node.selected === true),
  );
}

/**
 * Builds the notice shown when a load dropped nodes this version cannot render.
 *
 * A node dropped for being malformed has no kind to name, so those report as an unknown kind
 * rather than an empty parenthesis.
 */
function unsupportedNodesMessage(
  t: TFunction,
  dropped: WorkflowGraphParseResult,
): string {
  return t("settings.workflow.unsupportedNodesSkipped", {
    count: dropped.droppedNodeCount,
    kinds:
      dropped.droppedNodeKinds.length > 0
        ? dropped.droppedNodeKinds.join(", ")
        : t("settings.workflow.unsupportedNodesUnknownKind"),
  });
}

/** Provides one React Flow store to the canvas and its sibling inspector. */
export function WorkflowEditor(props: WorkflowEditorProps = {}) {
  return (
    <ReactFlowProvider>
      <WorkflowEditorContent {...props} />
    </ReactFlowProvider>
  );
}

/** Owns the selected draft graph and publishes library actions to the sidebar list. */
function WorkflowEditorContent({
  capabilities: capabilitiesOverride,
}: WorkflowEditorProps) {
  const { i18n, t } = useTranslation();
  const platform = usePlatform();
  const client = useContractsClient();
  const agentsQuery = useAgents();
  const skillsQuery = useSkills();
  const projectsQuery = useProjects();
  const workspacesQuery = useWorkspaces();
  const pluginsQuery = useInstalledPlugins();
  const pluginSourceName = usePluginSourceName();
  const agentModelsCatalog = useWorkflowAgentModels();
  const preferredAgent = useSettingsStore((s) => s.settings.agentCli);
  const remembered = useAgentModelPreferenceStore((s) =>
    preferredAgent ? s.models[preferredAgent] : undefined,
  );
  const preferredModel = newAgentModel(
    agentModelsCatalog,
    preferredAgent,
    remembered,
  );
  const [pendingCreation, setPendingCreation] = useState<{
    workflowId: string;
    kind: WorkflowNodeKind;
    target: XYPosition | WorkflowContainerInsertion;
  } | null>(null);
  const dryRunWorkspaces = useMemo(() => {
    const projectNames = new Map(
      (projectsQuery.data ?? []).map((project) => [project.id, project.name]),
    );
    return (workspacesQuery.data ?? [])
      .filter(
        (workspace) =>
          workspace.lifecycle === "active" &&
          workspace.directory.kind === "present",
      )
      .map((workspace) => {
        const projectName = projectNames.get(workspace.projectId);
        const label =
          projectName !== undefined
            ? `${projectName} (${workspace.kind})`
            : workspace.id;
        return { id: workspace.id, label };
      });
  }, [projectsQuery.data, workspacesQuery.data]);
  const { deleteElements, getViewport, toObject } = useReactFlow<
    WorkflowCanvasNode,
    Edge
  >();
  const locale =
    i18n.resolvedLanguage === "en-US" ? ("en-US" as const) : ("zh-CN" as const);
  /**
   * Uses backend-managed Agent/Skill catalogs and plugin-owned model discovery
   * for node configuration while preserving demo-only tool catalogs.
   */
  const capabilities = useMemo(() => {
    if (capabilitiesOverride !== undefined) {
      return capabilitiesOverride;
    }
    const baseCapabilities = createMockWorkflowCapabilities(locale);
    // Roles remain portable names; Skill bindings retain the selected catalog identity.
    const roles = (agentsQuery.data ?? []).map((agent) => ({
      value: agent.name,
      label: agent.name,
    }));
    const skills = availableSkills(skillsQuery.data ?? []).map((skill) => ({
      value: skill.id,
      ...workflowSkillLabel(skill, pluginSourceName, t),
    }));
    const mcps = workflowMcpChoices(pluginsQuery.data ?? []);
    const agentModels = agentModelsCatalog.agentModels;
    return {
      ...baseCapabilities,
      agentModels,
      roles,
      skills,
      resolveSkill: (reference: string) => {
        const resolved = resolveWorkflowSkill(
          reference,
          skillsQuery.data ?? [],
          skillsQuery.retiredSkillIds,
        );
        if (resolved.status === "missing" || resolved.status === "ambiguous") {
          return {
            value: reference,
            ...unresolvedWorkflowSkillLabel(
              reference,
              resolved.status,
              t,
              localSkillNameForReference(
                reference,
                skillsQuery.retiredSkillIds,
                skillsQuery.localSkillNamesForExport,
              ),
            ),
            status: resolved.status,
          };
        }
        return {
          value: resolved.skill.id,
          catalogId: resolved.skill.id,
          ...workflowSkillLabel(resolved.skill, pluginSourceName, t),
          status: resolved.status,
          invocationName: resolved.skill.name
            .toLowerCase()
            .replaceAll("_", "-"),
        };
      },
      mcps,
      defaultAgentConfig: {
        ...baseCapabilities.defaultAgentConfig,
        executor: { agentCli: "", modelId: "" },
        // Roles are optional; a new agent node starts with no role selected.
        roleId: "",
        mcps: [],
      },
    };
  }, [
    agentModelsCatalog.agentModels,
    agentsQuery.data,
    capabilitiesOverride,
    locale,
    t,
    skillsQuery.data,
    skillsQuery.retiredSkillIds,
    skillsQuery.localSkillNamesForExport,
    pluginsQuery.data,
    pluginSourceName,
  ]);
  const agentModelsLoading =
    capabilitiesOverride === undefined && agentModelsCatalog.isLoading;
  const agentModelsError =
    capabilitiesOverride === undefined && agentModelsCatalog.isError;
  const agentCatalogsLoading = agentsQuery.isPending || skillsQuery.isPending;
  const agentCatalogsError =
    agentsQuery.error !== null || skillsQuery.error !== null;

  const library = useWorkflowLibrary();
  const selectedWorkflowId = useWorkflowEditorStore(
    (state) => state.selectedWorkflowId,
  );
  const setSelectedWorkflowId = useWorkflowEditorStore(
    (state) => state.setSelectedWorkflowId,
  );
  const managerError = useWorkflowEditorStore((state) => state.managerError);
  const setManagerError = useWorkflowEditorStore(
    (state) => state.setManagerError,
  );
  const registerActions = useWorkflowEditorStore(
    (state) => state.registerActions,
  );
  const sidebarCollapsed = useUiStore((state) => state.sidebarCollapsed);
  const setSidebarCollapsed = useUiStore((state) => state.setSidebarCollapsed);
  const setWorkflowEditorOpen = useUiStore(
    (state) => state.setWorkflowEditorOpen,
  );
  const resolvedWorkflowId = resolveSelectedWorkflowId(
    selectedWorkflowId,
    library.data,
  );
  const draftRewriting = useWorkflowEditorStore(
    (state) =>
      resolvedWorkflowId !== null &&
      state.rewritingWorkflowIds.has(resolvedWorkflowId),
  );
  const draftQuery = useWorkflowDraft(resolvedWorkflowId);
  const versionsQuery = useWorkflowVersions(resolvedWorkflowId);
  const createWorkflowMutation = useCreateWorkflow();
  const copyWorkflowMutation = useCopyWorkflow();
  const renameWorkflowMutation = useRenameWorkflow();
  const deleteWorkflowMutation = useDeleteWorkflow();
  const updateDraftMutation = useUpdateWorkflowDraft();
  const publishWorkflowMutation = usePublishWorkflow();
  const activateWorkflowMutation = useActivateWorkflow();
  const deleteSnapshotMutation = useDeleteWorkflowSnapshot();

  const nodeFocusRequest = useWorkflowEditorStore(
    (state) => state.nodeFocusRequest,
  );
  const [appliedFocusRequest, setAppliedFocusRequest] =
    useState<typeof nodeFocusRequest>(null);
  const [focusExpansion, setFocusExpansion] = useState<{
    workflowId: string;
    iterationIds: ReadonlySet<string>;
  } | null>(null);
  const [workflow, setWorkflow] = useState<DemoWorkflow | null>(null);
  /** Selected workflow id whose draft is currently mounted in the editor. */
  const [hydratedWorkflowId, setHydratedWorkflowId] = useState<string | null>(
    null,
  );
  const [previewedVersion, setPreviewedVersion] =
    useState<MockWorkflowVersion | null>(null);
  const fold = useStageFold(
    JSON.stringify([workflow?.id, previewedVersion?.version]),
  );
  const [publishDialogOpen, setPublishDialogOpen] = useState(false);
  /** Open import dialog step; nothing is persisted until the preview is confirmed. */
  const [importState, setImportState] = useState<WorkflowImportState | null>(
    null,
  );
  const [importBusy, setImportBusy] = useState(false);
  const [importError, setImportError] = useState<string | null>(null);
  /** Workflow whose export dialog is requested; it opens once that draft is mounted. */
  const [exportRequestId, setExportRequestId] = useState<string | null>(null);
  /** `null` exports the live draft; otherwise the named published version. */
  const [exportVersion, setExportVersion] = useState<string | null>(null);
  const [exportBusy, setExportBusy] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const markWorkflowImported = useWorkflowEditorStore(
    (state) => state.markImported,
  );
  const [globalVariablesDialogOpen, setGlobalVariablesDialogOpen] =
    useState(false);
  const [publishVersionName, setPublishVersionName] = useState("");
  const editorLayoutRef = useRef<HTMLDivElement | null>(null);
  const editorLayoutWidthRef = useRef(0);
  const canvasMinWidthRef = useRef(MIN_WORKFLOW_CANVAS_WIDTH);
  const [canvasMinWidth, setCanvasMinWidth] = useState(
    MIN_WORKFLOW_CANVAS_WIDTH,
  );
  const inspectorPanelRef = useRef<ResizablePanelHandle | null>(null);
  const inspectorAnimationRef = useRef<number | null>(null);
  const userResizingInspectorRef = useRef(false);
  const cleanupPointerResizeListenersRef = useRef<(() => void) | null>(null);
  /** Bumps on every persistable edit so in-flight writes can detect they are stale. */
  const editGenerationRef = useRef(0);
  const workflowRef = useRef<DemoWorkflow | null>(null);
  const [clipboard, setClipboard] = useState<
    | (WorkflowSelectionCopy & { workflowId: string; stageLayout?: unknown })
    | null
  >(null);
  const cutPendingRef = useRef(false);
  const deleteConfirmationPendingRef = useRef(false);
  const dragStartWorkflowRef = useRef<DemoWorkflow | null>(null);
  /** Names the iteration frame whose manual resize owns the open history transaction. */
  const iterationResizeRef = useRef<string | null>(null);
  const previewedVersionRef = useRef<MockWorkflowVersion | null>(null);
  /** Last name known to be persisted, so autosave skips no-op renames. */
  const persistedNameRef = useRef<string | null>(null);
  /**
   * Nodes the last render-phase hydrate had to drop, held until that draft commits. The parse
   * runs during render, so the notice is raised from an effect rather than in the render pass.
   */
  const droppedNodesRef = useRef<WorkflowGraphParseResult | null>(null);
  const libraryActionsRef = useRef<WorkflowEditorLibraryActions | null>(null);
  const leaveRegistrationRef = useRef<() => boolean>(() => false);
  const initialInspectorWidth = DEFAULT_WORKFLOW_INSPECTOR_WIDTH;
  const inspectorWidthRef = useRef(initialInspectorWidth);
  const inspectorCurrentWidthRef = useRef(0);
  const inspectorCollapsedRef = useRef(true);
  const inspectorAvailableRef = useRef(false);
  const [inspectorCollapsed, setInspectorCollapsed] = useState(true);
  const [inspectorVisualWidth, setInspectorVisualWidth] = useState(0);
  const [inspectorFading, setInspectorFading] = useState(false);
  const [iterationDeleteConfirmation, setIterationDeleteConfirmation] =
    useState<PendingIterationDeleteConfirmation | null>(null);

  const invalidateClipboardForRemovedRegions = useCallback(
    (workflowId: string, removedIds: ReadonlySet<string> | "all"): void => {
      if (removedIds !== "all" && removedIds.size === 0) return;
      setClipboard((copy) => {
        if (copy === null || copy.workflowId !== workflowId) return copy;
        const copiedIds = new Set(copy.nodes.map((node) => node.id));
        const lostRegion = copy.nodes.some((node) =>
          [node.parentId, node.data.containerId].some(
            (id) =>
              id !== undefined &&
              !copiedIds.has(id) &&
              (removedIds === "all" || removedIds.has(id)),
          ),
        );
        // Region IDs can be reused after deletion. A member-only copy belongs
        // to the region that existed at capture time.
        return lostRegion ? null : copy;
      });
    },
    [],
  );

  const restoreHistorySnapshot = useCallback(
    (
      snapshot: Parameters<typeof restoreWorkflowHistorySnapshot>[1],
      removedNodeIds?: ReadonlySet<string>,
    ): void => {
      const current = workflowRef.current;
      if (current === null) {
        return;
      }
      const restored = restoreWorkflowHistorySnapshot(current, snapshot);
      if (removedNodeIds === undefined) {
        const restoredIds = new Set(restored.nodes.map((node) => node.id));
        removedNodeIds = new Set(
          current.nodes
            .map((node) => node.id)
            .filter((id) => !restoredIds.has(id)),
        );
      }
      invalidateClipboardForRemovedRegions(current.id, removedNodeIds);
      workflowRef.current = restored;
      setWorkflow(restored);
    },
    [invalidateClipboardForRemovedRegions],
  );
  const workflowHistory = useWorkflowHistory(restoreHistorySnapshot);
  const resetWorkflowHistory = workflowHistory.reset;

  /** Names one canvas element for the history panel without exposing internal IDs. */
  function historySubjectForNode(node: WorkflowCanvasNode): string {
    if (isWorkflowAnnotationNode(node)) {
      const text = node.data.text.replace(/\s+/gu, " ").trim();
      return text === "" ? t("settings.workflow.historyAnnotation") : text;
    }
    return node.data.title === ""
      ? t("settings.workflow.historyUnknownNode")
      : node.data.title;
  }

  /** Collapses repeated affected elements into a compact, readable history subject. */
  function historySubjectForNodes(nodes: WorkflowCanvasNode[]): string {
    return [...new Set(nodes.map(historySubjectForNode))].join("、");
  }

  /** Names an edge through its endpoints so connection history is actionable. */
  function historySubjectForEdge(
    current: DemoWorkflow,
    sourceId: string | null,
    targetId: string | null,
  ): string {
    const source = current.nodes.find((node) => node.id === sourceId);
    const target = current.nodes.find((node) => node.id === targetId);
    const sourceName =
      source === undefined
        ? t("settings.workflow.historyUnknownNode")
        : historySubjectForNode(source);
    const targetName =
      target === undefined
        ? t("settings.workflow.historyUnknownNode")
        : historySubjectForNode(target);
    return `${sourceName} → ${targetName}`;
  }

  // Autosave flush reads these after render; keep them current without render-time writes.
  // During an open node-drag gesture, authored geometry lives on the ref ahead of React
  // state — clobbering it here would snap the drop commit (and undo/autosave) back.
  useEffect(() => {
    previewedVersionRef.current = previewedVersion;
    if (dragStartWorkflowRef.current !== null) {
      return;
    }
    workflowRef.current = workflow;
  });

  // Render-phase adjustments (the documented "adjust state when props change"
  // pattern): hydrate when the selected workflow identity changes. Autosave must
  // not remount the canvas, so timestamp-only draft updates are ignored here;
  // activate clears hydratedWorkflowId to force a same-id reload. A draft another surface is
  // rewriting stays unloaded until that write ends, then loads like a newly selected one.
  if (draftRewriting) {
    if (hydratedWorkflowId !== null) {
      setWorkflow(null);
      setPreviewedVersion(null);
      setHydratedWorkflowId(null);
    }
  } else if (
    draftQuery.data !== undefined &&
    draftQuery.data.workflow.id === resolvedWorkflowId &&
    hydratedWorkflowId !== resolvedWorkflowId
  ) {
    const parsed = parseWorkflowGraphWithReport(draftQuery.data.draft.graph);
    const envelope = parsed.envelope;
    // Missing executors stay absent until the user edits the node.
    const nodes = normalizeWorkflowNodeAgentConfigs(envelope.nodes);
    const hydratedWorkflow: DemoWorkflow = {
      id: draftQuery.data.workflow.id,
      name: draftQuery.data.workflow.name,
      description: envelope.description ?? "",
      updatedAt: workflowTimestampToIso(draftQuery.data.workflow.updatedAt),
      viewport: envelope.viewport,
      nodes,
      edges: envelope.edges,
      stageLayout: envelope.stageLayout,
      graphExtensions: parsed.extensions,
      annotations: envelope.annotations,
      globalVariables: normalizeWorkflowGlobalVariables(
        envelope.globalVariables,
      ),
    };
    setWorkflow(hydratedWorkflow);
    setHydratedWorkflowId(draftQuery.data.workflow.id);
    // Capture the server name in the same hydrate turn so autosave can skip no-op renames.
    persistedNameRef.current = draftQuery.data.workflow.name;
    // Carry the drop report out of the render pass; the effect below raises the notice once
    // this hydrate has committed, so a discarded render cannot produce a toast.
    droppedNodesRef.current = parsed.droppedNodeCount > 0 ? parsed : null;
  }

  // History belongs to the mounted draft session, so a workflow switch or
  // activation starts at a clean baseline while ordinary edits keep the stack.
  useEffect(() => {
    // A workflow switch also abandons any in-flight frame resize gesture.
    iterationResizeRef.current = null;
    if (
      hydratedWorkflowId === resolvedWorkflowId &&
      workflowRef.current !== null
    ) {
      resetWorkflowHistory(workflowRef.current);
    }
  }, [hydratedWorkflowId, resetWorkflowHistory, resolvedWorkflowId]);

  // Explain the nodes the hydrate had to drop, once the draft carrying them has committed.
  // Staying silent would be worse than the loss itself: the dropped nodes leave the draft on
  // the next autosave, so the user needs to hear about them while the original graph is still
  // recoverable from the published snapshot.
  useEffect(() => {
    const dropped = droppedNodesRef.current;
    if (
      dropped === null ||
      hydratedWorkflowId === null ||
      hydratedWorkflowId !== resolvedWorkflowId
    ) {
      return;
    }
    droppedNodesRef.current = null;
    toast.message(unsupportedNodesMessage(t, dropped));
  }, [hydratedWorkflowId, resolvedWorkflowId, t]);

  // Write the derived id to the store before paint so the sidebar highlight
  // matches the draft that the first render already started loading.
  useLayoutEffect(() => {
    if (resolvedWorkflowId !== selectedWorkflowId) {
      setSelectedWorkflowId(resolvedWorkflowId);
    }
  }, [resolvedWorkflowId, selectedWorkflowId, setSelectedWorkflowId]);

  /** Maps persisted version summaries into the editor's version-history shape. */
  const versionHistory: MockWorkflowVersion[] = useMemo(
    () =>
      (versionsQuery.data ?? []).map((version) => ({
        id: version.id,
        version: version.version,
        createdAt: new Intl.DateTimeFormat(i18n.resolvedLanguage, {
          month: "short",
          day: "numeric",
          hour: "2-digit",
          minute: "2-digit",
          second: "2-digit",
        }).format(new Date(Number(version.createdAt))),
        graph: { nodes: [], edges: [], viewport: { x: 0, y: 0, zoom: 1 } },
      })),
    [versionsQuery.data, i18n.resolvedLanguage],
  );

  const exportVersionQuery = useWorkflowVersionSnapshot(
    exportRequestId,
    exportVersion,
  );
  /** One converted document owns both the reference list and the JSON preview. */
  const exportDocument = useMemo(() => {
    if (exportRequestId === null || workflow === null) return null;
    if (exportVersion === null)
      return workflowExportDocument(
        workflow,
        null,
        skillsQuery.localSkillNamesForExport,
      );
    if (exportVersionQuery.data === undefined) return null;
    const { envelope, extensions } = parseWorkflowGraphWithReport(
      exportVersionQuery.data.graph,
    );
    return workflowExportDocument(
      workflow,
      {
        ...envelope,
        graphExtensions: extensions,
        globalVariables: normalizeWorkflowGlobalVariables(
          envelope.globalVariables,
        ),
      },
      skillsQuery.localSkillNamesForExport,
    );
  }, [
    exportRequestId,
    exportVersion,
    exportVersionQuery.data,
    workflow,
    skillsQuery.localSkillNamesForExport,
  ]);
  const exportDependencies = useMemo(
    () =>
      collectWorkflowDependencies(
        exportDocument?.nodes ?? [],
        pluginsQuery.data ?? [],
        skillsQuery.data ?? [],
        skillsQuery.retiredSkillIds,
        skillsQuery.localSkillNamesForExport,
      ),
    [
      exportDocument,
      pluginsQuery.data,
      skillsQuery.data,
      skillsQuery.retiredSkillIds,
      skillsQuery.localSkillNamesForExport,
    ],
  );
  const exportSkillNames = useMemo(
    () => localSkillNames(exportDependencies),
    [exportDependencies],
  );
  const exportSkillDigests = useLocalSkillDigests(exportSkillNames);
  const exportPreviewJson = useMemo(() => {
    if (!exportDocument) return null;
    try {
      return serializeWorkflowExport(exportDocument, exportSkillDigests);
    } catch (error) {
      if (error instanceof WorkflowExtensionConflict)
        return (
          t("settings.workflow.stageConflict") + " · " + error.paths.join(", ")
        );
      throw error;
    }
  }, [exportDocument, exportSkillDigests, t]);
  /** Plugin references of the previewed import file. */
  const importDependencies = useMemo(
    () =>
      importState?.stage === "preview"
        ? collectWorkflowDependencies(
            importState.workflow.nodes,
            pluginsQuery.data ?? [],
            skillsQuery.data ?? [],
            skillsQuery.retiredSkillIds,
            skillsQuery.localSkillNamesForExport,
          )
        : [],
    [
      importState,
      pluginsQuery.data,
      skillsQuery.data,
      skillsQuery.retiredSkillIds,
      skillsQuery.localSkillNamesForExport,
    ],
  );

  /** Formatted last-edit time of the draft (workflow_snapshots.updated_at). */
  const draftUpdatedAt = useMemo(() => {
    const updatedAt = draftQuery.data?.draft.updatedAt;
    if (updatedAt == null) {
      return undefined;
    }
    return new Intl.DateTimeFormat(i18n.resolvedLanguage, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    }).format(new Date(Number(updatedAt)));
  }, [draftQuery.data?.draft.updatedAt, i18n.resolvedLanguage]);

  if (
    focusExpansion &&
    (focusExpansion.workflowId !== resolvedWorkflowId || draftRewriting)
  ) {
    setFocusExpansion(null);
  }

  // Focus only after the requested draft is hydrated. Historical node IDs that have
  // since been removed are ignored, and selection itself does not write the draft.
  if (
    nodeFocusRequest &&
    nodeFocusRequest !== appliedFocusRequest &&
    workflow?.id === nodeFocusRequest.workflowId &&
    hydratedWorkflowId === workflow.id &&
    !draftRewriting
  ) {
    const ids = new Set(nodeFocusRequest.nodeIds);
    if (fold.mode.kind === "overview") {
      const layout = readStages(workflow.stageLayout, workflow.nodes).layout;
      const targets = new Set(
        workflow.nodes
          .filter((n) => ids.has(n.id))
          .map((n) => layout.byNode[n.id])
          .filter(Boolean),
      );
      if (targets.size > 1) fold.change({ kind: "all" });
      else if (targets.size)
        fold.change({ kind: "overview", expanded: [...targets][0] });
    }
    const ancestors = collapsedIterationAncestorIds(
      nodeFocusRequest.nodeIds,
      workflow.nodes,
    );
    if (ancestors.length > 0) {
      setFocusExpansion({
        workflowId: workflow.id,
        iterationIds: new Set([
          ...(focusExpansion?.workflowId === workflow.id
            ? focusExpansion.iterationIds
            : []),
          ...ancestors,
        ]),
      });
    }
    if (workflow.nodes.some((node) => ids.has(node.id))) {
      setWorkflow({
        ...workflow,
        nodes: workflow.nodes.map((node) => ({
          ...node,
          selected: ids.has(node.id),
        })),
        annotations: workflow.annotations?.map((annotation) => ({
          ...annotation,
          selected: false,
        })),
        edges: workflow.edges.map((edge) => ({ ...edge, selected: false })),
      });
    }
    setPreviewedVersion(null);
    setAppliedFocusRequest(nodeFocusRequest);
  }
  const requestedFocus =
    nodeFocusRequest === appliedFocusRequest &&
    nodeFocusRequest?.workflowId === workflow?.id &&
    previewedVersion === null
      ? nodeFocusRequest
      : null;

  const displayedWorkflow = useMemo(
    () =>
      previewedVersion === null || workflow === null
        ? workflow
        : { ...workflow, ...previewedVersion.graph },
    [previewedVersion, workflow],
  );

  const overview = useStageOverview(displayedWorkflow, fold);
  const folded = !!overview && fold.mode.kind === "overview";
  function explainFold() {
    toast.message(t("settings.workflow.foldHint"));
  }
  function selectVisible(id?: string) {
    if (previewedVersion !== null) return;
    updateWorkflow(
      (current) => ({
        ...current,
        nodes: current.nodes.map((n) =>
          n.selected === (n.id === id) ? n : { ...n, selected: n.id === id },
        ),
        edges: current.edges.map((e) =>
          e.selected ? { ...e, selected: false } : e,
        ),
        annotations: current.annotations?.map((a) =>
          a.selected ? { ...a, selected: false } : a,
        ),
      }),
      { persist: false },
    );
  }
  const editorFold = overview
    ? {
        ...fold,
        change: (mode: typeof fold.mode) => {
          selectVisible();
          fold.change(mode);
        },
      }
    : undefined;
  const analysisGraph = useMemo(() => {
    if (displayedWorkflow === null) {
      return serializeWorkflowGraph({
        nodes: [],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      });
    }
    return serializeWorkflowGraph({
      nodes: displayedWorkflow.nodes.map(stripWorkflowNodeForAnalysis),
      edges: displayedWorkflow.edges.map((edge) => ({
        id: edge.id,
        source: edge.source,
        target: edge.target,
        ...(edge.sourceHandle == null
          ? {}
          : { sourceHandle: edge.sourceHandle }),
        ...(edge.targetHandle == null
          ? {}
          : { targetHandle: edge.targetHandle }),
      })),
      viewport: { x: 0, y: 0, zoom: 1 },
    });
  }, [displayedWorkflow]);
  const analysis = useWorkflowAnalysis(resolvedWorkflowId ?? "", analysisGraph);
  const unusedNodeIds = analysis.data?.unusedNodeIds ?? [];
  const unrecognizedNodes = analysis.data?.unrecognizedNodes ?? [];
  // The membership context compares this array by reference. A fresh array on
  // every editor render would redraw every node badge.
  const excludedNodeIds = useMemo(
    () => excludedWorkflowNodeIds(analysis.data),
    [analysis.data],
  );
  const unrecognizedKinds = useMemo(
    () => unrecognizedWorkflowKinds(analysis.data),
    [analysis.data],
  );
  const loadCause =
    library.error ?? (resolvedWorkflowId !== null ? draftQuery.error : null);
  const selectedNode = useMemo(
    () =>
      previewedVersion === null
        ? (workflow?.nodes.find((node) => node.selected === true) ?? null)
        : null,
    [previewedVersion, workflow],
  );
  const inspectorAvailable = selectedNode !== null;
  useEffect(() => {
    inspectorAvailableRef.current = inspectorAvailable;
  }, [inspectorAvailable]);
  const variableCatalog = useMemo(
    () =>
      workflow === null
        ? []
        : (() => {
            const globalVariables = normalizeWorkflowGlobalVariables(
              workflow.globalVariables,
            );
            const globalSelectors = new Set(
              globalVariables.map((variable) => variable.name),
            );
            const nodeInfo = new Map(
              workflow.nodes.map((node) => [node.id, node.data]),
            );
            return deriveWorkflowVariableCatalog(
              workflow.nodes,
              workflow.edges,
              selectedNode?.id,
              globalVariables,
            ).map<EditorWorkflowVariable>((variable) => ({
              ...variable,
              scope: globalSelectors.has(variable.selector.join("."))
                ? "global"
                : "node",
              sourceNodeTitle: nodeInfo.get(variable.sourceNodeId)?.title,
              sourceNodeKind: nodeInfo.get(variable.sourceNodeId)?.kind,
            }));
          })(),
    [selectedNode?.id, workflow],
  );

  const endUserPointerResize = useCallback((): void => {
    cleanupPointerResizeListenersRef.current?.();
    cleanupPointerResizeListenersRef.current = null;
    userResizingInspectorRef.current = false;
    setInspectorFading(false);
  }, []);

  useEffect(
    () => () => {
      cleanupPointerResizeListenersRef.current?.();
      cleanupPointerResizeListenersRef.current = null;
      cancelWorkflowPanelAnimation(inspectorAnimationRef);
    },
    [],
  );

  /** Moves the inspector to a stable width with the shared panel motion behavior. */
  const animateInspectorTo = useCallback(
    (targetWidth: number, onComplete?: () => void): void => {
      setInspectorFading(targetWidth === 0);
      animateWorkflowPanel({
        animationRef: inspectorAnimationRef,
        duration: WORKFLOW_PANEL_SETTLE_DURATION,
        onCollapsed: () => setInspectorCollapsed(true),
        onComplete: () => {
          setInspectorFading(false);
          onComplete?.();
        },
        panel: inspectorPanelRef.current,
        targetWidth,
      });
    },
    [],
  );

  /** Opens the contextual inspector when a node has configuration context. */
  const expandInspector = useCallback((): void => {
    setInspectorCollapsed(false);
    setInspectorFading(false);
    inspectorCollapsedRef.current = false;
    const containerWidth =
      editorLayoutRef.current?.getBoundingClientRect().width ||
      editorLayoutWidthRef.current;
    const targetWidth = resolveWorkflowInspectorWidth(
      inspectorWidthRef.current,
      containerWidth,
    );
    animateInspectorTo(targetWidth);
  }, [animateInspectorTo]);

  /** Applies the responsive target width once the panel group's canvas minimum is committed. */
  const applyResponsiveInspectorWidth = useCallback(
    (containerWidth: number): void => {
      const panel = inspectorPanelRef.current;
      if (
        panel === null ||
        containerWidth <= 0 ||
        !inspectorAvailableRef.current ||
        inspectorCollapsedRef.current ||
        userResizingInspectorRef.current
      ) {
        return;
      }
      const targetWidth = resolveWorkflowInspectorWidth(
        inspectorWidthRef.current,
        containerWidth,
      );
      try {
        const currentWidth = panel.getSize().inPixels;
        if (targetWidth > 0 && Math.abs(currentWidth - targetWidth) >= 1) {
          cancelWorkflowPanelAnimation(inspectorAnimationRef);
          panel.resize(targetWidth);
        }
      } catch {
        // Ignore resize attempts while the panel group is unmounting.
      }
    },
    [],
  );

  // Keeps the open inspector responsive when the window or sidebar resizes or zooms,
  // clamping on narrow viewports and restoring the preferred width when space returns.
  useEffect(() => {
    const container = editorLayoutRef.current;
    if (container === null || typeof ResizeObserver === "undefined") {
      return;
    }
    const syncLayoutWidth = (nextWidth: number): void => {
      if (nextWidth <= 0) {
        return;
      }
      editorLayoutWidthRef.current = nextWidth;
      const nextCanvasMinWidth = resolveWorkflowCanvasMinWidth(nextWidth);
      if (nextCanvasMinWidth !== canvasMinWidthRef.current) {
        // Wait for the new canvas minSize to commit before resizing the inspector.
        canvasMinWidthRef.current = nextCanvasMinWidth;
        setCanvasMinWidth(nextCanvasMinWidth);
        return;
      }
      applyResponsiveInspectorWidth(nextWidth);
    };
    const observer = new ResizeObserver((entries) => {
      const width = entries[0]?.contentRect.width ?? container.clientWidth;
      syncLayoutWidth(width);
    });
    observer.observe(container);
    syncLayoutWidth(container.getBoundingClientRect().width);
    return () => observer.disconnect();
  }, [applyResponsiveInspectorWidth]);

  // Apply the inspector width after a changed canvas minimum has committed to the panel group.
  // react-resizable-panels refreshes group constraints in a follow-up render triggered from
  // Panel's layout effect, so waiting a frame ensures the new canvas minSize is active.
  useEffect(() => {
    const frameId = window.requestAnimationFrame(() => {
      applyResponsiveInspectorWidth(editorLayoutWidthRef.current);
    });
    return () => {
      window.cancelAnimationFrame(frameId);
    };
  }, [applyResponsiveInspectorWidth, canvasMinWidth]);

  // Opening the inspector when a node gains context (and collapsing it when it
  // loses context) is an imperative panel animation, keyed on selection only.
  useEffect(() => {
    if (inspectorAvailable) {
      // Panel width is owned by the resizable host; this is an imperative snap.
      // eslint-disable-next-line react-hooks/set-state-in-effect -- panel animation
      expandInspector();
    } else {
      animateInspectorTo(0);
    }
  }, [animateInspectorTo, expandInspector, inspectorAvailable]);

  /** Clears node context and collapses the inspector without affecting workflow edits. */
  function closeNodeInspector(): void {
    workflowHistory.endGroup();
    const current = workflowRef.current ?? workflow;
    if (current !== null) {
      const next = {
        ...current,
        nodes: current.nodes.map((node) => ({ ...node, selected: false })),
      };
      workflowRef.current = next;
      setWorkflow(next);
    }
    animateInspectorTo(0);
  }

  /** Snaps an undersized inspector only after release, never while it tracks the pointer. */
  function settleInspectorAfterUserResize(measuredWidth: number): void {
    const settled = settleWorkflowInspectorResize(
      inspectorWidthRef.current,
      measuredWidth,
    );
    inspectorWidthRef.current = settled.preferredWidth;
    if (settled.snapToWidth !== null) {
      animateInspectorTo(settled.snapToWidth);
    }
  }

  /** Applies one graph or metadata mutation to the open in-memory workflow. */
  function updateWorkflow(
    updater: (current: DemoWorkflow) => DemoWorkflow,
    options: WorkflowMutationOptions = {},
  ): void {
    const current = workflowRef.current ?? workflow;
    if (current === null) {
      return;
    }
    if (options.history?.event === "workflow.stages") {
      const dangling = readStages(
        current.stageLayout,
        current.nodes,
      ).warnings.filter((path) => path.startsWith("stageLayout.byNode."));
      if (dangling.length)
        toast.warning(
          t("settings.workflow.stageClean") + " · " + dangling.join(", "),
        );
    }
    const before =
      options.history === undefined
        ? null
        : captureWorkflowHistorySnapshot(current);
    if (folded && options.history?.event === "workflow.stages") {
      toast.message(t("settings.workflow.foldHint"));
      return;
    }
    const next = updater(current);
    // Identity bail prevents measurement/select no-ops from re-rendering the
    // canvas or bumping the autosave generation (which would stale-loop saves).
    if (next === current) {
      return;
    }
    workflowRef.current = next;
    setWorkflow(next);
    if (options.history !== undefined && before !== null) {
      workflowHistory.record(
        before,
        captureWorkflowHistorySnapshot(next),
        options.history.event,
        options.history.meta,
        options.history.group,
      );
    }
    if (options.persist !== false) {
      editGenerationRef.current += 1;
      autosave.markDirty();
    }
  }

  /** Commits the mounted graph through React Flow's database-ready snapshot boundary. */
  function commitCurrentWorkflowSnapshot(): DemoWorkflow | null {
    if (workflow === null || previewedVersion !== null) {
      return null;
    }
    const snapshot = workflowFromCanvasSnapshot(workflow, toObject());
    workflowRef.current = snapshot;
    setWorkflow(snapshot);
    return snapshot;
  }

  /**
   * Writes the current draft graph and name. Returns whether the write still
   * matches the edit generation that started it, so autosave can reschedule.
   * Reads workflow through a ref so a flush right after setState still sees the
   * latest name/description while toObject() supplies live graph geometry.
   */
  const persistDraft = useCallback(async (): Promise<
    "saved" | "stale" | "skipped" | "failed"
  > => {
    const current = workflowRef.current;
    if (current === null || previewedVersionRef.current !== null) {
      return "skipped";
    }
    const snapshot = workflowFromCanvasSnapshot(current, toObject());
    // Autosave must preserve unknown and dangling stage references. They are
    // cleaned only by an explicit node deletion or stage edit.
    // Avoid re-rendering from autosave when only live React Flow probes moved;
    // a needless setWorkflow mid-save bumps measurement and can stale-loop drafts.
    if (
      !authoredWorkflowNodesEqual(current.nodes, snapshot.nodes) ||
      current.viewport.x !== snapshot.viewport.x ||
      current.viewport.y !== snapshot.viewport.y ||
      current.viewport.zoom !== snapshot.viewport.zoom ||
      JSON.stringify(current.stageLayout) !==
        JSON.stringify(snapshot.stageLayout) ||
      JSON.stringify(current.annotations ?? []) !==
        JSON.stringify(snapshot.annotations ?? []) ||
      JSON.stringify(current.edges) !== JSON.stringify(snapshot.edges)
    ) {
      workflowRef.current = snapshot;
      setWorkflow(snapshot);
    } else {
      workflowRef.current = { ...current, viewport: snapshot.viewport };
    }
    const startedGeneration = editGenerationRef.current;
    setManagerError(null);
    try {
      const definition = normalizeWorkflowDocument({
        id: snapshot.id,
        name: snapshot.name,
        description: snapshot.description,
        updatedAt: snapshot.updatedAt,
        viewport: snapshot.viewport,
        nodes: snapshot.nodes,
        edges: snapshot.edges,
        globalVariables: normalizeWorkflowGlobalVariables(
          snapshot.globalVariables,
        ),
      });
      await updateDraftMutation.mutateAsync({
        workflowId: snapshot.id,
        graph: serializeWorkflowGraph({
          nodes: definition.nodes,
          edges: definition.edges,
          viewport: definition.viewport,
          stageLayout: snapshot.stageLayout,
          graphExtensions: snapshot.graphExtensions,
          annotations: snapshot.annotations ?? [],
          globalVariables: definition.globalVariables,
          description: definition.description,
        }),
      });
      const nextName = snapshot.name.trim();
      // Skip rename when the title is unchanged so graph-only autosaves stay one request.
      if (nextName !== "" && nextName !== persistedNameRef.current) {
        await renameWorkflowMutation.mutateAsync({
          workflowId: snapshot.id,
          name: nextName,
        });
        persistedNameRef.current = nextName;
      }
      if (editGenerationRef.current !== startedGeneration) {
        return "stale";
      }
      return "saved";
    } catch (cause) {
      setManagerError(
        cause instanceof WorkflowExtensionConflict
          ? t("settings.workflow.stageConflict") +
              " · " +
              cause.paths.join(", ")
          : localizeContractError(cause, t),
      );
      return "failed";
    }
  }, [
    renameWorkflowMutation,
    setManagerError,
    t,
    toObject,
    updateDraftMutation,
  ]);

  const autosave = useWorkflowDraftAutosave({
    enabled: workflow !== null && previewedVersion === null,
    save: persistDraft,
  });
  const markWorkflowDirty = autosave.markDirty;
  const recordWorkflowHistory = workflowHistory.record;
  const undoHistory = workflowHistory.undo;
  const redoHistory = workflowHistory.redo;
  const jumpHistory = workflowHistory.jump;

  /** Applies one history step and keeps the restored draft eligible for autosave. */
  const undoWorkflow = useCallback((): void => {
    const current = workflowRef.current;
    if (current === null || previewedVersion !== null) {
      return;
    }
    if (undoHistory(current)) {
      editGenerationRef.current += 1;
      markWorkflowDirty();
    }
  }, [markWorkflowDirty, previewedVersion, undoHistory]);

  /** Applies one redo step and keeps the restored draft eligible for autosave. */
  const redoWorkflow = useCallback((): void => {
    const current = workflowRef.current;
    if (current === null || previewedVersion !== null) {
      return;
    }
    if (redoHistory(current)) {
      editGenerationRef.current += 1;
      markWorkflowDirty();
    }
  }, [markWorkflowDirty, previewedVersion, redoHistory]);

  /** Jumps to a selected history row and records the restored draft as a local edit. */
  const jumpWorkflowHistory = useCallback(
    (direction: "past" | "future", steps: number): void => {
      const current = workflowRef.current;
      if (current === null || previewedVersion !== null) {
        return;
      }
      if (jumpHistory(current, direction, steps)) {
        editGenerationRef.current += 1;
        markWorkflowDirty();
      }
    },
    [jumpHistory, markWorkflowDirty, previewedVersion],
  );

  const applySelectionShortcut = useCallback(
    (
      mode: "cut" | "copy" | "paste" | "duplicate",
      selectedIds?: string[],
    ): boolean => {
      const current = workflowRef.current;
      if (
        current === null ||
        previewedVersion !== null ||
        cutPendingRef.current
      ) {
        return false;
      }
      if (folded && mode !== "copy") {
        toast.message(t("settings.workflow.foldHint"));
        return true;
      }
      if (mode === "cut") {
        const selected = new Set(selectedIds);
        const targetedNodes = current.nodes.filter((node) =>
          selectedIds === undefined ? node.selected : selected.has(node.id),
        );
        const skippedStart = targetedNodes.some(
          (node) => !isCuttableWorkflowNode(node) && node.data.kind === "start",
        );
        const nodes = targetedNodes.filter(isCuttableWorkflowNode);
        if (nodes.length === 0) {
          if (skippedStart) {
            toast.message(t("settings.workflow.cutSkippedStart"));
          }
          return false;
        }
        const captured = captureSelection(
          current.nodes,
          current.edges,
          nodes.map((node) => node.id),
          current.globalVariables,
        );
        cutPendingRef.current = true;
        // Use the actual deletion result, including cascaded children. Canceling
        // a frame deletion must leave the clipboard intact.
        void deleteElements({ nodes })
          .then(({ deletedNodes }) => {
            if (deletedNodes.length > 0) {
              const ids = new Set(deletedNodes.map((node) => node.id));
              setClipboard({
                ...captured,
                stageLayout: current.stageLayout,
                workflowId: current.id,
                nodes: captured.nodes.filter((node) => ids.has(node.id)),
                edges: captured.edges.filter(
                  (edge) => ids.has(edge.source) && ids.has(edge.target),
                ),
              });
              if (skippedStart) {
                toast.message(t("settings.workflow.cutSkippedStart"));
              }
            }
          })
          .catch((cause: unknown) => {
            setManagerError(localizeContractError(cause, t));
          })
          .finally(() => {
            cutPendingRef.current = false;
          });
        return true;
      }
      if (mode === "copy") {
        const captured = captureSelection(
          current.nodes,
          current.edges,
          selectedIds,
          current.globalVariables,
        );
        if (captured.nodes.length === 0) {
          return false;
        }
        setClipboard({
          ...captured,
          workflowId: current.id,
          stageLayout: current.stageLayout,
        });
        return true;
      }
      const source =
        mode === "paste"
          ? clipboard
          : captureSelection(
              current.nodes,
              current.edges,
              selectedIds,
              current.globalVariables,
            );
      if (source === null || source.nodes.length === 0) {
        return false;
      }
      const sameWorkflow =
        mode === "duplicate" || clipboard?.workflowId === current.id;
      if (
        mode === "paste" &&
        !selectionFitsWorkflow(source, current.nodes, sameWorkflow)
      ) {
        return false;
      }
      const targetStartId = workflowRootStartId(current.nodes);
      const created = materializeCopy(
        source,
        occupiedNodeIds(current),
        selectionPasteOffset(source, [
          ...current.nodes,
          ...(current.annotations ?? []),
        ]),
        targetStartId !== undefined,
        sameWorkflow ? undefined : { targetStartId },
      );
      if (created.nodes.length === 0) {
        return false;
      }
      const lead = created.nodes[0]!;
      const before = captureWorkflowHistorySnapshot(current);
      const next = expandIterationFrames({
        ...current,
        stageLayout: sameWorkflow
          ? copyStages(
              current.stageLayout,
              mode === "duplicate"
                ? current.stageLayout
                : clipboard?.stageLayout,
              current.nodes,
              created.idMap,
            )
          : current.stageLayout,
        nodes: [...current.nodes.map(deselectCanvasElement), ...created.nodes],
        annotations: current.annotations?.map(deselectCanvasElement),
        edges: [...current.edges.map(deselectCanvasElement), ...created.edges],
      });
      workflowRef.current = next;
      setWorkflow(next);
      recordWorkflowHistory(
        before,
        captureWorkflowHistorySnapshot(next),
        "node.add",
        {
          nodeIds: created.nodes.map((node) => node.id),
          edgeIds: created.edges.map((edge) => edge.id),
          subject: lead.data.title,
          nodeTitle: lead.data.title,
          nodeKind: lead.data.kind,
        },
      );
      editGenerationRef.current += 1;
      markWorkflowDirty();
      return true;
    },
    [
      folded,
      clipboard,
      deleteElements,
      markWorkflowDirty,
      previewedVersion,
      recordWorkflowHistory,
      setManagerError,
      t,
    ],
  );

  useEffect(() => {
    function handleHistoryShortcut(event: KeyboardEvent): void {
      if (
        folded &&
        !event.defaultPrevented &&
        !isTextEntryTarget(event.target) &&
        (event.key === "Delete" || event.key === "Backspace")
      ) {
        event.preventDefault();
        toast.message(t("settings.workflow.foldHint"));
        return;
      }
      if (
        event.defaultPrevented ||
        event.isComposing ||
        (!event.ctrlKey && !event.metaKey) ||
        isTextEntryTarget(event.target) ||
        (event.target instanceof Element &&
          event.target.closest('[role="dialog"], [role="alertdialog"]') !==
            null) ||
        previewedVersion !== null ||
        workflowRef.current === null
      ) {
        return;
      }
      const key = event.key.toLowerCase();
      if (key === "z") {
        event.preventDefault();
        if (event.shiftKey) {
          redoWorkflow();
        } else {
          undoWorkflow();
        }
      } else if (key === "y") {
        event.preventDefault();
        redoWorkflow();
      } else if (
        !event.altKey &&
        !event.shiftKey &&
        (key === "x" || key === "c" || key === "v" || key === "d")
      ) {
        if (
          event.repeat ||
          (key === "x" &&
            (!(event.target instanceof Element) ||
              !event.target.closest("[data-workflow-graph]") ||
              event.target.closest("button, a[href]") !== null)) ||
          ((key === "c" || key === "x") &&
            window.getSelection()?.isCollapsed === false)
        ) {
          return;
        }
        const actions = {
          x: "cut",
          c: "copy",
          v: "paste",
          d: "duplicate",
        } as const;
        if (applySelectionShortcut(actions[key])) {
          event.preventDefault();
        }
      }
    }
    window.addEventListener("keydown", handleHistoryShortcut);
    return () => window.removeEventListener("keydown", handleHistoryShortcut);
  }, [
    applySelectionShortcut,
    previewedVersion,
    redoWorkflow,
    undoWorkflow,
    folded,
    t,
  ]);

  /** Switches the active workflow after flushing any pending draft write. */
  async function selectWorkflow(workflowId: string): Promise<void> {
    if (workflowId === resolvedWorkflowId) {
      return;
    }
    const saved = await saveWorkflow();
    if (!saved) {
      // Stay on the current draft so a failed write cannot drop unsaved edits.
      return;
    }
    setPreviewedVersion(null);
    setSelectedWorkflowId(workflowId);
    setManagerError(null);
  }

  /** Creates a persisted workflow and immediately opens it for editing. */
  async function createWorkflow(name: string): Promise<boolean> {
    setManagerError(null);
    try {
      const saved = await saveWorkflow();
      if (!saved) {
        return false;
      }
      const result = await createWorkflowMutation.mutateAsync({ name });
      // Skip selectWorkflow's forced flush — the previous draft was already written
      // above, and flushing again would race the newly created workflow's hydrate.
      autosave.cancel();
      setPreviewedVersion(null);
      setHydratedWorkflowId(null);
      setWorkflow(null);
      setSelectedWorkflowId(result.workflow.id);
      return true;
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
      return false;
    }
  }

  /** Saves pending edits, then duplicates the source workflow's current persisted draft. */
  async function copyWorkflow(workflowId: string): Promise<boolean> {
    setManagerError(null);
    try {
      const saved = await saveWorkflow();
      if (!saved) {
        return false;
      }
      const result = await copyWorkflowMutation.mutateAsync({
        workflowId,
        copyName: (name) => t("settings.workflow.copyName", { name }),
      });
      autosave.cancel();
      setPreviewedVersion(null);
      setSelectedWorkflowId(result.workflow.id);
      toast.success(
        t("settings.workflow.copySuccess", { name: result.workflow.name }),
      );
      return true;
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
      return false;
    }
  }

  /** Renames one persisted workflow. */
  async function renameWorkflow(
    workflowId: string,
    name: string,
  ): Promise<boolean> {
    const nextName = name.trim();
    if (nextName === "") {
      return false;
    }
    setManagerError(null);
    try {
      await renameWorkflowMutation.mutateAsync({ workflowId, name: nextName });
      persistedNameRef.current = nextName;
      setWorkflow((current) =>
        current === null || current.id !== workflowId
          ? current
          : { ...current, name: nextName },
      );
      return true;
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
      return false;
    }
  }

  /** Soft-deletes a workflow and lets the library effect pick the next selection. */
  async function deleteWorkflow(workflowId: string): Promise<void> {
    setManagerError(null);
    const deletedName =
      (workflow?.id === workflowId
        ? workflow.name
        : library.data?.find((item) => item.id === workflowId)?.name) ??
      workflowId;
    try {
      if (resolvedWorkflowId === workflowId) {
        autosave.cancel();
      }
      await deleteWorkflowMutation.mutateAsync(workflowId);
      if (resolvedWorkflowId === workflowId) {
        setSelectedWorkflowId(null);
        setHydratedWorkflowId(null);
        setWorkflow(null);
      }
      toast.success(
        t("settings.workflow.deleteSuccess", { name: deletedName }),
      );
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
    }
  }

  /** Immediately persists the current draft, including viewport-only changes. */
  async function saveWorkflow(): Promise<boolean> {
    // A clean plugin draft may contain fields from a newer publisher. Re-serializing it
    // just to navigate away would drop those fields and change its modification time.
    // Dirty edits still drain normally, and a viewport-only edit still needs a write.
    const draft = workflowRef.current;
    const pluginDraft =
      draft &&
      library.data?.some(
        (entry) => entry.id === draft.id && entry.sourcePluginId != null,
      );
    if (draft && pluginDraft) {
      const { x, y, zoom } = getViewport();
      if (
        x === draft.viewport.x &&
        y === draft.viewport.y &&
        zoom === draft.viewport.zoom
      ) {
        return autosave.flush();
      }
    }
    return autosave.flush({ force: true });
  }

  /** Saves the draft then opens the publish dialog so a publish is never stale. */
  async function openPublishDialog(): Promise<void> {
    // Preview shows a frozen snapshot; flushing now would write that graph over the draft.
    if (previewedVersionRef.current !== null) {
      setPreviewedVersion(null);
      setPublishVersionName("");
      setPublishDialogOpen(true);
      return;
    }
    const saved = await saveWorkflow();
    if (!saved) {
      return;
    }
    setPublishVersionName("");
    setPublishDialogOpen(true);
  }

  /** Publishes the current draft as an immutable snapshot with an optional version name. */
  async function confirmPublish(): Promise<void> {
    if (workflow === null) {
      return;
    }
    setPublishDialogOpen(false);
    setManagerError(null);
    const version = publishVersionName.trim();
    try {
      const result = await publishWorkflowMutation.mutateAsync({
        workflowId: workflow.id,
        version: version === "" ? null : version,
      });
      toast.success(
        t("settings.workflow.publishSuccess", {
          version: result.snapshot.version,
        }),
      );
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
    }
  }

  /** Opens the import dialog on its file-selection step. */
  function openImportDialog(): void {
    setManagerError(null);
    setImportError(null);
    setImportState({ stage: "pick" });
  }

  /**
   * Reads a chosen file into a preview or a failure explanation. Size is checked before
   * reading so an accidental large file is never loaded into memory.
   */
  async function readImportFile(file: File): Promise<void> {
    const info = { name: file.name, size: file.size };
    setImportError(null);
    if (file.size > MAX_WORKFLOW_IMPORT_BYTES) {
      setImportState({
        stage: "failure",
        file: info,
        failure: { reason: "fileTooLarge" },
      });
      return;
    }
    let text: string;
    try {
      text = await file.text();
    } catch {
      setImportState({
        stage: "failure",
        file: info,
        failure: { reason: "invalidJson", location: null },
      });
      return;
    }
    const parsed = parseWorkflowImportFile(text);
    if (parsed.ok) {
      const { warnings, invalid } = readStages(
        parsed.workflow.stageLayout,
        parsed.workflow.nodes,
      );
      if (warnings.length)
        toast.warning(
          t(
            invalid
              ? "settings.workflow.stageInvalid"
              : "settings.workflow.stageWarning",
          ) +
            " · " +
            warnings.join(", "),
        );
    }
    setImportState(
      parsed.ok
        ? {
            stage: "preview",
            file: info,
            workflow: parsed.workflow,
            skillDigests: parsed.skillDigests,
            suggestedVersion: importPublishVersion(
              file.name,
              parsed.workflow.name.trim(),
            ),
          }
        : { stage: "failure", file: info, failure: parsed.failure },
    );
  }

  /**
   * Rereads the Skill catalog before a replacement is written. A candidate can be uninstalled
   * while its choice is on screen; the refreshed catalog then updates the choices shown.
   */
  async function confirmSkillCandidates(
    replacements: readonly LocalSkillReplacement[],
  ): Promise<boolean> {
    if (replacements.length === 0) return true;
    const catalog = await skillsQuery.refetch();
    if (catalog.error !== null) throw catalog.error;
    const localSkillNames = resolveLocalSkillNamesForExport(catalog.data);
    return localSkillReplacementsStillValid(
      replacements,
      catalog.data?.skills ?? [],
      catalog.data?.retiredSkillIds ?? [],
      localSkillNames,
    );
  }

  /** Replaces a missing local Skill on every node of the draft as one undoable edit. */
  async function replaceMissingSkill(
    replacement: LocalSkillReplacement,
  ): Promise<void> {
    const workflowId = workflow?.id;
    try {
      if (!(await confirmSkillCandidates([replacement]))) {
        toast.error(t("settings.workflow.replacement.stale"));
        return;
      }
    } catch (cause) {
      toast.error(
        t("settings.workflow.replacement.failed", {
          reason: localizeContractError(cause, t),
        }),
      );
      return;
    }
    const current = workflowRef.current;
    // The catalog read is asynchronous, so the user may have opened another workflow or a version
    // preview meanwhile. A preview does not save, so a replacement made now would be lost.
    if (
      current === null ||
      current.id !== workflowId ||
      previewedVersionRef.current !== null
    ) {
      return;
    }
    const affected = current.nodes.filter((node) =>
      bindsLocalSkill(node, replacement.reference),
    );
    if (affected.length === 0) return;
    updateWorkflow(
      (latest) => ({
        ...latest,
        nodes: replaceLocalSkills(latest.nodes, [replacement]),
      }),
      {
        history: {
          event: "node.edit",
          meta: {
            nodeIds: affected.map((node) => node.id),
            subject: historySubjectForNodes(affected),
          },
        },
      },
    );
    const targetSkill = (skillsQuery.data ?? []).find(
      (skill) => skill.id === replacement.catalogId,
    );
    const replacedName =
      localSkillReferenceName(replacement.reference) ??
      skillsQuery.localSkillNamesForExport[replacement.reference] ??
      targetSkill?.name ??
      replacement.reference;
    toast.success(
      targetSkill?.source.kind === "local"
        ? t("settings.workflow.replacement.updatedLocal", {
            name: replacedName,
            total: affected.length,
          })
        : t("settings.workflow.replacement.applied", {
            name: replacedName,
            total: affected.length,
          }),
    );
  }

  /** Persists the previewed workflow as a new library entry, optionally publishing it. */
  async function confirmImport(choices: WorkflowImportChoices): Promise<void> {
    if (importState?.stage !== "preview") {
      return;
    }
    const imported = importState.workflow;
    setImportBusy(true);
    setImportError(null);
    try {
      if (!(await confirmSkillCandidates(choices.replacements))) {
        setImportError(t("settings.workflow.replacement.stale"));
        return;
      }
      const saved = await saveWorkflow();
      if (!saved) {
        setImportError(
          useWorkflowEditorStore.getState().managerError ??
            t("settings.workflow.saveError"),
        );
        return;
      }
      const definition = normalizeWorkflowDocument({
        // Portable files may lack a database ID. This document ID is only
        // used for validation; createWorkflow assigns the persisted identity.
        id: imported.id.trim() ? imported.id : crypto.randomUUID(),
        name: choices.name,
        description: imported.description,
        updatedAt: imported.updatedAt,
        viewport: imported.viewport,
        nodes: replaceLocalSkills(imported.nodes, choices.replacements),
        edges: imported.edges,
        globalVariables: normalizeWorkflowGlobalVariables(
          imported.globalVariables,
        ),
      });
      const result = await createWorkflowMutation.mutateAsync({
        name: choices.name,
        graph: serializeWorkflowGraph({
          nodes: definition.nodes,
          edges: definition.edges,
          viewport: definition.viewport,
          stageLayout: imported.stageLayout,
          graphExtensions: imported.graphExtensions,
          annotations: imported.annotations ?? [],
          globalVariables: definition.globalVariables,
          description: definition.description,
        }),
      });
      autosave.cancel();
      setPreviewedVersion(null);
      setHydratedWorkflowId(null);
      setWorkflow(null);
      setSelectedWorkflowId(result.workflow.id);
      setImportState(null);
      markWorkflowImported(result.workflow.id);
      if (!choices.publish) {
        toast.success(
          t("settings.workflow.transfer.importDraftSuccess", {
            name: choices.name,
          }),
        );
        return;
      }
      // Import should leave a runnable published snapshot, not only an editable draft.
      const published = await publishWorkflowMutation.mutateAsync({
        workflowId: result.workflow.id,
        version: choices.version,
      });
      toast.success(
        t("settings.workflow.importPublishSuccess", {
          name: choices.name,
          version: published.snapshot.version,
        }),
      );
    } catch (cause) {
      const message =
        cause instanceof WorkflowDefinitionValidationError
          ? t("settings.workflow.transfer.definitionInvalid", {
              details: cause.issues.join("; "),
            })
          : localizeContractError(cause, t);
      // Once the dialog has closed, the sidebar alert is the only visible surface.
      setImportError(message);
      setManagerError(message);
    } finally {
      setImportBusy(false);
    }
  }

  /** Opens the export dialog for the mounted draft. */
  function openExportDialog(): void {
    if (workflow === null) {
      return;
    }
    setExportVersion(null);
    setExportError(null);
    setExportRequestId(workflow.id);
  }

  /** Switches to a sidebar row (flushing the open draft) and then requests its export. */
  async function exportLibraryWorkflow(workflowId: string): Promise<void> {
    await selectWorkflow(workflowId);
    // A failed flush keeps the previous selection; only open for the requested row.
    if (useWorkflowEditorStore.getState().selectedWorkflowId !== workflowId) {
      return;
    }
    setExportVersion(null);
    setExportError(null);
    setExportRequestId(workflowId);
  }

  /** Serializes the chosen source and sends it through the host save flow. */
  async function exportWorkflow(fileName: string): Promise<void> {
    if (workflow === null) {
      return;
    }
    setExportBusy(true);
    setExportError(null);
    try {
      let exported: DemoWorkflow;
      if (exportVersion === null) {
        const snapshot = commitCurrentWorkflowSnapshot();
        if (snapshot === null) {
          return;
        }
        exported = snapshot;
      } else {
        const { envelope, extensions } = parseWorkflowGraphWithReport(
          exportVersionQuery.data?.graph ??
            (
              await client.workflow.getVersion({
                workflowId: workflow.id,
                version: exportVersion,
              })
            ).snapshot.graph,
        );
        exported = workflowExportDocument(workflow, {
          ...envelope,
          graphExtensions: extensions,
          globalVariables: normalizeWorkflowGlobalVariables(
            envelope.globalVariables,
          ),
        });
      }
      const names = await skillsQuery.refetch();
      if (names.error) throw names.error;
      exported = workflowExportDocument(
        exported,
        null,
        names.data?.localSkillNamesForExport ??
          skillsQuery.localSkillNamesForExport,
      );
      // Read again at write time: a package may have changed while the dialog was open. Digests
      // only back a reminder, so the file is still written without them.
      const { digests } = await client.skill
        .digestLocal({
          names: localSkillNames(
            collectWorkflowDependencies(exported.nodes, [], []),
          ),
        })
        .catch(() => ({ digests: {} }));
      const written = await platform.saveTextFile({
        defaultFileName: fileName,
        content: serializeWorkflowExport(exported, digests),
      });
      if (written) {
        toast.success(
          t("settings.workflow.transfer.exportSuccess", { name: fileName }),
        );
        setExportRequestId(null);
      }
    } catch {
      setExportError(t("settings.workflow.exportError"));
    } finally {
      setExportBusy(false);
    }
  }

  /** Opens a published graph in a read-only preview without mutating the editable draft. */
  async function previewWorkflowVersion(
    version: MockWorkflowVersion | null,
  ): Promise<void> {
    // Persist pending edits before leaving the editable draft; preview disables autosave.
    const saved = await saveWorkflow();
    if (!saved) {
      return;
    }
    if (version === null || resolvedWorkflowId === null) {
      setPreviewedVersion(version);
      return;
    }
    setManagerError(null);
    try {
      const { snapshot } = await client.workflow.getVersion({
        workflowId: resolvedWorkflowId,
        version: version.version,
      });
      const parsed = parseWorkflowGraphWithReport(snapshot.graph);
      const envelope = parsed.envelope;
      if (parsed.droppedNodeCount > 0) {
        toast.message(unsupportedNodesMessage(t, parsed));
      }
      setPreviewedVersion({
        id: version.id,
        version: version.version,
        createdAt: version.createdAt,
        graph: {
          nodes: envelope.nodes,
          edges: envelope.edges,
          viewport: envelope.viewport,
          stageLayout: envelope.stageLayout,
          graphExtensions: parsed.extensions,
          annotations: envelope.annotations,
          globalVariables: normalizeWorkflowGlobalVariables(
            envelope.globalVariables,
          ),
        },
      });
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
    }
  }

  /** Makes a published snapshot the active run target and loads its graph into the draft. */
  async function activateWorkflowVersion(
    version: MockWorkflowVersion,
  ): Promise<void> {
    if (workflow === null) {
      return;
    }
    // Activating the already-live snapshot is a no-op; keep the editor on the draft.
    if (draftQuery.data?.published?.version === version.version) {
      setPreviewedVersion(null);
      return;
    }
    const snapshotId = version.id;
    if (snapshotId === undefined || snapshotId === "") {
      setManagerError(t("settings.workflow.versionLoadError"));
      return;
    }
    setManagerError(null);
    try {
      await activateWorkflowMutation.mutateAsync({
        workflowId: workflow.id,
        snapshotId,
      });
      // The draft can change while activation is pending. Every original
      // region is replaced, even when the snapshot reuses its ID.
      invalidateClipboardForRemovedRegions(workflow.id, "all");
      // Discard any pre-activate dirty flag; the synced draft remounts next.
      autosave.cancel();
      setHydratedWorkflowId(null);
      toast.success(
        t("settings.workflow.activateVersionSuccess", {
          version: version.version,
        }),
      );
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
    }
    setPreviewedVersion(null);
    animateInspectorTo(0);
  }

  /** Soft-deletes a non-active published version. */
  async function deleteWorkflowVersion(
    version: MockWorkflowVersion,
  ): Promise<void> {
    if (workflow === null) {
      return;
    }
    // The active published snapshot must stay addressable for runs; mirror backend refusal in UI.
    if (draftQuery.data?.published?.version === version.version) {
      return;
    }
    setManagerError(null);
    try {
      await deleteSnapshotMutation.mutateAsync({
        workflowId: workflow.id,
        version: version.version,
      });
      if (previewedVersion?.version === version.version) {
        setPreviewedVersion(null);
      }
      toast.success(
        t("settings.workflow.deleteVersionSuccess", {
          version: version.version,
        }),
      );
    } catch (cause) {
      setManagerError(localizeContractError(cause, t));
    }
  }

  function requestCreation(
    kind: WorkflowNodeKind,
    target: XYPosition | WorkflowContainerInsertion,
    choice = preferredModel,
  ) {
    if (
      !workflow ||
      workflow.id !== resolvedWorkflowId ||
      previewedVersion ||
      draftRewriting
    )
      return;
    let config = capabilities.defaultAgentConfig;
    if (!capabilitiesOverride && (kind === "agent" || kind === "loop")) {
      if (!choice) {
        setPendingCreation({ workflowId: workflow.id, kind, target });
        return;
      }
      config = {
        ...config,
        executor: { agentCli: choice.agentCli, modelId: choice.modelId },
      };
    }
    if ("type" in target) insertContainerNode(kind, target, config);
    else addNode(kind, target, config);
  }

  function addNode(
    kind: WorkflowNodeKind,
    position: XYPosition,
    config: WorkflowAgentConfig,
  ): void {
    const nodeType = capabilities.nodeTypes.find(
      (candidate) => candidate.kind === kind,
    );
    if (!nodeType || !supportsWorkflowNodeScope(nodeType, "workflow")) return;
    const currentWorkflow = workflowRef.current ?? workflow;
    if (
      currentWorkflow === null ||
      (kind === "start" &&
        currentWorkflow.nodes.some((node) => node.data.kind === "start"))
    ) {
      return;
    }
    const sequence = nextNodeSequence(kind, currentWorkflow);
    if (kind === "loop") {
      const group = createMockWorkflowLoopGroup({
        sequence,
        position,
        locale,
        agentConfig: config,
      });
      const loop = group.nodes[0]!;
      updateWorkflow(
        (current) => ({
          ...current,
          nodes: [
            ...current.nodes.map((candidate) => ({
              ...candidate,
              selected: false,
            })),
            ...group.nodes.map((candidate) => ({
              ...candidate,
              selected: candidate.id === loop.id,
            })),
          ],
          edges: [...current.edges, ...group.edges],
        }),
        {
          history: {
            event: "node.add",
            meta: {
              nodeIds: group.nodes.map((candidate) => candidate.id),
              edgeIds: group.edges.map((edge) => edge.id),
              subject: loop.data.title,
              nodeTitle: loop.data.title,
              nodeKind: kind,
            },
          },
        },
      );
      expandInspector();
      return;
    }
    const node = createMockWorkflowNode({
      kind,
      sequence,
      position,
      locale,
      agentConfig: kind === "agent" ? config : undefined,
    });
    updateWorkflow(
      (current) => ({
        ...current,
        nodes: [
          ...current.nodes.map((candidate) => ({
            ...candidate,
            selected: false,
          })),
          { ...node, selected: true },
        ],
      }),
      {
        history: {
          event: "node.add",
          meta: {
            nodeIds: [node.id],
            subject: node.data.title,
            nodeTitle: node.data.title,
            nodeKind: kind,
          },
        },
      },
    );
    expandInspector();
  }

  /** Adds one capability-approved member through an explicit container graph seam. */
  function insertContainerNode(
    kind: WorkflowNodeKind,
    insertion: WorkflowContainerInsertion,
    config: WorkflowAgentConfig,
  ): void {
    if (insertion.type === "canvas-edge") {
      insertCanvasNodeOnEdge(kind, insertion.edgeId, config);
      return;
    }
    const currentWorkflow = workflowRef.current ?? workflow;
    const nodeType = capabilities.nodeTypes.find(
      (candidate) => candidate.kind === kind,
    );
    if (
      currentWorkflow === null ||
      nodeType === undefined ||
      !supportsWorkflowNodeScope(
        nodeType,
        insertion.type === "loop-output" ? "loop" : "iteration",
      )
    ) {
      return;
    }
    const sequence = nextNodeSequence(kind, currentWorkflow);
    const node = {
      ...createMockWorkflowNode({
        kind,
        sequence,
        position: { x: 0, y: 0 },
        locale,
        agentConfig: kind === "agent" ? config : undefined,
      }),
      selected: true,
    };
    updateWorkflow(
      (current) => {
        const graph = {
          ...current,
          nodes: current.nodes.map((candidate) => ({
            ...candidate,
            selected: false,
          })),
        };
        return insertion.type === "loop-output"
          ? insertLoopMember(graph, insertion, node)
          : insertIterationMember(graph, insertion, node);
      },
      {
        history: {
          event: "node.add",
          meta: {
            nodeIds: [node.id],
            subject: node.data.title,
            nodeTitle: node.data.title,
            nodeKind: kind,
          },
        },
      },
    );
    expandInspector();
  }

  /** Inserts a catalog node on a top-level canvas edge, splitting that edge in one history step. */
  function insertCanvasNodeOnEdge(
    kind: WorkflowNodeKind,
    edgeId: string,
    config: WorkflowAgentConfig,
  ): void {
    const nodeType = capabilities.nodeTypes.find(
      (candidate) => candidate.kind === kind,
    );
    if (
      !nodeType ||
      kind === "start" ||
      !supportsWorkflowNodeScope(nodeType, "workflow")
    ) {
      return;
    }
    const currentWorkflow = workflowRef.current ?? workflow;
    if (currentWorkflow === null) {
      return;
    }
    const sequence = nextNodeSequence(kind, currentWorkflow);
    if (kind === "loop") {
      const group = createMockWorkflowLoopGroup({
        sequence,
        position: { x: 0, y: 0 },
        locale,
        agentConfig: config,
      });
      const loop = group.nodes[0]!;
      updateWorkflow(
        (current) =>
          insertOnCanvasEdge(
            {
              ...current,
              nodes: current.nodes.map((candidate) => ({
                ...candidate,
                selected: false,
              })),
            },
            edgeId,
            group.nodes,
            loop.id,
            group.edges,
          ),
        {
          history: {
            event: "node.add",
            meta: {
              nodeIds: group.nodes.map((candidate) => candidate.id),
              edgeIds: group.edges.map((edge) => edge.id),
              subject: loop.data.title,
              nodeTitle: loop.data.title,
              nodeKind: kind,
            },
          },
        },
      );
      expandInspector();
      return;
    }
    const node = {
      ...createMockWorkflowNode({
        kind,
        sequence,
        position: { x: 0, y: 0 },
        locale,
        agentConfig: kind === "agent" ? config : undefined,
      }),
      selected: true,
    };
    updateWorkflow(
      (current) =>
        insertOnCanvasEdge(
          {
            ...current,
            nodes: current.nodes.map((candidate) => ({
              ...candidate,
              selected: false,
            })),
          },
          edgeId,
          [node],
          node.id,
        ),
      {
        history: {
          event: "node.add",
          meta: {
            nodeIds: [node.id],
            subject: node.data.title,
            nodeTitle: node.data.title,
            nodeKind: kind,
          },
        },
      },
    );
    expandInspector();
  }

  /** Persists only the presentation collapse flag; expanded geometry remains unchanged. */
  function toggleIterationCollapsed(iterationId: string): void {
    const current = workflowRef.current ?? workflow;
    const iteration = current?.nodes.find((node) => node.id === iterationId);
    if (iteration === undefined || iteration.data.kind !== "iteration") {
      return;
    }
    // A manually collapsed temporary reveal restores the authored presentation without editing it.
    if (
      iteration.data.collapsed === true &&
      focusExpansion !== null &&
      focusExpansion.workflowId === current?.id &&
      focusExpansion.iterationIds.has(iterationId)
    ) {
      const iterationIds = new Set(focusExpansion.iterationIds);
      iterationIds.delete(iterationId);
      setFocusExpansion({ ...focusExpansion, iterationIds });
      return;
    }
    updateWorkflow(
      (workflow) => ({
        ...workflow,
        nodes: workflow.nodes.map((node) =>
          node.id === iterationId
            ? {
                ...node,
                data: {
                  ...node.data,
                  collapsed: node.data.collapsed !== true,
                },
              }
            : node,
        ),
      }),
      {
        history: {
          event: "node.edit",
          meta: {
            nodeIds: [iterationId],
            subject: iteration.data.title,
            nodeTitle: iteration.data.title,
            nodeKind: "iteration",
          },
        },
      },
    );
  }

  /** Creates a selected editor note at the canvas-provided position. */
  function addAnnotation(position: XYPosition): void {
    const currentWorkflow = workflowRef.current ?? workflow;
    if (currentWorkflow === null) {
      return;
    }
    const { id } = uniqueGraphId("annotation", [
      ...currentWorkflow.nodes.map((node) => node.id),
      ...(currentWorkflow.annotations ?? []).map((node) => node.id),
      ...currentWorkflow.edges.map((edge) => edge.id),
    ]);
    updateWorkflow(
      (current) => ({
        ...current,
        nodes: current.nodes.map((node) => ({ ...node, selected: false })),
        annotations: [
          ...(current.annotations ?? []).map((annotation) => ({
            ...annotation,
            selected: false,
          })),
          {
            id,
            type: "annotation",
            position,
            width: 240,
            height: 140,
            selected: true,
            data: { text: "", theme: "yellow" },
          },
        ],
      }),
      {
        history: {
          event: "annotation.add",
          meta: {
            nodeIds: [id],
            subject: t("settings.workflow.historyAnnotation"),
          },
        },
      },
    );
    animateInspectorTo(0);
  }

  /** Applies note text or theme changes without coupling callbacks to node.data. */
  function updateAnnotation(
    id: string,
    data: Partial<WorkflowAnnotationData>,
  ): void {
    updateWorkflow(
      (current) => ({
        ...current,
        annotations: (current.annotations ?? []).map((annotation) =>
          annotation.id === id
            ? { ...annotation, data: { ...annotation.data, ...data } }
            : annotation,
        ),
      }),
      {
        history: {
          event: "annotation.edit",
          // Annotation text may contain lengthy user-authored content, so the
          // history entry deliberately stays concise instead of echoing it.
          meta: { nodeIds: [id] },
          group: `annotation:${id}`,
        },
      },
    );
  }

  /** Organizes executable nodes and exposes a position-only undo action. */
  function organizeNodes(): void {
    const current = workflowRef.current ?? workflow;
    if (current === null) {
      return;
    }
    updateWorkflow(
      (current) => ({
        ...current,
        nodes: organizeWorkflowNodes(current.nodes, current.edges),
      }),
      {
        history: {
          event: "layout.organize",
          meta: { subject: historySubjectForNodes(current.nodes) },
        },
      },
    );
    toast.message(t("settings.workflow.organizeComplete"));
  }

  /** Aligns the current selection as one undoable move. */
  function alignSelection(mode: SelectionAlignMode): void {
    const current = workflowRef.current ?? workflow;
    if (current === null || previewedVersion !== null) {
      return;
    }
    const aligned = alignSelectedNodes(current.nodes, mode);
    if (aligned === null) {
      return;
    }
    const beforeById = new Map(current.nodes.map((node) => [node.id, node]));
    const moved = aligned.filter((node) => {
      const previous = beforeById.get(node.id);
      return (
        previous !== undefined &&
        (previous.position.x !== node.position.x ||
          previous.position.y !== node.position.y)
      );
    });
    updateWorkflow(
      (graph) => ({
        ...graph,
        nodes: aligned,
      }),
      {
        history: {
          event: "node.move",
          meta: {
            nodeIds: moved.map((node) => node.id),
            subject: historySubjectForNodes(moved),
          },
        },
      },
    );
  }

  /** Creates a native React Flow edge after canvas validation succeeds. */
  function connectNodes(connection: Connection): void {
    const current = workflowRef.current ?? workflow;
    if (
      current === null ||
      connection.source === null ||
      connection.target === null
    ) {
      return;
    }
    updateWorkflow(
      (current) => {
        if (connection.source === null || connection.target === null) {
          return current;
        }
        const { id } = uniqueGraphId("edge", [
          ...current.nodes.map((node) => node.id),
          ...current.edges.map((edge) => edge.id),
        ]);
        return {
          ...current,
          edges: addEdge(
            { ...connection, id, type: "workflow" },
            current.edges,
          ),
        };
      },
      {
        history: {
          event: "edge.connect",
          meta: {
            subject: historySubjectForEdge(
              current,
              connection.source,
              connection.target,
            ),
          },
        },
      },
    );
  }

  /** Uses React Flow's reconnect helper to move an edge endpoint. */
  function reconnectEdge(edge: Edge, connection: Connection): void {
    const current = workflowRef.current ?? workflow;
    // React Flow also reports a drop back on the endpoint's own port as valid.
    if (current === null || isUnchangedReconnect(edge, connection)) {
      return;
    }
    updateWorkflow(
      (current) => ({
        ...current,
        edges: reconnectReactFlowEdge(edge, connection, current.edges),
      }),
      {
        history: {
          event: "edge.reconnect",
          meta: {
            edgeIds: [edge.id],
            subject: historySubjectForEdge(
              current,
              connection.source,
              connection.target,
            ),
          },
        },
      },
    );
  }

  /** Removes a canvas annotation as one semantic history step. */
  function deleteAnnotation(id: string): void {
    const current = workflowRef.current ?? workflow;
    const annotation = current?.annotations?.find(
      (candidate) => candidate.id === id,
    );
    updateWorkflow(
      (current) => ({
        ...current,
        annotations: (current.annotations ?? []).filter(
          (annotation) => annotation.id !== id,
        ),
      }),
      {
        history: {
          event: "node.delete",
          meta: {
            nodeIds: [id],
            subject:
              annotation === undefined
                ? t("settings.workflow.historyAnnotation")
                : historySubjectForNode(annotation),
          },
        },
      },
    );
  }

  /** Starts a node drag transaction so many position changes become one undo item. */
  function startNodeDrag(
    _event: MouseEvent | TouchEvent,
    node: WorkflowCanvasNode,
    nodes: WorkflowCanvasNode[],
  ): void {
    const current = workflowRef.current ?? workflow;
    if (current === null || previewedVersion !== null) {
      return;
    }
    dragStartWorkflowRef.current = structuredClone(current);
    workflowHistory.beginTransaction(
      captureWorkflowHistorySnapshot(current),
      "node.move",
      {
        nodeIds: nodes.map((candidate) => candidate.id),
        // Annotation text is content rather than a stable node name. Keep move
        // history concise while retaining executable node titles.
        subject: [
          ...new Set(
            nodes.map((candidate) =>
              isWorkflowAnnotationNode(candidate)
                ? t("settings.workflow.historyAnnotation")
                : historySubjectForNode(candidate),
            ),
          ),
        ].join("、"),
        nodeTitle: isWorkflowAnnotationNode(node) ? undefined : node.data.title,
        nodeKind: isWorkflowAnnotationNode(node)
          ? "annotation"
          : node.data.kind,
      },
    );
  }

  /** Finishes a drag without ever changing authored iteration membership. */
  function stopNodeDrag(
    _event: MouseEvent | TouchEvent,
    _dragged: WorkflowCanvasNode,
    draggedNodes: WorkflowCanvasNode[],
  ): void {
    const current = workflowRef.current ?? workflow;
    if (current === null || previewedVersion !== null) {
      workflowHistory.cancelTransaction();
      dragStartWorkflowRef.current = null;
      return;
    }
    const draggedWorkflowNodes = draggedNodes.filter(
      (candidate): candidate is Node<WorkflowNodeData, "workflow"> =>
        !isWorkflowAnnotationNode(candidate),
    );
    const beforeDrag = dragStartWorkflowRef.current ?? current;
    const result = applyIterationDragRules(
      current,
      beforeDrag,
      draggedWorkflowNodes.map((node) => node.id),
    );
    dragStartWorkflowRef.current = null;
    // Mid-drag ticks only wrote workflowRef. Force one React publish even when
    // iteration rules leave the graph object-identical, or the canvas snaps back.
    const committed = result.workflow as typeof current;
    workflowRef.current = committed;
    setWorkflow(committed);
    const geometryChanged =
      result.rejectedNodeIds.length > 0 ||
      !authoredWorkflowNodesEqual(beforeDrag.nodes, committed.nodes) ||
      JSON.stringify(beforeDrag.annotations ?? []) !==
        JSON.stringify(committed.annotations ?? []);
    if (geometryChanged) {
      editGenerationRef.current += 1;
      autosave.markDirty();
    }
    workflowHistory.commitTransaction(
      captureWorkflowHistorySnapshot(committed),
    );
    if (result.rejectedNodeIds.length > 0) {
      toast.message(t("settings.workflow.iteration.useInternalAdd"));
    }
  }

  /** Captures the elements React Flow is about to remove for one delete history step. */
  async function beforeDelete({
    nodes,
    edges,
  }: {
    nodes: WorkflowCanvasNode[];
    edges: Edge[];
  }): Promise<boolean | { nodes: WorkflowCanvasNode[]; edges: Edge[] }> {
    const current = workflowRef.current ?? workflow;
    if (
      current === null ||
      previewedVersion !== null ||
      deleteConfirmationPendingRef.current ||
      folded
    ) {
      return false;
    }
    const requestedNodeIds = new Set(nodes.map((node) => node.id));
    const cascade = resolveIterationDeletionCascade(
      current,
      new Set(
        nodes
          .filter(
            (node): node is Node<WorkflowNodeData, "workflow"> =>
              !isWorkflowAnnotationNode(node),
          )
          .map((node) => node.id),
      ),
    );
    const cascadingMembers = current.nodes.filter(
      (node) => cascade.nodeIds.has(node.id) && !requestedNodeIds.has(node.id),
    );
    if (cascade.memberCount > 0) {
      deleteConfirmationPendingRef.current = true;
      const confirmed = await new Promise<boolean>((resolve) => {
        setIterationDeleteConfirmation({
          memberCount: cascade.memberCount,
          resolve,
        });
      }).finally(() => {
        deleteConfirmationPendingRef.current = false;
      });
      if (
        !confirmed ||
        workflowRef.current?.id !== current.id ||
        previewedVersionRef.current !== null
      ) {
        return false;
      }
    }
    for (const member of cascadingMembers) {
      requestedNodeIds.add(member.id);
    }
    const cascadeEdges = current.edges.filter((edge) =>
      cascade.edgeIds.has(edge.id),
    );
    const edgeById = new Map(
      [...edges, ...cascadeEdges].map((edge) => [edge.id, edge]),
    );
    const deletingNodes = [
      ...nodes,
      ...cascadingMembers.filter(
        (member) => !nodes.some((node) => node.id === member.id),
      ),
    ];
    const firstNode = deletingNodes[0];
    const nodeTitle =
      firstNode !== undefined && !isWorkflowAnnotationNode(firstNode)
        ? firstNode.data.title
        : undefined;
    const subject =
      deletingNodes.length > 0
        ? historySubjectForNodes(deletingNodes)
        : [...edgeById.values()]
            .map((edge) =>
              historySubjectForEdge(current, edge.source, edge.target),
            )
            .join("、");
    workflowHistory.beginTransaction(
      captureWorkflowHistorySnapshot(current),
      deletingNodes.length > 0 ? "node.delete" : "edge.delete",
      {
        nodeIds: deletingNodes.map((node) => node.id),
        edgeIds: [...edgeById.keys()],
        subject,
        nodeTitle,
      },
    );
    return {
      nodes: deletingNodes,
      edges: [...edgeById.values()],
    };
  }

  /** Commits the delete transaction once React Flow has removed its elements. */
  function completeDelete(): void {
    const current = workflowRef.current ?? workflow;
    if (current === null) {
      workflowHistory.cancelTransaction();
      return;
    }
    workflowHistory.commitTransaction(captureWorkflowHistorySnapshot(current));
  }

  /** Applies React Flow node changes directly to the active graph. */
  function changeNodes(changes: NodeChange<WorkflowCanvasNode>[]): void {
    const appliedChanges = withoutExtentClampPositions(changes);
    if (appliedChanges.length === 0) {
      return;
    }
    // In this controlled setup React Flow does NOT move nodes by itself during
    // a drag — it only reports position changes, and the canvas mirrors them
    // into a canvas-local overlay so cards track the pointer. Pushing every
    // tick through setWorkflow would rebuild the whole editor (the historical
    // top-level drag jitter), so authored geometry stays on workflowRef
    // mid-drag; React state commits on drop / other edits.
    if (isNodeDragGestureActive(appliedChanges)) {
      const current = workflowRef.current ?? workflow;
      if (current === null || previewedVersion !== null) {
        return;
      }
      const nextNodes = applyNodeChanges<WorkflowCanvasNode>(appliedChanges, [
        ...current.nodes,
        ...(current.annotations ?? []),
      ]);
      workflowRef.current = {
        ...current,
        nodes: nextNodes.filter(
          (node): node is Node<WorkflowNodeData, "workflow"> =>
            !isWorkflowAnnotationNode(node),
        ),
        annotations: nextNodes.filter(isWorkflowAnnotationNode),
      };
      return;
    }
    const persistable = shouldPersistWorkflowNodeChanges(appliedChanges);
    const removedNodeIds = new Set(
      appliedChanges
        .filter((change) => change.type === "remove")
        .map((change) => change.id),
    );
    const activeWorkflow = workflowRef.current ?? workflow;
    if (activeWorkflow !== null) {
      invalidateClipboardForRemovedRegions(activeWorkflow.id, removedNodeIds);
    }
    let clearedCollectSelectorIterationIds: string[] = [];
    // Real card sizes arrive only after render, so the insert-time frame estimate can
    // undershoot a tall member and React Flow's parent extent then clamps that member
    // up over the region's internal affordances. Re-fitting frames whenever plain
    // measurements arrive releases the clamp without persisting a no-edit workflow.
    // Never expand mid-drag: growing the parent under `extent: "parent"` moves the
    // clamp bounds while the pointer is still down and members jitter, especially
    // inside iteration regions. Drag-stop already expands the affected frames.
    const dragActive = dragStartWorkflowRef.current !== null;
    const measured = appliedChanges.some(
      (change) => change.type === "dimensions" && change.resizing !== true,
    );
    const nonAuthoring = isNonAuthoringNodeChanges(appliedChanges);
    beginIterationResizeHistory(appliedChanges);
    updateWorkflow(
      (current) => {
        const nextNodes = applyNodeChanges<WorkflowCanvasNode>(appliedChanges, [
          ...current.nodes,
          ...(current.annotations ?? []),
        ]);
        let nextWorkflow = {
          ...current,
          nodes: applyIterationFrameResize(
            nextNodes.filter(
              (node): node is Node<WorkflowNodeData, "workflow"> =>
                !isWorkflowAnnotationNode(node),
            ),
            appliedChanges,
          ),
          annotations: nextNodes.filter(isWorkflowAnnotationNode),
        };
        if (measured && !dragActive) {
          nextWorkflow = expandIterationFrames(nextWorkflow);
        }
        // Plain size probes (often batched with select bookkeeping) rewrite React
        // Flow fields on every ResizeObserver tick. Committing measurements when
        // frames already fit re-renders and remeasures — the flicker loop. Pure
        // selection batches still apply; measurement-only noise is dropped.
        if (
          measured &&
          nonAuthoring &&
          removedNodeIds.size === 0 &&
          iterationFrameSizesEqual(current.nodes, nextWorkflow.nodes)
        ) {
          const selectionChanges = appliedChanges.filter(
            (change) => change.type === "select",
          );
          if (selectionChanges.length === 0) {
            return current;
          }
          const selectedNodes = applyNodeChanges<WorkflowCanvasNode>(
            selectionChanges,
            [...current.nodes, ...(current.annotations ?? [])],
          );
          const nextNodes = selectedNodes.filter(
            (node): node is Node<WorkflowNodeData, "workflow"> =>
              !isWorkflowAnnotationNode(node),
          );
          const nextAnnotations = selectedNodes.filter(
            isWorkflowAnnotationNode,
          );
          if (
            workflowSelectionEqual(current.nodes, nextNodes) &&
            workflowSelectionEqual(current.annotations ?? [], nextAnnotations)
          ) {
            return current;
          }
          return {
            ...current,
            nodes: nextNodes,
            annotations: nextAnnotations,
          };
        }
        // Drop any remaining non-persistable churn that did not change authored
        // geometry/data (e.g. measured-only writes mixed with other RF noise).
        if (
          !persistable &&
          removedNodeIds.size === 0 &&
          authoredWorkflowNodesEqual(current.nodes, nextWorkflow.nodes) &&
          workflowSelectionEqual(current.nodes, nextWorkflow.nodes) &&
          workflowSelectionEqual(
            current.annotations ?? [],
            nextWorkflow.annotations ?? [],
          )
        ) {
          return current;
        }
        if (removedNodeIds.size === 0) {
          return nextWorkflow;
        }
        const repaired = repairIterationGraphAfterNodeDeletion(
          nextWorkflow,
          removedNodeIds,
        );
        clearedCollectSelectorIterationIds =
          repaired.clearedCollectSelectorIterationIds;
        // Delete only assignments of nodes removed by this operation.
        const raw = current.stageLayout;
        if (!raw || readStages(raw, current.nodes).invalid)
          return repaired.graph;
        const layout = raw as StageLayout;
        const byNode = { ...layout.byNode };
        const remaining = new Set(repaired.graph.nodes.map((node) => node.id));
        for (const node of current.nodes)
          if (!remaining.has(node.id)) delete byNode[node.id];
        return { ...repaired.graph, stageLayout: { ...layout, byNode } };
      },
      { persist: persistable },
    );
    commitIterationResizeHistory(appliedChanges);
    if (clearedCollectSelectorIterationIds.length > 0) {
      toast.warning(
        t("settings.workflow.iteration.collectTargetDeleted", {
          count: clearedCollectSelectorIterationIds.length,
        }),
      );
    }
  }

  /** Opens one undo step when a manual iteration frame resize gesture starts. */
  function beginIterationResizeHistory(
    changes: NodeChange<WorkflowCanvasNode>[],
  ): void {
    if (iterationResizeRef.current !== null || previewedVersion !== null) {
      return;
    }
    const current = workflowRef.current ?? workflow;
    if (current === null) {
      return;
    }
    for (const change of changes) {
      if (change.type !== "dimensions" || change.resizing !== true) {
        continue;
      }
      const node = current.nodes.find(
        (candidate) => candidate.id === change.id,
      );
      if (node?.data.kind !== "iteration") {
        continue;
      }
      iterationResizeRef.current = change.id;
      workflowHistory.beginTransaction(
        captureWorkflowHistorySnapshot(current),
        "iteration.resize",
        {
          nodeIds: [change.id],
          subject: historySubjectForNode(node),
          nodeTitle: node.data.title,
          nodeKind: node.data.kind,
        },
      );
      return;
    }
  }

  /** Closes the resize undo step once its final dimension change has been applied. */
  function commitIterationResizeHistory(
    changes: NodeChange<WorkflowCanvasNode>[],
  ): void {
    const resizedId = iterationResizeRef.current;
    if (
      resizedId === null ||
      !changes.some(
        (change) =>
          change.type === "dimensions" &&
          change.resizing === false &&
          change.id === resizedId,
      )
    ) {
      return;
    }
    iterationResizeRef.current = null;
    const current = workflowRef.current ?? workflow;
    if (current === null) {
      workflowHistory.cancelTransaction();
      return;
    }
    workflowHistory.commitTransaction(captureWorkflowHistorySnapshot(current));
  }

  /** Applies React Flow edge changes directly to the active graph. */
  function changeEdges(changes: EdgeChange[]): void {
    const persistable = changes.some((change) => change.type !== "select");
    updateWorkflow(
      (current) => ({
        ...current,
        edges: applyEdgeChanges(changes, current.edges),
      }),
      { persist: persistable },
    );
  }

  /** Completes the stored draft before another surface reads and rewrites it. */
  async function saveDraft(workflowId: string): Promise<boolean> {
    // Only pending edits are saved: a forced save could rewrite an untouched draft and make it
    // look different from the published version.
    return workflowId !== resolvedWorkflowId || autosave.flush();
  }

  /** Flushes the open draft, then returns to the parked workspace surface. */
  async function leaveEditor(
    isCurrent: () => boolean = leaveRegistrationRef.current,
  ): Promise<void> {
    const saved = await saveWorkflow();
    if (!saved) {
      toast.error(
        useWorkflowEditorStore.getState().managerError ??
          t("settings.workflow.saveError"),
      );
      return;
    }
    // The flush can finish after the user reopened the editor; the stale editor must not
    // close the pane flag that now belongs to the newer mount.
    if (!isCurrent()) return;
    setManagerError(null);
    setWorkflowEditorOpen(false);
  }

  useLayoutEffect(() => {
    libraryActionsRef.current = {
      select: selectWorkflow,
      create: createWorkflow,
      copy: copyWorkflow,
      rename: renameWorkflow,
      delete: deleteWorkflow,
      openImport: openImportDialog,
      exportFile: exportLibraryWorkflow,
      saveDraft,
      leave: leaveEditor,
    };
  });

  useLayoutEffect(() => {
    registerActions({
      select: (workflowId) =>
        libraryActionsRef.current?.select(workflowId) ?? Promise.resolve(),
      create: (name) =>
        libraryActionsRef.current?.create(name) ?? Promise.resolve(false),
      copy: (workflowId) =>
        libraryActionsRef.current?.copy(workflowId) ?? Promise.resolve(false),
      rename: (workflowId, name) =>
        libraryActionsRef.current?.rename(workflowId, name) ??
        Promise.resolve(false),
      delete: (workflowId) =>
        libraryActionsRef.current?.delete(workflowId) ?? Promise.resolve(),
      openImport: () => libraryActionsRef.current?.openImport(),
      exportFile: (workflowId) =>
        libraryActionsRef.current?.exportFile(workflowId) ?? Promise.resolve(),
      saveDraft: (workflowId) =>
        libraryActionsRef.current?.saveDraft(workflowId) ??
        Promise.resolve(true),
      leave: (isCurrent) =>
        libraryActionsRef.current?.leave(isCurrent) ?? Promise.resolve(),
    });
    return () => {
      registerActions(null);
    };
  }, [registerActions]);

  // Shared state must leave a mounted editor through this flow: notification navigation
  // would otherwise close the pane flag and drop an unsaved draft to the unmount's
  // best-effort save.
  useLayoutEffect(() => {
    leaveRegistrationRef.current = registerWorkflowEditorLeave(
      (isCurrent) =>
        libraryActionsRef.current?.leave(isCurrent) ?? Promise.resolve(),
    );
    return () => {
      leaveRegistrationRef.current = () => false;
      registerWorkflowEditorLeave(null);
    };
  }, []);

  if (
    pendingCreation &&
    (pendingCreation.workflowId !== resolvedWorkflowId ||
      draftRewriting ||
      previewedVersion ||
      !workflow)
  ) {
    setPendingCreation(null);
  }
  const editor = (
    <main
      id="main-content"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
      onKeyDown={(event) => {
        if (
          event.key === "Escape" &&
          !event.defaultPrevented &&
          selectedNode !== null
        ) {
          event.preventDefault();
          event.stopPropagation();
          closeNodeInspector();
        }
      }}
    >
      <header className="flex min-h-14 shrink-0 items-center gap-3 border-b border-border px-3 py-1.5">
        {sidebarCollapsed && (
          <>
            <Button
              variant="ghost"
              size="icon"
              onClick={() => setSidebarCollapsed(false)}
              aria-label={t("sidebar.expand")}
            >
              <IconLayoutSidebarLeftExpand />
            </Button>
            {/* Chrome (show the rail) vs navigation (leave the editor) are different
                actions; keep them adjacent for reach, but split the clusters. */}
            <div className="h-4 w-px shrink-0 bg-border" aria-hidden />
            <Button
              variant="ghost"
              size="icon"
              onClick={() => void leaveEditor()}
              aria-label={t("sidebar.back")}
            >
              <IconArrowLeft />
            </Button>
          </>
        )}
        {workflow === null ? (
          <DragRegion>
            <h2 className="truncate text-sm font-medium tracking-[-0.01em]">
              {t("sidebar.workflows")}
            </h2>
          </DragRegion>
        ) : (
          <div className="flex min-w-0 flex-1 items-center gap-2 self-stretch">
            <div className="min-w-0 max-w-md">
              <Input
                value={workflow.name}
                disabled={previewedVersion !== null}
                onChange={(event) =>
                  updateWorkflow(
                    (current) => ({
                      ...current,
                      name: event.target.value,
                    }),
                    {
                      history: {
                        event: "workflow.rename",
                        meta: { subject: event.target.value },
                        group: "workflow:name",
                      },
                    },
                  )
                }
                onBlur={workflowHistory.endGroup}
                aria-label={t("settings.workflow.workflowName")}
                className="h-7 max-w-72 rounded-[var(--wf-radius-control)] border-transparent bg-transparent px-2 text-[13.5px] font-semibold tracking-[-0.01em] shadow-none transition-colors hover:border-transparent hover:bg-muted/60 focus-visible:border-[color:var(--wf-border-control)] focus-visible:bg-background dark:border-transparent dark:bg-transparent dark:hover:border-transparent dark:hover:bg-muted/60 dark:focus-visible:border-[color:var(--wf-border-control)] dark:focus-visible:bg-background"
              />
              {workflow.description !== "" && (
                <WorkflowHeaderDescription text={workflow.description} />
              )}
            </div>
            <DragRegion />
          </div>
        )}
        <div className="flex shrink-0 items-center gap-2">
          {workflow !== null && previewedVersion === null && (
            <WorkflowDraftSaveStatusLabel
              status={autosave.status}
              draftUpdatedAt={draftUpdatedAt}
            />
          )}
          <Button
            variant="outline"
            size="sm"
            disabled={workflow === null}
            onClick={openExportDialog}
          >
            <IconDownload />
            {t("settings.workflow.exportWorkflow")}
          </Button>
          <Button
            variant="outline"
            size="sm"
            disabled={workflow === null}
            onClick={() => void openPublishDialog()}
          >
            <IconVersions />
            {t("settings.workflow.publish")}
          </Button>
          <WindowControls />
        </div>
      </header>
      {sidebarCollapsed && managerError !== null && (
        <p
          role="alert"
          className="break-words border-b border-destructive/20 bg-destructive/10 px-3 py-2 text-xs text-destructive"
        >
          {managerError}
        </p>
      )}
      <div ref={editorLayoutRef} className="min-h-0 flex-1">
        <ResizablePanelGroup
          orientation="horizontal"
          resizeTargetMinimumSize={{ coarse: 28, fine: 12 }}
          onLayoutChanged={(layout, meta) => {
            if (!meta.isUserInteraction) {
              return;
            }
            const wasPointerResizing = userResizingInspectorRef.current;
            endUserPointerResize();
            if (wasPointerResizing) {
              settleInspectorAfterUserResize(inspectorCurrentWidthRef.current);
              return;
            }
            // Keyboard resizes commit `onLayoutChanged` synchronously before
            // `ResizeObserver` delivers the new pixel width via `onResize`,
            // so settle directly from the committed layout percentage.
            const separatorWidth =
              editorLayoutRef.current
                ?.querySelector<HTMLElement>("[role='separator']")
                ?.getBoundingClientRect().width ?? 0;
            const committedWidth = resolveCommittedInspectorWidth(
              layout["workflow-inspector"],
              editorLayoutWidthRef.current,
              separatorWidth,
            );
            if (committedWidth !== null) {
              settleInspectorAfterUserResize(committedWidth);
            }
          }}
        >
          <ResizablePanel id="workflow-canvas" minSize={canvasMinWidth}>
            {displayedWorkflow !== null ? (
              <WorkflowMembershipProvider unusedNodeIds={excludedNodeIds}>
                {(unusedNodeIds.length > 0 || unrecognizedNodes.length > 0) && (
                  <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-0.5 border-b border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-canvas)] px-3 py-1.5">
                    {unusedNodeIds.length > 0 && (
                      <p
                        role="status"
                        className="text-[11.5px] leading-4 text-muted-foreground"
                      >
                        {t("workflowNode.unusedCount", {
                          count: unusedNodeIds.length,
                        })}
                      </p>
                    )}
                    {unrecognizedNodes.length > 0 && (
                      <p
                        role="status"
                        className="text-[11.5px] leading-4 text-muted-foreground"
                      >
                        {t("workflowNode.unrecognizedCount", {
                          count: unrecognizedNodes.length,
                          kinds: unrecognizedKinds,
                        })}
                      </p>
                    )}
                  </div>
                )}
                <div className="relative flex min-h-0 flex-1">
                  <div
                    className={
                      folded
                        ? "invisible absolute inset-0 flex"
                        : "flex min-w-0 flex-1"
                    }
                    inert={folded}
                  >
                    <StageProvider
                      fold={folded ? undefined : editorFold}
                      key={displayedWorkflow.id}
                      raw={displayedWorkflow.stageLayout}
                      nodes={displayedWorkflow.nodes}
                    >
                      <WorkflowCanvas
                        key={displayedWorkflow.id}
                        capabilities={capabilities}
                        nodes={displayedWorkflow.nodes}
                        annotations={displayedWorkflow.annotations ?? []}
                        edges={displayedWorkflow.edges}
                        initialViewport={displayedWorkflow.viewport}
                        temporarilyExpandedIterationIds={
                          previewedVersion === null &&
                          focusExpansion?.workflowId === displayedWorkflow.id
                            ? focusExpansion.iterationIds
                            : undefined
                        }
                        onViewportEdit={markWorkflowDirty}
                        onNodesChange={changeNodes}
                        onEdgesChange={changeEdges}
                        onAddNode={requestCreation}
                        onInsertContainerNode={requestCreation}
                        onToggleIterationCollapsed={toggleIterationCollapsed}
                        onAddAnnotation={addAnnotation}
                        onUpdateAnnotation={updateAnnotation}
                        onOrganize={organizeNodes}
                        onConnect={connectNodes}
                        onReconnect={reconnectEdge}
                        onBeforeDelete={beforeDelete}
                        onDelete={completeDelete}
                        onNodeDragStart={startNodeDrag}
                        onNodeDragStop={stopNodeDrag}
                        onDeleteAnnotation={deleteAnnotation}
                        canPasteSelection={
                          clipboard !== null &&
                          selectionFitsWorkflow(
                            clipboard,
                            displayedWorkflow.nodes,
                            clipboard.workflowId === displayedWorkflow.id,
                          )
                        }
                        onCutSelection={(ids) =>
                          applySelectionShortcut("cut", ids)
                        }
                        onCopySelection={(ids) =>
                          applySelectionShortcut("copy", ids)
                        }
                        onPasteSelection={() => applySelectionShortcut("paste")}
                        onDuplicateSelection={(ids) =>
                          applySelectionShortcut("duplicate", ids)
                        }
                        onAlignSelection={alignSelection}
                        canUndo={workflowHistory.canUndo}
                        canRedo={workflowHistory.canRedo}
                        historyPast={workflowHistory.past}
                        historyFuture={workflowHistory.future}
                        historyCurrentEvent={workflowHistory.currentEvent}
                        historyCurrentMeta={workflowHistory.currentMeta}
                        onUndo={undoWorkflow}
                        onRedo={redoWorkflow}
                        onHistoryJump={jumpWorkflowHistory}
                        onClearHistory={workflowHistory.clear}
                        inspectorCollapsed={inspectorCollapsed}
                        inspectorAvailable={inspectorAvailable}
                        onExpandInspector={expandInspector}
                        onConfigureGlobalVariables={() =>
                          setGlobalVariablesDialogOpen(true)
                        }
                        versionHistory={versionHistory}
                        previewedVersion={previewedVersion}
                        activeVersion={
                          draftQuery.data?.published?.version ?? null
                        }
                        draftUpdatedAt={draftUpdatedAt}
                        onPreviewVersion={(version) =>
                          void previewWorkflowVersion(version)
                        }
                        onActivateVersion={(version) =>
                          void activateWorkflowVersion(version)
                        }
                        onPublishDraft={() => void openPublishDialog()}
                        onDeleteVersion={(version) =>
                          void deleteWorkflowVersion(version)
                        }
                        scrollSelectedNode={
                          <WorkflowScrollSelectedNode
                            focusRequest={folded ? null : requestedFocus}
                            focusNodeIds={requestedFocus?.nodeIds.filter((id) =>
                              workflow?.nodes.some((node) => node.id === id),
                            )}
                            onFocusComplete={(request) =>
                              useWorkflowEditorStore
                                .getState()
                                .clearNodeFocus(request)
                            }
                            onRevealHiddenSelection={(ids) => {
                              const current = workflowRef.current ?? workflow;
                              if (current === null) {
                                return;
                              }
                              for (const iterationId of collapsedIterationAncestorIds(
                                ids,
                                current.nodes,
                              )) {
                                toggleIterationCollapsed(iterationId);
                              }
                            }}
                          />
                        }
                        readOnly={previewedVersion !== null || folded}
                      />
                    </StageProvider>
                  </div>
                  {folded && overview && editorFold && (
                    <StageProvider
                      raw={displayedWorkflow.stageLayout}
                      nodes={displayedWorkflow.nodes}
                      fold={editorFold}
                    >
                      <StageOverview
                        view={overview}
                        fold={editorFold}
                        editor
                        locate={requestedFocus?.nodeIds}
                        onLocated={() => {
                          if (requestedFocus)
                            useWorkflowEditorStore
                              .getState()
                              .clearNodeFocus(requestedFocus);
                        }}
                        unused={new Set(excludedNodeIds)}
                        onSelect={selectVisible}
                      >
                        <StageNavigation />
                      </StageOverview>
                    </StageProvider>
                  )}
                </div>
              </WorkflowMembershipProvider>
            ) : loadCause !== null ? (
              <WorkflowLoadError
                message={localizeContractError(loadCause, t)}
                onRetry={() => {
                  if (library.error !== null) {
                    void library.refetch();
                    return;
                  }
                  void draftQuery.refetch();
                }}
              />
            ) : library.data !== undefined && library.data.length === 0 ? (
              <WorkflowEmpty
                onCreate={() =>
                  void createWorkflow(
                    t("settings.workflow.untitledWorkflow", {
                      count: 1,
                    }),
                  )
                }
              />
            ) : (
              <WorkflowLoading />
            )}
          </ResizablePanel>
          <ResizableHandle
            withHandle
            aria-label={t("settings.workflow.resizeConfiguration")}
            title={t("settings.workflow.resizeConfiguration")}
            className="z-20 after:w-3 transition-colors hover:bg-ring focus-visible:bg-ring"
            onPointerDown={() => {
              cleanupPointerResizeListenersRef.current?.();
              userResizingInspectorRef.current = true;
              setInspectorFading(true);
              cancelWorkflowPanelAnimation(inspectorAnimationRef);
              const clearResizeFlag = (): void => {
                endUserPointerResize();
              };
              window.addEventListener("pointerup", clearResizeFlag);
              window.addEventListener("pointercancel", clearResizeFlag);
              cleanupPointerResizeListenersRef.current = () => {
                window.removeEventListener("pointerup", clearResizeFlag);
                window.removeEventListener("pointercancel", clearResizeFlag);
              };
            }}
            onDoubleClick={() => {
              setInspectorFading(false);
              cancelWorkflowPanelAnimation(inspectorAnimationRef);
              inspectorWidthRef.current = DEFAULT_WORKFLOW_INSPECTOR_WIDTH;
              const containerWidth =
                editorLayoutRef.current?.getBoundingClientRect().width ||
                editorLayoutWidthRef.current;
              inspectorPanelRef.current?.resize(
                resolveWorkflowInspectorWidth(
                  DEFAULT_WORKFLOW_INSPECTOR_WIDTH,
                  containerWidth,
                ),
              );
            }}
          />
          <ResizablePanel
            id="workflow-inspector"
            panelRef={inspectorPanelRef}
            defaultSize={0}
            minSize={1}
            maxSize={MAX_WORKFLOW_INSPECTOR_WIDTH}
            collapsedSize={0}
            collapsible
            groupResizeBehavior="preserve-pixel-size"
            onResize={(size) => {
              const collapsed = size.inPixels < 1;
              inspectorCurrentWidthRef.current = size.inPixels;
              inspectorCollapsedRef.current = collapsed;
              setInspectorVisualWidth(size.inPixels);
              setInspectorCollapsed(collapsed);
              if (
                userResizingInspectorRef.current &&
                size.inPixels >= MIN_WORKFLOW_INSPECTOR_WIDTH
              ) {
                inspectorWidthRef.current = Math.min(
                  MAX_WORKFLOW_INSPECTOR_WIDTH,
                  Math.round(size.inPixels),
                );
              }
            }}
          >
            <div
              aria-hidden={inspectorCollapsed}
              className="flex min-h-0 flex-1"
              style={{
                opacity: resolveWorkflowInspectorOpacity({
                  visualWidth: inspectorVisualWidth,
                  collapsed: inspectorCollapsed,
                  fading: inspectorFading,
                }),
              }}
            >
              <StageEditContext.Provider
                value={
                  workflow && selectedNode
                    ? {
                        projection: readStages(
                          workflow.stageLayout,
                          workflow.nodes,
                        ),
                        ids: workflow.nodes
                          .filter((n) => n.selected)
                          .map((n) => n.id),
                        change: (stageLayout) =>
                          updateWorkflow(
                            (current) => ({ ...current, stageLayout }),
                            { history: { event: "workflow.stages" } },
                          ),
                      }
                    : null
                }
              >
                <WorkflowInspector
                  node={selectedNode}
                  workflowOrigin={
                    draftQuery.data?.workflow.id === workflow?.id
                      ? draftQuery.data?.workflow.origin
                      : undefined
                  }
                  workflowId={workflow?.id}
                  capabilities={capabilities}
                  variableCatalog={variableCatalog}
                  graphNodes={workflow?.nodes ?? []}
                  executionNodes={
                    analysis.data === undefined
                      ? []
                      : (workflow?.nodes ?? []).filter(
                          (node) => !excludedNodeIds.includes(node.id),
                        )
                  }
                  globalVariables={normalizeWorkflowGlobalVariables(
                    workflow?.globalVariables,
                  )}
                  workspaces={dryRunWorkspaces}
                  mcpCatalog={
                    capabilitiesOverride === undefined
                      ? {
                          isLoading: pluginsQuery.isPending,
                          isError: pluginsQuery.isError,
                          onRetry: () => {
                            void pluginsQuery.refetch();
                          },
                        }
                      : undefined
                  }
                  agentModelsLoading={agentModelsLoading}
                  agentModelsError={agentModelsError}
                  onRetryAgentModels={agentModelsCatalog.refetch}
                  agents={agentModelsCatalog.agents}
                  modelsByCli={agentModelsCatalog.modelsByCli}
                  cliStatus={agentModelsCatalog.cliStatus}
                  agentCatalogsLoading={agentCatalogsLoading}
                  agentCatalogsError={agentCatalogsError}
                  onRetryAgentCatalogs={() => {
                    void agentsQuery.refetch();
                    void skillsQuery.refetch();
                  }}
                  onUpdate={(updatedNode) => {
                    if (
                      folded &&
                      selectedNode &&
                      changesPorts(selectedNode.data, updatedNode.data)
                    ) {
                      explainFold();
                      return;
                    }
                    updateWorkflow(
                      (current) => ({
                        ...current,
                        nodes: current.nodes.map((node) =>
                          node.id === updatedNode.id ? updatedNode : node,
                        ),
                        edges:
                          current.nodes.some(
                            (node) =>
                              node.id === updatedNode.id &&
                              node.data.failureStrategy === "failBranch",
                          ) && updatedNode.data.failureStrategy !== "failBranch"
                            ? current.edges.filter(
                                (edge) =>
                                  edge.source !== updatedNode.id ||
                                  edge.sourceHandle !== "fail",
                              )
                            : current.edges,
                      }),
                      {
                        history: {
                          event: "node.edit",
                          meta: {
                            nodeIds: [updatedNode.id],
                            subject: updatedNode.data.title,
                            nodeTitle: updatedNode.data.title,
                            nodeKind: updatedNode.data.kind,
                          },
                          group: `node:${updatedNode.id}`,
                        },
                      },
                    );
                  }}
                  skillReplacement={{
                    isMissing: (reference) =>
                      skillsQuery.data !== undefined &&
                      isMissingLocalSkill(
                        reference,
                        skillsQuery.data,
                        skillsQuery.retiredSkillIds,
                        skillsQuery.localSkillNamesForExport,
                      ),
                    candidates: (reference) =>
                      localSkillReplacementCandidates(
                        reference,
                        skillsQuery.data ?? [],
                        skillsQuery.retiredSkillIds,
                        skillsQuery.localSkillNamesForExport,
                      ),
                    localUpdate: (reference) =>
                      currentLocalSkillReplacement(
                        reference,
                        skillsQuery.data ?? [],
                        skillsQuery.retiredSkillIds,
                        skillsQuery.localSkillNamesForExport,
                      ),
                    nodeCount: (reference) =>
                      (workflow?.nodes ?? []).filter((node) =>
                        bindsLocalSkill(node, reference),
                      ).length,
                    onReplace: replaceMissingSkill,
                  }}
                  onDelete={(nodeId) => {
                    if (folded) {
                      explainFold();
                      return;
                    }
                    void deleteElements({ nodes: [{ id: nodeId }] });
                  }}
                  onCloseNode={closeNodeInspector}
                />
              </StageEditContext.Provider>
            </div>
          </ResizablePanel>
        </ResizablePanelGroup>
      </div>
      {globalVariablesDialogOpen && (
        <WorkflowGlobalVariablesDialog
          open
          variables={normalizeWorkflowGlobalVariables(
            workflow?.globalVariables,
          )}
          onOpenChange={setGlobalVariablesDialogOpen}
          onSave={(globalVariables: WorkflowGlobalVariable[]) =>
            updateWorkflow((current) => ({ ...current, globalVariables }), {
              history: {
                event: "workflow.variables",
                meta: { subject: t("settings.workflow.globalVariables") },
              },
            })
          }
        />
      )}
      <AlertDialog
        open={iterationDeleteConfirmation !== null}
        onOpenChange={(open) => {
          if (!open && iterationDeleteConfirmation !== null) {
            iterationDeleteConfirmation.resolve(false);
            setIterationDeleteConfirmation(null);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("settings.workflow.iteration.deleteTitle")}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("settings.workflow.iteration.deleteDescription", {
                count: iterationDeleteConfirmation?.memberCount ?? 0,
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                iterationDeleteConfirmation?.resolve(true);
                setIterationDeleteConfirmation(null);
              }}
            >
              {t("settings.workflow.deleteNode")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <AlertDialog open={publishDialogOpen} onOpenChange={setPublishDialogOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("settings.workflow.publishTitle")}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("settings.workflow.publishDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <Input
            value={publishVersionName}
            onChange={(event) => setPublishVersionName(event.target.value)}
            aria-label={t("settings.workflow.versionHistory")}
            placeholder={t("settings.workflow.publishVersionPlaceholder")}
            autoFocus
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                void confirmPublish();
              }
            }}
          />
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void confirmPublish()}>
              <IconVersions />
              {t("settings.workflow.publish")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {importState !== null && (
        <WorkflowImportDialog
          state={importState}
          dependencies={importDependencies}
          busy={importBusy}
          error={importError}
          onFile={(file) => void readImportFile(file)}
          onChooseAnother={() => setImportState({ stage: "pick" })}
          onCancel={() => {
            setImportState(null);
            setImportError(null);
          }}
          onConfirm={(choices) => void confirmImport(choices)}
        />
      )}
      {exportRequestId !== null &&
        workflow !== null &&
        workflow.id === exportRequestId && (
          <WorkflowExportDialog
            key={exportRequestId}
            workflowName={workflow.name}
            versions={versionHistory.map((version) => ({
              version: version.version,
              createdAt: version.createdAt,
              active: draftQuery.data?.published?.version === version.version,
            }))}
            draftSavedAt={draftUpdatedAt}
            selectedVersion={exportVersion}
            dependencies={exportDependencies}
            previewJson={exportPreviewJson}
            busy={exportBusy}
            error={
              exportError ??
              (exportVersionQuery.error === null
                ? null
                : localizeContractError(exportVersionQuery.error, t))
            }
            onSelectVersion={setExportVersion}
            onCancel={() => setExportRequestId(null)}
            onExport={(fileName) => void exportWorkflow(fileName)}
          />
        )}
      {pendingCreation && pendingCreation.workflowId === resolvedWorkflowId && (
        <NewAgentModelDialog
          catalog={agentModelsCatalog}
          preferred={preferredModel}
          finish={(model) => {
            setPendingCreation(null);
            if (model)
              requestCreation(
                pendingCreation.kind,
                pendingCreation.target,
                model,
              );
          }}
        />
      )}
    </main>
  );
  // File imports and installed packages share the same explicit preferences.
  const preview = capabilitiesOverride
    ? noPreview
    : localModelPreview(agentModelsCatalog, preferredAgent, pluginsQuery);
  return (
    <LocalModelPreview.Provider value={preview}>
      <SummaryCatalog.Provider value={capabilities}>
        {editor}
      </SummaryCatalog.Provider>
    </LocalModelPreview.Provider>
  );
}

/** Gives an empty collection a clear recovery action without disguising it as a loading state. */
function WorkflowEmpty({ onCreate }: { onCreate: () => void }) {
  const { t } = useTranslation();
  return (
    <section className="flex min-h-0 flex-1 items-center justify-center bg-[var(--wf-surface-canvas)]">
      <div className="max-w-64 text-center">
        <span className="mx-auto flex size-10 items-center justify-center rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] shadow-[var(--wf-shadow-card)]">
          <IconRoute className="size-4 text-muted-foreground" />
        </span>
        <h3 className="mt-3 text-sm font-semibold">
          {t("settings.workflow.emptyTitle")}
        </h3>
        <p className="mt-1 text-[12px] leading-5 text-muted-foreground">
          {t("settings.workflow.emptyDescription")}
        </p>
        <Button size="sm" className="mt-4" onClick={onCreate}>
          {t("settings.workflow.newWorkflow")}
        </Button>
      </div>
    </section>
  );
}

/** Distinguishes a hydrating library/draft from a truly empty collection. */
function WorkflowLoading() {
  const { t } = useTranslation();
  return (
    <section
      className="flex min-h-0 flex-1 items-center justify-center bg-[var(--wf-surface-canvas)]"
      aria-busy="true"
      aria-live="polite"
    >
      <p className="text-sm text-muted-foreground">
        {t("settings.workflow.loading")}
      </p>
    </section>
  );
}

/** Failed library or draft fetch: a retryable error, not an empty collection or spinner. */
function WorkflowLoadError({
  message,
  onRetry,
}: {
  message: string;
  onRetry: () => void;
}) {
  const { t } = useTranslation();
  return (
    <section
      className="flex min-h-0 flex-1 items-center justify-center bg-[var(--wf-surface-canvas)]"
      role="alert"
    >
      <div className="max-w-64 text-center">
        <h3 className="text-sm font-semibold">
          {t("settings.workflow.loadError")}
        </h3>
        <p className="mt-1 text-[12px] leading-5 text-muted-foreground">
          {message}
        </p>
        <Button size="sm" className="mt-4" onClick={onRetry}>
          {t("common.retry")}
        </Button>
      </div>
    </section>
  );
}
