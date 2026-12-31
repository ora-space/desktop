import { workflowContainerNodes } from "@ora/workflow-runtime";
import {
  resolveConditionCases,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { projectStageScope } from "./workflow-stage-projection";
import { readStages } from "./workflow-stages";

export type FoldMode =
  | { kind: "all" }
  | { kind: "overview"; expanded?: string; origin?: string; closed?: string };
export type StageSource = {
  id: string;
  parentId?: string;
  data: WorkflowNodeData;
  selected?: boolean;
};
export type StageLink = {
  source: string;
  target: string;
  sourceHandle?: string | null;
  targetHandle?: string | null;
  label?: unknown;
};
export type StageGraph = {
  nodes: readonly StageSource[];
  edges: readonly StageLink[];
  stageLayout?: unknown;
};

export function changesPorts(
  before: WorkflowNodeData,
  after: WorkflowNodeData,
) {
  if (
    (before.failureStrategy === "failBranch") !==
    (after.failureStrategy === "failBranch")
  )
    return true;
  if (before.kind !== "condition") return false;
  const keys = (data: WorkflowNodeData) =>
    resolveConditionCases(data).map((c) => c.id);
  return JSON.stringify(keys(before)) !== JSON.stringify(keys(after));
}

export function branchName(data: WorkflowNodeData, edge: StageLink) {
  const name = typeof edge.label === "string" ? edge.label.trim() : "";
  return name || portName(data, edge.sourceHandle);
}

export function portName(data: WorkflowNodeData, port?: string | null) {
  if (!port) return "";
  if (data.kind === "condition") {
    const index = resolveConditionCases(data).findIndex((c) => c.id === port);
    if (index >= 0) return "CASE " + (index + 1);
  }
  return port;
}

type Box = {
  id: string;
  members: string[];
  stageId?: string;
  frame: boolean;
  x: number;
  y: number;
  width: number;
  height: number;
  part?: string;
};
type Area = { boxes: Box[]; width: number; height: number };

/** Layout is disposable. Ownership is resolved before routing, including
 * container boundary links which do not belong to a sibling DAG. */
export function buildOverview(graph: StageGraph, mode: FoldMode) {
  const { layout } = readStages(graph.stageLayout, graph.nodes);
  if (!layout.stages.length) return null;
  const source = workflowContainerNodes(graph.nodes);
  const nodes = new Map(source.map((n) => [n.id, n]));
  const stageById = new Map(Object.entries(layout.byNode));
  const children = new Map<string | undefined, string[]>();
  const local = new Map<string | undefined, StageLink[]>();
  for (const n of source) {
    const list = children.get(n.parentId) ?? [];
    list.push(n.id);
    children.set(n.parentId, list);
  }
  for (const edge of graph.edges) {
    const parent = nodes.get(edge.source)?.parentId;
    if (parent !== nodes.get(edge.target)?.parentId) continue;
    const list = local.get(parent) ?? [];
    list.push(edge);
    local.set(parent, list);
  }
  const eligible = new Map<string, string>();
  const descendants = new Map<string, string[]>();
  function collect(id: string): string[] {
    const n = nodes.get(id)!;
    const members = [id, ...(children.get(id) ?? []).flatMap(collect)];
    descendants.set(id, members);
    const stage = stageById.get(id);
    const terminal =
      n.parentId === undefined &&
      (n.data.kind === "start" || n.data.kind === "output");
    if (
      !terminal &&
      stage &&
      members.every((key) => stageById.get(key) === stage)
    )
      eligible.set(id, stage);
    return members;
  }
  for (const id of children.get(undefined) ?? []) collect(id);
  if (!eligible.size || descendants.size !== graph.nodes.length) return null;

  const owners = new Map<string, Box>();
  function scope(parent?: string): Area | null {
    const ids = children.get(parent) ?? [];
    const folded = new Map<string, string>();
    for (const id of ids) {
      const stage = eligible.get(id);
      if (stage && mode.kind === "overview" && stage !== mode.expanded)
        folded.set(id, stage);
    }
    const view = projectStageScope(ids, local.get(parent) ?? [], folded);
    if (!view) return null;
    type Part = (typeof view.segments)[number];
    const next = new Map<Part, Part[]>(),
      incoming = new Map<Part, number>();
    for (const { source, target } of view.links) {
      const targets = next.get(source) ?? [];
      targets.push(target);
      next.set(source, targets);
      incoming.set(target, (incoming.get(target) ?? 0) + 1);
    }
    const fanIn = new Map(incoming);
    const boxes: Box[] = [];
    let level = view.segments.filter((s) => !incoming.has(s)),
      x = 0,
      height = 0,
      visited = 0;
    while (level.length) {
      const following: Part[] = [];
      let y = 0,
        width = 0;
      for (const part of level) {
        visited++;
        const id = part.members[0];
        const node = nodes.get(id)!;
        const membersInScope = descendants.get(id)!;
        // A retained foreach can hide mixed members without changing the
        // authored flag. A stage request and a located member are independent.
        const closed =
          mode.kind === "overview" &&
          node.data.kind === "iteration" &&
          node.data.collapsed === true &&
          !membersInScope.some(
            (key) =>
              key !== id &&
              (nodes.get(key)?.selected ||
                (mode.expanded !== undefined &&
                  stageById.get(key) === mode.expanded)),
          );
        const frame = !part.stageId && !closed && children.has(id);
        const inside = frame ? scope(id) : undefined;
        if (inside === null) return null;
        const members = part.stageId
          ? part.members.flatMap((key) => descendants.get(key)!)
          : part.members;
        const box: Box = {
          id,
          members,
          stageId: part.stageId,
          frame,
          x,
          y,
          width: inside ? inside.width + 64 : 248,
          height: inside ? inside.height + 156 : 158,
        };
        boxes.push(box);
        for (const key of closed && !part.stageId ? membersInScope : members)
          owners.set(key, box);
        if (inside)
          for (const child of inside.boxes) {
            child.x += x + 32;
            child.y += y + 132;
            boxes.push(child);
          }
        y += box.height + 48;
        width = Math.max(width, box.width);
        for (const target of next.get(part) ?? []) {
          const count = incoming.get(target)! - 1;
          incoming.set(target, count);
          if (!count) following.push(target);
        }
      }
      height = Math.max(height, y - 48);
      x += width + 110;
      // Keep the straight-through branch above shared exit nodes.
      level = following.sort(
        (a, b) => (fanIn.get(a) ?? 0) - (fanIn.get(b) ?? 0),
      );
    }
    return visited === view.segments.length
      ? { boxes, width: x - 110, height }
      : null;
  }
  const area = scope();
  if (!area) return null;
  const parts = new Map<string, Box[]>();
  for (const box of area.boxes)
    if (box.stageId) {
      const list = parts.get(box.stageId) ?? [];
      list.push(box);
      parts.set(box.stageId, list);
    }
  for (const list of parts.values())
    if (list.length > 1)
      list.forEach((box, i) => (box.part = i + 1 + "/" + list.length));
  const links = new Map<
    string,
    { source: string; target: string; originals: StageLink[] }
  >();
  for (const edge of graph.edges) {
    const source = owners.get(edge.source),
      target = owners.get(edge.target);
    if (!source || !target) return null;
    if (source === target) continue;
    const key = JSON.stringify([source.id, target.id]);
    const link = links.get(key) ?? {
      source: source.id,
      target: target.id,
      originals: [] as StageLink[],
    };
    link.originals.push(edge);
    links.set(key, link);
  }
  const exits = new Map<string, number>();
  for (const { target } of links.values())
    exits.set(target, (exits.get(target) ?? 0) + 1);
  const lanes = new Map<string, number>();
  return {
    boxes: area.boxes,
    links: [...links.values()].map((link) => {
      const from = owners.get(link.source)!,
        to = owners.get(link.target)!;
      const right = from.x + from.width;
      // A long exit routed along the centre line is hidden by the intervening cards.
      // Keep the first bend and its branch label next to the originating card.
      const blocked =
        to.x - right > 110 &&
        area.boxes.some(
          (box) =>
            box.x >= right &&
            box.x < to.x &&
            box.y <= from.y + from.height / 2 &&
            box.y + box.height >= from.y + from.height / 2,
        );
      if (!blocked) return { ...link, rail: undefined };
      const below = Math.max(
        from.y + from.height,
        ...area.boxes
          .filter(
            (box) =>
              box.x >= right && box.x < to.x && box.y < to.y + to.height / 2,
          )
          .map((box) => box.y + box.height),
      );
      const lane = lanes.get(link.target) ?? 0;
      lanes.set(link.target, lane + 1);
      const count = exits.get(link.target) ?? 1;
      return { ...link, rail: below + 12 + (28 * (lane + 1)) / (count + 1) };
    }),
    owners,
    nodes,
    layout,
    stageById,
  };
}
