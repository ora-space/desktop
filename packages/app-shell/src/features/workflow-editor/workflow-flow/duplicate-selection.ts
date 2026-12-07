import type { Edge, Node } from "@xyflow/react";
import type {
  WorkflowConditionComparison,
  WorkflowNodeData,
} from "@ora/workflow-mock";
import { WORKFLOW_SNAP_GRID } from "./layout";

export const WORKFLOW_DUPLICATE_STEP = WORKFLOW_SNAP_GRID[0];

export type WorkflowCopyNode = Node<WorkflowNodeData, "workflow">;

/** Nodes and the edges that connect two of them, detached from the live graph. */
export interface WorkflowSelectionCopy {
  nodes: WorkflowCopyNode[];
  edges: Edge[];
}

export function isCuttableWorkflowNode(node: WorkflowCopyNode): boolean {
  return node.deletable !== false && node.data.kind !== "start";
}

export function hasWorkflowRootStart(
  nodes: readonly WorkflowCopyNode[],
): boolean {
  return nodes.some(
    (node) =>
      node.data.kind === "start" &&
      node.parentId === undefined &&
      node.data.containerId === undefined,
  );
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
): WorkflowSelectionCopy {
  const included = expandSelection(nodes, selected);
  const copiedNodes = nodes.filter((node) => included.has(node.id));
  const copiedEdges = edges.filter(
    (edge) => included.has(edge.source) && included.has(edge.target),
  );
  return {
    nodes: copiedNodes.map((node) => cloneNode(node, false)),
    edges: copiedEdges.map((edge) => cloneEdge(edge)),
  };
}

/** A standalone region member can only be pasted back into its original region. */
export function selectionFitsWorkflow(
  copy: WorkflowSelectionCopy,
  nodes: readonly WorkflowCopyNode[],
  sameWorkflow: boolean,
): boolean {
  const eligible = copyableNodes(copy.nodes, hasWorkflowRootStart(nodes));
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
): WorkflowSelectionCopy {
  const copiedById = new Map(copy.nodes.map((node) => [node.id, node]));
  const nodes = copyableNodes(copy.nodes, omitStart);
  if (nodes.length === 0) {
    return { nodes: [], edges: [] };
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
  const createdNodes = ordered.map((node) => {
    const parentId = node.parentId;
    const parentCopied = parentId !== undefined && idMap.has(parentId);
    const clone = cloneNode(node, true);
    clone.id = idMap.get(node.id)!;
    clone.parentId = parentCopied ? idMap.get(parentId) : parentId;
    clone.position = parentCopied
      ? { ...node.position }
      : { x: node.position.x + offset.x, y: node.position.y + offset.y };
    remapNodeReferences(clone.data, idMap);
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
  return { nodes: createdNodes, edges: createdEdges };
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
): void {
  function remapSelector(selector: string[]): void {
    if (!Array.isArray(selector)) {
      return;
    }
    const oldId = selector[0];
    const newId = oldId === undefined ? undefined : idMap.get(oldId);
    if (newId !== undefined) {
      selector[0] = newId;
    }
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
        const mapped = idMap.get(selector.slice(0, separator));
        return mapped === undefined
          ? token
          : `{{#${mapped}${selector.slice(separator)}#}}`;
      },
    );
  }

  function remapComparison(condition: WorkflowConditionComparison): void {
    remapSelector(condition.variableSelector);
    if (typeof condition.value === "string") {
      condition.value = remapTemplate(condition.value);
    }
  }

  if (data.containerId !== undefined) {
    data.containerId = idMap.get(data.containerId) ?? data.containerId;
  }
  const agent = data.agentConfig;
  if (typeof agent?.prompt === "string") {
    agent.prompt = remapTemplate(agent.prompt);
  }
  for (const cases of [data.cases, data.conditionCases]) {
    for (const branch of cases ?? []) {
      branch.conditions.forEach(remapComparison);
    }
  }
  for (const branch of data.conditionBranches ?? []) {
    for (const condition of branch.conditions) {
      const parts = condition.variable.split(".");
      const index = parts.findIndex((part) => part.trim() !== "");
      const root = parts[index];
      if (root !== undefined) {
        const id = root.trim();
        const mapped = idMap.get(id);
        if (mapped !== undefined) {
          parts[index] = root.replace(id, () => mapped);
          condition.variable = parts.join(".");
        }
      }
      if (typeof condition.value === "string") {
        condition.value = remapTemplate(condition.value);
      }
    }
  }
  data.aggregatorConfig?.variables?.forEach(remapSelector);
  data.outputs?.forEach((output) => remapSelector(output.variableSelector));
  const iteration = data.iterationConfig;
  if (iteration != null) {
    remapSelector(iteration.iteratorSelector);
    remapSelector(iteration.collectSelector);
  }
  const loop = data.loopConfig;
  if (loop != null) {
    for (const variable of loop.variables ?? []) {
      if (variable.initial?.kind === "variable") {
        remapSelector(variable.initial.selector);
      }
      remapSelector(variable.feedback);
    }
    loop.until?.conditions?.forEach(remapComparison);
    loop.outputs?.forEach((output) => remapSelector(output.variableSelector));
  }
}
