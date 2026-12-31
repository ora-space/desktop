import { describe, expect, it } from "vitest";
import {
  WORKFLOW_AGENT_COMPLETION_MAX_FILES,
  WORKFLOW_AGENT_COMPLETION_MAX_PATH_BYTES,
  isWorkflowAgentCompletion,
  workflowAgentChecklistIssue,
  workflowAgentCompletionHasChecklist,
  workflowAgentCompletionIssues,
  workflowAgentCompletionPathIssue,
} from "../src/agent-completion";
import { createMockWorkflow } from "../src/fixtures";
import { normalizeWorkflowAgentConfig } from "../src/normalize-agent-config";
import type { WorkflowAgentConfig } from "../src/node-data";
import {
  isDemoWorkflow,
  isWorkflowAgentConfigVersionSupported,
  workflowAgentConfigVersion,
  workflowAgentFailureBlockIssue,
} from "../src/validation";

/** Rebuilds the mock workflow around one Agent configuration under test. */
function workflowWithAgentConfig(config: unknown) {
  const workflow = createMockWorkflow("en-US");
  const nodes = workflow.nodes.map((node) =>
    node.data.kind === "agent"
      ? {
          ...node,
          data: {
            ...node.data,
            agentConfig: config as WorkflowAgentConfig,
          },
        }
      : node,
  );
  return { ...workflow, nodes };
}

/** Reads the first Agent node configuration from a workflow fixture. */
function firstAgentConfig(): WorkflowAgentConfig {
  const node = createMockWorkflow("en-US").nodes.find(
    (candidate) => candidate.data.kind === "agent",
  );
  if (node === undefined) {
    throw new Error("fixture has an Agent node");
  }
  return node.data.agentConfig!;
}

describe("agent completion declarations", () => {
  it("accepts the supported wildcards and an omitted mustChange", () => {
    expect(
      workflowAgentCompletionIssues({
        files: [
          { path: "reports/*.md" },
          { path: "reports/**/final.md", mustChange: true },
          { path: "reports/?.md" },
        ],
      }),
    ).toEqual([]);
  });

  it("refuses unsupported fields instead of dropping them", () => {
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md" }],
        criteria: ["the plan is complete"],
      }),
    ).not.toEqual([]);
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md" }],
        checklist: [],
      }),
    ).not.toEqual([]);
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md", criteria: [] }],
      }),
    ).not.toEqual([]);
  });

  it("bounds the declaration count, path bytes, and path syntax", () => {
    expect(workflowAgentCompletionIssues({ files: [] })).not.toEqual([]);
    expect(
      workflowAgentCompletionIssues({
        files: Array.from(
          { length: WORKFLOW_AGENT_COMPLETION_MAX_FILES + 1 },
          (_, index) => ({ path: `file-${index}.md` }),
        ),
      }),
    ).not.toEqual([]);
    expect(
      workflowAgentCompletionPathIssue(
        "x".repeat(WORKFLOW_AGENT_COMPLETION_MAX_PATH_BYTES + 1),
      ),
    ).not.toBeNull();
    // Length is measured in UTF-8 bytes, not characters.
    expect(
      workflowAgentCompletionPathIssue(
        "名".repeat(
          Math.floor(WORKFLOW_AGENT_COMPLETION_MAX_PATH_BYTES / 3) + 1,
        ),
      ),
    ).not.toBeNull();
    for (const path of [
      "/absolute.md",
      "../outside.md",
      "a//b.md",
      "a/./b.md",
      "a\\b.md",
      "a/[0-9].md",
      "a/{one,two}.md",
      "!reports/*.md",
      "a/**b/c.md",
      "a/***/c.md",
      "CON",
      "reports/C:/plan.md",
      `${"a".repeat(256)}/file.md`,
      Array.from({ length: 34 }, (_, index) => `d${index}`).join("/"),
    ]) {
      expect(workflowAgentCompletionPathIssue(path), path).not.toBeNull();
    }
  });

  it("rejects an explicit null mustChange while accepting an omitted one", () => {
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md", mustChange: null }],
      }),
    ).not.toEqual([]);
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md" }],
      }),
    ).toEqual([]);
  });

  it("keeps the declared-completion type guard false for an absent declaration", () => {
    expect(isWorkflowAgentCompletion(undefined)).toBe(false);
    expect(isWorkflowAgentCompletion(null)).toBe(false);
    expect(isWorkflowAgentCompletion({ files: [{ path: "a.md" }] })).toBe(true);
  });

  it("validates the version 3/4 matrix on imported graphs", () => {
    const base = firstAgentConfig();
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, schemaVersion: 3 })),
    ).toBe(true);
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, schemaVersion: 4 })),
    ).toBe(true);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...base,
          schemaVersion: 4,
          completion: { files: [{ path: "reports/plan.md" }] },
        }),
      ),
    ).toBe(true);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...base,
          schemaVersion: 3,
          completion: { files: [{ path: "reports/plan.md" }] },
        }),
      ),
    ).toBe(false);
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, schemaVersion: 6 })),
    ).toBe(true);
  });

  it("requires v5 and an automatic Agent for a task verdict", () => {
    const base = {
      ...firstAgentConfig(),
      interactive: false,
      failureBlock: { criteria: "All checks pass" },
    };
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, schemaVersion: 5 })),
    ).toBe(true);
    expect(
      isDemoWorkflow(workflowWithAgentConfig({ ...base, schemaVersion: 4 })),
    ).toBe(false);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...base,
          schemaVersion: 5,
          interactive: true,
        }),
      ),
    ).toBe(false);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...base,
          schemaVersion: 5,
          failureBlock: { criteria: "  " },
        }),
      ),
    ).toBe(false);
  });

  it("requires v7 and an explicit agent signal for interactive task verdicts", () => {
    const base = {
      ...firstAgentConfig(),
      interactive: true,
      failureBlock: { criteria: "All checks pass" },
      handoff: true,
    };
    for (const schemaVersion of [3, 4, 5, 6, 7, 8]) {
      expect(
        isDemoWorkflow(
          workflowWithAgentConfig({
            ...base,
            schemaVersion,
            completionSignal: "agent",
          }),
        ),
      ).toBe(schemaVersion >= 7);
    }
    for (const completionSignal of ["end_turn", undefined]) {
      expect(
        isDemoWorkflow(
          workflowWithAgentConfig({
            ...base,
            schemaVersion: 7,
            completionSignal,
          }),
        ),
      ).toBe(false);
    }
  });

  it("normalizes completion explicitly and keeps the declared version", () => {
    const config: WorkflowAgentConfig = {
      ...firstAgentConfig(),
      schemaVersion: 4,
      completion: {
        files: [
          { path: "reports/*.md" },
          { path: "reports/final.md", mustChange: true },
        ],
      },
    };
    const normalized = normalizeWorkflowAgentConfig(config);
    expect(normalized.schemaVersion).toBe(4);
    expect(normalized.completion).toEqual({
      files: [
        { path: "reports/*.md" },
        { path: "reports/final.md", mustChange: true },
      ],
    });

    // A legacy config without completion stays without the field.
    const legacy = normalizeWorkflowAgentConfig(firstAgentConfig());
    expect(legacy).not.toHaveProperty("completion");
  });

  it("preserves the v4 declarations in v5 and selects v4 when the gate is removed", () => {
    const config: WorkflowAgentConfig = {
      ...firstAgentConfig(),
      schemaVersion: 5,
      interactive: false,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
      completion: { files: [{ path: "report.md", mustChange: true }] },
      failureBlock: { criteria: "All checks pass" },
    };
    expect(isDemoWorkflow(workflowWithAgentConfig(config))).toBe(true);
    expect(normalizeWorkflowAgentConfig(config)).toMatchObject({
      schemaVersion: 5,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
      completion: config.completion,
      failureBlock: config.failureBlock,
    });
    const disabled = { ...config, failureBlock: undefined };
    expect(workflowAgentConfigVersion(disabled)).toBe(4);
    expect(JSON.parse(JSON.stringify(disabled))).not.toHaveProperty(
      "failureBlock",
    );
    expect(
      workflowAgentFailureBlockIssue(config, /* inContainer */ true),
    ).toContain("schemaVersion 8");
    const scoped = { ...config, schemaVersion: 8 as const };
    expect(workflowAgentFailureBlockIssue(scoped, true)).toBeNull();
    expect(
      workflowAgentFailureBlockIssue({ ...scoped, interactive: true }, true),
    ).not.toBeNull();
    expect(workflowAgentConfigVersion(scoped, true)).toBe(8);
    expect(
      workflowAgentConfigVersion({ ...scoped, failureBlock: undefined }, true),
    ).toBe(4);
    for (const containment of ["parentId", "containerId"] as const) {
      const workflow = workflowWithAgentConfig(disabled);
      const nodes = workflow.nodes.map((node) => {
        if (node.data.kind !== "agent") return node;
        return containment === "parentId"
          ? { ...node, parentId: "foreach" }
          : { ...node, data: { ...node.data, containerId: "loop" } };
      });
      expect(isDemoWorkflow({ ...workflow, nodes })).toBe(true);
      expect(
        isDemoWorkflow({
          ...workflow,
          nodes: nodes.map((node) =>
            node.data.kind === "agent"
              ? {
                  ...node,
                  data: { ...node.data, agentConfig: config },
                }
              : node,
          ),
        }),
      ).toBe(false);
      // Full-graph validation accepts legal v8 failureBlock in both foreach and while containers.
      expect(
        isDemoWorkflow({
          ...workflow,
          nodes: nodes.map((node) =>
            node.data.kind === "agent"
              ? {
                  ...node,
                  data: { ...node.data, agentConfig: scoped },
                }
              : node,
          ),
        }),
      ).toBe(true);
    }
  });

  it("does not throw when a malformed completion is normalized for display", () => {
    const config = {
      ...firstAgentConfig(),
      completion: { criteria: [] },
    } as unknown as WorkflowAgentConfig;
    const normalized = normalizeWorkflowAgentConfig(config);
    expect(normalized.completion).toEqual({ criteria: [] });
    expect(isDemoWorkflow(workflowWithAgentConfig(config))).toBe(false);
  });

  it("accepts checklist-only declarations and rejects non-true checklist values", () => {
    expect(workflowAgentCompletionIssues({ checklist: true })).toEqual([]);
    expect(
      workflowAgentCompletionIssues({
        files: [{ path: "reports/plan.md" }],
        checklist: true,
      }),
    ).toEqual([]);
    for (const checklist of [false, null, "true", 1, []]) {
      expect(
        workflowAgentCompletionIssues({ checklist }),
        String(checklist),
      ).toEqual(["completion.checklist must be true"]);
    }
    expect(workflowAgentCompletionIssues({})).toEqual([
      "completion must declare files or checklist: true",
    ]);
    expect(
      workflowAgentCompletionIssues({ files: [], checklist: true }),
    ).not.toEqual([]);
    expect(
      workflowAgentCompletionIssues({ checklist: true, criteria: [] }),
    ).not.toEqual([]);
    expect(workflowAgentCompletionHasChecklist({ checklist: true })).toBe(true);
    expect(workflowAgentCompletionHasChecklist({ checklist: false })).toBe(
      false,
    );
  });

  it("selects version 10 first for a checklist and falls back to the lowest remaining version", () => {
    const base = firstAgentConfig();
    expect(
      workflowAgentConfigVersion({
        ...base,
        interactive: true,
        completionSignal: "agent",
        completion: { checklist: true },
      }),
    ).toBe(10);
    expect(
      workflowAgentConfigVersion({
        ...base,
        interactive: true,
        completionSignal: "agent",
        handoff: true,
        failureBlock: { criteria: "checks pass" },
        completion: { files: [{ path: "report.md" }], checklist: true },
      }),
    ).toBe(10);
    // Closing the checklist falls back to the existing minimum-version rules.
    expect(
      workflowAgentConfigVersion({
        ...base,
        interactive: true,
        completionSignal: "agent",
        completion: { files: [{ path: "report.md" }] },
      }),
    ).toBe(4);
    expect(
      workflowAgentConfigVersion({
        ...base,
        interactive: true,
        completionSignal: "agent",
        handoff: true,
        completion: { files: [{ path: "report.md" }] },
      }),
    ).toBe(6);
  });

  it("gates the checklist to v10 root interactive agents with an explicit agent signal", () => {
    const base = firstAgentConfig();
    const checklist = {
      ...base,
      schemaVersion: 10 as const,
      interactive: true,
      completionSignal: "agent" as const,
      completion: { checklist: true },
    };
    expect(isDemoWorkflow(workflowWithAgentConfig(checklist))).toBe(true);
    expect(workflowAgentChecklistIssue(checklist, "root")).toBeNull();

    // Lower schema versions cannot carry the checklist.
    for (const schemaVersion of [3, 4, 5, 6, 7, 8, 9] as const) {
      expect(
        isDemoWorkflow(
          workflowWithAgentConfig({ ...checklist, schemaVersion }),
        ),
        String(schemaVersion),
      ).toBe(false);
    }
    // `end_turn`, missing policy and non-interactive nodes cannot opt in.
    for (const completionSignal of ["end_turn", undefined] as const) {
      expect(
        isDemoWorkflow(
          workflowWithAgentConfig({ ...checklist, completionSignal }),
        ),
      ).toBe(false);
    }
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({ ...checklist, interactive: false }),
      ),
    ).toBe(false);
  });

  it("accepts v10 containers without a checklist and refuses a container checklist", () => {
    const base = firstAgentConfig();
    const containerWorkflow = (config: WorkflowAgentConfig) => {
      const workflow = workflowWithAgentConfig(config);
      return {
        ...workflow,
        nodes: workflow.nodes.map((node) =>
          node.data.kind === "agent"
            ? {
                ...node,
                parentId: "iter-1",
                data: { ...node.data, containerId: "loop-1" },
              }
            : node,
        ),
      };
    };
    const v10 = {
      ...base,
      schemaVersion: 10 as const,
      interactive: true,
      completionSignal: "agent" as const,
      handoff: true,
      completion: { files: [{ path: "report.md" }] },
      failureBlock: { criteria: "checks pass" },
    };
    expect(isDemoWorkflow(containerWorkflow(v10))).toBe(true);
    expect(
      isDemoWorkflow(
        containerWorkflow({
          ...v10,
          completion: { checklist: true },
        }),
      ),
    ).toBe(false);
    expect(
      workflowAgentChecklistIssue(
        {
          schemaVersion: 10,
          interactive: true,
          completionSignal: "agent",
          completion: { checklist: true },
        },
        "loop",
      ),
    ).toContain("Loop or Iteration");
  });

  it("accepts the full 3 through 10 version range and rejects higher versions", () => {
    expect(isWorkflowAgentConfigVersionSupported(3)).toBe(true);
    expect(isWorkflowAgentConfigVersionSupported(10)).toBe(true);
    expect(isWorkflowAgentConfigVersionSupported(11)).toBe(false);
    expect(isWorkflowAgentConfigVersionSupported(3.5)).toBe(false);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...firstAgentConfig(),
          schemaVersion: 10 as const,
          interactive: true,
          completionSignal: "agent",
        }),
      ),
    ).toBe(true);
    expect(
      isDemoWorkflow(
        workflowWithAgentConfig({
          ...firstAgentConfig(),
          schemaVersion: 11 as unknown as 10,
        }),
      ),
    ).toBe(false);
  });
});
