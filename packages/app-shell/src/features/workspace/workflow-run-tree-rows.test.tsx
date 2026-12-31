import type { WorkflowRunSummary } from "@ora/contracts";
import { render, screen, within } from "@testing-library/react";
import type { ComponentProps } from "react";
import { expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { ProjectWorkflowRunRows } from "./workspace-tree-row";

const { renderTooltip, renameWorkflowRun } = vi.hoisted(() => ({
  renderTooltip: vi.fn<(text: string) => void>(),
  renameWorkflowRun: vi.fn(),
}));

vi.mock("../../state/data/workflow-runs", () => ({
  useRenameWorkflowRun: () => ({ mutateAsync: renameWorkflowRun }),
}));

vi.mock("./tree-row-overflow-tooltip", async (importOriginal) => {
  const { TreeRowOverflowTooltip } =
    await importOriginal<typeof import("./tree-row-overflow-tooltip")>();
  return {
    TreeRowOverflowTooltip: (
      props: ComponentProps<typeof TreeRowOverflowTooltip>,
    ) => {
      renderTooltip(props.text);
      return <TreeRowOverflowTooltip {...props} />;
    },
  };
});

it("leaves unchanged workflow rows alone when the run list refreshes", () => {
  const firstRun: WorkflowRunSummary = {
    id: "running-workflow",
    name: "Running workflow",
    workflowId: "flow",
    workspaceId: "workspace",
    projectId: "project",
    version: "v1",
    workflowDeleted: false,
    status: "running",
    createdAt: 0n,
    startedAt: 1n,
    finishedAt: null,
  };
  const secondRun: WorkflowRunSummary = {
    ...firstRun,
    id: "other-workflow",
    name: "Other workflow",
  };
  const tree = (runs: WorkflowRunSummary[]) => (
    <ProjectWorkflowRunRows
      projectId="project"
      workspaceId="workspace"
      depth={1}
      activeRunId={null}
      projectRuns={runs}
      searchNeedle=""
    />
  );
  const { rerender } = render(tree([firstRun, secondRun]));
  renderTooltip.mockClear();

  rerender(
    tree([
      { ...firstRun, status: "succeeded", finishedAt: 3n },
      { ...secondRun, startedAt: 2n },
    ]),
  );

  const row = screen.getByRole("button", { name: /Running workflow/ });
  expect(
    within(row).getByLabelText(appI18n.t("workflowRun.status.succeeded")),
  ).toBeInTheDocument();
  expect(renderTooltip).toHaveBeenCalledWith(firstRun.name);
  expect(renderTooltip).not.toHaveBeenCalledWith(secondRun.name);
});
