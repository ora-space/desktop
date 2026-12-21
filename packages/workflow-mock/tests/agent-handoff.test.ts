import { describe, expect, it } from "vitest";
import type { Edge, Node } from "@xyflow/react";
import { createMockWorkflow } from "../src/fixtures";
import type { WorkflowNodeData } from "../src/node-data";
import {
  isDemoWorkflow,
  workflowAgentConfigVersion,
  workflowAgentFailureBlockIssue,
} from "../src/validation";
import { deriveWorkflowVariableCatalog } from "../src/variable-catalog";

function workflowWithAgentConfig(config: unknown) {
  const workflow = createMockWorkflow("en-US");
  const nodes = workflow.nodes.map((node) =>
    node.data.kind === "agent"
      ? { ...node, data: { ...node.data, agentConfig: config } }
      : node,
  );
  return { ...workflow, nodes };
}

function firstAgentConfig(): Record<string, unknown> {
  const node = createMockWorkflow("en-US").nodes.find(
    (candidate) => candidate.data.kind === "agent",
  );
  if (node === undefined) throw new Error("fixture has an Agent node");
  return node.data.agentConfig as unknown as Record<string, unknown>;
}

describe("agent node handoff configuration", () => {
  const base = { ...firstAgentConfig(), schemaVersion: 6 };

  it("accepts booleans at version 6 and rejects non-booleans", () => {
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, handoff: true })),
    ).toBe(true);
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, handoff: false })),
    ).toBe(true);
    expect(isDemoWorkflow(workflowWithAgentConfig(base))).toBe(true);
    for (const handoff of [null, "true", 1, {}, []]) {
      expect(
        isDemoWorkflow(workflowWithAgentConfig({ ...base, handoff })),
        String(handoff),
      ).toBe(false);
    }
  });

  it("requires version 6 for any present handoff key including false and null", () => {
    for (const version of [3, 4, 5]) {
      for (const handoff of [true, false, null, "yes"]) {
        expect(
          isDemoWorkflow(
            workflowWithAgentConfig({
              ...base,
              schemaVersion: version,
              handoff,
            }),
          ),
          `v${version} handoff ${String(handoff)}`,
        ).toBe(false);
      }
    }
  });

  it("keeps v4/v5 fields valid at version 6 and rejects handoff on non-Agent nodes", () => {
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...base,
          handoff: true,
          interactive: false,
          completionSignal: "agent",
          autoAcceptAgentCompletion: true,
          completion: { files: [{ path: "reports/plan.md" }] },
          failureBlock: { criteria: "All checks pass" },
        }),
      ),
    ).toBe(true);
    expect(
      workflowAgentFailureBlockIssue(
        { schemaVersion: 6, failureBlock: { criteria: "All checks pass" } },
        false,
      ),
    ).toBeNull();

    const workflow = workflowWithAgentConfig(base);
    const nodes = workflow.nodes.map((node) =>
      node.data.kind === "start"
        ? {
            ...node,
            data: {
              ...node.data,
              agentConfig: { ...base, handoff: true },
            } as unknown as WorkflowNodeData,
          }
        : node,
    );
    expect(isDemoWorkflow({ ...workflow, nodes })).toBe(false);
  });

  it("selects version 6 for handoff and falls back to older requirements", () => {
    expect(workflowAgentConfigVersion({ handoff: true })).toBe(6);
    expect(
      workflowAgentConfigVersion({
        handoff: true,
        failureBlock: { criteria: "ok" },
        completion: { files: [{ path: "a.md" }] },
      }),
    ).toBe(6);
    expect(
      workflowAgentConfigVersion({ failureBlock: { criteria: "ok" } }),
    ).toBe(5);
    expect(workflowAgentConfigVersion({ completionSignal: "agent" })).toBe(4);
    expect(workflowAgentConfigVersion({})).toBe(3);
  });

  it("keeps version 6 while a node still carries a handoff key", () => {
    // An imported `{ schemaVersion: 6, handoff: false }` node keeps the key when another field is
    // edited; the graph gate rejects any handoff key below version 6, so editing must not downgrade.
    expect(workflowAgentConfigVersion({ handoff: false })).toBe(6);
    expect(
      workflowAgentConfigVersion({
        handoff: false,
        failureBlock: { criteria: "ok" },
      }),
    ).toBe(6);
    expect(
      workflowAgentConfigVersion({
        handoff: false,
        completion: { files: [{ path: "a.md" }] },
        completionSignal: "agent",
      }),
    ).toBe(6);
    // A raw null is still a present key and must not be downgraded either.
    expect(
      workflowAgentConfigVersion({
        handoff: null as unknown as undefined,
      }),
    ).toBe(6);
    // Removing the key is what lets the node fall back to the lowest version its fields need.
    expect(
      workflowAgentConfigVersion({
        failureBlock: { criteria: "ok" },
      }),
    ).toBe(5);
  });
});

describe("variable catalog node handoff declaration", () => {
  const node = (
    id: string,
    data: WorkflowNodeData,
  ): Node<WorkflowNodeData, "workflow"> => ({
    id,
    type: "workflow",
    position: { x: 0, y: 0 },
    data,
  });
  const agent = (
    id: string,
    handoff?: boolean,
  ): Node<WorkflowNodeData, "workflow"> =>
    node(id, {
      kind: "agent",
      title: id,
      description: "",
      agentConfig: {
        schemaVersion: handoff === undefined ? 3 : 6,
        executor: { agentCli: "c", modelId: "m" },
        roleId: "",
        skills: [],
        mcps: [],
        prompt: "p",
        ...(handoff === undefined ? {} : { handoff }),
      },
    });

  it("declares handoff as a string only for enabled visible ancestors", () => {
    const enabled = agent("enabled", true);
    const disabled = agent("disabled", false);
    const unset = agent("unset");
    const consumer = agent("consumer");
    const edges: Edge[] = [
      { id: "e1", source: "enabled", target: "consumer" },
      { id: "e2", source: "disabled", target: "consumer" },
      { id: "e3", source: "unset", target: "consumer" },
    ];
    const entries = deriveWorkflowVariableCatalog(
      [enabled, disabled, unset, consumer],
      edges,
      "consumer",
    );
    const handoff = entries.filter((entry) => entry.variableName === "handoff");
    expect(handoff).toEqual([
      {
        selector: ["enabled", "handoff"],
        sourceNodeId: "enabled",
        variableName: "handoff",
        valueType: "string",
      },
    ]);
  });
});
