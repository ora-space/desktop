import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import {
  createMockWorkflowCapabilities,
  createMockWorkflowLoopGroup,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import type { Node } from "@xyflow/react";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { WorkflowInspector } from "./workflow-inspector";

describe("Loop end conditions", () => {
  it("edits typed rules and logic, preserves the loop, and limits selection to visible values", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const group = createMockWorkflowLoopGroup({
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "zh-CN",
    });
    const loop = group.nodes[0]!;
    const agent = group.nodes.find((node) => node.data.kind === "agent")!;
    agent.data.agentConfig!.outputContract = {
      type: "structured",
      schema: {
        type: "object",
        properties: { passed: { type: "boolean" }, score: { type: "number" } },
        required: ["passed", "score"],
        additionalProperties: false,
      },
    };
    const unrelated = {
      ...agent,
      id: "unrelated",
      parentId: undefined,
      data: { ...agent.data, containerId: undefined },
    };
    let latest = loop;
    function Harness() {
      const [current, setCurrent] =
        useState<Node<WorkflowNodeData, "workflow">>(loop);
      return (
        <AppI18nProvider>
          <WorkflowInspector
            node={current}
            graphNodes={[...group.nodes, unrelated]}
            variableCatalog={[]}
            capabilities={createMockWorkflowCapabilities("zh-CN")}
            onUpdate={(next) => {
              latest = next;
              setCurrent(next);
            }}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </AppI18nProvider>
      );
    }
    render(<Harness />);
    expect(
      screen.getByRole("region", { name: "结束条件" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "移除条件" })).toBeEnabled();
    expect(screen.queryByLabelText("值 1")).not.toBeInTheDocument();
    await user.click(screen.getByLabelText("变量 1"));
    expect(
      screen.queryByRole("option", { name: "unrelated.output" }),
    ).not.toBeInTheDocument();
    expect(
      await screen.findByRole("option", { name: `${loop.id}.value` }),
    ).toBeInTheDocument();
    await user.click(
      await screen.findByRole("option", {
        name: `${agent.id}.structured_output.passed`,
      }),
    );
    await user.click(screen.getByLabelText("条件 1"));
    expect(
      screen.queryByRole("option", { name: "包含" }),
    ).not.toBeInTheDocument();
    await user.click(await screen.findByRole("option", { name: "等于" }));
    await user.click(screen.getByLabelText("值 1"));
    await user.click(await screen.findByRole("option", { name: "true" }));
    await user.click(screen.getByRole("button", { name: "添加条件" }));
    await user.click(screen.getByLabelText("变量 2"));
    await user.click(
      await screen.findByRole("option", {
        name: `${agent.id}.structured_output.score`,
      }),
    );
    await user.click(screen.getByLabelText("条件 2"));
    await user.click(await screen.findByRole("option", { name: "大于等于" }));
    await user.type(screen.getByLabelText("值 2"), "90");
    await user.click(screen.getByLabelText("结束条件组合方式 · 1"));
    await user.click(await screen.findByRole("option", { name: /OR/ }));
    await waitFor(() =>
      expect(latest.data.loopConfig).toEqual({
        ...loop.data.loopConfig,
        until: {
          logic: "or",
          conditions: [
            {
              variableSelector: [agent.id, "structured_output", "passed"],
              operator: "equals",
              value: true,
            },
            {
              variableSelector: [agent.id, "structured_output", "score"],
              operator: "greater_than_or_equal",
              value: 90,
            },
          ],
        },
      }),
    );
    await user.click(screen.getAllByRole("button", { name: "移除条件" })[1]!);
    expect(screen.getByRole("button", { name: "移除条件" })).toBeEnabled();
    expect(latest.data.loopConfig?.until.conditions).toEqual([
      {
        variableSelector: [agent.id, "structured_output", "passed"],
        operator: "equals",
        value: true,
      },
    ]);
    await user.click(screen.getByLabelText("变量 1"));
    await user.click(
      await screen.findByRole("option", { name: `${agent.id}.output` }),
    );
    expect(latest.data.loopConfig?.until.conditions).toEqual([
      {
        variableSelector: [agent.id, "output"],
        operator: "",
        value: undefined,
      },
    ]);
    await user.click(screen.getByLabelText("条件 1"));
    expect(
      screen.queryByRole("option", { name: "大于等于" }),
    ).not.toBeInTheDocument();
    await user.click(await screen.findByRole("option", { name: "包含" }));
    await user.type(screen.getByLabelText("值 1"), "true");
    expect(latest.data.loopConfig?.until.conditions).toEqual([
      {
        variableSelector: [agent.id, "output"],
        operator: "contains",
        value: "true",
      },
    ]);
    await user.click(screen.getByRole("button", { name: "移除条件" }));
    expect(latest.data.loopConfig?.until.conditions).toEqual([]);
    expect(screen.queryByLabelText("变量 1")).not.toBeInTheDocument();
  });

  it("tolerates malformed loop variables and resolves child members by containerId", async () => {
    await appI18n.changeLanguage("zh-CN");
    const user = userEvent.setup();
    const group = createMockWorkflowLoopGroup({
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "zh-CN",
    });
    const loop = group.nodes[0]!;
    const agent = group.nodes.find((node) => node.data.kind === "agent")!;
    // Member identified only by containerId (without parentId) must still be visible.
    const containerOnlyMember: Node<WorkflowNodeData, "workflow"> = {
      ...agent,
      id: "container-only-agent",
      parentId: undefined,
      data: { ...agent.data, containerId: loop.id },
    };

    const malformedCases: unknown[] = [
      { maxIterations: 3, until: { logic: "and", conditions: [] } },
      {
        maxIterations: 3,
        variables: { bad: true },
        until: { logic: "and", conditions: [] },
      },
      {
        maxIterations: 3,
        variables: [
          null,
          {
            name: "broken",
            valueType: 123,
            initial: { kind: "constant", value: "x" },
          },
        ],
        until: {
          logic: "and",
          conditions: [
            {
              variableSelector: [loop.id, "broken"],
              operator: "equals",
              value: "x",
            },
          ],
        },
      },
    ];

    for (const malformedConfig of malformedCases) {
      const brokenLoop: Node<WorkflowNodeData, "workflow"> = {
        ...loop,
        data: {
          ...loop.data,
          loopConfig: malformedConfig as WorkflowNodeData["loopConfig"],
        },
      };
      const { unmount } = render(
        <AppI18nProvider>
          <WorkflowInspector
            node={brokenLoop}
            graphNodes={[brokenLoop, containerOnlyMember]}
            variableCatalog={[]}
            capabilities={createMockWorkflowCapabilities("zh-CN")}
            onUpdate={() => undefined}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </AppI18nProvider>,
      );
      expect(
        screen.getByRole("region", { name: "结束条件" }),
      ).toBeInTheDocument();
      expect(
        screen.getByLabelText(
          appI18n.t("settings.workflow.field.loopInitialValue"),
        ),
      ).toBeDisabled();
      unmount();
    }

    // Malformed until conditions (e.g. [null]) and invalid logic must normalize to editable rules with "and".
    let normalizedUntilLoop: Node<WorkflowNodeData, "workflow"> = {
      ...loop,
      data: {
        ...loop.data,
        loopConfig: {
          ...loop.data.loopConfig!,
          until: {
            logic: "xor" as "and",
            conditions: [
              null as unknown as WorkflowNodeData["loopConfig"] extends {
                until: { conditions: (infer C)[] };
              }
                ? C
                : never,
              {
                variableSelector: [
                  agent.id,
                  123 as unknown as string,
                  "output",
                ],
                operator: 42 as unknown as string,
              },
            ],
          },
        },
      },
    };
    function MalformedUntilHarness() {
      const [current, setCurrent] = useState(normalizedUntilLoop);
      return (
        <AppI18nProvider>
          <WorkflowInspector
            node={current}
            graphNodes={[current, containerOnlyMember]}
            variableCatalog={[]}
            capabilities={createMockWorkflowCapabilities("zh-CN")}
            onUpdate={(next) => {
              normalizedUntilLoop = next;
              setCurrent(next);
            }}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </AppI18nProvider>
      );
    }
    const malformedUntilRender = render(<MalformedUntilHarness />);
    expect(screen.getByLabelText("结束条件组合方式 · 1")).toHaveTextContent(
      "AND",
    );
    await user.click(screen.getByLabelText("变量 1"));
    await user.click(
      await screen.findByRole("option", {
        name: "container-only-agent.output",
      }),
    );
    expect(normalizedUntilLoop.data.loopConfig?.until).toEqual({
      logic: "and",
      conditions: [
        {
          variableSelector: ["container-only-agent", "output"],
          operator: "",
          value: undefined,
        },
        {
          variableSelector: [agent.id, "output"],
          operator: "",
          value: undefined,
        },
      ],
    });
    malformedUntilRender.unmount();

    // Editing the first carried variable must preserve subsequent incomplete variables in place.
    const firstVariable = loop.data.loopConfig!.variables[0]!;
    const incompleteSecondVariable = {
      ...firstVariable,
      name: "",
      initial: { kind: "constant" as const, value: "draft-second" },
    };
    let preservedVarsLoop: Node<WorkflowNodeData, "workflow"> = {
      ...loop,
      data: {
        ...loop.data,
        loopConfig: {
          ...loop.data.loopConfig!,
          variables: [
            {
              ...firstVariable,
              initial: { kind: "constant", value: "a" },
            },
            incompleteSecondVariable,
          ],
        },
      },
    };
    function PreservedVarsHarness() {
      const [current, setCurrent] = useState(preservedVarsLoop);
      return (
        <AppI18nProvider>
          <WorkflowInspector
            node={current}
            graphNodes={[current, containerOnlyMember]}
            variableCatalog={[]}
            capabilities={createMockWorkflowCapabilities("zh-CN")}
            onUpdate={(next) => {
              preservedVarsLoop = next;
              setCurrent(next);
            }}
            onDelete={() => undefined}
            onCloseNode={() => undefined}
          />
        </AppI18nProvider>
      );
    }
    const preservedVarsRender = render(<PreservedVarsHarness />);
    const initialInput = screen.getByLabelText(
      appI18n.t("settings.workflow.field.loopInitialValue"),
    );
    expect(initialInput).toBeEnabled();
    await user.type(initialInput, "b");
    expect(preservedVarsLoop.data.loopConfig?.variables).toEqual([
      {
        ...firstVariable,
        initial: { kind: "constant", value: "ab" },
      },
      incompleteSecondVariable,
    ]);
    preservedVarsRender.unmount();

    // Verify containerId-only child appears in the condition selector.
    const cleanLoop: Node<WorkflowNodeData, "workflow"> = {
      ...loop,
      data: {
        ...loop.data,
        loopConfig: {
          ...loop.data.loopConfig!,
          until: {
            logic: "and",
            conditions: [{ variableSelector: [], operator: "" }],
          },
        },
      },
    };
    render(
      <AppI18nProvider>
        <WorkflowInspector
          node={cleanLoop}
          graphNodes={[cleanLoop, containerOnlyMember]}
          variableCatalog={[]}
          capabilities={createMockWorkflowCapabilities("zh-CN")}
          onUpdate={() => undefined}
          onDelete={() => undefined}
          onCloseNode={() => undefined}
        />
      </AppI18nProvider>,
    );
    await user.click(screen.getByLabelText("变量 1"));
    expect(
      await screen.findByRole("option", {
        name: "container-only-agent.output",
      }),
    ).toBeInTheDocument();
  });
});
