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
  const cyclic = [...groups.values()].filter(
    (g) => g.members.length > 1 && returnsTo(g, initial),
  );
  if (cyclic.length) {
    // Levels count stage boundaries, not nodes. Parallel paths take the
    // maximum so a join can never precede one of its inputs.
    const levels = new Map(ids.map((id) => [id, 0]));
    const incoming = new Map(ids.map((id) => [id, 0]));
    const next = new Map<string, string[]>();
    for (const { source, target } of edges) {
      const targets = next.get(source) ?? [];
      targets.push(target);
      next.set(source, targets);
      incoming.set(target, incoming.get(target)! + 1);
    }
    const ready = ids.filter((id) => !incoming.get(id));
    for (const source of ready) {
      for (const target of next.get(source) ?? []) {
        const step = owners.get(source) === owners.get(target) ? 0 : 1;
        levels.set(
          target,
          Math.max(levels.get(target)!, levels.get(source)! + step),
        );
        const left = incoming.get(target)! - 1;
        incoming.set(target, left);
        if (!left) ready.push(target);
      }
    }
    if (ready.length !== ids.length) return null;
    for (const group of cyclic) {
      const parts = new Map<number, Segment>();
      for (const id of group.members) {
        const level = levels.get(id)!;
        const part: Segment = parts.get(level) ?? {
          stageId: group.stageId,
          members: [],
        };
        part.members.push(id);
        parts.set(level, part);
        owners.set(id, part);
      }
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
