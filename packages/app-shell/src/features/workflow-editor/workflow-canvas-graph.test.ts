import { describe, expect, it } from "vitest";
import type { Edge, Node } from "@xyflow/react";
import {
  createMockWorkflowLoopGroup,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import {
  nextNodeSequence,
  occupiedNodeIds,
  canvasEdgeInsertPosition,
  insertOnCanvasEdge,
} from "./workflow-canvas-graph";

import { insertIterationMember } from "./workflow-iteration-graph";
import { materializeCopy } from "./workflow-flow/duplicate-selection";
import { copyStages, readStages, stageAssignmentKeys } from "./workflow-stages";

function node(
  id: string,
  kind: WorkflowNodeData["kind"],
  position = { x: 0, y: 0 },
): Node<WorkflowNodeData, "workflow"> {
  return {
    id,
    type: "workflow",
    position,
    data: { kind, title: id, description: "" },
  };
}

describe("stage-safe node IDs", () => {
  const stageLayout = {
    stages: [{ id: "s", name: "Review", color: "blue" }],
    byNode: { "agent-3": "s" },
  };
  const graph = {
    nodes: [node("agent-1", "agent"), node("agent-2", "agent")],
    edges: [],
    stageLayout,
  };
  it("skips foreign assignments when adding a node without losing the warning", () => {
    const sequence = nextNodeSequence("agent", graph);
    expect(sequence).toBe(4);
    const added = node("agent-" + sequence, "agent");
    const result = readStages(stageLayout, [...graph.nodes, added]);
    expect(result.layout.byNode).toEqual({});
    expect(result.warnings).toEqual(["stageLayout.byNode.agent-3"]);
  });
  it("reserves the same assignment on an edge and at an iteration entry", () => {
    const target = {
      ...graph,
      nodes: [...graph.nodes, node("iter", "iteration")],
      edges: [{ id: "e", source: "agent-1", target: "agent-2" }],
    };
    const added = node("agent-" + nextNodeSequence("agent", target), "agent");
    const split = insertOnCanvasEdge(target, "e", [added], added.id);
    const nested = insertIterationMember(
      target,
      { type: "entry", iterationId: "iter" },
      added,
    );
    expect(split.edges[0]?.target).toBe("agent-4");
    expect(nested.nodes.find((n) => n.id === "agent-4")?.parentId).toBe("iter");
    for (const result of [split, nested]) {
      expect(result.stageLayout).toEqual(stageLayout);
      expect(readStages(result.stageLayout, result.nodes).warnings).toEqual([
        "stageLayout.byNode.agent-3",
      ]);
    }
  });
  it.each([true, false])(
    "avoids dangling keys when pasting an ungrouped agent (same workflow: %s)",
    (same) => {
      const copied = materializeCopy(
        { nodes: [graph.nodes[0]!], edges: [] },
        occupiedNodeIds(graph),
        { x: 10, y: 10 },
        true,
        same ? undefined : { targetStartId: undefined },
      );
      expect(copied.nodes.map((n) => n.id)).toEqual(["agent-4"]);
      const raw = same
        ? copyStages(stageLayout, stageLayout, graph.nodes, copied.idMap)
        : stageLayout;
      expect(raw).toEqual(stageLayout);
      const result = readStages(raw, [...graph.nodes, ...copied.nodes]);
      expect(result.layout.byNode).toEqual({});
      expect(result.warnings).toEqual(["stageLayout.byNode.agent-3"]);
    },
  );
  it("reserves parent and generated child IDs before constructing a container", () => {
    const target = {
      ...graph,
      stageLayout: {
        ...stageLayout,
        byNode: {
          "loop-1": "s",
          "loop-2-start": "s",
          "loop-3-agent": "s",
          "iteration-1": "s",
        },
      },
    };
    const sequence = nextNodeSequence("loop", target);
    const group = createMockWorkflowLoopGroup({
      sequence,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });
    expect(group.nodes.map((n) => n.id)).toEqual([
      "loop-4",
      "loop-4-start",
      "loop-4-agent",
    ]);
    expect(nextNodeSequence("iteration", target)).toBe(2);
  });
  it("ignores malformed assignment containers", () => {
    for (const raw of [null, undefined, {}, { byNode: [] }, { byNode: "bad" }])
      expect(stageAssignmentKeys(raw)).toEqual([]);
  });
});

describe("insertOnCanvasEdge", () => {
  it("splits a linear edge through the inserted node at the midpoint", () => {
    const graph = {
      nodes: [
        node("start", "start", { x: 0, y: 80 }),
        node("output", "output", { x: 400, y: 80 }),
      ],
      edges: [
        { id: "e1", source: "start", target: "output", type: "workflow" },
      ] satisfies Edge[],
    };
    const inserted = insertOnCanvasEdge(
      graph,
      "e1",
      [node("agent-1", "agent")],
      "agent-1",
    );

    expect(canvasEdgeInsertPosition(graph, "e1")).toEqual({ x: 200, y: 80 });
    expect(
      inserted.nodes.find((candidate) => candidate.id === "agent-1"),
    ).toMatchObject({
      position: { x: 200, y: 80 },
      selected: true,
    });
    expect(inserted.edges).toEqual([
      { id: "e1", source: "start", target: "agent-1", type: "workflow" },
      {
        id: "edge-1",
        source: "agent-1",
        target: "output",
        type: "workflow",
      },
    ]);
  });

  it("keeps Condition sourceHandle on the incoming half", () => {
    const original: Edge = {
      id: "branch",
      source: "condition",
      sourceHandle: "case-1",
      target: "output",
      targetHandle: "input",
      type: "workflow",
      label: "IF",
    };
    const inserted = insertOnCanvasEdge(
      {
        nodes: [
          node("condition", "condition", { x: 0, y: 0 }),
          node("output", "output", { x: 500, y: 0 }),
        ],
        edges: [original],
      },
      "branch",
      [node("agent-2", "agent")],
      "agent-2",
    );

    expect(inserted.edges).toEqual([
      {
        id: "branch",
        source: "condition",
        sourceHandle: "case-1",
        target: "agent-2",
        type: "workflow",
        label: "IF",
      },
      {
        id: "edge-1",
        source: "agent-2",
        target: "output",
        targetHandle: "input",
        type: "workflow",
      },
    ]);
  });

  it("leaves the graph unchanged when the edge is missing", () => {
    const graph = {
      nodes: [node("start", "start")],
      edges: [] as Edge[],
    };
    expect(
      insertOnCanvasEdge(
        graph,
        "missing",
        [node("agent-1", "agent")],
        "agent-1",
      ),
    ).toBe(graph);
  });

  it("rewires a Loop group through the container node and keeps inner edges", () => {
    const group = createMockWorkflowLoopGroup({
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });
    const loop = group.nodes[0]!;
    const inserted = insertOnCanvasEdge(
      {
        nodes: [
          node("start", "start", { x: 0, y: 40 }),
          node("output", "output", { x: 800, y: 40 }),
        ],
        edges: [
          { id: "e1", source: "start", target: "output", type: "workflow" },
        ],
      },
      "e1",
      group.nodes,
      loop.id,
      group.edges,
    );

    expect(inserted.nodes.map((candidate) => candidate.id)).toEqual([
      "start",
      "output",
      loop.id,
      `${loop.id}-start`,
      `${loop.id}-agent`,
    ]);
    expect(
      inserted.edges.some(
        (edge) => edge.source === "start" && edge.target === loop.id,
      ),
    ).toBe(true);
    expect(
      inserted.edges.some(
        (edge) => edge.source === loop.id && edge.target === "output",
      ),
    ).toBe(true);
    expect(inserted.edges).toEqual(expect.arrayContaining(group.edges));
  });
});
