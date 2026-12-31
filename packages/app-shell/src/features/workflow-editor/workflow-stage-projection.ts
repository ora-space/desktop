/** One execution scope at a time. Only eligible, currently folded members
 * appear in foldedStage. Terminals and retained container frames stay real. */
interface ScopeEdge {
  source: string;
  target: string;
}

interface Segment {
  stageId?: string;
  members: string[];
}

function groupEdges<E extends ScopeEdge>(
  owners: Map<string, Segment>,
  edges: readonly E[],
) {
  const outgoing = new Map<Segment, Map<Segment, E[]>>();
  for (const edge of edges) {
    const source = owners.get(edge.source);
    const target = owners.get(edge.target);
    if (!source || !target || edge.source === edge.target) return null;
    if (source === target) continue;
    const targets = outgoing.get(source) ?? new Map<Segment, E[]>();
    outgoing.set(source, targets);
    const originals = targets.get(target) ?? [];
    originals.push(edge);
    targets.set(target, originals);
  }
  return outgoing;
}

/** A downstream segment of a cycle can still be safely folded. Only split
 * a group when there is a nonempty path back to that same group. */
function returnsTo<E>(start: Segment, graph: Map<Segment, Map<Segment, E[]>>) {
  const pending = [...(graph.get(start)?.keys() ?? [])];
  const seen = new Set<Segment>();
  while (pending.length) {
    const node = pending.pop()!;
    if (node === start) return true;
    if (seen.has(node)) continue;
    seen.add(node);
    for (const next of graph.get(node)?.keys() ?? []) pending.push(next);
  }
  return false;
}

/** Project a validated DAG without modifying its nodes, edges or handles.
 * The caller falls back to the real canvas on inconsistent scope membership. */
export function projectStageScope<E extends ScopeEdge>(
  ids: readonly string[],
  edges: readonly E[],
  foldedStage: ReadonlyMap<string, string>,
) {
  const groups = new Map<string, Segment>();
  const owners = new Map<string, Segment>();
  for (const id of [...ids].sort()) {
    if (owners.has(id)) return null;
    const stageId = foldedStage.get(id);
    if (stageId === undefined) {
      owners.set(id, { members: [id] });
      continue;
    }
    const group: Segment = groups.get(stageId) ?? { stageId, members: [] };
    groups.set(stageId, group);
    group.members.push(id);
    owners.set(id, group);
  }

  const initial = groupEdges(owners, edges);
  if (!initial) return null;
  // Splitting every member of each cyclic group eliminates all artificial
  // cycles: any remaining cycle would already exist in the input DAG.
  for (const group of groups.values()) {
    if (group.members.length < 2 || !returnsTo(group, initial)) continue;
    for (const id of group.members) {
      owners.set(id, { stageId: group.stageId, members: [id] });
    }
  }
  const outgoing = groupEdges(owners, edges);
  if (!outgoing) return null;
  const segments = [...new Set(owners.values())];
  const links = segments.flatMap((source) =>
    Array.from(outgoing.get(source) ?? [], ([target, originals]) => ({
      source,
      target,
      originals,
    })),
  );
  return { segments, links, owners };
}

/** Recompute from independent reveal requests so ending one never cancels
 * the other or writes the authored foreach collapsed flag. */
export function temporaryStageReveals(
  stage: ReadonlySet<string>,
  location?: ReadonlySet<string>,
  manuallyFolded?: ReadonlySet<string>,
) {
  if (!stage.size) return location;
  const visible = new Set(location);
  for (const id of stage) {
    if (!manuallyFolded?.has(id)) visible.add(id);
  }
  return visible;
}
