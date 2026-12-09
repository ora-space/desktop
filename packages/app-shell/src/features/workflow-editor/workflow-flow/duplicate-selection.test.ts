import { describe, expect, it } from "vitest";
import type { Edge, Node } from "@xyflow/react";
import { invalidComparisonField, validReferences } from "@ora/workflow-mock";
import type { WorkflowNodeData } from "@ora/workflow-mock";
import {
  captureSelection,
  isTextEntryTarget,
  materializeCopy,
  selectionFitsWorkflow,
  selectionPasteOffset,
  WORKFLOW_DUPLICATE_STEP,
} from "./duplicate-selection";

function node(
  id: string,
  kind: WorkflowNodeData["kind"],
  extras: Partial<Omit<Node<WorkflowNodeData, "workflow">, "data">> & {
    data?: Partial<WorkflowNodeData>;
  } = {},
): Node<WorkflowNodeData, "workflow"> {
  const { data, ...rest } = extras;
  return {
    id,
    type: "workflow",
    position: { x: 100, y: 80 },
    data: {
      kind,
      title: id,
      description: "",
      ...data,
    },
    ...rest,
  };
}

describe("captureSelection", () => {
  it("keeps an edge only when both ends are selected", () => {
    const nodes = [
      node("start", "start", { selected: true, position: { x: 0, y: 0 } }),
      node("agent-1", "agent", { selected: true, position: { x: 200, y: 0 } }),
      node("agent-2", "agent", { position: { x: 400, y: 0 } }),
    ];
    const edges: Edge[] = [
      { id: "edge-1", source: "start", target: "agent-1" },
      { id: "edge-2", source: "agent-1", target: "agent-2" },
    ];
    const copy = captureSelection(nodes, edges);
    expect(copy.nodes.map((item) => item.id)).toEqual(["start", "agent-1"]);
    expect(copy.edges.map((edge) => edge.id)).toEqual(["edge-1"]);
  });

  it("includes the subgraph when the frame is selected and leaves a lone child in its parent", () => {
    const frame = node("iteration-1", "iteration", {
      selected: true,
      position: { x: 40, y: 40 },
    });
    const child = node("agent-1", "agent", {
      parentId: "iteration-1",
      position: { x: 16, y: 24 },
      data: {
        kind: "agent",
        title: "Child",
        description: "",
        containerId: "iteration-1",
      },
    });
    const onlyChild = captureSelection(
      [
        { ...child, selected: true },
        { ...frame, selected: false },
      ],
      [],
    );
    expect(onlyChild.nodes.map((item) => item.id)).toEqual(["agent-1"]);

    const withFrame = captureSelection(
      [frame, { ...child, selected: false }],
      [],
    );
    expect(withFrame.nodes.map((item) => item.id)).toEqual([
      "iteration-1",
      "agent-1",
    ]);
  });
});

describe("materializeCopy", () => {
  it("clears cross-workflow references and leaves them invalid even with a matching node ID", () => {
    const external = node("agent-1", "agent");
    const copied = node("agent-2", "agent", { selected: true });
    const start = node("source-start", "start");
    const value =
      "{{#agent-1.output#}} {{#agent-2.output#}} {{#source-start.topic#}} {{#sys.workflow_id#}}";
    const rule = {
      variableSelector: [external.id, "output"],
      operator: "equals",
      value,
    };
    const consumer = node("condition-1", "condition", {
      selected: true,
      data: {
        cases: [{ id: "if", conditions: [rule] }],
        conditionBranches: [
          {
            conditions: [
              { variable: " agent-1 . output ", operator: "equals", value },
            ],
          },
        ],
      },
    });
    const copy = captureSelection([start, external, copied, consumer], []);
    const occupied = [external.id, "target-start"];
    const offset = { x: 20, y: 20 };
    const same = materializeCopy(copy, occupied, offset, true);
    expect(same.nodes[1]?.data.cases?.[0]?.conditions[0]).toEqual({
      ...rule,
      value: value.replace("agent-2", "agent-3"),
    });

    const cross = materializeCopy(copy, occupied, offset, true, {
      targetStartId: "target-start",
    });
    const data = cross.nodes[1]!.data;
    const crossValue =
      "{{#.output#}} {{#agent-3.output#}} {{#target-start.topic#}} {{#sys.workflow_id#}}";
    const comparison = data.cases![0]!.conditions[0]!;
    expect(comparison).toEqual({
      ...rule,
      variableSelector: [],
      value: crossValue,
    });
    expect(data.conditionBranches?.[0]?.conditions[0]).toEqual({
      variable: "",
      operator: "equals",
      value: crossValue,
    });
    const catalog = [
      ["agent-1", "output"],
      ["agent-3", "output"],
      ["target-start", "topic"],
      ["sys", "workflow_id"],
    ].map((selector) => ({
      selector,
      sourceNodeId: selector[0]!,
      variableName: selector[1]!,
      valueType: "string" as const,
    }));
    expect(invalidComparisonField(comparison, catalog, [])).toBe("variable");
    expect(validReferences(crossValue, catalog)).toBe(false);
    expect(
      validReferences(crossValue.replace("{{#.output#}} ", ""), catalog),
    ).toBe(true);
  });

  it("clears custom global variables that share the source Start ID prefix instead of remapping to target Start", () => {
    const start = node("start", "start");
    const consumer = node("condition-1", "condition", {
      selected: true,
      data: {
        cases: [
          {
            id: "if",
            conditions: [
              {
                variableSelector: ["start", "topic"],
                operator: "equals",
                value:
                  "{{#start.topic#}} {{#start.config.key#}} {{#start.input#}} {{#sys.workflow_id#}}",
              },
              {
                variableSelector: ["start", "config", "key"],
                operator: "equals",
                value: "ok",
              },
              {
                variableSelector: ["start", "input"],
                operator: "equals",
                value: "ok",
              },
            ],
          },
        ],
        conditionBranches: [
          {
            conditions: [
              {
                variable: " start . topic ",
                operator: "equals",
                value: "{{#start.topic#}}",
              },
            ],
          },
        ],
      },
    });
    const copy = captureSelection([start, consumer], [], undefined, [
      { name: "start.topic", valueType: "string", value: "news" },
      { name: "start.config", valueType: "object", value: { key: "v" } },
      { name: "start.input.leaf", valueType: "string", value: "shadowed" },
    ]);
    const same = materializeCopy(copy, ["start"], { x: 20, y: 20 }, true);
    expect(same.nodes[0]?.data.cases?.[0]?.conditions[0]).toEqual({
      variableSelector: ["start", "topic"],
      operator: "equals",
      value:
        "{{#start.topic#}} {{#start.config.key#}} {{#start.input#}} {{#sys.workflow_id#}}",
    });

    const cross = materializeCopy(
      copy,
      ["target-start"],
      { x: 20, y: 20 },
      true,
      { targetStartId: "target-start" },
    );
    const conditions = cross.nodes[0]!.data.cases![0]!.conditions;
    expect(conditions[0]).toEqual({
      variableSelector: [],
      operator: "equals",
      value:
        "{{#.topic#}} {{#.config.key#}} {{#target-start.input#}} {{#sys.workflow_id#}}",
    });
    expect(conditions[1]?.variableSelector).toEqual([]);
    expect(conditions[2]?.variableSelector).toEqual(["target-start", "input"]);
    expect(cross.nodes[0]!.data.conditionBranches?.[0]?.conditions[0]).toEqual({
      variable: "",
      operator: "equals",
      value: "{{#.topic#}}",
    });
  });

  it("matches source globals by runtime root key instead of deeper nested names", () => {
    const start = node("start", "start");
    const agent = node("agent-1", "agent", {
      selected: true,
      data: {
        agentConfig: {
          schemaVersion: 3,
          executor: { agentCli: "codex", modelId: "m" },
          roleId: "",
          skills: [],
          mcps: [],
          prompt: "{{#start.config.key#}} {{#start.payload.key#}}",
        },
      },
    });
    const copy = captureSelection([start, agent], [], undefined, [
      { name: "start.config", valueType: "object", value: { key: "global" } },
      { name: "start.payload.key", valueType: "string", value: "deep-only" },
    ]);
    const cross = materializeCopy(
      copy,
      ["target-start"],
      { x: 20, y: 20 },
      true,
      { targetStartId: "target-start" },
    );
    expect(cross.nodes[0]?.data.agentConfig?.prompt).toBe(
      "{{#.config.key#}} {{#target-start.payload.key#}}",
    );
  });

  it("clears external output bindings while keeping copied and Start bindings on cross-workflow paste", () => {
    const start = node("source-start", "start");
    const external = node("agent-1", "agent");
    const copied = node("agent-2", "agent", { selected: true });
    const output = node("output-1", "output", {
      selected: true,
      data: {
        outputs: [
          { name: "foreign", variableSelector: [external.id, "output"] },
          { name: "local", variableSelector: [copied.id, "output"] },
          { name: "entry", variableSelector: [start.id, "topic"] },
        ],
      },
    });
    const copy = captureSelection([start, external, copied, output], []);
    const cross = materializeCopy(
      copy,
      [external.id, "target-start"],
      { x: 20, y: 20 },
      true,
      { targetStartId: "target-start" },
    );
    const pastedCopied = cross.nodes.find(({ data }) => data.kind === "agent")!;
    const pastedOutput = cross.nodes.find(
      ({ data }) => data.kind === "output",
    )!;
    expect(pastedOutput.data.outputs).toEqual([
      { name: "foreign", variableSelector: [] },
      { name: "local", variableSelector: [pastedCopied.id, "output"] },
      { name: "entry", variableSelector: ["target-start", "topic"] },
    ]);
  });

  it("remaps only the selector root and keeps ordinary values and handle IDs", () => {
    const original = [
      node("agent-1", "agent", { selected: true }),
      node("condition-1", "condition", {
        selected: true,
        data: {
          kind: "condition",
          title: "agent-1",
          description: "agent-1",
          cases: [
            {
              id: "agent-1",
              conditions: [
                {
                  variableSelector: ["agent-1", "agent-1"],
                  operator: "equals",
                  value: "agent-1",
                },
              ],
            },
          ],
        },
      }),
    ];
    const copy = captureSelection(original, [
      {
        id: "edge-1",
        source: "condition-1",
        target: "agent-1",
        sourceHandle: "agent-1",
      },
    ]);
    const pasted = materializeCopy(copy, [], { x: 20, y: 20 }, false);
    expect(pasted.nodes[1]?.data).toEqual({
      kind: "condition",
      title: "agent-1",
      description: "agent-1",
      cases: [
        {
          id: "agent-1",
          conditions: [
            {
              variableSelector: ["agent-2", "agent-1"],
              operator: "equals",
              value: "agent-1",
            },
          ],
        },
      ],
    });
    expect(pasted.edges[0]).toMatchObject({
      id: "edge-2",
      source: "condition-2",
      target: "agent-2",
      sourceHandle: "agent-1",
    });
  });

  it("requires the original region for a copied member and skips occupied anchors", () => {
    const frame = node("iteration-1", "iteration");
    const member = node("agent-1", "agent", {
      selected: true,
      parentId: frame.id,
    });
    const occupied = node("agent-2", "agent", {
      parentId: frame.id,
      position: {
        x: 100 + WORKFLOW_DUPLICATE_STEP,
        y: 80 + WORKFLOW_DUPLICATE_STEP,
      },
    });
    const copy = captureSelection([frame, member, occupied], []);
    expect(selectionFitsWorkflow(copy, [frame], true)).toBe(true);
    expect(selectionFitsWorkflow(copy, [frame], false)).toBe(false);
    expect(selectionFitsWorkflow(copy, [], true)).toBe(false);
    expect(selectionPasteOffset(copy, [frame, member, occupied])).toEqual({
      x: 2 * WORKFLOW_DUPLICATE_STEP,
      y: 2 * WORKFLOW_DUPLICATE_STEP,
    });
  });

  it("remaps templates in current and legacy condition comparisons", () => {
    const unterminatedTail = " {{#agent-1.output\n{{#agent-1.other";
    const rule = {
      variableSelector: ["agent-1", "output"],
      operator: "equals",
      value:
        "agent-1 {{#agent-1.output.cost#usd{net}#}} {{#external.output#}}" +
        unterminatedTail,
    };
    const copy = captureSelection(
      [
        node("agent-1", "agent", { selected: true }),
        node("condition-1", "condition", {
          selected: true,
          data: {
            kind: "condition",
            cases: [{ id: "if", conditions: [rule] }],
            conditionCases: [{ id: "legacy", conditions: [{ ...rule }] }],
            conditionBranches: [
              {
                conditions: [
                  {
                    variable: " agent-1 . output ",
                    operator: rule.operator,
                    value: rule.value,
                  },
                ],
              },
            ],
          },
        }),
      ],
      [],
    );
    const { nodes } = materializeCopy(copy, [], { x: 20, y: 20 }, false);
    const condition = nodes[1]?.data;
    const value =
      "agent-1 {{#agent-2.output.cost#usd{net}#}} {{#external.output#}}" +
      unterminatedTail;
    const expected = {
      ...rule,
      variableSelector: ["agent-2", "output"],
      value,
    };
    expect(condition?.cases?.[0]?.conditions).toEqual([expected]);
    expect(condition?.conditionCases?.[0]?.conditions).toEqual([expected]);
    expect(condition?.conditionBranches?.[0]?.conditions).toEqual([
      { variable: " agent-2 . output ", operator: rule.operator, value },
    ]);
  });

  it("pastes an aggregator from a draft with no variable list", () => {
    const aggregator = node("aggregator-1", "aggregator", {
      selected: true,
    });
    // Older drafts may contain this shape despite the current authored type.
    Object.assign(aggregator.data, { aggregatorConfig: {} });
    const copy = captureSelection([aggregator], []);
    const { nodes } = materializeCopy(copy, [], { x: 20, y: 20 }, false);
    expect(nodes[0]?.id).toBe("aggregator-2");
    expect(nodes[0]?.data.aggregatorConfig).toEqual({});
  });

  it("assigns new ids, copies config, and offsets by one grid step", () => {
    const original = node("agent-1", "agent", {
      data: {
        kind: "agent",
        title: "Agent",
        description: "keep",
        agentConfig: {
          schemaVersion: 3,
          executor: { agentCli: "codex", modelId: "m" },
          roleId: "",
          skills: [],
          mcps: [],
          prompt: "hello",
        },
      },
    });
    const copy = captureSelection([{ ...original, selected: true }], []);
    original.data.description = "changed";
    const created = materializeCopy(
      copy,
      ["agent-1"],
      { x: WORKFLOW_DUPLICATE_STEP, y: WORKFLOW_DUPLICATE_STEP },
      false,
    );
    expect(created.nodes).toHaveLength(1);
    expect(created.nodes[0]?.id).toBe("agent-2");
    expect(created.nodes[0]?.data.description).toBe("keep");
    expect(created.nodes[0]?.position).toEqual({
      x: 100 + WORKFLOW_DUPLICATE_STEP,
      y: 80 + WORKFLOW_DUPLICATE_STEP,
    });
    expect(created.nodes[0]?.selected).toBe(true);
  });

  it("remaps an internal edge and leaves a child inside the original parent", () => {
    const copy = captureSelection(
      [
        node("agent-1", "agent", {
          selected: true,
          position: { x: 10, y: 10 },
        }),
        node("agent-2", "agent", {
          selected: true,
          position: { x: 40, y: 10 },
        }),
        node("agent-3", "agent", {
          selected: true,
          parentId: "iteration-1",
          position: { x: 8, y: 12 },
          data: {
            kind: "agent",
            title: "In frame",
            description: "",
            containerId: "iteration-1",
          },
        }),
      ],
      [
        {
          id: "edge-9",
          source: "agent-1",
          target: "agent-2",
          sourceHandle: "ok",
        },
      ],
    );
    const created = materializeCopy(
      copy,
      ["agent-1", "agent-2", "agent-3", "edge-9"],
      { x: 20, y: 20 },
      false,
    );
    const edge = created.edges[0];
    expect(edge?.source).toBe("agent-4");
    expect(edge?.target).toBe("agent-5");
    expect(edge?.sourceHandle).toBe("ok");
    expect(edge?.id).not.toBe("edge-9");
    const child = created.nodes.find((item) => item.data.title === "In frame");
    expect(child?.parentId).toBe("iteration-1");
    expect(child?.data.containerId).toBe("iteration-1");
    expect(child?.position).toEqual({ x: 28, y: 32 });
  });

  it("copies a frame with its children and rewrites ids inside the subgraph", () => {
    const copy = captureSelection(
      [
        node("loop-1", "loop", {
          selected: true,
          position: { x: 0, y: 0 },
          data: {
            kind: "loop",
            title: "Loop",
            description: "",
            loopConfig: {
              maxIterations: 3,
              maxIterationsBehavior: "fail",
              variables: [
                {
                  name: "value",
                  valueType: "string",
                  initial: { kind: "constant", value: "" },
                  feedback: ["loop-1-agent", "output"],
                },
              ],
              until: {
                logic: "and",
                conditions: [
                  {
                    variableSelector: ["loop-1-agent", "output"],
                    operator: "equals",
                    value: "{{#loop-1-agent.output#}}",
                  },
                ],
              },
              outputs: [],
            },
          },
        }),
        node("loop-1-agent", "agent", {
          parentId: "loop-1",
          position: { x: 30, y: 40 },
          data: {
            kind: "agent",
            title: "Loop Agent",
            description: "",
            containerId: "loop-1",
            agentConfig: {
              schemaVersion: 3,
              executor: { agentCli: "codex", modelId: "m" },
              roleId: "",
              skills: [],
              mcps: [],
              prompt: "use {{#loop-1.value#}}",
            },
          },
        }),
      ],
      [{ id: "edge-1", source: "loop-1", target: "loop-1-agent" }],
    );
    const created = materializeCopy(copy, ["loop-1"], { x: 20, y: 20 }, true);
    const frame = created.nodes.find((item) => item.data.kind === "loop");
    const child = created.nodes.find((item) => item.data.kind === "agent");
    expect(frame?.id).toBe("loop-2");
    expect(frame?.position).toEqual({ x: 20, y: 20 });
    expect(child?.id).toBe("loop-2-agent");
    expect(child?.parentId).toBe("loop-2");
    expect(child?.position).toEqual({ x: 30, y: 40 });
    expect(child?.data.containerId).toBe("loop-2");
    expect(child?.data.agentConfig?.prompt).toBe("use {{#loop-2.value#}}");
    expect(frame?.data.loopConfig?.variables[0]?.feedback).toEqual([
      "loop-2-agent",
      "output",
    ]);
    expect(frame?.data.loopConfig?.until?.conditions).toEqual([
      {
        variableSelector: ["loop-2-agent", "output"],
        operator: "equals",
        value: "{{#loop-2-agent.output#}}",
      },
    ]);
    expect(created.edges[0]).toMatchObject({
      source: "loop-2",
      target: "loop-2-agent",
    });
  });

  it("drops a graph start when the graph already has one", () => {
    const copy = captureSelection(
      [
        node("start", "start", { selected: true }),
        node("agent-1", "agent", { selected: true }),
      ],
      [{ id: "edge-1", source: "start", target: "agent-1" }],
    );
    const created = materializeCopy(
      copy,
      ["start", "agent-1"],
      { x: 20, y: 20 },
      true,
    );
    expect(created.nodes.map((item) => item.data.kind)).toEqual(["agent"]);
    expect(created.edges).toEqual([]);
  });

  it("remaps scriptConfig.inputs within a duplicated group and clears foreign selectors on cross-workflow paste", () => {
    const scriptNode = node("script-1", "script", {
      selected: true,
      data: {
        kind: "script",
        scriptConfig: {
          runtime: "javascript",
          source: { kind: "inline", code: "function main() { return {}; }" },
          inputs: [
            { name: "fromCopied", variableSelector: ["agent-1", "output"] },
            { name: "fromStart", variableSelector: ["start", "brief"] },
            {
              name: "fromOutside",
              variableSelector: ["agent-outside", "text"],
            },
          ],
          outputs: [],
          timeoutMs: 15000,
          retry: { enabled: false, maxRetries: 0, initialDelaySeconds: 1 },
        },
      },
    });
    const copy = captureSelection(
      [
        node("start", "start"),
        node("agent-outside", "agent"),
        node("agent-1", "agent", { selected: true }),
        scriptNode,
      ],
      [{ id: "e1", source: "agent-1", target: "script-1" }],
    );

    const sameWorkflow = materializeCopy(
      copy,
      ["start", "agent-outside", "agent-1", "script-1"],
      { x: 20, y: 20 },
      false,
    );
    const sameScript = sameWorkflow.nodes.find((n) => n.data.kind === "script");
    expect(sameScript?.data.scriptConfig?.inputs).toEqual([
      { name: "fromCopied", variableSelector: ["agent-2", "output"] },
      { name: "fromStart", variableSelector: ["start", "brief"] },
      { name: "fromOutside", variableSelector: ["agent-outside", "text"] },
    ]);

    const crossWorkflow = materializeCopy(
      copy,
      ["target-start"],
      { x: 20, y: 20 },
      false,
      { targetStartId: "target-start" },
    );
    const crossScript = crossWorkflow.nodes.find(
      (n) => n.data.kind === "script",
    );
    expect(crossScript?.data.scriptConfig?.inputs).toEqual([
      { name: "fromCopied", variableSelector: ["agent-2", "output"] },
      { name: "fromStart", variableSelector: ["target-start", "brief"] },
      { name: "fromOutside", variableSelector: [] },
    ]);
  });
});

describe("isTextEntryTarget", () => {
  it("ignores graph shortcuts while a text control is focused", () => {
    const input = document.createElement("input");
    const area = document.createElement("textarea");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const canvas = document.createElement("div");
    expect(isTextEntryTarget(input)).toBe(true);
    expect(isTextEntryTarget(area)).toBe(true);
    const token = document.createElement("span");
    token.setAttribute("contenteditable", "false");
    editable.append(token);
    expect(isTextEntryTarget(editable)).toBe(true);
    expect(isTextEntryTarget(token)).toBe(true);
    expect(isTextEntryTarget(canvas)).toBe(false);
  });
});
