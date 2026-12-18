import {
  type Workflow,
  type WorkflowSnapshot,
  type WorkflowSummary,
  type WorkflowVersion,
} from "@ora/contracts";
import type { TestHandlers } from "../contracts-transport";
import { nextTimestamp, nextId } from "./records";

/** Mutable records owned by the workflows test adapter. */
export interface WorkflowMemoryState {
  workflows: MockWorkflowRecord[];
}

/** One in-memory workflow with its editable draft and published history. */
export interface MockWorkflowRecord {
  workflow: Workflow;
  draft: WorkflowSnapshot;
  published: WorkflowSnapshot[];
  /** Canonical `<namespace>/<identifier>` marketplace plugin id, when imported from a plugin. */
  sourcePluginId?: string | null;
}

/** Creates an independent workflows memory fixture. */
export function createWorkflowMemory(): WorkflowMemoryState {
  return { workflows: [] };
}

/**
 * Drops the top-level canvas position, the one difference a rewrite ignores, and orders object keys
 * so that documents stored with another field order still compare equal, as in the backend.
 */
function withoutViewport(graph: string): string {
  const document = JSON.parse(graph) as Record<string, unknown>;
  delete document.viewport;
  return JSON.stringify(document, (_key, value: unknown) => {
    if (value === null || typeof value !== "object" || Array.isArray(value)) {
      return value;
    }
    const fields = value as Record<string, unknown>;
    return Object.fromEntries(
      Object.keys(fields)
        .sort()
        .map((key) => [key, fields[key]]),
    );
  });
}

/** Rewrites exact Skill references like the backend. */
function rewriteSkillReferences(
  graph: string,
  replacements: ReadonlyMap<string, string>,
): string | null {
  type Binding = { skillId?: unknown; enabled?: boolean };
  const document = JSON.parse(graph) as {
    schemaVersion?: number;
    graph?: { nodes?: { data?: { agentConfig?: { skills?: Binding[] } } }[] };
    nodes?: { data?: { agentConfig?: { skills?: Binding[] } } }[];
  };
  const nodes =
    (document.schemaVersion === 3 ? document.graph?.nodes : document.nodes) ??
    [];
  let changed = false;
  for (const node of nodes) {
    const skills = node.data?.agentConfig?.skills;
    if (skills === undefined) continue;
    // Like the backend, only bindings this rewrite made equal are merged; others stay as they are.
    const rewrittenIds = new Set<string>();
    const rewritten = skills.map((binding) => {
      const target =
        typeof binding.skillId === "string"
          ? replacements.get(binding.skillId)
          : undefined;
      if (target === undefined || target === binding.skillId) return binding;
      rewrittenIds.add(target);
      return { ...binding, skillId: target };
    });
    if (rewrittenIds.size === 0) continue;
    changed = true;
    const merged: Binding[] = [];
    for (const binding of rewritten) {
      const duplicate =
        typeof binding.skillId === "string" && rewrittenIds.has(binding.skillId)
          ? merged.find((item) => item.skillId === binding.skillId)
          : undefined;
      if (duplicate === undefined) merged.push(binding);
      else if (binding.enabled === true) duplicate.enabled = true;
    }
    node.data!.agentConfig!.skills = merged;
  }
  return changed ? JSON.stringify(document) : null;
}

/** Returns one workflow record or fails like the real not-found endpoint. */
function requireWorkflowRecord(
  state: WorkflowMemoryState,
  workflowId: string,
): MockWorkflowRecord {
  const record = state.workflows.find(
    (candidate) => candidate.workflow.id === workflowId,
  );
  if (record === undefined) {
    throw new Error(`workflow ${workflowId} not found`);
  }
  return record;
}

/** Registers only the workflows operations explicitly requested by a fixture. */
export function workflowHandlers(state: WorkflowMemoryState) {
  return {
    createWorkflow: async (req) => {
      const now = nextTimestamp();
      const id = nextId("wf", state.workflows.length);
      const sourceRecord =
        req.sourceWorkflowId != null
          ? requireWorkflowRecord(state, req.sourceWorkflowId)
          : null;
      const workflow: Workflow = {
        id,
        namespace: "local",
        name: req.name,
        publishedSnapshotId: null,
        createdAt: now,
        updatedAt: now,
      };
      const draft: WorkflowSnapshot = {
        id: nextId("snap", 0),
        workflowId: id,
        version: "draft",
        graph: req.graph ?? sourceRecord?.draft.graph ?? "{}",
        createdAt: now,
        updatedAt: now,
      };
      state.workflows.unshift({ workflow, draft, published: [] });
      return { workflow, draft };
    },
    getWorkflow: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const published =
        record.workflow.publishedSnapshotId == null
          ? null
          : (record.published.find(
              (item) => item.id === record.workflow.publishedSnapshotId,
            ) ?? null);
      return {
        workflow: record.workflow,
        draft: record.draft,
        published,
      };
    },
    listWorkflows: async () => ({
      workflows: state.workflows.map((record): WorkflowSummary => ({
        id: record.workflow.id,
        namespace: record.workflow.namespace,
        name: record.workflow.name,
        publishedVersion:
          record.workflow.publishedSnapshotId == null
            ? null
            : (record.published.find(
                (item) => item.id === record.workflow.publishedSnapshotId,
              )?.version ?? null),
        sourcePluginId: record.sourcePluginId ?? null,
        createdAt: record.workflow.createdAt,
        updatedAt: record.workflow.updatedAt,
      })),
    }),
    updateWorkflow: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      record.workflow = {
        ...record.workflow,
        name: req.name,
        updatedAt: nextTimestamp(),
      };
      return { workflow: record.workflow };
    },
    deleteWorkflow: async (req) => {
      const idx = state.workflows.findIndex(
        (record) => record.workflow.id === req.workflowId,
      );
      if (idx >= 0) state.workflows.splice(idx, 1);
      return { workflowId: req.workflowId };
    },
    getDraft: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      return { snapshot: record.draft };
    },
    updateDraft: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      record.draft = {
        ...record.draft,
        graph: req.graph,
        updatedAt: nextTimestamp(),
      };
      return { snapshot: record.draft };
    },
    publishWorkflow: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const now = nextTimestamp();
      const version = req.version ?? `v${now}`;
      const snapshot: WorkflowSnapshot = {
        id: nextId("snap", record.published.length),
        workflowId: record.workflow.id,
        version,
        graph: record.draft.graph,
        createdAt: now,
        updatedAt: null,
      };
      record.published.push(snapshot);
      record.workflow = {
        ...record.workflow,
        publishedSnapshotId: snapshot.id,
        updatedAt: now,
      };
      return { snapshot };
    },
    rewriteWorkflowSkillReferences: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const published = record.published.find(
        (item) => item.id === record.workflow.publishedSnapshotId,
      );
      if (
        published === undefined ||
        published.id !== req.expectedPublishedSnapshotId ||
        withoutViewport(record.draft.graph) !== withoutViewport(published.graph)
      ) {
        return {
          status: "baseline_conflict",
          snapshot: null,
          errorCode: null,
          errorMessage: null,
        };
      }
      const graph = rewriteSkillReferences(
        record.draft.graph,
        new Map(
          req.replacements.map((item) => [
            item.oldReference,
            item.newReference,
          ]),
        ),
      );
      if (graph === null) {
        return {
          status: "no_matches",
          snapshot: null,
          errorCode: null,
          errorMessage: null,
        };
      }
      const now = nextTimestamp();
      record.draft = { ...record.draft, graph, updatedAt: now };
      const snapshot: WorkflowSnapshot = {
        id: nextId("snap", record.published.length),
        workflowId: record.workflow.id,
        version: `v${now}`,
        graph,
        createdAt: now,
        updatedAt: null,
      };
      record.published.push(snapshot);
      record.workflow = {
        ...record.workflow,
        publishedSnapshotId: snapshot.id,
        updatedAt: now,
      };
      return {
        status: "published",
        snapshot,
        errorCode: null,
        errorMessage: null,
      };
    },
    rollbackWorkflow: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const all = [...record.published, record.draft];
      const snapshot = all.find((item) => item.id === req.snapshotId);
      if (snapshot === undefined)
        throw new Error(`snapshot ${req.snapshotId} not found`);
      record.draft = {
        ...record.draft,
        graph: snapshot.graph,
        updatedAt: nextTimestamp(),
      };
      return { snapshot: record.draft };
    },
    activateWorkflow: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const snapshot = record.published.find(
        (item) => item.id === req.snapshotId,
      );
      if (snapshot === undefined)
        throw new Error(`snapshot ${req.snapshotId} not found`);
      record.workflow = {
        ...record.workflow,
        publishedSnapshotId: snapshot.id,
        updatedAt: nextTimestamp(),
      };
      record.draft = {
        ...record.draft,
        graph: snapshot.graph,
        updatedAt: nextTimestamp(),
      };
      return { snapshot: record.draft };
    },
    listVersions: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      return {
        versions: record.published.map((snapshot): WorkflowVersion => ({
          id: snapshot.id,
          version: snapshot.version,
          createdAt: snapshot.createdAt,
        })),
      };
    },
    getVersion: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const snapshot = record.published.find(
        (item) => item.version === req.version,
      );
      if (snapshot === undefined)
        throw new Error(`snapshot ${req.version} not found`);
      return { snapshot };
    },
    deleteSnapshot: async (req) => {
      const record = requireWorkflowRecord(state, req.workflowId);
      const idx = record.published.findIndex(
        (item) => item.version === req.version,
      );
      if (idx < 0) throw new Error(`snapshot ${req.version} not found`);
      const [removed] = record.published.splice(idx, 1);
      return { snapshotId: removed.id, version: req.version };
    },
    getWorkflowSnapshot: async (req) => {
      for (const record of state.workflows) {
        const all = [...record.published, record.draft];
        const snapshot = all.find((item) => item.id === req.snapshotId);
        if (snapshot !== undefined) return { snapshot };
      }
      throw new Error(`snapshot ${req.snapshotId} not found`);
    },
  } satisfies TestHandlers;
}
