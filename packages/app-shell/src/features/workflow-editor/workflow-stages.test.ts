import { describe, expect, it } from "vitest";
import {
  assignStage,
  copyStages,
  readStages,
  removeStage,
  stageColor,
  stageColors,
  nextStageColor,
  type Stage,
} from "./workflow-stages";
import {
  captureWorkflowHistorySnapshot,
  restoreWorkflowHistorySnapshot,
} from "./workflow-history";
import { createMockWorkflow } from "@ora/workflow-mock";
import {
  serializeWorkflowExport,
  parseWorkflowImportFile,
} from "./workflow-transfer";

const stage = { id: "s", name: "Design", color: "blue" };
const nodes = [{ id: "a" }, { id: "b" }];
describe("optional workflow stages", () => {
  it("does not synthesize stages for legacy graphs", () => {
    expect(readStages(undefined, nodes)).toEqual({
      layout: { stages: [], byNode: {} },
      invalid: false,
      warnings: [],
    });
  });
  it("allows color reuse after 16 distinct choices", () => {
    const stages: Stage[] = [];
    for (let i = 0; i < 16; i++)
      stages.push({ ...stage, id: String(i), color: nextStageColor(stages) });
    expect(stages.slice(0, 8).map((s) => s.color)).toEqual([
      "blue",
      "orange",
      "emerald",
      "fuchsia",
      "slate",
      "red",
      "cyan",
      "lime",
    ]);
    expect(new Set(stages.map((s) => s.color))).toEqual(
      new Set(Object.keys(stageColors)),
    );
    expect(stageColor(nextStageColor(stages))).toBe(stageColors.blue);
  });
  it("skips the visible blue fallback for an imported unknown color", () => {
    expect(nextStageColor([{ ...stage, color: "custom" }])).toBe("orange");
  });
  it("preserves unknown color keys, ignores dangling references and reports bad paths", () => {
    const raw = {
      stages: [{ ...stage, color: "custom" }],
      byNode: { a: "s", b: "missing", gone: "s" },
    };
    const history = captureWorkflowHistorySnapshot({
      ...createMockWorkflow("en-US"),
      stageLayout: raw,
    });
    expect(copyStages(raw, raw, nodes, new Map([["a", "c"]]))).toMatchObject({
      byNode: { ...raw.byNode, c: "s" },
    });
    raw.byNode.gone = "other";
    expect(history.stageLayout).toMatchObject({ byNode: { gone: "s" } });
    const parsed = readStages(raw, nodes);
    expect(parsed.layout.byNode).toEqual({ a: "s" });
    expect(parsed.layout.stages[0].color).toBe("custom");
    expect(stageColor("custom")).toBe(stageColors.blue);
    expect(parsed.warnings).toEqual([
      "stageLayout.stages[0].color",
      "stageLayout.byNode.b",
      "stageLayout.byNode.gone",
    ]);
    expect(readStages({ ...raw, stages: [stage, stage] }, nodes)).toMatchObject(
      {
        invalid: true,
        warnings: ["stageLayout.stages[1].id"],
        layout: { stages: [] },
      },
    );
  });
  it("copies only mapped members, supports bulk edits and restores a deleted stage atomically", () => {
    const layout = assignStage(
      { stages: [stage], byNode: {} },
      ["a", "b"],
      "s",
    );
    expect(
      copyStages(layout, layout, nodes, new Map([["b", "c"]])),
    ).toMatchObject({ byNode: { a: "s", b: "s", c: "s" } });
    expect(assignStage(layout, ["a", "b"], "").byNode).toEqual({});
    const workflow = { ...createMockWorkflow("en-US"), stageLayout: layout };
    const history = captureWorkflowHistorySnapshot(workflow);
    const after = { ...workflow, stageLayout: removeStage(layout, "s") };
    expect(after.stageLayout).toBeUndefined();
    expect(restoreWorkflowHistorySnapshot(after, history).stageLayout).toEqual(
      layout,
    );
  });
  it("round trips foreign metadata through exchange without emitting editor internals", () => {
    const workflow = createMockWorkflow("en-US");
    const stageLayout = {
      stages: [stage],
      byNode: { [workflow.nodes[0].id]: "s" },
    };
    const text = serializeWorkflowExport(
      {
        ...workflow,
        stageLayout,
        graphExtensions: { inner: { custom: 123 }, outer: {} },
      },
      {},
    );
    expect(JSON.parse(text)).not.toHaveProperty("graphExtensions");
    const parsed = parseWorkflowImportFile(text);
    expect(parsed).toMatchObject({
      ok: true,
      workflow: { stageLayout, graphExtensions: { inner: { custom: 123 } } },
    });
  });
});
