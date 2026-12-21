import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import type { Node } from "@xyflow/react";
import {
  createMockWorkflowCapabilities,
  type WorkflowAgentConfig,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { WorkflowInspector } from "./workflow-inspector";

/** Keeps inspector edits in the same persisted node contract the editor saves. */
function Harness({ config = {} }: { config?: Partial<WorkflowAgentConfig> }) {
  const [node, setNode] = useState<Node<WorkflowNodeData, "workflow">>({
    id: "agent",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "agent",
      title: "Research",
      description: "",
      agentConfig: {
        ...createMockWorkflowCapabilities("en-US").defaultAgentConfig,
        ...config,
      },
    },
  });
  return (
    <AppI18nProvider>
      <WorkflowInspector
        node={node}
        capabilities={createMockWorkflowCapabilities("en-US")}
        variableCatalog={[]}
        onUpdate={setNode}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
      <pre data-testid="agent-config">
        {JSON.stringify(node.data.agentConfig)}
      </pre>
    </AppI18nProvider>
  );
}

function savedConfig(): WorkflowAgentConfig {
  return JSON.parse(screen.getByTestId("agent-config").textContent ?? "{}");
}

describe("Agent node handoff setting", () => {
  it("defaults off and writes schemaVersion 6 when enabled", async () => {
    await appI18n.changeLanguage("en-US");
    render(<Harness />);
    const toggle = screen.getByRole("switch", { name: "Node handoff" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(savedConfig()).not.toHaveProperty("handoff");
    await userEvent.click(toggle);
    expect(savedConfig()).toMatchObject({ handoff: true, schemaVersion: 6 });
  });

  it("removes the field and falls back to the required version when disabled", async () => {
    await appI18n.changeLanguage("en-US");
    render(
      <Harness
        config={{
          schemaVersion: 6,
          handoff: true,
          interactive: true,
          completionSignal: "agent",
        }}
      />,
    );
    const toggle = screen.getByRole("switch", { name: "Node handoff" });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await userEvent.click(toggle);
    const next = savedConfig();
    expect(next).not.toHaveProperty("handoff");
    expect(next.schemaVersion).toBe(4);
    expect(next.completionSignal).toBe("agent");
  });
});
