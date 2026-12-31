import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  InspectorField,
  WorkflowAddItemButton,
  WorkflowCollapsibleSection,
  WorkflowFailureRouteSwitch,
  WorkflowNodeSection,
} from "./workflow-form-fields";

describe("workflow-form-fields", () => {
  it("toggles WorkflowCollapsibleSection and shows summary only while collapsed", async () => {
    const user = userEvent.setup();
    render(
      <WorkflowCollapsibleSection title="Reliability" summary="Retry ×3">
        <p>Retry configuration</p>
      </WorkflowCollapsibleSection>,
    );

    const trigger = screen.getByRole("button", { name: /Reliability/ });
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Retry configuration")).toBeInTheDocument();
    expect(screen.queryByText("Retry ×3")).not.toBeInTheDocument();

    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Retry configuration")).not.toBeInTheDocument();
    expect(screen.getByText("Retry ×3")).toBeInTheDocument();

    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Retry configuration")).toBeInTheDocument();
  });

  it("renders InspectorField, WorkflowNodeSection, WorkflowAddItemButton, and WorkflowFailureRouteSwitch", async () => {
    const user = userEvent.setup();
    const onToggle = vi.fn();
    const onAdd = vi.fn();

    render(
      <WorkflowNodeSection title="Core">
        <InspectorField
          label="Prompt"
          htmlFor="prompt-input"
          hint="Supports variables"
        >
          <input id="prompt-input" />
        </InspectorField>
        <WorkflowFailureRouteSwitch
          id="failure-route"
          label="Enable failure branch"
          checked={false}
          onCheckedChange={onToggle}
        />
        <WorkflowAddItemButton onClick={onAdd}>
          Add binding
        </WorkflowAddItemButton>
      </WorkflowNodeSection>,
    );

    expect(screen.getByLabelText("Prompt")).toBeInTheDocument();
    expect(screen.getByText("Supports variables")).toBeInTheDocument();

    await user.click(
      screen.getByRole("switch", { name: "Enable failure branch" }),
    );
    expect(onToggle).toHaveBeenCalledWith(true);

    await user.click(screen.getByRole("button", { name: "Add binding" }));
    expect(onAdd).toHaveBeenCalledTimes(1);
  });
});
