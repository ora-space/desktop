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
});
