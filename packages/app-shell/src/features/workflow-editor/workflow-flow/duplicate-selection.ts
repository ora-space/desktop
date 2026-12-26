import type { Edge, Node } from "@xyflow/react";
import {
  DEFAULT_WORKFLOW_GLOBAL_VARIABLES,
  normalizeWorkflowGlobalVariables,
  type WorkflowConditionComparison,
  type WorkflowGlobalVariable,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { WORKFLOW_SNAP_GRID } from "./layout";

export const WORKFLOW_DUPLICATE_STEP = WORKFLOW_SNAP_GRID[0];

const BUILTIN_GLOBAL_VARIABLE_NAMES = new Set(
  DEFAULT_WORKFLOW_GLOBAL_VARIABLES.map((variable) => variable.name),
);

export type WorkflowCopyNode = Node<WorkflowNodeData, "workflow">;

/** Nodes and the edges that connect two of them, detached from the live graph. */
export interface WorkflowSelectionCopy {
  nodes: WorkflowCopyNode[];
  edges: Edge[];
  /** Source workflow entry, which may be outside the selection. */
  rootStartId?: string;
  /** Qualified global variable names declared in the source workflow. */
  globalVariableNames?: string[];
}

export function isCuttableWorkflowNode(node: WorkflowCopyNode): boolean {
  return node.deletable !== false && node.data.kind !== "start";
}

export function workflowRootStartId(
  nodes: readonly WorkflowCopyNode[],
): string | undefined {
  return nodes.find(
    (node) =>
      node.data.kind === "start" &&
      node.parentId === undefined &&
      node.data.containerId === undefined,
  )?.id;
}

/** True when the key event should stay with a text control instead of the graph. */
export function isTextEntryTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.closest("input, textarea, select, [role='textbox']") !== null) {
    return true;
  }
  let current: HTMLElement | null = target;
  while (current !== null) {
    const value = current.getAttribute("contenteditable");
    if (
      current.isContentEditable === true ||
      (value !== null && value.toLowerCase() !== "false")
    ) {
      return true;
    }
    current = current.parentElement;
  }
  return false;
}

/**
 * Copies the selected nodes. A selected frame also includes its subgraph.
 * An edge is included only when both ends are in that set.
 */
export function captureSelection(
  nodes: readonly WorkflowCopyNode[],
  edges: readonly Edge[],
  selected = nodes.filter((node) => node.selected).map((node) => node.id),
  globalVariables: readonly WorkflowGlobalVariable[] = [],
): WorkflowSelectionCopy {
  const included = expandSelection(nodes, selected);
  const copiedNodes = nodes.filter((node) => included.has(node.id));
  const copiedEdges = edges.filter(
    (edge) => included.has(edge.source) && included.has(edge.target),
  );
  const globalVariableNames = normalizeWorkflowGlobalVariables(globalVariables)
    .map((variable) => variable.name.trim())
    .filter((name) => name !== "");
  return {
    nodes: copiedNodes.map((node) => cloneNode(node, false)),
    edges: copiedEdges.map((edge) => cloneEdge(edge)),
    rootStartId: workflowRootStartId(nodes),
    globalVariableNames,
  };
}

/** A standalone region member can only be pasted back into its original region. */
export function selectionFitsWorkflow(
  copy: WorkflowSelectionCopy,
  nodes: readonly WorkflowCopyNode[],
  sameWorkflow: boolean,
): boolean {
  const eligible = copyableNodes(
    copy.nodes,
    workflowRootStartId(nodes) !== undefined,
  );
  const copied = new Set(eligible.map((node) => node.id));
  const regions = new Set(
    sameWorkflow
      ? nodes
          .filter(
            (node) =>
              node.data.kind === "loop" || node.data.kind === "iteration",
          )
          .map((node) => node.id)
      : [],
  );
  return (
    eligible.length > 0 &&
    eligible.every((node) =>
      [node.parentId, node.data.containerId].every(
        (id) => id === undefined || copied.has(id) || regions.has(id),
      ),
    )
  );
}

/** Step past any existing card at the same anchor without changing the copied layout. */
export function selectionPasteOffset(
  copy: WorkflowSelectionCopy,
  nodes: readonly Node[],
): { x: number; y: number } {
  const copied = new Set(copy.nodes.map((node) => node.id));
  const roots = copy.nodes.filter((node) => !copied.has(node.parentId ?? ""));
  const occupied = new Set(
    nodes.map(({ parentId, position }) =>
      JSON.stringify([parentId, position.x, position.y]),
    ),
  );
  let step = WORKFLOW_DUPLICATE_STEP;
  // Imported coordinates can be too large for a grid step to change their
  // floating-point representation. Limit attempts to the number of pairs.
  for (
    let attempts = 0;
    attempts < occupied.size * roots.length;
    attempts += 1
  ) {
    if (
      !roots.some(({ parentId, position }) =>
        occupied.has(
          JSON.stringify([parentId, position.x + step, position.y + step]),
        ),
      )
    ) {
      break;
    }
    step += WORKFLOW_DUPLICATE_STEP;
  }
  return { x: step, y: step };
}

/** Builds new ids and shifts nodes that are not positioned inside a copied parent. */
export function materializeCopy(
  copy: WorkflowSelectionCopy,
  occupiedIds: Iterable<string>,
  offset: { x: number; y: number },
  omitStart: boolean,
  crossWorkflow?: { targetStartId: string | undefined },
): Pick<WorkflowSelectionCopy, "nodes" | "edges"> & {
  idMap: Map<string, string>;
} {
  const copiedById = new Map(copy.nodes.map((node) => [node.id, node]));
  const nodes = copyableNodes(copy.nodes, omitStart);
  if (nodes.length === 0) {
    return { nodes: [], edges: [], idMap: new Map() };
  }
  const kept = new Set(nodes.map((node) => node.id));
  const taken = new Set(occupiedIds);
  // Keep cut IDs reserved even though the originals are already gone.
  for (const { id } of [...copy.nodes, ...copy.edges]) {
    taken.add(id);
  }
  const ordered = [...nodes].sort(
    (left, right) => depth(left, copiedById) - depth(right, copiedById),
  );
  const idMap = new Map<string, string>();
  for (const node of ordered) {
    const id = nextId(node, idMap, taken);
    idMap.set(node.id, id);
    taken.add(id);
  }
  const sourceGlobalNames = new Set(
    (copy.globalVariableNames ?? [])
      .map((name) => name.trim())
      .filter((name) => name !== ""),
  );
  const createdNodes = ordered.map((node) => {
    const parentId = node.parentId;
    const parentCopied = parentId !== undefined && idMap.has(parentId);
    const clone = cloneNode(node, true);
    clone.id = idMap.get(node.id)!;
    clone.parentId = parentCopied ? idMap.get(parentId) : parentId;
    clone.position = parentCopied
      ? { ...node.position }
      : { x: node.position.x + offset.x, y: node.position.y + offset.y };
    remapNodeReferences(clone.data, idMap, resolveProducer);
    return clone;
  });
  const createdEdges = copy.edges
    .filter((edge) => kept.has(edge.source) && kept.has(edge.target))
    .map((edge) => {
      const clone = cloneEdge(edge);
      clone.id = allocateId("edge", taken);
      taken.add(clone.id);
      clone.source = idMap.get(edge.source)!;
      clone.target = idMap.get(edge.target)!;
      return clone;
    });
  return { nodes: createdNodes, edges: createdEdges, idMap };

  function resolveProducer(id: string, path: readonly string[]): string {
    if (id === "") return id;
    const [root] = path;
    const qualified = root === undefined ? id : `${id}.${root}`;
    // Match the variable pool's root key before resolving copied nodes or Start,
    // so a custom global sharing the source Start ID (e.g. `start.topic`) is
    // never remapped onto the target Start while a deeper global name does not
    // shadow an unrelated Start input with the same root key.
    if (BUILTIN_GLOBAL_VARIABLE_NAMES.has(qualified)) {
      return id;
    }
    if (sourceGlobalNames.has(qualified)) {
      return crossWorkflow === undefined ? id : "";
    }
    const mapped = idMap.get(id);
    if (mapped !== undefined) return mapped;
    if (crossWorkflow === undefined) return id;
    if (id === copy.rootStartId) return crossWorkflow.targetStartId ?? "";
    return "";
  }
}

function copyableNodes(
  nodes: readonly WorkflowCopyNode[],
  omitRootStart: boolean,
): WorkflowCopyNode[] {
  const copied = new Set(nodes.map((node) => node.id));
  return nodes.filter((node) => {
    if (node.data.kind !== "start") {
      return true;
    }
    const parent = node.parentId ?? node.data.containerId;
    return parent === undefined ? !omitRootStart : copied.has(parent);
  });
}

function expandSelection(
  nodes: readonly WorkflowCopyNode[],
  roots: readonly string[],
): Set<string> {
  const childrenByParent = new Map<string, string[]>();
  for (const node of nodes) {
    for (const parent of [node.parentId, node.data.containerId]) {
      if (parent === undefined) {
        continue;
      }
      const children = childrenByParent.get(parent);
      if (children === undefined) {
        childrenByParent.set(parent, [node.id]);
      } else {
        children.push(node.id);
      }
    }
  }
  const included = new Set(roots);
  const pending = [...roots];
  while (pending.length > 0) {
    const id = pending.pop()!;
    for (const child of childrenByParent.get(id) ?? []) {
      if (included.has(child)) {
        continue;
      }
      included.add(child);
      pending.push(child);
    }
  }
  return included;
}

function depth(
  node: WorkflowCopyNode,
  byId: ReadonlyMap<string, WorkflowCopyNode>,
): number {
  let level = 0;
  let current = node;
  const seen = new Set<string>();
  while (!seen.has(current.id)) {
    seen.add(current.id);
    const parentId = current.parentId ?? current.data.containerId;
    if (parentId === undefined) {
      break;
    }
    const parent = byId.get(parentId);
    if (parent === undefined) {
      break;
    }
    current = parent;
    level += 1;
  }
  return level;
}

function nextId(
  node: WorkflowCopyNode,
  idMap: ReadonlyMap<string, string>,
  taken: Set<string>,
): string {
  const parentId = node.parentId ?? node.data.containerId;
  if (parentId !== undefined && node.id.startsWith(`${parentId}-`)) {
    const mappedParent = idMap.get(parentId);
    if (mappedParent !== undefined) {
      const candidate = `${mappedParent}${node.id.slice(parentId.length)}`;
      if (!taken.has(candidate)) {
        return candidate;
      }
    }
  }
  return allocateId(node.data.kind, taken);
}

function allocateId(prefix: string, taken: Set<string>): string {
  let sequence = 1;
  while (taken.has(`${prefix}-${sequence}`)) {
    sequence += 1;
  }
  return `${prefix}-${sequence}`;
}

function cloneNode(
  node: WorkflowCopyNode,
  selected: boolean,
): WorkflowCopyNode {
  const clone = structuredClone(node);
  delete clone.selected;
  delete clone.dragging;
  delete clone.measured;
  return { ...clone, selected };
}

function cloneEdge(edge: Edge): Edge {
  const clone = structuredClone(edge);
  delete clone.selected;
  return clone;
}

/** Rewrite graph references in the detached config, preserving authored literals. */
function remapNodeReferences(
  data: WorkflowNodeData,
  idMap: ReadonlyMap<string, string>,
  resolveProducer: (id: string, path: readonly string[]) => string,
): void {
  function remapSelector(selector: string[]): string[] {
    if (!Array.isArray(selector)) return selector;
    const [id, ...path] = selector;
    if (id === undefined) return selector;
    const mapped = resolveProducer(id, path);
    if (mapped === id) return selector;
    return mapped === "" ? [] : [mapped, ...path];
  }

  function remapTemplate(value: string): string {
    return value.replace(
      // Consume an unterminated tail once instead of retrying at each opener.
      /\{\{#(?:(.*?)#\}\}|.*$)/gs,
      (token: string, selector: string | undefined) => {
        if (selector === undefined) {
          return token;
        }
        // Match the runtime delimiter and split only the producer from the path.
        const separator = selector.indexOf(".");
        if (separator <= 0) {
          return token;
        }
        const id = selector.slice(0, separator);
        const path = selector.slice(separator + 1);
        const mapped = resolveProducer(id, path.split("."));
        // An empty producer keeps the token visible and fails existing validation.
        return `{{#${mapped}.${path}#}}`;
      },
    );
  }

  function remapComparison(
    condition: WorkflowConditionComparison,
  ): WorkflowConditionComparison {
    return {
      ...condition,
      variableSelector: remapSelector(condition.variableSelector),
      ...(typeof condition.value === "string"
        ? { value: remapTemplate(condition.value) }
        : {}),
    };
  }

  if (data.containerId !== undefined) {
    data.containerId = idMap.get(data.containerId) ?? data.containerId;
  }
  const agent = data.agentConfig;
  if (typeof agent?.prompt === "string") {
    agent.prompt = remapTemplate(agent.prompt);
  }
  const script = data.scriptConfig;
  if (script?.inputs != null) {
    for (const input of script.inputs) {
      input.variableSelector = remapSelector(input.variableSelector);
    }
  }
  for (const key of ["cases", "conditionCases"] as const) {
    const cases = data[key];
    if (cases != null) {
      data[key] = cases.map((branch) => ({
        ...branch,
        conditions: branch.conditions.map(remapComparison),
      }));
    }
  }
  for (const branch of data.conditionBranches ?? []) {
    for (const condition of branch.conditions) {
      const parts = condition.variable.split(".");
      const index = parts.findIndex((part) => part.trim() !== "");
      const root = parts[index];
      if (root !== undefined) {
        const id = root.trim();
        const path = parts
          .slice(index + 1)
          .map((part) => part.trim())
          .filter((part) => part !== "");
        const mapped = resolveProducer(id, path);
        parts[index] = root.replace(id, () => mapped);
        condition.variable = mapped === "" ? "" : parts.join(".");
      }
      if (typeof condition.value === "string") {
        condition.value = remapTemplate(condition.value);
      }
    }
  }
  const aggregator = data.aggregatorConfig;
  if (aggregator?.variables != null) {
    aggregator.variables = aggregator.variables.map(remapSelector);
  }
  for (const output of data.outputs ?? []) {
    output.variableSelector = remapSelector(output.variableSelector);
  }
  const iteration = data.iterationConfig;
  if (iteration != null) {
    iteration.iteratorSelector = remapSelector(iteration.iteratorSelector);
    iteration.collectSelector = remapSelector(iteration.collectSelector);
  }
  const loop = data.loopConfig;
  if (loop != null) {
    for (const variable of loop.variables ?? []) {
      if (variable.initial?.kind === "variable") {
        variable.initial.selector = remapSelector(variable.initial.selector);
      }
      variable.feedback = remapSelector(variable.feedback);
    }
    if (loop.until?.conditions != null) {
      loop.until.conditions = loop.until.conditions.map(remapComparison);
    }
    for (const output of loop.outputs ?? []) {
      output.variableSelector = remapSelector(output.variableSelector);
    }
  }
}
