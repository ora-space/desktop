import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createMockWorkflowNode } from "@ora/workflow-mock";
import { appI18n } from "../../i18n/i18n-instance";
import { AppI18nProvider } from "../../i18n/i18n";
import { ScriptNodeDetails } from "./script-node-details";

describe("ScriptNodeDetails", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("en-US");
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
});
