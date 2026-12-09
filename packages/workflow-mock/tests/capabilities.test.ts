import { describe, expect, it } from "vitest";
import {
  createMockWorkflowCapabilities,
  supportsWorkflowNodeScope,
} from "../src/capabilities";

describe("workflow node scopes", () => {
  it("allows Agent, Script, Condition, and Aggregator inside an iteration region", () => {
    const capabilities = createMockWorkflowCapabilities("en-US");

    expect(
      capabilities.nodeTypes
        .filter((nodeType) => supportsWorkflowNodeScope(nodeType, "iteration"))
        .map((nodeType) => nodeType.kind),
    ).toEqual(["agent", "script", "condition", "aggregator"]);
  });

  it("keeps exit nodes inside loops while preserving the outer catalog", () => {
    const capabilities = createMockWorkflowCapabilities("en-US");

    expect(
      capabilities.nodeTypes
        .filter((nodeType) => supportsWorkflowNodeScope(nodeType, "workflow"))
        .map((nodeType) => nodeType.kind),
    ).toEqual([
      "start",
      "agent",
      "script",
      "condition",
      "aggregator",
      "iteration",
      "loop",
      "output",
    ]);
    expect(
      capabilities.nodeTypes
        .filter((nodeType) => supportsWorkflowNodeScope(nodeType, "loop"))
        .map((nodeType) => nodeType.kind),
    ).toEqual(["agent", "script", "condition", "output", "loopExit"]);
  });
});
