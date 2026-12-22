import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  createMockWorkflowCapabilities,
  createMockWorkflowNode,
} from "@ora/workflow-mock";
import type { DryRunWorkflowScriptResponse } from "@ora/contracts";
import { ContractsClientContext } from "../../contracts-client-context";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { createTestClient } from "../../test/contracts-transport";
import { ScriptNodeDetails } from "./script-node-details";
import { WorkflowInspector } from "./workflow-inspector";

describe("ScriptNodeDetails", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
  });

  it("lets authors select every interpreter by its labelled control and shows the corresponding default code", async () => {
    const user = userEvent.setup();
    const initial = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });
    function Inspector() {
      const [node, setNode] = useState(initial);
      return (
        <AppI18nProvider>
          <ScriptNodeDetails
            node={node}
            workflowOrigin="local"
            header={null}
            onUpdate={setNode}
            variableCatalog={[]}
          />
        </AppI18nProvider>
      );
    }
    render(<Inspector />);
    const code = () =>
      (
        screen.getByRole("textbox", {
          name: "Script code",
        }) as HTMLTextAreaElement
      ).value;
    expect(code()).toContain("def main(inputs)");
    for (const [language, snippet] of [
      ["JavaScript (Node.js)", "async function main(inputs)"],
      ["Bash", "ORA_OUTPUT_FILE"],
      ["PowerShell", "Set-Content"],
      ["Python", "def main(inputs)"],
    ]) {
      const runtime = screen.getByRole("combobox", { name: "Runtime" });
      await user.click(runtime);
      await user.click(await screen.findByRole("option", { name: language }));
      expect(runtime).toHaveTextContent(language);
      expect(code()).toContain(snippet);
    }
    const source = screen.getByRole("combobox", {
      name: appI18n.t("settings.workflow.script.sourceKind"),
    });
    await user.click(source);
    await user.click(
      await screen.findByRole("option", { name: "Workspace file" }),
    );
    const path = screen.getByRole("textbox", {
      name: appI18n.t("settings.workflow.script.filePath"),
    });
    await user.type(path, "scripts/check.py");
    expect(path).toHaveValue("scripts/check.py");
    expect(
      screen.getByRole("textbox", {
        name: appI18n.t("settings.workflow.script.fileArgs"),
      }),
    ).toBeEnabled();
  });

  it("explains the restriction for unknown origins and lets the author remove custom variables", async () => {
    const user = userEvent.setup();
    const onUpdate = vi.fn();
    const node = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });
    node.data.scriptConfig = {
      ...node.data.scriptConfig!,
      env: { APP_MODE: "report", " REGION ": "east" },
    };
    const details = (origin?: string) => (
      <AppI18nProvider>
        <ScriptNodeDetails
          node={node}
          workflowOrigin={origin}
          header={null}
          onUpdate={onUpdate}
          variableCatalog={[]}
        />
      </AppI18nProvider>
    );
    const { rerender } = render(details());
    const notice = /remove custom environment variables before running/i;
    expect(screen.getByText(notice)).toBeInTheDocument();
    expect(
      screen.getByRole("textbox", { name: "Value of APP_MODE" }),
    ).toBeEnabled();
    await user.click(screen.getByDisplayValue(/REGION/));
    await user.tab();
    expect(onUpdate).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Remove APP_MODE" }));
    expect(onUpdate.mock.calls[0]?.[0].data.scriptConfig.env).toEqual({
      " REGION ": "east",
    });
    rerender(details("local"));
    expect(screen.queryByText(notice)).not.toBeInTheDocument();
  });

  it("adds inputs/outputs and toggles automatic retry on a script node", async () => {
    const user = userEvent.setup();
    const onUpdate = vi.fn();
    const node = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });

    render(
      <AppI18nProvider>
        <ScriptNodeDetails
          node={node}
          header={<div>Header</div>}
          onUpdate={onUpdate}
          variableCatalog={[]}
        />
      </AppI18nProvider>,
    );

    expect(screen.getByText("Runtime")).toBeInTheDocument();
    expect(screen.getByText("Script code")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /add input/i }));
    expect(onUpdate).toHaveBeenCalledTimes(1);
    const afterInput = onUpdate.mock.calls[0][0];
    expect(afterInput.data.scriptConfig?.inputs).toHaveLength(1);

    await user.click(
      screen.getByRole("checkbox", { name: /enable automatic retry/i }),
    );
    expect(onUpdate).toHaveBeenCalledTimes(2);
    const afterRetry = onUpdate.mock.calls[1][0];
    expect(afterRetry.data.scriptConfig?.retry?.enabled).toBe(true);
  });

  it("runs a single-node mock dry-run, renders schema mismatch details, and syncs syncable outputs", async () => {
    const user = userEvent.setup();
    const onUpdate = vi.fn();
    const capturedRequests: unknown[] = [];
    const client = createTestClient({
      dryRunWorkflowScript: async (req) => {
        capturedRequests.push(req);
        return {
          dryRunId: req.dryRunId,
          status: "schema_mismatch",
          failureKind: "script_output_schema_mismatch",
          failureMessage:
            "structured output at $.result has type number, expected string",
          stdout: "hello from stdout\n",
          stderr: "minor warning\n",
          stdoutTruncated: false,
          stderrTruncated: false,
          exitCode: 0,
          durationMs: 24n,
          rawOutput: JSON.stringify(
            { result: 42, tags: ["a", "b"], stdout: "ignored" },
            null,
            2,
          ),
          schemaValidation: {
            status: "invalid",
            message:
              "structured output at $.result has type number, expected string",
            fields: [
              {
                name: "result",
                status: "type_mismatch",
                declaredType: "string",
                inferredType: "number",
                syncable: true,
                skipReason: null,
              },
              {
                name: "optionalResult",
                status: "missing",
                declaredType: "boolean",
                inferredType: null,
                syncable: false,
                skipReason: null,
              },
              {
                name: "tags",
                status: "extra",
                declaredType: null,
                inferredType: "array[string]",
                syncable: true,
                skipReason: null,
              },
              {
                name: "stdout",
                status: "extra",
                declaredType: null,
                inferredType: "string",
                syncable: false,
                skipReason: "output name is reserved by script system outputs",
              },
            ],
          },
        };
      },
    });

    const node = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });

    const config = node.data.scriptConfig;
    if (config === undefined) throw new Error("Expected a script node config");
    node.data.scriptConfig = {
      ...config,
      outputs: [
        { name: "optionalResult", valueType: "boolean" },
        { name: "result", valueType: "string" },
      ],
    };
    const renderDetails = (currentNode: typeof node) => (
      <AppI18nProvider>
        <ContractsClientContext.Provider value={client}>
          <ScriptNodeDetails
            node={currentNode}
            workflowId="editor-workflow"
            header={<div>Header</div>}
            onUpdate={onUpdate}
            variableCatalog={[]}
            workspaces={[{ id: "workspace-1", label: "Script repository" }]}
          />
        </ContractsClientContext.Provider>
      </AppI18nProvider>
    );
    const view = render(renderDetails(node));

    const mockInputsBox = screen.getByLabelText("Mock inputs (JSON)");
    fireEvent.change(mockInputsBox, {
      target: { value: '{"query":"ora"}' },
    });

    await user.click(screen.getByRole("button", { name: /run node/i }));

    expect(await screen.findByText("Schema mismatch")).toBeInTheDocument();
    expect(screen.getByText(/hello from stdout/)).toBeInTheDocument();
    expect(screen.getByText(/minor warning/)).toBeInTheDocument();
    expect(screen.getByText(/24 ms/)).toBeInTheDocument();
    expect(screen.getByText("Type mismatch")).toBeInTheDocument();
    expect(screen.getByText(/missing from this run/i)).toBeInTheDocument();
    expect(capturedRequests).toEqual([
      expect.objectContaining({
        workflowId: "editor-workflow",
        dryRunId: expect.any(String),
      }),
    ]);

    const syncButton = screen.getByRole("button", {
      name: /sync returned fields to output definitions/i,
    });
    expect(syncButton).toBeEnabled();
    fireEvent.change(mockInputsBox, { target: { value: "{}" } });
    expect(syncButton).toBeDisabled();
    expect(screen.getByText("Schema mismatch")).toBeInTheDocument();
    fireEvent.change(mockInputsBox, { target: { value: '{"query":"ora"}' } });
    expect(syncButton).toBeDisabled();
    await user.click(screen.getByRole("button", { name: /run node/i }));
    await waitFor(() => expect(syncButton).toBeEnabled());

    await user.click(
      screen.getByRole("combobox", { name: "Dry-run workspace" }),
    );
    await user.click(
      await screen.findByRole("option", { name: "Script repository" }),
    );
    expect(syncButton).toBeDisabled();
    expect(screen.getByText("Schema mismatch")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /run node/i }));
    await waitFor(() => expect(syncButton).toBeEnabled());
    expect(capturedRequests.at(-1)).toMatchObject({
      workspaceId: "workspace-1",
    });

    view.rerender(
      renderDetails({
        ...node,
        data: {
          ...node.data,
          scriptConfig: { ...node.data.scriptConfig, workingDir: "src" },
        },
      }),
    );
    expect(syncButton).toBeDisabled();
    expect(screen.getByText("Schema mismatch")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /run node/i }));
    await waitFor(() => expect(syncButton).toBeEnabled());
    await user.click(syncButton);

    expect(onUpdate).toHaveBeenCalledTimes(1);
    const updated = onUpdate.mock.calls[0][0];
    expect(updated.data.scriptConfig?.outputs).toEqual([
      { name: "optionalResult", valueType: "boolean" },
      { name: "result", valueType: "number" },
      { name: "tags", valueType: "array[string]" },
    ]);
    expect(
      screen.getByText(
        /Synced 2 output fields · Skipped 1 non-syncable fields \(stdout\)/,
      ),
    ).toBeInTheDocument();
  });

  it("rejects malformed mock inputs JSON before calling the backend", async () => {
    const user = userEvent.setup();
    const dryRunSpy = vi.fn();
    const client = createTestClient({
      dryRunWorkflowScript: async (req) => {
        dryRunSpy(req);
        throw new Error("should not be called");
      },
    });
    const node = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });

    render(
      <AppI18nProvider>
        <ContractsClientContext.Provider value={client}>
          <ScriptNodeDetails
            node={node}
            header={<div>Header</div>}
            onUpdate={vi.fn()}
            variableCatalog={[]}
          />
        </ContractsClientContext.Provider>
      </AppI18nProvider>,
    );

    fireEvent.change(screen.getByLabelText("Mock inputs (JSON)"), {
      target: { value: "[1, 2, 3]" },
    });
    await user.click(screen.getByRole("button", { name: /run node/i }));

    expect(
      screen.getByText("Mock inputs must be a valid JSON object"),
    ).toBeInTheDocument();
    expect(dryRunSpy).not.toHaveBeenCalled();
  });

  it.each(["unmounting", "stopping", "switching"])(
    "cancels an in-flight dry-run when %s",
    async (action) => {
      const user = userEvent.setup();
      const cancelledIds: string[] = [];
      let runningId: string | undefined;
      let resolveRun: ((res: DryRunWorkflowScriptResponse) => void) | null =
        null;
      const client = createTestClient({
        dryRunWorkflowScript: async (request) => {
          runningId = request.dryRunId;
          return await new Promise<DryRunWorkflowScriptResponse>((resolve) => {
            resolveRun = resolve;
          });
        },
        cancelWorkflowScriptDryRun: async (req) => {
          cancelledIds.push(req.dryRunId);
          return { cancelled: true };
        },
      });
      const node = createMockWorkflowNode({
        kind: "script",
        sequence: 1,
        position: { x: 0, y: 0 },
        locale: "en-US",
      });

      const capabilities = createMockWorkflowCapabilities("en-US", []);
      const renderInspector = (selectedNode: typeof node) => (
        <AppI18nProvider>
          <ContractsClientContext.Provider value={client}>
            <WorkflowInspector
              node={selectedNode}
              capabilities={capabilities}
              onUpdate={vi.fn()}
              onDelete={vi.fn()}
              onCloseNode={vi.fn()}
              variableCatalog={[]}
            />
          </ContractsClientContext.Provider>
        </AppI18nProvider>
      );
      const view = render(renderInspector(node));
      // At modest window heights the mock input and result must remain reachable.
      const scrollPanel = screen
        .getByRole("textbox", { name: "Mock inputs (JSON)" })
        .closest(".overflow-y-auto");
      expect(scrollPanel).toHaveClass("min-h-0", "flex-1");
      expect(scrollPanel).toContainElement(
        screen.getByRole("button", { name: /run node/i }),
      );

      await user.click(screen.getByRole("button", { name: /run node/i }));
      expect(
        await screen.findByRole("button", { name: /stop/i }),
      ).toBeInTheDocument();

      if (action === "stopping") {
        await user.click(screen.getByRole("button", { name: /stop/i }));
      } else if (action === "switching") {
        view.rerender(renderInspector({ ...node, id: "other-script" }));
        expect(screen.getByRole("button", { name: /run node/i })).toBeEnabled();
      } else {
        view.unmount();
      }

      await waitFor(() => {
        expect(runningId).toEqual(expect.any(String));
        expect(cancelledIds).toEqual([runningId]);
      });

      await act(async () => {
        resolveRun?.({
          dryRunId: cancelledIds[0],
          status: "succeeded",
          failureKind: null,
          failureMessage: null,
          stdout: "output from the previous node",
          stderr: "",
          stdoutTruncated: false,
          stderrTruncated: false,
          exitCode: null,
          durationMs: 0n,
          rawOutput: null,
          schemaValidation: {
            status: "not_declared",
            message: null,
            fields: [],
          },
        });
      });
      if (action === "switching") {
        expect(
          screen.queryByText("output from the previous node"),
        ).not.toBeInTheDocument();
      }
    },
  );

  it("disables running workspaceFile scripts when no workspace is selected", () => {
    const client = createTestClient({});
    const node = createMockWorkflowNode({
      kind: "script",
      sequence: 1,
      position: { x: 0, y: 0 },
      locale: "en-US",
    });
    node.data.scriptConfig = {
      ...node.data.scriptConfig!,
      source: { kind: "workspaceFile", path: "scripts/check.py", args: [] },
    };

    render(
      <AppI18nProvider>
        <ContractsClientContext.Provider value={client}>
          <ScriptNodeDetails
            node={node}
            header={<div>Header</div>}
            onUpdate={vi.fn()}
            variableCatalog={[]}
            workspaces={[]}
          />
        </ContractsClientContext.Provider>
      </AppI18nProvider>,
    );

    expect(
      screen.getByText(
        "Select a workspace to run a workspace file or custom working directory.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /run node/i })).toBeDisabled();
  });
});
