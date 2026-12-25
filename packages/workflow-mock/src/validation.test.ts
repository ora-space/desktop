import { describe, expect, it } from "vitest";
import { createMockWorkflow } from "./fixtures";
import { isDemoWorkflow } from "./validation";

describe("isDemoWorkflow scoped interactive agent rules", () => {
  it("treats Loop members with both parentId and containerId as while scope", () => {
    const workflow = createMockWorkflow("en-US");
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;

    // foreach interactive requires schemaVersion 9.
    agent.parentId = "iter-1";
    delete agent.data.containerId;
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
    };
    expect(isDemoWorkflow(workflow)).toBe(true);

    // Real Loop members carry both parentId and data.containerId; legacy v8 while
    // interactive without failureBlock must stay valid.
    agent.parentId = "loop-1";
    agent.data.containerId = "loop-1";
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
    };
    expect(isDemoWorkflow(workflow)).toBe(true);

    // while interactive with failureBlock requires schemaVersion 9 + completionSignal agent.
    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 8,
      interactive: true,
      completionSignal: "agent",
      failureBlock: { criteria: "checks pass" },
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    agent.data.agentConfig = {
      ...agent.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
      completionSignal: "agent",
      failureBlock: { criteria: "checks pass" },
    };
    expect(isDemoWorkflow(workflow)).toBe(true);
  });

  it("validates full-graph foreach and while interactive failureBlock combinations", () => {
    const workflow = createMockWorkflow("en-US");
    const start = workflow.nodes.find((node) => node.data.kind === "start")!;
    const agent = workflow.nodes.find((node) => node.data.kind === "agent")!;

    workflow.nodes = [
      start,
      {
        id: "iter-1",
        type: "workflow",
        position: { x: 200, y: 0 },
        data: { kind: "iteration", title: "For each", description: "" },
      },
      {
        ...agent,
        id: "iter-agent",
        parentId: "iter-1",
        data: {
          ...agent.data,
          containerId: undefined,
          agentConfig: {
            ...agent.data.agentConfig!,
            schemaVersion: 9,
            interactive: true,
            completionSignal: "end_turn",
            handoff: true,
            completion: { files: [{ path: "reports/out.md", mustChange: true }] },
          },
        },
      },
    ];
    workflow.edges = [
      {
        id: "e-start-iter",
        type: "workflow",
        source: start.id,
        target: "iter-1",
      },
    ];
    expect(isDemoWorkflow(workflow)).toBe(true);

    const member = workflow.nodes.find((node) => node.id === "iter-agent")!;
    // foreach interactive + failureBlock + handoff + completion.files with explicit agent signal is valid.
    member.data.agentConfig = {
      ...member.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
      completionSignal: "agent",
      handoff: true,
      completion: { files: [{ path: "reports/out.md", mustChange: true }] },
      failureBlock: { criteria: "All checks pass" },
    };
    expect(isDemoWorkflow(workflow)).toBe(true);

    // foreach interactive + failureBlock with end_turn or missing completionSignal is rejected.
    member.data.agentConfig = {
      ...member.data.agentConfig!,
      completionSignal: "end_turn",
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    delete member.data.agentConfig.completionSignal;
    expect(isDemoWorkflow(workflow)).toBe(false);

    // foreach interactive + failureBlock at v8 is rejected.
    member.data.agentConfig = {
      ...member.data.agentConfig!,
      schemaVersion: 8,
      completionSignal: "agent",
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    // Empty criteria or unknown failureBlock keys are rejected.
    member.data.agentConfig = {
      ...member.data.agentConfig!,
      schemaVersion: 9,
      completionSignal: "agent",
      failureBlock: { criteria: "   " },
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    member.data.agentConfig = {
      ...member.data.agentConfig!,
      failureBlock: {
        criteria: "All checks pass",
        extra: true,
      } as unknown as { criteria: string },
    };
    expect(isDemoWorkflow(workflow)).toBe(false);

    // while interactive + failureBlock + handoff + completion.files with explicit agent signal is valid.
    const loop = workflow.nodes.find((node) => node.id === "iter-1")!;
    loop.data = {
      ...loop.data,
      kind: "loop",
      title: "While",
      loopConfig: {
        maxIterations: 3,
        maxIterationsBehavior: "fail",
        variables: [],
        until: { logic: "and", conditions: [] },
        outputs: [],
      },
    };
    member.data.containerId = loop.id;
    member.data.agentConfig = {
      ...member.data.agentConfig!,
      schemaVersion: 9,
      interactive: true,
      completionSignal: "agent",
      handoff: true,
      completion: { files: [{ path: "reports/out.md", mustChange: true }] },
      failureBlock: { criteria: "All checks pass" },
    };
    expect(isDemoWorkflow(workflow)).toBe(true);

    // while interactive + failureBlock with end_turn is rejected.
    member.data.agentConfig.completionSignal = "end_turn";
    expect(isDemoWorkflow(workflow)).toBe(false);
  });
});
