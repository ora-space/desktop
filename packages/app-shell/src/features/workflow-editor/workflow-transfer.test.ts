import { describe, expect, it } from "vitest";
import type { InstalledPlugin, Skill } from "@ora/contracts";
import {
  createMockWorkflow,
  normalizeWorkflowNodeAgentConfigs,
} from "@ora/workflow-mock";
import {
  parseWorkflowGraph,
  serializeWorkflowGraph,
} from "@ora/workflow-runtime";
import {
  MAX_WORKFLOW_IMPORT_BYTES,
  serializeWorkflowExport,
  collectWorkflowDependencies,
  importPublishVersion,
  parseWorkflowImportFile,
  summarizeWorkflowTransfer,
  workflowExportFileName,
  workflowExportDocument,
} from "./workflow-transfer";

/** Builds an MCP plugin row with only the fields readiness depends on varying. */
function mcpPlugin(
  id: string,
  displayName: string,
  overrides: Partial<InstalledPlugin> = {},
): InstalledPlugin {
  return {
    id,
    namespace: id.split("/")[0],
    name: id.split("/")[1],
    displayName,
    version: "1.0.0",
    description: "",
    homepage: null,
    license: null,
    logo: null,
    installationValidity: { validity: "valid" },
    configuration: { state: "not_declared" },
    kind: "mcp",
    ...overrides,
  } as InstalledPlugin;
}

/** Builds one catalog skill. */
function skill(name: string, availability: Skill["availability"]): Skill {
  return {
    id: name,
    namespace: "local",
    name,
    description: "",
    source: { kind: "local" },
    availability,
  } as Skill;
}

/** Builds an Agent node carrying the given bindings. */
function agentNode(title: string, mcpIds: string[], skillIds: string[]) {
  return {
    data: {
      kind: "agent",
      title,
      agentConfig: {
        mcps: mcpIds.map((mcpId) => ({ mcpId, enabled: true })),
        skills: skillIds.map((skillId) => ({ skillId, enabled: false })),
      },
    },
  };
}

const LOOP_CONFIG = {
  maxIterations: 3,
  maxIterationsBehavior: "succeed" as const,
  variables: [
    {
      name: "draft",
      valueType: "string" as const,
      initial: { kind: "constant" as const, value: "seed" },
      feedback: ["refine-agent", "output"],
    },
  ],
  until: {
    logic: "and" as const,
    conditions: [
      {
        variableSelector: ["refine-agent", "output"],
        operator: "not_empty",
      },
    ],
  },
  outputs: [{ name: "result", variableSelector: ["refine-agent", "output"] }],
};

/** Adds a While-Loop container with one member Agent, matching an editor-authored graph. */
function withLoopContainer(
  workflow: ReturnType<typeof createMockWorkflow>,
  options: { failBranch?: boolean } = {},
): ReturnType<typeof createMockWorkflow> {
  const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
  const loop = {
    id: "loop-1",
    type: "workflow",
    position: { x: 200, y: 120 },
    data: {
      kind: "loop",
      title: "Refine",
      description: "",
      loopConfig: LOOP_CONFIG,
    },
  };
  const loopEntry = {
    id: "loop-entry",
    type: "workflow",
    parentId: "loop-1",
    position: { x: 40, y: 145 },
    data: {
      kind: "start",
      title: "Round start",
      containerId: "loop-1",
    },
  };
  const child = {
    ...agent,
    id: "refine-agent",
    parentId: "loop-1",
    position: { x: 80, y: 240 },
    data: {
      ...agent.data,
      title: "Refine draft",
      containerId: "loop-1",
      ...(options.failBranch ? { failureStrategy: "failBranch" as const } : {}),
    },
  };
  const fallback = {
    ...agent,
    id: "fallback-agent",
    parentId: "loop-1",
    position: { x: 80, y: 340 },
    data: {
      ...agent.data,
      title: "Fallback",
      containerId: "loop-1",
    },
  };
  return {
    ...workflow,
    nodes: [
      ...workflow.nodes,
      loop,
      loopEntry,
      child,
      ...(options.failBranch ? [fallback] : []),
    ] as unknown as ReturnType<typeof createMockWorkflow>["nodes"],
    edges: [
      ...workflow.edges,
      {
        id: "e-start-loop",
        source: "start",
        target: "loop-1",
        type: "workflow",
      },
      {
        id: "e-loop-refine",
        source: "loop-entry",
        target: "refine-agent",
        type: "workflow",
      },
      ...(options.failBranch
        ? [
            {
              id: "e-refine-fallback",
              source: "refine-agent",
              sourceHandle: "fail",
              target: "fallback-agent",
              type: "workflow",
            },
          ]
        : []),
    ] as unknown as ReturnType<typeof createMockWorkflow>["edges"],
  };
}

/** Checks exported graphs against the plugin import boundary rules: no edge crosses a container
 *  boundary (except Iteration entry edges) and every Loop has exactly one inner Start. */
function expectLoopContainersWellFormed(document: {
  nodes: Array<{
    id: string;
    parentId?: string;
    data: { kind?: string; containerId?: string };
  }>;
  edges: Array<{ source: string; target: string }>;
}) {
  const containerById = new Map(
    document.nodes.map((node) => [
      node.id,
      node.data.containerId ?? node.parentId ?? null,
    ]),
  );
  for (const loop of document.nodes.filter(
    (node) => node.data.kind === "loop",
  )) {
    const starts = document.nodes.filter(
      (node) =>
        node.data.kind === "start" &&
        (containerById.get(node.id) ?? null) === loop.id,
    );
    expect(starts).toHaveLength(1);
  }
  for (const edge of document.edges) {
    const source = document.nodes.find((node) => node.id === edge.source);
    if (source?.data.kind === "iteration") {
      continue;
    }
    expect(containerById.get(edge.source) ?? null).toBe(
      containerById.get(edge.target) ?? null,
    );
  }
}

/** Adds a foreach (Iteration) container with a parentId-only member Agent. */
function withIterationContainer(
  workflow: ReturnType<typeof createMockWorkflow>,
): ReturnType<typeof createMockWorkflow> {
  const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
  const iteration = {
    id: "iter-1",
    type: "workflow",
    position: { x: 200, y: 120 },
    data: {
      kind: "iteration",
      title: "For each",
      description: "",
      iterationConfig: {
        iteratorSelector: ["start", "items"],
        collectSelector: ["iter-agent", "output"],
        errorStrategy: "fail",
        maxIterations: 10,
      },
    },
  };
  const child = {
    ...agent,
    id: "iter-agent",
    parentId: "iter-1",
    position: { x: 80, y: 240 },
    data: { ...agent.data, title: "Iteration agent" },
  };
  return {
    ...workflow,
    nodes: [...workflow.nodes, iteration, child] as unknown as ReturnType<
      typeof createMockWorkflow
    >["nodes"],
    edges: [
      ...workflow.edges,
      {
        id: "e-start-iter",
        source: "start",
        target: "iter-1",
        type: "workflow",
      },
      {
        id: "e-iter-agent",
        source: "iter-1",
        sourceHandle: "iteration-entry",
        target: "iter-agent",
        type: "workflow",
      },
    ] as unknown as ReturnType<typeof createMockWorkflow>["edges"],
  };
}

describe("parseWorkflowImportFile", () => {
  it("rejects files that are not JSON objects", () => {
    expect(parseWorkflowImportFile("[]")).toEqual({
      ok: false,
      failure: { reason: "invalidJson", location: null },
    });
  });

  it("locates JSON syntax errors with the surrounding lines", () => {
    const result = parseWorkflowImportFile(
      '{\n  "name": "Flow"\n  "nodes": []\n}',
    );
    expect(result.ok).toBe(false);
    if (result.ok || result.failure.reason !== "invalidJson") {
      throw new Error("expected a JSON syntax failure");
    }
    // Engines that omit the offset still produce a readable, location-free failure.
    if (result.failure.location !== null) {
      expect(result.failure.location).toEqual({
        line: 3,
        column: 3,
        excerpt: [
          { number: 2, text: '  "name": "Flow"' },
          { number: 3, text: '  "nodes": []' },
          { number: 4, text: "}" },
        ],
      });
    }
  });

  it("rejects graphs with node kinds this editor cannot render", () => {
    expect(
      parseWorkflowImportFile(
        JSON.stringify({
          name: "Flow",
          nodes: [{ data: { kind: "teleport" } }],
          edges: [],
        }),
      ),
    ).toEqual({
      ok: false,
      failure: { reason: "unknownNodeKind", kind: "teleport" },
    });
  });

  it("rejects envelopes without a name or graph arrays", () => {
    expect(
      parseWorkflowImportFile(
        JSON.stringify({ name: " ", nodes: [], edges: [] }),
      ),
    ).toEqual({ ok: false, failure: { reason: "missingName" } });
    expect(
      parseWorkflowImportFile(JSON.stringify({ name: "Flow", nodes: [] })),
    ).toEqual({ ok: false, failure: { reason: "missingGraph" } });
  });

  it("fills optional metadata so the runtime normalizer receives strings", () => {
    expect(
      parseWorkflowImportFile(
        JSON.stringify({ name: "Flow", nodes: [], edges: [] }),
      ),
    ).toEqual({
      ok: true,
      skillDigests: {},
      workflow: {
        name: "Flow",
        nodes: [],
        edges: [],
        id: "",
        description: "",
        updatedAt: "",
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });
  });
});

describe("workflow inactivity setting transfer", () => {
  it("rejects a minute override before creating a preview or draft", () => {
    const graph = createMockWorkflow("en-US");
    const agent = graph.nodes.find((node) => node.data.kind === "agent")!;
    Object.assign(agent.data.agentConfig!, {
      promptInactivity: { waitMinutes: 75 },
    });
    expect(parseWorkflowImportFile(JSON.stringify(graph))).toMatchObject({
      ok: false,
      failure: {
        reason: "invalidAgentConfig",
        detail: "unsupported agentConfig.promptInactivity",
      },
    });
  });
  it.each([undefined, null, "timeout", "wait", "unbounded"] as const)(
    "exports and imports the frozen snapshot policy %s despite later draft edits",
    (promptInactivity) => {
      const workflow = createMockWorkflow("en-US");
      const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
      if (promptInactivity !== undefined) {
        agent.data.agentConfig!.promptInactivity = promptInactivity;
      }
      const snapshot = parseWorkflowGraph(
        serializeWorkflowGraph({
          ...workflow,
          edges: workflow.edges.map(({ id, source, target }) => ({
            id,
            source,
            target,
          })),
        }),
      );
      agent.data.agentConfig!.promptInactivity = "timeout";

      const exported = workflowExportDocument(workflow, snapshot);
      const imported = parseWorkflowImportFile(JSON.stringify(exported));

      expect(imported).toEqual({
        ok: true,
        skillDigests: {},
        workflow: exported,
      });
      expect(exported.nodes).toEqual(snapshot.nodes);
      if (promptInactivity === undefined) {
        expect(
          exported.nodes.find((node) => node.id === agent.id)!.data.agentConfig,
        ).not.toHaveProperty("promptInactivity");
      }
    },
  );
});

describe("invalid completion declarations survive normalization", () => {
  it.each([
    { name: "array completion", completion: [] as unknown, version: 4 },
    { name: "string completion", completion: "bad" as unknown, version: 4 },
    { name: "boolean completion", completion: true as unknown, version: 4 },
    {
      name: "string schema version",
      completion: { files: [{ path: "a.md" }] },
      version: "3" as unknown as 3,
    },
  ])(
    "$name reaches the import validator instead of being dropped",
    ({ completion, version }) => {
      const workflow = createMockWorkflow("en-US");
      const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
      agent.data.agentConfig = {
        ...agent.data.agentConfig!,
        schemaVersion: version,
        completion,
      } as typeof agent.data.agentConfig;

      // This is the editor load/save path: normalization, graph codec, then export/import.
      const nodes = normalizeWorkflowNodeAgentConfigs(workflow.nodes);
      const snapshot = parseWorkflowGraph(
        serializeWorkflowGraph({
          nodes,
          edges: workflow.edges.map(({ id, source, target }) => ({
            id,
            source,
            target,
          })),
          viewport: workflow.viewport,
          annotations: workflow.annotations,
          globalVariables: workflow.globalVariables,
          description: workflow.description,
        }),
      );
      const normalizedAgent = snapshot.nodes.find(
        (node) => node.id === agent.id,
      )!;
      expect(normalizedAgent.data.agentConfig?.completion).toEqual(completion);
      expect(normalizedAgent.data.agentConfig?.schemaVersion).toBe(version);

      const exported = workflowExportDocument(workflow, snapshot);
      const imported = parseWorkflowImportFile(JSON.stringify(exported));
      expect(imported.ok).toBe(false);
      if (imported.ok || imported.failure.reason !== "invalidAgentConfig") {
        throw new Error("expected an invalid Agent configuration failure");
      }
    },
  );
});

describe("completion declaration transfer", () => {
  it("exports and imports the version and every declared file", () => {
    const workflow = createMockWorkflow("en-US");
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 4,
      completion: {
        files: [
          { path: "reports/*.md" },
          { path: "reports/final.md", mustChange: true },
        ],
      },
    };
    const snapshot = parseWorkflowGraph(
      serializeWorkflowGraph({
        ...workflow,
        edges: workflow.edges.map(({ id, source, target }) => ({
          id,
          source,
          target,
        })),
      }),
    );
    const exported = workflowExportDocument(workflow, snapshot);
    const imported = parseWorkflowImportFile(JSON.stringify(exported));

    expect(imported).toEqual({
      ok: true,
      skillDigests: {},
      workflow: exported,
    });
    const importedAgent = (
      imported.ok ? imported.workflow : undefined
    )?.nodes.find((node) => node.id === agent.id);
    expect(importedAgent?.data.agentConfig).toMatchObject({
      schemaVersion: 4,
      completion: {
        files: [
          { path: "reports/*.md" },
          { path: "reports/final.md", mustChange: true },
        ],
      },
    });
  });

  it.each([
    {
      name: "version 3 with completion",
      config: { schemaVersion: 3, completion: { files: [{ path: "a.md" }] } },
      detail: "requires agentConfig.schemaVersion 4",
    },
    {
      name: "an unsupported version",
      config: { schemaVersion: 11 },
      detail:
        "unsupported agentConfig.schemaVersion 11; supported versions are 3 through 10",
    },
    {
      name: "handoff without version 6",
      config: { schemaVersion: 5, handoff: true },
      detail: "agentConfig.handoff requires agentConfig.schemaVersion 6",
    },
    {
      name: "a non-boolean handoff",
      config: { schemaVersion: 6, handoff: null },
      detail: "agentConfig.handoff must be a boolean",
    },
    {
      name: "an unsupported completion field",
      config: {
        schemaVersion: 4,
        completion: { files: [{ path: "a.md" }], criteria: [] },
      },
      detail: "only files and checklist are defined",
    },
    {
      name: "a checklist below version 10",
      config: {
        schemaVersion: 9,
        interactive: true,
        completionSignal: "agent",
        completion: { checklist: true },
      },
      detail: "requires agentConfig.schemaVersion 10",
    },
    {
      name: "a checklist with an end_turn policy",
      config: {
        schemaVersion: 10,
        interactive: true,
        completionSignal: "end_turn",
        completion: { checklist: true },
      },
      detail: "requires completionSignal agent",
    },
    {
      name: "a checklist on a non-interactive node",
      config: {
        schemaVersion: 10,
        interactive: false,
        completionSignal: "agent",
        completion: { checklist: true },
      },
      detail: "requires an interactive Agent node",
    },
    {
      name: "a checklist value that is not true",
      config: {
        schemaVersion: 10,
        interactive: true,
        completionSignal: "agent",
        completion: { checklist: false },
      },
      detail: "completion.checklist must be true",
    },
    {
      name: "an empty completion object",
      config: {
        schemaVersion: 10,
        interactive: true,
        completionSignal: "agent",
        completion: {},
      },
      detail: "files or checklist: true",
    },
  ])("refuses $name instead of dropping it", ({ config, detail }) => {
    const workflow = createMockWorkflow("en-US");
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      ...config,
    } as typeof agent.data.agentConfig;
    const result = parseWorkflowImportFile(JSON.stringify(workflow));
    expect(result.ok).toBe(false);
    if (result.ok || result.failure.reason !== "invalidAgentConfig") {
      throw new Error("expected an invalid Agent configuration failure");
    }
    expect(result.failure.nodeTitle).toBe(agent.data.title);
    expect(result.failure.detail).toContain(detail);
  });

  it("imports v10 checklist nodes together with handoff and task verdict and refuses container checklists", () => {
    const workflow = createMockWorkflow("en-US");
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 10,
      interactive: true,
      completionSignal: "agent",
      handoff: true,
      failureBlock: { criteria: "checks pass" },
      completion: { checklist: true },
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);

    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      completion: {
        files: [{ path: "reports/plan.md", mustChange: true }],
        checklist: true,
      },
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);

    // A container member may write v10 without the checklist key but cannot opt in.
    agent.parentId = "iter-1";
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      completion: { files: [{ path: "reports/plan.md" }] },
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      completion: { checklist: true },
    };
    const containerChecklist = parseWorkflowImportFile(
      JSON.stringify(workflow),
    );
    expect(containerChecklist.ok).toBe(false);
    if (
      containerChecklist.ok ||
      containerChecklist.failure.reason !== "invalidAgentConfig"
    ) {
      throw new Error("expected an invalid Agent configuration failure");
    }
    expect(containerChecklist.failure.detail).toContain("Loop or Iteration");
  });

  it("enforces schemaVersion 9 for foreach interactive and while interactive failureBlock while keeping legacy while compat", () => {
    const workflow = createMockWorkflow("en-US");
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;

    // foreach interactive rejects v8, accepts v9.
    agent.parentId = "iter-1";
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
    };
    const foreachV8 = parseWorkflowImportFile(JSON.stringify(workflow));
    expect(foreachV8.ok).toBe(false);
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);

    // while interactive without failureBlock keeps legacy v8 compat even when real Loop members
    // carry both parentId and data.containerId; with failureBlock requires v9 + agent.
    agent.parentId = "loop-1";
    agent.data.containerId = "loop-1";
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
      completionSignal: "agent",
      failureBlock: { criteria: "checks pass" },
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(false);
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
      completionSignal: "agent",
      failureBlock: { criteria: "checks pass" },
    };
    expect(parseWorkflowImportFile(JSON.stringify(workflow)).ok).toBe(true);

    // Re-saving or exporting a legacy while v8 interactive graph upgrades it to v9 automatically
    // without requiring the user to touch the Agent node's controls (ADR D1.2 / V03).
    agent.parentId = "loop-1";
    agent.data.containerId = "loop-1";
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
    };
    delete agent.data.agentConfig.failureBlock;
    const saved = JSON.parse(serializeWorkflowGraph(workflow));
    const savedAgent = saved.nodes.find(
      (node: { id: string }) => node.id === agent.id,
    );
    expect(savedAgent.data.agentConfig.schemaVersion).toBe(9);
    const exported = JSON.parse(serializeWorkflowExport(workflow, {}));
    expect(exported.schemaVersion).toBe(2);
    const exportedAgent = exported.nodes.find(
      (node: { id: string }) => node.id === agent.id,
    );
    expect(exportedAgent.data.agentConfig.schemaVersion).toBe(9);
  });

  it("round-trips legal v8 failureBlock configs in foreach and while containers without stripping", () => {
    for (const scope of ["foreach", "while"] as const) {
      const workflow = createMockWorkflow("en-US");
      const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
      if (scope === "foreach") {
        agent.parentId = "iter-1";
      } else {
        agent.data.containerId = "loop-1";
      }
      agent.data.agentConfig = {
        ...agent.data.agentConfig!,
        schemaVersion: 8,
        interactive: false,
        failureBlock: { criteria: `all ${scope} checks pass` },
      };

      const exported = serializeWorkflowExport(workflow, {});
      expect(JSON.parse(exported).schemaVersion).toBe(
        scope === "while" ? 2 : undefined,
      );
      const imported = parseWorkflowImportFile(exported);
      expect(imported.ok).toBe(true);
      if (!imported.ok) {
        throw new Error(`expected ${scope} v8 export to re-import cleanly`);
      }
      const roundTripped = imported.workflow.nodes.find(
        (node) => node.id === agent.id,
      );
      expect(roundTripped?.data.agentConfig?.schemaVersion).toBe(8);
      expect(roundTripped?.data.agentConfig?.failureBlock).toEqual({
        criteria: `all ${scope} checks pass`,
      });
    }
  });
});

describe("collectWorkflowDependencies", () => {
  it("merges repeated bindings and sorts actionable rows first", () => {
    const nodes = [
      { data: { kind: "start", title: "Start" } },
      agentNode("Analyze", ["ora/github"], ["review"]),
      agentNode("Fix", ["ora/github", "acme/missing"], ["broken"]),
    ];
    const plugins = [
      mcpPlugin("ora/github", "GitHub"),
      mcpPlugin("ora/sentry", "Sentry"),
    ];
    const skills = [
      skill("review", "available"),
      skill("broken", "unavailable"),
    ];

    expect(collectWorkflowDependencies(nodes, plugins, skills)).toEqual([
      {
        kind: "mcp",
        id: "acme/missing",
        label: "acme/missing",
        status: "missing",
        fix: "install",
        enabled: true,
        nodeTitles: ["Fix"],
      },
      {
        kind: "skill",
        id: "broken",
        label: "broken",
        status: "unavailable",
        fix: "reviewSkill",
        enabled: false,
        nodeTitles: ["Fix"],
      },
      {
        kind: "mcp",
        id: "ora/github",
        label: "GitHub",
        status: "installed",
        fix: null,
        enabled: true,
        nodeTitles: ["Analyze", "Fix"],
      },
      {
        kind: "skill",
        id: "review",
        label: "review",
        status: "installed",
        fix: null,
        enabled: false,
        nodeTitles: ["Analyze"],
      },
    ]);
  });

  it("keeps unreadable Skill packages unknown and sorts them before unavailable ones", () => {
    const nodes = [agentNode("Analyze", [], ["review", "locked", "broken"])];
    const skills = [
      skill("review", "available"),
      skill("locked", "unknown"),
      skill("broken", "unavailable"),
    ];

    expect(collectWorkflowDependencies(nodes, [], skills)).toEqual([
      {
        kind: "skill",
        id: "locked",
        label: "locked",
        status: "unknown",
        fix: "reviewSkill",
        enabled: false,
        nodeTitles: ["Analyze"],
      },
      {
        kind: "skill",
        id: "broken",
        label: "broken",
        status: "unavailable",
        fix: "reviewSkill",
        enabled: false,
        nodeTitles: ["Analyze"],
      },
      {
        kind: "skill",
        id: "review",
        label: "review",
        status: "installed",
        fix: null,
        enabled: false,
        nodeTitles: ["Analyze"],
      },
    ]);
  });

  it("labels a retired local catalog ID by its local Skill name", () => {
    const currentLocal: Skill = {
      ...skill("review", "available"),
      id: "new-local-uuid",
    };
    expect(
      collectWorkflowDependencies(
        [agentNode("Review", [], ["old-local-uuid"])],
        [],
        [currentLocal],
        ["old-local-uuid"],
        { "old-local-uuid": "review" },
      ),
    ).toEqual([
      {
        kind: "skill",
        id: "old-local-uuid",
        label: "review",
        status: "missing",
        fix: "importSkill",
        enabled: false,
        nodeTitles: ["Review"],
      },
    ]);
  });

  it("routes unusable MCPs to configuration or the plugin manager", () => {
    const plugins = [
      mcpPlugin("ora/tavily", "Tavily", {
        configuration: { state: "available", completeness: "incomplete" },
      }),
      mcpPlugin("ora/broken", "Broken", {
        installationValidity: {
          validity: "invalid_declaration",
          errorCode: "manifest_invalid",
        },
      }),
    ];
    expect(
      collectWorkflowDependencies(
        [agentNode("Search", ["ora/tavily", "ora/broken"], [])],
        plugins,
        [],
      ).map(({ id, status, fix }) => ({ id, status, fix })),
    ).toEqual([
      { id: "ora/tavily", status: "unavailable", fix: "configureMcp" },
      { id: "ora/broken", status: "unavailable", fix: "manageMcp" },
    ]);
  });

  it("treats invalid MCP packages as installed but unavailable", () => {
    const plugins = [
      mcpPlugin("ora/github", "GitHub", {
        installationValidity: {
          validity: "invalid_declaration",
          errorCode: "manifest_invalid",
        },
      }),
    ];
    expect(
      collectWorkflowDependencies(
        [agentNode("Analyze", ["ora/github"], [])],
        plugins,
        [],
      ).map((dependency) => dependency.status),
    ).toEqual(["unavailable"]);
  });
});

describe("summarizeWorkflowTransfer", () => {
  it("counts executable nodes, Agent nodes, and globals", () => {
    expect(
      summarizeWorkflowTransfer({
        nodes: [
          { data: { kind: "start", title: "Start" } },
          agentNode("Analyze", [], []),
        ],
        globalVariables: [{}, {}],
      }),
    ).toEqual({ nodeCount: 2, agentCount: 1, globalVariableCount: 2 });
  });
});

describe("export and import file names", () => {
  it("embeds the published version and round-trips it on import", () => {
    const fileName = workflowExportFileName("Release: check", "v1.2.0");
    expect(fileName).toBe("Release  check.v1.2.0.reactflow.json");
    expect(importPublishVersion(fileName, "Release: check")).toBe("v1.2.0");
  });

  it("keeps the draft export name and falls back to the stem", () => {
    expect(workflowExportFileName("Flow")).toBe("Flow.reactflow.json");
    expect(workflowExportFileName("///")).toBe("workflow.reactflow.json");
    expect(importPublishVersion("Flow.reactflow.json", "Flow")).toBe("Flow");
  });

  it("lets the backend mint a version when the candidate is reserved", () => {
    expect(importPublishVersion("draft.json", "draft")).toBeNull();
  });
});

it("exports local catalog IDs as local references without changing the draft or losing plugin sources", () => {
  const workflow = createMockWorkflow("en-US");
  const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
  agent.data.agentConfig!.skills = [
    "local-uuid",
    "deleted-uuid",
    "plugin:official/review:review",
    "review",
    "ns:review",
    "official/review",
    "local:review",
    "unknown-uuid",
  ].map((skillId) => ({ skillId, enabled: skillId !== "local-uuid" }));
  const before = structuredClone(workflow);
  const exported = workflowExportDocument(workflow, null, {
    "local-uuid": "review",
    "deleted-uuid": "old-review",
  });
  expect(
    exported.nodes.find((node) => node.id === agent.id)?.data.agentConfig
      ?.skills,
  ).toEqual(
    // The local ID and the `local:review` already in the graph are one Skill, so they export as
    // one binding, enabled because one of them was.
    [
      "local:review",
      "local:old-review",
      "plugin:official/review:review",
      "review",
      "ns:review",
      "official/review",
      "unknown-uuid",
    ].map((skillId) => ({ skillId, enabled: true })),
  );
  expect(workflow).toEqual(before);
});

it("exports a selection-free document from a draft whose node and note are selected", () => {
  const workflow = createMockWorkflow("en-US");
  const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;
  agent.selected = true;
  workflow.annotations = [
    {
      id: "note-1",
      type: "annotation",
      position: { x: 0, y: 0 },
      selected: true,
      data: { text: "check", theme: "yellow" },
    },
  ];
  const before = structuredClone(workflow);

  const exported = workflowExportDocument(workflow, null);

  expect(JSON.stringify(exported)).not.toContain('"selected"');
  expect(exported.nodes.find((node) => node.id === agent.id)?.data).toEqual(
    agent.data,
  );
  // Export shaping never mutates the live editor graph.
  expect(workflow).toEqual(before);
});

it("reports a missing local Skill once, with plugin Skills only as replacements", () => {
  const workflow = createMockWorkflow("en-US");
  const agents = workflow.nodes.filter((node) => node.data.kind === "agent");
  for (const node of agents) {
    node.data.agentConfig!.mcps = [];
    node.data.agentConfig!.skills = [];
  }
  agents[0]!.data.agentConfig!.skills = [
    { skillId: "local:review", enabled: false },
    { skillId: "local:notes", enabled: true },
  ];
  agents[1]!.data.agentConfig!.skills = [
    { skillId: "local:Review", enabled: true },
  ];
  const plugin: Skill = {
    id: "plugin:official/pack:review",
    namespace: "official/pack",
    name: "review",
    description: "",
    availability: "available",
    source: {
      kind: "plugin",
      pluginId: "official/pack",
      origin: { kind: "official" },
    },
  };
  expect(collectWorkflowDependencies(workflow.nodes, [], [plugin])).toEqual([
    {
      kind: "skill",
      id: "local:review",
      label: "review",
      status: "missing",
      fix: null,
      replacements: [plugin],
      enabled: true,
      nodeTitles: [agents[0]!.data.title, agents[1]!.data.title],
    },
    {
      kind: "skill",
      id: "local:notes",
      label: "notes",
      status: "missing",
      fix: "importSkill",
      enabled: true,
      nodeTitles: [agents[0]!.data.title],
    },
  ]);
});

describe("serializeWorkflowExport", () => {
  const digests = { review: `sha256:${"a".repeat(64)}` };
  const workflow = createMockWorkflow("en-US");

  it("leaves digests out when they would make the file too large to import", () => {
    const empty = new TextEncoder().encode(
      serializeWorkflowExport({ ...workflow, description: "" }, {}),
    ).length;
    // Multi-byte text, because the limit counts bytes and not characters.
    const description = "é".repeat(
      Math.floor((MAX_WORKFLOW_IMPORT_BYTES - empty) / 2) - 10,
    );
    const text = serializeWorkflowExport({ ...workflow, description }, digests);
    expect(JSON.parse(text)).toMatchObject({ description });
    expect(JSON.parse(text)).not.toHaveProperty("skillDigests");
    expect(new TextEncoder().encode(text).length).toBeLessThanOrEqual(
      MAX_WORKFLOW_IMPORT_BYTES,
    );
  });

  it.each([undefined, "failBranch"] as const)(
    "writes digests at the root where import reads them (failure strategy %s)",
    (failureStrategy) => {
      const text = serializeWorkflowExport(
        {
          ...workflow,
          nodes: workflow.nodes.map((node) =>
            node.data.kind === "agent"
              ? { ...node, data: { ...node.data, failureStrategy } }
              : node,
          ),
        },
        digests,
      );
      const document = JSON.parse(text);
      expect(document.schemaVersion).toBe(
        failureStrategy === undefined ? undefined : 3,
      );
      expect(document.skillDigests).toEqual({ "local:review": digests.review });
      expect(parseWorkflowImportFile(text)).toMatchObject({
        ok: true,
        skillDigests: { "local:review": digests.review },
      });
    },
  );

  it("writes top-level schemaVersion 2 for a While-Loop workflow without failBranch", () => {
    const workflow = withLoopContainer(createMockWorkflow("en-US"));
    const text = serializeWorkflowExport(workflow, digests);
    const document = JSON.parse(text);
    expect(document.schemaVersion).toBe(2);
    expect(document).not.toHaveProperty("graph");
    expect(document.nodes).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: "loop-1",
          data: expect.objectContaining({ kind: "loop" }),
        }),
        expect.objectContaining({
          id: "loop-entry",
          parentId: "loop-1",
          data: expect.objectContaining({
            kind: "start",
            containerId: "loop-1",
          }),
        }),
        expect.objectContaining({
          id: "refine-agent",
          parentId: "loop-1",
          data: expect.objectContaining({ containerId: "loop-1" }),
        }),
      ]),
    );
    expect(document.edges).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          source: "loop-entry",
          target: "refine-agent",
        }),
      ]),
    );
    expectLoopContainersWellFormed(document);
    expect(document.skillDigests).toEqual({ "local:review": digests.review });
    const imported = parseWorkflowImportFile(text);
    expect(imported).toMatchObject({
      ok: true,
      skillDigests: { "local:review": digests.review },
    });
    if (imported.ok) {
      expect(
        (imported.workflow as unknown as { schemaVersion?: number })
          .schemaVersion,
      ).toBe(2);
    }
  });

  it("wraps a While-Loop workflow with failBranch in v3 and keeps schemaVersion 2 inside graph", () => {
    const workflow = withLoopContainer(createMockWorkflow("en-US"), {
      failBranch: true,
    });
    const text = serializeWorkflowExport(workflow, digests);
    const document = JSON.parse(text);
    expect(document.schemaVersion).toBe(3);
    expect(document.graph.schemaVersion).toBe(2);
    expect(document).not.toHaveProperty("nodes");
    expect(document.graph.nodes).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: "loop-1",
          data: expect.objectContaining({ kind: "loop" }),
        }),
        expect.objectContaining({
          id: "loop-entry",
          parentId: "loop-1",
          data: expect.objectContaining({
            kind: "start",
            containerId: "loop-1",
          }),
        }),
        expect.objectContaining({
          id: "refine-agent",
          parentId: "loop-1",
          data: expect.objectContaining({
            containerId: "loop-1",
            failureStrategy: "failBranch",
          }),
        }),
        expect.objectContaining({
          id: "fallback-agent",
          parentId: "loop-1",
          data: expect.objectContaining({ containerId: "loop-1" }),
        }),
      ]),
    );
    expect(document.graph.edges).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          source: "loop-entry",
          target: "refine-agent",
        }),
        expect.objectContaining({
          source: "refine-agent",
          sourceHandle: "fail",
          target: "fallback-agent",
        }),
      ]),
    );
    expectLoopContainersWellFormed(document.graph);
    expect(document.skillDigests).toEqual({ "local:review": digests.review });
    expect(parseWorkflowImportFile(text)).toMatchObject({
      ok: true,
      skillDigests: { "local:review": digests.review },
    });
  });

  it("preserves schemaVersion 2 when exporting a historical published Loop snapshot", () => {
    const workflow = withLoopContainer(createMockWorkflow("en-US"));
    const stageLayout = {
      stages: [{ id: "s1", name: "Review", color: "blue" }],
      byNode: { "refine-agent": "s1", "removed-agent": "s1" },
    };
    workflow.stageLayout = stageLayout;
    const snapshot = parseWorkflowGraph(serializeWorkflowGraph(workflow));
    expect(snapshot.schemaVersion).toBe(2);
    // Edit the live draft after publication; exporting the snapshot must still carry Loop metadata.
    workflow.stageLayout = { stages: [], byNode: {} };
    workflow.nodes = workflow.nodes.map((node) =>
      node.id === "refine-agent"
        ? { ...node, data: { ...node.data, title: "Draft edit" } }
        : node,
    );
    const exported = workflowExportDocument(workflow, snapshot);
    const text = serializeWorkflowExport(exported, {});
    const document = JSON.parse(text);
    expect(document.schemaVersion).toBe(2);
    expect(
      document.nodes.some(
        (node: { id: string; data: { title?: string } }) =>
          node.id === "refine-agent" && node.data.title === "Draft edit",
      ),
    ).toBe(false);
    expect(document.stageLayout).toEqual(stageLayout);
    expect(parseWorkflowImportFile(text)).toMatchObject({
      ok: true,
      workflow: { stageLayout },
    });
  });

  it("keeps flat and foreach-only workflows free of Loop schemaVersion 2", () => {
    const flat = JSON.parse(
      serializeWorkflowExport(createMockWorkflow("en-US"), {}),
    );
    expect(flat).not.toHaveProperty("schemaVersion");

    const foreachWorkflow = withIterationContainer(createMockWorkflow("en-US"));
    const foreachDocument = JSON.parse(
      serializeWorkflowExport(foreachWorkflow, {}),
    );
    expect(foreachDocument).not.toHaveProperty("schemaVersion");
    expect(foreachDocument.nodes).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: "iter-1",
          data: expect.objectContaining({ kind: "iteration" }),
        }),
        expect.objectContaining({
          id: "iter-agent",
          parentId: "iter-1",
        }),
      ]),
    );
    expect(
      parseWorkflowImportFile(JSON.stringify(foreachDocument)),
    ).toMatchObject({ ok: true });
  });
});
