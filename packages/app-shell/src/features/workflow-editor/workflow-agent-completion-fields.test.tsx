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
import { serializeWorkflowGraph } from "@ora/workflow-runtime";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { WorkflowInspector } from "./workflow-inspector";

/** Builds an interactive Agent node whose configuration is edited by the inspector. */
function agentNode(
  overrides: Partial<WorkflowAgentConfig> = {},
): Node<WorkflowNodeData, "workflow"> {
  return {
    id: "agent-1",
    type: "workflow",
    position: { x: 0, y: 0 },
    data: {
      kind: "agent",
      title: "Review",
      description: "",
      agentConfig: {
        ...createMockWorkflowCapabilities("en-US").defaultAgentConfig,
        interactive: true,
        ...overrides,
      } as WorkflowAgentConfig,
    },
  };
}

/** Applies inspector edits to local state and exposes the persisted Agent contract. */
function Harness({ node }: { node: Node<WorkflowNodeData, "workflow"> }) {
  const [current, setCurrent] = useState(node);
  return (
    <AppI18nProvider>
      <WorkflowInspector
        variableCatalog={[]}
        node={current}
        capabilities={createMockWorkflowCapabilities("en-US")}
        onUpdate={setCurrent}
        onDelete={() => undefined}
        onCloseNode={() => undefined}
      />
      <pre data-testid="agent-config">
        {JSON.stringify(
          JSON.parse(
            serializeWorkflowGraph({
              nodes: [current],
              edges: [],
              viewport: { x: 0, y: 0, zoom: 1 },
            }),
          ).nodes[0].data.agentConfig,
        )}
      </pre>
    </AppI18nProvider>
  );
}

/** Reads the Agent contract exactly as it would be serialized into the graph. */
function persistedConfig(): Record<string, unknown> {
  return JSON.parse(screen.getByTestId("agent-config").textContent ?? "");
}

describe("Agent completion files", () => {
  it("persists enabled task criteria and removes the gate without dropping v4 declarations", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const completion = { files: [{ path: "report.md", mustChange: true }] };
    render(
      <Harness
        node={agentNode({ interactive: false, schemaVersion: 4, completion })}
      />,
    );
    const gate = screen.getByRole("switch", {
      name: "Block the workflow if the task fails its criteria",
    });
    await user.click(gate);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 5,
      failureBlock: { criteria: "" },
      completion,
    });
    await user.type(
      screen.getByLabelText("Success criteria"),
      "All tests pass",
    );
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 5,
      failureBlock: { criteria: "All tests pass" },
      completion,
    });
    await user.click(gate);
    expect(persistedConfig()).not.toHaveProperty("failureBlock");
    expect(persistedConfig()).toMatchObject({ schemaVersion: 4, completion });
  });

  it("enables a scoped automatic verdict with v8 and removes the gate with version fallback", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={{
          ...agentNode({ interactive: false, schemaVersion: 3 }),
          parentId: "iteration",
        }}
      />,
    );
    const gate = screen.getByRole("switch", {
      name: "Block the workflow if the task fails its criteria",
    });
    await user.click(gate);
    await user.type(screen.getByLabelText("Success criteria"), "Checks pass");
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 8,
      failureBlock: { criteria: "Checks pass" },
    });
    await user.click(gate);
    expect(persistedConfig()).not.toHaveProperty("failureBlock");
    expect(persistedConfig().schemaVersion).toBe(3);
  });

  it("enables interactive verdicts with an explicit agent signal and preserves handoff on removal", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 6,
          completionSignal: "end_turn",
          handoff: true,
        })}
      />,
    );
    const gate = screen.getByRole("switch", {
      name: "Block the workflow if the task fails its criteria",
    });
    await user.click(gate);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 7,
      completionSignal: "agent",
      handoff: true,
      failureBlock: { criteria: "" },
    });
    expect(
      screen.getByText(
        "Completion strategy changed to Agent completion signal.",
      ),
    ).toBeInTheDocument();
    await user.click(gate);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 6,
      completionSignal: "agent",
      handoff: true,
    });
    expect(persistedConfig()).not.toHaveProperty("failureBlock");
  });

  it("adds paths and writes version 4 with the first declaration", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode()} />);

    expect(persistedConfig()).not.toHaveProperty("completion");
    expect(persistedConfig().schemaVersion).toBe(3);
    expect(
      screen.getByText("No files declared; completion does no file check."),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add file" }));
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 4,
      completion: { files: [{ path: "" }] },
    });

    await user.type(screen.getByLabelText("File 1 path"), "reports/*.md");
    await user.click(screen.getByRole("switch", { name: /must change/iu }));

    expect(persistedConfig()).toMatchObject({
      schemaVersion: 4,
      completion: {
        files: [{ path: "reports/*.md", mustChange: true }],
      },
    });
  });

  it("shows a localized path error inline and clears it after keyboard correction", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode()} />);

    await user.click(screen.getByRole("button", { name: "Add file" }));
    const input = screen.getByLabelText("File 1 path");
    await user.click(input);
    expect(input).toHaveFocus();
    await user.type(input, "../outside.md");

    expect(input).toHaveAttribute("aria-invalid", "true");
    const error = screen.getByRole("alert");
    expect(error).toHaveTextContent("The path must not contain a .. segment.");
    expect(input).toHaveAttribute(
      "aria-describedby",
      expect.stringContaining(error.id),
    );

    await user.clear(input);
    await user.type(input, "reports/*.md");
    await user.tab();
    expect(input).toHaveAttribute("aria-invalid", "false");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("keeps declaration order and removes files without losing the others", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode()} />);

    await user.click(screen.getByRole("button", { name: "Add file" }));
    await user.type(screen.getByLabelText("File 1 path"), "reports/*.md");
    await user.click(screen.getByRole("button", { name: "Add file" }));
    await user.type(screen.getByLabelText("File 2 path"), "reports/final.md");

    expect(persistedConfig()).toMatchObject({
      completion: {
        files: [{ path: "reports/*.md" }, { path: "reports/final.md" }],
      },
    });

    await user.click(screen.getByRole("button", { name: "Remove file 1" }));
    expect(persistedConfig()).toMatchObject({
      completion: { files: [{ path: "reports/final.md" }] },
    });
    expect(screen.getByLabelText("File 1 path")).toHaveValue(
      "reports/final.md",
    );

    await user.click(screen.getByRole("button", { name: "Remove file 1" }));
    expect(persistedConfig()).not.toHaveProperty("completion");
    expect(persistedConfig().schemaVersion).toBe(3);
  });

  it("keeps version 4 when the last file is removed from a signal node", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({ schemaVersion: 4, completionSignal: "agent" })}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Add file" }));
    await user.type(screen.getByLabelText("File 1 path"), "reports/*.md");
    await user.click(screen.getByRole("button", { name: "Remove file 1" }));

    expect(persistedConfig()).not.toHaveProperty("completion");
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 4,
      completionSignal: "agent",
    });
  });

  it("writes version 4 and the agent policy when auto-accept is enabled", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode()} />);

    const toggle = document.getElementById(
      "workflow-agent-auto-accept-completion",
    );
    expect(toggle).not.toBeNull();
    await user.click(toggle as HTMLElement);

    expect(persistedConfig()).toMatchObject({
      schemaVersion: 4,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
    });
  });

  it("keeps version 6 on a handoff node when the interactive completion policy changes", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode({ schemaVersion: 6, handoff: true })} />);

    const toggle = document.getElementById(
      "workflow-agent-auto-accept-completion",
    );
    expect(toggle).not.toBeNull();
    await user.click(toggle as HTMLElement);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 6,
      handoff: true,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
    });
  });

  it("keeps version 6 on a node that still carries handoff: false", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(<Harness node={agentNode({ schemaVersion: 6, handoff: false })} />);

    const toggle = document.getElementById(
      "workflow-agent-auto-accept-completion",
    );
    expect(toggle).not.toBeNull();
    await user.click(toggle as HTMLElement);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 6,
      handoff: false,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
    });
  });

  it("explains that files are checked on completion and shows declared count", async () => {
    await appI18n.changeLanguage("en-US");
    render(<Harness node={agentNode()} />);

    expect(
      screen.getByText(
        /Files are checked when you click complete: a missing file or an unchanged `mustChange` file blocks completion/,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("0 / 32 files")).toBeInTheDocument();
  });
  it("keeps a malformed file row visible and lets the author correct it", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          schemaVersion: 4,
          completion: JSON.parse('{"files":[null]}'),
        })}
      />,
    );

    const input = screen.getByLabelText("File 1 path");
    expect(input).toHaveValue("");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(persistedConfig()).toMatchObject({ completion: { files: [null] } });
    await user.type(input, "reports/fixed.md");
    expect(input).toHaveAttribute("aria-invalid", "false");
    expect(persistedConfig()).toMatchObject({
      completion: { files: [{ path: "reports/fixed.md" }] },
    });
  });

  it("auto-switches completionSignal to agent when enabling failureBlock inside foreach and while and preserves handoff and files", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const completion = {
      files: [{ path: "reports/summary.md", mustChange: true }],
    };

    for (const scope of [
      { parentId: "iter-1", containerId: undefined },
      { parentId: "loop-1", containerId: "loop-1" },
    ]) {
      const base = agentNode({
        interactive: true,
        schemaVersion: 9,
        completionSignal: "end_turn",
        handoff: true,
        completion,
      });
      const scopedNode: Node<WorkflowNodeData, "workflow"> = {
        ...base,
        parentId: scope.parentId,
        data: {
          ...base.data,
          ...(scope.containerId ? { containerId: scope.containerId } : {}),
        },
      };

      const { unmount } = render(<Harness node={scopedNode} />);
      const gate = screen.getByRole("switch", {
        name: "Block the workflow if the task fails its criteria",
      });
      await user.click(gate);
      expect(persistedConfig()).toMatchObject({
        schemaVersion: 9,
        interactive: true,
        completionSignal: "agent",
        handoff: true,
        completion,
        failureBlock: { criteria: "" },
      });
      expect(
        screen.getByText(
          "Completion strategy changed to Agent completion signal.",
        ),
      ).toBeInTheDocument();

      await user.type(screen.getByLabelText("Success criteria"), "Checks pass");
      expect(persistedConfig()).toMatchObject({
        schemaVersion: 9,
        failureBlock: { criteria: "Checks pass" },
      });

      // Disabling failureBlock removes only failureBlock and keeps completionSignal: "agent".
      await user.click(gate);
      expect(persistedConfig()).not.toHaveProperty("failureBlock");
      expect(persistedConfig()).toMatchObject({
        schemaVersion: 9,
        interactive: true,
        completionSignal: "agent",
        handoff: true,
        completion,
      });
      unmount();
    }
  });

  it("normalizes autoAcceptAgentCompletion inside a foreach region and removes it on end_turn or disabling interactive", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={{
          ...agentNode({
            interactive: true,
            schemaVersion: 9,
            completionSignal: "agent",
          }),
          parentId: "iter-1",
        }}
      />,
    );

    const autoAccept = document.getElementById(
      "workflow-agent-auto-accept-completion",
    ) as HTMLElement;
    expect(autoAccept).not.toBeNull();
    await user.click(autoAccept);
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 9,
      interactive: true,
      completionSignal: "agent",
      autoAcceptAgentCompletion: true,
    });

    // Switching completionSignal back to end_turn must remove autoAcceptAgentCompletion.
    const signalTrigger = document.getElementById(
      "workflow-agent-completion-signal",
    ) as HTMLElement;
    await user.click(signalTrigger);
    await user.click(await screen.findByRole("option", { name: /end/i }));
    expect(persistedConfig().completionSignal).toBe("end_turn");
    expect(persistedConfig()).not.toHaveProperty("autoAcceptAgentCompletion");

    // Re-enable agent + autoAccept, then disable interactive mode: autoAccept must be stripped and schemaVersion downgraded.
    await user.click(signalTrigger);
    await user.click(await screen.findByRole("option", { name: /agent/i }));
    await user.click(
      document.getElementById(
        "workflow-agent-auto-accept-completion",
      ) as HTMLElement,
    );
    expect(persistedConfig().autoAcceptAgentCompletion).toBe(true);

    await user.click(screen.getByRole("switch", { name: "Interactive mode" }));
    expect(persistedConfig().interactive).toBe(false);
    expect(persistedConfig()).not.toHaveProperty("autoAcceptAgentCompletion");
    expect(persistedConfig()).not.toHaveProperty("completionSignal");
    expect(persistedConfig().schemaVersion).toBe(3);
  });

  it("downgrades schemaVersion to the minimum required capability version after disabling scoped interactive mode", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const base = agentNode({
      interactive: true,
      schemaVersion: 9,
      completionSignal: "agent",
      completion: { files: [{ path: "out.md" }] },
    });
    const { unmount } = render(
      <Harness node={{ ...base, parentId: "iter-1" }} />,
    );

    // Disabling interactive while completion.files remains downgrades v9 -> v4 (not v3).
    await user.click(screen.getByRole("switch", { name: "Interactive mode" }));
    expect(persistedConfig()).toMatchObject({
      interactive: false,
      schemaVersion: 4,
      completion: { files: [{ path: "out.md" }] },
    });
    unmount();

    // Legacy while interactive v8 upgrades to v9 on failureBlock, then falls back to v6 when handoff remains.
    const legacyWhile = agentNode({
      interactive: true,
      schemaVersion: 8,
      handoff: true,
    });
    render(
      <Harness
        node={{
          ...legacyWhile,
          parentId: "loop-1",
          data: { ...legacyWhile.data, containerId: "loop-1" },
        }}
      />,
    );
    const gate = screen.getByRole("switch", {
      name: "Block the workflow if the task fails its criteria",
    });
    await user.click(gate);
    expect(persistedConfig().schemaVersion).toBe(9);
    await user.click(gate);
    await user.click(screen.getByRole("switch", { name: "Interactive mode" }));
    expect(persistedConfig()).toMatchObject({
      interactive: false,
      handoff: true,
      schemaVersion: 6,
    });
  });
});

describe("Agent runtime deliverable checklist editor", () => {
  /** Reads the checklist switch rendered inside the completion section. */
  function checklistSwitch(): HTMLElement {
    const element = document.getElementById(
      "workflow-agent-completion-checklist",
    );
    if (element === null) {
      throw new Error("checklist switch is rendered");
    }
    return element;
  }

  it("writes schemaVersion 10 when enabled and falls back to the lowest remaining version", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 4,
          completionSignal: "agent",
          completion: { files: [{ path: "out.md" }] },
        })}
      />,
    );

    await user.click(checklistSwitch());
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 10,
      completionSignal: "agent",
      completion: { files: [{ path: "out.md" }], checklist: true },
    });

    // Closing the checklist removes the key and falls back to the files-only version 4.
    await user.click(checklistSwitch());
    expect(persistedConfig().schemaVersion).toBe(4);
    expect(persistedConfig().completion).toEqual({
      files: [{ path: "out.md" }],
    });
    expect(persistedConfig().completion).not.toHaveProperty("checklist");
  });

  it("enables a checklist-only declaration and clears it when disabled", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 3,
          completionSignal: "agent",
        })}
      />,
    );

    await user.click(checklistSwitch());
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 10,
      completionSignal: "agent",
      completion: { checklist: true },
    });
    expect(persistedConfig().completion).not.toHaveProperty("files");

    await user.click(checklistSwitch());
    expect(persistedConfig()).not.toHaveProperty("completion");
    // The explicit agent policy remains, so the node keeps the v4 completion field version.
    expect(persistedConfig().schemaVersion).toBe(4);
  });

  it("keeps completion.checklist when the last static file is removed", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 10,
          completionSignal: "agent",
          completion: { files: [{ path: "out.md" }], checklist: true },
        })}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Remove file 1" }));

    expect(persistedConfig()).toMatchObject({
      schemaVersion: 10,
      completion: { checklist: true },
    });
    expect(persistedConfig().completion).not.toHaveProperty("files");

    // Adding a file back keeps the checklist beside the new files array.
    await user.click(screen.getByRole("button", { name: "Add file" }));
    expect(persistedConfig()).toMatchObject({
      schemaVersion: 10,
      completion: { checklist: true, files: [{ path: "" }] },
    });
  });

  it("removes the checklist and a checklist-only completion when interactive is turned off", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    const withFiles = render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 10,
          completionSignal: "agent",
          completion: { files: [{ path: "out.md" }], checklist: true },
        })}
      />,
    );

    await user.click(screen.getByRole("switch", { name: "Interactive mode" }));
    expect(persistedConfig()).toMatchObject({
      interactive: false,
      schemaVersion: 4,
      completion: { files: [{ path: "out.md" }] },
    });
    expect(persistedConfig().completion).not.toHaveProperty("checklist");
    withFiles.unmount();

    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 10,
          completionSignal: "agent",
          completion: { checklist: true },
        })}
      />,
    );
    await user.click(screen.getByRole("switch", { name: "Interactive mode" }));
    expect(persistedConfig()).not.toHaveProperty("completion");
    expect(persistedConfig()).toMatchObject({
      interactive: false,
      schemaVersion: 3,
    });
  });

  it("disables the checklist with a hint for end_turn, containers and non-interactive nodes", async () => {
    await appI18n.changeLanguage("en-US");
    const endTurn = render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 4,
          completionSignal: "end_turn",
          completion: { files: [{ path: "out.md" }] },
        })}
      />,
    );
    expect(checklistSwitch()).toBeDisabled();
    expect(
      screen.getByText(
        'The deliverable checklist requires the completion rule "agent explicit signal".',
      ),
    ).toBeInTheDocument();
    endTurn.unmount();

    const containerNode = agentNode({
      interactive: true,
      schemaVersion: 9,
      completionSignal: "agent",
      completion: { files: [{ path: "out.md" }] },
    });
    const container = render(
      <Harness
        node={{
          ...containerNode,
          parentId: "iter-1",
          data: { ...containerNode.data, containerId: "loop-1" },
        }}
      />,
    );
    expect(checklistSwitch()).toBeDisabled();
    expect(
      screen.getByText(
        "The deliverable checklist is only supported on root-level Agent nodes; container members are not supported yet.",
      ),
    ).toBeInTheDocument();
    container.unmount();

    render(
      <Harness
        node={agentNode({
          interactive: false,
          schemaVersion: 4,
          completionSignal: "agent",
          completion: { files: [{ path: "out.md" }] },
        })}
      />,
    );
    expect(checklistSwitch()).toBeDisabled();
    expect(
      screen.getByText(
        "The deliverable checklist is only supported on interactive Agent nodes.",
      ),
    ).toBeInTheDocument();
  });

  it("localizes the disabled checklist hint in Chinese", async () => {
    await appI18n.changeLanguage("zh-CN");
    render(
      <Harness
        node={agentNode({
          interactive: false,
          schemaVersion: 4,
          completionSignal: "agent",
          completion: { files: [{ path: "out.md" }] },
        })}
      />,
    );
    expect(checklistSwitch()).toBeDisabled();
    expect(
      screen.getByText("交付物清单仅支持交互式 Agent 节点。"),
    ).toBeInTheDocument();
  });

  it("refuses to switch completionSignal to end_turn while the checklist is enabled", async () => {
    await appI18n.changeLanguage("en-US");
    const user = userEvent.setup();
    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 10,
          completionSignal: "agent",
          completion: { checklist: true },
        })}
      />,
    );

    expect(
      screen.getByText(
        'The runtime deliverable checklist is enabled, so the completion rule must stay "agent explicit signal"; turn off the checklist first to switch it.',
      ),
    ).toBeInTheDocument();
    await user.click(
      document.getElementById(
        "workflow-agent-completion-signal",
      ) as HTMLElement,
    );
    const endTurnOption = await screen.findByRole("option", { name: /end/i });
    expect(endTurnOption).toHaveAttribute("aria-disabled", "true");
    await user.keyboard("{Escape}");
    expect(persistedConfig().completionSignal).toBe("agent");
    expect(persistedConfig().schemaVersion).toBe(10);
  });

  it("explains invalid imported checklist configurations inline", async () => {
    await appI18n.changeLanguage("en-US");
    const invalidValue = render(
      <Harness
        node={agentNode({
          interactive: false,
          schemaVersion: 4,
          completion: JSON.parse('{"checklist":false}'),
        })}
      />,
    );
    expect(checklistSwitch()).not.toBeChecked();
    expect(
      screen.getByText(
        "completion.checklist must be explicitly true; false, null or other values are rejected by graph validation.",
      ),
    ).toBeInTheDocument();
    invalidValue.unmount();

    render(
      <Harness
        node={agentNode({
          interactive: true,
          schemaVersion: 4,
          completionSignal: "agent",
          completion: { checklist: true },
        })}
      />,
    );
    // The switch stays usable so an invalid configuration can be turned off.
    expect(checklistSwitch()).toBeChecked();
    expect(checklistSwitch()).toBeEnabled();
    expect(
      screen.getByText(
        "This configuration cannot keep the deliverable checklist (it needs a root interactive Agent, completionSignal: agent and schemaVersion 10).",
      ),
    ).toBeInTheDocument();
  });
});
