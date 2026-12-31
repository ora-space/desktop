import { describe, expect, it } from "vitest";
import {
  normalizeWorkflowDocument,
  validateWorkflowDefinition,
  type WorkflowDefinitionInput,
  WorkflowDefinitionValidationError,
} from "./definition";
import { parseWorkflowGraph, serializeWorkflowGraph } from "./graph-codec";
import type { WorkflowAgentConfig } from "./types";

/** Builds an authoring document whose malformed JSON fields can be exercised at runtime. */
function documentWithEdges(edges: readonly unknown[]): WorkflowDefinitionInput {
  return {
    id: "workflow",
    name: "Malformed fields",
    description: "",
    updatedAt: "2026-09-20T12:00:00+08:00",
    viewport: { x: 0, y: 0, zoom: 1 },
    nodes: [
      {
        id: "a",
        position: { x: 0, y: 0 },
        data: { kind: "start", title: "A", description: "" },
      },
      {
        id: "b",
        position: { x: 0, y: 100 },
        data: { kind: "agent", title: "B", description: "" },
      },
    ],
    edges,
  } as unknown as WorkflowDefinitionInput;
}

/** Asserts the stable validation boundary instead of allowing a native property-access error. */
function expectValidationIssues(
  input: WorkflowDefinitionInput,
  issues: readonly string[],
): void {
  let thrown: unknown;
  try {
    normalizeWorkflowDocument(input);
  } catch (error) {
    thrown = error;
  }
  expect(thrown).toBeInstanceOf(WorkflowDefinitionValidationError);
  if (!(thrown instanceof WorkflowDefinitionValidationError)) {
    throw new Error("Expected workflow definition validation to fail", {
      cause: thrown,
    });
  }
  expect(thrown.issues).toEqual(issues);
}

/** Builds a complete interactive agent config; the case varies only the completion policy. */
function agentConfig(
  overrides: Partial<WorkflowAgentConfig> = {},
): WorkflowAgentConfig {
  return {
    schemaVersion: 3,
    executor: {
      agentCli: "official/ora-space.opencode",
      modelId: "anthropic/claude-sonnet-4",
    },
    roleId: "",
    skills: [],
    mcps: [],
    prompt: "review",
    interactive: true,
    ...overrides,
  };
}

describe("authoring document normalization", () => {
  it.each([
    {
      name: "missing edge id",
      edge: { source: "a", target: "b" },
      issue: 'edge[2] ("a" → "b") is missing id',
    },
    {
      name: "non-string edge id",
      edge: { id: 7, source: "a", target: "b" },
      issue: 'edge[2] ("a" → "b") id must be a string',
    },
    {
      name: "missing edge source",
      edge: { id: "edge-2", target: "b" },
      issue: 'edge[2] (undefined → "b") is missing source',
    },
    {
      name: "non-string edge source",
      edge: { id: "edge-2", source: 7, target: "b" },
      issue: 'edge[2] (7 → "b") source must be a string',
    },
    {
      name: "missing edge target",
      edge: { id: "edge-2", source: "a" },
      issue: 'edge[2] ("a" → undefined) is missing target',
    },
    {
      name: "non-string edge target",
      edge: { id: "edge-2", source: "a", target: 7 },
      issue: 'edge[2] ("a" → 7) target must be a string',
    },
  ])("reports $name as a validation issue", ({ edge, issue }) => {
    expectValidationIssues(
      documentWithEdges([
        { id: "edge-0", source: "a", target: "b" },
        { id: "edge-1", source: "b", target: "a" },
        edge,
      ]),
      [issue],
    );
  });

  it("reports a missing node id as a validation issue", () => {
    const input = documentWithEdges([]);
    delete (input.nodes[1] as Partial<(typeof input.nodes)[number]>).id;

    expectValidationIssues(input, ["node[1] is missing id"]);
  });

  it("reports a null edge as a validation issue", () => {
    expectValidationIssues(documentWithEdges([null]), [
      "edge[0] must be an object",
    ]);
  });

  it.each([null, undefined, {}, "0,0"])(
    "reports a missing or non-object position (%p) as a validation issue",
    (position) => {
      const input = documentWithEdges([]);
      const node = input.nodes[0] as unknown as Record<string, unknown>;
      node.position = position;

      expectValidationIssues(input, ["node a has a non-finite position"]);
    },
  );

  it.each([null, [], "0"])(
    "reports a non-object viewport (%p) as a validation issue",
    (viewport) => {
      const input = documentWithEdges([]);
      (input as unknown as Record<string, unknown>).viewport = viewport;

      expectValidationIssues(input, [
        "viewport must contain finite coordinates and a positive zoom",
      ]);
    },
  );

  it("uses the node index when a malformed id accompanies invalid coordinates", () => {
    const input = documentWithEdges([]);
    const node = input.nodes[0] as unknown as Record<string, unknown>;
    node.id = { toString: null };
    node.position = {};

    expectValidationIssues(input, [
      "node[0] id must be a string",
      "node[0] has a non-finite position",
    ]);
  });

  it.each(["source", "target"] as const)(
    "describes a deeply nested edge %s by type",
    (field) => {
      let nested: unknown = "leaf";
      for (let depth = 0; depth < 10_000; depth += 1) {
        nested = { nested };
      }
      const endpoint = { nested, toJSON: null };
      const edge = {
        id: "edge-0",
        source: field === "source" ? endpoint : "a",
        target: field === "target" ? endpoint : "b",
      };
      const location = field === "source" ? '(object → "b")' : '("a" → object)';

      expectValidationIssues(documentWithEdges([edge]), [
        `edge[0] ${location} ${field} must be a string`,
      ]);
    },
  );

  it.each([undefined, "", "   "])(
    "uses the node index for a position issue when the id is %p",
    (id) => {
      const input = documentWithEdges([]);
      const node = input.nodes[0] as unknown as Record<string, unknown>;
      node.id = id;
      node.position = {};

      expectValidationIssues(input, [
        id === undefined
          ? "node[0] is missing id"
          : "node id must not be empty",
        "node[0] has a non-finite position",
      ]);
    },
  );

  it.each([undefined, "", "   "])(
    "uses the edge index for an unknown-node issue when the id is %p",
    (id) => {
      expectValidationIssues(
        documentWithEdges([{ id, source: "missing", target: "b" }]),
        [
          id === undefined
            ? 'edge[0] ("missing" → "b") is missing id'
            : "edge id must not be empty",
          "edge[0] references an unknown node",
        ],
      );
    },
  );

  it("uses the edge index for an unknown-node issue when its id is malformed", () => {
    expectValidationIssues(
      documentWithEdges([
        {
          id: { toString: null },
          source: "missing",
          target: "b",
        },
      ]),
      [
        'edge[0] ("missing" → "b") id must be a string',
        "edge[0] references an unknown node",
      ],
    );
  });

  it("reports node indices in original file order before container reordering", () => {
    const input = documentWithEdges([]);
    input.nodes = [
      {
        position: { x: 0, y: 0 },
        parentId: "loop",
        data: {
          kind: "agent",
          title: "Child",
          description: "",
          containerId: "loop",
        },
      },
      {
        id: "loop",
        position: { x: 0, y: 0 },
        data: { kind: "loop", title: "Loop", description: "" },
      },
    ] as unknown as WorkflowDefinitionInput["nodes"];

    expectValidationIssues(input, ["node[0] is missing id"]);
  });

  it("preserves spare cycles through persistence while executable validation remains strict", () => {
    const definition = normalizeWorkflowDocument({
      id: "workflow",
      name: "Spare nodes",
      description: "",
      updatedAt: "2026-09-20T12:00:00+08:00",
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "start",
          position: { x: 0, y: 0 },
          data: { kind: "start", title: "Start", description: "" },
        },
        {
          id: "spare",
          position: { x: 0, y: 100 },
          data: { kind: "agent", title: "Spare", description: "" },
        },
      ],
      edges: [{ id: "cycle", source: "spare", target: "spare" }],
    });
    const restored = parseWorkflowGraph(serializeWorkflowGraph(definition));
    expect({ nodes: restored.nodes, edges: restored.edges }).toEqual({
      nodes: definition.nodes,
      edges: definition.edges,
    });
    expect(() => validateWorkflowDefinition(definition)).toThrow(
      "graph must be acyclic",
    );
  });

  it("saves an interactive agent on the explicit completion signal by default", () => {
    const definition = normalizeWorkflowDocument({
      id: "workflow",
      name: "Defaults",
      description: "",
      updatedAt: "2026-09-20T12:00:00+08:00",
      viewport: { x: 0, y: 0, zoom: 1 },
      nodes: [
        {
          id: "agent",
          position: { x: 0, y: 0 },
          data: {
            kind: "agent",
            title: "Review",
            description: "",
            agentConfig: agentConfig(),
          },
        },
        {
          id: "legacy",
          position: { x: 20, y: 0 },
          data: {
            kind: "agent",
            title: "Legacy",
            description: "",
            agentConfig: agentConfig({ completionSignal: "end_turn" }),
          },
        },
      ],
      edges: [],
    });
    const [agent, legacy] = definition.nodes;
    expect(agent?.data.agentConfig).toMatchObject({
      interactive: true,
      completionSignal: "agent",
      schemaVersion: 4,
    });
    expect(legacy?.data.agentConfig).toMatchObject({
      interactive: true,
      completionSignal: "end_turn",
    });
  });
});
