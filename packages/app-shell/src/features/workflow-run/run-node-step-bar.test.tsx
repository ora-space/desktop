import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { RunNodeStepBar } from "./run-node-step-bar";

function renderBar() {
  return render(
    <RunNodeStepBar
      tone="danger"
      summary="任务未达标"
      noteGroups={[
        {
          notes: Array.from({ length: 26 }, (_, index) => ({
            text: `未满足条件 ${index + 1}`,
          })),
        },
      ]}
      secondary={[
        {
          testId: "force-complete-node",
          label: "仍然完成",
          onClick: vi.fn(),
        },
      ]}
      primary={{
        testId: "continue-current-step",
        label: "继续当前步骤",
        onClick: vi.fn(),
      }}
    />,
  );
}

describe("RunNodeStepBar", () => {
  it("keeps long reason lists inside a bounded scroll region below the always-visible summary and actions", () => {
    renderBar();
    const bar = screen.getByTestId("node-step-bar");
    const notes = screen.getByTestId("node-step-bar-notes");

    // A verdict with dozens of unmet criteria scrolls inside the bar instead of growing it until
    // the transcript collapses and the composer is pushed out of the window.
    expect(notes).toHaveClass(
      "max-h-24",
      "overflow-y-auto",
      "overscroll-contain",
    );
    expect(notes).toHaveTextContent("未满足条件 1");
    expect(notes).toHaveTextContent("未满足条件 26");

    // The state text and both actions stay outside the scrolling detail list.
    expect(notes).not.toContainElement(screen.getByText("任务未达标"));
    expect(notes).not.toContainElement(
      screen.getByTestId("force-complete-node"),
    );
    expect(notes).not.toContainElement(
      screen.getByTestId("continue-current-step"),
    );
    expect(within(bar).getByText("任务未达标")).toBeVisible();
    expect(screen.getByTestId("force-complete-node")).toBeVisible();
    expect(screen.getByTestId("continue-current-step")).toBeVisible();
  });

  it("keeps a structured details block inside its own bounded scroll region", () => {
    render(
      <RunNodeStepBar
        tone="waiting"
        summary="交付物清单等待你的确认"
        details={
          <ul>
            {Array.from({ length: 32 }, (_, index) => (
              <li key={index}>{`reports/part-${index + 1}.md`}</li>
            ))}
          </ul>
        }
        primary={{
          testId: "confirm-deliverable-checklist",
          label: "确认清单",
          onClick: vi.fn(),
        }}
      />,
    );
    const details = screen.getByTestId("node-step-bar-details");

    // The largest legal checklist (32 items) scrolls inside the bar instead of pushing the
    // composer's input and buttons below the window; the summary and actions stay outside it.
    expect(details).toHaveClass(
      "max-h-[min(30vh,16rem)]",
      "overflow-y-auto",
      "overscroll-contain",
    );
    expect(details).toHaveTextContent("reports/part-32.md");
    expect(details).not.toContainElement(
      screen.getByTestId("confirm-deliverable-checklist"),
    );
    expect(details).not.toContainElement(
      screen.getByText("交付物清单等待你的确认"),
    );
  });

  it("keeps a readable status label line when narrow width crowds it beside the actions", () => {
    renderBar();
    const summary = screen.getByText("任务未达标");
    const label = summary.parentElement!;
    const row = label.parentElement!;
    const actions = screen.getByTestId("continue-current-step").parentElement!;

    // The row wraps the action group onto its own line once the label's basis no longer fits.
    expect(row).toHaveClass("flex-wrap");
    expect(label).toHaveClass("min-w-0", "flex-1", "basis-48");
    expect(summary).toHaveClass("min-w-0", "flex-1", "truncate");
    // The wrapped action group stays right-aligned and may itself wrap its buttons.
    expect(actions).toHaveClass("ms-auto", "min-w-0", "flex-wrap");
    expect(label).not.toContainElement(actions);
  });
});
