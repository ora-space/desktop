import { describe, it, expect } from "vitest";
import type {
  GraphWorkflowRun,
  WorkflowDefinitionNode,
} from "@ora/workflow-runtime";
import { stageProgress } from "./stage-progress";
function node(
  id: string,
  kind: WorkflowDefinitionNode["data"]["kind"] = "agent",
  parentId?: string,
): WorkflowDefinitionNode {
  return {
    id,
    parentId,
    type: "workflow",
    position: { x: 0, y: 0 },
    data: { kind, title: id, description: "" },
  };
}
function fixture(): GraphWorkflowRun {
  return {
    id: "run",
    definitionId: "d",
    projectId: "p",
    createdAt: "",
    updatedAt: "",
    name: "test",
    status: "running",
    openHitls: [],
    definitionSnapshot: {
      id: "d",
      name: "test",
      description: "",
      updatedAt: "",
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        node("route", "condition"),
        node("a"),
        node("b"),
        node("join"),
        node("c"),
        node("d"),
      ],
      edges: [
        { id: "1", source: "route", sourceHandle: "yes", target: "a" },
        { id: "2", source: "route", sourceHandle: "no", target: "b" },
        { id: "3", source: "a", target: "join" },
        { id: "4", source: "b", target: "join" },
      ],
      stageLayout: {
        stages: [{ id: "s", name: "Build", color: "blue" }],
        byNode: { a: "s", b: "s", join: "s", c: "s", d: "s" },
      },
    },
    nodeStates: {},
  };
}
describe("stage progress", () => {
  it("counts settled, success, retry and skipped separately without excluding a reachable join", () => {
    const run = fixture();
    run.nodeStates = {
      route: { status: "succeeded", selectedBranchId: "yes" },
      a: { status: "succeeded" },
      c: { status: "cancelled" },
      d: { status: "retry_waiting" },
      join: { status: "succeeded" },
    };
    const g = stageProgress(run).get("s")![0];
    expect(g).toMatchObject({ total: 4, success: 2, settled: 3, ratio: true });
    expect(g.members.map((m) => m.status)).toEqual([
      "succeeded",
      "skipped",
      "succeeded",
      "cancelled",
      "retry_waiting",
    ]);
    run.nodeStates.d = { status: "running" };
    expect(stageProgress(run).get("s")![0]).toMatchObject({
      total: 4,
      settled: 3,
    });
    delete run.nodeStates.join;
    expect(stageProgress(run).get("s")![0].total).toBe(4);
  });
  it("does not infer skips from inactive nodes or early cancellation", () => {
    const run = fixture();
    run.nodeStates.a = { status: "inactive" };
    expect(stageProgress(run).get("s")![0]).toMatchObject({
      total: 5,
      uncertain: true,
    });
    run.status = "cancelled";
    run.nodeStates.route = { status: "cancelled" };
    expect(stageProgress(run).get("s")![0]).toMatchObject({
      total: 5,
      settled: 0,
      uncertain: false,
      position: { terminal: "cancelled" },
    });
  });
  it("separates foreach items and root counts without a combined ratio", () => {
    const run = fixture();
    run.definitionSnapshot.nodes = [
      node("a", "iteration"),
      node("b", "agent", "a"),
    ];
    run.definitionSnapshot.edges = [];
    run.nodeStates.a = { nodeRunId: "attempt", status: "running" };
    run.roundStates = {
      b: [
        { status: "cancelled", iteration: 1 },
        { status: "task_blocked", iteration: 2 },
      ],
    };
    const groups = stageProgress(run).get("s")!;
    expect(groups.map((g) => g.members[0].status)).toEqual([
      "running",
      "cancelled",
      "task_blocked",
    ]);
    expect(groups.every((g) => !g.ratio)).toBe(true);
  });
  it("only uses rounds of the effective loop attempt", () => {
    const run = fixture();
    run.definitionSnapshot.nodes = [
      node("loop", "loop"),
      node("a", "agent", "loop"),
    ];
    run.definitionSnapshot.edges = [];
    run.nodeStates.loop = { nodeRunId: "current", status: "running" };
    expect(stageProgress(run).get("s")![0].ratio).toBe(false);
    run.rounds = ["old", "current"].map((id) => ({
      id,
      parentLoopNodeId: "loop",
      parentLoopNodeRunId: id,
      roundIndex: 1,
      status: "running",
      createdAt: "",
      updatedAt: "",
      nodeStates: { a: { status: id === "old" ? "failed" : "awaiting_input" } },
    }));
    expect(stageProgress(run).get("s")).toMatchObject([
      {
        position: { key: "current" },
        members: [{ status: "awaiting_input" }],
        ratio: true,
      },
    ]);
  });
});
