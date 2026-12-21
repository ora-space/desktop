import { create } from "zustand";

/**
 * Library mutations that must run through the open editor so a draft flush
 * happens before the selected workflow identity changes.
 */
export interface WorkflowEditorLibraryActions {
  select: (workflowId: string) => Promise<void>;
  create: (name: string) => Promise<boolean>;
  copy: (workflowId: string) => Promise<boolean>;
  rename: (workflowId: string, name: string) => Promise<boolean>;
  delete: (workflowId: string) => Promise<void>;
  /** Opens the import dialog; file selection and preview live in the editor. */
  openImport: () => void;
  /** Selects the workflow (flushing the open draft) and opens its export dialog. */
  exportFile: (workflowId: string) => Promise<void>;
  /**
   * Saves pending edits of `workflowId` when it is the open workflow, and reports whether its
   * stored draft is complete. An untouched draft is not written again.
   */
  saveDraft: (workflowId: string) => Promise<boolean>;
  /**
   * Flushes the open draft and closes the editor. `isCurrent` reports whether the registration
   * that started this leave still owns the mounted editor; after the flush it is checked before
   * closing the pane flag so a late save from an unmounted editor cannot close a reopened one.
   */
  leave: (isCurrent?: () => boolean) => Promise<void>;
}

export interface WorkflowNodeFocusRequest {
  workflowId: string;
  nodeIds: readonly string[];
}

interface WorkflowEditorState {
  nodeFocusRequest: WorkflowNodeFocusRequest | null;
  requestNodeFocus: (workflowId: string, nodeIds: readonly string[]) => void;
  clearNodeFocus: (request: WorkflowNodeFocusRequest) => void;
  selectedWorkflowId: string | null;
  managerError: string | null;
  actions: WorkflowEditorLibraryActions | null;
  /**
   * Workflows whose stored drafts other surfaces are rewriting, several at a time when one import
   * brought several. The editor unloads them meanwhile, so no edit can start from, or be saved over,
   * a draft that is being replaced.
   */
  rewritingWorkflowIds: ReadonlySet<string>;
  /** Only a failed, unmounted editor can switch without flushing its draft. */
  renderRecovery: {
    status: "ready" | "failed" | "recovering";
    revision: number;
  };
  /** Workflows imported in this session, marked in the library until reload. */
  importedWorkflowIds: readonly string[];
  markImported: (workflowId: string) => void;
  setSelectedWorkflowId: (selectedWorkflowId: string | null) => void;
  setManagerError: (managerError: string | null) => void;
  setDraftRewriting: (workflowId: string, rewriting: boolean) => void;
  registerActions: (actions: WorkflowEditorLibraryActions | null) => void;
  reportRenderFailure: () => void;
  selectAfterRenderFailure: (workflowId: string) => void;
}

/**
 * Session-only editor selection shared by the sidebar list and the canvas.
 * Not persisted: leaving the surface or reloading returns to the parked chat.
 */
export const useWorkflowEditorStore = create<WorkflowEditorState>((set) => ({
  selectedWorkflowId: null,
  nodeFocusRequest: null,
  requestNodeFocus: (workflowId, nodeIds) =>
    set({ nodeFocusRequest: { workflowId, nodeIds: [...new Set(nodeIds)] } }),
  clearNodeFocus: (request) =>
    set((state) =>
      state.nodeFocusRequest === request ? { nodeFocusRequest: null } : state,
    ),
  managerError: null,
  actions: null,
  rewritingWorkflowIds: new Set(),
  renderRecovery: { status: "ready", revision: 0 },
  importedWorkflowIds: [],
  markImported: (workflowId) =>
    set((state) => ({
      importedWorkflowIds: state.importedWorkflowIds.includes(workflowId)
        ? state.importedWorkflowIds
        : [...state.importedWorkflowIds, workflowId],
    })),
  setSelectedWorkflowId: (selectedWorkflowId) =>
    set((state) => ({
      selectedWorkflowId,
      nodeFocusRequest:
        state.nodeFocusRequest?.workflowId === selectedWorkflowId
          ? state.nodeFocusRequest
          : null,
    })),
  setManagerError: (managerError) => set({ managerError }),
  setDraftRewriting: (workflowId, rewriting) =>
    set((state) => {
      const rewritingWorkflowIds = new Set(state.rewritingWorkflowIds);
      if (rewriting) rewritingWorkflowIds.add(workflowId);
      else rewritingWorkflowIds.delete(workflowId);
      return { rewritingWorkflowIds };
    }),
  registerActions: (actions) =>
    set((state) => ({
      actions,
      renderRecovery:
        actions === null
          ? state.renderRecovery
          : { ...state.renderRecovery, status: "ready" },
    })),
  reportRenderFailure: () =>
    set((state) => ({
      renderRecovery: { ...state.renderRecovery, status: "failed" },
    })),
  selectAfterRenderFailure: (workflowId) =>
    set((state) => {
      if (state.actions !== null || state.renderRecovery.status !== "failed") {
        return state;
      }
      // The boundary has already unmounted the failed editor and disposed its
      // autosave lifecycle. A new selection now starts a fresh draft session.
      return {
        selectedWorkflowId: workflowId,
        managerError: null,
        renderRecovery: {
          status: "recovering",
          revision: state.renderRecovery.revision + 1,
        },
      };
    }),
}));

/** Connects the workspace boundary to editor-owned recovery without changing healthy selections. */
export function useWorkflowEditorRenderRecovery() {
  const revision = useWorkflowEditorStore(
    (state) => state.renderRecovery.revision,
  );
  const onRenderFailure = useWorkflowEditorStore(
    (state) => state.reportRenderFailure,
  );
  return { revision, onRenderFailure };
}
