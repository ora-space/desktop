import { render, screen } from "@testing-library/react";
import { it, expect, vi } from "vitest";
import type { Session } from "@ora/contracts";
import { appI18n } from "../../i18n/i18n-instance";
import { BranchBar } from "./branch-bar";

it("shows the deleted source notice without a jump when the parent is gone", () => {
  const session: Session = {
    id: "child",
    workspaceId: "ws",
    agentRef: "ora-space.nga",
    status: "stopped",
    title: "Child",
    historyState: { type: "writable" },
    mcpSelection: { mode: "automatic" },
    parentSessionId: "parent",
    forkKind: "after_turn",
  };
  const props = { session, onSelectSession: vi.fn() };
  const { rerender } = render(
    <BranchBar
      {...props}
      sessions={[session, { ...session, id: "parent", title: "Parent" }]}
    />,
  );
  expect(screen.getByRole("button", { name: /Parent/ })).toBeVisible();
  rerender(<BranchBar {...props} sessions={[session]} />);
  expect(
    screen.getByText(appI18n.t("chat.branch.sourceDeleted")),
  ).toBeVisible();
  expect(screen.queryByRole("button")).toBeNull();
});
