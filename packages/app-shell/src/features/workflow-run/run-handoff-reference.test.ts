import { describe, expect, it } from "vitest";
import type { GraphWorkflowRun, WorkflowNodeData } from "@ora/workflow-runtime";
import { downstreamReferencesNodeHandoff } from "./run-handoff-reference";

function agent(
  id: string,
  prompt = "p",
): { id: string; data: WorkflowNodeData } {
  return {
    id,
    data: {
      kind: "agent",
      title: id,
      description: "",
      agentConfig: {
        schemaVersion: 3,
        executor: { agentCli: "c", modelId: "m" },
        roleId: "",
        skills: [],
        mcps: [],
        prompt,
      },
    },
  };
}

function runWith(
  nodes: Array<{ id: string; data: WorkflowNodeData }>,
  edges: Array<[string, string]>,
): Pick<GraphWorkflowRun, "definitionSnapshot"> {
  return {
    definitionSnapshot: {
      nodes,
      edges: edges.map(([source, target], index) => ({
        id: `e${index}`,
        source,
        target,
        type: "workflow",
      })),
    } as unknown as GraphWorkflowRun["definitionSnapshot"],
  };
}

describe("downstreamReferencesNodeHandoff", () => {
  it("detects a prompt placeholder on a transitive downstream node", () => {
    const run = runWith(
      [
        agent("implement"),
        agent("review", "Read {{#implement.handoff#}} first"),
        agent("output"),
      ],
      [
        ["implement", "review"],
        ["review", "output"],
      ],
    );
    expect(downstreamReferencesNodeHandoff(run, "implement")).toBe(true);
    expect(downstreamReferencesNodeHandoff(run, "review")).toBe(false);
  });

  it("detects selector arrays in condition and script nodes", () => {
    const run = runWith(
      [
        agent("implement"),
        {
          id: "cond",
          data: {
            kind: "condition",
            title: "Gate",
            description: "",
            conditionCases: [
              {
                id: "case",
                logic: "and",
                conditions: [
                  {
                    variableSelector: ["implement", "handoff"],
                    operator: "is",
                    value: "x",
                  },
                ],
              },
            ],
          },
        },
      ],
      [["implement", "cond"]],
    );
    expect(downstreamReferencesNodeHandoff(run, "implement")).toBe(true);
  });

  it("ignores references on upstream or unrelated nodes", () => {
    const run = runWith(
      [
        agent("implement"),
        agent("other", "{{#implement.handoff#}}"),
        agent("review"),
      ],
      [
        ["implement", "review"],
        ["other", "review"],
      ],
    );
    expect(downstreamReferencesNodeHandoff(run, "review")).toBe(false);
    expect(downstreamReferencesNodeHandoff(run, "implement")).toBe(false);
  });
});
