import {
  computeInactiveNodes,
  type GraphWorkflowRun,
  type GraphWorkflowNodeState,
  type GraphWorkflowNodeStatus,
  type WorkflowDefinition,
} from "@ora/workflow-runtime";
import { readStages } from "../workflow-editor/workflow-stages";

type States = Record<string, GraphWorkflowNodeState>;
type Position = {
  key: string;
  owner?: string;
  kind: "root" | "item" | "round";
  index?: number;
  states: States;
  established: boolean;
  terminal?: "failed" | "cancelled";
};
type Member = {
  uncertain: boolean;
  id: string;
  title: string;
  status: GraphWorkflowNodeStatus | "skipped";
};
export type ProgressGroup = {
  position: Position;
  members: Member[];
  settled: number;
  total: number;
  success: number;
  uncertain: boolean;
  ratio: boolean;
};

function positions(run: GraphWorkflowRun, owner?: string): Position[] {
  const terminal =
    run.status === "cancelled" || run.status === "failed"
      ? run.status
      : undefined;
  if (!owner)
    return [
      {
        key: run.rootScopeId ?? run.id,
        kind: "root",
        states: run.nodeStates,
        established: true,
        terminal,
      },
    ];
  const state = run.nodeStates[owner];
  const attempt = state?.nodeRunId;
  const kind = run.definitionSnapshot.nodes.find((n) => n.id === owner)?.data
    .kind;
  const stopped =
    state?.status === "cancelled" || state?.status === "failed"
      ? state.status
      : terminal;
  if (kind === "loop" && attempt) {
    const rounds =
      run.rounds?.filter(
        (r) =>
          r.parentLoopNodeId === owner && r.parentLoopNodeRunId === attempt,
      ) ?? [];
    if (rounds.length)
      return rounds.map((r) => ({
        owner,
        key: r.id,
        kind: "round",
        index: r.roundIndex,
        states: r.nodeStates,
        established: true,
        terminal:
          r.status === "cancelled" || r.status === "failed"
            ? r.status
            : stopped,
      }));
  }
  if (kind === "iteration" && attempt) {
    const items = new Map<number, States>();
    if (state.boundItemIndex !== undefined) items.set(state.boundItemIndex, {});
    for (const node of run.definitionSnapshot.nodes) {
      if ((node.data.containerId ?? node.parentId) !== owner) continue;
      for (const row of run.roundStates?.[node.id] ?? []) {
        if (row.iteration === undefined) continue;
        const states = items.get(row.iteration) ?? Object.create(null);
        states[node.id] = row;
        items.set(row.iteration, states);
      }
    }
    if (items.size)
      return [...items]
        .sort(([a], [b]) => a - b)
        .map(([index, states]) => ({
          key: JSON.stringify([run.rootScopeId, attempt, index]),
          owner,
          kind: "item",
          index,
          states,
          established: true,
          terminal: stopped,
        }));
  }
  return [
    {
      key: owner,
      owner,
      kind: kind === "loop" ? "round" : "item",
      states: {},
      established: false,
      terminal: stopped,
    },
  ];
}

/** Absence, cancellation and an inactive canvas alone do not prove a skipped route. */
function routes(definition: WorkflowDefinition, position: Position) {
  const statuses: Record<string, GraphWorkflowNodeStatus> = Object.create(null);
  const decisions: Record<string, string> = Object.create(null);
  const pending = new Set<string>();
  for (const node of definition.nodes) {
    if ((node.data.containerId ?? node.parentId) !== position.owner) continue;
    const state = position.states[node.id];
    if (state)
      statuses[node.id] =
        state.status === "cancelled" ? "failed" : state.status;
    if (state?.selectedBranchId !== undefined)
      decisions[node.id] = state.selectedBranchId;
    if (
      (node.data.kind === "condition" &&
        (state?.status !== "succeeded" || !state.selectedBranchId)) ||
      (node.data.failureStrategy === "failBranch" &&
        state?.status !== "succeeded" &&
        state?.status !== "failed_handled")
    )
      pending.add(node.id);
  }
  const skipped = computeInactiveNodes(definition, statuses, decisions);
  const uncertain = new Set<string>();
  const outgoing = new Map<string, string[]>();
  for (const edge of definition.edges) {
    const list = outgoing.get(edge.source) ?? [];
    list.push(edge.target);
    outgoing.set(edge.source, list);
  }
  for (const source of pending) {
    if (skipped.has(source)) continue;
    for (const id of outgoing.get(source) ?? []) {
      if (!skipped.has(id) && !uncertain.has(id)) {
        uncertain.add(id);
        pending.add(id);
      }
    }
  }
  return { skipped, uncertain };
}

/** Idle is meaningful only while dispatch remains possible and the route is known. */
export function showStageStatus(
  g: ProgressGroup,
  status: Member["status"],
  uncertain = g.uncertain,
) {
  return status !== "idle" || (!g.position.terminal && !uncertain);
}

/** Count the frozen definition once per effective execution position, never per retry. */
export function stageProgress(run: GraphWorkflowRun) {
  const definition = run.definitionSnapshot;
  const { layout } = readStages(definition.stageLayout, definition.nodes);
  const result = new Map<string, ProgressGroup[]>();
  if (!layout.stages.length) return result;
  const owners = new Set(
    definition.nodes
      .filter((n) => Object.hasOwn(layout.byNode, n.id))
      .map((n) => n.data.containerId ?? n.parentId),
  );
  for (const owner of owners) {
    const nodes = definition.nodes.filter(
      (n) =>
        (n.data.containerId ?? n.parentId) === owner &&
        Object.hasOwn(layout.byNode, n.id),
    );
    for (const position of positions(run, owner)) {
      const { skipped, uncertain } = routes(definition, position);
      const groups = new Map<string, ProgressGroup>();
      for (const node of nodes) {
        const id = layout.byNode[node.id];
        let group = groups.get(id);
        if (!group) {
          group = {
            position,
            members: [],
            settled: 0,
            total: 0,
            success: 0,
            uncertain: false,
            ratio: false,
          };
          groups.set(id, group);
          const list = result.get(id) ?? [];
          list.push(group);
          result.set(id, list);
        }
        const raw = position.states[node.id]?.status ?? "idle";
        const status = skipped.has(node.id)
          ? "skipped"
          : raw === "inactive"
            ? "idle"
            : raw;
        group.members.push({
          id: node.id,
          title: node.data.title,
          status,
          uncertain:
            status === "idle" && !position.terminal && uncertain.has(node.id),
        });
        if (status !== "skipped") group.total++;
        if (status === "succeeded") group.success++;
        if (
          ["succeeded", "failed", "failed_handled", "cancelled"].includes(
            status,
          )
        )
          group.settled++;
        if (uncertain.has(node.id)) group.uncertain = true;
      }
    }
  }
  for (const list of result.values()) {
    for (const g of list) {
      g.ratio = list.length === 1 && g.position.established && g.total > 0;
      g.uncertain =
        g.uncertain &&
        !g.position.terminal &&
        g.members.every((m) => m.status === "idle" || m.status === "skipped");
    }
  }
  return result;
}
