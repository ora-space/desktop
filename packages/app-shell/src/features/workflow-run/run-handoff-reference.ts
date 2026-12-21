import type { GraphWorkflowRun } from "@ora/workflow-runtime";

/** Recursively reports whether a configuration value references `{nodeId}.handoff`. */
function referencesNodeHandoff(value: unknown, nodeId: string): boolean {
  if (typeof value === "string") {
    return value.includes(`{{#${nodeId}.handoff`);
  }
  if (Array.isArray(value)) {
    if (value.length >= 2 && value[0] === nodeId && value[1] === "handoff") {
      return true;
    }
    return value.some((entry) => referencesNodeHandoff(entry, nodeId));
  }
  if (typeof value === "object" && value !== null) {
    return Object.values(value).some((entry) =>
      referencesNodeHandoff(entry, nodeId),
    );
  }
  return false;
}

/**
 * Reports whether any transitive downstream node in the frozen graph references
 * `{nodeId}.handoff` in its prompt or selectors.
 */
export function downstreamReferencesNodeHandoff(
  run: Pick<GraphWorkflowRun, "definitionSnapshot">,
  nodeId: string,
): boolean {
  const successors = new Map<string, string[]>();
  for (const edge of run.definitionSnapshot.edges) {
    const list = successors.get(edge.source) ?? [];
    list.push(edge.target);
    successors.set(edge.source, list);
  }
  const visited = new Set<string>();
  const queue = [...(successors.get(nodeId) ?? [])];
  while (queue.length > 0) {
    const target = queue.pop()!;
    if (visited.has(target)) continue;
    visited.add(target);
    queue.push(...(successors.get(target) ?? []));
  }
  return run.definitionSnapshot.nodes.some(
    (node) => visited.has(node.id) && referencesNodeHandoff(node.data, nodeId),
  );
}
