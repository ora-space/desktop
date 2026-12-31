import { describe, it, expect } from "vitest";
import {
  branchName,
  buildOverview,
  changesPorts,
  portName,
  type StageSource,
} from "./stage-overview-layout";
import { renderHook, act } from "@testing-library/react";
import { useStageFold } from "./use-stage-fold";

const source = (
  id: string,
  kind: StageSource["data"]["kind"] = "agent",
  containerId?: string,
): StageSource => ({
  id,
  data: { kind, title: id, description: "", containerId },
});
const stages = [
  { id: "a", name: "A", color: "red" },
  { id: "b", name: "B", color: "blue" },
];
const nodes = [
  source("start", "start"),
  source("outer", "iteration"),
  source("loop", "loop", "outer"),
  source("task", "agent", "loop"),
  source("end", "output"),
];
const graph = {
  nodes,
  edges: [
    { source: "start", target: "outer" },
    { source: "outer", target: "loop" },
    { source: "loop", target: "task" },
    { source: "outer", target: "end" },
  ],
};
const mode = { kind: "overview" } as const;
describe("stage overview boundaries", () => {
  it("prefers authored labels and falls back to the port for blank labels", () => {
    const data = source("route", "condition").data;
    const edge = { source: "route", target: "end", sourceHandle: "else" };
    expect(branchName(data, { ...edge, label: " 仅文档 " })).toBe("仅文档");
    expect(branchName(data, { ...edge, label: "  " })).toBe("else");
  });
  it("restores a mixed foreach only after both location and stage requests end", () => {
    const owner = source("outer", "iteration");
    owner.data.collapsed = true;
    const member = source("child", "agent", "outer");
    const extra = source("plain", "agent", "outer");
    const mixed = {
      nodes: [owner, member, extra],
      edges: [{ source: "outer", target: "child" }],
      stageLayout: { stages, byNode: { outer: "b", child: "a" } },
    };
    const expanded = { ...mode, expanded: "a" };
    expect(buildOverview(mixed, mode)!.boxes.map((b) => b.id)).toEqual([
      "outer",
    ]);
    expect(buildOverview(mixed, expanded)!.owners.get("child")!.id).toBe(
      "child",
    );
    extra.selected = true;
    expect(buildOverview(mixed, mode)!.owners.get("plain")!.id).toBe("plain");
    expect(buildOverview(mixed, expanded)!.boxes).toHaveLength(3);
    extra.selected = false;
    expect(buildOverview(mixed, expanded)!.boxes).toHaveLength(3);
    expect(buildOverview(mixed, mode)!.boxes).toHaveLength(1);
    expect(owner.data.collapsed).toBe(true);
  });
  it("routes shared early exits around intervening cards with separate lanes", () => {
    const ids = ["first", "second", "third", "fourth", "exit", "done"];
    const nodes = ids.map((id, i) =>
      source(id, i < 4 ? "condition" : "output"),
    );
    const edges = ids.slice(0, 4).flatMap((id, i) => [
      {
        source: id,
        target: i === 3 ? "done" : ids[i + 1],
        sourceHandle: "yes",
      },
      { source: id, target: "exit", sourceHandle: "else" },
    ]);
    const view = buildOverview(
      {
        nodes,
        edges,
        stageLayout: { stages, byNode: { first: "a", second: "b" } },
      },
      mode,
    )!;
    const routes = view.links.filter(
      (l) => l.target === "exit" && l.source !== "fourth",
    );
    const middle = view.owners.get("third")!;
    expect(routes).toHaveLength(3);
    expect(new Set(routes.map((l) => l.rail)).size).toBe(3);
    for (const route of routes) {
      expect(route.rail).toBeGreaterThan(middle.y + middle.height);
      expect(route.rail).toBeLessThan(view.owners.get("exit")!.y);
    }
    expect(view.owners.get("done")!.y).toBe(0);
  });
  it("keeps root terminals and omits unusable fold modes", () => {
    for (const stageLayout of [
      undefined,
      { stages, byNode: {} },
      { stages, byNode: { start: "a", end: "a" } },
      { stages: [...stages, ...stages], byNode: { outer: "a" } },
    ]) {
      expect(buildOverview({ ...graph, stageLayout }, mode)).toBeNull();
    }
  });
  it("collapses a whole homogeneous subtree once without moving real nodes", () => {
    const stageLayout = {
      stages,
      byNode: { start: "a", outer: "a", loop: "a", task: "a", end: "a" },
    };
    const before = structuredClone(graph);
    const view = buildOverview({ ...graph, stageLayout }, mode)!;
    expect(view.boxes.map((b) => b.members)).toEqual([
      ["start"],
      ["outer", "loop", "task"],
      ["end"],
    ]);
    expect(view.links).toHaveLength(2);
    expect(view.owners.get("task")).toBe(view.owners.get("outer"));
    expect(graph).toEqual(before);
  });
  it("retains mixed frames and never counts them inside the child segment", () => {
    const view = buildOverview(
      {
        ...graph,
        stageLayout: { stages, byNode: { outer: "a", loop: "b", task: "a" } },
      },
      mode,
    )!;
    expect(view.boxes.filter((b) => b.frame).map((b) => b.id)).toEqual([
      "outer",
      "loop",
    ]);
    expect(view.boxes.filter((b) => b.stageId).map((b) => b.members)).toEqual([
      ["task"],
    ]);
    expect(view.links.flatMap((e) => e.originals)).toEqual(graph.edges);
  });
  it("guards fail exits and case port identities but permits renaming", () => {
    const data = source("n", "condition").data;
    const item = { id: "route", conditions: [], logic: "and" as const };
    const condition = { ...data, cases: [item] };
    expect(changesPorts(condition, { ...condition, title: "test" })).toBe(
      false,
    );
    expect(
      changesPorts({ ...condition, failureStrategy: "failBranch" }, condition),
    ).toBe(true);
    expect(changesPorts(condition, { ...condition, cases: [] })).toBe(true);
    expect(
      changesPorts(condition, {
        ...condition,
        cases: [{ ...item, id: "new" }],
      }),
    ).toBe(true);
    expect(portName(condition, "route")).toBe("CASE 1");
    expect(portName(condition, "fail")).toBe("fail");
  });
  it("retains a non-default stage and camera only for the current run snapshot", () => {
    const { result, rerender } = renderHook(
      ({ key }) => useStageFold(key, true),
      { initialProps: { key: "snapshot" } },
    );
    act(() => result.current.change({ ...mode, expanded: "b" }));
    const camera = { x: 71, y: 33, zoom: 0.42 };
    act(() => result.current.remember(camera));
    rerender({ key: "snapshot" });
    expect(result.current.mode).toEqual({ ...mode, expanded: "b" });
    expect(result.current.saved()).toEqual(camera);
    rerender({ key: "next" });
    expect(result.current.mode).toEqual(mode);
    expect(result.current.saved()).toBeUndefined();
    rerender({ key: "snapshot" });
    expect(result.current.saved()).toBeUndefined();
  });
});
